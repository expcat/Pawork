//! Session / workspace / TaskRail 投影类型与 snapshot 解析。

use std::cmp::Ordering;
use std::collections::BTreeSet;

use crate::ui::i18n::{t, t2};
use pawork_client::{ResumeDisposition, Snapshot};
use serde_json::Value;

use super::{DesktopProjection, ProviderAuthState, ProviderAuthStatusEntry, TimelineEntryKind};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConnectionState {
    Connecting,
    Connected { instance_id: String },
    Disconnected { reason: String },
    Failed { reason: String },
}

impl Default for ConnectionState {
    fn default() -> Self {
        Self::Connecting
    }
}

impl ConnectionState {
    /// 侧栏连接状态文本（禁用原因用文字说明，不只靠颜色区分）。
    pub fn label(&self) -> String {
        match self {
            Self::Connecting => t("connection.connecting").into(),
            Self::Connected { instance_id } => t("connection.connected").replace("{}", instance_id),
            Self::Disconnected { reason } => t("connection.disconnected").replace("{}", reason),
            Self::Failed { reason } => t("connection.failed").replace("{}", reason),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionSummary {
    pub session_id: String,
    pub title: String,
    pub updated_at_ms: u64,
    pub workspace_id: Option<String>,
    /// 日后 SessionTree 分支节点；扁平 session 数组里为 None。
    pub parent_branch_id: Option<String>,
    pub forked_from_event_id: Option<String>,
    pub active: bool,
    /// 尚无事件：Host `session_tree.branches[].head_sequence` 全为 0。
    /// 扁平快照缺 `branches` 时视为已开始（兼容测试夹具，不误钉顶）。
    pub unstarted: bool,
}

/// 重连三态（gui-design §4.1 / §5）：必须在 UI 上可区分。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResumeState {
    Fresh,
    Replay {
        from_sequence: u64,
        through_sequence: u64,
    },
    SnapshotRequired {
        earliest_available_sequence: u64,
    },
    UpToDate {
        current_sequence: u64,
    },
}

impl Default for ResumeState {
    fn default() -> Self {
        Self::Fresh
    }
}

impl ResumeState {
    pub fn from_disposition(disposition: &ResumeDisposition) -> Self {
        match disposition {
            ResumeDisposition::Replay {
                from_sequence,
                through_sequence,
            } => Self::Replay {
                from_sequence: from_sequence.0,
                through_sequence: through_sequence.0,
            },
            ResumeDisposition::SnapshotRequired {
                earliest_available_sequence,
            } => Self::SnapshotRequired {
                earliest_available_sequence: earliest_available_sequence.0,
            },
            ResumeDisposition::UpToDate { current_sequence } => Self::UpToDate {
                current_sequence: current_sequence.0,
            },
        }
    }

    /// 侧栏 / 状态栏可见的三态文案（不只靠颜色）。
    pub fn label(&self) -> Option<String> {
        match self {
            Self::Fresh => None,
            Self::Replay {
                from_sequence,
                through_sequence,
            } => Some(t2(
                "resume.replay",
                &from_sequence.to_string(),
                &through_sequence.to_string(),
            )),
            Self::SnapshotRequired {
                earliest_available_sequence,
            } => Some(
                t("resume.snapshot_required")
                    .replace("{}", &earliest_available_sequence.to_string()),
            ),
            Self::UpToDate { current_sequence } => {
                Some(t("resume.up_to_date").replace("{}", &current_sequence.to_string()))
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResumeApply {
    /// 首连：用握手 Snapshot 建基线。
    Fresh,
    /// Replay：按 sequence 续接，不换 Timeline 基线。
    Continued { timeline_changed: bool },
    /// SnapshotRequired：丢 stale、换 Snapshot，调用方重分页。
    ReplaceBaseline,
    /// UpToDate：不重载 Timeline。
    Unchanged,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceSummary {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskRailGrouping {
    Timeline,
    Projects,
}

impl TaskRailGrouping {
    /// 当前呈现模式；供 AX value 使用，不和按钮目标动作混写。
    pub fn view_label(self) -> &'static str {
        match self {
            Self::Timeline => t("rail.grouping_timeline_view"),
            Self::Projects => t("rail.grouping_projects_view"),
        }
    }

    /// 二态按钮显示的下一步动作；供 tooltip 与 AX name 共用。
    pub fn toggle_action_label(self) -> &'static str {
        match self {
            Self::Timeline => t("rail.grouping_show_projects"),
            Self::Projects => t("rail.grouping_show_timeline"),
        }
    }

    pub fn toggled(self) -> Self {
        match self {
            Self::Timeline => Self::Projects,
            Self::Projects => Self::Timeline,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum DateBucket {
    Today,
    Yesterday,
    Previous7Days,
    Earlier,
}

impl DateBucket {
    /// 稳定英文标签：参与 rail AX identifier 构造，不翻译。
    pub fn label(self) -> &'static str {
        match self {
            Self::Today => "Today",
            Self::Yesterday => "Yesterday",
            Self::Previous7Days => "Previous 7 days",
            Self::Earlier => "Earlier",
        }
    }

    /// 界面显示标签（经 i18n；identifier 构造仍用英文 `label`）。
    pub fn display_label(self) -> &'static str {
        match self {
            Self::Today => t("date.today"),
            Self::Yesterday => t("date.yesterday"),
            Self::Previous7Days => t("date.previous_7_days"),
            Self::Earlier => t("date.earlier"),
        }
    }
}

/// 未分组占位的稳定英文标识（参与 rail key / AX identifier，不翻译）；
/// 显示文案经 `unassigned_project_display`。
pub const UNASSIGNED_PROJECT: &str = "Unassigned";

/// 未分组项目头的显示文案（i18n 同源；默认语言下与标识一致）。
pub fn unassigned_project_display() -> &'static str {
    t("taskrail.unassigned")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskRailProjectGroup {
    pub workspace_id: Option<String>,
    pub name: String,
    pub latest_activity_ms: u64,
    pub tasks: Vec<SessionSummary>,
}

impl TaskRailProjectGroup {
    pub fn task_count(&self) -> usize {
        self.tasks.len()
    }

    pub fn is_unassigned(&self) -> bool {
        self.workspace_id.is_none()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskRailDateGroup {
    pub bucket: DateBucket,
    pub projects: Vec<TaskRailProjectGroup>,
}

impl TaskRailDateGroup {
    /// Timeline 降噪：桶内仅一个项目组，且为 Unassigned 或等于当前 scope
    /// 筛选项目时，跳过项目头，任务直接挂桶下。Projects 分组视图不调用。
    pub fn skip_project_header(&self, scope: Option<&str>) -> bool {
        match self.projects.as_slice() {
            [project] => project.is_unassigned() || project.workspace_id.as_deref() == scope,
            _ => false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingApproval {
    pub session_id: Option<String>,
    pub run_id: String,
    pub tool_call_id: String,
    pub tool_name: String,
    pub reason: String,
    pub detail: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelEntry {
    pub provider_id: String,
    pub id: String,
    pub display_name: String,
    pub context_window_tokens: Option<u64>,
    /// ADR-055 D4：Host 目录条目的启用态（响应 additive 增字段；缺省
    /// true——旧 Host 只回启用模型，缺失即视为启用）。
    pub enabled: bool,
    /// ADR-063（API 1.21）：目录能力位，供设置页「图像 / 搜索」徽标。
    /// 旧 Host 缺字段视为 false（不展示徽标）。
    pub image_input: bool,
    /// ADR-064（API 1.25）：目录能力位补 image_output（生图徽标 / 用途
    /// 筛选）；旧 Host 缺字段视为 false。
    pub image_output: bool,
    /// ADR-064（API 1.25）：text 能力位（false = 图像生成等专用模型，
    /// 不进会话候选）；旧 Host 缺字段视为 true（旧目录只有对话模型）。
    pub text: bool,
    pub video_input: bool,
    pub web_search: bool,
    /// 目录声明的可选推理强度（None = 未知，不约束可选范围）。
    pub catalog_efforts: Option<Vec<String>>,
    /// Global `[reasoning]` 用户默认（None = 未配置，Host 回落 Provider
    /// 默认）。
    pub default_effort: Option<String>,
    /// Global `[reasoning]` 手动范围声明（None = 未配置；优先于目录声明）。
    pub manual_efforts: Option<Vec<String>>,
}

/// canonical 推理强度词汇（与 pawork-domain ReasoningEffort wire 名一致；
/// Desktop 不依赖 domain，本地保一份常量用于菜单与配置 UI）。
/// 词汇不含 none：「不推理」= 未选择（Auto），不设显式档位。
pub const EFFORT_LEVELS: [&str; 5] = ["low", "medium", "high", "x_high", "max"];

impl Default for ModelEntry {
    /// 测试与占位构造用默认值；生产路径一律走 parse_models 显式填充。
    /// enabled 缺省 true 与「旧 Host 缺字段即启用」口径一致。
    fn default() -> Self {
        Self {
            provider_id: String::new(),
            id: String::new(),
            display_name: String::new(),
            context_window_tokens: None,
            enabled: true,
            image_input: false,
            image_output: false,
            text: true,
            video_input: false,
            web_search: false,
            catalog_efforts: None,
            default_effort: None,
            manual_efforts: None,
        }
    }
}

impl ModelEntry {
    /// 生效可选范围：手动声明 > 目录声明；皆无 = 未知（不约束，菜单给全量
    /// 词汇）。
    pub fn effective_efforts(&self) -> Option<&[String]> {
        self.manual_efforts
            .as_deref()
            .or(self.catalog_efforts.as_deref())
    }

    /// 菜单 / 配置 UI 的候选强度（owned）：已知范围按声明（过滤非法名，
    /// 保声明顺序），未知回落全量 canonical 词汇。
    pub fn effort_options(&self) -> Vec<String> {
        match self.effective_efforts() {
            Some(declared) => declared
                .iter()
                .filter(|name| EFFORT_LEVELS.contains(&name.as_str()))
                .cloned()
                .collect(),
            None => EFFORT_LEVELS
                .iter()
                .map(|name| (*name).to_string())
                .collect(),
        }
    }
}

/// 子代理页模型目录：只含已连接供应商的已启用模型（render / 派发
/// / AX 三路径同源），未连接供应商的静态回退条目不作为候选。
pub fn subagent_rule_models(
    catalog: &[ModelEntry],
    providers: &[ProviderAuthStatusEntry],
) -> Vec<ModelEntry> {
    catalog
        .iter()
        .filter(|model| {
            model.enabled
                // ADR-064：子代理是文本 Agent loop，专用模型不进候选。
                && model.text
                && providers.iter().any(|provider| {
                    provider.provider_id == model.provider_id
                        && matches!(provider.auth, ProviderAuthState::Connected { .. })
                })
        })
        .cloned()
        .collect()
}

/// 在目录中按 (provider, model) 查条目（Composer 选模型自动带入默认强度
/// 等同源读取）。
pub fn find_model_entry<'a>(
    models: &'a [ModelEntry],
    provider_id: &str,
    model_id: &str,
) -> Option<&'a ModelEntry> {
    models
        .iter()
        .find(|entry| entry.provider_id == provider_id && entry.id == model_id)
}

/// Settings「模型与默认项」区分组：按 provider 聚合可运行模型（保持目录
/// 首现顺序），render 与 AX 同源。返回 owned 数据，避免 UI 构建期间的
/// 借用冲突。
pub fn group_models_by_provider(models: &[ModelEntry]) -> Vec<(String, Vec<ModelEntry>)> {
    let mut groups: Vec<(String, Vec<ModelEntry>)> = Vec::new();
    for model in models {
        match groups
            .iter_mut()
            .find(|(provider, _)| *provider == model.provider_id)
        {
            Some((_, entries)) => entries.push(model.clone()),
            None => groups.push((model.provider_id.clone(), vec![model.clone()])),
        }
    }
    groups
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveRun {
    pub run_id: String,
    pub session_id: String,
    pub started_at_ms: u64,
}

/// TaskRail 每会话 live 状态（诚实语义：只消费 wire 已有数据，不伪造终态）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionLiveStatus {
    /// 运行中（snapshot active_runs / RunChanged 非终态）。
    Running,
    /// 需要输入（pending approval，按 session_id 归属）。
    NeedsInput,
    /// 受阻（live 派生：该 session 最近一条 RunChanged 为终态且
    /// state ∈ failed / interrupted；completed / cancelled 不算）。
    Blocked,
}

impl SessionLiveStatus {
    /// AX description / 状态点语义共用状态词。
    pub fn label(self) -> &'static str {
        match self {
            Self::Running => t("live.running"),
            Self::NeedsInput => t("live.needs_input"),
            Self::Blocked => t("live.blocked"),
        }
    }
}
pub(super) fn session_tree_entries(data: &Value) -> Option<&Vec<Value>> {
    if let Some(entries) = data.as_array() {
        return Some(entries);
    }
    data.as_object().and_then(|object| {
        object
            .get("sessions")
            .or_else(|| object.get("nodes"))
            .or_else(|| object.get("branches"))
            .and_then(Value::as_array)
    })
}

pub(super) fn parse_sessions(data: &Value) -> Vec<SessionSummary> {
    let mut sessions = Vec::new();
    let Some(entries) = session_tree_entries(data) else {
        return sessions;
    };
    for entry in entries {
        // 现行扁平 session 数组用 session_id；日后分支节点用 branch_id。
        let Some(session_id) = entry
            .get("session_id")
            .or_else(|| entry.get("branch_id"))
            .and_then(Value::as_str)
        else {
            continue;
        };
        let title = entry
            .get("title")
            .or_else(|| entry.get("name"))
            .and_then(Value::as_str)
            .unwrap_or("Untitled");
        sessions.push(SessionSummary {
            session_id: session_id.to_string(),
            title: title.to_string(),
            updated_at_ms: entry
                .get("updated_at_ms")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            workspace_id: entry
                .get("workspace_id")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
                .map(str::to_string),
            parent_branch_id: entry
                .get("parent_branch_id")
                .and_then(Value::as_str)
                .map(str::to_string),
            forked_from_event_id: entry
                .get("forked_from_event_id")
                .and_then(Value::as_str)
                .map(str::to_string),
            active: entry.get("active").and_then(Value::as_bool).unwrap_or(true),
            unstarted: session_is_unstarted(entry),
        });
    }
    sessions.sort_by(cmp_rail_sessions);
    sessions
}

/// Host `session_tree` 为每个会话附带 `branches[].head_sequence`。任一
/// 分支 > 0 即已开始。缺 `branches` 的扁平夹具视为已开始，避免把旧测试
/// 数据全部钉顶。
fn session_is_unstarted(entry: &Value) -> bool {
    let Some(branches) = entry.get("branches").and_then(Value::as_array) else {
        return false;
    };
    !branches.iter().any(|branch| {
        branch
            .get("head_sequence")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            > 0
    })
}

/// 未开始任务钉在项目组顶；其余按 `updated_at_ms` 降序。
fn cmp_rail_sessions(a: &SessionSummary, b: &SessionSummary) -> Ordering {
    match (a.unstarted, b.unstarted) {
        (true, false) => Ordering::Less,
        (false, true) => Ordering::Greater,
        _ => b
            .updated_at_ms
            .cmp(&a.updated_at_ms)
            .then_with(|| a.session_id.cmp(&b.session_id)),
    }
}
pub(super) fn parse_workspaces(data: &Value) -> Vec<WorkspaceSummary> {
    let Some(entries) = data.as_array() else {
        return Vec::new();
    };
    entries
        .iter()
        .filter_map(|entry| {
            let id = entry.get("id").and_then(Value::as_str)?;
            let name = entry
                .get("name")
                .and_then(Value::as_str)
                .filter(|name| !name.is_empty())
                .unwrap_or(id);
            Some(WorkspaceSummary {
                id: id.to_string(),
                name: name.to_string(),
            })
        })
        .collect()
}

fn date_bucket(updated_at_ms: u64, now_ms: u64) -> DateBucket {
    date_bucket_with_day_number(updated_at_ms, now_ms, local_day_number)
}

fn date_bucket_with_day_number(
    updated_at_ms: u64,
    now_ms: u64,
    day_number: impl Fn(u64) -> Option<i64>,
) -> DateBucket {
    const DAY_MS: u64 = 86_400_000;
    let utc_day = |timestamp_ms| i64::try_from(timestamp_ms / DAY_MS).unwrap_or(i64::MAX);
    let (now_day, then_day) = match (day_number(now_ms), day_number(updated_at_ms)) {
        (Some(now_day), Some(then_day)) => (now_day, then_day),
        _ => (utc_day(now_ms), utc_day(updated_at_ms)),
    };
    match now_day.saturating_sub(then_day) {
        ..=0 => DateBucket::Today,
        1 => DateBucket::Yesterday,
        2..=7 => DateBucket::Previous7Days,
        _ => DateBucket::Earlier,
    }
}

#[cfg(unix)]
#[repr(C)]
struct LocalTm {
    tm_sec: std::os::raw::c_int,
    tm_min: std::os::raw::c_int,
    tm_hour: std::os::raw::c_int,
    tm_mday: std::os::raw::c_int,
    tm_mon: std::os::raw::c_int,
    tm_year: std::os::raw::c_int,
    tm_wday: std::os::raw::c_int,
    tm_yday: std::os::raw::c_int,
    tm_isdst: std::os::raw::c_int,
    tm_gmtoff: std::os::raw::c_long,
    tm_zone: *const std::os::raw::c_char,
}

#[cfg(windows)]
#[repr(C)]
struct LocalTm {
    tm_sec: std::os::raw::c_int,
    tm_min: std::os::raw::c_int,
    tm_hour: std::os::raw::c_int,
    tm_mday: std::os::raw::c_int,
    tm_mon: std::os::raw::c_int,
    tm_year: std::os::raw::c_int,
    tm_wday: std::os::raw::c_int,
    tm_yday: std::os::raw::c_int,
    tm_isdst: std::os::raw::c_int,
}

unsafe extern "C" {
    #[cfg(unix)]
    fn localtime_r(timer: *const i64, result: *mut LocalTm) -> *mut LocalTm;
    #[cfg(windows)]
    fn localtime_s(result: *mut LocalTm, timer: *const i64) -> std::os::raw::c_int;
}

/// 使用操作系统当前时区取本地日历日；Desktop 支持的 64 位平台上 time_t 为 i64。
#[cfg(any(unix, windows))]
fn local_day_number(timestamp_ms: u64) -> Option<i64> {
    let seconds = i64::try_from(timestamp_ms / 1_000).ok()?;
    let mut tm = std::mem::MaybeUninit::<LocalTm>::uninit();
    #[cfg(unix)]
    let converted = unsafe { !localtime_r(&seconds, tm.as_mut_ptr()).is_null() };
    #[cfg(windows)]
    let converted = unsafe { localtime_s(tm.as_mut_ptr(), &seconds) == 0 };
    if !converted {
        return None;
    }
    let tm = unsafe { tm.assume_init() };
    Some(days_from_civil(
        i64::from(tm.tm_year) + 1900,
        i64::from(tm.tm_mon) + 1,
        i64::from(tm.tm_mday),
    ))
}

#[cfg(not(any(unix, windows)))]
fn local_day_number(_timestamp_ms: u64) -> Option<i64> {
    None
}

#[cfg(any(unix, windows))]
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = year - i64::from(month <= 2);
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let shifted_month = month + if month > 2 { -3 } else { 9 };
    let day_of_year = (153 * shifted_month + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

#[cfg(test)]
mod date_bucket_tests {
    use super::*;

    #[test]
    fn date_bucket_uses_local_calendar_days_across_utc_boundaries() {
        const HOUR_MS: u64 = 3_600_000;
        const DAY_MS: u64 = 24 * HOUR_MS;
        let utc_plus_eight = |timestamp_ms| {
            Some((i64::try_from(timestamp_ms).unwrap() + 8 * HOUR_MS as i64) / DAY_MS as i64)
        };
        let now = 20_000 * DAY_MS + 2 * HOUR_MS;

        assert_eq!(
            date_bucket_with_day_number(now - 3 * HOUR_MS, now, utc_plus_eight),
            DateBucket::Today
        );

        let local_one_am = 20_001 * DAY_MS + 17 * HOUR_MS;
        assert_eq!(
            date_bucket_with_day_number(
                local_one_am - 90 * 60 * 1_000,
                local_one_am,
                utc_plus_eight
            ),
            DateBucket::Yesterday
        );
    }
}

fn group_sessions_by_project(
    projection: &DesktopProjection,
    mut sessions: Vec<SessionSummary>,
) -> Vec<TaskRailProjectGroup> {
    sessions.sort_by(cmp_rail_sessions);
    let mut groups: Vec<TaskRailProjectGroup> = Vec::new();
    for session in sessions {
        let key = session.workspace_id.clone();
        if let Some(group) = groups.iter_mut().find(|group| group.workspace_id == key) {
            group.latest_activity_ms = group.latest_activity_ms.max(session.updated_at_ms);
            group.tasks.push(session);
        } else {
            let name = projection.workspace_name(key.as_deref());
            let latest_activity_ms = session.updated_at_ms;
            groups.push(TaskRailProjectGroup {
                workspace_id: key,
                name,
                latest_activity_ms,
                tasks: vec![session],
            });
        }
    }
    groups.sort_by(|a, b| b.latest_activity_ms.cmp(&a.latest_activity_ms));
    groups
}
pub(super) fn parse_provider_status(data: &Value) -> Option<(String, String)> {
    let entry = data
        .as_array()
        .and_then(|entries| entries.first())
        .or(Some(data))?;
    let provider = entry.get("provider_id").and_then(Value::as_str)?;
    let model = entry.get("model").and_then(Value::as_str)?;
    Some((provider.to_string(), model.to_string()))
}

pub(super) fn parse_pending_approvals(data: &Value) -> Vec<PendingApproval> {
    let Some(entries) = data.as_array() else {
        return Vec::new();
    };
    entries
        .iter()
        .filter_map(parse_pending_approval_entry)
        .collect()
}

fn parse_pending_approval_entry(entry: &Value) -> Option<PendingApproval> {
    let run_id = entry.get("run_id").and_then(Value::as_str)?;
    let tool_call_id = entry.get("tool_call_id").and_then(Value::as_str)?;
    let tool_name = entry
        .get("tool_name")
        .and_then(Value::as_str)
        .unwrap_or("tool");
    let message = entry.get("message").and_then(Value::as_str).unwrap_or("");
    let path = entry.get("relative_path").and_then(Value::as_str);
    let preview = entry.get("preview").and_then(Value::as_str);
    let reason = match path {
        Some(path) if !path.is_empty() => format!("{tool_name} · {path} · {message}"),
        _ => format!("{tool_name} · {message}"),
    };
    Some(PendingApproval {
        session_id: entry
            .get("session_id")
            .and_then(Value::as_str)
            .map(str::to_string),
        run_id: run_id.to_string(),
        tool_call_id: tool_call_id.to_string(),
        tool_name: tool_name.to_string(),
        reason,
        detail: preview.map(str::to_string),
    })
}

pub(super) fn parse_active_runs(data: &Value) -> Vec<ActiveRun> {
    let Some(entries) = data.as_array() else {
        return Vec::new();
    };
    entries
        .iter()
        .filter_map(|entry| {
            Some(ActiveRun {
                run_id: entry.get("run_id").and_then(Value::as_str)?.to_string(),
                session_id: entry.get("session_id").and_then(Value::as_str)?.to_string(),
                started_at_ms: entry.get("started_at_ms").and_then(Value::as_u64)?,
            })
        })
        .collect()
}

fn format_elapsed_clock(duration_ms: u64) -> String {
    let elapsed_s = duration_ms / 1000;
    format!("{:02}:{:02}", elapsed_s / 60, elapsed_s % 60)
}

/// 有权威时长且 output > 0 才给 tok/s；字符预览不报速率。
fn format_tok_s(output_tokens: u64, duration_ms: u64) -> Option<String> {
    if duration_ms < 200 || output_tokens == 0 {
        return None;
    }
    let rate = output_tokens as f64 * 1000.0 / duration_ms as f64;
    let text = if rate >= 10.0 {
        format!("{:.0}", rate.round())
    } else {
        format!("{:.1}", (rate * 10.0).round() / 10.0)
    };
    Some(t("run.tok_s").replace("{}", &text))
}

/// 可见 token 的分段估算。`latin` 在 `feed` 之间保留，因此按条目顺序
/// 喂入各段正文与先拼接再估算逐值相同（段界可以落在英文单词中间）。
pub(super) struct VisibleTokenEstimate {
    tokens: u64,
    latin: u64,
}

impl VisibleTokenEstimate {
    pub(super) fn new() -> Self {
        Self {
            tokens: 0,
            latin: 0,
        }
    }

    pub(super) fn feed(&mut self, text: &str) {
        for ch in text.chars() {
            if is_wide_token_char(ch) {
                self.tokens += 1 + (self.latin + 3) / 4;
                self.latin = 0;
            } else if ch.is_whitespace() {
                self.tokens += (self.latin + 3) / 4;
                self.latin = 0;
            } else {
                self.latin += 1;
            }
        }
    }

    pub(super) fn finish(self) -> u64 {
        self.tokens + (self.latin + 3) / 4
    }
}

/// 流式预览：CJK / 全角约 1 token，其余约 4 字符 1 token。终态有持久化
/// usage 时回落权威读数，不把预览写进 reducer。
/// live 路径按段喂入 [`VisibleTokenEstimate`]，不再拼接后调用本函数；
/// 单段入口保留原签名，供直接估算与测试对照。
#[cfg_attr(not(test), allow(dead_code))]
pub(super) fn estimate_visible_tokens(text: &str) -> u64 {
    let mut estimate = VisibleTokenEstimate::new();
    estimate.feed(text);
    estimate.finish()
}

fn is_wide_token_char(ch: char) -> bool {
    matches!(
        ch,
        '\u{3400}'..='\u{4DBF}'
            | '\u{4E00}'..='\u{9FFF}'
            | '\u{F900}'..='\u{FAFF}'
            | '\u{3040}'..='\u{30FF}'
            | '\u{AC00}'..='\u{D7AF}'
            | '\u{FF00}'..='\u{FFEF}'
    )
}

fn token_text(value: Option<u64>) -> String {
    value
        .map(|count| count.to_string())
        .unwrap_or_else(|| "—".into())
}

/// 底栏 / 页脚 / AX 同源的一轮用量与时长。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunUsageDisplay {
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub duration_ms: Option<u64>,
    pub tok_s: Option<String>,
    pub live: bool,
    pub estimated: bool,
}

impl RunUsageDisplay {
    fn empty() -> Self {
        Self {
            input_tokens: None,
            output_tokens: None,
            duration_ms: None,
            tok_s: None,
            live: false,
            estimated: false,
        }
    }

    pub fn input_text(&self) -> String {
        token_text(self.input_tokens)
    }

    pub fn output_text(&self) -> String {
        token_text(self.output_tokens)
    }

    pub fn duration_text(&self) -> String {
        self.duration_ms
            .map(format_elapsed_clock)
            .unwrap_or_else(|| "—".into())
    }

    pub fn usage_label(&self) -> String {
        t("run.usage")
            .replace("{input}", &self.input_text())
            .replace("{output}", &self.output_text())
    }

    pub fn status_label(&self) -> String {
        let mut parts = vec![
            self.usage_label(),
            format!("{} {}", t("run.duration"), self.duration_text()),
        ];
        if let Some(rate) = &self.tok_s {
            parts.push(rate.clone());
        }
        parts.join(" · ")
    }
}

fn run_span_ms<'a, I>(entries: I, run_id: &str) -> Option<u64>
where
    I: IntoIterator<Item = &'a crate::projection::TimelineEntry>,
{
    let mut min_ts = None;
    let mut max_ts = None;
    for entry in entries {
        if entry.run_id.as_deref() != Some(run_id) {
            continue;
        }
        let Ok(ts) = entry.timestamp.parse::<u64>() else {
            continue;
        };
        min_ts = Some(min_ts.map_or(ts, |m: u64| m.min(ts)));
        max_ts = Some(max_ts.map_or(ts, |m: u64| m.max(ts)));
    }
    match (min_ts, max_ts) {
        (Some(min), Some(max)) if max > min => Some(max - min),
        _ => None,
    }
}

/// 供 controller / probe 复用的 snapshot 解析。
pub fn sessions_in_snapshot(snapshot: &Snapshot) -> Vec<SessionSummary> {
    let mut projection = DesktopProjection::default();
    projection.merge_snapshot(snapshot);
    projection.sessions
}

impl DesktopProjection {
    pub fn active_workspace_id(&self) -> Option<&str> {
        match self.active_session_id.as_deref() {
            Some(session_id) => self
                .sessions
                .iter()
                .find(|session| session.session_id == session_id)
                .and_then(|session| session.workspace_id.as_deref()),
            None => self.workspace_id.as_deref(),
        }
    }

    /// 打开（切换）session：清空时间线与去重状态。
    pub fn select_session(&mut self, session_id: &str) {
        self.active_session_id = Some(session_id.to_string());
        // R3 Wave B：打开 / 切换即视为已读。
        self.unread_sessions.remove(session_id);
        self.active_run_id = None;
        self.active_run_started_at_ms = None;
        self.pending_approval = None;
        self.timeline.reset_baseline();
        self.run_diagnostics.clear();
        self.restore_active_run_from_snapshot();
        self.pending_approval = self.pending_for_active_session();
        let workspace_id = self.active_workspace_id().map(str::to_string);
        self.select_terminal_for_workspace(workspace_id.as_deref());
    }

    pub(super) fn restore_active_run_from_snapshot(&mut self) {
        let Some(session_id) = self.active_session_id.as_deref() else {
            return;
        };
        if let Some(run) = self
            .active_runs
            .iter()
            .find(|run| run.session_id == session_id)
        {
            self.active_run_id = Some(run.run_id.clone());
            self.active_run_started_at_ms = Some(run.started_at_ms);
        }
    }

    pub(super) fn pending_for_active_session(&self) -> Option<PendingApproval> {
        self.snapshot_pendings
            .iter()
            .find(|pending| {
                pending.session_id.as_deref() == self.active_session_id.as_deref()
                    || pending.session_id.is_none()
            })
            .cloned()
    }

    pub fn set_connection(&mut self, state: ConnectionState) {
        if matches!(state, ConnectionState::Connected { .. }) {
            self.restore_terminal_availability();
        } else {
            self.mark_terminals_stale(state.label());
            // 「目录已加载」只对当前连接成立；断线 / 重连后由 Host 重查
            // model_list 再置位，避免把上一连接的空目录误报为本连接的
            // 「全部禁用」终态。
            self.models_loaded = false;
        }
        self.connection = state;
    }

    pub fn workspace_name(&self, workspace_id: Option<&str>) -> String {
        match workspace_id {
            None => unassigned_project_display().into(),
            Some(id) => self
                .workspaces
                .iter()
                .find(|workspace| workspace.id == id)
                .map(|workspace| workspace.name.clone())
                .unwrap_or_else(|| id.to_string()),
        }
    }

    /// 同项目（含 Unassigned=`None`）未开始任务；多条时取最近更新的一条。
    pub fn unstarted_session_id(&self, workspace_id: Option<&str>) -> Option<&str> {
        self.sessions
            .iter()
            .filter(|session| session.workspace_id.as_deref() == workspace_id && session.unstarted)
            .max_by_key(|session| session.updated_at_ms)
            .map(|session| session.session_id.as_str())
    }

    /// live 活动推进侧栏时间并清除未开始钉顶，不等下一份 snapshot。
    pub fn touch_session_activity(&mut self, session_id: &str, at_ms: u64) -> bool {
        let Some(session) = self
            .sessions
            .iter_mut()
            .find(|session| session.session_id == session_id)
        else {
            return false;
        };
        let mut changed = false;
        if session.unstarted {
            session.unstarted = false;
            changed = true;
        }
        if at_ms > session.updated_at_ms {
            session.updated_at_ms = at_ms;
            changed = true;
        }
        changed
    }

    pub fn scoped_sessions(&self, scope: Option<&str>) -> Vec<&SessionSummary> {
        self.sessions
            .iter()
            .filter(|session| match scope {
                None => true,
                Some(workspace_id) => session.workspace_id.as_deref() == Some(workspace_id),
            })
            .collect()
    }

    /// Timeline：日期 → 项目 → Task。同一 session 只出现一次。
    pub fn timeline_groups(&self, scope: Option<&str>, now_ms: u64) -> Vec<TaskRailDateGroup> {
        let mut by_bucket: Vec<(DateBucket, Vec<SessionSummary>)> = Vec::new();
        for session in self.scoped_sessions(scope) {
            let bucket = date_bucket(session.updated_at_ms, now_ms);
            if let Some((_, sessions)) = by_bucket.iter_mut().find(|(item, _)| *item == bucket) {
                sessions.push(session.clone());
            } else {
                by_bucket.push((bucket, vec![session.clone()]));
            }
        }
        by_bucket.sort_by_key(|(bucket, _)| *bucket);
        by_bucket
            .into_iter()
            .map(|(bucket, sessions)| TaskRailDateGroup {
                bucket,
                projects: group_sessions_by_project(self, sessions),
            })
            .collect()
    }

    /// Projects：按 canonical workspace 分组；缺字段进 Unassigned。
    pub fn project_groups(&self, scope: Option<&str>) -> Vec<TaskRailProjectGroup> {
        group_sessions_by_project(
            self,
            self.scoped_sessions(scope).into_iter().cloned().collect(),
        )
    }

    pub fn project_scope_options(&self) -> Vec<(Option<String>, String)> {
        let mut options = vec![(None, t("rail.scope_all_projects").to_string())];
        let mut seen = BTreeSet::new();
        for workspace in &self.workspaces {
            if seen.insert(workspace.id.clone()) {
                options.push((Some(workspace.id.clone()), workspace.name.clone()));
            }
        }
        for session in &self.sessions {
            if let Some(id) = &session.workspace_id {
                if seen.insert(id.clone()) {
                    options.push((Some(id.clone()), self.workspace_name(Some(id))));
                }
            }
        }
        options
    }

    pub fn set_pending_model(&mut self, provider_id: String, id: String) {
        // ADR-063：选模型自动带入该模型在 Global [reasoning] 配置的默认
        // 推理强度；未配置回落 None（自动 = Host 侧模型默认 / Provider
        // 默认）。用户随后可在 Composer 强度菜单覆盖。
        self.pending_effort = find_model_entry(&self.models, &provider_id, &id)
            .and_then(|entry| entry.default_effort.clone());
        self.pending_model = Some((provider_id, id));
    }

    /// 当前生效强度（Composer chip 与 RunStart 同源）：显式选择即
    /// Some；None = 自动。
    pub fn effective_effort(&self) -> Option<&str> {
        self.pending_effort.as_deref()
    }

    pub fn effective_model(&self) -> Option<&(String, String)> {
        self.pending_model.as_ref().or(self.selected_model.as_ref())
    }

    /// ContextMeter：窗口只取 catalog；估算只取匹配 provider/model 的
    /// 最近一次真实 Provider 请求，不把它说成 Composer 草稿的实时估算。
    pub fn context_meter_label(&self) -> String {
        match self.selected_context_window() {
            Some(window) => match self.latest_request_estimate() {
                Some(estimate) => t("composer.context_meter_estimate")
                    .replacen("{}", &estimate.to_string(), 1)
                    .replacen("{}", &window.to_string(), 1),
                None => t("composer.context_meter").replace("{}", &window.to_string()),
            },
            None => t("composer.context_unavailable").into(),
        }
    }

    fn latest_request_estimate(&self) -> Option<u64> {
        let (provider, model) = self.effective_model()?;
        self.run_diagnostics
            .iter()
            .rev()
            .filter(|diagnostic| diagnostic.code == "context.request_budget")
            .find_map(|diagnostic| {
                let details = &diagnostic.details;
                if details["provider_id"].as_str() != Some(provider.as_str())
                    || details["model"].as_str() != Some(model.as_str())
                    || details["estimate_available"].as_bool() != Some(true)
                {
                    return None;
                }
                details["estimated_input_tokens"].as_u64()
            })
    }

    /// 底栏与 live 页脚默认看当前 Run，空闲回落到时间线最近一轮。
    pub fn status_run_id(&self) -> Option<&str> {
        self.active_run_id.as_deref().or_else(|| {
            self.timeline
                .iter()
                .rev()
                .find_map(|entry| entry.run_id.as_deref())
        })
    }

    pub fn run_usage_display(&self, run: Option<&str>, now_ms: u64) -> RunUsageDisplay {
        let Some(run_id) = run else {
            return RunUsageDisplay::empty();
        };
        let live = self.active_run_id.as_deref() == Some(run_id);
        let duration_ms = self.run_duration_ms(run_id, now_ms);
        if let Some(usage) = self.timeline.run_usage(run_id) {
            return RunUsageDisplay {
                input_tokens: Some(usage.input_tokens),
                output_tokens: Some(usage.output_tokens),
                duration_ms,
                tok_s: duration_ms.and_then(|ms| format_tok_s(usage.output_tokens, ms)),
                live,
                estimated: false,
            };
        }
        // 字符预览只服务 live；终态无持久化 usage 不扫描正文，按「缺失为未知」
        // 显示 —，不拿估算值冒充权威读数（gui-design §用量口径）。
        if !live {
            return RunUsageDisplay {
                input_tokens: None,
                output_tokens: None,
                duration_ms,
                tok_s: None,
                live,
                estimated: false,
            };
        }
        let mut input_estimate = VisibleTokenEstimate::new();
        let mut output_estimate = VisibleTokenEstimate::new();
        let mut input_empty = true;
        let mut output_empty = true;
        for entry in self.timeline.iter() {
            if entry.run_id.as_deref() != Some(run_id) {
                continue;
            }
            match &entry.kind {
                TimelineEntryKind::UserMessage { text } => {
                    if !text.is_empty() {
                        input_empty = false;
                    }
                    input_estimate.feed(text);
                }
                TimelineEntryKind::AssistantMessage { text }
                | TimelineEntryKind::Thinking { text } => {
                    if !text.is_empty() {
                        output_empty = false;
                    }
                    output_estimate.feed(text);
                }
                _ => {}
            }
        }
        RunUsageDisplay {
            input_tokens: (!input_empty).then(|| input_estimate.finish()),
            output_tokens: (!output_empty).then(|| output_estimate.finish()),
            duration_ms,
            tok_s: None,
            live,
            estimated: !input_empty || !output_empty,
        }
    }

    /// Latest Run；有持久化终态 usage 用权威读数，否则按已上屏正文预览。
    pub fn run_usage_label(&self, run: Option<&str>) -> String {
        self.run_usage_display(run, 0).usage_label()
    }

    pub fn run_footer_display_label(
        &self,
        run_id: Option<&str>,
        terminal_label: &str,
        now_ms: u64,
    ) -> String {
        let display = self.run_usage_display(run_id, now_ms);
        let detail = display.status_label();
        if terminal_label.is_empty() {
            detail
        } else {
            format!("{terminal_label} · {detail}")
        }
    }

    fn run_duration_ms(&self, run_id: &str, now_ms: u64) -> Option<u64> {
        if self.active_run_id.as_deref() == Some(run_id) {
            return self
                .active_run_started_at_ms
                .map(|start| now_ms.saturating_sub(start));
        }
        run_span_ms(self.timeline.iter(), run_id)
    }

    pub fn run_status_label(&self, now_ms: u64) -> String {
        self.run_usage_display(self.status_run_id(), now_ms)
            .status_label()
    }

    /// Reconnect 相位（F-02 壳层校准）：仅 Disconnected / ConnectFailed 提供
    /// 手动重连；Connecting 属进行中、Connected 无需重连，均不显示按钮。
    pub fn show_reconnect(&self) -> bool {
        matches!(
            self.connection,
            ConnectionState::Disconnected { .. } | ConnectionState::Failed { .. }
        )
    }

    /// TaskRail 每会话 live 状态（R3 Wave A 状态点语义）：
    /// - Needs input：pending approval 按 session_id 归属（无归属字段的
    ///   pending 沿用 pending_for_active_session 同规，归 active session）；
    ///   与 Running 并存时优先。
    /// - Running：snapshot active_runs / RunChanged 非终态。
    /// - Blocked（R3 Wave B）：最近一条 RunChanged 为 failed / interrupted
    ///   终态（live 派生；快照重建清空），优先级最低。
    /// - None：无 live 状态，rail 不画状态点（不占位）；wire 无每会话
    ///   终态字段，终态绿点不画（伪造即红线）。
    pub fn session_live_status(&self, session_id: &str) -> Option<SessionLiveStatus> {
        let needs_input = self.snapshot_pendings.iter().any(|pending| {
            pending.session_id.as_deref() == Some(session_id)
                || (pending.session_id.is_none()
                    && self.active_session_id.as_deref() == Some(session_id))
        });
        if needs_input {
            return Some(SessionLiveStatus::NeedsInput);
        }
        if self
            .active_runs
            .iter()
            .any(|run| run.session_id == session_id)
        {
            return Some(SessionLiveStatus::Running);
        }
        if self.blocked_sessions.contains(session_id) {
            return Some(SessionLiveStatus::Blocked);
        }
        None
    }

    /// R3 Wave B：unread 通道——非 active session 收到 Session-stream 活动
    /// 事件后为 true，select_session 清除；快照 / 首连不产生 unread。
    pub fn session_unread(&self, session_id: &str) -> bool {
        self.unread_sessions.contains(session_id)
    }

    /// Timeline 空态引导可见条件：无 active session 且无任何条目（含审批卡）。
    /// Disconnected 保留旧条目时条目数非零，不显示引导（gui-design 空态原则）。
    pub fn workspace_empty_hint_visible(&self) -> bool {
        self.active_session_id.is_none()
            && self.timeline.is_empty()
            && self.pending_approval.is_none()
    }

    /// Workspace Header 任务标题（F-05）：active session 的权威标题；
    /// 无 active session 返回 None（UI 隐藏标题项，骨架常存）。
    pub fn workspace_header_title(&self) -> Option<&str> {
        let session_id = self.active_session_id.as_deref()?;
        self.sessions
            .iter()
            .find(|session| session.session_id == session_id)
            .map(|session| session.title.as_str())
    }

    /// Workspace Header 终态（F-05 诚实口径）：active session 的 live 派生
    /// 态，与 TaskRail 状态点同源（NeedsInput > Running > Blocked）；wire
    /// 无每会话终态字段，空闲会话返回 None（不画 Completed 绿点）。
    pub fn workspace_header_status(&self) -> Option<SessionLiveStatus> {
        self.active_session_id
            .as_deref()
            .and_then(|session_id| self.session_live_status(session_id))
    }

    /// MessageSent 乐观登记：composer 回执先于 live RunChanged 到达时，
    /// rail 状态点也必须立刻变成 Running，不能等下一帧事件。
    pub fn note_session_run(&mut self, session_id: &str, run_id: &str, started_at_ms: u64) {
        if self.active_session_id.as_deref() == Some(session_id) {
            self.active_run_id = Some(run_id.to_string());
            if self.active_run_started_at_ms.is_none() {
                self.active_run_started_at_ms = Some(started_at_ms);
            }
        }
        self.touch_session_activity(session_id, started_at_ms);
        if self.active_runs.iter().any(|run| run.run_id == run_id) {
            return;
        }
        self.active_runs.push(ActiveRun {
            run_id: run_id.to_string(),
            session_id: session_id.to_string(),
            started_at_ms,
        });
    }
}
