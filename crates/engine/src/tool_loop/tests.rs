//! `run_session` / `run_manual_compaction` 既有定向测试（自原 `tool_loop.rs` 迁入）。

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use pawork_domain::{
    AgentEvent, AgentEventEnvelope, ApprovalDecision, ArtifactId, ArtifactReference,
    CancellationToken, CheckpointId, ContentPart, ErrorCategory, ErrorContext, EventId,
    EventSequence, ImageContent, ImageSource, Message, MessageId, MessageRole, ModelId, ProviderId,
    RequestId, RunId, SessionId, StopReason, TextContent, Timestamp, TokenUsage, ToolCallContent,
    ToolCallId, ToolResultContent, WorkspaceId,
};
use pawork_domain::{
    AgentTool, CanonicalModelRequest, ModelProvider, ModelResponseSummary, ProviderError,
    ProviderEventSink, ProviderStreamEvent, ToolDefinition, ToolError, ToolErrorKind,
    ToolEventSink, ToolExecutionContext, ToolRequest, ToolResult, ToolStreamEvent,
};
use pawork_testkit::{MockProvider, MockScript, MockTool};

use crate::appender::ToolCallResult;
use crate::assemble_request_with_tools;
use crate::context::{
    AutoCompactionReason, ContextBudget, ContextLimits, ExplicitResource, HeuristicEstimator,
    InjectedLayer, TokenEstimator, ToolSchema, TurnContext,
};
use crate::event::{AgentEventSink, EngineError, LoopEventEmitter};
use crate::session_turn::SessionTurn;

use super::*;

#[derive(Default)]
struct RecordingEvents(Mutex<Vec<AgentEventEnvelope>>);

impl RecordingEvents {
    fn snapshot(&self) -> Vec<AgentEventEnvelope> {
        self.0.lock().expect("events mutex").clone()
    }

    fn types(&self) -> Vec<&'static str> {
        self.snapshot()
            .into_iter()
            .map(|envelope| event_type(&envelope.payload))
            .collect()
    }
}

#[async_trait]
impl AgentEventSink for RecordingEvents {
    async fn emit(&self, envelope: AgentEventEnvelope) -> Result<(), EngineError> {
        self.0.lock().expect("events mutex").push(envelope);
        Ok(())
    }
}

#[derive(Clone)]
struct RecordingProvider {
    inner: MockProvider,
    requests: Arc<Mutex<Vec<CanonicalModelRequest>>>,
}

impl RecordingProvider {
    fn new(inner: MockProvider) -> Self {
        Self {
            inner,
            requests: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn requests(&self) -> Vec<CanonicalModelRequest> {
        self.requests.lock().expect("requests mutex").clone()
    }
}

#[async_trait]
impl ModelProvider for RecordingProvider {
    fn id(&self) -> ProviderId {
        self.inner.id()
    }

    async fn list_models(
        &self,
        credential: Option<&pawork_domain::ResolvedCredential>,
    ) -> Result<Vec<pawork_domain::ModelDefinition>, ProviderError> {
        self.inner.list_models(credential).await
    }

    async fn stream(
        &self,
        request: &CanonicalModelRequest,
        sink: &dyn ProviderEventSink,
        cancel: CancellationToken,
    ) -> Result<ModelResponseSummary, ProviderError> {
        self.requests
            .lock()
            .expect("requests mutex")
            .push(request.clone());
        self.inner.stream(request, sink, cancel).await
    }
}

struct TestContext {
    tools: Vec<MockTool>,
    msg_counter: AtomicU64,
    req_counter: AtomicU64,
}

impl TestContext {
    fn new(tools: Vec<MockTool>) -> Self {
        Self {
            tools,
            msg_counter: AtomicU64::new(0),
            req_counter: AtomicU64::new(0),
        }
    }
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
                kind: ToolErrorKind::Internal,
                message: error.to_string(),
                retryable: false,
                retry_after_ms: None,
            })
    }
}

async fn execute_one(
    tools: &[MockTool],
    call: PendingToolInvocation,
    events: LoopEventEmitter<'_>,
    cancel: CancellationToken,
) -> ToolCallResult {
    let tool = tools
        .iter()
        .find(|tool| tool.descriptor().name == call.name)
        .cloned();
    let result = if let Some(tool) = tool {
        let request = ToolRequest {
            tool_call_id: call.tool_call_id.clone(),
            input: call.arguments.clone(),
        };
        let context = ToolExecutionContext {
            workspace_id: WorkspaceId::from("ws"),
            run_id: RunId::from("run"),
            working_directory: None,
        };
        let sink = ForwardingSink {
            tool_call_id: call.tool_call_id.clone(),
            events,
        };
        tool.execute(request, context, &sink, cancel)
            .await
            .unwrap_or_else(|error| ToolResult::failure(ErrorContext::from(error)))
    } else {
        ToolResult::failure(ErrorContext {
            category: ErrorCategory::NotFound,
            message: format!("unknown tool {}", call.name),
            retryable: false,
            retry_after_ms: None,
            diagnostics: Default::default(),
        })
    };
    ToolCallResult {
        tool_call_id: call.tool_call_id,
        tool_name: call.name,
        arguments: call.arguments,
        result,
    }
}

#[async_trait]
impl LoopContext for TestContext {
    async fn execute_tools(
        &self,
        calls: Vec<PendingToolInvocation>,
        events: LoopEventEmitter<'_>,
        cancel: CancellationToken,
    ) -> Vec<ToolCallResult> {
        let tools = self.tools.clone();
        let jobs = calls.into_iter().map(|call| {
            let events = events.clone();
            let tools = tools.clone();
            let cancel = cancel.clone();
            async move { execute_one(&tools, call, events, cancel).await }
        });
        futures::future::join_all(jobs).await
    }

    async fn request_approval(
        &self,
        calls: &[PendingToolInvocation],
        _already_approved_for_run: bool,
        _events: LoopEventEmitter<'_>,
        _cancel: CancellationToken,
    ) -> Result<Vec<ApprovalGate>, EngineError> {
        Ok(calls.iter().map(|_| ApprovalGate::NotRequired).collect())
    }

    fn next_message_id(&self) -> MessageId {
        let n = self.msg_counter.fetch_add(1, Ordering::Relaxed);
        MessageId::from(format!("msg-{n}"))
    }

    fn next_request_id(&self) -> RequestId {
        let n = self.req_counter.fetch_add(1, Ordering::Relaxed);
        RequestId::from(format!("req-{n}"))
    }
}

fn user_hello() -> Message {
    Message {
        id: MessageId::from("msg-user"),
        role: MessageRole::User,
        content: vec![ContentPart::Text(TextContent {
            text: "hello".into(),
        })],
        metadata: Default::default(),
    }
}

fn sample_turn() -> SessionTurn {
    SessionTurn {
        session_id: SessionId::from("ses-1"),
        run_id: RunId::from("run-1"),
        provider_id: ProviderId::from("mock"),
        model: ModelId::from("model-1"),
        start_sequence: 1,
        trigger_message: user_hello(),
        timestamp: Timestamp::from_unix_millis(1),
    }
}

fn echo_tool_def() -> ToolDefinition {
    ToolDefinition {
        name: "echo".into(),
        description: "echo".into(),
        input_schema: serde_json::json!({"type": "object"}),
    }
}

fn sample_request(tools: Vec<ToolDefinition>) -> CanonicalModelRequest {
    assemble_request_with_tools(
        RequestId::from("request-1"),
        ModelId::from("model-1"),
        vec![user_hello()],
        tools,
    )
}

fn event_type(event: &AgentEvent) -> &'static str {
    match event {
        AgentEvent::MessageCommitted { message } => match message.role {
            MessageRole::User => "MessageCommitted.user",
            MessageRole::Assistant => "MessageCommitted.assistant",
            MessageRole::Tool => "MessageCommitted.tool",
            MessageRole::System => "MessageCommitted.system",
        },
        AgentEvent::RunStarted { .. } => "RunStarted",
        AgentEvent::ContextPrepared { .. } => "ContextPrepared",
        AgentEvent::ProviderRequestStarted { .. } => "ProviderRequestStarted",
        AgentEvent::AssistantTextDelta { .. } => "AssistantTextDelta",
        AgentEvent::ToolCallStarted { .. } => "ToolCallStarted",
        AgentEvent::ToolCallArgumentsDelta { .. } => "ToolCallArgumentsDelta",
        AgentEvent::ToolApprovalRequested { .. } => "ToolApprovalRequested",
        AgentEvent::ToolApprovalResponded { .. } => "ToolApprovalResponded",
        AgentEvent::ToolExecutionStarted { .. } => "ToolExecutionStarted",
        AgentEvent::ToolExecutionCompleted { .. } => "ToolExecutionCompleted",
        AgentEvent::ToolOutputDelta { .. } => "ToolOutputDelta",
        AgentEvent::UsageUpdated { .. } => "UsageUpdated",
        AgentEvent::RunCompleted { .. } => "RunCompleted",
        AgentEvent::RunCancelled { .. } => "RunCancelled",
        AgentEvent::RunFailed { .. } => "RunFailed",
        AgentEvent::CompactionStarted { .. } => "CompactionStarted",
        AgentEvent::CompactionCompleted { .. } => "CompactionCompleted",
        AgentEvent::CheckpointCreated { .. } => "CheckpointCreated",
        AgentEvent::CheckpointRolledBack { .. } => "CheckpointRolledBack",
        AgentEvent::Diagnostic { .. } => "Diagnostic",
        _ => "other",
    }
}

fn committed_roles(sink: &RecordingEvents) -> Vec<MessageRole> {
    sink.snapshot()
        .into_iter()
        .filter_map(|envelope| match envelope.payload {
            AgentEvent::MessageCommitted { message } => Some(message.role),
            _ => None,
        })
        .collect()
}

fn tool_messages(sink: &RecordingEvents) -> Vec<Message> {
    sink.snapshot()
        .into_iter()
        .filter_map(|envelope| match envelope.payload {
            AgentEvent::MessageCommitted { message } if message.role == MessageRole::Tool => {
                Some(message)
            }
            _ => None,
        })
        .collect()
}

fn user_text(id: &str, text: &str) -> Message {
    Message {
        id: MessageId::from(id),
        role: MessageRole::User,
        content: vec![ContentPart::Text(TextContent { text: text.into() })],
        metadata: Default::default(),
    }
}

fn numbered_messages(count: usize, body: &str) -> Vec<Message> {
    (0..count)
        .map(|n| user_text(&format!("msg-history-{n}"), &format!("turn {n}: {body}")))
        .collect()
}

fn compaction_tool_exchange() -> [Message; 2] {
    let mut call = user_text("call-message", "");
    call.role = MessageRole::Assistant;
    call.content = vec![ContentPart::ToolCall(ToolCallContent {
        id: "read-call".into(),
        name: "read_file".into(),
        arguments: serde_json::json!({"path": "handoff.txt"}),
        raw_arguments: None,
        complete: true,
    })];
    let mut result = user_text("result-message", "");
    result.role = MessageRole::Tool;
    result.content = vec![ContentPart::ToolResult(ToolResultContent {
        tool_call_id: "read-call".into(),
        tool_name: Some("read_file".into()),
        is_error: false,
        content: vec![
            ContentPart::Text(TextContent {
                text: "selected=amber\nacceptance=R1-ORCHID-731\npending=write continuation.txt"
                    .into(),
            }),
            ContentPart::Image(ImageContent {
                source: ImageSource::Base64("DO_NOT_COPY_IMAGE_PAYLOAD".into()),
                media_type: "image/png".into(),
                alt_text: None,
            }),
        ],
        artifacts: vec![ArtifactReference {
            id: "artifact-evidence".into(),
            media_type: "text/plain".into(),
            byte_length: 80,
            content_hash: None,
            label: None,
        }],
        metadata: Default::default(),
    })];
    [call, result]
}

fn request_with_messages(messages: Vec<Message>) -> CanonicalModelRequest {
    assemble_request_with_tools(
        RequestId::from("request-1"),
        ModelId::from("model-1"),
        messages,
        Vec::new(),
    )
}

