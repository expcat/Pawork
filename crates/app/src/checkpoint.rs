//! 写前快照、checkpoint 列表与回滚（Blob，绝不 `git reset --hard`）。

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use pawork_domain::{AgentEvent, ArtifactId, CancellationToken, CheckpointId, RunId, SessionId};
use pawork_engine::{LoopEventEmitter, PendingToolInvocation, WriteCheckpoint};
use pawork_storage::blob::{CheckpointError, CheckpointService, FileSnapshot, RunCheckpoint};
use pawork_workspace::WorkspaceService;

/// 快照失败诊断的用户可见文案；与 protocol 投影的空 message 兜底一致。
const SNAPSHOT_FAILED_MESSAGE: &str =
    "checkpoint snapshot failed — write proceeded without rollback point";

use crate::{AppCore, AppError};

pub(crate) const WRITE_TOOLS: &[&str] = &["write_file", "edit_file", "apply_patch"];

pub(crate) fn is_write_tool(name: &str) -> bool {
    WRITE_TOOLS.contains(&name)
}

pub(crate) fn write_paths(name: &str, args: &serde_json::Value) -> Vec<String> {
    match name {
        "write_file" | "edit_file" => crate::approval::relative_path_from_input(args)
            .into_iter()
            .collect(),
        "apply_patch" => args
            .get("ops")
            .and_then(|value| value.as_array())
            .map(|ops| {
                ops.iter()
                    .flat_map(|op| {
                        let mut paths = Vec::new();
                        if let Some(path) = op.get("path").and_then(|value| value.as_str()) {
                            if !path.is_empty() {
                                paths.push(path.to_string());
                            }
                        }
                        if let Some(to) = op.get("to").and_then(|value| value.as_str()) {
                            if !to.is_empty() {
                                paths.push(to.to_string());
                            }
                        }
                        paths
                    })
                    .collect()
            })
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

pub(crate) async fn snapshot_write_tools(
    checkpoints: &CheckpointService,
    run_id: &RunId,
    roots: &[PathBuf],
    calls: &[PendingToolInvocation],
    events: LoopEventEmitter<'_>,
    _cancel: CancellationToken,
) -> Vec<WriteCheckpoint> {
    let mut out = Vec::new();
    for call in calls {
        if !is_write_tool(&call.name) {
            continue;
        }
        let paths = write_paths(&call.name, &call.arguments);
        if paths.is_empty() {
            continue;
        }
        let mut artifacts = Vec::new();
        let mut any = false;
        for path in &paths {
            match checkpoints
                .snapshot_before_write(run_id.as_str(), call.tool_call_id.as_str(), roots, path)
                .await
            {
                Ok(snap) => {
                    any = true;
                    if let Some(blob) = snap.pre_blob {
                        artifacts.push(ArtifactId::from(blob.as_str()));
                    }
                }
                Err(error) => {
                    tracing::warn!(
                        run_id = run_id.as_str(),
                        tool_call_id = call.tool_call_id.as_str(),
                        path,
                        error = %error,
                        "write-tool snapshot skipped"
                    );
                    // 快照失败不能静默：用户会误以为存在回滚点。发诊断
                    // （persist-first 落库并广播），写入仍继续。
                    let details = serde_json::json!({
                        "message": SNAPSHOT_FAILED_MESSAGE,
                        "path": path,
                        "error": error.to_string(),
                    });
                    if let Err(emit_error) = events
                        .emit(AgentEvent::Diagnostic {
                            code: "checkpoint.snapshot_failed".into(),
                            details,
                        })
                        .await
                    {
                        tracing::warn!(
                            run_id = run_id.as_str(),
                            error = %emit_error,
                            "checkpoint snapshot_failed diagnostic emit failed"
                        );
                    }
                }
            }
        }
        if any {
            out.push(WriteCheckpoint {
                checkpoint_id: CheckpointId::from(format!(
                    "{}/{}",
                    run_id.as_str(),
                    call.tool_call_id.as_str()
                )),
                artifacts,
            });
        }
    }
    out
}

/// 会话内一个可回滚点（run 级或 tool-call 级）。
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct CheckpointSummary {
    pub checkpoint_id: String,
    pub run_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    pub created_at_ms: u64,
    pub files: Vec<String>,
}

/// 一次回滚的结果。
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct RollbackOutcome {
    pub checkpoint_id: String,
    pub restored: Vec<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct ResolvedCheckpoint {
    pub checkpoint_id: CheckpointId,
    pub run_id: String,
    pub tool_call_id: Option<String>,
}

pub(crate) async fn session_run_ids(
    core: &AppCore,
    session_id: &SessionId,
) -> Result<Vec<String>, AppError> {
    let events = core
        .store()?
        .replay_events(session_id, 1, usize::MAX)
        .await?;
    let mut seen = BTreeSet::new();
    let mut order = Vec::new();
    for envelope in events {
        let run = envelope.run_id.as_str().to_string();
        if seen.insert(run.clone()) {
            order.push(run);
        }
        if let AgentEvent::CheckpointCreated { checkpoint_id, .. } = envelope.payload {
            if let Some((run_id, _)) = checkpoint_id.as_str().split_once('/') {
                if seen.insert(run_id.to_string()) {
                    order.push(run_id.to_string());
                }
            }
        }
    }
    Ok(order)
}

pub(crate) fn run_checkpoints(
    service: &CheckpointService,
    run_ids: &[String],
) -> Vec<RunCheckpoint> {
    run_ids
        .iter()
        .filter_map(|run_id| service.list_changes(run_id))
        .collect()
}

pub(crate) fn summaries_from_runs(runs: &[RunCheckpoint]) -> Vec<CheckpointSummary> {
    let mut out = Vec::new();
    for run in runs {
        for change in &run.changes {
            let files: Vec<String> = change
                .files
                .iter()
                .map(|file| file.relative_path.clone())
                .collect();
            out.push(CheckpointSummary {
                checkpoint_id: format!("{}/{}", run.run_id, change.tool_call_id),
                run_id: run.run_id.clone(),
                tool_call_id: Some(change.tool_call_id.clone()),
                created_at_ms: run.created_at_ms,
                files,
            });
        }
        let files: Vec<String> = run
            .changes
            .iter()
            .flat_map(|change| change.files.iter().map(|file| file.relative_path.clone()))
            .collect();
        if !files.is_empty() || !run.changes.is_empty() {
            out.push(CheckpointSummary {
                checkpoint_id: run.run_id.clone(),
                run_id: run.run_id.clone(),
                tool_call_id: None,
                created_at_ms: run.created_at_ms,
                files,
            });
        }
    }
    out
}

pub(crate) fn session_changed_paths(runs: &[RunCheckpoint]) -> BTreeSet<String> {
    runs.iter()
        .flat_map(|run| {
            run.changes.iter().flat_map(|change| {
                change
                    .files
                    .iter()
                    .map(|file| file.relative_path.replace('\\', "/"))
            })
        })
        .collect()
}

pub(crate) fn first_snapshots(runs: &[RunCheckpoint]) -> Vec<FileSnapshot> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for run in runs {
        for change in &run.changes {
            for file in &change.files {
                let key = file.relative_path.replace('\\', "/");
                if seen.insert(key) {
                    out.push(file.clone());
                }
            }
        }
    }
    out
}

pub(crate) fn resolve_spec(
    listed: &[CheckpointSummary],
    spec: &str,
) -> Result<ResolvedCheckpoint, AppError> {
    let spec = spec.trim();
    if spec.is_empty() {
        return Err(AppError::CheckpointNotFound(spec.into()));
    }
    if let Some(hit) = listed.iter().find(|item| item.checkpoint_id == spec) {
        return Ok(resolved_from(hit));
    }
    let by_call: Vec<_> = listed
        .iter()
        .filter(|item| item.tool_call_id.as_deref() == Some(spec))
        .collect();
    match by_call.as_slice() {
        [only] => return Ok(resolved_from(only)),
        [] => {}
        many => {
            return Err(AppError::AmbiguousCheckpoint {
                prefix: spec.into(),
                matches: many
                    .iter()
                    .map(|item| item.checkpoint_id.as_str())
                    .collect::<Vec<_>>()
                    .join(", "),
            });
        }
    }
    let prefixes: Vec<_> = listed
        .iter()
        .filter(|item| item.checkpoint_id.starts_with(spec))
        .collect();
    match prefixes.as_slice() {
        [only] => Ok(resolved_from(only)),
        [] => Err(AppError::CheckpointNotFound(spec.into())),
        many => Err(AppError::AmbiguousCheckpoint {
            prefix: spec.into(),
            matches: many
                .iter()
                .map(|item| item.checkpoint_id.as_str())
                .collect::<Vec<_>>()
                .join(", "),
        }),
    }
}

fn resolved_from(summary: &CheckpointSummary) -> ResolvedCheckpoint {
    ResolvedCheckpoint {
        checkpoint_id: CheckpointId::from(summary.checkpoint_id.as_str()),
        run_id: summary.run_id.clone(),
        tool_call_id: summary.tool_call_id.clone(),
    }
}

pub(crate) async fn perform_rollback(
    service: &CheckpointService,
    resolved: &ResolvedCheckpoint,
    roots: &[PathBuf],
) -> Result<Vec<FileSnapshot>, AppError> {
    // 登记时已规范化的 root 不能因当前文件系统解析出新位置而扩大授权范围。
    for root in roots {
        let canonical = WorkspaceService::canonicalize_root(root)
            .map_err(|error| CheckpointError::PathEscape(error.to_string()))?;
        if canonical != *root {
            return Err(CheckpointError::PathEscape(format!(
                "registered workspace root changed: {}",
                root.display()
            ))
            .into());
        }
    }

    let restored = service
        .rollback_checked(
            &resolved.run_id,
            resolved.tool_call_id.as_deref(),
            |relative, recorded| validate_rollback_target(roots, relative, recorded),
        )
        .await?;
    Ok(restored)
}

fn validate_rollback_target(
    roots: &[PathBuf],
    relative: &str,
    recorded: Option<&Path>,
) -> Result<(), CheckpointError> {
    let recorded = recorded.filter(|path| path.is_absolute()).ok_or_else(|| {
        CheckpointError::PathEscape(format!("{relative}: missing absolute rollback target"))
    })?;
    let expected = pawork_policy::resolve_workspace_path(roots, relative)
        .map_err(|error| CheckpointError::PathEscape(format!("{relative}: {error}")))?;
    let actual = pawork_policy::canonicalize_platform(recorded).map_err(|error| {
        CheckpointError::PathEscape(format!("{relative}: cannot resolve recorded target: {error}"))
    })?;
    if actual != expected.absolute {
        return Err(CheckpointError::PathEscape(format!(
            "{relative}: recorded rollback target differs from workspace path"
        )));
    }

    // 原子写与删除直接操作目录项，末段符号链接的 canonical 目标不能代替它。
    let (parent, name) = recorded.parent().zip(recorded.file_name()).ok_or_else(|| {
        CheckpointError::PathEscape(format!("{relative}: recorded target is not a file path"))
    })?;
    let parent = pawork_policy::canonicalize_platform(parent).map_err(|error| {
        CheckpointError::PathEscape(format!(
            "{relative}: cannot resolve recorded target parent: {error}"
        ))
    })?;
    if parent.join(name) != expected.absolute {
        return Err(CheckpointError::PathEscape(format!(
            "{relative}: recorded directory entry differs from workspace path"
        )));
    }
    Ok(())
}

pub(crate) async fn persist_rolled_back(
    core: &AppCore,
    session_id: &SessionId,
    resolved: &ResolvedCheckpoint,
) -> Result<(), AppError> {
    let run_id = RunId::from(resolved.run_id.as_str());
    let mut sequence = core.next_sequence(session_id).await?;
    core.append_payload(
        session_id,
        &run_id,
        &mut sequence,
        AgentEvent::CheckpointRolledBack {
            checkpoint_id: resolved.checkpoint_id.clone(),
        },
    )
    .await
    .map(|_| ())
}

#[cfg(all(test, unix))]
mod tests {
    use std::sync::Arc;

    use async_trait::async_trait;
    use pawork_domain::{AgentEvent, ApprovalDecision, CancellationToken};
    use pawork_storage::blob::{ArtifactStore, CheckpointError, CheckpointService};
    use pawork_storage::session::SessionStore;
    use pawork_testkit::{MockProvider, MockScript};

    use super::{perform_rollback, ResolvedCheckpoint};
    use crate::testsupport::{user_hello, RecordingEvents};
    use crate::{AppCore, AppError, ApprovalAsk, ApprovalMode, ApprovalPromptHost};

    struct ApproveWrites;

    #[async_trait]
    impl ApprovalPromptHost for ApproveWrites {
        async fn decide(&self, _ask: &ApprovalAsk, _cancel: CancellationToken) -> ApprovalDecision {
            ApprovalDecision::ApprovedOnce
        }
    }

    #[tokio::test]
    async fn rollback_refuses_when_registered_root_resolves_elsewhere() {
        use std::fs;
        use std::os::unix::fs::symlink;

        let sandbox = tempfile::tempdir().unwrap();
        let root = sandbox.path().join("workspace");
        let outside = sandbox.path().join("outside");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&outside).unwrap();
        let roots = [pawork_workspace::WorkspaceService::canonicalize_root(&root).unwrap()];
        let outside_file = outside.join("notes.txt");
        fs::write(root.join("notes.txt"), "snapshot").unwrap();
        fs::write(&outside_file, "outside").unwrap();

        let artifacts = ArtifactStore::open(sandbox.path().join("artifacts"))
            .await
            .unwrap();
        let service = CheckpointService::open(artifacts.clone()).await.unwrap();
        service
            .snapshot_before_write("run", "call", &roots, "notes.txt")
            .await
            .unwrap();
        fs::rename(&root, sandbox.path().join("moved")).unwrap();
        symlink(&outside, &root).unwrap();

        let checkpoint = ResolvedCheckpoint {
            checkpoint_id: pawork_domain::CheckpointId::from("run"),
            run_id: "run".into(),
            tool_call_id: Some("call".into()),
        };
        let result = perform_rollback(&service, &checkpoint, &roots).await;
        assert_eq!(fs::read_to_string(outside_file).unwrap(), "outside");
        assert!(matches!(
            result,
            Err(AppError::Checkpoint(CheckpointError::PathEscape(_)))
        ));
        artifacts.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn rollback_refuses_when_policy_and_recorded_target_diverge() {
        use std::fs;
        use std::os::unix::fs::symlink;

        let sandbox = tempfile::tempdir().unwrap();
        let primary = sandbox.path().join("primary");
        let fallback = sandbox.path().join("fallback");
        let outside = sandbox.path().join("outside");
        let recorded_parent = primary.join("original");
        let alias = primary.join("alias");
        let relative = "alias/notes.txt";
        let fallback_file = fallback.join(relative);
        let outside_file = outside.join("notes.txt");
        let safe_file = primary.join("safe.txt");
        for dir in [&recorded_parent, &fallback.join("alias"), &outside] {
            fs::create_dir_all(dir).unwrap();
        }
        symlink(&recorded_parent, &alias).unwrap();
        fs::write(recorded_parent.join("notes.txt"), "snapshot").unwrap();
        fs::write(&fallback_file, "fallback").unwrap();
        fs::write(&outside_file, "outside").unwrap();
        fs::write(&safe_file, "before").unwrap();

        let roots = [primary, fallback];
        let artifacts = ArtifactStore::open(sandbox.path().join("artifacts")).await.unwrap();
        let service = CheckpointService::open(artifacts.clone()).await.unwrap();
        service.snapshot_before_write("run", "first", &roots, relative).await.unwrap();
        service.snapshot_before_write("run", "last", &roots, "safe.txt").await.unwrap();
        fs::write(&safe_file, "after").unwrap();

        fs::remove_file(&alias).unwrap();
        symlink(&outside, &alias).unwrap();
        fs::rename(&recorded_parent, sandbox.path().join("moved")).unwrap();
        symlink(&outside, &recorded_parent).unwrap();
        let current = pawork_policy::resolve_workspace_path(&roots, relative).unwrap();
        assert_eq!(current.absolute, fallback_file.canonicalize().unwrap());

        let checkpoint = ResolvedCheckpoint {
            checkpoint_id: pawork_domain::CheckpointId::from("run"),
            run_id: "run".into(),
            tool_call_id: None,
        };
        let result = perform_rollback(&service, &checkpoint, &roots).await;
        assert_eq!(fs::read_to_string(outside_file).unwrap(), "outside");
        assert_eq!(fs::read_to_string(fallback_file).unwrap(), "fallback");
        assert_eq!(fs::read_to_string(safe_file).unwrap(), "after");
        assert!(matches!(
            result,
            Err(AppError::Checkpoint(CheckpointError::PathEscape(_)))
        ));
        artifacts.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn rollback_refuses_when_parent_dir_now_symlinks_outside_root() {
        let workspace = tempfile::tempdir().expect("workspace");
        let outside = tempfile::tempdir().expect("outside");
        let dir = workspace.path().join("dir");
        std::fs::create_dir(&dir).expect("mkdir");
        std::fs::write(dir.join("notes.txt"), "original").expect("original");
        std::fs::write(outside.path().join("notes.txt"), "outside").expect("outside");

        let store_dir = tempfile::tempdir().expect("store");
        let (store, _) = SessionStore::open(store_dir.path().join("session.db"))
            .await
            .expect("store");
        let provider = MockProvider::sequence(vec![
            MockScript::new()
                .tool_call(
                    "write_file",
                    serde_json::json!({"path": "dir/notes.txt", "content": "hello-write"}),
                )
                .complete_with(pawork_domain::StopReason::ToolUse),
            MockScript::new().text("wrote notes").complete(),
        ]);
        let mut core = AppCore::from_parts(
            Arc::new(provider),
            None,
            pawork_domain::ModelId::from("model-1"),
            pawork_domain::ProviderId::from("mock"),
            Some(store),
        );
        core.open_checkpoints(store_dir.path().join("artifacts"))
            .await
            .expect("artifacts");
        core.configure_approval(ApprovalMode::AskForWrites, true, Arc::new(ApproveWrites));
        core.attach_workspace(workspace.path()).expect("attach");
        let session = core.create_session("rollback").await.expect("create");
        core.chat_turn(
            &session,
            vec![user_hello()],
            &RecordingEvents::default(),
            CancellationToken::new(),
        )
        .await
        .expect("turn");
        assert_eq!(
            std::fs::read_to_string(dir.join("notes.txt")).expect("written"),
            "hello-write"
        );
        let listed = core.list_checkpoints(&session).await.expect("list");
        let spec = listed
            .iter()
            .find(|item| item.files.iter().any(|file| file == "dir/notes.txt"))
            .expect("checkpoint")
            .checkpoint_id
            .clone();

        // 快照之后父目录被换成指向工作区外的 symlink。
        let moved = workspace.path().join("dir.moved");
        std::fs::rename(&dir, &moved).expect("move dir");
        std::os::unix::fs::symlink(outside.path(), &dir).expect("symlink dir");

        let error = core
            .rollback(&session, &spec)
            .await
            .expect_err("rollback must refuse");
        assert!(
            matches!(
                &error,
                AppError::Checkpoint(CheckpointError::PathEscape(path))
                    if path.starts_with("dir/notes.txt")
            ),
            "{error}"
        );
        assert_eq!(
            std::fs::read_to_string(outside.path().join("notes.txt")).expect("outside intact"),
            "outside"
        );
        let events = core
            .store()
            .expect("store")
            .replay_events(&session, 1, usize::MAX)
            .await
            .expect("replay");
        assert!(!events.iter().any(|envelope| {
            matches!(
                envelope.payload,
                AgentEvent::CheckpointRolledBack { .. }
            )
        }));

        // 目录恢复后同一 checkpoint 仍可回滚，拒绝只针对越界。
        std::fs::remove_file(&dir).expect("drop symlink");
        std::fs::rename(&moved, &dir).expect("restore dir");
        core.rollback(&session, &spec).await.expect("rollback");
        assert_eq!(
            std::fs::read_to_string(dir.join("notes.txt")).expect("restored"),
            "original"
        );

        core.shutdown().await.expect("shutdown");
    }
}
