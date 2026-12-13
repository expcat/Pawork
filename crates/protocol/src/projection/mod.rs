//! Timeline 投影 reducer：host 分页历史与 GUI live 流的单一同源实现。
//!
//! 背景（S12-CR08-08 / R3 波 C）：此前 host `timeline()` 用
//! `project_timeline_item` 把持久化事件映射为 [`TimelineItem`](crate::TimelineItem)，
//! desktop `projection.rs` 再用字符串匹配 + 手工 JSON 解构消费同一批条目，live 臂
//! （[`AppEvent`](crate::AppEvent)）与历史臂语义各自生长，去重 / committed 替换 /
//! tool 回填在两端不一致。本模块把两臂收敛到同一合并核：
//!
//! - [`project_event`]：持久化 `AgentEventEnvelope` → presentation-safe
//!   `TimelineItem`（每个持久序号一条，正文与思考共享 committed）；
//! - [`TimelineProjection`]：去重（session sequence）、有序插入
//!   （partition_point）、assistant delta 合并与 committed 替换、tool 身份锚点
//!   （live / 历史统一使用 `run+tool_call_id`）全部单一实现；
//! - resume 三态：Replay 保留基线、SnapshotRequired 清基线、UpToDate 不动。
//! - fork 边界（R6/ADR-040 D5）：[`TimelineEntry::fork_boundary`] 以强类型
//!   标记 run 终止条目（历史 `RunCompleted/RunCancelled/RunFailed` 与 live
//!   `RunState::{Completed,Cancelled,Failed}`），Desktop fork 单点判型；
//!   wire / golden 形状不变。
//!
//! 本模块是纯数据投影，不进 wire 帧：[`TimelineEntry`] 系列不加 serde derive，
//! 序列化只发生在测试渲染层。分页游标元数据（next_sequence/complete）留在
//! 消费方适配层，reducer 只管 entries 语义。

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Bound::{self, Excluded, Unbounded};
use std::ops::Deref;

use pawork_domain::{
    AgentEvent, AgentEventEnvelope, ApprovalDecision, ContentPart, MessageRole, ServerToolEvent,
    TokenUsage,
};

use crate::app::{AppEvent, AppEventEnvelope, RunState, TimelineItem, TimelineItemKind};
use crate::ResumeDisposition;

const TOOL_CONTEXT_ID_KEY: &str = "_pawork_tool_call_id";
const TOOL_CONTEXT_DETAIL_KEY: &str = "detail";