fn turn_context(
    budget: ContextBudget,
    soft_limit: Option<u64>,
    retained_messages: usize,
) -> TurnContext {
    TurnContext {
        limits: Some(ContextLimits {
            budget,
            history_soft_limit_tokens: soft_limit,
        }),
        estimator: Some(Arc::new(HeuristicEstimator::default())),
        retained_messages,
        injected_layers: Vec::new(),
        explicit_resources: Vec::new(),
    }
}

fn estimate_request_tokens(request: &CanonicalModelRequest) -> u64 {
    let estimator = HeuristicEstimator::default();
    let schemas: Vec<ToolSchema> = request
        .tools
        .iter()
        .map(|tool| ToolSchema {
            name: tool.name.clone(),
            description: tool.description.clone(),
            input_schema: tool.input_schema.clone(),
        })
        .collect();
    estimator.count_tool_schemas(&schemas)
        + request
            .messages
            .iter()
            .map(|message| estimator.count_message(message))
            .sum::<u64>()
        + crate::context::reply_primer_tokens()
}

fn context_prepared_events(sink: &RecordingEvents) -> Vec<(u64, u64)> {
    sink.snapshot()
        .into_iter()
        .filter_map(|envelope| match &envelope.payload {
            AgentEvent::ContextPrepared {
                message_count,
                estimated_input_tokens,
            } => Some((*message_count, *estimated_input_tokens)),
            _ => None,
        })
        .collect()
}

/// 摘要请求（无 tools）返回文本；主请求永远回 tool call，用于长对话仿真。
struct GrowingProvider {
    requests: Arc<Mutex<Vec<CanonicalModelRequest>>>,
    calls: AtomicU64,
}

impl GrowingProvider {
    fn new() -> Self {
        Self {
            requests: Arc::new(Mutex::new(Vec::new())),
            calls: AtomicU64::new(0),
        }
    }

    fn requests(&self) -> Vec<CanonicalModelRequest> {
        self.requests.lock().expect("requests mutex").clone()
    }
}

#[async_trait]
impl ModelProvider for GrowingProvider {
    fn id(&self) -> ProviderId {
        ProviderId::from("mock")
    }

    async fn list_models(
        &self,
        _credential: Option<&pawork_domain::ResolvedCredential>,
    ) -> Result<Vec<pawork_domain::ModelDefinition>, ProviderError> {
        Ok(Vec::new())
    }

    async fn stream(
        &self,
        request: &CanonicalModelRequest,
        sink: &dyn ProviderEventSink,
        _cancel: CancellationToken,
    ) -> Result<ModelResponseSummary, ProviderError> {
        self.requests
            .lock()
            .expect("requests mutex")
            .push(request.clone());
        let stop_reason = if request.tools.is_empty() {
            sink.emit(ProviderStreamEvent::TextDelta(
                "earlier work: fixing the build, constraint: stay pure rust".into(),
            ))
            .await?;
            StopReason::Completed
        } else {
            let n = self.calls.fetch_add(1, Ordering::Relaxed);
            let id = ToolCallId::from(format!("grow-call-{n}"));
            sink.emit(ProviderStreamEvent::ToolCallStarted {
                id: id.clone(),
                name: "grow".into(),
            })
            .await?;
            sink.emit(ProviderStreamEvent::ToolCallArgumentsDelta {
                id: id.clone(),
                json: "{}".into(),
            })
            .await?;
            sink.emit(ProviderStreamEvent::ToolCallCompleted { id })
                .await?;
            StopReason::ToolUse
        };
        sink.emit(ProviderStreamEvent::ResponseCompleted(stop_reason.clone()))
            .await?;
        Ok(ModelResponseSummary {
            stop_reason,
            usage: TokenUsage::default(),
            response_id: None,
            provider_metadata: Default::default(),
        })
    }
}

#[tokio::test]
async fn mock_provider_completes_multi_turn_tool_loop() {
    let provider = RecordingProvider::new(MockProvider::sequence(vec![
        MockScript::new()
            .tool_call("echo", serde_json::json!({"text": "hi"}))
            .usage(TokenUsage {
                input_tokens: 10,
                output_tokens: 2,
                cache_read_tokens: 100,
                cache_write_tokens: 4,
            })
            .complete_with(StopReason::ToolUse),
        MockScript::new()
            .text("done")
            .usage(TokenUsage {
                input_tokens: 20,
                output_tokens: 1,
                cache_read_tokens: 5,
                cache_write_tokens: 8,
            })
            .complete(),
    ]));
    let echo = MockTool::new(
        "echo",
        ToolResult::success(vec![ContentPart::Text(TextContent { text: "hi".into() })]),
    );
    let ctx = TestContext::new(vec![echo]);
    let sink = RecordingEvents::default();

    let summary = run_session(
        &provider,
        {
            let mut request = sample_request(vec![echo_tool_def()]);
            request.session_id = Some(SessionId::from("stale-session"));
            request
        },
        sample_turn(),
        &sink,
        CancellationToken::new(),
        &ctx,
        DEFAULT_MAX_TOOL_ROUNDS,
        TurnContext::default(),
    )
    .await
    .expect("multi-turn loop");

    assert_eq!(summary.stop_reason, StopReason::Completed);
    assert_eq!(summary.usage.input_tokens, 30);
    assert_eq!(summary.usage.output_tokens, 3);
    assert_eq!(summary.usage.cache_read_tokens, 105);
    assert_eq!(summary.usage.cache_write_tokens, 12);
    assert_eq!(
        committed_roles(&sink),
        vec![
            MessageRole::User,
            MessageRole::Assistant,
            MessageRole::Tool,
            MessageRole::Assistant,
        ]
    );
    let types = sink.types();
    assert!(types.contains(&"ToolExecutionStarted"));
    assert!(types.contains(&"ToolExecutionCompleted"));
    assert!(types.contains(&"MessageCommitted.tool"));
    assert!(types.contains(&"RunCompleted"));
    assert!(!types.contains(&"RunFailed"));
    assert!(!types.contains(&"ToolApprovalRequested"));

    let requests = provider.requests();
    assert!(requests
        .iter()
        .all(|request| request.session_id.as_ref() == Some(&sample_turn().session_id)));
    assert_eq!(requests.len(), 2);
    assert!(
        requests[1]
            .messages
            .iter()
            .any(|message| message.role == MessageRole::Tool),
        "second-round request must include a Tool-role message"
    );
    assert_eq!(requests[1].tools, vec![echo_tool_def()]);
    assert_eq!(
        context_prepared_events(&sink),
        vec![(1, 0), (3, 0)],
        "default TurnContext keeps zero estimates and one ContextPrepared per round",
    );
    assert!(!types.contains(&"CompactionStarted"));
    assert!(!types.contains(&"CompactionCompleted"));
    assert!(!types.contains(&"Diagnostic"));
}

#[tokio::test]
async fn parallel_readonly_tools_are_dispatched_together() {
    let provider = RecordingProvider::new(MockProvider::sequence(vec![
        MockScript::new()
            .tool_call("read_file", serde_json::json!({"path": "a"}))
            .tool_call("list_directory", serde_json::json!({"path": "."}))
            .complete_with(StopReason::ToolUse),
        MockScript::new().text("done").complete(),
    ]));
    let read_file = MockTool::new(
        "read_file",
        ToolResult::success(vec![ContentPart::Text(TextContent { text: "a".into() })]),
    );
    let list_directory = MockTool::new(
        "list_directory",
        ToolResult::success(vec![ContentPart::Text(TextContent { text: ".".into() })]),
    );
    let ctx = TestContext::new(vec![read_file.clone(), list_directory.clone()]);
    let sink = RecordingEvents::default();

    run_session(
        &provider,
        sample_request(vec![
            ToolDefinition {
                name: "read_file".into(),
                description: "read".into(),
                input_schema: serde_json::json!({"type": "object"}),
            },
            ToolDefinition {
                name: "list_directory".into(),
                description: "list".into(),
                input_schema: serde_json::json!({"type": "object"}),
            },
        ]),
        sample_turn(),
        &sink,
        CancellationToken::new(),
        &ctx,
        DEFAULT_MAX_TOOL_ROUNDS,
        TurnContext::default(),
    )
    .await
    .expect("parallel tools");

    assert_eq!(read_file.calls().len(), 1);
    assert_eq!(list_directory.calls().len(), 1);
    let second = &provider.requests()[1];
    let tool_parts: Vec<_> = second
        .messages
        .iter()
        .filter(|message| message.role == MessageRole::Tool)
        .flat_map(|message| message.content.iter())
        .filter(|part| matches!(part, ContentPart::ToolResult(_)))
        .collect();
    assert_eq!(tool_parts.len(), 2);
    assert_eq!(
        sink.types()
            .into_iter()
            .filter(|name| *name == "ToolExecutionStarted")
            .count(),
        2
    );
}

#[tokio::test]
async fn tool_failure_is_filled_back_and_loop_continues() {
    let provider = RecordingProvider::new(MockProvider::sequence(vec![
        MockScript::new()
            .tool_call("broken", serde_json::json!({"x": 1}))
            .complete_with(StopReason::ToolUse),
        MockScript::new().text("recovered").complete(),
    ]));
    let broken = MockTool::failing(
        "broken",
        ToolError {
            kind: ToolErrorKind::ExecutionFailed,
            message: "boom".into(),
            retryable: false,
            retry_after_ms: None,
        },
    );
    let ctx = TestContext::new(vec![broken]);
    let sink = RecordingEvents::default();

    let summary = run_session(
        &provider,
        sample_request(vec![ToolDefinition {
            name: "broken".into(),
            description: "broken".into(),
            input_schema: serde_json::json!({"type": "object"}),
        }]),
        sample_turn(),
        &sink,
        CancellationToken::new(),
        &ctx,
        DEFAULT_MAX_TOOL_ROUNDS,
        TurnContext::default(),
    )
    .await
    .expect("loop continues after tool failure");

    assert_eq!(summary.stop_reason, StopReason::Completed);
    assert_eq!(provider.requests().len(), 2);
    let tool = &tool_messages(&sink)[0];
    assert!(matches!(
        &tool.content[0],
        ContentPart::ToolResult(result) if result.is_error
    ));
    assert!(sink.types().contains(&"RunCompleted"));
}

#[tokio::test]
async fn max_tool_rounds_emits_run_failed_without_extra_stream() {
    let provider = RecordingProvider::new(MockProvider::sequence(vec![
        MockScript::new()
            .tool_call("echo", serde_json::json!({"n": 1}))
            .usage(TokenUsage {
                input_tokens: 3,
                output_tokens: 1,
                ..TokenUsage::default()
            })
            .complete_with(StopReason::ToolUse),
        MockScript::new()
            .tool_call("echo", serde_json::json!({"n": 2}))
            .usage(TokenUsage {
                input_tokens: 4,
                output_tokens: 2,
                ..TokenUsage::default()
            })
            .complete_with(StopReason::ToolUse),
        MockScript::new()
            .tool_call("echo", serde_json::json!({"n": 3}))
            .complete_with(StopReason::ToolUse),
    ]));
    let echo = MockTool::new("echo", ToolResult::success(Vec::new()));
    let ctx = TestContext::new(vec![echo]);
    let sink = RecordingEvents::default();

    let error = run_session(
        &provider,
        sample_request(vec![echo_tool_def()]),
        sample_turn(),
        &sink,
        CancellationToken::new(),
        &ctx,
        2,
        TurnContext::default(),
    )
    .await
    .expect_err("max tool rounds");

    assert!(matches!(error, EngineError::MaxToolRounds(2)));
    assert!(!error.is_cancelled());
    assert_eq!(provider.requests().len(), 2);
    assert_eq!(provider.inner.calls().len(), 2);
    let types = sink.types();
    assert!(types.contains(&"RunFailed"));
    assert!(!types.contains(&"RunCompleted"));
    let (failed, usage) = sink
        .snapshot()
        .into_iter()
        .find_map(|envelope| match envelope.payload {
            AgentEvent::RunFailed { error, usage } => Some((error, usage)),
            _ => None,
        })
        .expect("RunFailed");
    assert_eq!(failed.category, ErrorCategory::ResourceExhausted);
    assert!(failed.message.contains("maximum tool rounds exceeded"));
    assert!(failed.message.contains('2'));
    assert_eq!(
        usage,
        Some(TokenUsage {
            input_tokens: 7,
            output_tokens: 3,
            ..TokenUsage::default()
        })
    );
}

