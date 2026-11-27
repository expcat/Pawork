//! Changes 面（R8 波 D）：Files / Summary 二级页签、文件清单、DiffView 与
//! Inspector 折叠态的 ActivityPopover。数据全部来自 diff_list_files /
//! diff_get 的 Host 响应；未拉取或失败时诚实显示 unavailable / 错误，不画
//! 演示数据（docs/gui-design.md §8）。

use std::collections::{BTreeMap, HashMap};

use gpui::{div, point, prelude::*, px, Context, MouseDownEvent, ScrollHandle, SharedString};

use crate::controller::{
    DiffFileDetail, DiffFileSummary, DiffLineDetail, DiffLineKind, GitDiffInfo,
};
use crate::ui::components::button::{Button, ButtonPadding, ButtonVariant};
use crate::ui::components::dropdown::{MenuPanel, MenuRow};
use crate::ui::components::empty_state::{stale_notice, EmptyState};
use crate::ui::components::focus_ring::focus_ring;
use crate::ui::components::icon::{icon_sized, Icon};
use crate::ui::components::label::Label;
use crate::ui::components::list_row::ListRow;
use crate::ui::components::skeleton::loading_skeleton;
use crate::ui::i18n::t;
use crate::ui::theme::{font, light, metrics};

use super::{AppView, MenuKind};

/// 从 hunk 头 `@@ -a,b +c,d @@` 解析的左右起始行号。
pub(super) fn parse_hunk_header(header: &str) -> Option<(u32, u32)> {
    let start = header.find("@@")?;
    let mut rest = header[start + 2..].trim_start();
    if !rest.starts_with('-') {
        return None;
    }
    rest = &rest[1..];
    let (old, rest) = take_hunk_u32(rest)?;
    let rest = skip_optional_hunk_count(rest)?;
    let rest = rest.trim_start();
    if !rest.starts_with('+') {
        return None;
    }
    let rest = &rest[1..];
    let (new, rest) = take_hunk_u32(rest)?;
    let rest = skip_optional_hunk_count(rest)?;
    rest.trim_start().starts_with("@@").then_some((old, new))
}

fn take_hunk_u32(s: &str) -> Option<(u32, &str)> {
    let len = s.bytes().take_while(u8::is_ascii_digit).count();
    if len == 0 {
        return None;
    }
    let (num, rest) = s.split_at(len);
    Some((num.parse().ok()?, rest))
}

fn skip_optional_hunk_count(s: &str) -> Option<&str> {
    if let Some(rest) = s.strip_prefix(',') {
        let (_, rest) = take_hunk_u32(rest)?;
        Some(rest)
    } else {
        Some(s)
    }
}

/// 一行的左右行号；解析失败时两边都为空，不伪造。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct DiffLineNumbers {
    pub left: Option<u32>,
    pub right: Option<u32>,
}

/// 按 hunk 头递推：context 左右都 +1，deletion 只左，addition 只右。
pub(super) fn diff_hunk_line_numbers(
    header: &str,
    lines: &[DiffLineDetail],
) -> Vec<DiffLineNumbers> {
    let Some((mut left, mut right)) = parse_hunk_header(header) else {
        return vec![
            DiffLineNumbers {
                left: None,
                right: None
            };
            lines.len()
        ];
    };
    let mut out = Vec::with_capacity(lines.len());
    for line in lines {
        match line.kind {
            DiffLineKind::Context => {
                out.push(DiffLineNumbers {
                    left: Some(left),
                    right: Some(right),
                });
                left += 1;
                right += 1;
            }
            DiffLineKind::Deletion => {
                out.push(DiffLineNumbers {
                    left: Some(left),
                    right: None,
                });
                left += 1;
            }
            DiffLineKind::Addition => {
                out.push(DiffLineNumbers {
                    left: None,
                    right: Some(right),
                });
                right += 1;
            }
        }
    }
    out
}

fn format_line_no(n: Option<u32>) -> String {
    n.map(|n| n.to_string()).unwrap_or_default()
}

/// 文件状态色标：M 琥珀 / A 绿 / D 红；R / ? 等未知状态原样。
pub(super) fn changes_status_chip(status: &str) -> (String, gpui::Rgba) {
    let palette = light();
    match status {
        "M" | "modified" | "Modified" => ("M".into(), palette.semantic.warning_text),
        "A" | "added" | "Added" => ("A".into(), palette.semantic.success_fg),
        "D" | "deleted" | "Deleted" | "removed" => ("D".into(), palette.semantic.danger_text),
        // 单字符状态码（R / ? 等）原样；长词（untracked / renamed）收首字母大写，
        // 否则会溢出 M/A/D 单列色标槽。
        other if other.chars().count() == 1 => (other.to_string(), palette.text.tertiary),
        other => (
            other
                .chars()
                .next()
                .map(|c| c.to_uppercase().collect())
                .unwrap_or_else(|| "?".to_string()),
            palette.text.tertiary,
        ),
    }
}

/// Changes 内容区二级页签：紧凑字阶、选中背景与短中性下划线。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum ChangesTab {
    #[default]
    Files,
    Summary,
}

/// 文件清单拉取状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ChangesFetch {
    /// 从未拉取（或会话切换清空）。
    Idle,
    Fetching,
    Ready,
    Failed(String),
}

/// 选中文件 diff 的拉取状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum DiffFetch {
    Idle,
    Fetching,
    Ready(DiffFileDetail),
    Failed(String),
}

/// Changes 面状态（含滚动句柄；Files / Summary 共用 list_scroll，
/// DiffView 独立，页签切换不丢滚动位置）。
pub(super) struct ChangesPanelState {
    pub tab: ChangesTab,
    epoch: u64,
    diff_epoch: u64,
    pub fetch: ChangesFetch,
    pub session_id: Option<String>,
    pub files: Vec<DiffFileSummary>,
    pub git: Option<GitDiffInfo>,
    pub selected: Option<String>,
    pub diff: DiffFetch,
    /// 断线/重连期间保留最后一次成功数据，但必须显式标成 stale；epoch 同时
    /// 失效，旧响应不能在新连接上把 stale 静默抹掉。
    pub stale_reason: Option<String>,
    pub list_scroll: ScrollHandle,
    pub diff_scroll: ScrollHandle,
    pub layouts: HashMap<String, ScrollHandle>,
}

impl Default for ChangesPanelState {
    fn default() -> Self {
        Self {
            tab: ChangesTab::default(),
            epoch: 0,
            diff_epoch: 0,
            fetch: ChangesFetch::Idle,
            session_id: None,
            files: Vec::new(),
            git: None,
            selected: None,
            diff: DiffFetch::Idle,
            stale_reason: None,
            list_scroll: ScrollHandle::new(),
            diff_scroll: ScrollHandle::new(),
            layouts: HashMap::new(),
        }
    }
}

impl ChangesPanelState {
    /// 开始一次清单拉取；返回新代次（响应带回，过期丢弃）。
    pub(super) fn begin_refresh(&mut self) -> u64 {
        self.epoch += 1;
        self.fetch = ChangesFetch::Fetching;
        self.stale_reason = None;
        self.epoch
    }

    pub(super) fn mark_failed(&mut self, reason: &str) {
        self.fetch = ChangesFetch::Failed(reason.into());
        self.stale_reason = None;
    }