/// 把持久化的 Agent 事件投影为 presentation-safe 的 Timeline 条目。
///
/// Host `timeline()` 与历史臂共用映射；API 1.14 增加可见思考和
/// message identity，单个 committed 不拆成多个相同 sequence 的 wire 条目。
pub fn project_event(envelope: &AgentEventEnvelope) -> Option<TimelineItem> {
    let (kind, text, tool_name, status, detail) = match &envelope.payload {
        AgentEvent::MessageCommitted { message } => match message.role {
            MessageRole::User => (
                TimelineItemKind::UserMessage,
                Some(join_text(&message.content)),
                None,
                None,
                None,
            ),
            MessageRole::Assistant => (
                TimelineItemKind::AssistantMessage,
                Some(join_text(&message.content)),
                None,
                None,
                None,
            ),
            _ => return None,
        },
        AgentEvent::AssistantTextDelta { delta, .. } => (
            TimelineItemKind::AssistantDelta,
            Some(delta.clone()),
            None,
            None,
            None,
        ),
        AgentEvent::AssistantThinkingDelta { delta, .. } => (
            TimelineItemKind::ThinkingDelta,
            Some(delta.clone()),
            None,
            None,
            None,
        ),
        AgentEvent::ToolCallStarted { tool_call_id, name } => (
            TimelineItemKind::ToolStarted,
            None,
            Some(name.clone()),
            Some("running".into()),
            Some(tool_timeline_context(tool_call_id.as_str(), None)),
        ),
        AgentEvent::ToolCallArgumentsDelta {
            tool_call_id,
            json_delta,
        } => (
            TimelineItemKind::Other,
            Some(json_delta.clone()),
            None,
            Some("tool_arguments".into()),
            Some(tool_timeline_context(tool_call_id.as_str(), None)),
        ),
        AgentEvent::ToolOutputDelta {
            tool_call_id,
            delta,
            ..
        } => (
            TimelineItemKind::ToolOutput,
            Some(delta.clone()),
            None,
            None,
            Some(tool_timeline_context(tool_call_id.as_str(), None)),
        ),
        AgentEvent::ToolExecutionCompleted {
            tool_call_id,
            result,
        } => {
            let display_detail = sandbox_timeline_detail(&result.metadata);
            (
                TimelineItemKind::ToolCompleted,
                Some(tool_result_text(result)),
                result.tool_name.clone(),
                Some(
                    if result.is_error {
                        "failed"
                    } else {
                        "succeeded"
                    }
                    .into(),
                ),
                Some(tool_timeline_context(
                    tool_call_id.as_str(),
                    display_detail.as_deref(),
                )),
            )
        }
        AgentEvent::ServerTool(event) => {
            let context = Some(tool_timeline_context(event.tool_call_id().as_str(), None));
            match project_server_tool_event(&envelope.run_id, event)? {
                AppEvent::ToolStarted { name, .. } => (
                    TimelineItemKind::ToolStarted,
                    None,
                    Some(name),
                    Some("running".into()),
                    context,
                ),
                AppEvent::ToolOutput { delta, .. } => (
                    TimelineItemKind::ToolOutput,
                    Some(delta),
                    None,
                    None,
                    context,
                ),
                AppEvent::ToolCompleted { success, .. } => (
                    TimelineItemKind::ToolCompleted,
                    None,
                    None,
                    Some(if success { "succeeded" } else { "failed" }.into()),
                    context,
                ),
                _ => unreachable!("server tool projection only emits tool display events"),
            }
        }
        AgentEvent::ToolApprovalRequested { reason, .. } => (
            TimelineItemKind::ApprovalRequested,
            None,
            None,
            Some("pending".into()),
            Some(reason.clone()),
        ),
        AgentEvent::ToolApprovalResponded { decision, .. } => (
            TimelineItemKind::ApprovalResponded,
            None,
            None,
            Some(decision_status(decision)),
            None,
        ),
        AgentEvent::RunStarted { .. } => (TimelineItemKind::RunStarted, None, None, None, None),
        AgentEvent::RunCompleted { usage, .. } => (
            TimelineItemKind::RunCompleted,
            serde_json::to_string(usage).ok(),
            None,
            None,
            None,
        ),
        AgentEvent::RunCancelled { usage, .. } => (
            TimelineItemKind::RunCancelled,
            usage
                .as_ref()
                .and_then(|usage| serde_json::to_string(usage).ok()),
            None,
            None,
            None,
        ),
        AgentEvent::RunFailed { error, usage } => (
            TimelineItemKind::RunFailed,
            usage
                .as_ref()
                .and_then(|usage| serde_json::to_string(usage).ok()),
            None,
            Some("failed".into()),
            Some(error.message.clone()),
        ),
        AgentEvent::Diagnostic { code, details } => (
            TimelineItemKind::Diagnostic,
            None,
            None,
            None,
            Some(format!("{code}: {details}")),
        ),
        AgentEvent::CheckpointCreated { checkpoint_id, .. } => (
            TimelineItemKind::Other,
            None,
            None,
            None,
            Some(format!("checkpoint {}", checkpoint_id.as_str())),
        ),
        AgentEvent::CheckpointRolledBack { checkpoint_id } => (
            TimelineItemKind::Other,
            None,
            None,
            None,
            Some(format!("rollback {}", checkpoint_id.as_str())),
        ),
        _ => return None,
    };
    let (message_id, thinking_text) = match &envelope.payload {
        AgentEvent::MessageCommitted { message } if message.role == MessageRole::Assistant => {
            let text = message
                .content
                .iter()
                .filter_map(|part| match part {
                    ContentPart::Thinking(content) if !content.redacted => {
                        Some(content.text.as_str())
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n");
            (
                Some(message.id.as_str().to_string()),
                (!text.is_empty()).then_some(text),
            )
        }
        AgentEvent::AssistantTextDelta { message_id, .. }
        | AgentEvent::AssistantThinkingDelta { message_id, .. } => {
            (Some(message_id.as_str().to_string()), None)
        }
        _ => (None, None),
    };
    Some(TimelineItem {
        sequence: envelope.sequence.0,
        event_id: envelope.event_id.as_str().to_string(),
        kind,
        run_id: Some(envelope.run_id.as_str().to_string()),
        text,
        message_id,
        thinking_text,
        tool_name,
        status,
        detail,
        timestamp: envelope.timestamp.as_unix_millis().to_string(),
    })
}

/// Provider 服务端工具复用既有展示事件；不进入本地工具执行或审批链。
/// Host 实时广播与持久化历史共用这一映射，保留调用身份与引用来源。
pub fn project_server_tool_event(
    run_id: &pawork_domain::RunId,
    event: &ServerToolEvent,
) -> Option<AppEvent> {
    let run_id = run_id.clone();
    let tool_call_id = event.tool_call_id().clone();
    Some(match event {
        ServerToolEvent::Started { name, .. } => AppEvent::ToolStarted {
            run_id,
            tool_call_id,
            name: name.clone(),
        },
        ServerToolEvent::CitationAdded { citation, .. } => {
            let text = [
                citation.title.as_deref(),
                citation.url.as_deref(),
                citation.text.as_deref(),
            ]
            .into_iter()
            .flatten()
            .filter(|value| !value.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
            if text.is_empty() {
                return None;
            }
            AppEvent::ToolOutput {
                run_id,
                tool_call_id,
                delta: format!("{text}\n"),
                truncated: false,
                artifact_id: None,
            }
        }
        ServerToolEvent::Completed { .. } | ServerToolEvent::Failed { .. } => {
            AppEvent::ToolCompleted {
                run_id,
                tool_call_id,
                success: matches!(event, ServerToolEvent::Completed { .. }),
            }
        }
        _ => return None,
    })
}

/// Only the directory tool's documented result fields are included, never arbitrary metadata.
fn tool_result_text(result: &pawork_domain::ToolResultContent) -> String {
    let text = join_text(&result.content);
    if result.tool_name.as_deref() == Some("list_directory") {
        if let (Some(path), Some(total)) = (
            result
                .metadata
                .get("path")
                .and_then(serde_json::Value::as_str),
            result
                .metadata
                .get("total")
                .and_then(serde_json::Value::as_u64),
        ) {
            let summary = serde_json::to_string_pretty(&serde_json::json!({
                "path": path, "total": total,
                "offset": result.metadata.get("offset"), "truncated": result.metadata.get("truncated")
            })).unwrap_or_default();
            return if text.is_empty() {
                summary
            } else {
                format!("{summary}\n{text}")
            };
        }
    }
    text
}

fn sandbox_timeline_detail(metadata: &serde_json::Value) -> Option<String> {
    let sandbox = metadata.get("sandbox")?;
    if !sandbox.get("fallback")?.as_bool()? {
        return None;
    }
    let isolation = sandbox
        .get("isolation")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("unknown");
    let backend = sandbox
        .get("backend")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("unknown");
    Some(format!("沙箱回退：isolation={isolation} backend={backend}"))
}

/// `TimelineItem` 的 wire 形状在 R3 冻结，不能新增 `tool_call_id` 字段。工具
/// 历史投影仍必须保留稳定身份，否则同一 run 并发工具的 output/completed 会串线。
/// 因此把关联上下文编码进既有 `detail` 字符串；reducer 消费时剥离，仅把可展示
/// 的 `detail` 留给 [`TimelineEntryKind::ToolCall`]。
fn tool_timeline_context(tool_call_id: &str, detail: Option<&str>) -> String {
    let mut context = serde_json::Map::new();
    context.insert(
        TOOL_CONTEXT_ID_KEY.into(),
        serde_json::Value::String(tool_call_id.to_string()),
    );
    if let Some(detail) = detail {
        context.insert(
            TOOL_CONTEXT_DETAIL_KEY.into(),
            serde_json::Value::String(detail.to_string()),
        );
    }
    serde_json::Value::Object(context).to_string()
}

fn parse_tool_timeline_context(detail: Option<&str>) -> (Option<String>, Option<String>) {
    let Some(raw) = detail else {
        return (None, None);
    };
    let Ok(context) = serde_json::from_str::<serde_json::Value>(raw) else {
        return (None, Some(raw.to_string()));
    };
    let Some(tool_call_id) = context
        .get(TOOL_CONTEXT_ID_KEY)
        .and_then(serde_json::Value::as_str)
    else {
        return (None, Some(raw.to_string()));
    };
    let display_detail = context
        .get(TOOL_CONTEXT_DETAIL_KEY)
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);
    (Some(tool_call_id.to_string()), display_detail)
}

fn join_text(parts: &[ContentPart]) -> String {
    let mut text = String::new();
    for part in parts {
        if let ContentPart::Text(content) = part {
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(&content.text);
        } else if let ContentPart::Video(video) = part {
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(&format!("[video: {}] {}", video.media_type, video.url));
        }
    }
    text
}

fn decision_status(decision: &ApprovalDecision) -> String {
    match decision {
        ApprovalDecision::ApprovedOnce => "approve_once".into(),
        ApprovalDecision::ApprovedForRun => "approve_for_run".into(),
        ApprovalDecision::Denied => "deny".into(),
        ApprovalDecision::Cancelled => "cancelled".into(),
    }
}

/// 渲染态条目种类（纯数据，非 wire 类型，不进帧）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TimelineEntryKind {
    UserMessage {
        text: String,
    },
    AssistantMessage {
        text: String,
    },
    Thinking {
        text: String,
    },
    ToolCall {
        name: String,
        status: String,
        detail: Option<String>,
        arguments: Option<String>,
    },
    RunState(String),
    Error(String),
}

/// 合法 Desktop fork 边界（纯数据，非 wire 类型）。R6/ADR-040 D5：fork 只许
/// 切在闭合 turn 边界，因此仅历史 `RunCompleted/RunCancelled/RunFailed` 与
/// live `RunState::{Completed,Cancelled,Failed}` 产生该标记；`RunStarted`、
/// `Interrupted`、message / tool / diagnostic 一律不是边界。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ForkBoundary {
    Completed,
    Cancelled,
    Failed,
}

/// 渲染态时间线条目（纯数据，非 wire 类型，不进帧）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimelineEntry {
    pub sequence: u64,
    pub event_id: String,
    pub kind: TimelineEntryKind,
    /// reducer 单点判型的 fork 边界标记；Desktop 不复制事件词表再判一遍。
    pub fork_boundary: Option<ForkBoundary>,
    pub timestamp: String,
    pub run_id: Option<String>,
}

impl TimelineEntry {
    /// 是否为合法 Desktop fork 边界。connected / active session 由调用方
    /// 另行校验；判定只依赖本标记，禁止对 `kind` 文案做字符串匹配。
    pub fn is_fork_boundary(&self) -> bool {
        self.fork_boundary.is_some()
    }
}