struct ScriptedApprovalCtx {
    inner: TestContext,
    queue: Mutex<Vec<ApprovalDecision>>,
    calls: AtomicU64,
}

impl ScriptedApprovalCtx {
    fn new(tools: Vec<MockTool>, queue: Vec<ApprovalDecision>) -> Self {
        Self {
            inner: TestContext::new(tools),
            queue: Mutex::new(queue),
            calls: AtomicU64::new(0),
        }
    }
}

#[async_trait]
impl LoopContext for ScriptedApprovalCtx {
    async fn execute_tools(
        &self,
        calls: Vec<PendingToolInvocation>,
        events: LoopEventEmitter<'_>,
        cancel: CancellationToken,
    ) -> Vec<ToolCallResult> {
        self.inner.execute_tools(calls, events, cancel).await
    }

    async fn request_approval(
        &self,
        calls: &[PendingToolInvocation],
        already_approved_for_run: bool,
        events: LoopEventEmitter<'_>,
        _cancel: CancellationToken,
    ) -> Result<Vec<ApprovalGate>, EngineError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let gates = if already_approved_for_run {
            calls
                .iter()
                .map(|_| ApprovalGate::Asked(ApprovalDecision::ApprovedForRun))
                .collect::<Vec<_>>()
        } else {
            let mut queue = self.queue.lock().expect("approval queue");
            calls
                .iter()
                .map(|_| {
                    let decision = if queue.is_empty() {
                        ApprovalDecision::Denied
                    } else {
                        queue.remove(0)
                    };
                    ApprovalGate::Asked(decision)
                })
                .collect::<Vec<_>>()
        };
        for call in calls {
            events
                .emit(AgentEvent::ToolApprovalRequested {
                    tool_call_id: call.tool_call_id.clone(),
                    reason: format!("tool `{}` requires approval", call.name),
                })
                .await?;
        }
        Ok(gates)
    }

    fn next_message_id(&self) -> MessageId {
        self.inner.next_message_id()
    }

    fn next_request_id(&self) -> RequestId {
        self.inner.next_request_id()
    }
}

fn write_tool_def() -> ToolDefinition {
    ToolDefinition {
        name: "write_file".into(),
        description: "write".into(),
        input_schema: serde_json::json!({"type": "object"}),
    }
}

#[tokio::test]
async fn approval_event_pair_then_execute_on_approved_once() {
    let provider = RecordingProvider::new(MockProvider::sequence(vec![
        MockScript::new()
            .tool_call("write_file", serde_json::json!({"path": "a.rs"}))
            .complete_with(StopReason::ToolUse),
        MockScript::new().text("done").complete(),
    ]));
    let write = MockTool::new(
        "write_file",
        ToolResult::success(vec![ContentPart::Text(TextContent { text: "ok".into() })]),
    );
    let ctx = ScriptedApprovalCtx::new(vec![write.clone()], vec![ApprovalDecision::ApprovedOnce]);
    let sink = RecordingEvents::default();

    run_session(
        &provider,
        sample_request(vec![write_tool_def()]),
        sample_turn(),
        &sink,
        CancellationToken::new(),
        &ctx,
        DEFAULT_MAX_TOOL_ROUNDS,
        TurnContext::default(),
    )
    .await
    .expect("approved once");

    let types = sink.types();
    let requested = types
        .iter()
        .position(|name| *name == "ToolApprovalRequested")
        .expect("requested");
    let responded = types
        .iter()
        .position(|name| *name == "ToolApprovalResponded")
        .expect("responded");
    let started = types
        .iter()
        .position(|name| *name == "ToolExecutionStarted")
        .expect("started");
    assert!(requested < responded);
    assert!(responded < started);
    assert_eq!(write.calls().len(), 1);
    let decision = sink
        .snapshot()
        .into_iter()
        .find_map(|envelope| match envelope.payload {
            AgentEvent::ToolApprovalResponded { decision, .. } => Some(decision),
            _ => None,
        });
    assert_eq!(decision, Some(ApprovalDecision::ApprovedOnce));
}

struct EmptyGateCtx {
    inner: TestContext,
    executed: AtomicU64,
}

impl EmptyGateCtx {
    fn new(tools: Vec<MockTool>) -> Self {
        Self {
            inner: TestContext::new(tools),
            executed: AtomicU64::new(0),
        }
    }
}

#[async_trait]
impl LoopContext for EmptyGateCtx {
    async fn execute_tools(
        &self,
        calls: Vec<PendingToolInvocation>,
        events: LoopEventEmitter<'_>,
        cancel: CancellationToken,
    ) -> Vec<ToolCallResult> {
        self.executed.fetch_add(1, Ordering::SeqCst);
        self.inner.execute_tools(calls, events, cancel).await
    }

    async fn request_approval(
        &self,
        _calls: &[PendingToolInvocation],
        _already_approved_for_run: bool,
        _events: LoopEventEmitter<'_>,
        _cancel: CancellationToken,
    ) -> Result<Vec<ApprovalGate>, EngineError> {
        Ok(Vec::new())
    }

    fn next_message_id(&self) -> MessageId {
        self.inner.next_message_id()
    }

    fn next_request_id(&self) -> RequestId {
        self.inner.next_request_id()
    }
}

#[tokio::test]
async fn short_approval_gates_fail_closed_without_executing() {
    let provider = RecordingProvider::new(MockProvider::sequence(vec![
        MockScript::new()
            .tool_call("write_file", serde_json::json!({"path": "a.rs"}))
            .complete_with(StopReason::ToolUse),
        MockScript::new().text("stopped").complete(),
    ]));
    let write = MockTool::new(
        "write_file",
        ToolResult::success(vec![ContentPart::Text(TextContent { text: "ok".into() })]),
    );
    let ctx = EmptyGateCtx::new(vec![write.clone()]);
    let sink = RecordingEvents::default();

    run_session(
        &provider,
        sample_request(vec![write_tool_def()]),
        sample_turn(),
        &sink,
        CancellationToken::new(),
        &ctx,
        DEFAULT_MAX_TOOL_ROUNDS,
        TurnContext::default(),
    )
    .await
    .expect("denied tools still complete the run");

    assert_eq!(ctx.executed.load(Ordering::SeqCst), 0);
    assert_eq!(write.calls().len(), 0);
    assert!(sink.types().contains(&"ToolApprovalResponded"));
    assert!(!sink.types().contains(&"ToolExecutionStarted"));
}

#[tokio::test]
async fn tool_result_artifacts_reach_completed_event_and_tool_message() {
    let artifact = ArtifactReference {
        id: ArtifactId::from("art-1"),
        media_type: "text/plain".into(),
        byte_length: 2,
        content_hash: None,
        label: Some("out".into()),
    };
    let mut result =
        ToolResult::success(vec![ContentPart::Text(TextContent { text: "ok".into() })]);
    result.artifacts = vec![artifact.clone()];
    let provider = RecordingProvider::new(MockProvider::sequence(vec![
        MockScript::new()
            .tool_call("echo", serde_json::json!({}))
            .complete_with(StopReason::ToolUse),
        MockScript::new().text("done").complete(),
    ]));
    let echo = MockTool::new("echo", result);
    let ctx = TestContext::new(vec![echo]);
    let sink = RecordingEvents::default();

    run_session(
        &provider,
        sample_request(vec![echo_tool_def()]),
        sample_turn(),
        &sink,
        CancellationToken::new(),
        &ctx,
        DEFAULT_MAX_TOOL_ROUNDS,
        TurnContext::default(),
    )
    .await
    .expect("tool artifacts");

    let completed = sink
        .snapshot()
        .into_iter()
        .find_map(|envelope| match envelope.payload {
            AgentEvent::ToolExecutionCompleted { result, .. } => Some(result),
            _ => None,
        });
    let completed = completed.expect("ToolExecutionCompleted");
    assert_eq!(completed.artifacts, vec![artifact.clone()]);

    let tool_message = sink
        .snapshot()
        .into_iter()
        .find_map(|envelope| match envelope.payload {
            AgentEvent::MessageCommitted { message } if message.role == MessageRole::Tool => {
                Some(message)
            }
            _ => None,
        });
    let tool_message = tool_message.expect("tool message");
    match &tool_message.content[0] {
        ContentPart::ToolResult(content) => {
            assert_eq!(content.artifacts, vec![artifact]);
        }
        other => panic!("expected ToolResult, got {other:?}"),
    }
}

#[tokio::test]
async fn sandbox_fallback_emits_diagnostic() {
    let mut result =
        ToolResult::success(vec![ContentPart::Text(TextContent { text: "ok".into() })]);
    result.metadata = serde_json::json!({
        "sandbox": {
            "backend": "native_restricted",
            "isolation": "soft",
            "fallback": true,
            "note": "seatbelt unavailable"
        }
    });
    let provider = RecordingProvider::new(MockProvider::sequence(vec![
        MockScript::new()
            .tool_call("run_command", serde_json::json!({}))
            .complete_with(StopReason::ToolUse),
        MockScript::new().text("done").complete(),
    ]));
    let cmd = MockTool::new("run_command", result);
    let ctx = TestContext::new(vec![cmd]);
    let sink = RecordingEvents::default();

    run_session(
        &provider,
        sample_request(vec![ToolDefinition {
            name: "run_command".into(),
            description: "run".into(),
            input_schema: serde_json::json!({"type": "object"}),
        }]),
        sample_turn(),
        &sink,
        CancellationToken::new(),
        &ctx,
        DEFAULT_MAX_TOOL_ROUNDS,
        TurnContext::default(),
    )
    .await
    .expect("sandbox fallback");

    let diagnostic = sink
        .snapshot()
        .into_iter()
        .find_map(|envelope| match envelope.payload {
            AgentEvent::Diagnostic { code, details } if code == "sandbox.fallback" => Some(details),
            _ => None,
        });
    let details = diagnostic.expect("sandbox.fallback Diagnostic");
    assert_eq!(details["fallback"], true);
    assert!(details["message"]
        .as_str()
        .is_some_and(|text| text.contains("沙箱回退")));
}

#[tokio::test]
async fn provider_error_after_usage_keeps_run_failed_usage() {
    let usage = TokenUsage {
        input_tokens: 11,
        output_tokens: 5,
        ..TokenUsage::default()
    };
    let provider = RecordingProvider::new(MockProvider::new(
        MockScript::new()
            .usage(usage.clone())
            .fail(ProviderError::new(
                pawork_domain::ProviderErrorKind::Unknown,
                "upstream",
            )),
    ));
    let ctx = TestContext::new(Vec::new());
    let sink = RecordingEvents::default();

    run_session(
        &provider,
        sample_request(Vec::new()),
        sample_turn(),
        &sink,
        CancellationToken::new(),
        &ctx,
        DEFAULT_MAX_TOOL_ROUNDS,
        TurnContext::default(),
    )
    .await
    .expect_err("provider error");

    let recorded = sink
        .snapshot()
        .into_iter()
        .find_map(|envelope| match envelope.payload {
            AgentEvent::RunFailed { usage, .. } => usage,
            _ => None,
        });
    assert_eq!(recorded, Some(usage));
}

struct CheckpointingCtx {
    inner: TestContext,
}

impl CheckpointingCtx {
    fn new(tools: Vec<MockTool>) -> Self {
        Self {
            inner: TestContext::new(tools),
        }
    }
}

#[async_trait]
impl LoopContext for CheckpointingCtx {
    async fn execute_tools(
        &self,
        calls: Vec<PendingToolInvocation>,
        events: LoopEventEmitter<'_>,
        cancel: CancellationToken,
    ) -> Vec<ToolCallResult> {
        self.inner.execute_tools(calls, events, cancel).await
    }