    pub(super) fn mark_failed_for_epoch(&mut self, epoch: u64, reason: &str) -> bool {
        if epoch != self.epoch {
            return false;
        }
        self.mark_failed(reason);
        true
    }

    pub(super) fn mark_stale(&mut self, reason: &str) {
        self.epoch += 1;
        self.diff_epoch += 1;
        if self.fetch == ChangesFetch::Fetching {
            self.fetch = if self.session_id.is_some() || !self.files.is_empty() {
                ChangesFetch::Ready
            } else {
                ChangesFetch::Idle
            };
        }
        if self.diff == DiffFetch::Fetching {
            self.diff = DiffFetch::Failed(reason.into());
        }
        self.stale_reason = Some(reason.into());
    }

    /// 应用清单响应；选中路径从清单消失时清空选中与 diff。
    pub(super) fn apply_files(
        &mut self,
        epoch: u64,
        session_id: Option<String>,
        files: Vec<DiffFileSummary>,
        git: Option<GitDiffInfo>,
    ) -> bool {
        if epoch != self.epoch {
            return false;
        }
        if !files
            .iter()
            .any(|file| Some(&file.path) == self.selected.as_ref())
        {
            self.selected = None;
            self.diff = DiffFetch::Idle;
            self.diff_scroll = ScrollHandle::new();
        }
        self.session_id = session_id;
        self.files = files;
        self.git = git;
        self.fetch = ChangesFetch::Ready;
        self.stale_reason = None;
        true
    }

    /// 选中文件并开始 diff 拉取；返回新 diff 代次。
    pub(super) fn begin_diff_fetch(&mut self, path: &str) -> u64 {
        self.selected = Some(path.to_string());
        self.diff_epoch += 1;
        self.diff = DiffFetch::Fetching;
        self.diff_scroll = ScrollHandle::new();
        self.diff_epoch
    }

    pub(super) fn mark_diff_failed(&mut self, reason: &str) {
        if self.selected.is_some() {
            self.diff = DiffFetch::Failed(reason.into());
        }
    }

    pub(super) fn mark_diff_failed_for_epoch(
        &mut self,
        epoch: u64,
        path: &str,
        reason: &str,
    ) -> bool {
        if epoch != self.diff_epoch || self.selected.as_deref() != Some(path) {
            return false;
        }
        self.mark_diff_failed(reason);
        true
    }

    /// 应用 diff 响应；代次或选中路径不匹配（用户已改选 / 重新拉清单）时丢弃。
    pub(super) fn apply_diff(
        &mut self,
        epoch: u64,
        path: &str,
        session_id: Option<String>,
        file: Option<DiffFileDetail>,
    ) -> bool {
        if epoch != self.diff_epoch || self.selected.as_deref() != Some(path) {
            return false;
        }
        // diff_list 与 diff_get 都由 Host 的 latest session 解析。若两次请求
        // 跨越了 latest-session 切换，不能把另一会话的内容挂到旧清单行上。
        if session_id.is_some() && session_id != self.session_id
            || file.is_some() && session_id != self.session_id
        {
            self.diff = DiffFetch::Failed("diff scope changed; refresh Changes".into());
            return true;
        }
        self.diff = match file {
            Some(file) => DiffFetch::Ready(file),
            None => DiffFetch::Failed("file is no longer part of the diff".into()),
        };
        true
    }

    /// 会话切换：清空旧会话数据（新清单由随后的刷新拉取）。
    pub(super) fn reset_for_session(&mut self) {
        self.epoch += 1;
        self.diff_epoch += 1;
        self.fetch = ChangesFetch::Idle;
        self.session_id = None;
        self.files.clear();
        self.git = None;
        self.selected = None;
        self.diff = DiffFetch::Idle;
        self.diff_scroll = ScrollHandle::new();
        self.stale_reason = None;
    }

    /// (文件数, 总新增, 总删除)。
    pub(super) fn totals(&self) -> (usize, u64, u64) {
        let additions: u64 = self.files.iter().map(|file| file.additions).sum();
        let deletions: u64 = self.files.iter().map(|file| file.deletions).sum();
        (self.files.len(), additions, deletions)
    }

    /// 按渲染列宽度估算是否会超出 440px Inspector。未布局时 max_offset 仍为 0。
    pub(super) fn diff_needs_horizontal_browse_at(&self, rem_px: f32) -> bool {
        let DiffFetch::Ready(file) = &self.diff else {
            return false;
        };
        if file.binary || file.hunks.is_empty() {
            return false;
        }
        let content_width = (diff_longest_line(file) as f32 + 12.0) * font::BASE.0 * rem_px;
        content_width > metrics::INSPECTOR_WIDTH
    }

    /// Run summary 只在 active session 有至少一个可审阅文件时发布 CTA。
    pub(super) fn has_reviewable_files_for(&self, active_session_id: Option<&str>) -> bool {
        active_session_id.is_some()
            && self.session_id.as_deref() == active_session_id
            && matches!(self.fetch, ChangesFetch::Ready)
            && self.stale_reason.is_none()
            && !self.files.is_empty()
    }

    /// 按 status 分组计数（BTreeMap 保证展示顺序稳定）。
    pub(super) fn status_counts(&self) -> BTreeMap<&str, usize> {
        let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
        for file in &self.files {
            *counts.entry(file.status.as_str()).or_default() += 1;
        }
        counts
    }

    /// ActivityPopover 首行摘要（§8.5：N files · +A/−D；未就绪显示
    /// unavailable，不显示 0）。
    pub(super) fn activity_summary(&self) -> String {
        if self.stale_reason.is_some() {
            return "stale".into();
        }
        match &self.fetch {
            ChangesFetch::Ready => {
                let (files, additions, deletions) = self.totals();
                let plural = if files == 1 { "" } else { "s" };
                format!("{files} file{plural} · +{additions}/−{deletions}")
            }
            ChangesFetch::Idle | ChangesFetch::Fetching | ChangesFetch::Failed(_) => {
                "unavailable".into()
            }
        }
    }
}

impl AppView {
    /// Changes 页内容（二级页签 + Files / Summary）。
    pub(super) fn changes_can_refresh(&self) -> bool {
        matches!(
            self.projection.connection,
            crate::projection::ConnectionState::Connected { .. }
        ) && self.inspector_workspace_id().is_some()
            && self.changes.fetch != ChangesFetch::Fetching
    }

    pub(super) fn activate_changes_refresh(&mut self, cx: &mut Context<Self>) {
        if self.changes_can_refresh() {
            self.refresh_changes(cx);
        }
    }