/// Assistant 流式合并锚点：同一 run + message 的 delta 追加到同一条目。
/// 用 event_id / sequence 回查，不存会因中间插入而失效的 index。
#[derive(Clone, Debug, PartialEq, Eq)]
struct AssistantAnchor {
    run_id: Option<String>,
    message_id: Option<String>,
    event_id: String,
    sequence: u64,
    /// 历史 committed 已用权威全文替换该 live message；后到的同 message delta
    /// 只标记 sequence 已消费，不得再次追加或新开条目。
    committed: bool,
    thinking: bool,
    /// Uncommitted fragments stay sequence-ordered across late history pages.
    fragments: BTreeMap<u64, (String, String, String)>,
}

/// Tool 条目锚点：ToolCompleted/ToolOutput 优先按 run + tool_call_id 回填；
/// 旧历史条目缺少身份时，仅在 run（及可用 name）内唯一候选时兼容回填。
/// 用 event_id / sequence 回查，不存会因中间插入而失效的 index。
#[derive(Clone, Debug, PartialEq, Eq)]
struct ToolAnchor {
    run_id: Option<String>,
    tool_call_id: Option<String>,
    name: Option<String>,
    event_id: String,
    sequence: u64,
    // A status-only completion leaves earlier output eligible for backfill.
    result_sequence: Option<u64>,
    // Byte lengths of the ordered output suffix in the entry's detail.
    output_lengths: BTreeMap<u64, usize>,
}

impl ToolAnchor {
    fn output_offset(&mut self, detail: &str, from: Bound<u64>) -> usize {
        let later_bytes = self
            .output_lengths
            .range((from, Unbounded))
            .map(|(_, &len)| len)
            .sum();
        if let Some(offset) = detail
            .len()
            .checked_sub(later_bytes)
            .filter(|&offset| detail.is_char_boundary(offset))
        {
            return offset;
        }
        // The public entry may have been edited. Discard invalid offsets.
        self.output_lengths.clear();
        detail.len()
    }

    fn insert_output(&mut self, detail: &mut Option<String>, sequence: u64, delta: &str) -> bool {
        // The persisted result supersedes output through its sequence.
        if delta.is_empty()
            || self
                .result_sequence
                .is_some_and(|result| sequence <= result)
        {
            return false;
        }
        let detail = detail.get_or_insert_with(String::new);
        let offset = self.output_offset(detail, Excluded(sequence));
        detail.insert_str(offset, delta);
        self.output_lengths.insert(sequence, delta.len());
        true
    }

    fn replace_result(
        &mut self,
        detail: &mut Option<String>,
        sequence: u64,
        text: Option<&str>,
        extra: Option<&str>,
    ) {
        let Some(result) = text.or(extra) else {
            return;
        };
        let detail = detail.get_or_insert_with(String::new);
        // A historical result replaces output through completion. Later
        // output, such as citations, may already be visible.
        let offset = self.output_offset(detail, Excluded(sequence));
        if text.is_some() {
            match extra.filter(|extra| !extra.is_empty()) {
                Some(extra) => detail.replace_range(..offset, &format!("{result}\n{extra}")),
                None => detail.replace_range(..offset, result),
            }
        } else {
            let separator = if offset > 0 { "\n" } else { "" };
            detail.insert_str(offset, &format!("{separator}{result}"));
        }
        self.output_lengths.retain(|&seq, _| seq > sequence);
        self.result_sequence = Some(self.result_sequence.unwrap_or(sequence).max(sequence));
    }

    fn merge_start_output(
        &mut self,
        detail: &mut Option<String>,
        mut start: ToolAnchor,
        start_detail: &str,
    ) {
        // Legacy pages can already have attached output to the ID-less row.
        // Recover its segments so they interleave with the placeholder's output by sequence.
        let offset = start.output_offset(start_detail, Unbounded);
        let (prefix, mut suffix) = start_detail.split_at(offset);
        match (self.result_sequence, start.result_sequence) {
            (current, Some(result)) if current.is_none_or(|current| current < result) => {
                self.replace_result(detail, result, Some(prefix), None);
            }
            (None, None) => detail.get_or_insert_with(String::new).insert_str(0, prefix),
            _ => {}
        }
        for (sequence, len) in start.output_lengths {
            let Some((delta, rest)) = suffix.split_at_checked(len) else {
                break;
            };
            self.insert_output(detail, sequence, delta);
            suffix = rest;
        }
    }
}

struct TimelineIdentity {
    event_id: String,
    sequence: u64,
}

type ToolOutputChunks = BTreeMap<u64, String>;

/// Timeline 投影 reducer：历史臂（[`TimelineItem`]）与 live 臂
/// （[`AppEventEnvelope`]）共用去重 / 有序插入 / 锚点合并核。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TimelineProjection {
    /// 渲染态条目（按 session sequence 升序）。
    pub entries: Vec<TimelineEntry>,
    /// 已消费的 session sequence（live 与分页共用的去重集）。
    seen: BTreeSet<u64>,
    assistant_anchors: Vec<AssistantAnchor>,
    tool_anchors: Vec<ToolAnchor>,
    /// Output awaiting its (run_id, tool_call_id) anchor, ordered by session sequence.
    pending_tool_outputs: BTreeMap<(Option<String>, String), ToolOutputChunks>,
    tool_arguments: BTreeMap<(String, String), BTreeMap<u64, String>>,
    run_usages: BTreeMap<String, TokenUsage>,
}

impl Deref for TimelineProjection {
    type Target = [TimelineEntry];

    fn deref(&self) -> &Self::Target {
        &self.entries
    }
}