    async fn request_approval(
        &self,
        calls: &[PendingToolInvocation],
        already_approved_for_run: bool,
        events: LoopEventEmitter<'_>,
        cancel: CancellationToken,
    ) -> Result<Vec<ApprovalGate>, EngineError> {
        self.inner
            .request_approval(calls, already_approved_for_run, events, cancel)
            .await
    }

    fn next_message_id(&self) -> MessageId {
        self.inner.next_message_id()
    }

    fn next_request_id(&self) -> RequestId {
        self.inner.next_request_id()
    }

    async fn snapshot_write_tools(
        &self,
        calls: &[PendingToolInvocation],
        _events: LoopEventEmitter<'_>,
        _cancel: CancellationToken,
    ) -> Vec<WriteCheckpoint> {
        calls
            .iter()
            .filter(|call| call.name == "write_file")
            .map(|call| WriteCheckpoint {
                checkpoint_id: CheckpointId::from(format!("run-1/{}", call.tool_call_id.as_str())),
                artifacts: Vec::new(),
            })
            .collect()
    }
}

#[tokio::test]
async fn write_snapshot_emits_checkpoint_created_before_execution() {
    let provider = RecordingProvider::new(MockProvider::sequence(vec![
        MockScript::new()
            .tool_call("write_file", serde_json::json!({"path": "a.rs"}))
            .complete_with(StopReason::ToolUse),
        MockScript::new().text("done").complete(),
    ]));
    let write = MockTool::new(
        "write_file",
        ToolResult::success(vec![ContentPart::Text(TextContent { text: "ok".into() })]),
    );
    let ctx = CheckpointingCtx::new(vec![write]);
    let sink = RecordingEvents::default();

    run_session(
        &provider,
        sample_request(vec![write_tool_def()]),
        sample_turn(),
        &sink,
        CancellationToken::new(),
        &ctx,
        DEFAULT_MAX_TOOL_ROUNDS,
        TurnContext::default(),
    )
    .await
    .expect("write loop");

    let types = sink.types();
    let created = types
        .iter()
        .position(|name| *name == "CheckpointCreated")
        .expect("CheckpointCreated");
    let started = types
        .iter()
        .position(|name| *name == "ToolExecutionStarted")
        .expect("started");
    assert!(created < started);
    let checkpoint = sink
        .snapshot()
        .into_iter()
        .find_map(|envelope| match envelope.payload {
            AgentEvent::CheckpointCreated {
                checkpoint_id,
                artifacts,
            } => Some((checkpoint_id, artifacts)),
            _ => None,
        });
    assert_eq!(
        checkpoint,
        Some((CheckpointId::from("run-1/mock-tool-call-0"), Vec::new()))
    );
}

#[tokio::test]
async fn checkpoint_rollback_appends_to_event_stream() {
    let provider = RecordingProvider::new(MockProvider::sequence(vec![
        MockScript::new()
            .tool_call("write_file", serde_json::json!({"path": "a.rs"}))
            .complete_with(StopReason::ToolUse),
        MockScript::new().text("done").complete(),
    ]));
    let write = MockTool::new(
        "write_file",
        ToolResult::success(vec![ContentPart::Text(TextContent { text: "ok".into() })]),
    );
    let ctx = CheckpointingCtx::new(vec![write]);
    let sink = RecordingEvents::default();

    run_session(
        &provider,
        sample_request(vec![write_tool_def()]),
        sample_turn(),
        &sink,
        CancellationToken::new(),
        &ctx,
        DEFAULT_MAX_TOOL_ROUNDS,
        TurnContext::default(),
    )
    .await
    .expect("write loop");

    let last = sink.snapshot().last().cloned().expect("events");
    let next = EventSequence::new(last.sequence.value() + 1);
    sink.emit(AgentEventEnvelope::new(
        EventId::from("evt-rollback"),
        last.session_id.clone(),
        last.run_id.clone(),
        next,
        Timestamp::from_unix_millis(2),
        AgentEvent::CheckpointRolledBack {
            checkpoint_id: CheckpointId::from("run-1/mock-tool-call-0"),
        },
    ))
    .await
    .expect("append rollback");

    let snapshot = sink.snapshot();
    let sequences: Vec<u64> = snapshot.iter().map(|e| e.sequence.value()).collect();
    assert_eq!(sequences, (1..=snapshot.len() as u64).collect::<Vec<_>>());
    assert_eq!(
        event_type(&snapshot.last().expect("last").payload),
        "CheckpointRolledBack"
    );
}

#[tokio::test]
async fn denied_fills_tool_result_and_continues_without_executing() {
    let provider = RecordingProvider::new(MockProvider::sequence(vec![
        MockScript::new()
            .tool_call("write_file", serde_json::json!({"path": "a.rs"}))
            .complete_with(StopReason::ToolUse),
        MockScript::new().text("explained").complete(),
    ]));
    let write = MockTool::new(
        "write_file",
        ToolResult::success(vec![ContentPart::Text(TextContent {
            text: "should-not-run".into(),
        })]),
    );
    let ctx = ScriptedApprovalCtx::new(vec![write.clone()], vec![ApprovalDecision::Denied]);
    let sink = RecordingEvents::default();

    let summary = run_session(
        &provider,
        sample_request(vec![write_tool_def()]),
        sample_turn(),
        &sink,
        CancellationToken::new(),
        &ctx,
        DEFAULT_MAX_TOOL_ROUNDS,
        TurnContext::default(),
    )
    .await
    .expect("denied continues");

    assert_eq!(summary.stop_reason, StopReason::Completed);
    assert_eq!(write.calls().len(), 0);
    assert!(!sink.types().contains(&"ToolExecutionStarted"));
    assert!(sink.types().contains(&"ToolApprovalRequested"));
    assert!(sink.types().contains(&"ToolApprovalResponded"));
    assert_eq!(provider.requests().len(), 2);
    let tool = &tool_messages(&sink)[0];
    match &tool.content[0] {
        ContentPart::ToolResult(result) => {
            assert!(result.is_error);
            assert!(result.content.iter().any(
                |part| matches!(part, ContentPart::Text(text) if text.text.contains("denied"))
            ));
        }
        other => panic!("expected tool result, got {other:?}"),
    }
}

#[tokio::test]
async fn approved_for_run_remembers_across_tool_rounds() {
    let provider = RecordingProvider::new(MockProvider::sequence(vec![
        MockScript::new()
            .tool_call("write_file", serde_json::json!({"path": "a.rs"}))
            .complete_with(StopReason::ToolUse),
        MockScript::new()
            .tool_call("write_file", serde_json::json!({"path": "b.rs"}))
            .complete_with(StopReason::ToolUse),
        MockScript::new().text("done").complete(),
    ]));
    let write = MockTool::new(
        "write_file",
        ToolResult::success(vec![ContentPart::Text(TextContent { text: "ok".into() })]),
    );
    let ctx = ScriptedApprovalCtx::new(
        vec![write.clone()],
        vec![ApprovalDecision::ApprovedForRun, ApprovalDecision::Denied],
    );
    let sink = RecordingEvents::default();

    run_session(
        &provider,
        sample_request(vec![write_tool_def()]),
        sample_turn(),
        &sink,
        CancellationToken::new(),
        &ctx,
        DEFAULT_MAX_TOOL_ROUNDS,
        TurnContext::default(),
    )
    .await
    .expect("approved for run");

    assert_eq!(write.calls().len(), 2);
    assert_eq!(ctx.calls.load(Ordering::SeqCst), 2);
    let decisions: Vec<_> = sink
        .snapshot()
        .into_iter()
        .filter_map(|envelope| match envelope.payload {
            AgentEvent::ToolApprovalResponded { decision, .. } => Some(decision),
            _ => None,
        })
        .collect();
    assert_eq!(
        decisions,
        vec![
            ApprovalDecision::ApprovedForRun,
            ApprovalDecision::ApprovedForRun
        ]
    );
}

struct HangUntilCancelCtx {
    started: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
    msg_counter: AtomicU64,
    req_counter: AtomicU64,
}

impl HangUntilCancelCtx {
    fn new(started: tokio::sync::oneshot::Sender<()>) -> Self {
        Self {
            started: Mutex::new(Some(started)),
            msg_counter: AtomicU64::new(0),
            req_counter: AtomicU64::new(0),
        }
    }
}

#[async_trait]
impl LoopContext for HangUntilCancelCtx {
    async fn execute_tools(
        &self,
        calls: Vec<PendingToolInvocation>,
        _events: LoopEventEmitter<'_>,
        cancel: CancellationToken,
    ) -> Vec<ToolCallResult> {
        if let Some(tx) = self.started.lock().expect("started mutex").take() {
            let _ = tx.send(());
        }
        cancel.cancelled().await;
        calls
            .into_iter()
            .map(|call| ToolCallResult {
                tool_call_id: call.tool_call_id,
                tool_name: call.name,
                arguments: call.arguments,
                result: ToolResult::failure(ErrorContext {
                    category: ErrorCategory::Cancelled,
                    message: "hang cancelled".into(),
                    retryable: false,
                    retry_after_ms: None,
                    diagnostics: Default::default(),
                }),
            })
            .collect()
    }

    async fn request_approval(
        &self,
        calls: &[PendingToolInvocation],
        _already_approved_for_run: bool,
        _events: LoopEventEmitter<'_>,
        _cancel: CancellationToken,
    ) -> Result<Vec<ApprovalGate>, EngineError> {
        Ok(calls.iter().map(|_| ApprovalGate::NotRequired).collect())
    }

    fn next_message_id(&self) -> MessageId {
        let n = self.msg_counter.fetch_add(1, Ordering::Relaxed);
        MessageId::from(format!("msg-{n}"))
    }

    fn next_request_id(&self) -> RequestId {
        let n = self.req_counter.fetch_add(1, Ordering::Relaxed);
        RequestId::from(format!("req-{n}"))
    }
}

#[tokio::test]
async fn cancel_during_long_tool_emits_run_cancelled_without_completing_tools() {
    use crate::{CancelHandle, CancelReason};

    let provider = RecordingProvider::new(MockProvider::sequence(vec![MockScript::new()
        .tool_call("hang", serde_json::json!({}))
        .complete_with(StopReason::ToolUse)]));
    let (tx, rx) = tokio::sync::oneshot::channel();
    let ctx = HangUntilCancelCtx::new(tx);
    let sink = RecordingEvents::default();
    let handle = CancelHandle::new(RunId::from("run-1"));

    let session = run_session(
        &provider,
        sample_request(vec![ToolDefinition {
            name: "hang".into(),
            description: "hang until cancel".into(),
            input_schema: serde_json::json!({"type": "object"}),
        }]),
        sample_turn(),
        &sink,
        handle.token(),
        &ctx,
        DEFAULT_MAX_TOOL_ROUNDS,
        TurnContext::default(),
    );
    tokio::pin!(session);
    tokio::select! {
        result = &mut session => {
            panic!("session ended before cancel: {result:?}");
        }
        started = rx => {
            started.expect("tool started");
        }
    }
    handle.cancel(CancelReason::User);
    let error = session.await.expect_err("cancelled");
    assert!(matches!(
        error,
        EngineError::Provider(ref err)
            if err.kind == pawork_domain::ProviderErrorKind::Cancelled
    ));

    let types = sink.types();
    assert!(types.contains(&"ToolExecutionStarted"));
    assert!(types.contains(&"RunCancelled"));
    assert!(!types.contains(&"ToolExecutionCompleted"));
    assert!(!types.contains(&"MessageCommitted.tool"));
    assert!(!types.contains(&"RunCompleted"));
    assert!(!types.contains(&"RunFailed"));
    assert_eq!(provider.requests().len(), 1);
    let last = types.last().copied();
    assert_eq!(last, Some("RunCancelled"));
}

