//! 生产 `LoopContext`：策略预判 + 审批宿主 + `ToolScheduler`。
//!
//! AskUser 由 [`crate::approval::ApprovalPromptHost`] 决策；Allow 传 `None`
//! 给 scheduler，避免 S2「Allow 后再 resolve」钩子把只读工具也弹出来。

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use pawork_domain::{
    ApprovalDecision, CancellationToken, ContentPart, ErrorContext, EventId, EventSequence,
    MessageId, RequestId, RunId, TextContent, ToolCallId, ToolDescriptor, WorkspaceId,
};
use pawork_domain::{
    ToolError, ToolEventSink, ToolExecutionContext, ToolRequest, ToolResult, ToolStreamEvent,
};
use pawork_engine::{
    ApprovalGate, AutoCompactionReason, CompactionOutcome, LoopContext, LoopEventEmitter,
    PendingToolInvocation, ToolCallResult, WriteCheckpoint,
};
use pawork_policy::{
    ApprovalMode, ApprovalPrompt, PolicyDecision, PolicyEngine, PolicyInput, RiskLevel,
};
use pawork_storage::blob::ArtifactStore;
use pawork_storage::blob::CheckpointService;
use pawork_storage::session::{
    CompactionEngine, CompactionReason as SessionCompactionReason, RetentionInputs,
    RetentionMessage, RetentionToolCall, SessionStore, ToolCallRetentionState,
};
use pawork_tools::ToolScheduler;

use crate::approval::{
    preview_for_tool, relative_path_from_input, ApprovalAsk, ApprovalPromptHost,
    PreApprovedResolver,
};
use crate::checkpoint;

pub(crate) struct SessionLoopCtx<'a> {
    pub subagents: Option<&'a crate::subagents::SubagentRun<'a>>,
    pub parent_tool_run: Option<RunId>,
    pub scheduler: Arc<ToolScheduler>,
    pub workspace_id: WorkspaceId,
    pub run_id: RunId,
    pub next_message: &'a AtomicU64,
    pub next_request: &'a AtomicU64,
    pub policy: PolicyEngine,
    pub approval_mode: ApprovalMode,
    pub workspace_trusted: bool,
    pub descriptors: Vec<ToolDescriptor>,
    pub approval_host: Arc<dyn ApprovalPromptHost>,
    /// 压缩回调需要的持久化宿主；测试替身可为 None（engine 退回消息层压缩）。
    pub store: Option<&'a SessionStore>,
    pub session_id: Option<pawork_domain::SessionId>,
    pub token_estimator: Option<Arc<dyn pawork_storage::session::TokenEstimator>>,
    pub checkpoints: Option<CheckpointService>,
    pub artifacts: Option<ArtifactStore>,
    pub workspace_roots: Vec<PathBuf>,
    /// CU-10 #5：本 Run 的 computer_native bind/launch 是否等待 GUI 目标
    /// 审批（同锁谓词 + Condvar 唤醒，见 NativeControl 文档）。
    pub wait_target_approval: bool,
    /// CU-10 #5：目标台账宿主（等待 GUI 审批用）。与 GUI handler 共用
    /// AppCore.native，不建第二本台账。
    pub native: Arc<dyn pawork_computer_use::NativeControl>,
}

struct ForwardingSink<'a> {
    tool_call_id: ToolCallId,
    events: LoopEventEmitter<'a>,
}

#[async_trait]
impl ToolEventSink for ForwardingSink<'_> {
    async fn emit(&self, event: ToolStreamEvent) -> Result<(), ToolError> {
        self.events
            .emit_tool_event(self.tool_call_id.clone(), event)
            .await
            .map_err(|error| ToolError {
                kind: pawork_domain::ToolErrorKind::Internal,
                message: error.to_string(),
                retryable: false,
                retry_after_ms: None,
            })
    }
}