    pub(super) fn changes_element(
        &mut self,
        window: &gpui::Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let mut ids = vec![
            "changes-header".to_string(),
            "changes-tabs".into(),
            "changes-tab-files".into(),
            "changes-tab-summary".into(),
            "changes-refresh".into(),
            "changes-diff-scroll-left".into(),
            "changes-diff-scroll-right".into(),
        ];
        ids.extend(
            self.changes
                .files
                .iter()
                .map(|file| format!("changes-file-{}", file.path)),
        );
        self.changes.layouts.retain(|id, _| ids.contains(id));
        for id in ids {
            self.changes.layouts.entry(id).or_default();
        }
        self.note_diff_horizontal_measure(window, cx);
        let tab = self.changes.tab;
        let secondary_tab =
            |id: &'static str, label: &'static str, current: bool, target: ChangesTab| {
                div()
                    .id(id)
                    .debug_selector(|| id.to_string())
                    .track_scroll(&self.changes.layouts[id])
                    .relative()
                    .w(px(metrics::CHANGES_TAB_WIDTH))
                    .min_h(px(metrics::CHANGES_TAB_HEIGHT))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .tab_stop(true)
                    .track_focus(&self.changes_tab_focus[target as usize])
                    // 聚焦描边走覆盖层（零布局参与，见
                    // components/focus_ring.rs）：固定尺寸页签加边框虽不改
                    // 外壳尺寸，但会压缩内容盒、推动居中文字位移。
                    .when(
                        self.changes_tab_focus[target as usize].is_focused(window),
                        |tab| tab.child(focus_ring(px(0.0))),
                    )
                    .text_size(font::BASE)
                    .line_height(font::CONTROL_LINE_HEIGHT)
                    .text_color(if current {
                        light().text.primary
                    } else {
                        light().text.secondary
                    })
                    .when(current, |tab| tab.bg(light().surface.raised))
                    .hover(|style| {
                        style
                            .bg(light().surface.hover)
                            .text_color(light().text.primary)
                    })
                    .active(|style| style.bg(light().surface.pressed))
                    .child(div().child(label))
                    .when(current, |tab| {
                        tab.child(
                            div()
                                .absolute()
                                .left(px((metrics::CHANGES_TAB_WIDTH - 24.0) / 2.0))
                                .bottom_0()
                                .w(px(24.0))
                                .h(px(metrics::TAB_UNDERLINE_HEIGHT))
                                .bg(light().text.secondary),
                        )
                    })
                    .on_click(cx.listener(move |view, event, _window, cx| {
                        if view.consume_button_key_click(id, event) {
                            return;
                        }
                        view.on_select_changes_tab(target, cx);
                    }))
            };
        let header = div()
            .id("changes-header")
            .track_scroll(&self.changes.layouts["changes-header"])
            .flex()
            .flex_row()
            .items_center()
            .pl_3()
            .pr_2()
            .min_h(px(metrics::CHANGES_TAB_HEIGHT))
            .flex_none()
            .border_b_1()
            .border_color(light().border.subtle)
            .child(
                div()
                    .id("changes-tabs-layout")
                    .flex()
                    .track_scroll(&self.changes.layouts["changes-tabs"])
                    .child(secondary_tab(
                        "changes-tab-files",
                        t("changes.files"),
                        tab == ChangesTab::Files,
                        ChangesTab::Files,
                    ))
                    .child(secondary_tab(
                        "changes-tab-summary",
                        t("changes.summary"),
                        tab == ChangesTab::Summary,
                        ChangesTab::Summary,
                    )),
            )
            .child(div().flex_1())
            .child(
                div()
                    .id("changes-refresh-layout")
                    .flex_none()
                    .track_scroll(&self.changes.layouts["changes-refresh"])
                    .child(
                        Button::new("changes-refresh")
                            .variant(ButtonVariant::Ghost)
                            .padding(ButtonPadding::Horizontal(metrics::PADDING_SM))
                            .text_color(light().text.secondary)
                            .child(icon_sized(Icon::Refresh, px(metrics::ICON_SM)))
                            .tooltip(t("changes.tooltip_refresh"))
                            .track_focus(&self.changes_refresh_focus)
                            .disabled(!self.changes_can_refresh())
                            .on_click(cx.listener(|view, event, _window, cx| {
                                if view.consume_button_key_click("changes-refresh", event) {
                                    return;
                                }
                                view.activate_changes_refresh(cx);
                            }))
                            .on_activate(cx.listener(|view, _, _, cx| {
                                if view.open_menu.is_none() {
                                    view.note_button_key_activate("changes-refresh");
                                    view.activate_changes_refresh(cx);
                                    cx.stop_propagation();
                                }
                            })),
                    ),
            );
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(header)
            .child(
                div()
                    .px_2()
                    .py_1()
                    .border_b_1()
                    .border_color(light().border.subtle)
                    .text_size(font::XS)
                    .text_color(light().text.tertiary)
                    .child(t("changes.scope_note")),
            )
            .when_some(self.changes.stale_reason.clone(), |block, reason| {
                block.child(stale_notice(reason))
            })
            .when_some(self.changes_session_mismatch(), |block, data_session| {
                // host diff_* 固定解析 latest 会话（P2-1）：数据会话与当前
                // 查看会话不一致时如实标注，不静默张冠李戴。
                block.child(
                    div()
                        .px_2()
                        .py_1()
                        .border_b_1()
                        .border_color(light().border.subtle)
                        .text_size(font::DESCRIPTION)
                        .line_height(font::DESCRIPTION_LINE_HEIGHT)
                        .text_color(light().text.tertiary)
                        .child(t("changes.session_mismatch").replace("{}", &data_session)),
                )
            })
            .child(match tab {
                ChangesTab::Files => self.changes_files_element(cx).into_any_element(),
                ChangesTab::Summary => self.changes_summary_element().into_any_element(),
            })
    }

    /// Changes 数据会话与当前查看会话不一致时返回数据会话 id（如实标注用）。
    fn changes_session_mismatch(&self) -> Option<String> {
        session_mismatch(
            self.changes.session_id.as_deref(),
            self.projection.active_session_id.as_deref(),
        )
        .map(str::to_string)
    }

    fn changes_files_element(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let body = match &self.changes.fetch {
            _ if self.inspector_workspace_id().is_none() => {
                changes_placeholder("changes.no_workspace").into_any_element()
            }
            ChangesFetch::Idle => changes_placeholder("changes.unavailable").into_any_element(),
            ChangesFetch::Fetching if self.changes.files.is_empty() => {
                changes_placeholder("changes.loading").into_any_element()
            }
            ChangesFetch::Failed(reason) => {
                changes_placeholder_colored(reason.clone(), light().semantic.danger_text)
                    .into_any_element()
            }
            ChangesFetch::Fetching | ChangesFetch::Ready => {
                if self.changes.files.is_empty() {
                    // session_id 来自 Host latest 解析。任务已打开但 Host 没有
                    // 最近结果时，不能说成「没有活动会话」。
                    let key = changes_empty_files_key(
                        self.changes.session_id.is_some(),
                        self.projection.active_session_id.is_some(),
                    );
                    changes_placeholder(key).into_any_element()
                } else {
                    self.changes_file_list_element(cx).into_any_element()
                }
            }
        };
        div().flex().flex_col().flex_1().min_h_0().child(body)
    }