#[tokio::test]
async fn cancelled_batch_with_dispatch_fact_pairs_all_invocations() {
    let provider = RecordingProvider::new(MockProvider::sequence(vec![MockScript::new()
        .tool_call("call-0", serde_json::json!({"n": 0}))
        .tool_call("call-1", serde_json::json!({"n": 1}))
        .tool_call("call-2", serde_json::json!({"n": 2}))
        .tool_call("call-3", serde_json::json!({"n": 3}))
        .tool_call("call-4", serde_json::json!({"n": 4}))
        .complete_with(StopReason::ToolUse)]));
    let ctx = CancelledFactBatchCtx::new();
    let sink = RecordingEvents::default();

    let error = run_session(
        &provider,
        sample_request(
            (0..5)
                .map(|n| ToolDefinition {
                    name: format!("call-{n}"),
                    description: "cancelled batch call".into(),
                    input_schema: serde_json::json!({"type": "object"}),
                })
                .collect(),
        ),
        sample_turn(),
        &sink,
        CancellationToken::new(),
        &ctx,
        DEFAULT_MAX_TOOL_ROUNDS,
        TurnContext::default(),
    )
    .await
    .expect_err("cancelled");
    assert!(matches!(
        error,
        EngineError::Provider(ref err)
            if err.kind == pawork_domain::ProviderErrorKind::Cancelled
    ));

    let events = sink.snapshot();
    let completed: Vec<pawork_domain::ToolResultContent> = events
        .iter()
        .filter_map(|envelope| match &envelope.payload {
            AgentEvent::ToolExecutionCompleted { result, .. } => Some(result.clone()),
            _ => None,
        })
        .collect();
    // 整批配对：五条 Completed 按 invocation 顺序，覆盖 OR 两臂与三条反例。
    let names: Vec<&str> = completed
        .iter()
        .map(|result| result.tool_name.as_deref().unwrap_or_default())
        .collect();
    assert_eq!(names, ["call-0", "call-1", "call-2", "call-3", "call-4"]);
    // call-0 只靠 success=true 保留：无派发标记、非错误、metadata 不改写。
    assert!(!completed[0].is_error);
    assert!(!completed[0].metadata.get("input_dispatched").is_some());
    // call-1 靠严格布尔 input_dispatched=true 保留，原 metadata 不改写。
    assert!(completed[1].is_error);
    assert_eq!(
        completed[1].metadata.get("input_dispatched"),
        Some(&serde_json::json!(true))
    );
    assert_eq!(
        completed[1]
            .metadata
            .get("sandbox")
            .and_then(|s| s.get("fallback")),
        Some(&serde_json::json!(true))
    );
    // call-2 Denied 保持拒绝 Text；call-3 缺 raw、call-4 字符串非事实，
    // 均为显式取消 Text，content 非空。
    let text = |index: usize| {
        completed[index]
            .content
            .iter()
            .filter_map(|part| match part {
                ContentPart::Text(text) => Some(text.text.as_str()),
                _ => None,
            })
            .collect::<String>()
    };
    assert_eq!(text(2), "tool call denied by user");
    assert_eq!(text(3), "tool call cancelled with no dispatch fact");
    assert_eq!(text(4), "tool call cancelled with no dispatch fact");
    assert!(!completed[2].content.is_empty());
    assert!(!completed[3].content.is_empty());
    assert!(!completed[4].content.is_empty());

    // 恰好一条 sandbox.fallback Diagnostic，紧跟 call-1 的 Completed、
    // 在 call-2 的 Completed 之前；唯一 MessageCommitted.tool 在其之后。
    let completed_indexes: Vec<usize> = events
        .iter()
        .enumerate()
        .filter(|(_, envelope)| {
            matches!(envelope.payload, AgentEvent::ToolExecutionCompleted { .. })
        })
        .map(|(index, _)| index)
        .collect();
    let diagnostic_indexes: Vec<usize> = events
        .iter()
        .enumerate()
        .filter(|(_, envelope)| {
            matches!(
                &envelope.payload,
                AgentEvent::Diagnostic { code, .. } if code == "sandbox.fallback"
            )
        })
        .map(|(index, _)| index)
        .collect();
    assert_eq!(diagnostic_indexes.len(), 1);
    assert!(diagnostic_indexes[0] > completed_indexes[1]);
    assert!(diagnostic_indexes[0] < completed_indexes[2]);
    let committed_index = events
        .iter()
        .enumerate()
        .find(|(_, envelope)| {
            matches!(
                &envelope.payload,
                AgentEvent::MessageCommitted { message }
                    if message.role == MessageRole::Tool
            )
        })
        .map(|(index, _)| index)
        .expect("one tool MessageCommitted");
    assert!(committed_index > *completed_indexes.last().expect("five completed"));
    assert!(committed_index > diagnostic_indexes[0]);
    assert_eq!(
        events
            .iter()
            .filter(|envelope| {
                matches!(
                    &envelope.payload,
                    AgentEvent::MessageCommitted { message }
                        if message.role == MessageRole::Tool
                )
            })
            .count(),
        1
    );

    // 终态与请求锚点：RunCancelled 收口、无二次 Provider 请求。
    let types = sink.types();
    assert!(types.contains(&"RunCancelled"));
    assert!(!types.contains(&"RunCompleted"));
    assert!(!types.contains(&"RunFailed"));
    assert_eq!(
        types
            .iter()
            .filter(|name| **name == "ToolExecutionStarted")
            .count(),
        3,
        "ToolExecutionStarted 只覆盖 to_run（call-0/1/4）"
    );
    assert_eq!(provider.requests().len(), 1);
    assert_eq!(types.last().copied(), Some("RunCancelled"));
}

struct HangUntilApprovalCtx {
    started: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
    msg_counter: AtomicU64,
    req_counter: AtomicU64,
}

/// CU-10 #4：取消发生在这批工具执行内部。execute_tools 取消令牌后返回
/// 混合 raw 结果（success 事实、布尔派发事实、字符串非事实），审批闸门
/// 把一条标 Denied、一条标 Cancelled 且都不执行。
struct CancelledFactBatchCtx {
    msg_counter: AtomicU64,
    req_counter: AtomicU64,
}

impl CancelledFactBatchCtx {
    fn new() -> Self {
        Self {
            msg_counter: AtomicU64::new(0),
            req_counter: AtomicU64::new(0),
        }
    }

    fn raw_result(name: &str) -> ToolResult {
        match name {
            "call-0" => ToolResult::success(vec![ContentPart::Text(TextContent {
                text: "ok-0".into(),
            })]),
            "call-1" => {
                let mut result = ToolResult::failure(ErrorContext {
                    category: ErrorCategory::Cancelled,
                    message: "observation failed after dispatch".into(),
                    retryable: false,
                    retry_after_ms: None,
                    diagnostics: Default::default(),
                });
                result.metadata = serde_json::json!({
                    "input_dispatched": true,
                    "sandbox": {"fallback": true},
                });
                result
            }
            _ => {
                let mut result = ToolResult::failure(ErrorContext {
                    category: ErrorCategory::Cancelled,
                    message: "string marker is not a fact".into(),
                    retryable: false,
                    retry_after_ms: None,
                    diagnostics: Default::default(),
                });
                result.metadata = serde_json::json!({"input_dispatched": "true"});
                result
            }
        }
    }
}

#[async_trait]
impl LoopContext for CancelledFactBatchCtx {
    async fn execute_tools(
        &self,
        calls: Vec<PendingToolInvocation>,
        _events: LoopEventEmitter<'_>,
        cancel: CancellationToken,
    ) -> Vec<ToolCallResult> {
        cancel.cancel();
        calls
            .into_iter()
            .map(|call| ToolCallResult {
                result: Self::raw_result(&call.name),
                tool_call_id: call.tool_call_id,
                tool_name: call.name,
                arguments: call.arguments,
            })
            .collect()
    }

    async fn request_approval(
        &self,
        calls: &[PendingToolInvocation],
        _already_approved_for_run: bool,
        _events: LoopEventEmitter<'_>,
        _cancel: CancellationToken,
    ) -> Result<Vec<ApprovalGate>, EngineError> {
        Ok(calls
            .iter()
            .map(|call| match call.name.as_str() {
                "call-2" => ApprovalGate::Asked(ApprovalDecision::Denied),
                "call-3" => ApprovalGate::Asked(ApprovalDecision::Cancelled),
                _ => ApprovalGate::NotRequired,
            })
            .collect())
    }

    fn next_message_id(&self) -> MessageId {
        let n = self.msg_counter.fetch_add(1, Ordering::Relaxed);
        MessageId::from(format!("msg-{n}"))
    }

    fn next_request_id(&self) -> RequestId {
        let n = self.req_counter.fetch_add(1, Ordering::Relaxed);
        RequestId::from(format!("req-{n}"))
    }
}

impl HangUntilApprovalCtx {
    fn new(started: tokio::sync::oneshot::Sender<()>) -> Self {
        Self {
            started: Mutex::new(Some(started)),
            msg_counter: AtomicU64::new(0),
            req_counter: AtomicU64::new(0),
        }
    }
}

#[async_trait]
impl LoopContext for HangUntilApprovalCtx {
    async fn execute_tools(
        &self,
        _calls: Vec<PendingToolInvocation>,
        _events: LoopEventEmitter<'_>,
        _cancel: CancellationToken,
    ) -> Vec<ToolCallResult> {
        Vec::new()
    }

    async fn request_approval(
        &self,
        calls: &[PendingToolInvocation],
        _already_approved_for_run: bool,
        events: LoopEventEmitter<'_>,
        cancel: CancellationToken,
    ) -> Result<Vec<ApprovalGate>, EngineError> {
        for call in calls {
            events
                .emit(AgentEvent::ToolApprovalRequested {
                    tool_call_id: call.tool_call_id.clone(),
                    reason: format!("tool `{}` requires approval", call.name),
                })
                .await?;
        }
        if let Some(tx) = self.started.lock().expect("started mutex").take() {
            let _ = tx.send(());
        }
        cancel.cancelled().await;
        Ok(calls
            .iter()
            .map(|_| ApprovalGate::Asked(ApprovalDecision::Cancelled))
            .collect())
    }

    fn next_message_id(&self) -> MessageId {
        let n = self.msg_counter.fetch_add(1, Ordering::Relaxed);
        MessageId::from(format!("msg-{n}"))
    }

    fn next_request_id(&self) -> RequestId {
        let n = self.req_counter.fetch_add(1, Ordering::Relaxed);
        RequestId::from(format!("req-{n}"))
    }
}

#[tokio::test]
async fn cancel_while_waiting_for_approval_emits_requested_without_responded() {
    use crate::{CancelHandle, CancelReason};

    let provider = RecordingProvider::new(MockProvider::sequence(vec![MockScript::new()
        .tool_call("write_file", serde_json::json!({"path": "a.rs"}))
        .complete_with(StopReason::ToolUse)]));
    let (tx, rx) = tokio::sync::oneshot::channel();
    let ctx = HangUntilApprovalCtx::new(tx);
    let sink = RecordingEvents::default();
    let handle = CancelHandle::new(RunId::from("run-1"));

    let session = run_session(
        &provider,
        sample_request(vec![write_tool_def()]),
        sample_turn(),
        &sink,
        handle.token(),
        &ctx,
        DEFAULT_MAX_TOOL_ROUNDS,
        TurnContext::default(),
    );
    tokio::pin!(session);
    tokio::select! {
        result = &mut session => {
            panic!("session ended before approval wait: {result:?}");
        }
        started = rx => {
            started.expect("requested emitted");
        }
    }
    handle.cancel(CancelReason::User);
    let error = session.await.expect_err("cancelled");
    assert!(matches!(
        error,
        EngineError::Provider(ref err)
            if err.kind == pawork_domain::ProviderErrorKind::Cancelled
    ));
    let types = sink.types();
    assert!(types.contains(&"ToolApprovalRequested"));
    assert!(!types.contains(&"ToolApprovalResponded"));
    assert!(!types.contains(&"ToolExecutionStarted"));
    assert_eq!(types.last().copied(), Some("RunCancelled"));
}