#[async_trait]
impl LoopContext for SessionLoopCtx<'_> {
    async fn execute_tools(
        &self,
        calls: Vec<PendingToolInvocation>,
        events: LoopEventEmitter<'_>,
        cancel: CancellationToken,
    ) -> Vec<ToolCallResult> {
        let mut results = Vec::with_capacity(calls.len());
        let mut batch = Vec::new();
        for call in calls {
            if self.is_serial(&call) {
                if !batch.is_empty() {
                    results.extend(
                        self.execute_batch(
                            std::mem::take(&mut batch),
                            events.clone(),
                            cancel.clone(),
                        )
                        .await,
                    );
                }
                results.extend(
                    self.execute_batch(vec![call], events.clone(), cancel.clone())
                        .await,
                );
            } else {
                batch.push(call);
            }
        }
        if !batch.is_empty() {
            results.extend(self.execute_batch(batch, events, cancel.clone()).await);
        }
        results
    }

    async fn request_approval(
        &self,
        calls: &[PendingToolInvocation],
        already_approved_for_run: bool,
        events: LoopEventEmitter<'_>,
        cancel: CancellationToken,
    ) -> Result<Vec<ApprovalGate>, pawork_engine::EngineError> {
        let mut batch_approved = already_approved_for_run;
        let mut gates = Vec::with_capacity(calls.len());
        for call in calls {
            let Some(descriptor) = self
                .descriptors
                .iter()
                .find(|item| item.name == call.name)
                .cloned()
            else {
                gates.push(ApprovalGate::NotRequired);
                continue;
            };
            let decision = decide_policy(
                &self.policy,
                &descriptor,
                &call.arguments,
                self.workspace_trusted,
                self.approval_mode,
            );
            match decision {
                PolicyDecision::AskUser { prompt } => {
                    events
                        .emit(pawork_domain::AgentEvent::ToolApprovalRequested {
                            tool_call_id: call.tool_call_id.clone(),
                            reason: format!("tool `{}` requires approval", call.name),
                        })
                        .await?;
                    if batch_approved {
                        gates.push(ApprovalGate::Asked(ApprovalDecision::ApprovedForRun));
                        continue;
                    }
                    let ask = ApprovalAsk {
                        run_id: self.run_id.clone(),
                        session_id: self.session_id.clone(),
                        tool_name: call.name.clone(),
                        tool_call_id: call.tool_call_id.clone(),
                        relative_path: relative_path_from_input(&call.arguments),
                        message: prompt.message,
                        risk: prompt.risk,
                        preview: preview_for_tool(
                            &call.name,
                            &call.arguments,
                            &self.workspace_roots,
                        ),
                    };
                    let answered = self.approval_host.decide(&ask, cancel.clone()).await;
                    if matches!(answered, ApprovalDecision::ApprovedForRun) {
                        batch_approved = true;
                    }
                    gates.push(ApprovalGate::Asked(answered));
                }
                PolicyDecision::Allow
                | PolicyDecision::AllowWithConstraints { .. }
                | PolicyDecision::Deny { .. } => gates.push(ApprovalGate::NotRequired),
            }
        }
        Ok(gates)
    }

    fn next_message_id(&self) -> MessageId {
        let n = self.next_message.fetch_add(1, Ordering::Relaxed);
        MessageId::from(format!("msg-{}-{n}", self.run_id.as_str()))
    }

    fn next_request_id(&self) -> RequestId {
        let n = self.next_request.fetch_add(1, Ordering::Relaxed);
        RequestId::from(format!("req-{}-{n}", self.run_id.as_str()))
    }

    /// 压缩回调：session 侧 fork recovery branch + 产出压缩快照，回传元数据。
    ///
    /// 无持久化宿主（测试替身）时返回 `Ok(None)`，engine 退回纯消息层压缩；
    /// storage 侧失败显式映射为 [`EngineError::sink`]，不静默吞掉。
    async fn compact_history(
        &self,
        reason: AutoCompactionReason,
        summary_text: &str,
        cancel: CancellationToken,
    ) -> Result<Option<CompactionOutcome>, pawork_engine::EngineError> {
        let (Some(store), Some(session_id), Some(estimator)) = (
            self.store,
            self.session_id.clone(),
            self.token_estimator.clone(),
        ) else {
            return Ok(None);
        };
        let session_reason = match reason {
            AutoCompactionReason::Manual => SessionCompactionReason::Manual,
            AutoCompactionReason::HistorySoftLimit => SessionCompactionReason::HistorySoftLimit,
            AutoCompactionReason::InputBudgetExceeded => {
                SessionCompactionReason::InputBudgetExceeded
            }
        };

        let active_branch = store
            .get_session(&session_id)
            .await
            .map_err(|error| {
                pawork_engine::EngineError::sink(format!(
                    "history compaction failed to load session: {error}"
                ))
            })?
            .active_branch;
        // 从 active branch 祖先链构建保留策略输入（不是全 session replay）。
        let events = store
            .events_on_lineage(&session_id, &active_branch, 1, usize::MAX)
            .await
            .map_err(|error| {
                pawork_engine::EngineError::sink(format!(
                    "history compaction failed to read lineage: {error}"
                ))
            })?;
        // 只对当前可见消息决定切点；之前已经折叠的历史仍留在原始事件中。
        let compacted_through = events
            .iter()
            .filter_map(|event| match event.payload {
                pawork_domain::AgentEvent::CompactionCompleted {
                    compacted_through, ..
                } => Some(compacted_through),
                _ => None,
            })
            .max()
            .unwrap_or(EventSequence::new(0));
        let mut inputs = RetentionInputs::default();
        let mut started_tools: std::collections::BTreeMap<
            pawork_domain::ToolCallId,
            (EventId, bool),
        > = Default::default();
        for envelope in &events {
            match &envelope.payload {
                pawork_domain::AgentEvent::MessageCommitted { message }
                    if envelope.sequence > compacted_through =>
                {
                    inputs.messages.push(RetentionMessage {
                        event_id: envelope.event_id.clone(),
                        message: message.clone(),
                    });
                }
                pawork_domain::AgentEvent::ToolCallStarted { tool_call_id, .. } => {
                    started_tools.insert(tool_call_id.clone(), (envelope.event_id.clone(), false));
                }
                pawork_domain::AgentEvent::ToolExecutionCompleted { tool_call_id, .. } => {
                    if let Some(entry) = started_tools.get_mut(tool_call_id) {
                        entry.1 = true;
                    }
                }
                _ => {}
            }
        }
        for (event_id, completed) in started_tools.into_values() {
            inputs.tool_calls.push(RetentionToolCall {
                event_id,
                state: if completed {
                    ToolCallRetentionState::Completed
                } else {
                    ToolCallRetentionState::Pending
                },
            });
        }

        // 至少保留 RETAINED_MESSAGES 条，storage 与 engine 共用 domain 的
        // 完整工具交互切点；保留集仍为连续后缀，单一水位可以兑现。
        // R-18：宿主持久写入前检查取消——取消期间不得建 recovery
        // branch / 快照，手动入口如实返回取消。
        if cancel.is_cancelled() {
            return Err(pawork_domain::ProviderError::cancelled(
                "compaction cancelled before host commit",
            )
            .into());
        }
        let engine = CompactionEngine::with_policy(
            store,
            pawork_storage::session::RetentionPolicy {
                retained_turns: 0,
                retained_messages: crate::RETAINED_MESSAGES as u32,
                ..Default::default()
            },
            estimator,
        );
        let result = engine
            .compact(
                &session_id,
                &active_branch,
                session_reason,
                summary_text,
                &inputs,
            )
            .await
            .map_err(|error| {
                pawork_engine::EngineError::sink(format!("history compaction failed: {error}"))
            })?;
        let retained_event_ids: std::collections::HashSet<&pawork_domain::EventId> =
            result.decision.retained_event_ids.iter().collect();
        Ok(Some(CompactionOutcome {
            source_event_count: result.total_events as u64,
            // 折叠水位 = 被折叠（未保留）消息提交事件的最大 sequence；
            // 保留尾部与摘要（新 sequence）不受影响。无折叠时为 0（projection 不删）。
            compacted_through: events
                .iter()
                .filter(|envelope| {
                    matches!(
                        &envelope.payload,
                        pawork_domain::AgentEvent::MessageCommitted { .. }
                    ) && !retained_event_ids.contains(&envelope.event_id)
                })
                .map(|envelope| envelope.sequence)
                .max()
                .unwrap_or(EventSequence::new(0)),
        }))
    }

    async fn snapshot_write_tools(
        &self,
        calls: &[PendingToolInvocation],
        events: LoopEventEmitter<'_>,
        cancel: CancellationToken,
    ) -> Vec<WriteCheckpoint> {
        let Some(checkpoints) = self.checkpoints.as_ref() else {
            return Vec::new();
        };
        if self.workspace_roots.is_empty() {
            return Vec::new();
        }
        checkpoint::snapshot_write_tools(
            checkpoints,
            &self.run_id,
            &self.workspace_roots,
            calls,
            events,
            cancel,
        )
        .await
    }
}