    fn changes_file_list_element(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut list = div()
            .id("changes-file-list")
            .flex()
            .flex_col()
            .track_scroll(&self.changes.list_scroll)
            .overflow_y_scroll()
            .max_h(px(metrics::CHANGES_FILE_LIST_MAX_HEIGHT))
            .border_b_1()
            .border_color(light().border.subtle);
        for file in &self.changes.files {
            let selected = Some(&file.path) == self.changes.selected.as_ref();
            let path = file.path.clone();
            let focus = self.changes_file_focus.get(&path).cloned();
            let (mark, mark_color) = changes_status_chip(&file.status);
            let mut row = ListRow::task(format!("changes-file-{}", file.path), selected)
                .height(metrics::CHANGES_FILE_ROW_HEIGHT)
                .child(
                    div()
                        .w(px(metrics::CHANGES_FILE_GLYPH_WIDTH))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(font::BASE)
                        .line_height(font::CONTROL_LINE_HEIGHT)
                        .text_color(mark_color)
                        .child(mark),
                )
                .child(
                    div().flex().flex_row().flex_1().min_w_0().child(
                        div()
                            .truncate()
                            .text_size(font::BASE)
                            .line_height(font::CONTROL_LINE_HEIGHT)
                            .text_color(light().text.primary)
                            .child(path.clone()),
                    ),
                )
                .child(
                    div()
                        .w(px(metrics::CHANGES_FILE_DELTA_WIDTH))
                        .flex_none()
                        .flex()
                        .justify_end()
                        .gap_1()
                        .text_size(font::BASE)
                        .line_height(font::CONTROL_LINE_HEIGHT)
                        .child(
                            div()
                                .text_color(light().semantic.success_fg)
                                .child(format!("+{}", file.additions)),
                        )
                        .child(
                            div()
                                .text_color(light().semantic.danger_text)
                                .child(format!("−{}", file.deletions)),
                        ),
                );
            if let Some(focus) = focus {
                row = row.track_focus(&focus);
            }
            let layout_id = format!("changes-file-{}", file.path);
            list = list.child(
                div()
                    .id(SharedString::from(format!("{layout_id}-layout")))
                    .flex_none()
                    .track_scroll(&self.changes.layouts[&layout_id])
                    .child(row.on_click(cx.listener(move |view, event, _window, cx| {
                        if view.consume_row_key_click(&path, event) {
                            return;
                        }
                        view.on_select_diff_file(&path, cx);
                    }))),
            );
        }
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(list)
            .child(self.diff_view_element(cx))
    }