#[tokio::test]
async fn injected_layers_prepend_system_and_emit_diagnostic() {
    let provider =
        RecordingProvider::new(MockProvider::new(MockScript::new().text("ok").complete()));
    let sink = RecordingEvents::default();
    let ctx = TestContext::new(Vec::new());
    let mut context = TurnContext {
        estimator: Some(Arc::new(HeuristicEstimator::default())),
        ..TurnContext::default()
    };
    context.injected_layers = vec![InjectedLayer {
        kind: "root_agents_file".into(),
        resource_id: "AGENTS.md".into(),
        content: "所有回答以『收到』开头".into(),
    }];
    context.explicit_resources = vec![ExplicitResource {
        kind: "file".into(),
        resource_id: "docs/input.md".into(),
        status: "truncated".into(),
    }];

    run_session(
        &provider,
        sample_request(vec![echo_tool_def()]),
        sample_turn(),
        &sink,
        CancellationToken::new(),
        &ctx,
        DEFAULT_MAX_TOOL_ROUNDS,
        context,
    )
    .await
    .expect("injected run");

    let types = sink.types();
    assert!(types.contains(&"Diagnostic"));
    let diagnostic = sink
        .snapshot()
        .into_iter()
        .find_map(|envelope| match envelope.payload {
            AgentEvent::Diagnostic { code, details } if code == "resources.injected" => {
                Some((code, details))
            }
            _ => None,
        })
        .expect("resources diagnostic");
    assert_eq!(diagnostic.0, "resources.injected");
    assert_eq!(diagnostic.1["layers"][0]["resource_id"], "AGENTS.md");

    let budget = sink
        .snapshot()
        .into_iter()
        .find_map(|envelope| match envelope.payload {
            AgentEvent::Diagnostic { code, details } if code == "context.request_budget" => {
                Some(details)
            }
            _ => None,
        })
        .expect("request budget diagnostic");
    assert!(budget["system_prompt_tokens"].as_u64().unwrap() > 0);
    assert!(budget["tool_schema_tokens"].as_u64().unwrap() > 0);
    assert_eq!(budget["tool_result_tokens"], 0);
    assert_eq!(budget["estimate_available"], true);
    assert_eq!(budget["provider_id"], "mock");
    assert_eq!(budget["model"], "model-1");
    assert_eq!(budget["tool_names"], serde_json::json!(["echo"]));
    assert_eq!(
        budget["estimated_input_tokens"].as_u64().unwrap(),
        prepared_tokens(&budget)
    );

    let explicit = sink
        .snapshot()
        .into_iter()
        .find_map(|envelope| match envelope.payload {
            AgentEvent::Diagnostic { code, details } if code == "resources.explicit_files" => {
                Some(details)
            }
            _ => None,
        })
        .expect("explicit resource diagnostic");
    assert_eq!(explicit["files"][0]["resource_id"], "docs/input.md");
    assert_eq!(explicit["files"][0]["status"], "truncated");

    let request = &provider.requests()[0];
    assert_eq!(request.messages[0].role, MessageRole::System);
    let text = match &request.messages[0].content[0] {
        ContentPart::Text(body) => body.text.as_str(),
        _ => panic!("expected text"),
    };
    assert!(text.contains("收到"), "{text}");
    let prepared = context_prepared_events(&sink);
    assert!(
        prepared[0].1 > 0,
        "injected system must count toward ContextPrepared: {prepared:?}"
    );
}

fn prepared_tokens(details: &serde_json::Value) -> u64 {
    [
        "system_prompt_tokens",
        "tool_schema_tokens",
        "history_tokens",
    ]
    .into_iter()
    .map(|key| details[key].as_u64().unwrap())
    .sum::<u64>()
        + 3
}

#[tokio::test]
async fn soft_limit_compaction_summarizes_and_rebuilds_history() {
    let provider = RecordingProvider::new(MockProvider::sequence(vec![
        MockScript::new()
            .text("selected=amber; acceptance=R1-ORCHID-731; pending=write continuation.txt")
            .usage(TokenUsage {
                input_tokens: 111,
                output_tokens: 222,
                cache_read_tokens: 0,
                cache_write_tokens: 0,
            })
            .complete(),
        MockScript::new().text("done").complete(),
    ]));
    let ctx = TestContext::new(Vec::new());
    let sink = RecordingEvents::default();

    let summary = run_session(
        &provider,
        {
            let mut request = request_with_messages(numbered_messages(6, "with some body"));
            request.messages.splice(1..3, compaction_tool_exchange());
            request.session_id = Some(SessionId::from("stale-session"));
            request
        },
        sample_turn(),
        &sink,
        CancellationToken::new(),
        &ctx,
        DEFAULT_MAX_TOOL_ROUNDS,
        turn_context(
            ContextBudget::from_context_window(1_000_000, 4_096, 0),
            Some(30),
            2,
        ),
    )
    .await
    .expect("soft-limit run");

    // 摘要请求的 usage 不计入 run_usage。
    assert_eq!(summary.usage.input_tokens, 0);
    assert_eq!(summary.usage.output_tokens, 0);

    let types = sink.types();
    let started = types
        .iter()
        .position(|name| *name == "CompactionStarted")
        .expect("CompactionStarted");
    let summary_commit = types
        .iter()
        .enumerate()
        .find(|(index, name)| *index > started && **name == "MessageCommitted.user")
        .expect("summary MessageCommitted after CompactionStarted");
    let completed = types
        .iter()
        .position(|name| *name == "CompactionCompleted")
        .expect("CompactionCompleted");
    assert!(summary_commit.0 < completed);
    let diagnostic = sink
        .snapshot()
        .into_iter()
        .find_map(|e| match e.payload {
            AgentEvent::Diagnostic { code, details } if code == "context.compaction_summary" => {
                Some(details)
            }
            _ => None,
        })
        .expect("summary diagnostics");
    assert_eq!(diagnostic["status"], "model");
    assert_eq!(diagnostic["usage"]["input_tokens"], 111);
    assert_eq!(diagnostic["usage"]["output_tokens"], 222);

    let completed = sink
        .snapshot()
        .into_iter()
        .find_map(|envelope| match envelope.payload {
            AgentEvent::CompactionCompleted {
                summary_message_id,
                compacted_through,
            } => Some((summary_message_id, compacted_through)),
            _ => None,
        })
        .expect("CompactionCompleted payload");
    let started_payload = sink
        .snapshot()
        .into_iter()
        .find_map(|envelope| match envelope.payload {
            AgentEvent::CompactionStarted { source_event_count } => Some(source_event_count),
            _ => None,
        })
        .expect("CompactionStarted payload");
    // 默认 host 回调返回 None：source_event_count 用被压缩消息数（6 - retained 2）。
    assert_eq!(started_payload, 4);
    // 无 outcome 的 completed 水位 fail-safe 为 0：不得取新摘要自身 sequence。
    assert_eq!(completed.1, EventSequence::new(0));

    let requests = provider.requests();
    assert!(requests
        .iter()
        .all(|request| request.session_id.as_ref() == Some(&sample_turn().session_id)));
    assert_eq!(requests.len(), 2);
    // 只有 System 指令可信；工具事实及真实引用进入单独的历史材料。
    assert!(requests[0].tools.is_empty());
    assert_eq!(requests[0].messages.len(), 2);
    assert_eq!(requests[0].messages[0].role, MessageRole::System);
    let ContentPart::Text(material) = &requests[0].messages[1].content[0] else {
        panic!("text")
    };
    for fact in [
        "selected=amber",
        "R1-ORCHID-731",
        "read_file",
        "handoff.txt",
        "status=success",
        "artifact-evidence",
        "image/png",
    ] {
        assert!(
            material.text.contains(fact),
            "missing {fact}: {}",
            material.text
        );
    }
    assert!(!material.text.contains("DO_NOT_COPY_IMAGE_PAYLOAD"));
    assert!(matches!(&requests[0].messages[1].content[0],
        ContentPart::Text(text) if text.text.contains("turn 0: with some body")));
    // 后续主请求与持久事件同序：尾部 + summary。
    assert_eq!(requests[1].messages.len(), 3);
    assert_eq!(requests[1].messages[2].id, completed.0);
    assert_eq!(requests[1].messages[2].role, MessageRole::User);
    assert!(matches!(&requests[1].messages[2].content[0],
        ContentPart::Text(text) if text.text.contains("R1-ORCHID-731")));
    assert!(requests[1].messages[0]
        .id
        .as_str()
        .contains("msg-history-4"));
    assert!(requests[1].messages[1]
        .id
        .as_str()
        .contains("msg-history-5"));
}