impl SessionLoopCtx<'_> {
    fn is_serial(&self, call: &PendingToolInvocation) -> bool {
        self.descriptors
            .iter()
            .find(|item| item.name == call.name)
            .is_some_and(|descriptor| !descriptor.supports_concurrency)
    }

    async fn execute_batch(
        &self,
        calls: Vec<PendingToolInvocation>,
        events: LoopEventEmitter<'_>,
        cancel: CancellationToken,
    ) -> Vec<ToolCallResult> {
        let jobs = calls.into_iter().map(|call| {
            let scheduler = self.scheduler.clone();
            let workspace_id = self.workspace_id.clone();
            let run_id = if matches!(call.name.as_str(), "browser" | "terminal") {
                self.parent_tool_run
                    .clone()
                    .unwrap_or_else(|| self.run_id.clone())
            } else {
                self.run_id.clone()
            };
            let events = events.clone();
            let cancel = cancel.clone();
            let policy = self.policy.clone();
            let approval_mode = self.approval_mode;
            let workspace_trusted = self.workspace_trusted;
            let descriptors = self.descriptors.clone();
            async move {
                // A model may invent a call even when its definition was withheld.
                // Apply the same per-run boundary before every special dispatch.
                if !descriptors
                    .iter()
                    .any(|descriptor| descriptor.name == call.name)
                {
                    return crate::subagents::denied_call(call, "this model cannot use this tool");
                }
                if call.name == "read_artifact" {
                    return self.read_artifact(call).await;
                }
                if let Some(subagents) = self.subagents {
                    if crate::subagents::is_agent_tool(&call.name) {
                        return subagents.execute(call, events, cancel).await;
                    }
                }
                let capture_output = call.name == "run_command";
                let mut result = execute_one(
                    &scheduler,
                    workspace_id,
                    run_id,
                    call,
                    events.clone(),
                    cancel,
                    &policy,
                    approval_mode,
                    workspace_trusted,
                    &descriptors,
                    self.wait_target_approval,
                    &self.native,
                )
                .await;
                if capture_output {
                    crate::tool_output::capture_run_output(
                        self.artifacts.as_ref(),
                        self.session_id.as_ref(),
                        &self.workspace_id,
                        events,
                        &mut result,
                    )
                    .await;
                }
                result
            }
        });
        futures::future::join_all(jobs).await
    }
}