    /// DiffView：hunk 头 raised 底 + secondary 字；行级语义着色（§8.5），
    /// 等宽字体、长行横向滚动。
    fn diff_view_element(&self, cx: &mut Context<Self>) -> impl IntoElement {
        match &self.changes.diff {
            DiffFetch::Idle => changes_placeholder("changes.diff_select_file").into_any_element(),
            DiffFetch::Fetching => changes_placeholder("changes.diff_loading").into_any_element(),
            DiffFetch::Failed(reason) => {
                changes_placeholder_colored(reason.clone(), light().semantic.danger_text)
                    .into_any_element()
            }
            DiffFetch::Ready(file) => {
                let header = div()
                    .w_full()
                    .min_h(px(metrics::DIFF_HEADER_HEIGHT))
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .border_b_1()
                    .border_color(light().border.subtle)
                    .bg(light().surface.raised)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(light().text.primary)
                            .child(file.path.clone()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_color(light().text.secondary)
                            .child(file.status.clone()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_color(light().semantic.success_fg)
                            .child(format!("+{}", file.additions)),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_color(light().semantic.danger_text)
                            .child(format!("−{}", file.deletions)),
                    );
                let mut body = div()
                    .id("diff-view")
                    .flex()
                    .flex_col()
                    .items_start()
                    .flex_1()
                    .min_h_0()
                    .track_scroll(&self.changes.diff_scroll)
                    .overflow_y_scroll()
                    .overflow_x_scroll()
                    .font_family(font::MONO)
                    .text_size(font::BASE)
                    .line_height(font::DESCRIPTION_LINE_HEIGHT);
                if file.binary {
                    body = body.child(
                        div()
                            .px_2()
                            .py_1()
                            .text_color(light().text.secondary)
                            .child(t("changes.diff_binary")),
                    );
                } else if file.hunks.is_empty() {
                    body = body.child(
                        div()
                            .px_2()
                            .py_1()
                            .text_color(light().text.secondary)
                            .child(t("changes.diff_no_hunks")),
                    );
                } else {
                    // GPUI 的 ScrollHandle 只以直接 child bounds 计算 content
                    // width；nowrap 文字的 paint overflow 不会扩大它。给单一
                    // 内容列一个按最长行估算的明确宽度（1em/字符保守覆盖
                    // CJK），短内容仍由 min_w_full 铺满 Inspector。
                    let longest_line = diff_longest_line(file);
                    let mut content = div()
                        .flex()
                        .flex_col()
                        .flex_none()
                        .min_w_full()
                        .w(gpui::Rems((longest_line as f32 + 12.0) * font::BASE.0));
                    for hunk in &file.hunks {
                        let numbers = diff_hunk_line_numbers(&hunk.header, &hunk.lines);
                        content = content.child(
                            div()
                                .w_full()
                                .flex()
                                .flex_row()
                                .bg(light().surface.raised)
                                .text_color(light().text.secondary)
                                .child(diff_number_gutter(None, light().surface.raised))
                                .child(diff_number_gutter(None, light().surface.raised))
                                .child(
                                    div()
                                        .w(px(metrics::DIFF_SIGN_WIDTH))
                                        .flex_none()
                                        .bg(light().surface.raised),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .px_2()
                                        .py_1()
                                        .whitespace_nowrap()
                                        .child(hunk.header.clone()),
                                ),
                        );
                        for (line, nums) in hunk.lines.iter().zip(numbers) {
                            let (prefix, row_bg) = match line.kind {
                                DiffLineKind::Addition => ('+', light().diff.addition_bg),
                                DiffLineKind::Deletion => ('-', light().diff.deletion_bg),
                                DiffLineKind::Context => (' ', light().bg.panel),
                            };
                            content = content.child(
                                div()
                                    .w_full()
                                    .flex()
                                    .flex_row()
                                    .bg(row_bg)
                                    .child(diff_number_gutter(nums.left, row_bg))
                                    .child(diff_number_gutter(nums.right, row_bg))
                                    .child(
                                        div()
                                            .w(px(metrics::DIFF_SIGN_WIDTH))
                                            .flex_none()
                                            .flex()
                                            .justify_center()
                                            .py_1()
                                            .bg(row_bg)
                                            .text_color(light().diff.gutter_fg)
                                            .child(prefix.to_string()),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .px_2()
                                            .py_1()
                                            .text_color(light().text.primary)
                                            .whitespace_nowrap()
                                            .child(line.text.clone()),
                                    ),
                            );
                        }
                    }
                    body = body.child(content);
                }
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .child(header)
                    .child(body)
                    .when(
                        diff_horizontal_overflow(&self.changes.diff_scroll),
                        |column| column.child(self.diff_horizontal_controls(cx)),
                    )
                    .into_any_element()
            }
        }
    }

    /// max_offset 在本帧 paint 收尾才写入。长行首帧先排一次重绘，溢出测到后再显示按钮。
    fn note_diff_horizontal_measure(&self, window: &gpui::Window, cx: &mut Context<Self>) {
        if self.changes.tab != ChangesTab::Files
            || !self
                .changes
                .diff_needs_horizontal_browse_at(f32::from(window.rem_size()))
        {
            return;
        }
        if diff_horizontal_overflow(&self.changes.diff_scroll) {
            return;
        }
        if f32::from(self.changes.diff_scroll.bounds().size.width) > metrics::SCROLL_EPSILON {
            return;
        }
        cx.defer_in(window, |view, _window, cx| {
            if diff_horizontal_overflow(&view.changes.diff_scroll) {
                cx.notify();
            }
        });
    }

    fn diff_horizontal_controls(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (can_left, can_right) = diff_horizontal_ends(&self.changes.diff_scroll);
        div()
            .flex()
            .flex_none()
            .flex_row()
            .items_center()
            .justify_end()
            .gap_1()
            .px_2()
            .min_h(px(metrics::DIFF_HEADER_HEIGHT))
            .border_t_1()
            .border_color(light().border.subtle)
            .child(self.diff_scroll_button(
                "changes-diff-scroll-left",
                Icon::ChevronLeft,
                "changes.scroll_left",
                &self.changes_diff_scroll_left_focus,
                can_left,
                -1.0,
                cx,
            ))
            .child(self.diff_scroll_button(
                "changes-diff-scroll-right",
                Icon::ChevronRight,
                "changes.scroll_right",
                &self.changes_diff_scroll_right_focus,
                can_right,
                1.0,
                cx,
            ))
    }

    fn diff_scroll_button(
        &self,
        id: &'static str,
        glyph: Icon,
        label: &'static str,
        focus: &gpui::FocusHandle,
        enabled: bool,
        direction: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .id(SharedString::from(format!("{id}-layout")))
            .flex_none()
            .track_scroll(&self.changes.layouts[id])
            .child(
                Button::new(id)
                    .variant(ButtonVariant::Ghost)
                    .padding(ButtonPadding::None)
                    .width(px(metrics::ICON_BUTTON_SIZE))
                    .height(px(metrics::ICON_BUTTON_SIZE))
                    .center()
                    .disabled(!enabled)
                    .child(icon_sized(glyph, px(metrics::ICON_SM)))
                    .tooltip(t(label))
                    .track_focus(focus)
                    .on_click(cx.listener(move |view, event, _window, cx| {
                        if view.consume_button_key_click(id, event) {
                            return;
                        }
                        view.scroll_diff_horizontal(direction, cx);
                    }))
                    .on_activate(cx.listener(move |view, _, _, cx| {
                        if view.open_menu.is_none() {
                            view.note_button_key_activate(id);
                            view.scroll_diff_horizontal(direction, cx);
                            cx.stop_propagation();
                        }
                    })),
            )
    }

    pub(super) fn scroll_diff_horizontal(&mut self, direction: f32, cx: &mut Context<Self>) {
        let max = f32::from(self.changes.diff_scroll.max_offset().width);
        let current = f32::from(self.changes.diff_scroll.offset().x);
        let Some(next) = next_diff_offset(current, max, direction) else {
            return;
        };
        self.changes
            .diff_scroll
            .set_offset(point(px(next), self.changes.diff_scroll.offset().y));
        cx.notify();
    }

    fn changes_summary_element(&self) -> impl IntoElement {
        let body = match &self.changes.fetch {
            _ if self.inspector_workspace_id().is_none() => {
                changes_placeholder("changes.no_workspace").into_any_element()
            }
            ChangesFetch::Idle => changes_placeholder("changes.unavailable").into_any_element(),
            ChangesFetch::Fetching if self.changes.files.is_empty() => {
                changes_placeholder("changes.loading").into_any_element()
            }
            ChangesFetch::Failed(reason) => {
                changes_placeholder_colored(reason.clone(), light().semantic.danger_text)
                    .into_any_element()
            }
            ChangesFetch::Fetching | ChangesFetch::Ready => {
                let (files, additions, deletions) = self.changes.totals();
                let status_line = self
                    .changes
                    .status_counts()
                    .into_iter()
                    .map(|(status, count)| format!("{status} {count}"))
                    .collect::<Vec<_>>()
                    .join(" · ");
                let session = self
                    .changes
                    .session_id
                    .clone()
                    .unwrap_or_else(|| "no session".into());
                let git = self.changes.git.clone().unwrap_or_default();
                let branch = git
                    .branch
                    .unwrap_or_else(|| t("settings.permissions.unknown_mode").into());
                let dirty_files = git
                    .dirty_files
                    .map(|count| count.to_string())
                    .unwrap_or_else(|| t("settings.permissions.unknown_mode").into());
                let work_dir = git
                    .work_dir
                    .unwrap_or_else(|| t("settings.permissions.unknown_mode").into());
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_2()
                    .text_size(font::BASE)
                    .line_height(font::CONTROL_LINE_HEIGHT)
                    .child(summary_row(t("changes.session"), session))
                    .child(summary_row(t("changes.files"), files.to_string()))
                    .child(summary_row(
                        t("changes.lines"),
                        format!("+{additions} / −{deletions}"),
                    ))
                    .when(!status_line.is_empty(), |block| {
                        block.child(summary_row(t("changes.by_status"), status_line))
                    })
                    .child(summary_row(t("changes.branch"), branch))
                    .child(summary_row(t("changes.dirty_files"), dirty_files))
                    .child(summary_row(t("changes.work_dir"), work_dir))
                    .child(
                        div()
                            .pt_2()
                            .whitespace_normal()
                            .text_size(font::META)
                            .line_height(font::META_LINE_HEIGHT)
                            .text_color(light().text.tertiary)
                            .child(t("changes.checkpoint_scope")),
                    )
                    .into_any_element()
            }
        };
        div().flex().flex_col().flex_1().min_h_0().child(body)
    }

    /// ActivityPopover（Inspector 折叠态，R6 Wave A 起由 Workspace Header
    /// 触发器弹出；§8.2 浮层形态，§8.5 宽约 320px）。
    /// 面板标题 Activity；Changes 摘要来自真实 diff 数据。Agent 状态分区
    /// 属 S11 面，不画假数据。
    pub(super) fn activity_popover_element(&self, cx: &mut Context<Self>) -> MenuPanel {
        let summary = self.changes.activity_summary();
        let mismatch = self.changes_session_mismatch();
        let subagents = &self.projection.subagent_activity;
        let subagent_bound = subagents.session_id.is_some()
            && self.projection.active_session_id == subagents.session_id;
        // 单行代理（标题 + 强度 + 状态）；列表限高 5 行溢出滚动，面板高度
        // 按可见行数计算（ADR-063 浮层改进）。
        let subagent_rows = if subagent_bound {
            subagents
                .agents
                .len()
                .clamp(1, ACTIVITY_SUBAGENT_VISIBLE_ROWS)
        } else {
            1
        };
        let subagent_extra = (60.0 + subagent_rows as f32 * ACTIVITY_SUBAGENT_ROW_HEIGHT)
            * self.text_scale.rem_pixels()
            / font::BASE_REM_PIXELS;
        let content_height =
            metrics::ACTIVITY_POPOVER_HEIGHT * self.text_scale.rem_pixels() / font::BASE_REM_PIXELS;
        // 字号同时放大 rem 间距；外框还需容纳 MenuPanel 的 padding 与 border。
        let panel_height = content_height + subagent_extra + 2.0 * (metrics::MENU_PADDING + 1.0);
        let popover_layout = self.activity_popover_layout.clone();
        let open_changes_layout = self.activity_open_changes_layout.clone();
        let panel = MenuPanel::new("activity-popover")
            .max_height(panel_height + if mismatch.is_some() { 40.0 } else { 0.0 })
            .dismiss_on_outside(cx.listener(|view, event: &MouseDownEvent, _window, cx| {
                view.dismiss_menu_on_outside(MenuKind::Activity, event.position, cx);
            }))
            .child(
                div()
                    .id("activity-popover-content")
                    .w(px(metrics::ACTIVITY_POPOVER_WIDTH))
                    .h(px(content_height + subagent_extra))
                    .track_scroll(&popover_layout)
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_4()
                    .child(
                        div()
                            .border_b_1()
                            .border_color(light().border.subtle)
                            .child(
                                Label::new(t("changes.tab_activity"))
                                    .size(font::BODY)
                                    .color(light().text.primary),
                            ),
                    )
                    .child(self.activity_subagent_card(subagent_bound, cx))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .p_2()
                            .border_1()
                            .border_color(light().border.subtle)
                            .rounded(px(4.0))
                            .bg(light().surface.raised)
                            .child(
                                Label::new(t("changes.tab_changes"))
                                    .size(font::BODY_SM)
                                    .color(light().text.secondary),
                            )
                            .child(
                                div()
                                    .id("activity-open-changes-layout")
                                    .track_scroll(&open_changes_layout)
                                    .child(
                                        MenuRow::new("activity-open-changes")
                                            .label(summary)
                                            .highlighted(self.menu_highlight_effective(0) == 0)
                                            .on_click(cx.listener(|view, _event, window, cx| {
                                                view.on_activity_open_changes(window, cx);
                                            })),
                                    ),
                            ),
                    ),
            );
        // 与 Changes 面板同一 P2-1 标注：数据来自 latest 会话时如实说明。
        match mismatch {
            Some(data_session) => panel.child(
                div()
                    .px_1()
                    .pb_1()
                    .text_size(font::XS)
                    .text_color(light().text.tertiary)
                    .child(format!("from latest session {data_session}")),
            ),
            None => panel,
        }
    }

