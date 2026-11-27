//! Host-side budgeting for large tool output.
//!
//! The artifact hash is only an identifier. Reading also requires a persisted
//! origin in the current session lineage and a fresh Policy decision for the
//! original command.

use std::collections::HashMap;
use std::str::FromStr;

use pawork_domain::{
    AgentEvent, ArtifactId, ArtifactReference, ContentPart, ErrorCategory, ErrorContext, SessionId,
    TextContent, ToolCallContent, ToolCallId, ToolCapability, ToolDescriptor, ToolHosting,
    ToolKind, ToolResult, ToolResultContent, WorkspaceId,
};
use pawork_engine::{LoopEventEmitter, PendingToolInvocation, ToolCallResult};
use pawork_policy::PolicyDecision;
use pawork_storage::blob::{ArtifactStore, ArtifactStoreError, BlobId};
use pawork_storage::session::redact_tool_result_for_persistence;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::loop_ctx::{decide_policy, SessionLoopCtx};

const CAPTURE_THRESHOLD_BYTES: usize = 16 * 1024;
const PREVIEW_HEAD_BYTES: usize = 8 * 1024;
const PREVIEW_TAIL_BYTES: usize = 8 * 1024;
const MAX_READ_BYTES: u64 = 64 * 1024;

pub(crate) fn descriptor() -> ToolDescriptor {
    ToolDescriptor {
        name: "read_artifact".into(),
        description: "Read a byte range from a large run_command output artifact created in this session. Use the artifact_id from a tool preview; offset and limit select bytes, not lines. Page ends are trimmed to UTF-8 character boundaries; continue from next_offset. Offsets inside a character are rejected, and a limit too small for the next character must be increased.".into(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "artifact_id": { "type": "string", "description": "The 64-character artifact id from a run_command preview" },
                "offset": { "type": "integer", "minimum": 0, "default": 0 },
                "limit": { "type": "integer", "minimum": 1, "maximum": MAX_READ_BYTES, "default": MAX_READ_BYTES }
            },
            "required": ["artifact_id"],
            "additionalProperties": false
        }),
        capability: ToolCapability::ReadOnly,
        kind: ToolKind::ClientFunction,
        hosting: ToolHosting::Local,
        capabilities: Vec::new(),
        requires_approval: false,
        read_only: true,
        supports_concurrency: true,
        default_timeout_ms: Some(10_000),
        max_output_bytes: MAX_READ_BYTES + 4 * 1024,
        allowed_in_untrusted_workspace: true,
    }
}