#[tokio::test]
async fn soft_limit_compaction_cancelled_summary_emits_run_cancelled() {
    let provider = RecordingProvider::new(MockProvider::sequence(vec![
        MockScript::new()
            .tool_call("echo", serde_json::json!({}))
            .usage(TokenUsage {
                input_tokens: 7,
                output_tokens: 3,
                ..Default::default()
            })
            .complete_with(StopReason::ToolUse),
        MockScript::new()
            .usage(TokenUsage {
                input_tokens: 111,
                output_tokens: 222,
                ..Default::default()
            })
            .wait_for_cancellation()
            .fail(ProviderError::cancelled("summary cancelled")),
    ]));
    let ctx = TestContext::new(vec![MockTool::new(
        "echo",
        ToolResult::success(vec![ContentPart::Text(TextContent {
            text: "x".repeat(400),
        })]),
    )]);
    let sink = RecordingEvents::default();
    let cancel = CancellationToken::new();

    let session = run_session(
        &provider,
        sample_request(vec![echo_tool_def()]),
        sample_turn(),
        &sink,
        cancel.clone(),
        &ctx,
        DEFAULT_MAX_TOOL_ROUNDS,
        turn_context(
            ContextBudget::from_context_window(1_000_000, 4_096, 0),
            Some(100),
            2,
        ),
    );
    tokio::pin!(session);
    loop {
        tokio::select! {
            biased;
            result = &mut session => panic!("取消前不应完成，实际 {result:?}"),
            () = tokio::time::sleep(std::time::Duration::from_millis(1)) => {
                if provider.requests().len() == 2 {
                    break;
                }
            }
        }
    }
    cancel.cancel();
    let error = session.await.expect_err("cancelled compaction must fail");

    assert!(error.is_cancelled(), "应为取消错误，实际 {error:?}");
    let requests = provider.requests();
    assert_eq!(requests.len(), 2, "取消后不得再发正式 Provider 请求");
    assert!(requests[1].tools.is_empty(), "第二次请求应为内部摘要");

    let events = sink.snapshot();
    let cancelled_usage = events
        .iter()
        .filter_map(|envelope| match &envelope.payload {
            AgentEvent::RunCancelled { usage, .. } => Some(usage.clone()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        cancelled_usage,
        vec![Some(TokenUsage {
            input_tokens: 7,
            output_tokens: 3,
            ..Default::default()
        })]
    );
    assert_eq!(sink.types().last().copied(), Some("RunCancelled"));
}

#[tokio::test]
async fn hard_limit_truncates_oldest_with_diagnostic_and_refreshed_estimate() {
    let mut messages = vec![Message {
        id: MessageId::from("msg-system"),
        role: MessageRole::System,
        content: vec![ContentPart::Text(TextContent { text: "s".into() })],
        metadata: Default::default(),
    }];
    messages.extend((0..10).map(|n| user_text(&format!("msg-history-{n}"), &"x".repeat(400))));
    let provider = RecordingProvider::new(MockProvider::sequence(vec![MockScript::new()
        .text("ok")
        .complete()]));
    let ctx = TestContext::new(Vec::new());
    let sink = RecordingEvents::default();

    run_session(
        &provider,
        request_with_messages(messages.clone()),
        sample_turn(),
        &sink,
        CancellationToken::new(),
        &ctx,
        DEFAULT_MAX_TOOL_ROUNDS,
        turn_context(ContextBudget::from_context_window(250, 0, 0), None, 2),
    )
    .await
    .expect("hard-limit run");

    let requests = provider.requests();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    // 永不丢 System 与最后 retained_messages 条：保留 system + msg-8 / msg-9。
    assert_eq!(
        request.messages,
        vec![
            messages[0].clone(),
            messages[9].clone(),
            messages[10].clone()
        ]
    );
    assert!(estimate_request_tokens(request) <= 250);

    let diagnostic = sink
        .snapshot()
        .into_iter()
        .find_map(|envelope| match envelope.payload {
            AgentEvent::Diagnostic { code, details } => Some((code, details)),
            _ => None,
        })
        .expect("Diagnostic");
    assert_eq!(diagnostic.0, "context_hard_truncated");
    assert_eq!(diagnostic.1["dropped_messages"], serde_json::json!(8));
    // system (framing 4 + role 2 + 1) + 2 * (framing 4 + role 1 + 100) + primer 3 = 220
    assert_eq!(
        diagnostic.1["estimated_input_tokens"],
        serde_json::json!(220)
    );

    // ContextPrepared 重发反映截断后值；首条反映截断前。
    assert_eq!(context_prepared_events(&sink), vec![(11, 1060), (3, 220)]);
    assert!(!sink.types().contains(&"CompactionStarted"));

    // 切掉调用便已满足预算时仍须一起切掉结果；保留尾部命中结果则回退到调用前。
    for retain in [1, 2] {
        let mut history = vec![user_text("old", "old")];
        history.extend(compaction_tool_exchange());
        history.push(user_text("latest", "continue"));
        let provider = RecordingProvider::new(MockProvider::sequence(vec![MockScript::new()
            .text("ok")
            .complete()]));
        let sink = RecordingEvents::default();
        let budget = estimate_request_tokens(&request_with_messages(history[2..].to_vec()));
        run_session(
            &provider,
            request_with_messages(history.clone()),
            sample_turn(),
            &sink,
            CancellationToken::new(),
            &ctx,
            DEFAULT_MAX_TOOL_ROUNDS,
            turn_context(
                ContextBudget::from_context_window(budget, 0, 0),
                None,
                retain,
            ),
        )
        .await
        .expect("whole interaction truncation");
        let expected = if retain == 1 {
            &history[3..]
        } else {
            &history[1..]
        };
        assert_eq!(provider.requests()[0].messages, expected);
    }
}

#[tokio::test]
async fn compaction_outcome_metadata_flows_into_events() {
    struct ScriptedCompactionCtx {
        inner: TestContext,
        calls: AtomicU64,
    }

    #[async_trait]
    impl LoopContext for ScriptedCompactionCtx {
        async fn execute_tools(
            &self,
            calls: Vec<PendingToolInvocation>,
            events: LoopEventEmitter<'_>,
            cancel: CancellationToken,
        ) -> Vec<ToolCallResult> {
            self.inner.execute_tools(calls, events, cancel).await
        }

        async fn request_approval(
            &self,
            calls: &[PendingToolInvocation],
            already_approved_for_run: bool,
            events: LoopEventEmitter<'_>,
            cancel: CancellationToken,
        ) -> Result<Vec<ApprovalGate>, EngineError> {
            self.inner
                .request_approval(calls, already_approved_for_run, events, cancel)
                .await
        }

        fn next_message_id(&self) -> MessageId {
            self.inner.next_message_id()
        }

        fn next_request_id(&self) -> RequestId {
            self.inner.next_request_id()
        }

        async fn compact_history(
            &self,
            reason: AutoCompactionReason,
            summary_text: &str,
            _cancel: CancellationToken,
        ) -> Result<Option<CompactionOutcome>, EngineError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            assert_eq!(reason, AutoCompactionReason::HistorySoftLimit);
            assert!(!summary_text.is_empty());
            Ok(Some(CompactionOutcome {
                source_event_count: 99,
                compacted_through: EventSequence::new(42),
            }))
        }
    }

    let provider = RecordingProvider::new(MockProvider::sequence(vec![
        MockScript::new().text("host-backed summary").complete(),
        MockScript::new().text("done").complete(),
    ]));
    let ctx = ScriptedCompactionCtx {
        inner: TestContext::new(Vec::new()),
        calls: AtomicU64::new(0),
    };
    let sink = RecordingEvents::default();

    run_session(
        &provider,
        request_with_messages(numbered_messages(6, "with some body")),
        sample_turn(),
        &sink,
        CancellationToken::new(),
        &ctx,
        DEFAULT_MAX_TOOL_ROUNDS,
        turn_context(
            ContextBudget::from_context_window(1_000_000, 4_096, 0),
            Some(30),
            2,
        ),
    )
    .await
    .expect("soft-limit with host outcome");

    assert_eq!(ctx.calls.load(Ordering::SeqCst), 1);
    let started = sink
        .snapshot()
        .into_iter()
        .find_map(|envelope| match envelope.payload {
            AgentEvent::CompactionStarted { source_event_count } => Some(source_event_count),
            _ => None,
        })
        .expect("CompactionStarted");
    assert_eq!(started, 99);
    let completed = sink
        .snapshot()
        .into_iter()
        .find_map(|envelope| match envelope.payload {
            AgentEvent::CompactionCompleted {
                compacted_through, ..
            } => Some(compacted_through),
            _ => None,
        })
        .expect("CompactionCompleted");
    assert_eq!(completed, EventSequence::new(42));
}

#[tokio::test]
async fn compact_history_error_fails_the_run_instead_of_being_swallowed() {
    struct FailingCompactCtx {
        inner: TestContext,
    }

    #[async_trait]
    impl LoopContext for FailingCompactCtx {
        async fn execute_tools(
            &self,
            calls: Vec<PendingToolInvocation>,
            events: LoopEventEmitter<'_>,
            cancel: CancellationToken,
        ) -> Vec<ToolCallResult> {
            self.inner.execute_tools(calls, events, cancel).await
        }

        async fn request_approval(
            &self,
            calls: &[PendingToolInvocation],
            already_approved_for_run: bool,
            events: LoopEventEmitter<'_>,
            cancel: CancellationToken,
        ) -> Result<Vec<ApprovalGate>, EngineError> {
            self.inner
                .request_approval(calls, already_approved_for_run, events, cancel)
                .await
        }

        fn next_message_id(&self) -> MessageId {
            self.inner.next_message_id()
        }

        fn next_request_id(&self) -> RequestId {
            self.inner.next_request_id()
        }

        async fn compact_history(
            &self,
            _reason: AutoCompactionReason,
            _summary_text: &str,
            _cancel: CancellationToken,
        ) -> Result<Option<CompactionOutcome>, EngineError> {
            Err(EngineError::sink("session store unavailable"))
        }
    }

    let provider = RecordingProvider::new(MockProvider::sequence(vec![MockScript::new()
        .text("summary that will not be committed")
        .complete()]));
    let ctx = FailingCompactCtx {
        inner: TestContext::new(Vec::new()),
    };
    let sink = RecordingEvents::default();

    let error = run_session(
        &provider,
        request_with_messages(numbered_messages(6, "with some body")),
        sample_turn(),
        &sink,
        CancellationToken::new(),
        &ctx,
        DEFAULT_MAX_TOOL_ROUNDS,
        turn_context(
            ContextBudget::from_context_window(1_000_000, 4_096, 0),
            Some(30),
            2,
        ),
    )
    .await
    .expect_err("host compact failure must fail the run");

    assert!(matches!(
        error,
        EngineError::Sink(message) if message == "session store unavailable"
    ));
    assert!(
        !sink.types().contains(&"CompactionStarted"),
        "host 失败后不得继续发压缩事件三连"
    );
    // 宿主回调失败时事件出口仍可用：run 必须留下唯一终态 RunFailed，
    // 否则 CLI 路径的 run 停在 running 直到重启清扫。
    let events = sink.snapshot();
    let terminal_count = events
        .iter()
        .filter(|envelope| {
            matches!(
                envelope.payload,
                AgentEvent::RunFailed { .. }
                    | AgentEvent::RunCancelled { .. }
                    | AgentEvent::RunCompleted { .. }
            )
        })
        .count();
    assert_eq!(terminal_count, 1, "exactly one terminal event: {events:?}");
    assert!(
        matches!(
            events.last().map(|envelope| &envelope.payload),
            Some(AgentEvent::RunFailed { error, usage: None })
                if error.category == ErrorCategory::Internal
                    && error.message == "session store unavailable"
        ),
        "host 失败必须落 RunFailed 终态: {events:?}"
    );
}

#[tokio::test]
async fn manual_compaction_emits_events_and_returns_rebuilt_messages() {
    let provider = RecordingProvider::new(MockProvider::sequence(vec![MockScript::new()
        .text("manual summary")
        .complete()]));
    let mut messages = numbered_messages(2, "manual body");
    messages.extend(compaction_tool_exchange());
    messages.push(user_text("latest", "continue"));
    let ctx = TestContext::new(Vec::new());
    let sink = RecordingEvents::default();

    let rebuilt = run_manual_compaction(
        &provider,
        {
            let mut request = request_with_messages(messages.clone());
            request.session_id = Some(SessionId::from("stale-session"));
            request
        },
        sample_turn(),
        &sink,
        CancellationToken::new(),
        &ctx,
        turn_context(ContextBudget::default(), None, 2),
    )
    .await
    .expect("manual compaction");

    assert_eq!(rebuilt.len(), 4);
    assert_eq!(rebuilt[3].role, MessageRole::User);
    assert!(matches!(&rebuilt[3].content[0],
        ContentPart::Text(text) if text.text.contains("manual summary")));
    assert_eq!(rebuilt[..3], messages[2..]);

    // 不是 run：没有 RunStarted / RunCancelled / ContextPrepared。
    assert_eq!(
        sink.types(),
        vec![
            "Diagnostic",
            "CompactionStarted",
            "MessageCommitted.user",
            "CompactionCompleted"
        ]
    );
    let requests = provider.requests();
    assert!(requests
        .iter()
        .all(|request| request.session_id.as_ref() == Some(&sample_turn().session_id)));
    assert_eq!(requests.len(), 1);
    assert!(requests[0].tools.is_empty());
    let completed = sink
        .snapshot()
        .into_iter()
        .find_map(|envelope| match envelope.payload {
            AgentEvent::CompactionCompleted {
                summary_message_id, ..
            } => Some(summary_message_id),
            _ => None,
        })
        .expect("CompactionCompleted");
    assert_eq!(rebuilt[3].id, completed);
}

#[tokio::test]
async fn manual_compaction_rejects_when_nothing_to_compact() {
    let provider = RecordingProvider::new(MockProvider::sequence(Vec::new()));
    let ctx = TestContext::new(Vec::new());
    let sink = RecordingEvents::default();

    let error = run_manual_compaction(
        &provider,
        request_with_messages(vec![user_hello()]),
        sample_turn(),
        &sink,
        CancellationToken::new(),
        &ctx,
        TurnContext::default(),
    )
    .await
    .expect_err("nothing to compact");

    assert!(matches!(error, EngineError::Sink(_)));
    assert!(provider.requests().is_empty());
    assert!(sink.snapshot().is_empty());

    let mut pending = vec![compaction_tool_exchange()[0].clone()];
    pending.extend(numbered_messages(5, "waiting for result"));
    assert!(run_manual_compaction(
        &provider,
        request_with_messages(pending),
        sample_turn(),
        &sink,
        CancellationToken::new(),
        &ctx,
        TurnContext::default()
    )
    .await
    .is_err());
    assert!(provider.requests().is_empty(), "未闭合工具交互不得压缩");
    assert!(sink.snapshot().is_empty());
}

#[tokio::test]
async fn manual_compaction_fallback_is_bounded_and_observable() {
    for (script, reason) in [
        (
            MockScript::new()
                .usage(TokenUsage {
                    input_tokens: 123,
                    ..Default::default()
                })
                .text("partial output must be discarded")
                .fail(ProviderError::new(
                    pawork_domain::ProviderErrorKind::Network,
                    "PRIVATE_ERROR_BODY",
                )),
            "provider_error",
        ),
        (MockScript::new().complete(), "empty_response"),
    ] {
        let provider = RecordingProvider::new(MockProvider::sequence(vec![script]));
        let ctx = TestContext::new(Vec::new());
        let sink = RecordingEvents::default();
        let mut messages = vec![user_text(
            "constraint",
            &format!("Do not change defaults. {}", "x".repeat(50_000)),
        )];
        let mut exchange = compaction_tool_exchange();
        if let ContentPart::ToolResult(result) = &mut exchange[1].content[0] {
            result.is_error = true;
        }
        messages.extend(exchange);
        messages.extend(numbered_messages(2, "continue later"));
        let rebuilt = run_manual_compaction(
            &provider,
            request_with_messages(messages),
            sample_turn(),
            &sink,
            CancellationToken::new(),
            &ctx,
            TurnContext {
                retained_messages: 2,
                ..Default::default()
            },
        )
        .await
        .expect("honest fallback");
        let ContentPart::Text(summary) = &rebuilt.last().expect("summary").content[0] else {
            panic!("text")
        };
        assert!(summary.text.chars().count() <= 8_192 + 80);
        for fact in [
            "压缩降级",
            reason,
            "可能丢失事实",
            "R1-ORCHID-731",
            "status=error",
            "artifact-evidence",
        ] {
            assert!(summary.text.contains(fact), "missing {fact}");
        }
        assert!(!summary.text.contains("partial output"));
        let AgentEvent::Diagnostic { details, .. } = &sink.snapshot()[0].payload else {
            panic!("diagnostic")
        };
        assert_eq!(details["status"], "fallback");
        assert_eq!(details["fallback_reason"], reason);
        assert_eq!(details["input_preview_truncated"], true);
        assert!(details["max_input_tokens"].is_null(), "未知窗口不能编造");
        assert!(!details.to_string().contains("PRIVATE_ERROR_BODY"));
        if reason == "provider_error" {
            assert_eq!(details["usage"]["input_tokens"], 123);
        }
    }
}

#[tokio::test]
async fn manual_compaction_pre_cancelled_token_fails_without_provider_call() {
    // R-18：已取消的令牌不得发摘要请求、不得产生压缩事件，调用方收到取消。
    let provider = RecordingProvider::new(MockProvider::sequence(Vec::new()));
    let ctx = TestContext::new(Vec::new());
    let sink = RecordingEvents::default();
    let cancel = CancellationToken::new();
    cancel.cancel();

    let error = run_manual_compaction(
        &provider,
        request_with_messages(numbered_messages(5, "body")),
        sample_turn(),
        &sink,
        cancel,
        &ctx,
        turn_context(ContextBudget::default(), None, 2),
    )
    .await
    .expect_err("pre-cancelled compaction must fail");

    assert!(error.is_cancelled(), "应为取消错误，实际 {error:?}");
    assert!(provider.requests().is_empty(), "取消后不得发摘要请求");
    assert!(sink.snapshot().is_empty(), "取消后不得产生压缩事件");
}

#[tokio::test]
async fn manual_compaction_cancelled_summary_is_not_degraded() {
    // R-18：摘要进行中取消——不得降级为结构摘要继续提交，无压缩事件三连。
    let provider = RecordingProvider::new(MockProvider::sequence(vec![MockScript::new()
        .wait_for_cancellation()
        .fail(ProviderError::cancelled("summary cancelled"))]));
    let ctx = TestContext::new(Vec::new());
    let sink = RecordingEvents::default();
    let cancel = CancellationToken::new();

    let compaction = run_manual_compaction(
        &provider,
        request_with_messages(numbered_messages(5, "body")),
        sample_turn(),
        &sink,
        cancel.clone(),
        &ctx,
        turn_context(ContextBudget::default(), None, 2),
    );
    tokio::pin!(compaction);
    // 等摘要请求确实发出后再取消，脚本才确定性对齐。
    loop {
        tokio::select! {
            biased;
            result = &mut compaction => panic!("取消前不应完成，实际 {result:?}"),
            () = tokio::time::sleep(std::time::Duration::from_millis(1)) => {
                if !provider.requests().is_empty() {
                    break;
                }
            }
        }
    }
    cancel.cancel();
    let error = compaction
        .await
        .expect_err("cancelled compaction must fail");

    assert!(error.is_cancelled(), "应为取消错误，实际 {error:?}");
    assert_eq!(
        sink.types(),
        vec!["Diagnostic"],
        "取消只允许安全用量诊断，不提交压缩"
    );
    assert!(matches!(&sink.snapshot()[0].payload,
        AgentEvent::Diagnostic { details, .. } if details["status"] == "cancelled"));
}

#[tokio::test]
async fn long_conversation_never_exceeds_hard_limit() {
    let provider = GrowingProvider::new();
    let grow = MockTool::new(
        "grow",
        ToolResult::success(vec![ContentPart::Text(TextContent {
            text: "x".repeat(800),
        })]),
    );
    let ctx = TestContext::new(vec![grow]);
    let sink = RecordingEvents::default();
    let hard_limit = 1_200;

    let error = run_session(
        &provider,
        sample_request(vec![ToolDefinition {
            name: "grow".into(),
            description: "grow the context".into(),
            input_schema: serde_json::json!({"type": "object"}),
        }]),
        sample_turn(),
        &sink,
        CancellationToken::new(),
        &ctx,
        15,
        turn_context(
            ContextBudget::from_context_window(hard_limit, 0, 0),
            Some(500),
            4,
        ),
    )
    .await
    .expect_err("max tool rounds expected");
    assert!(matches!(error, EngineError::MaxToolRounds(15)));
    assert!(sink.types().contains(&"CompactionStarted"));

    let requests = provider.requests();
    let main_requests: Vec<&CanonicalModelRequest> = requests
        .iter()
        .filter(|request| !request.tools.is_empty())
        .collect();
    assert_eq!(main_requests.len(), 15);
    for request in &main_requests {
        let estimate = estimate_request_tokens(request);
        assert!(
            estimate <= hard_limit,
            "estimated {estimate} tokens for a main request with {} messages",
            request.messages.len()
        );
    }
}

// ---------- CU-12 请求侧观测图像裁剪 ----------

fn screenshot_tool(name: &str, b64: String) -> MockTool {
    MockTool::new(
        name,
        ToolResult::success(vec![
            ContentPart::Text(TextContent {
                text: format!("observation {name}"),
            }),
            ContentPart::Image(ImageContent {
                source: ImageSource::Base64(b64),
                media_type: "image/jpeg".into(),
                alt_text: None,
            }),
        ]),
    )
}

fn tool_def(name: &str) -> ToolDefinition {
    ToolDefinition {
        name: name.into(),
        description: format!("mock {name}"),
        input_schema: serde_json::json!({"type": "object"}),
    }
}

fn collect_base64_images(parts: &[ContentPart], images: &mut Vec<String>) {
    for part in parts {
        match part {
            ContentPart::ToolResult(result) => collect_base64_images(&result.content, images),
            ContentPart::Image(image) => {
                if let ImageSource::Base64(value) = &image.source {
                    images.push(value.clone());
                }
            }
            _ => {}
        }
    }
}

fn request_images(request: &CanonicalModelRequest) -> Vec<String> {
    let mut images = Vec::new();
    for message in &request.messages {
        collect_base64_images(&message.content, &mut images);
    }
    images
}

fn message_images(message: &Message) -> Vec<String> {
    let mut images = Vec::new();
    collect_base64_images(&message.content, &mut images);
    images
}

fn screenshot_run_setup() -> (
    RecordingProvider,
    TestContext,
    CanonicalModelRequest,
    String,
    String,
    String,
) {
    let image_a = "a".repeat(2_000);
    let image_b = "b".repeat(2_000);
    let image_c = "c".repeat(2_000);
    let provider = RecordingProvider::new(MockProvider::sequence(vec![
        MockScript::new()
            .tool_call("shot_a", serde_json::json!({}))
            .complete_with(StopReason::ToolUse),
        MockScript::new()
            .tool_call("shot_b", serde_json::json!({}))
            .complete_with(StopReason::ToolUse),
        MockScript::new()
            .tool_call("shot_c", serde_json::json!({}))
            .complete_with(StopReason::ToolUse),
        MockScript::new().text("done").complete(),
    ]));
    let ctx = TestContext::new(vec![
        screenshot_tool("shot_a", image_a.clone()),
        screenshot_tool("shot_b", image_b.clone()),
        screenshot_tool("shot_c", image_c.clone()),
    ]);
    let request = sample_request(vec![
        tool_def("shot_a"),
        tool_def("shot_b"),
        tool_def("shot_c"),
    ]);
    (provider, ctx, request, image_a, image_b, image_c)
}

#[tokio::test]
async fn observation_images_trimmed_in_request_copy_but_persisted_in_events() {
    let (provider, ctx, request, image_a, image_b, image_c) = screenshot_run_setup();
    let sink = RecordingEvents::default();
    // 图像保留预算 = max_input_tokens × 4 = 3_000 字节：最新观测之外只留得下一张旧图。
    let context = turn_context(ContextBudget::from_context_window(750, 0, 0), None, 4);

    run_session(
        &provider,
        request,
        sample_turn(),
        &sink,
        CancellationToken::new(),
        &ctx,
        DEFAULT_MAX_TOOL_ROUNDS,
        context,
    )
    .await
    .expect("multi-round screenshot loop");

    let requests = provider.requests();
    assert_eq!(requests.len(), 4);
    // 第 2 轮：A 是当时最新观测，原样带上（最新观测仍可用）。
    assert_eq!(request_images(&requests[1]), vec![image_a.clone()]);
    // 第 3 轮：B 为最新观测，A 在预算内，两图都保留。
    assert_eq!(
        request_images(&requests[2]),
        vec![image_a.clone(), image_b.clone()]
    );
    // 第 4 轮：最新观测 C 无条件保留；预算 3_000 留住 B（2_000），
    // 再留 A 会到 4_000 超预算 → A 被裁剪成文本说明。请求图像字节
    // 4_000 受控（< 未裁剪的 6_000，上界 = 预算 3_000 + 最新观测 2_000）。
    assert_eq!(
        request_images(&requests[3]),
        vec![image_b.clone(), image_c.clone()]
    );
    let round4 = serde_json::to_string(&requests[3].messages).expect("serialize round 4");
    assert_eq!(round4.matches("image trimmed").count(), 1);
    assert!(round4.contains("retained in session history"));
    // 被裁剪的旧动作结果保留文本部分（观测 metadata 不丢）。
    assert!(round4.contains("observation shot_a"));

    // 裁剪本身以 Diagnostic 事件留痕（每轮最多一次，仅第 4 轮前触发）。
    let trim_events: Vec<serde_json::Value> = sink
        .snapshot()
        .into_iter()
        .filter_map(|envelope| match envelope.payload {
            AgentEvent::Diagnostic { code, details }
                if code == "context.observation_images_trimmed" =>
            {
                Some(details)
            }
            _ => None,
        })
        .collect();
    assert_eq!(trim_events.len(), 1);
    assert_eq!(trim_events[0]["trimmed_images"], 1);
    assert_eq!(trim_events[0]["trimmed_bytes"], 2_000);
    assert_eq!(trim_events[0]["retained_images"], 2);

    // 持久历史不裁剪：三条已提交工具消息仍带原始图像（重放源不变）。
    let persisted: Vec<Vec<String>> = tool_messages(&sink).iter().map(message_images).collect();
    assert_eq!(
        persisted,
        vec![
            vec![image_a.clone()],
            vec![image_b.clone()],
            vec![image_c.clone()]
        ]
    );
    assert!(sink.types().contains(&"RunCompleted"));
}

#[tokio::test]
async fn observation_images_untouched_without_context_limits() {
    let (provider, ctx, request, image_a, image_b, image_c) = screenshot_run_setup();
    let sink = RecordingEvents::default();

    run_session(
        &provider,
        request,
        sample_turn(),
        &sink,
        CancellationToken::new(),
        &ctx,
        DEFAULT_MAX_TOOL_ROUNDS,
        TurnContext::default(),
    )
    .await
    .expect("default context keeps untrimmed behaviour");

    // TurnContext::default()（limits 未配置）不裁剪：三图全部随请求发出，无 Diagnostic。
    let requests = provider.requests();
    assert_eq!(requests.len(), 4);
    assert_eq!(
        request_images(&requests[3]),
        vec![image_a, image_b, image_c]
    );
    assert!(!sink.types().contains(&"Diagnostic"));
}