    /// Activity 浮层「子智能体」卡（展示型，参考 Codex 信息卡）：标题 +
    /// 运行/完成汇总 + 每代理标题与状态。数据只在列表绑定当前活动会话
    /// 时呈现；无活动会话 / 加载中 / 空态如实展示，不伪造数据。
    fn activity_subagent_card(&self, bound: bool, cx: &mut Context<Self>) -> gpui::AnyElement {
        let activity = &self.projection.subagent_activity;
        let mut card = div()
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .border_1()
            .border_color(light().border.subtle)
            .rounded(px(4.0))
            .bg(light().surface.raised)
            .child(
                Label::new(t("subagents.title"))
                    .size(font::BODY_SM)
                    .color(light().text.secondary),
            );
        if let Some(error) = &activity.error {
            card = card.child(
                div()
                    .text_size(font::XS)
                    .text_color(light().semantic.danger_text)
                    .child(error.clone()),
            );
        }
        if !bound {
            let note = if self.projection.active_session_id.is_none() {
                t("subagents.no_session")
            } else if activity.loading {
                t("subagents.loading")
            } else {
                t("subagents.empty")
            };
            return card
                .child(
                    div()
                        .text_size(font::XS)
                        .text_color(light().text.tertiary)
                        .child(note),
                )
                .into_any_element();
        }
        let (running, done) = activity.counts();
        let summary = t("subagents.summary")
            .replacen("{}", &running.to_string(), 1)
            .replacen("{}", &done.to_string(), 1);
        card = card.child(
            div()
                .text_size(font::XS)
                .text_color(light().text.secondary)
                .child(summary),
        );
        if activity.agents.is_empty() {
            return card
                .child(
                    div()
                        .text_size(font::XS)
                        .text_color(light().text.tertiary)
                        .child(t("subagents.empty")),
                )
                .into_any_element();
        }
        // 运行中 / 等待中置顶（projection 稳定排序）；每代理单行可点击
        // （进入右侧「子代理」对话栏）：标题 + 生效模型 + 推理强度
        //（ADR-063，仅 spawn 解析出显式值时显示）+ 状态。
        let mut list = div()
            .id("activity-subagent-list")
            .max_h(px(
                ACTIVITY_SUBAGENT_VISIBLE_ROWS as f32 * ACTIVITY_SUBAGENT_ROW_HEIGHT
            ))
            .overflow_y_scroll()
            .track_scroll(&self.activity_subagent_scroll)
            .flex()
            .flex_col();
        for agent in activity.display_agents() {
            let status = subagent_status_label(&agent.status);
            let agent_id = agent.agent_id.clone();
            let mut row = div()
                .id(SharedString::from(format!(
                    "activity-subagent-{}",
                    agent.agent_id
                )))
                .flex_none()
                .cursor_pointer()
                .rounded(px(4.0))
                .hover(|style| style.bg(light().surface.hover))
                .on_click(cx.listener(move |view, _event, window, cx| {
                    view.on_activity_open_subagent(&agent_id, window, cx);
                }))
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .h(px(ACTIVITY_SUBAGENT_ROW_HEIGHT))
                .child(
                    // flex_row + flex_1 + min_w_0 同层（确定 flex-basis
                    // 躲过 MinContent 测量趟），truncate div 自身不加
                    // min_w_0——见 AGENTS.md「flex_col 链路 min_w_0 截断
                    // 投毒」。
                    div().flex_row().flex_1().min_w_0().child(
                        div().truncate().child(
                            Label::new(agent.title.clone())
                                .size(font::XS)
                                .color(light().text.primary),
                        ),
                    ),
                );
            // 名称后跟生效模型：一眼可辨该代理用哪个模型（不截断、XS 三级色，
            // 与强度 / 状态同族元信息）。
            row = row.child(
                Label::new(agent.model_id.clone())
                    .size(font::XS)
                    .color(light().text.tertiary),
            );
            if let Some(effort) = &agent.effort {
                row = row.child(
                    Label::new(effort.clone())
                        .size(font::XS)
                        .color(light().text.tertiary),
                );
            }
            row = row.child(
                Label::new(status)
                    .size(font::XS)
                    .color(light().text.secondary),
            );
            list = list.child(row);
        }
        card.child(list).into_any_element()
    }
}

/// 子代理卡：单行高与浮层同时可见行数（超出滚动）。
pub(super) const ACTIVITY_SUBAGENT_ROW_HEIGHT: f32 = 20.0;
const ACTIVITY_SUBAGENT_VISIBLE_ROWS: usize = 5;

/// 子代理状态 → 本地显示名（未知 wire 状态保守显示为破折号）。
pub(super) fn subagent_status_label(status: &str) -> &'static str {
    match status {
        "running" => t("subagents.status.running"),
        "waiting" => t("subagents.status.waiting"),
        "completed" => t("subagents.status.completed"),
        "failed" => t("subagents.status.failed"),
        "cancelled" => t("subagents.status.cancelled"),
        _ => "—",
    }
}

/// 数据会话与查看会话均为 Some 且不同 → Some(数据会话 id)；否则 None。
fn session_mismatch<'a>(data: Option<&'a str>, active: Option<&str>) -> Option<&'a str> {
    let data = data?;
    let active = active?;
    (data != active).then_some(data)
}

const DIFF_HORIZONTAL_STEP: f32 = 120.0;

fn diff_longest_line(file: &DiffFileDetail) -> usize {
    file.hunks
        .iter()
        .flat_map(|hunk| {
            std::iter::once(hunk.header.chars().count())
                .chain(hunk.lines.iter().map(|line| line.text.chars().count() + 1))
        })
        .max()
        .unwrap_or_default()
}

/// 任务已打开但 Host 没有 latest session 时，不能说成没有活动会话。
pub(super) fn changes_empty_files_key(data_session: bool, active_session: bool) -> &'static str {
    if data_session {
        "changes.empty"
    } else if active_session {
        "changes.no_latest_result"
    } else {
        "changes.no_active_session"
    }
}