impl TimelineProjection {
    /// 合并单条历史条目（分页臂）。历史中的 assistant 形状是「delta 序列 +
    /// 末尾 committed 消息」：delta 逐段合并，committed 到达时以提交文本替换
    /// 累积文本，保证历史回放不双份渲染。
    pub fn apply_item(&mut self, item: &TimelineItem) {
        // History carries authoritative completion facts omitted from the live notification.
        // Hydrate them even when the live event already consumed the same sequence.
        if matches!(
            item.kind,
            TimelineItemKind::RunCompleted
                | TimelineItemKind::RunCancelled
                | TimelineItemKind::RunFailed
        ) {
            if let (Some(run), Some(usage)) = (
                item.run_id.as_ref(),
                item.text
                    .as_deref()
                    .and_then(|text| serde_json::from_str::<TokenUsage>(text).ok()),
            ) {
                self.run_usages.insert(run.clone(), usage);
            }
        }
        match &item.kind {
            TimelineItemKind::UserMessage => {
                if self.seen.insert(item.sequence) {
                    self.insert_entry(TimelineEntry {
                        sequence: item.sequence,
                        event_id: item.event_id.clone(),
                        kind: TimelineEntryKind::UserMessage {
                            text: item.text.clone().unwrap_or_default(),
                        },
                        fork_boundary: None,
                        timestamp: item.timestamp.clone(),
                        run_id: item.run_id.clone(),
                    });
                }
            }
            TimelineItemKind::AssistantDelta | TimelineItemKind::ThinkingDelta => {
                if self.seen.insert(item.sequence) {
                    self.append_assistant_delta(
                        item.sequence,
                        item.event_id.clone(),
                        item.timestamp.clone(),
                        item.run_id.as_deref(),
                        item.message_id.as_deref(),
                        item.text.as_deref().unwrap_or_default(),
                        item.kind == TimelineItemKind::ThinkingDelta,
                    );
                }
            }
            TimelineItemKind::AssistantMessage => {
                if !self.seen.insert(item.sequence) {
                    return;
                }
                self.commit_assistant_text(item, false, item.text.as_deref().unwrap_or_default());
                // Even an empty committed thinking block closes its stream so
                // late deltas cannot resurrect non-visible/redacted content.
                self.commit_assistant_text(
                    item,
                    true,
                    item.thinking_text.as_deref().unwrap_or_default(),
                );
            }
            TimelineItemKind::ToolStarted => {
                let (tool_call_id, display_detail) =
                    parse_tool_timeline_context(item.detail.as_deref());
                if !self.seen.insert(item.sequence) {
                    if let Some(tool_call_id) = tool_call_id.as_deref() {
                        self.enrich_tool_anchor(
                            item.sequence,
                            item.run_id.as_deref(),
                            tool_call_id,
                            item.tool_name.as_deref(),
                        );
                    }
                    return;
                }
                let name = item.tool_name.clone().unwrap_or_else(|| "tool".into());
                if self.merge_tool_start(
                    item.sequence,
                    &item.event_id,
                    &item.timestamp,
                    item.run_id.as_deref(),
                    tool_call_id.as_deref(),
                    &name,
                ) {
                    return;
                }
                self.insert_entry(TimelineEntry {
                    sequence: item.sequence,
                    event_id: item.event_id.clone(),
                    kind: TimelineEntryKind::ToolCall {
                        name: name.clone(),
                        status: item.status.clone().unwrap_or_else(|| "running".into()),
                        detail: display_detail,
                        arguments: None,
                    },
                    fork_boundary: None,
                    timestamp: item.timestamp.clone(),
                    run_id: item.run_id.clone(),
                });
                if let Some(identity) = self.anchor_after_insert(&item.event_id, item.sequence) {
                    self.add_tool_anchor(ToolAnchor {
                        run_id: item.run_id.clone(),
                        tool_call_id,
                        name: Some(name),
                        event_id: identity.event_id,
                        sequence: identity.sequence,
                        result_sequence: None,
                        output_lengths: BTreeMap::new(),
                    });
                }
                self.refresh_tool_arguments();
            }
            TimelineItemKind::ToolOutput => {
                let (tool_call_id, _) = parse_tool_timeline_context(item.detail.as_deref());
                self.apply_tool_output(
                    item.sequence,
                    item.run_id.as_deref(),
                    tool_call_id.as_deref(),
                    item.tool_name.as_deref(),
                    item.text.as_deref().unwrap_or_default(),
                );
            }
            TimelineItemKind::ToolCompleted => {
                let fresh = self.seen.insert(item.sequence);
                let status = item.status.as_deref().unwrap_or("succeeded");
                let (tool_call_id, display_detail) =
                    parse_tool_timeline_context(item.detail.as_deref());
                if let Some((anchor, entry_status, detail)) = self.tool_entry_mut(
                    item.run_id.as_deref(),
                    tool_call_id.as_deref(),
                    item.tool_name.as_deref(),
                ) {
                    entry_status.replace_range(.., status);
                    anchor.replace_result(
                        detail,
                        item.sequence,
                        item.text.as_deref(),
                        display_detail.as_deref(),
                    );
                    self.refresh_tool_arguments();
                    return;
                } else if fresh {
                    let name = item.tool_name.clone().unwrap_or_else(|| "tool".into());
                    let result_sequence =
                        (item.text.is_some() || display_detail.is_some()).then_some(item.sequence);
                    self.insert_entry(TimelineEntry {
                        sequence: item.sequence,
                        event_id: item.event_id.clone(),
                        kind: TimelineEntryKind::ToolCall {
                            name: name.clone(),
                            status: status.to_string(),
                            detail: match (&item.text, display_detail.as_deref()) {
                                (Some(text), Some(extra)) => Some(format!("{text}\n{extra}")),
                                _ => item.text.clone().or(display_detail),
                            },
                            arguments: None,
                        },
                        fork_boundary: None,
                        timestamp: item.timestamp.clone(),
                        run_id: item.run_id.clone(),
                    });
                    self.add_tool_anchor(ToolAnchor {
                        run_id: item.run_id.clone(),
                        tool_call_id,
                        name: Some(name),
                        event_id: item.event_id.clone(),
                        sequence: item.sequence,
                        result_sequence,
                        output_lengths: BTreeMap::new(),
                    });
                    self.refresh_tool_arguments();
                }
            }
            TimelineItemKind::RunStarted
            | TimelineItemKind::RunCompleted
            | TimelineItemKind::RunCancelled => {
                if self.seen.insert(item.sequence) {
                    let (state, fork_boundary) = match item.kind {
                        TimelineItemKind::RunStarted => ("started", None),
                        TimelineItemKind::RunCompleted => {
                            ("completed", Some(ForkBoundary::Completed))
                        }
                        TimelineItemKind::RunCancelled => {
                            ("cancelled", Some(ForkBoundary::Cancelled))
                        }
                        _ => unreachable!("matched arm guarantees run kind"),
                    };
                    self.insert_entry(TimelineEntry {
                        sequence: item.sequence,
                        event_id: item.event_id.clone(),
                        kind: TimelineEntryKind::RunState(format!("run {state}")),
                        fork_boundary,
                        timestamp: item.timestamp.clone(),
                        run_id: item.run_id.clone(),
                    });
                }
            }
            TimelineItemKind::RunFailed => {
                if !self.seen.insert(item.sequence) {
                    if let Some(entry) = self.entries.iter_mut().find(|entry| {
                        entry.sequence == item.sequence && entry.run_id == item.run_id
                    }) {
                        if let Some(reason) =
                            item.detail.as_deref().filter(|reason| !reason.is_empty())
                        {
                            entry.kind =
                                TimelineEntryKind::RunState(format!("run failed · {reason}"));
                        }
                    }
                } else {
                    let reason = item.detail.as_deref().unwrap_or_default();
                    let label = if reason.is_empty() {
                        "run failed".to_string()
                    } else {
                        format!("run failed · {reason}")
                    };
                    self.insert_entry(TimelineEntry {
                        sequence: item.sequence,
                        event_id: item.event_id.clone(),
                        kind: TimelineEntryKind::RunState(label),
                        fork_boundary: Some(ForkBoundary::Failed),
                        timestamp: item.timestamp.clone(),
                        run_id: item.run_id.clone(),
                    });
                }
            }
            TimelineItemKind::ApprovalRequested => {
                if self.seen.insert(item.sequence) {
                    let tool = item.tool_name.as_deref().unwrap_or("tool");
                    let reason = item
                        .text
                        .as_deref()
                        .or(item.detail.as_deref())
                        .unwrap_or_default();
                    self.insert_entry(TimelineEntry {
                        sequence: item.sequence,
                        event_id: item.event_id.clone(),
                        kind: TimelineEntryKind::RunState(if reason.is_empty() {
                            format!("approval requested · {tool}")
                        } else {
                            format!("approval requested · {tool} · {reason}")
                        }),
                        fork_boundary: None,
                        timestamp: item.timestamp.clone(),
                        run_id: item.run_id.clone(),
                    });
                }
            }
            TimelineItemKind::ApprovalResponded => {
                if self.seen.insert(item.sequence) {
                    let decision = item
                        .status
                        .as_deref()
                        .or(item.detail.as_deref())
                        .or(item.text.as_deref())
                        .unwrap_or("responded");
                    self.insert_entry(TimelineEntry {
                        sequence: item.sequence,
                        event_id: item.event_id.clone(),
                        kind: TimelineEntryKind::RunState(format!("approval {decision}")),
                        fork_boundary: None,
                        timestamp: item.timestamp.clone(),
                        run_id: item.run_id.clone(),
                    });
                }
            }
            TimelineItemKind::Diagnostic => {
                // 持久化 Diagnostic 没有 level；与 live 臂保持一致，只把
                // sandbox.fallback / checkpoint.snapshot_failed 作为运行提示
                // 展示。其它信息诊断（例如
                // resources.injected）不是用户错误，不能在重放后变成 Error。
                if let Some((message, fallback)) =
                    historical_hint_diagnostic_message(item.detail.as_deref())
                {
                    if self.seen.insert(item.sequence) {
                        self.insert_entry(TimelineEntry {
                            sequence: item.sequence,
                            event_id: item.event_id.clone(),
                            kind: TimelineEntryKind::RunState(hint_diagnostic_label(
                                message, fallback,
                            )),
                            fork_boundary: None,
                            timestamp: item.timestamp.clone(),
                            run_id: item.run_id.clone(),
                        });
                    }
                }
            }
            TimelineItemKind::Other if item.status.as_deref() == Some("tool_arguments") => {
                let (call, _) = parse_tool_timeline_context(item.detail.as_deref());
                if let (Some(run), Some(call), Some(text)) = (&item.run_id, call, &item.text) {
                    self.tool_arguments
                        .entry((run.clone(), call))
                        .or_default()
                        .insert(item.sequence, text.clone());
                    self.refresh_tool_arguments();
                }
            }
            TimelineItemKind::Other => {}
        }
    }