pub(crate) fn decide_policy(
    policy: &PolicyEngine,
    descriptor: &ToolDescriptor,
    input: &serde_json::Value,
    trusted: bool,
    approval_mode: ApprovalMode,
) -> PolicyDecision {
    let mut decision = policy.decide(&PolicyInput {
        capability: descriptor.capability.clone(),
        input: input.clone(),
        trusted,
        allowed_in_untrusted_workspace: descriptor.allowed_in_untrusted_workspace,
        approval_mode,
    });
    if descriptor.requires_approval && !matches!(decision, PolicyDecision::Deny { .. }) {
        decision = PolicyDecision::AskUser {
            prompt: ApprovalPrompt {
                message: format!("tool `{}` requires explicit approval", descriptor.name),
                risk: RiskLevel::Moderate,
            },
        };
    }
    decision
}

async fn execute_one(
    scheduler: &ToolScheduler,
    workspace_id: WorkspaceId,
    run_id: RunId,
    call: PendingToolInvocation,
    events: LoopEventEmitter<'_>,
    cancel: CancellationToken,
    policy: &PolicyEngine,
    approval_mode: ApprovalMode,
    workspace_trusted: bool,
    descriptors: &[ToolDescriptor],
    wait_target_approval: bool,
    native: &Arc<dyn pawork_computer_use::NativeControl>,
) -> ToolCallResult {
    let request = ToolRequest {
        tool_call_id: call.tool_call_id.clone(),
        input: call.arguments.clone(),
    };
    let wait_scope =
        pawork_computer_use::target::Scope::new(workspace_id.as_str(), run_id.as_str());
    let context = ToolExecutionContext {
        workspace_id,
        run_id,
        working_directory: None,
    };
    let sink = ForwardingSink {
        tool_call_id: call.tool_call_id.clone(),
        events,
    };
    let preapproved = descriptors
        .iter()
        .find(|item| item.name == call.name)
        .is_some_and(|descriptor| {
            matches!(
                decide_policy(
                    policy,
                    descriptor,
                    &call.arguments,
                    workspace_trusted,
                    approval_mode,
                ),
                PolicyDecision::AskUser { .. }
            )
        });
    let resolver = PreApprovedResolver;
    let approval = if preapproved {
        Some(&resolver as &dyn pawork_tools::ApprovalResolver)
    } else {
        None
    };
    // CU-10 #5：显式 opt-in 的 CLI Run 经 GUI Host 等待目标审批。只对
    // computer_native 的 bind/launch 生效；request / discover / 其它动作
    // 不等。等待在 scheduler 前、Policy 与通用审批之后，不占工具执行
    // 的 25 秒预算；grant / revoke / close_scope / Run 取消都能结束等待，
    // 结束后至多进入一次现有 execute_named，由 bind/launch 自行收口。
    if wait_target_approval && call.name == "computer_native" {
        if let Some(bundle_id) = computer_native_wait_bundle(&call.arguments) {
            let scope = wait_scope;
            let native = Arc::clone(native);
            let wait_cancel = cancel.clone();
            let _ = tokio::task::spawn_blocking(move || {
                native.wait_for_requested_grant(&scope, &bundle_id, &|| wait_cancel.is_cancelled());
            })
            .await;
        }
    }
    let mut result = match scheduler
        .execute_named(&call.name, request, context, cancel, approval, &sink)
        .await
    {
        Ok(result) => result,
        Err(error) => ToolResult::failure(ErrorContext::from(error)),
    };
    fill_error_content(&mut result);
    ToolCallResult {
        tool_call_id: call.tool_call_id,
        tool_name: call.name,
        arguments: call.arguments,
        result,
    }
}

/// computer_native 是否为需要等待 GUI 目标审批的 bind/launch 调用；
/// 返回其 bundle id。其它动作（含 request / discover）返回 None。
fn computer_native_wait_bundle(arguments: &serde_json::Value) -> Option<String> {
    let action = arguments.get("action")?.as_str()?;
    if action != "bind" && action != "launch" {
        return None;
    }
    arguments.get("bundle_id")?.as_str().map(str::to_string)
}

fn fill_error_content(result: &mut ToolResult) {
    if !result.is_error() || !result.content.is_empty() {
        return;
    }
    if let Some(error) = &result.error {
        result.content = vec![ContentPart::Text(TextContent {
            text: error.message.clone(),
        })];
    }
}