/// 布局完成后 max_offset.width > 0 才算真横向溢出。
pub(super) fn diff_horizontal_overflow(scroll: &ScrollHandle) -> bool {
    f32::from(scroll.max_offset().width) > metrics::SCROLL_EPSILON
}

/// (还能向左, 还能向右)。offset.x 为负，0 是左端。
pub(super) fn diff_horizontal_ends(scroll: &ScrollHandle) -> (bool, bool) {
    diff_horizontal_ends_at(
        f32::from(scroll.offset().x),
        f32::from(scroll.max_offset().width),
    )
}

pub(super) fn diff_horizontal_ends_at(x: f32, max: f32) -> (bool, bool) {
    (
        x < -metrics::SCROLL_EPSILON,
        max > metrics::SCROLL_EPSILON && x > -max + metrics::SCROLL_EPSILON,
    )
}

pub(super) fn next_diff_offset(current: f32, max: f32, direction: f32) -> Option<f32> {
    if max <= metrics::SCROLL_EPSILON {
        return None;
    }
    // direction > 0 向右，offset 变得更负；< 0 向左，回到 0。
    Some((current - direction * DIFF_HORIZONTAL_STEP).clamp(-max, 0.0))
}

/// 占位文案按 i18n key 取主文案与说明（同源；不能按翻译后的串匹配）。
fn changes_placeholder(key: &'static str) -> EmptyState {
    let description = match key {
        "changes.unavailable" => t("changes.unavailable_desc"),
        "changes.loading" => t("changes.loading_desc"),
        "changes.no_active_session" => t("changes.no_active_session_desc"),
        "changes.no_workspace" => t("changes.no_workspace_desc"),
        "changes.no_latest_result" => t("changes.no_latest_result_desc"),
        "changes.empty" => t("changes.empty_desc"),
        "changes.diff_select_file" => t("changes.diff_select_file_desc"),
        "changes.diff_loading" => t("changes.diff_loading_desc"),
        _ => t("common.placeholder_no_details"),
    };
    let mut placeholder = EmptyState::labeled(
        Icon::Changes,
        t(key).to_string(),
        description.to_string(),
        light().text.primary,
    )
    .top_aligned();
    if key == "changes.loading" || key == "changes.diff_loading" {
        placeholder = placeholder.child(loading_skeleton(format!("{key}-skeleton")));
    }
    placeholder
}

/// 失败占位：标题本地化；reason 为 wire 数据，不翻译。
fn changes_placeholder_colored(text: impl Into<String>, color: gpui::Rgba) -> EmptyState {
    EmptyState::labeled(Icon::Changes, t("changes.error_title"), text.into(), color).top_aligned()
}

fn summary_row(label: &str, value: String) -> impl IntoElement {
    div()
        .flex()
        .flex_row()
        .flex_none()
        .items_start()
        .gap_2()
        .child(
            div()
                .w(gpui::rems(
                    metrics::SUMMARY_LABEL_WIDTH / font::BASE_REM_PIXELS,
                ))
                .flex_none()
                .text_color(light().text.secondary)
                .child(label.to_string()),
        )
        .child(div().flex_1().min_w_0().child(value))
}