    /// 应用一条 live 事件（wire 臂）；返回 entries 是否变化（用于 UI 自动滚底）。
    ///
    /// 只处理时间线语义；审批卡 / 模型切换 / run 跟踪等 UI 态由消费方适配层
    /// 自行处理。run 态文案与历史臂统一（见 [`run_state_label`]）。
    pub fn apply_event(&mut self, envelope: &AppEventEnvelope) -> bool {
        let sequence = envelope.stream_sequence;
        let event_id = envelope.event_id.as_str().to_string();
        let timestamp = envelope.timestamp.as_unix_millis().to_string();
        match &envelope.payload {
            AppEvent::RunChanged { run_id, state } => {
                if self.seen.insert(sequence) {
                    self.insert_entry(TimelineEntry {
                        sequence,
                        event_id,
                        kind: TimelineEntryKind::RunState(format!(
                            "run {}",
                            run_state_label(state)
                        )),
                        fork_boundary: live_fork_boundary(state),
                        timestamp,
                        run_id: Some(run_id.as_str().to_string()),
                    });
                    return true;
                }
            }
            AppEvent::AssistantDelta {
                run_id,
                message_id,
                delta,
            }
            | AppEvent::ThinkingDelta {
                run_id,
                message_id,
                delta,
            } => {
                if !self.seen.insert(sequence) {
                    return false;
                }
                return self.append_assistant_delta(
                    sequence,
                    event_id,
                    timestamp,
                    Some(run_id.as_str()),
                    Some(message_id.as_str()),
                    delta,
                    matches!(&envelope.payload, AppEvent::ThinkingDelta { .. }),
                );
            }
            AppEvent::ToolStarted {
                run_id,
                tool_call_id,
                name,
            } => {
                if !self.seen.insert(sequence) {
                    // live 重放补上已有历史条目的 tool_call_id，
                    // 并归并该调用已建立的完成占位。
                    return self.enrich_tool_anchor(
                        sequence,
                        Some(run_id.as_str()),
                        tool_call_id.as_str(),
                        Some(name),
                    );
                }
                if self.merge_tool_start(
                    sequence,
                    &event_id,
                    &timestamp,
                    Some(run_id.as_str()),
                    Some(tool_call_id.as_str()),
                    name,
                ) {
                    return true;
                }
                let run = Some(run_id.as_str().to_string());
                self.insert_entry(TimelineEntry {
                    sequence,
                    event_id: event_id.clone(),
                    kind: TimelineEntryKind::ToolCall {
                        name: name.clone(),
                        status: "running".into(),
                        detail: None,
                        arguments: None,
                    },
                    fork_boundary: None,
                    timestamp,
                    run_id: run.clone(),
                });
                if let Some(anchor) = self.anchor_after_insert(&event_id, sequence) {
                    self.add_tool_anchor(ToolAnchor {
                        run_id: run,
                        tool_call_id: Some(tool_call_id.as_str().to_string()),
                        name: Some(name.clone()),
                        event_id: anchor.event_id,
                        sequence: anchor.sequence,
                        result_sequence: None,
                        output_lengths: BTreeMap::new(),
                    });
                }
                return true;
            }
            AppEvent::ToolOutput {
                run_id,
                tool_call_id,
                delta,
                ..
            } => {
                return self.apply_tool_output(
                    sequence,
                    Some(run_id.as_str()),
                    Some(tool_call_id.as_str()),
                    None,
                    delta,
                );
            }
            AppEvent::ToolCompleted {
                run_id,
                tool_call_id,
                success,
            } => {
                if !self.seen.insert(sequence) {
                    return false;
                }
                let status = if *success { "succeeded" } else { "failed" };
                if let Some((_, entry_status, _)) =
                    self.tool_entry_mut(Some(run_id.as_str()), Some(tool_call_id.as_str()), None)
                {
                    entry_status.replace_range(.., status);
                    return true;
                }
                self.insert_entry(TimelineEntry {
                    sequence,
                    event_id: event_id.clone(),
                    kind: TimelineEntryKind::ToolCall {
                        name: tool_call_id.as_str().to_string(),
                        status: status.into(),
                        detail: None,
                        arguments: None,
                    },
                    fork_boundary: None,
                    timestamp,
                    run_id: Some(run_id.as_str().to_string()),
                });
                self.add_tool_anchor(ToolAnchor {
                    run_id: Some(run_id.as_str().into()),
                    tool_call_id: Some(tool_call_id.as_str().into()),
                    name: None,
                    event_id,
                    sequence,
                    result_sequence: None,
                    output_lengths: BTreeMap::new(),
                });
                return true;
            }
            AppEvent::Diagnostic { code, message, .. } => {
                let fallback = match code.as_str() {
                    "sandbox.fallback" => "沙箱回退：隔离已降级",
                    "checkpoint.snapshot_failed" => CHECKPOINT_SNAPSHOT_FAILED_LABEL,
                    _ => return false,
                };
                if self.seen.insert(sequence) {
                    self.insert_entry(TimelineEntry {
                        sequence,
                        event_id,
                        kind: TimelineEntryKind::RunState(hint_diagnostic_label(message, fallback)),
                        fork_boundary: None,
                        timestamp,
                        run_id: None,
                    });
                    return true;
                }
            }
            _ => {}
        }
        false
    }

    /// Persisted terminal usage for this Run. Missing is unknown, including old hosts.
    pub fn run_usage(&self, run_id: &str) -> Option<&TokenUsage> {
        self.run_usages.get(run_id)
    }

    fn refresh_tool_arguments(&mut self) {
        for anchor in &self.tool_anchors {
            let (Some(run), Some(call)) = (&anchor.run_id, &anchor.tool_call_id) else {
                continue;
            };
            let Some(parts) = self.tool_arguments.get(&(run.clone(), call.clone())) else {
                continue;
            };
            let Some(ix) = self.entry_index_by_identity(&anchor.event_id, anchor.sequence) else {
                continue;
            };
            if let TimelineEntryKind::ToolCall { arguments, .. } = &mut self.entries[ix].kind {
                *arguments = Some(parts.values().cloned().collect());
            }
        }
    }