pub(crate) async fn capture_run_output(
    artifacts: Option<&ArtifactStore>,
    session_id: Option<&SessionId>,
    workspace_id: &WorkspaceId,
    events: LoopEventEmitter<'_>,
    call: &mut ToolCallResult,
) {
    if call.tool_name != "run_command" {
        return;
    }
    let (Some(store), Some(session_id)) = (artifacts, session_id) else {
        return;
    };
    let mut redacted = match redact_tool_result_for_persistence(&call.result) {
        Ok(result) => result,
        Err(_) => {
            if let Err(error) = events
                .emit(AgentEvent::Diagnostic {
                    code: "tool_output.artifact_redaction_failed".into(),
                    details: json!({
                        "tool_call_id": call.tool_call_id.as_str(),
                        "tool_name": call.tool_name,
                    }),
                })
                .await
            {
                tracing::warn!(error = %error, "tool-output diagnostic emit failed");
            }
            return;
        }
    };
    let text = match &redacted.content[..] {
        [ContentPart::Text(text)] if text.text.len() > CAPTURE_THRESHOLD_BYTES => &text.text,
        _ => return,
    };
    let captured_bytes = text.len() as u64;
    let source_truncated = redacted.truncated
        || redacted
            .metadata
            .get("truncated")
            .and_then(Value::as_bool)
            .unwrap_or(false);
    let success = redacted.success;
    let exit_code = redacted
        .metadata
        .get("exit_code")
        .cloned()
        .unwrap_or(Value::Null);
    let put = match store.put(text.as_bytes()).await {
        Ok(put) => put,
        Err(_) => {
            // Keep the original result intact. Do not persist paths, command
            // arguments, store errors or output content in this diagnostic.
            if let Err(error) = events
                .emit(AgentEvent::Diagnostic {
                    code: "tool_output.artifact_write_failed".into(),
                    details: json!({
                        "tool_call_id": call.tool_call_id.as_str(),
                        "tool_name": call.tool_name,
                        "captured_bytes": captured_bytes,
                    }),
                })
                .await
            {
                tracing::warn!(error = %error, "tool-output diagnostic emit failed");
            }
            return;
        }
    };
    let artifact_id = put.id.as_str().to_string();
    let head = utf8_prefix(text, PREVIEW_HEAD_BYTES);
    let tail = utf8_suffix(text, PREVIEW_TAIL_BYTES);
    let capture_scope = if source_truncated {
        "The artifact contains only the output captured before run_command's output limit; bytes discarded by that limit were not saved."
    } else {
        "The artifact contains the complete rendered tool result (stdout, stderr and exit annotation)."
    };
    let preview = format!(
        "[run_command output preview]\nartifact_id={artifact_id}\ncaptured_bytes={captured_bytes}\npreview_truncated=true\nsource_truncated={source_truncated}\nsuccess={success}\nexit_code={}\n{capture_scope}\nRead more with read_artifact(artifact_id, offset, limit); limit is at most {MAX_READ_BYTES} bytes and offset advances by returned_bytes.\n--- BEGIN HEAD PREVIEW ---\n{head}\n--- END HEAD PREVIEW / BEGIN TAIL PREVIEW ---\n{tail}\n--- END TAIL PREVIEW ---",
        exit_code
    );
    if !redacted.metadata.is_object() {
        redacted.metadata = json!({});
    }
    redacted.metadata["truncated"] = Value::Bool(source_truncated);
    redacted.metadata["output_artifact"] = json!({
        "artifact_id": artifact_id,
        "session_id": session_id.as_str(),
        "workspace_id": workspace_id.as_str(),
        "source_tool": "run_command",
        "captured_bytes": captured_bytes,
        "preview_truncated": true,
        "source_truncated": source_truncated,
        "success": success,
        "exit_code": exit_code,
    });
    redacted.content = vec![ContentPart::Text(TextContent { text: preview })];
    redacted.artifacts = vec![ArtifactReference {
        id: ArtifactId::from(put.id.as_str()),
        media_type: "text/plain".into(),
        byte_length: captured_bytes,
        content_hash: Some(put.id.to_string()),
        label: Some("run_command captured output".into()),
    }];
    redacted.truncated = true;
    call.result = redacted;
}