fn diff_number_gutter(n: Option<u32>, bg: gpui::Rgba) -> impl IntoElement {
    div()
        .w(px(metrics::DIFF_LINE_NUMBER_WIDTH))
        .flex_none()
        .flex()
        .justify_end()
        .px_1()
        .py_1()
        .bg(bg)
        .font_family(font::MONO)
        .text_size(font::BASE)
        .line_height(font::DESCRIPTION_LINE_HEIGHT)
        .text_color(light().diff.gutter_fg)
        .child(format_line_no(n))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::i18n::{self, Language};

    fn ready_state(files: Vec<DiffFileSummary>) -> ChangesPanelState {
        let mut state = ChangesPanelState::default();
        let epoch = state.begin_refresh();
        assert!(state.apply_files(epoch, Some("s-1".into()), files, None));
        state
    }

    #[test]
    fn activity_summary_formats_ready_counts() {
        let state = ready_state(vec![
            DiffFileSummary {
                path: "a.rs".into(),
                status: "modified".into(),
                additions: 3,
                deletions: 1,
                binary: false,
            },
            DiffFileSummary {
                path: "b.rs".into(),
                status: "added".into(),
                additions: 9,
                deletions: 4,
                binary: false,
            },
        ]);
        assert_eq!(state.activity_summary(), "2 files · +12/−5");
    }

    #[test]
    fn activity_summary_uses_singular_file_and_honest_unavailable() {
        let state = ready_state(vec![DiffFileSummary {
            path: "only.rs".into(),
            status: "modified".into(),
            additions: 2,
            deletions: 0,
            binary: false,
        }]);
        assert_eq!(state.activity_summary(), "1 file · +2/−0");
        assert!(state.has_reviewable_files_for(Some("s-1")));
        assert!(!state.has_reviewable_files_for(Some("s-2")));

        let empty = ready_state(Vec::new());
        assert_eq!(empty.activity_summary(), "0 files · +0/−0");
        assert!(!empty.has_reviewable_files_for(Some("s-1")));

        assert_eq!(
            ChangesPanelState::default().activity_summary(),
            "unavailable"
        );
        let mut fetching = ChangesPanelState::default();
        fetching.begin_refresh();
        assert_eq!(fetching.activity_summary(), "unavailable");
        let mut failed = ChangesPanelState::default();
        failed.mark_failed("boom");
        assert_eq!(failed.activity_summary(), "unavailable");
    }

    #[test]
    fn apply_files_rejects_stale_epoch_and_drops_missing_selection() {
        let mut state = ChangesPanelState::default();
        let first = state.begin_refresh();
        let second = state.begin_refresh();
        assert!(!state.apply_files(first, Some("s-1".into()), Vec::new(), None));
        assert!(state.apply_files(
            second,
            Some("s-1".into()),
            vec![DiffFileSummary {
                path: "a.rs".into(),
                status: "modified".into(),
                additions: 1,
                deletions: 0,
                binary: false
            }],
            None
        ));

        let epoch = state.begin_diff_fetch("a.rs");
        assert!(state.apply_diff(
            epoch,
            "a.rs",
            Some("s-1".into()),
            Some(DiffFileDetail {
                path: "a.rs".into(),
                previous_path: None,
                status: "modified".into(),
                binary: false,
                additions: 1,
                deletions: 0,
                hunks: Vec::new(),
            })
        ));
        // 新清单里选中路径消失：清空选中与 diff。
        let refresh = state.begin_refresh();
        assert!(state.apply_files(refresh, Some("s-1".into()), Vec::new(), None));
        assert_eq!(state.selected, None);
        assert_eq!(state.diff, DiffFetch::Idle);
    }

    #[test]
    fn apply_diff_rejects_stale_epoch_or_mismatched_selection() {
        let mut state = ChangesPanelState::default();
        state.session_id = Some("s-1".into());
        let epoch = state.begin_diff_fetch("a.rs");
        let detail = || DiffFileDetail {
            path: "a.rs".into(),
            previous_path: None,
            status: "modified".into(),
            binary: false,
            additions: 1,
            deletions: 0,
            hunks: Vec::new(),
        };
        assert!(!state.apply_diff(epoch + 1, "a.rs", Some("s-1".into()), Some(detail())));
        assert!(!state.apply_diff(epoch, "b.rs", Some("s-1".into()), Some(detail())));
        assert!(state.apply_diff(epoch, "a.rs", Some("s-2".into()), Some(detail())));
        assert_eq!(
            state.diff,
            DiffFetch::Failed("diff scope changed; refresh Changes".into())
        );
        let epoch = state.begin_diff_fetch("a.rs");
        assert!(state.apply_diff(epoch, "a.rs", Some("s-1".into()), None));
        assert_eq!(
            state.diff,
            DiffFetch::Failed("file is no longer part of the diff".into())
        );
    }

    #[test]
    fn session_mismatch_only_flags_different_sessions() {
        // 两侧同为 None / 一侧 None / 两侧相同 → 不标注。
        assert_eq!(session_mismatch(None, None), None);
        assert_eq!(session_mismatch(Some("s-1"), None), None);
        assert_eq!(session_mismatch(None, Some("s-1")), None);
        assert_eq!(session_mismatch(Some("s-1"), Some("s-1")), None);
        // 数据会话（latest 解析结果）与查看会话不同 → 返回数据会话 id。
        assert_eq!(session_mismatch(Some("s-2"), Some("s-1")), Some("s-2"));
    }

    #[test]
    fn empty_files_copy_and_horizontal_browse_follow_host_and_ends() {
        assert_eq!(
            changes_empty_files_key(false, false),
            "changes.no_active_session"
        );
        assert_eq!(
            changes_empty_files_key(false, true),
            "changes.no_latest_result"
        );
        assert_eq!(changes_empty_files_key(true, true), "changes.empty");
        let previous = i18n::language();
        i18n::set_language(Language::English);
        assert_eq!(
            t("changes.no_latest_result"),
            "No latest task changes from the Host."
        );
        assert_eq!(t("changes.scroll_left"), "Scroll diff left");
        assert_eq!(t("changes.scroll_right"), "Scroll diff right");
        i18n::set_language(Language::Chinese);
        assert_eq!(
            t("changes.no_latest_result"),
            "Host 没有返回最近任务的变更。"
        );
        i18n::set_language(previous);

        let long = DiffFileDetail {
            path: "a.rs".into(),
            previous_path: None,
            status: "modified".into(),
            binary: false,
            additions: 1,
            deletions: 0,
            hunks: vec![crate::controller::DiffHunkDetail {
                header: "@@ -1 +1 @@".into(),
                lines: vec![DiffLineDetail {
                    kind: DiffLineKind::Addition,
                    text: "x".repeat(80),
                }],
            }],
        };
        let mut state = ChangesPanelState::default();
        state.diff = DiffFetch::Ready(long);
        assert!(state.diff_needs_horizontal_browse_at(font::BASE_REM_PIXELS));
        if let DiffFetch::Ready(file) = &mut state.diff {
            file.hunks[0].lines[0].text = "short".into();
        }
        assert!(!state.diff_needs_horizontal_browse_at(font::BASE_REM_PIXELS));
        if let DiffFetch::Ready(file) = &mut state.diff {
            file.binary = true;
            file.hunks[0].lines[0].text = "x".repeat(80);
        }
        assert!(!state.diff_needs_horizontal_browse_at(font::BASE_REM_PIXELS));

        assert_eq!(diff_horizontal_ends_at(0.0, 0.0), (false, false));
        assert_eq!(diff_horizontal_ends_at(0.0, 200.0), (false, true));
        assert_eq!(diff_horizontal_ends_at(-120.0, 200.0), (true, true));
        assert_eq!(diff_horizontal_ends_at(-200.0, 200.0), (true, false));
        assert_eq!(next_diff_offset(0.0, 0.0, 1.0), None);
        assert_eq!(next_diff_offset(0.0, 200.0, 1.0), Some(-120.0));
        assert_eq!(next_diff_offset(-120.0, 200.0, -1.0), Some(0.0));
        assert_eq!(next_diff_offset(-160.0, 200.0, 1.0), Some(-200.0));
    }

    #[test]
    fn disconnect_keeps_ready_changes_stale_and_invalidates_old_responses() {
        let mut state = ready_state(vec![DiffFileSummary {
            path: "a.rs".into(),
            status: "modified".into(),
            additions: 1,
            deletions: 0,
            binary: false,
        }]);
        let old_epoch = state.epoch;
        state.mark_stale("connection lost");
        assert_eq!(state.fetch, ChangesFetch::Ready);
        assert_eq!(state.files.len(), 1);
        assert_eq!(state.activity_summary(), "stale");
        assert!(!state.mark_failed_for_epoch(old_epoch, "late failure"));
    }

    #[test]
    fn hunk_line_numbers_advance_from_header_and_fail_closed() {
        let lines = vec![
            DiffLineDetail {
                kind: DiffLineKind::Context,
                text: "fn a() {".into(),
            },
            DiffLineDetail {
                kind: DiffLineKind::Deletion,
                text: "    old".into(),
            },
            DiffLineDetail {
                kind: DiffLineKind::Addition,
                text: "    new".into(),
            },
            DiffLineDetail {
                kind: DiffLineKind::Context,
                text: "}".into(),
            },
        ];
        assert_eq!(
            diff_hunk_line_numbers("@@ -10,3 +12,4 @@ fn a", &lines),
            vec![
                DiffLineNumbers {
                    left: Some(10),
                    right: Some(12)
                },
                DiffLineNumbers {
                    left: Some(11),
                    right: None
                },
                DiffLineNumbers {
                    left: None,
                    right: Some(13)
                },
                DiffLineNumbers {
                    left: Some(12),
                    right: Some(14)
                },
            ]
        );
        let second = vec![DiffLineDetail {
            kind: DiffLineKind::Context,
            text: "keep".into(),
        }];
        assert_eq!(
            diff_hunk_line_numbers("@@ -40 +41 @@", &second),
            vec![DiffLineNumbers {
                left: Some(40),
                right: Some(41)
            }]
        );
        let malformed = vec![DiffLineDetail {
            kind: DiffLineKind::Addition,
            text: "no numbers".into(),
        }];
        assert_eq!(
            diff_hunk_line_numbers("@@ garbage @@", &malformed),
            vec![DiffLineNumbers {
                left: None,
                right: None
            }]
        );
        assert_eq!(
            diff_hunk_line_numbers("not a hunk", &malformed),
            vec![DiffLineNumbers {
                left: None,
                right: None
            }]
        );
        assert_eq!(metrics::CHANGES_FILE_ROW_HEIGHT, 32.0);
        assert_ne!(light().diff.addition_bg, light().semantic.success_bg);
        assert_ne!(light().diff.deletion_bg, light().semantic.danger_bg);
        assert_eq!(changes_status_chip("modified").0, "M");
        assert_eq!(changes_status_chip("added").0, "A");
        assert_eq!(changes_status_chip("deleted").0, "D");
        assert_eq!(changes_status_chip("R").0, "R");
        assert_eq!(changes_status_chip("?").0, "?");
        assert_eq!(changes_status_chip("untracked").0, "U");
        assert!(ready_state(vec![DiffFileSummary {
            path: "a.rs".into(),
            status: "modified".into(),
            additions: 1,
            deletions: 0,
            binary: false,
        }])
        .has_reviewable_files_for(Some("s-1")));
    }
}