    /// resume 三态的基线语义：Replay 保留基线、SnapshotRequired 清基线、
    /// UpToDate 不动。消费 [`crate::compute_resume_disposition`] 的输出。
    pub fn apply_resume_disposition(&mut self, disposition: &ResumeDisposition) {
        match disposition {
            ResumeDisposition::Replay { .. } | ResumeDisposition::UpToDate { .. } => {}
            ResumeDisposition::SnapshotRequired { .. } => self.reset_baseline(),
        }
    }

    /// 清空时间线基线（切换 session / SnapshotRequired 重建前调用）。
    pub fn reset_baseline(&mut self) {
        self.entries.clear();
        self.seen.clear();
        self.assistant_anchors.clear();
        self.tool_anchors.clear();
        self.pending_tool_outputs.clear();
        self.tool_arguments.clear();
        self.run_usages.clear();
    }

    /// Prefer exact run/message identity. Legacy history without message_id
    /// can only be associated by the nearest enclosing committed boundary or
    /// an earlier open stream; known distinct message ids never match.
    fn assistant_anchor_index(
        &self,
        run: Option<&str>,
        message: Option<&str>,
        thinking: bool,
        sequence: u64,
        committed: bool,
    ) -> Option<usize> {
        let matches_stream = |anchor: &&AssistantAnchor| {
            anchor.run_id.as_deref() == run && anchor.thinking == thinking
        };
        if message.is_some() {
            if let Some(index) = self.assistant_anchors.iter().position(|anchor| {
                matches_stream(&anchor) && anchor.message_id.as_deref() == message
            }) {
                return Some(index);
            }
        }
        let candidates = self
            .assistant_anchors
            .iter()
            .enumerate()
            .filter(|(_, anchor)| {
                matches_stream(anchor) && (message.is_none() || anchor.message_id.is_none())
            });
        if !committed {
            if let Some((index, _)) = candidates
                .clone()
                .filter(|(_, anchor)| anchor.committed && anchor.sequence > sequence)
                .min_by_key(|(_, anchor)| anchor.sequence)
            {
                return Some(index);
            }
        }
        candidates
            .filter(|(_, anchor)| !anchor.committed && (!committed || anchor.sequence < sequence))
            .max_by_key(|(_, anchor)| anchor.sequence)
            .map(|(index, _)| index)
    }

    fn assistant_event_id(
        event: &str,
        run: Option<&str>,
        message: Option<&str>,
        thinking: bool,
    ) -> String {
        if thinking {
            match message {
                Some(message) => format!("thinking:{}:{message}", run.unwrap_or_default()),
                None => format!("{event}:thinking"),
            }
        } else {
            event.to_string()
        }
    }

    fn commit_assistant_text(&mut self, item: &TimelineItem, thinking: bool, text: &str) {
        let index = self.assistant_anchor_index(
            item.run_id.as_deref(),
            item.message_id.as_deref(),
            thinking,
            item.sequence,
            true,
        );
        let previous = index.map(|index| self.assistant_anchors.remove(index));
        // Committing a thought replaces its text, not its position before tools.
        let (sequence, timestamp) = previous
            .as_ref()
            .filter(|_| thinking)
            .and_then(|anchor| {
                self.entries
                    .iter()
                    .find(|entry| entry.event_id == anchor.event_id)
            })
            .map(|entry| (entry.sequence, entry.timestamp.clone()))
            .unwrap_or((item.sequence, item.timestamp.clone()));
        if let Some(anchor) = &previous {
            self.entries
                .retain(|entry| entry.event_id != anchor.event_id);
        }
        let message_id = item
            .message_id
            .clone()
            .or_else(|| previous.and_then(|anchor| anchor.message_id));
        let event_id = Self::assistant_event_id(
            &item.event_id,
            item.run_id.as_deref(),
            message_id.as_deref(),
            thinking,
        );
        if !thinking || !text.is_empty() {
            self.insert_entry(TimelineEntry {
                sequence,
                event_id: event_id.clone(),
                kind: if thinking {
                    TimelineEntryKind::Thinking { text: text.into() }
                } else {
                    TimelineEntryKind::AssistantMessage { text: text.into() }
                },
                fork_boundary: None,
                timestamp,
                run_id: item.run_id.clone(),
            });
        }
        self.assistant_anchors.push(AssistantAnchor {
            run_id: item.run_id.clone(),
            message_id,
            event_id,
            sequence,
            committed: true,
            thinking,
            fragments: BTreeMap::new(),
        });
    }

    /// 序号严格大于已有分片、且重算后的 event_id 不变时，正文只能在原条目末尾追加。
    ///
    /// `insert_entry` 的排序键是 `(sequence, !is_thinking)`，`partition_point`
    /// 用严格小于，同键会插到该组之前。同一 sequence 上 Thinking 与
    /// AssistantMessage 的键不同。reducer 内序号唯一且只经 `insert_entry`
    /// 落位，不会出现同键；Desktop 乐观回显是 `push`，借用的是最后一条的
    /// sequence，所以同键落在流式条目之后，删除再插入的位置不变。本条目之前
    /// 已有同键，或之后有更小的键，位置就和整段重拼不一致。event_id 在
    /// entries 里不唯一时，重拼会删掉全部同 id 条目。锚点摘下后放到
    /// `assistant_anchors` 末尾：`position` 与 `min_by_key` 取并列中的第一个，
    /// `max_by_key` 取最后一个。
    #[allow(clippy::too_many_arguments)]
    fn try_append_ordered_assistant_delta(
        &mut self,
        index: usize,
        sequence: u64,
        event_id: &str,
        timestamp: &str,
        run_id: Option<&str>,
        message_id: Option<&str>,
        delta: &str,
        thinking: bool,
    ) -> bool {
        let (first_sequence, anchor_run_id, first_timestamp, recomputed) = {
            let anchor = &self.assistant_anchors[index];
            if anchor.committed {
                return false;
            }
            let Some((&max_sequence, _)) = anchor.fragments.last_key_value() else {
                return false;
            };
            if sequence <= max_sequence {
                return false;
            }
            let Some((&first_sequence, (first_event, first_timestamp, _))) =
                anchor.fragments.first_key_value()
            else {
                return false;
            };
            let recomputed = Self::assistant_event_id(
                first_event,
                run_id,
                anchor.message_id.as_deref().or(message_id),
                thinking,
            );
            if recomputed != anchor.event_id {
                return false;
            }
            (
                first_sequence,
                anchor.run_id.clone(),
                first_timestamp.clone(),
                recomputed,
            )
        };
        // 流式条目几乎总在末尾。同 id 出现多次时，重拼会删掉全部同 id 条目。
        let Some(entry_index) = self
            .entries
            .iter()
            .rposition(|entry| entry.event_id == recomputed)
        else {
            return false;
        };
        if self.entries[..entry_index]
            .iter()
            .any(|entry| entry.event_id == recomputed)
        {
            return false;
        }
        {
            let entry = &self.entries[entry_index];
            let kind_ok = match &entry.kind {
                TimelineEntryKind::Thinking { .. } => thinking,
                TimelineEntryKind::AssistantMessage { .. } => !thinking,
                _ => false,
            };
            if !kind_ok
                || entry.sequence != first_sequence
                || entry.timestamp != first_timestamp
                || entry.run_id != anchor_run_id
                || entry.fork_boundary.is_some()
            {
                return false;
            }
        }
        // 只删本条再按排序键插入时的下标。与当前下标不同就不能只追加。
        let reinsert_at = self
            .entries
            .iter()
            .enumerate()
            .filter(|(i, existing)| {
                *i != entry_index
                    && (
                        existing.sequence,
                        !matches!(existing.kind, TimelineEntryKind::Thinking { .. }),
                    ) < (first_sequence, !thinking)
            })
            .count();
        if reinsert_at != entry_index {
            return false;
        }

        match &mut self.entries[entry_index].kind {
            TimelineEntryKind::Thinking { text } if thinking => text.push_str(delta),
            TimelineEntryKind::AssistantMessage { text } if !thinking => text.push_str(delta),
            _ => return false,
        }
        let mut anchor = self.assistant_anchors.remove(index);
        if anchor.message_id.is_none() {
            anchor.message_id = message_id.map(str::to_string);
        }
        anchor.fragments.insert(
            sequence,
            (
                event_id.to_string(),
                timestamp.to_string(),
                delta.to_string(),
            ),
        );
        // 新分片序号更大，首片序号不变，但与重拼一样写回这个值。
        anchor.sequence = first_sequence;
        anchor.event_id = recomputed;
        self.assistant_anchors.push(anchor);
        true
    }

