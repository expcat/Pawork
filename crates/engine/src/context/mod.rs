//! 上下文预算与用量（S5，自 V1 `context-engine` 迁入）。
//!
//! 迁移范围刻意收窄为四个文件：预算（`budget`）、压缩触发判定（`compaction`）、
//! token 估算口径（`token`）、请求侧观测图像裁剪（`tool_result_trim`）。
//! V1 的 14 源 `ContextBuilder`（`resources.rs` / `source.rs` / `builder.rs`）
//! **不迁移**：资源注入走 [`TurnContext::injected_layers`]（S9 波 C），
//! 由宿主把 `ResourceBundle.instructions` 映射为中性文本层。

pub mod budget;
pub mod compaction;
pub mod token;
pub mod tool_result_trim;

use std::sync::Arc;

pub use budget::{ContextBudget, ContextBudgetBreakdown};
pub use compaction::{
    compute_compaction, AutoCompactionReason, CompactionReason, CompactionTrigger,
};
pub(crate) use token::reply_primer_tokens;
pub use token::{HeuristicEstimator, TokenEstimator, ToolSchema};
pub use tool_result_trim::{
    observation_image_budget_bytes, trim_observation_images, ObservationImageTrim,
};

/// 单轮上下文限制：输入硬预算 + 历史软限。
pub struct ContextLimits {
    pub budget: ContextBudget,
    pub history_soft_limit_tokens: Option<u64>,
}

/// 宿主注入的一层系统提示（AGENTS.md / Skills / profiles 等）。
///
/// engine 只消费 `kind` / `resource_id` / `content` 文本，不依赖 resources crate。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InjectedLayer {
    pub kind: String,
    pub resource_id: String,
    pub content: String,
}

/// 宿主已经展开并放入本轮用户消息的显式附件。
///
/// Engine 只转发这份结构化事实，不解析 Host 的附件标记文本。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExplicitResource {
    pub kind: String,
    pub resource_id: String,
    pub status: String,
}

/// `run_session` 的上下文配置。
///
/// [`TurnContext::default`] 全禁用（limits/estimator 为 None、retained 4），
/// 行为与 S5 接线前完全一致：不估算（`estimated_input_tokens = 0`）、不压缩、不截断。
pub struct TurnContext {
    pub limits: Option<ContextLimits>,
    pub estimator: Option<Arc<dyn TokenEstimator>>,
    pub retained_messages: usize,
    /// 资源注入层。空则不改请求、不发 `resources.injected`。
    pub injected_layers: Vec<InjectedLayer>,
    /// 本轮实际展开的显式附件。空则不发 `resources.explicit_files`。
    pub explicit_resources: Vec<ExplicitResource>,
}

impl Default for TurnContext {
    fn default() -> Self {
        Self {
            limits: None,
            estimator: None,
            retained_messages: 4,
            injected_layers: Vec::new(),
            explicit_resources: Vec::new(),
        }
    }
}