fn utf8_prefix(text: &str, max_bytes: usize) -> &str {
    let mut end = max_bytes.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

fn utf8_suffix(text: &str, max_bytes: usize) -> &str {
    let mut start = text.len().saturating_sub(max_bytes);
    while !text.is_char_boundary(start) {
        start += 1;
    }
    &text[start..]
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadInput {
    artifact_id: String,
    offset: Option<u64>,
    limit: Option<u64>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct OutputArtifactMetadata {
    artifact_id: String,
    session_id: String,
    workspace_id: String,
    source_tool: String,
    captured_bytes: u64,
    preview_truncated: bool,
    source_truncated: bool,
    success: bool,
    exit_code: Option<i64>,
}

struct Origin {
    arguments: Value,
    output: OutputArtifactMetadata,
}

type ReadOutcome<T> = Result<T, (ErrorCategory, &'static str)>;

impl SessionLoopCtx<'_> {
    pub(crate) async fn read_artifact(&self, call: PendingToolInvocation) -> ToolCallResult {
        match self.read_artifact_result(&call).await {
            Ok(result) => ToolCallResult {
                tool_call_id: call.tool_call_id,
                tool_name: call.name,
                arguments: call.arguments,
                result,
            },
            Err((category, message)) => {
                let mut result = ToolResult::failure(ErrorContext {
                    category,
                    message: message.into(),
                    retryable: false,
                    retry_after_ms: None,
                    diagnostics: Default::default(),
                });
                result.content = vec![ContentPart::Text(TextContent {
                    text: message.into(),
                })];
                ToolCallResult {
                    tool_call_id: call.tool_call_id,
                    tool_name: call.name,
                    arguments: call.arguments,
                    result,
                }
            }
        }
    }

    async fn read_artifact_result(&self, call: &PendingToolInvocation) -> ReadOutcome<ToolResult> {
        let input: ReadInput = serde_json::from_value(call.arguments.clone()).map_err(|_| {
            (
                ErrorCategory::InvalidRequest,
                "invalid read_artifact arguments",
            )
        })?;
        let offset = input.offset.unwrap_or(0);
        let limit = input.limit.unwrap_or(MAX_READ_BYTES);
        if !(1..=MAX_READ_BYTES).contains(&limit) {
            return Err((
                ErrorCategory::InvalidRequest,
                "read_artifact limit must be between 1 and 65536 bytes",
            ));
        }
        let read_descriptor = self
            .descriptors
            .iter()
            .find(|descriptor| descriptor.name == "read_artifact")
            .ok_or((
                ErrorCategory::Authorization,
                "read_artifact is not allowed for this run",
            ))?;
        let command_descriptor = self
            .descriptors
            .iter()
            .find(|descriptor| descriptor.name == "run_command")
            .ok_or((
                ErrorCategory::Authorization,
                "the original command tool is not allowed for this run",
            ))?;
        match decide_policy(
            &self.policy,
            read_descriptor,
            &call.arguments,
            self.workspace_trusted,
            self.approval_mode,
        ) {
            PolicyDecision::Allow | PolicyDecision::AllowWithConstraints { .. } => {}
            PolicyDecision::AskUser { .. } => {
                return Err((
                    ErrorCategory::Authorization,
                    "current policy requires approval for read_artifact",
                ));
            }
            PolicyDecision::Deny { .. } => {
                return Err((
                    ErrorCategory::Authorization,
                    "current policy denies read_artifact",
                ));
            }
        }
        let blob_id = BlobId::from_str(&input.artifact_id)
            .map_err(|_| (ErrorCategory::InvalidRequest, "invalid artifact_id format"))?;
        let (Some(store), Some(artifacts), Some(session_id)) = (
            self.store,
            self.artifacts.as_ref(),
            self.session_id.as_ref(),
        ) else {
            return Err((
                ErrorCategory::NotFound,
                "artifact is not available in this session",
            ));
        };
        let session = store.get_session(session_id).await.map_err(|_| {
            (
                ErrorCategory::NotFound,
                "artifact is not available in this session",
            )
        })?;
        let events = store
            .events_on_lineage(session_id, session.active_branch, 1, usize::MAX)
            .await
            .map_err(|_| {
                (
                    ErrorCategory::Internal,
                    "artifact lineage could not be verified",
                )
            })?;
        let origins = find_origins(&events, session_id, &self.workspace_id, &input.artifact_id)?;
        let mut origin = None;
        let mut rejection = None;
        for candidate in origins.into_iter().rev() {
            match decide_policy(
                &self.policy,
                command_descriptor,
                &candidate.arguments,
                self.workspace_trusted,
                self.approval_mode,
            ) {
                PolicyDecision::Allow | PolicyDecision::AllowWithConstraints { .. } => {
                    origin = Some(candidate);
                    break;
                }
                PolicyDecision::AskUser { .. } => {
                    rejection.get_or_insert(
                        "current policy requires approval to read this command output; read_artifact does not approve or rerun the original command",
                    );
                }
                PolicyDecision::Deny { .. } => {
                    rejection.get_or_insert("current policy denies reading this command output");
                }
            }
        }
        let origin = origin.ok_or((
            ErrorCategory::Authorization,
            rejection.unwrap_or("current policy denies reading this command output"),
        ))?;
        let stored_bytes = artifacts.byte_length(&blob_id).await.map_err(|_| {
            (
                ErrorCategory::NotFound,
                "artifact is unavailable or invalid",
            )
        })?;
        if stored_bytes != origin.output.captured_bytes {
            return Err((
                ErrorCategory::NotFound,
                "artifact is unavailable or invalid",
            ));
        }
        let bytes = match artifacts.read_range(&blob_id, offset, limit).await {
            Ok(bytes) => bytes,
            Err(ArtifactStoreError::RangeOffsetOutOfBounds { .. }) => {
                return Err((
                    ErrorCategory::InvalidRequest,
                    "read_artifact offset is beyond the artifact",
                ))
            }
            Err(_) => {
                return Err((
                    ErrorCategory::NotFound,
                    "artifact is unavailable or invalid",
                ))
            }
        };
        let content = match std::str::from_utf8(&bytes) {
            Ok(content) => content,
            Err(error) if error.valid_up_to() == 0 && error.error_len().is_some() => {
                return Err((
                    ErrorCategory::InvalidRequest,
                    "read_artifact offset splits a UTF-8 character; use next_offset from a previous page",
                ));
            }
            Err(error) if error.error_len().is_none() => {
                let end = error.valid_up_to();
                if end == 0 && offset < origin.output.captured_bytes {
                    return Err((
                        ErrorCategory::InvalidRequest,
                        "read_artifact limit is too small for the next UTF-8 character; increase limit",
                    ));
                }
                std::str::from_utf8(&bytes[..end]).expect("valid UTF-8 prefix")
            }
            Err(_) => {
                return Err((
                    ErrorCategory::InvalidRequest,
                    "requested byte range splits UTF-8; adjust offset or limit",
                ));
            }
        };
        let returned_bytes = content.len() as u64;
        let next_offset = offset.saturating_add(returned_bytes);
        let done = next_offset >= origin.output.captured_bytes;
        let header = format!(
            "[artifact chunk]\nartifact_id={}\noffset={offset}\nreturned_bytes={returned_bytes}\nnext_offset={next_offset}\ntotal_bytes={}\ndone={done}\nsource_tool=run_command\nsource_success={}\nsource_exit_code={}\nsource_truncated={}\n--- BEGIN CONTENT ---\n",
            input.artifact_id,
            origin.output.captured_bytes,
            origin.output.success,
            origin
                .output
                .exit_code
                .map_or_else(|| "null".into(), |code| code.to_string()),
            origin.output.source_truncated,
        );
        let text = format!("{header}{content}\n--- END CONTENT ---");
        Ok(ToolResult {
            content: vec![ContentPart::Text(TextContent { text })],
            artifacts: Vec::new(),
            metadata: json!({
                "artifact_id": input.artifact_id,
                "offset": offset,
                "returned_bytes": returned_bytes,
                "next_offset": next_offset,
                "total_bytes": origin.output.captured_bytes,
                "done": done,
                "source_tool": "run_command",
                "source_success": origin.output.success,
                "source_exit_code": origin.output.exit_code,
                "source_truncated": origin.output.source_truncated,
            }),
            truncated: !done,
            success: true,
            error: None,
        })
    }
}

fn find_origins(
    events: &[pawork_domain::AgentEventEnvelope],
    session_id: &SessionId,
    workspace_id: &WorkspaceId,
    artifact_id: &str,
) -> ReadOutcome<Vec<Origin>> {
    let mut latest_calls = HashMap::<ToolCallId, ToolCallContent>::new();
    let mut output = None::<OutputArtifactMetadata>;
    let mut origins = Vec::new();
    for envelope in events {
        match &envelope.payload {
            AgentEvent::MessageCommitted { message } => {
                for part in &message.content {
                    let ContentPart::ToolCall(call) = part else {
                        continue;
                    };
                    latest_calls.insert(call.id.clone(), call.clone());
                }
            }
            AgentEvent::ToolExecutionCompleted {
                tool_call_id,
                result,
            } => {
                let Some(raw) = result.metadata.get("output_artifact") else {
                    continue;
                };
                if raw.get("artifact_id").and_then(Value::as_str) != Some(artifact_id) {
                    continue;
                }
                let candidate: OutputArtifactMetadata =
                    serde_json::from_value(raw.clone()).map_err(|_| unavailable())?;
                if output
                    .as_ref()
                    .is_some_and(|previous| previous != &candidate)
                {
                    return Err(unavailable());
                }
                validate_origin_result(result, &candidate, session_id, workspace_id, artifact_id)?;
                let call = latest_calls.get(tool_call_id).ok_or_else(unavailable)?;
                if call.name != "run_command" || !call.complete {
                    return Err(unavailable());
                }
                origins.push(Origin {
                    arguments: call.arguments.clone(),
                    output: candidate.clone(),
                });
                output = Some(candidate);
            }
            _ => {}
        }
    }
    if origins.is_empty() {
        Err(unavailable())
    } else {
        Ok(origins)
    }
}

fn validate_origin_result(
    result: &ToolResultContent,
    output: &OutputArtifactMetadata,
    session_id: &SessionId,
    workspace_id: &WorkspaceId,
    artifact_id: &str,
) -> ReadOutcome<()> {
    let original_exit_code = result.metadata.get("exit_code").and_then(Value::as_i64);
    let original_truncated = result
        .metadata
        .get("truncated")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut matching_references = result.artifacts.iter().filter(|reference| {
        reference.id.as_str() == artifact_id
            && reference.media_type == "text/plain"
            && reference.byte_length == output.captured_bytes
            && reference.content_hash.as_deref() == Some(artifact_id)
    });
    let valid = result.tool_name.as_deref() == Some("run_command")
        && output.artifact_id == artifact_id
        && output.session_id == session_id.as_str()
        && output.workspace_id == workspace_id.as_str()
        && output.source_tool == "run_command"
        && output.preview_truncated
        && output.success == !result.is_error
        && output.exit_code == original_exit_code
        && output.source_truncated == original_truncated
        && matching_references.next().is_some()
        && matching_references.next().is_none();
    if valid {
        Ok(())
    } else {
        Err(unavailable())
    }
}

fn unavailable() -> (ErrorCategory, &'static str) {
    (
        ErrorCategory::NotFound,
        "artifact is not available in this session",
    )
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;

    use pawork_domain::{
        AgentTool, CancellationToken, ContentPart, ModelId, ProviderId, SessionId, StopReason,
        ToolCallId, ToolResultContent,
    };
    use pawork_testkit::{MockProvider, MockScript, MockTool};

    use super::*;
    use crate::testsupport::{user_hello, RecordingEvents};
    use crate::{AppCore, ApprovalMode, DenyAllApprovals};

    struct Seeded {
        core: AppCore,
        workspace: tempfile::TempDir,
        data: tempfile::TempDir,
        session: SessionId,
        artifact_id: String,
        output: String,
    }

    async fn open_core(
        provider: MockProvider,
        database: &Path,
        artifacts: &Path,
        workspace: &Path,
    ) -> AppCore {
        let mut core = AppCore::from_parts(
            Arc::new(provider),
            None,
            ModelId::from("model-1"),
            ProviderId::from("mock"),
            None,
        );
        core.attach_workspace(workspace).expect("attach workspace");
        core.open_store(database).await.expect("open session store");
        core.open_checkpoints(artifacts)
            .await
            .expect("artifact store");
        core.configure_approval(ApprovalMode::NeverAsk, true, Arc::new(DenyAllApprovals));
        core
    }

    fn read_script(id: &str, artifact_id: &str, offset: u64) -> MockScript {
        read_script_with_limit(id, artifact_id, offset, MAX_READ_BYTES)
    }

    fn read_script_with_limit(id: &str, artifact_id: &str, offset: u64, limit: u64) -> MockScript {
        MockScript::new()
            .tool_call_chunks(
                ToolCallId::from(id),
                "read_artifact",
                [serde_json::to_string(&json!({
                    "artifact_id": artifact_id,
                    "offset": offset,
                    "limit": limit,
                }))
                .expect("read arguments")],
            )
            .complete_with(StopReason::ToolUse)
    }

    fn large_output() -> String {
        let mut output = String::new();
        for line in 0..5_000 {
            if line == 2_500 {
                output.push_str("R4-MIDDLE-MARKER-must-not-appear-in-preview\n");
            }
            output.push_str(&format!("{line:05}:abcdefghijklmnopqrstuvwxyz0123456789\n"));
        }
        output.insert(MAX_READ_BYTES as usize - 1, '界');
        assert!(!output.is_char_boundary(MAX_READ_BYTES as usize));
        assert!(output.len() > 3 * MAX_READ_BYTES as usize);
        output
    }

    async fn seed(extra_scripts: Vec<MockScript>) -> Seeded {
        let workspace = tempfile::tempdir().expect("workspace");
        let data = tempfile::tempdir().expect("data");
        let output = large_output();
        let artifact_id = blake3::hash(output.as_bytes()).to_hex().to_string();
        let large_result = ToolResult {
            content: vec![ContentPart::Text(TextContent {
                text: output.clone(),
            })],
            artifacts: Vec::new(),
            metadata: json!({
                "exit_code": 7,
                "truncated": true,
                "success": false,
                "api_key": "synthetic-r4-secret"
            }),
            truncated: true,
            success: false,
            error: None,
        };
        let mut scripts = vec![
            MockScript::new()
                .tool_call_chunks(
                    ToolCallId::from("origin-run-command-1"),
                    "run_command",
                    [r#"{"command":"emit-large-output","cwd":"."}"#],
                )
                .complete_with(StopReason::ToolUse),
            MockScript::new()
                .tool_call_chunks(
                    ToolCallId::from("origin-run-command-2"),
                    "run_command",
                    [r#"{"command":"emit-large-output","cwd":"."}"#],
                )
                .complete_with(StopReason::ToolUse),
            MockScript::new().text("captured").complete(),
        ];
        scripts.extend(extra_scripts);
        let provider = MockProvider::sequence(scripts);
        let mut core = open_core(
            provider,
            &data.path().join("session.db"),
            &data.path().join("artifacts"),
            workspace.path(),
        )
        .await;
        let descriptor = core
            .descriptors
            .iter()
            .find(|descriptor| descriptor.name == "run_command")
            .expect("run_command descriptor")
            .clone();
        let tool = Arc::new(MockTool::new("run_command", large_result).with_descriptor(descriptor));
        core.scheduler = Arc::new(
            core.scheduler
                .with_tools([tool as Arc<dyn AgentTool>])
                .expect("mock run_command"),
        );
        let session = core
            .create_session_with_workspace("large output", core.workspace_id().clone())
            .await
            .expect("session");
        let sink = RecordingEvents::default();
        core.chat_turn(
            &session,
            vec![user_hello()],
            &sink,
            CancellationToken::new(),
        )
        .await
        .expect("capture turn");
        Seeded {
            core,
            workspace,
            data,
            session,
            artifact_id,
            output,
        }
    }

    fn result_text(result: &ToolResultContent) -> &str {
        match &result.content[..] {
            [ContentPart::Text(text)] => &text.text,
            _ => panic!("expected one text result"),
        }
    }

    fn read_result(sink: &RecordingEvents) -> ToolResultContent {
        sink.0
            .lock()
            .expect("events")
            .iter()
            .find_map(|envelope| match &envelope.payload {
                AgentEvent::ToolExecutionCompleted { result, .. }
                    if result.tool_name.as_deref() == Some("read_artifact") =>
                {
                    Some(result.clone())
                }
                _ => None,
            })
            .expect("read_artifact result")
    }

    #[tokio::test]
    async fn large_output_previews_and_pages_after_host_restart() {
        let seeded = seed(Vec::new()).await;
        let events = seeded
            .core
            .store()
            .expect("store")
            .replay_events(&seeded.session, 1, usize::MAX)
            .await
            .expect("events");
        let origin = events
            .iter()
            .find_map(|envelope| match &envelope.payload {
                AgentEvent::ToolExecutionCompleted { result, .. }
                    if result.tool_name.as_deref() == Some("run_command") =>
                {
                    Some(result.clone())
                }
                _ => None,
            })
            .expect("origin result");
        let workspace_id = WorkspaceId::from(
            origin.metadata["output_artifact"]["workspace_id"]
                .as_str()
                .expect("origin workspace"),
        );
        let origins = find_origins(&events, &seeded.session, &workspace_id, &seeded.artifact_id)
            .expect("two persisted origins");
        assert_eq!(origins.len(), 2);
        let preview = result_text(&origin);
        assert!(preview.len() < seeded.output.len() / 10);
        assert!(preview.contains(&seeded.artifact_id));
        assert!(preview.contains("source_truncated=true"));
        assert!(preview.contains("exit_code=7"));
        assert!(preview.contains("bytes discarded by that limit were not saved"));
        assert!(!preview.contains("R4-MIDDLE-MARKER"));
        assert_eq!(origin.metadata["api_key"], "[REDACTED]");
        assert_eq!(origin.artifacts.len(), 1);
        assert_eq!(origin.artifacts[0].byte_length, seeded.output.len() as u64);
        let blob_id = BlobId::from_str(&seeded.artifact_id).expect("blob id");
        let stored = seeded
            .core
            .artifacts
            .as_ref()
            .expect("artifacts")
            .get(&blob_id)
            .await
            .expect("stored output");
        assert_eq!(stored, seeded.output.as_bytes());

        let Seeded {
            core,
            workspace,
            data,
            session,
            artifact_id,
            output,
        } = seeded;
        core.shutdown().await.expect("shutdown original host");

        let mut page_offsets = vec![0];
        let mut next_offset = MAX_READ_BYTES - 1;
        while next_offset < output.len() as u64 {
            page_offsets.push(next_offset);
            next_offset += MAX_READ_BYTES;
        }
        let mut paging = MockScript::new();
        for (index, offset) in page_offsets.iter().copied().enumerate() {
            paging = paging.tool_call_chunks(
                ToolCallId::from(format!("paged-read-{index}")),
                "read_artifact",
                [serde_json::to_string(&json!({
                    "artifact_id": artifact_id,
                    "offset": offset,
                    "limit": MAX_READ_BYTES,
                }))
                .expect("read arguments")],
            );
        }
        let provider = MockProvider::sequence(vec![
            paging.complete_with(StopReason::ToolUse),
            MockScript::new().text("reassembled").complete(),
            read_script_with_limit(
                "split-start-read",
                &artifact_id,
                MAX_READ_BYTES,
                MAX_READ_BYTES,
            ),
            MockScript::new().text("split start rejected").complete(),
            read_script_with_limit("small-limit-read", &artifact_id, MAX_READ_BYTES - 1, 1),
            MockScript::new().text("small limit rejected").complete(),
        ]);
        let core = open_core(
            provider.clone(),
            &data.path().join("session.db"),
            &data.path().join("artifacts"),
            workspace.path(),
        )
        .await;
        assert_eq!(core.workspace_id(), &workspace_id);
        let session_record = core.get_session(&session).await.expect("session record");
        let lineage = core
            .store()
            .expect("store")
            .events_on_lineage(&session, session_record.active_branch, 1, usize::MAX)
            .await
            .expect("lineage");
        assert_eq!(
            find_origins(&lineage, &session, core.workspace_id(), &artifact_id)
                .expect("reopened origins")
                .len(),
            2
        );
        let sink = RecordingEvents::default();
        core.chat_turn(
            &session,
            vec![user_hello()],
            &sink,
            CancellationToken::new(),
        )
        .await
        .expect("paging turn after restart");
        assert!(provider.calls()[0]
            .tool_names
            .iter()
            .any(|name| name == "read_artifact"));
        let mut reads: Vec<_> = sink
            .0
            .lock()
            .expect("events")
            .iter()
            .filter_map(|envelope| match &envelope.payload {
                AgentEvent::ToolExecutionCompleted { result, .. }
                    if result.tool_name.as_deref() == Some("read_artifact") =>
                {
                    Some(result.clone())
                }
                _ => None,
            })
            .collect();
        reads.sort_by_key(|result| {
            result.metadata["offset"]
                .as_u64()
                .unwrap_or_else(|| panic!("read_artifact failed: {result:?}"))
        });
        let mut reconstructed = String::new();
        assert_eq!(reads.len(), page_offsets.len());
        for (index, result) in reads.iter().enumerate() {
            assert!(!result.is_error);
            assert_eq!(result.metadata["source_exit_code"], 7);
            assert_eq!(result.metadata["source_success"], false);
            assert_eq!(result.metadata["source_truncated"], true);
            assert_eq!(
                result.metadata["offset"].as_u64(),
                Some(page_offsets[index])
            );
            let expected_next = page_offsets
                .get(index + 1)
                .copied()
                .unwrap_or(output.len() as u64);
            assert_eq!(result.metadata["next_offset"].as_u64(), Some(expected_next));
            assert_eq!(
                result.metadata["returned_bytes"].as_u64(),
                Some(expected_next - page_offsets[index])
            );
            let text = result_text(result);
            let chunk = text
                .split("--- BEGIN CONTENT ---\n")
                .nth(1)
                .and_then(|tail| tail.split("\n--- END CONTENT ---").next())
                .expect("chunk body");
            if index == 1 {
                assert!(chunk.starts_with('界'));
            }
            reconstructed.push_str(chunk);
        }
        assert_eq!(reconstructed.as_bytes(), output.as_bytes());
        assert_eq!(
            reads[0].metadata["next_offset"].as_u64(),
            Some(MAX_READ_BYTES - 1)
        );
        assert_eq!(reads.last().expect("last page").metadata["done"], true);

        let sink = RecordingEvents::default();
        core.chat_turn(
            &session,
            vec![user_hello()],
            &sink,
            CancellationToken::new(),
        )
        .await
        .expect("split-start turn");
        let split_start = read_result(&sink);
        assert!(split_start.is_error);
        assert_eq!(
            result_text(&split_start),
            "read_artifact offset splits a UTF-8 character; use next_offset from a previous page"
        );

        let sink = RecordingEvents::default();
        core.chat_turn(
            &session,
            vec![user_hello()],
            &sink,
            CancellationToken::new(),
        )
        .await
        .expect("small-limit turn");
        let small_limit = read_result(&sink);
        assert!(small_limit.is_error);
        assert_eq!(
            result_text(&small_limit),
            "read_artifact limit is too small for the next UTF-8 character; increase limit"
        );
        core.shutdown().await.expect("shutdown reopened host");
    }

    #[tokio::test]
    async fn artifact_read_fails_closed_across_scope_policy_and_lifetime() {
        let artifact_id = blake3::hash(large_output().as_bytes()).to_hex().to_string();
        let unknown_id = "0".repeat(64);
        let scripts = vec![
            read_script("cross-session-read", &artifact_id, 0),
            MockScript::new().text("cross session denied").complete(),
            read_script("read-only-read", &artifact_id, 0),
            MockScript::new().text("read-only denied").complete(),
            read_script("always-ask-read", &artifact_id, 0),
            MockScript::new().text("always-ask denied").complete(),
            read_script("untrusted-read", &artifact_id, 0),
            MockScript::new().text("untrusted denied").complete(),
            read_script("unknown-read", &unknown_id, 0),
            MockScript::new().text("unknown denied").complete(),
            read_script("expired-read", &artifact_id, 0),
            MockScript::new().text("expired denied").complete(),
        ];
        let mut seeded = seed(scripts).await;
        assert_eq!(seeded.artifact_id, artifact_id);

        let other_workspace = tempfile::tempdir().expect("other workspace");
        let other = seeded
            .core
            .register_workspace(other_workspace.path())
            .await
            .expect("other workspace");
        let other_session = seeded
            .core
            .create_session_with_workspace("other", other.workspace_id)
            .await
            .expect("other session");
        let sink = RecordingEvents::default();
        seeded
            .core
            .chat_turn(
                &other_session,
                vec![user_hello()],
                &sink,
                CancellationToken::new(),
            )
            .await
            .expect("cross-session turn");
        assert!(read_result(&sink).is_error);
        assert_eq!(
            result_text(&read_result(&sink)),
            "artifact is not available in this session"
        );

        seeded.core.set_approval_mode(ApprovalMode::ReadOnly);
        let sink = RecordingEvents::default();
        seeded
            .core
            .chat_turn(
                &seeded.session,
                vec![user_hello()],
                &sink,
                CancellationToken::new(),
            )
            .await
            .expect("read-only turn");
        assert_eq!(
            result_text(&read_result(&sink)),
            "current policy denies reading this command output"
        );

        seeded.core.set_approval_mode(ApprovalMode::AlwaysAsk);
        let sink = RecordingEvents::default();
        seeded
            .core
            .chat_turn(
                &seeded.session,
                vec![user_hello()],
                &sink,
                CancellationToken::new(),
            )
            .await
            .expect("always-ask turn");
        assert_eq!(
            result_text(&read_result(&sink)),
            "current policy requires approval to read this command output; read_artifact does not approve or rerun the original command"
        );

        seeded
            .core
            .configure_approval(ApprovalMode::NeverAsk, false, Arc::new(DenyAllApprovals));
        let sink = RecordingEvents::default();
        seeded
            .core
            .chat_turn(
                &seeded.session,
                vec![user_hello()],
                &sink,
                CancellationToken::new(),
            )
            .await
            .expect("untrusted turn");
        assert_eq!(
            result_text(&read_result(&sink)),
            "current policy denies reading this command output"
        );

        seeded
            .core
            .configure_approval(ApprovalMode::NeverAsk, true, Arc::new(DenyAllApprovals));
        let sink = RecordingEvents::default();
        seeded
            .core
            .chat_turn(
                &seeded.session,
                vec![user_hello()],
                &sink,
                CancellationToken::new(),
            )
            .await
            .expect("unknown-artifact turn");
        assert_eq!(
            result_text(&read_result(&sink)),
            "artifact is not available in this session"
        );

        let blob_id = BlobId::from_str(&seeded.artifact_id).expect("blob id");
        let blob_path = seeded
            .core
            .artifacts
            .as_ref()
            .expect("artifacts")
            .blob_path(&blob_id);
        std::fs::remove_file(blob_path).expect("expire artifact");
        let sink = RecordingEvents::default();
        seeded
            .core
            .chat_turn(
                &seeded.session,
                vec![user_hello()],
                &sink,
                CancellationToken::new(),
            )
            .await
            .expect("expired-artifact turn");
        let expired = read_result(&sink);
        assert!(expired.is_error);
        assert_eq!(result_text(&expired), "artifact is unavailable or invalid");
        assert!(!result_text(&expired).contains(data_dir_marker(&seeded)));
        seeded.core.shutdown().await.expect("shutdown");
    }

    fn data_dir_marker(seeded: &Seeded) -> &str {
        seeded.data.path().to_str().expect("UTF-8 temp path")
    }
}