    /// Both text streams share sequence ordering and committed tombstones.
    #[allow(clippy::too_many_arguments)]
    fn append_assistant_delta(
        &mut self,
        sequence: u64,
        event_id: String,
        timestamp: String,
        run_id: Option<&str>,
        message_id: Option<&str>,
        delta: &str,
        thinking: bool,
    ) -> bool {
        let index = self.assistant_anchor_index(run_id, message_id, thinking, sequence, false);
        let mut anchor = match index {
            Some(index) => {
                if self.assistant_anchors[index].committed {
                    let anchor = &mut self.assistant_anchors[index];
                    if thinking && sequence < anchor.sequence {
                        if let Some(entry_index) = self
                            .entries
                            .iter()
                            .position(|entry| entry.event_id == anchor.event_id)
                        {
                            // A late page can reveal the original position, but
                            // must never append text or resurrect redacted content.
                            anchor.sequence = sequence;
                            let mut entry = self.entries.remove(entry_index);
                            entry.sequence = sequence;
                            entry.timestamp = timestamp;
                            self.insert_entry(entry);
                            return true;
                        }
                    }
                    return false;
                }
                if self.try_append_ordered_assistant_delta(
                    index, sequence, &event_id, &timestamp, run_id, message_id, delta, thinking,
                ) {
                    return true;
                }
                self.assistant_anchors.remove(index)
            }
            None => AssistantAnchor {
                run_id: run_id.map(str::to_string),
                message_id: message_id.map(str::to_string),
                event_id: String::new(),
                sequence,
                committed: false,
                thinking,
                fragments: BTreeMap::new(),
            },
        };
        self.entries
            .retain(|entry| entry.event_id != anchor.event_id);
        if anchor.message_id.is_none() {
            anchor.message_id = message_id.map(str::to_string);
        }
        anchor
            .fragments
            .insert(sequence, (event_id, timestamp, delta.to_string()));
        let (&first_sequence, (first_event, first_timestamp, _)) =
            anchor.fragments.first_key_value().unwrap();
        let text = anchor
            .fragments
            .values()
            .map(|(_, _, text)| text.as_str())
            .collect::<String>();
        anchor.sequence = first_sequence;
        anchor.event_id =
            Self::assistant_event_id(first_event, run_id, anchor.message_id.as_deref(), thinking);
        self.insert_entry(TimelineEntry {
            sequence: first_sequence,
            event_id: anchor.event_id.clone(),
            kind: if thinking {
                TimelineEntryKind::Thinking { text }
            } else {
                TimelineEntryKind::AssistantMessage { text }
            },
            fork_boundary: None,
            timestamp: first_timestamp.clone(),
            run_id: anchor.run_id.clone(),
        });
        self.assistant_anchors.push(anchor);
        true
    }

    /// 按 sequence 有序插入（页数据可能晚于已到达的 live 事件）。
    fn insert_entry(&mut self, entry: TimelineEntry) {
        let position = self.entries.partition_point(|existing| {
            (
                existing.sequence,
                !matches!(existing.kind, TimelineEntryKind::Thinking { .. }),
            ) < (
                entry.sequence,
                !matches!(entry.kind, TimelineEntryKind::Thinking { .. }),
            )
        });
        self.entries.insert(position, entry);
    }

    /// reducer 内部按 identity 回查:先精确匹配 event_id(wire 与 Fork 路径的唯一
    /// 锚点),未命中才退回按 sequence 的首个命中兜底(此处不校验唯一性,仅依赖
    /// 库级 UNIQUE(session_id, sequence) 提供的实际不碰撞)。sequence 回退只服务
    /// 内部防御性查找,不改变「锚点只用 event_id」的对外语义(见 plan/R6 §2.4)。
    fn entry_index_by_identity(&self, event_id: &str, sequence: u64) -> Option<usize> {
        self.entries
            .iter()
            .position(|entry| entry.event_id == event_id)
            .or_else(|| {
                self.entries
                    .iter()
                    .position(|entry| entry.sequence == sequence)
            })
    }

    /// `insert_entry` 之后按 identity 回查，避免使用插入时的瞬时 index。
    fn anchor_after_insert(&self, event_id: &str, sequence: u64) -> Option<TimelineIdentity> {
        let index = self.entry_index_by_identity(event_id, sequence)?;
        let entry = self.entries.get(index)?;
        Some(TimelineIdentity {
            event_id: entry.event_id.clone(),
            sequence: entry.sequence,
        })
    }

    /// Move a completion placeholder to the start, folding in any legacy start already there.
    fn merge_tool_start(
        &mut self,
        sequence: u64,
        event_id: &str,
        timestamp: &str,
        run_id: Option<&str>,
        tool_call_id: Option<&str>,
        name: &str,
    ) -> bool {
        let Some(tool_call_id) = tool_call_id else {
            return false;
        };
        let Some(mut anchor_index) = self.tool_anchors.iter().position(|anchor| {
            anchor.run_id.as_deref() == run_id
                && anchor.tool_call_id.as_deref() == Some(tool_call_id)
        }) else {
            return false;
        };
        let anchor = &self.tool_anchors[anchor_index];
        let Some(entry_index) = self.entry_index_by_identity(&anchor.event_id, anchor.sequence)
        else {
            return false;
        };
        let mut entry = self.entries.remove(entry_index);
        if let Some(start_index) = self.tool_anchors.iter().position(|start| {
            start.sequence == sequence
                && start.run_id.as_deref() == run_id
                && start.tool_call_id.is_none()
        }) {
            let start = self.tool_anchors.remove(start_index);
            if start_index < anchor_index {
                anchor_index -= 1;
            }
            let start_detail = self
                .entry_index_by_identity(&start.event_id, sequence)
                .and_then(|index| match self.entries.remove(index).kind {
                    TimelineEntryKind::ToolCall { detail, .. } => detail,
                    _ => None,
                });
            if let (TimelineEntryKind::ToolCall { detail, .. }, Some(start_detail)) =
                (&mut entry.kind, start_detail)
            {
                self.tool_anchors[anchor_index].merge_start_output(detail, start, &start_detail);
            }
        }
        entry.sequence = sequence;
        entry.event_id = event_id.to_string();
        entry.timestamp = timestamp.to_string();
        if let TimelineEntryKind::ToolCall { name: old_name, .. } = &mut entry.kind {
            *old_name = name.to_string();
        }
        self.insert_entry(entry);
        let anchor = &mut self.tool_anchors[anchor_index];
        anchor.sequence = sequence;
        anchor.event_id = event_id.to_string();
        anchor.name = Some(name.to_string());
        self.flush_tool_outputs(anchor_index);
        self.refresh_tool_arguments();
        true
    }

    fn add_tool_anchor(&mut self, anchor: ToolAnchor) {
        let index = self.tool_anchors.len();
        self.tool_anchors.push(anchor);
        self.flush_tool_outputs(index);
    }

    fn enrich_tool_anchor(
        &mut self,
        sequence: u64,
        run_id: Option<&str>,
        tool_call_id: &str,
        name: Option<&str>,
    ) -> bool {
        let Some(index) = self.tool_anchors.iter().position(|anchor| {
            anchor.sequence == sequence
                && anchor.run_id.as_deref() == run_id
                && anchor.tool_call_id.is_none()
        }) else {
            return false;
        };
        let start = &self.tool_anchors[index];
        let name = name.or(start.name.as_deref()).unwrap_or("tool").to_string();
        if let Some(entry_index) = self.entry_index_by_identity(&start.event_id, sequence) {
            let entry = &self.entries[entry_index];
            let event_id = entry.event_id.clone();
            let timestamp = entry.timestamp.clone();
            if self.merge_tool_start(
                sequence,
                &event_id,
                &timestamp,
                run_id,
                Some(tool_call_id),
                &name,
            ) {
                return true;
            }
        }
        let anchor = &mut self.tool_anchors[index];
        anchor.tool_call_id = Some(tool_call_id.to_string());
        anchor.name = Some(name);
        self.flush_tool_outputs(index)
    }

    fn apply_tool_output(
        &mut self,
        sequence: u64,
        run_id: Option<&str>,
        tool_call_id: Option<&str>,
        name: Option<&str>,
        delta: &str,
    ) -> bool {
        if self.seen.contains(&sequence) {
            return false;
        }
        if let Some((anchor, _, detail)) = self.tool_entry_mut(run_id, tool_call_id, name) {
            anchor.insert_output(detail, sequence, delta);
            self.seen.insert(sequence);
            return true;
        }
        // A call ID is needed to tie buffered output to the right tool.
        if let Some(call) = tool_call_id.filter(|_| !delta.is_empty()) {
            self.pending_tool_outputs
                .entry((run_id.map(str::to_string), call.to_string()))
                .or_default()
                .entry(sequence)
                .or_insert_with(|| delta.to_string());
        }
        false
    }

    fn flush_tool_outputs(&mut self, anchor_index: usize) -> bool {
        if self.pending_tool_outputs.is_empty() {
            return false;
        }
        let anchor = &self.tool_anchors[anchor_index];
        let Some(call) = &anchor.tool_call_id else {
            return false;
        };
        let key = (anchor.run_id.clone(), call.clone());
        let Some(mut pending) = self.pending_tool_outputs.remove(&key) else {
            return false;
        };
        pending.retain(|sequence, _| !self.seen.contains(sequence));
        if pending.is_empty() {
            return false;
        }
        let Some((anchor, _, detail)) = self.tool_entry_mut(key.0.as_deref(), Some(&key.1), None)
        else {
            self.pending_tool_outputs.insert(key, pending);
            return false;
        };
        let mut changed = false;
        for (&sequence, delta) in &pending {
            changed |= anchor.insert_output(detail, sequence, delta);
        }
        self.seen.extend(pending.into_keys());
        changed
    }

    /// 按 run + tool_call_id 精确回填；兼容旧历史条目时只接受唯一候选，
    /// 绝不把无身份 output 随意写进同 run 最近的并发工具。
    fn tool_entry_mut(
        &mut self,
        run_id: Option<&str>,
        tool_call_id: Option<&str>,
        name: Option<&str>,
    ) -> Option<(&mut ToolAnchor, &mut String, &mut Option<String>)> {
        let mut candidates = self
            .tool_anchors
            .iter()
            .enumerate()
            .filter(|(_, anchor)| anchor.run_id.as_deref() == run_id)
            .filter(|(_, anchor)| match tool_call_id {
                Some(expected) => anchor.tool_call_id.as_deref() == Some(expected),
                None => self.entry_index_by_identity(&anchor.event_id, anchor.sequence)
                    .is_some_and(|ix| matches!(&self.entries[ix].kind, TimelineEntryKind::ToolCall {status, ..} if status == "running" || status == "pending"))
                    && name.is_none_or(|expected| anchor.name.as_deref() == Some(expected)),
            })
            .map(|(index, _)| index);
        let anchor_index = candidates.next()?;
        if candidates.next().is_some() {
            return None;
        }
        let anchor = &self.tool_anchors[anchor_index];
        let index = self.entry_index_by_identity(&anchor.event_id, anchor.sequence)?;
        let TimelineEntryKind::ToolCall { status, detail, .. } = &mut self.entries[index].kind
        else {
            return None;
        };
        Some((&mut self.tool_anchors[anchor_index], status, detail))
    }
}

/// live `RunChanged` 的 fork 边界映射（与历史臂 run 终态同集）：
/// `Interrupted` 在 UI 上同样终结 run 跟踪，但不属于 storage fork
/// 白名单（ADR-040 D5），不产生边界标记。
fn live_fork_boundary(state: &RunState) -> Option<ForkBoundary> {
    match state {
        RunState::Completed => Some(ForkBoundary::Completed),
        RunState::Cancelled => Some(ForkBoundary::Cancelled),
        RunState::Failed => Some(ForkBoundary::Failed),
        _ => None,
    }
}

/// run 态条目文案（live 与历史统一，CR08-08 根治点之一）：
/// `RunState::Created` 历史上曾按 wire 态渲染为 "run created"、分页臂渲染为
/// "run started"，重载后文案闪烁。统一按事件语义取 "started"；其余态保持
/// wire snake_case 名。
fn run_state_label(state: &RunState) -> &'static str {
    match state {
        RunState::Created => "started",
        RunState::PreparingContext => "preparing_context",
        RunState::WaitingForProvider => "waiting_for_provider",
        RunState::StreamingResponse => "streaming_response",
        RunState::CollectingToolCalls => "collecting_tool_calls",
        RunState::WaitingForApproval => "waiting_for_approval",
        RunState::ExecutingTools => "executing_tools",
        RunState::AppendingToolResults => "appending_tool_results",
        RunState::Completed => "completed",
        RunState::Cancelled => "cancelled",
        RunState::Failed => "failed",
        RunState::Interrupted => "interrupted",
    }
}

/// checkpoint 快照失败提示文案；与 app 侧 Diagnostic details 的 message 一致。
const CHECKPOINT_SNAPSHOT_FAILED_LABEL: &str =
    "checkpoint snapshot failed — write proceeded without rollback point";

/// 运行提示类 Diagnostic 的 label：优先取 JSON details 的 message 键，
/// 空串退回各 code 的默认文案，纯文本直传。
fn hint_diagnostic_label(message: &str, fallback: &str) -> String {
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(message) {
        if let Some(text) = value.get("message").and_then(serde_json::Value::as_str) {
            return text.to_string();
        }
    }
    if message.is_empty() {
        fallback.to_string()
    } else {
        message.to_string()
    }
}

/// 历史臂 Diagnostic detail 形如 "<code>: <details JSON>"；只放行运行提示类
/// code，返回 (message, 空 message 兜底文案)。
fn historical_hint_diagnostic_message(detail: Option<&str>) -> Option<(&str, &'static str)> {
    let detail = detail?;
    detail
        .strip_prefix("sandbox.fallback: ")
        .map(|message| (message, "沙箱回退：隔离已降级"))
        .or_else(|| {
            detail
                .strip_prefix("checkpoint.snapshot_failed: ")
                .map(|message| (message, CHECKPOINT_SNAPSHOT_FAILED_LABEL))
        })
}
