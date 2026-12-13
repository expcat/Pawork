//! Resources 页：Run 的实际资源 / 请求证据 + MCP 配置候选。
//! MCP name / transport / state / tools 数 / last_error 来自 Host 响应；
//! Run 证据只来自持久诊断与 Timeline，不从配置或 active_run_id 推断。

use std::collections::{HashMap, HashSet};

use gpui::{
    div, prelude::*, px, Context, FocusHandle, ListOffset, ScrollHandle, SharedString, Window,
};

use crate::controller::McpServerEntry;
use crate::projection::{DesktopProjection, TimelineEntryKind, TimelineRow};
use crate::ui::components::button::{Button, ButtonPadding, ButtonVariant};
use crate::ui::components::empty_state::{stale_notice, EmptyState};
use crate::ui::components::icon::{icon_sized, Icon};
use crate::ui::components::label::Label;
use crate::ui::components::skeleton::loading_skeleton;
use crate::ui::i18n::t;
use crate::ui::settings::settings_mcp_state_label;
use crate::ui::theme::{font, light, metrics};

use super::AppView;

/// MCP 清单拉取状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ResourcesFetch {
    Idle,
    Fetching,
    Ready,
    Failed(String),
}

pub(super) struct ResourcesPanelState {
    epoch: u64,
    pub fetch: ResourcesFetch,
    pub servers: Vec<McpServerEntry>,
    pub stale_reason: Option<String>,
    /// 至少成功拉取过一次（SET-6c：Settings「工具与 MCP」页导航 gate，
    /// 语义与 settings_general / settings_permissions 的 available 一致）。
    pub available: bool,
    /// SET-6c：mcp_test / mcp_server_remove 失败文案（Settings 页可见；
    /// 工作台 StatusBar 右栏仍走 status_hint）。成功回执才清除。
    pub action_error: Option<String>,
    pub scroll: ScrollHandle,
    pub layouts: HashMap<String, ScrollHandle>,
    pub details_open: HashSet<String>,
    pub details_focus: HashMap<String, FocusHandle>,
    pub run_focus: HashMap<String, FocusHandle>,
}

impl Default for ResourcesPanelState {
    fn default() -> Self {
        Self {
            epoch: 0,
            fetch: ResourcesFetch::Idle,
            servers: Vec::new(),
            stale_reason: None,
            available: false,
            action_error: None,
            scroll: ScrollHandle::new(),
            layouts: HashMap::new(),
            details_open: HashSet::new(),
            details_focus: HashMap::new(),
            run_focus: HashMap::new(),
        }
    }
}

impl ResourcesPanelState {
    pub(super) fn begin_refresh(&mut self) -> u64 {
        self.epoch += 1;
        self.fetch = ResourcesFetch::Fetching;
        self.stale_reason = None;
        self.epoch
    }

    pub(super) fn mark_failed(&mut self, reason: &str) {
        self.fetch = ResourcesFetch::Failed(reason.into());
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
        if self.fetch == ResourcesFetch::Fetching {
            self.fetch = if self.servers.is_empty() {
                ResourcesFetch::Idle
            } else {
                ResourcesFetch::Ready
            };
        }
        self.stale_reason = Some(reason.into());
    }

    pub(super) fn apply_servers(&mut self, epoch: u64, servers: Vec<McpServerEntry>) -> bool {
        if epoch != self.epoch {
            return false;
        }
        self.servers = servers;
        self.fetch = ResourcesFetch::Ready;
        self.stale_reason = None;
        self.available = true;
        true
    }

    /// mcp_test / mcp_server_remove 的 Data 回执（SET-6c / ADR-049）：回执
    /// 即 Host 权威写后状态。bump epoch 使在途 mcp_list 失效，避免 Refresh
    /// 迟到响应覆盖写后清单；成功回执清除 action_error。
    pub(super) fn apply_authoritative_servers(&mut self, servers: Vec<McpServerEntry>) {
        self.epoch += 1;
        self.servers = servers;
        self.fetch = ResourcesFetch::Ready;
        self.stale_reason = None;
        self.available = true;
        self.action_error = None;
    }
}

/// MCP server 清单行头（name + 本地化状态）。
pub(super) fn mcp_server_name_row(server: &McpServerEntry) -> gpui::Div {
    div()
        .flex()
        .flex_row()
        .items_baseline()
        .justify_between()
        .gap_2()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(font::BASE)
                .line_height(font::CONTROL_LINE_HEIGHT)
                .text_color(light().text.primary)
                .child(server.name.clone()),
        )
        .child(
            Label::new(settings_mcp_state_label(&server.state))
                .size(font::XS)
                .color(if server.state == "failed" {
                    light().semantic.danger_text
                } else {
                    light().text.secondary
                }),
        )
}

/// MCP server 清单行 meta 文案（transport · tools 数）；错误独立换行显示。
pub(super) fn mcp_server_meta_text(server: &McpServerEntry) -> String {
    format!(
        "{} · {}",
        server.transport,
        t("resources.tool_count").replace("{}", &server.tool_count.to_string())
    )
}

pub(super) fn resources_server_id(name: &str) -> String {
    super::accessibility::dynamic_identifier("mcp-server", name)
}

pub(super) fn resources_reveal_run_id(run_id: &str) -> String {
    super::accessibility::dynamic_identifier("resources-reveal-run", run_id)
}

pub(super) fn resources_run_section_id(run_id: &str) -> String {
    super::accessibility::dynamic_identifier("resources-run", run_id)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct RunEvidenceView {
    pub run_id: String,
    pub goal_id: Option<String>,
    pub injected: Vec<String>,
    pub explicit: Vec<String>,
    pub tools: Option<Vec<String>>,
    pub request_estimate: Option<u64>,
    pub statuses: Vec<String>,
}

impl RunEvidenceView {
    pub fn title(&self) -> String {
        match &self.goal_id {
            Some(goal_id) => format!("Run {} · Goal {goal_id}", self.run_id),
            None => format!("Run {}", self.run_id),
        }
    }

    pub fn sections(&self) -> Vec<(String, String)> {
        let mut sections = Vec::new();
        if !self.injected.is_empty() {
            sections.push((t("resources.injected").into(), self.injected.join("\n")));
        }
        if !self.explicit.is_empty() {
            sections.push((
                t("resources.explicit_files").into(),
                self.explicit.join("\n"),
            ));
        }
        if let Some(tools) = &self.tools {
            sections.push((
                t("resources.request_tools").into(),
                if tools.is_empty() {
                    t("resources.no_tools").into()
                } else {
                    tools.join(" · ")
                },
            ));
        }
        if let Some(estimate) = self.request_estimate {
            sections.push((
                t("resources.request_estimate").into(),
                t("resources.estimate_tokens").replace("{}", &estimate.to_string()),
            ));
        }
        if !self.statuses.is_empty() {
            sections.push((
                t("resources.context_status").into(),
                self.statuses.join("\n"),
            ));
        }
        sections
    }
}

fn push_unique(lines: &mut Vec<String>, line: String) {
    if !lines.contains(&line) {
        lines.push(line);
    }
}

fn resource_status_label(status: &str) -> String {
    match status {
        "complete" => t("resources.status_complete").into(),
        "truncated" => t("resources.status_truncated").into(),
        "attached" => t("resources.status_attached").into(),
        "omitted" => t("resources.status_omitted").into(),
        _ => status.into(),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct RunTimelineTarget {
    pub row_index: usize,
    pub group_key: Option<String>,
    pub result_key: Option<String>,
}

/// Locate evidence inside the existing Timeline rows. A command result is the
/// most useful acceptance anchor; other tool results and the Run summary are
/// fallbacks. Nothing is associated through the currently active Run.
pub(super) fn run_timeline_target(
    projection: &DesktopProjection,
    run_id: &str,
) -> Option<RunTimelineTarget> {
    run_timeline_target_in_rows(&projection.timeline_rows(), projection, run_id)
}

/// `rows` 必须来自同一次 `timeline_rows()`。点击与 Resources AX 仍走上面的
/// 包装；渲染路径把这一份行传进来，避免每个 Run 再分组并分配一整份。
fn run_timeline_target_in_rows(
    rows: &[TimelineRow],
    projection: &DesktopProjection,
    run_id: &str,
) -> Option<RunTimelineTarget> {
    let mut tool_fallback = None;
    let mut row_fallback = None;
    for (row_index, row) in rows.iter().enumerate() {
        let group = match row {
            TimelineRow::ToolGroup { entry_indices }
            | TimelineRow::RunSummary {
                group: Some(entry_indices),
                ..
            } => Some(entry_indices),
            _ => None,
        };
        if let Some(entry_indices) = group {
            let group_key = super::timeline::tool_group_key(entry_indices, &projection.timeline)
                .map(str::to_string);
            for &entry_index in entry_indices {
                let entry = &projection.timeline[entry_index];
                if entry.run_id.as_deref() != Some(run_id) {
                    continue;
                }
                let TimelineEntryKind::ToolCall { name, .. } = &entry.kind else {
                    continue;
                };
                let target = RunTimelineTarget {
                    row_index,
                    group_key: group_key.clone(),
                    result_key: Some(super::timeline_entry::tool_result_expand_key(
                        &entry.event_id,
                    )),
                };
                if name == "run_command" {
                    return Some(target);
                }
                if tool_fallback.is_none() {
                    tool_fallback = Some(target);
                }
            }
        }
        if row_fallback.is_none() {
            let entry_index = match row {
                TimelineRow::RunSummary { terminal, .. } => Some(*terminal),
                TimelineRow::Message { entry_index }
                | TimelineRow::Thinking { entry_index }
                | TimelineRow::Error { entry_index }
                | TimelineRow::RunPhase { entry_index } => Some(*entry_index),
                _ => None,
            };
            if entry_index
                .is_some_and(|index| projection.timeline[index].run_id.as_deref() == Some(run_id))
            {
                row_fallback = Some(RunTimelineTarget {
                    row_index,
                    group_key: None,
                    result_key: None,
                });
            }
        }
    }
    tool_fallback.or(row_fallback)
}

pub(super) fn run_evidence_view(projection: &DesktopProjection, run_id: &str) -> RunEvidenceView {
    let mut view = RunEvidenceView {
        run_id: run_id.into(),
        goal_id: None,
        injected: Vec::new(),
        explicit: Vec::new(),
        tools: None,
        request_estimate: None,
        statuses: Vec::new(),
    };
    for diagnostic in projection
        .run_diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.run_id.as_deref() == Some(run_id))
    {
        let details = &diagnostic.details;
        match diagnostic.code.as_str() {
            "goal.run_started" => {
                view.goal_id = details["goal_id"].as_str().map(str::to_string);
            }
            "resources.injected" => {
                for layer in details["layers"].as_array().into_iter().flatten() {
                    let kind = layer["kind"].as_str().unwrap_or("resource");
                    let id = layer["resource_id"].as_str().unwrap_or("unknown");
                    let bytes = layer["byte_len"].as_u64();
                    push_unique(
                        &mut view.injected,
                        match bytes {
                            Some(bytes) => format!("{kind} · {id} · {bytes} B"),
                            None => format!("{kind} · {id}"),
                        },
                    );
                }
            }
            "resources.explicit_files" => {
                for file in details["files"].as_array().into_iter().flatten() {
                    let kind = file["kind"].as_str().unwrap_or("file");
                    let id = file["resource_id"].as_str().unwrap_or("unknown");
                    let status =
                        resource_status_label(file["status"].as_str().unwrap_or("unknown"));
                    push_unique(&mut view.explicit, format!("{kind} · {id} · {status}"));
                }
            }
            "context.request_budget" => {
                view.tools = Some(
                    details["tool_names"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|name| name.as_str().map(str::to_string))
                        .collect(),
                );
                view.request_estimate = details["estimated_input_tokens"].as_u64();
            }
            "context.compaction_summary" => {
                let status = details["status"].as_str().unwrap_or("unknown");
                let reason = details["fallback_reason"].as_str();
                let mut line = format!(
                    "{} · {status}{}",
                    t("resources.compaction"),
                    reason
                        .map(|reason| format!(" ({reason})"))
                        .unwrap_or_default()
                );
                if details["input_preview_truncated"].as_bool() == Some(true) {
                    line.push_str(&format!(" · {}", t("resources.input_truncated")));
                }
                if details["summary_truncated"].as_bool() == Some(true) {
                    line.push_str(&format!(" · {}", t("resources.summary_truncated")));
                }
                view.statuses.push(line);
            }
            "context_hard_truncated" => {
                let dropped = details["dropped_messages"].as_u64().unwrap_or(0);
                let estimate = details["estimated_input_tokens"].as_u64();
                let max = details["max_input_tokens"].as_u64();
                let mut line = t("resources.hard_truncated").replace("{}", &dropped.to_string());
                if let (Some(estimate), Some(max)) = (estimate, max) {
                    line.push_str(&format!(" · {estimate} / {max}"));
                }
                if details["over_budget"].as_bool() == Some(true) {
                    line.push_str(&format!(" · {}", t("resources.over_budget")));
                }
                view.statuses.push(line);
            }
            "context.observation_images_trimmed" => {
                let images = details["trimmed_images"].as_u64().unwrap_or(0);
                let bytes = details["trimmed_bytes"].as_u64().unwrap_or(0);
                view.statuses.push(
                    t("resources.images_trimmed")
                        .replacen("{}", &images.to_string(), 1)
                        .replacen("{}", &bytes.to_string(), 1),
                );
            }
            "checkpoint.snapshot_failed" => {
                view.statuses.push(t("resources.checkpoint_failed").into());
            }
            _ => {}
        }
    }
    view
}

impl AppView {
    pub(super) fn resources_can_refresh(&self) -> bool {
        matches!(
            self.projection.connection,
            crate::projection::ConnectionState::Connected { .. }
        ) && self.resources.fetch != ResourcesFetch::Fetching
    }

    pub(super) fn activate_resources_refresh(&mut self, cx: &mut Context<Self>) {
        if self.resources_can_refresh() {
            self.refresh_resources(cx);
        }
    }

    pub(super) fn toggle_resources_details(&mut self, id: &str, cx: &mut Context<Self>) {
        if !self.resources.details_open.remove(id) {
            self.resources.details_open.insert(id.into());
        }
        cx.notify();
    }

    fn resources_error_element(
        &mut self,
        id: String,
        summary: &'static str,
        reason: String,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let expanded = self.resources.details_open.contains(&id);
        let focus = self
            .resources
            .details_focus
            .entry(id.clone())
            .or_insert_with(|| cx.focus_handle().tab_stop(true))
            .clone();
        let layout = self
            .resources
            .layouts
            .entry(id.clone())
            .or_default()
            .clone();
        let click = id.clone();
        div()
            .flex()
            .flex_col()
            .gap_1()
            .text_size(font::DESCRIPTION)
            .line_height(font::DESCRIPTION_LINE_HEIGHT)
            .child(
                div()
                    .text_color(light().semantic.danger_text)
                    .child(t(summary)),
            )
            .child(
                div()
                    .id(SharedString::from(format!("{id}-layout")))
                    .flex_none()
                    .track_scroll(&layout)
                    .child(
                        Button::new(SharedString::from(id.clone()))
                            .variant(ButtonVariant::Ghost)
                            .label(t(if expanded {
                                "resources.hide_details"
                            } else {
                                "resources.details"
                            }))
                            .track_focus(&focus)
                            .on_click(cx.listener(move |view, event, _, cx| {
                                if !view.consume_button_key_click(&click, event) {
                                    view.toggle_resources_details(&click, cx);
                                }
                            }))
                            .on_activate(cx.listener(move |view, _, _, cx| {
                                if view.open_menu.is_none() {
                                    view.note_button_key_activate(&id);
                                    view.toggle_resources_details(&id, cx);
                                    cx.stop_propagation();
                                }
                            })),
                    ),
            )
            .when(expanded, |body| {
                body.child(
                    div()
                        .whitespace_normal()
                        .text_color(light().text.secondary)
                        .child(reason),
                )
            })
    }

    pub(super) fn activate_resources_run(
        &mut self,
        run_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = run_timeline_target(&self.projection, run_id) else {
            return;
        };
        if let Some(group_key) = target.group_key {
            self.expanded_timeline_details.insert(group_key);
        }
        if let Some(result_key) = target.result_key {
            self.expanded_timeline_details.insert(result_key);
        }
        self.timeline_following = false;
        self.timeline_navigation.reading = true;
        if self.inspector_open {
            self.on_toggle_inspector(window, cx);
        }
        self.timeline_changed();
        self.timeline_list.scroll_to(ListOffset {
            item_ix: target.row_index,
            offset_in_item: px(0.0),
        });
        cx.notify();
    }

    fn run_evidence_element(
        &mut self,
        evidence: &RunEvidenceView,
        reveal_enabled: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let section_id = resources_run_section_id(&evidence.run_id);
        let reveal_id = resources_reveal_run_id(&evidence.run_id);
        let focus = self
            .resources
            .run_focus
            .entry(reveal_id.clone())
            .or_insert_with(|| cx.focus_handle().tab_stop(true))
            .clone();
        let click_id = reveal_id.clone();
        let click_run = evidence.run_id.clone();
        let activate_id = reveal_id.clone();
        let activate_run = evidence.run_id.clone();
        let mut section = div()
            .id(SharedString::from(section_id.clone()))
            .track_scroll(&self.resources.layouts[&section_id])
            .flex()
            .flex_col()
            .flex_none()
            .gap_2()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(light().border.subtle)
            .child(
                Label::new(evidence.title())
                    .size(font::BODY)
                    .line_height(font::SECTION_LINE_HEIGHT)
                    .color(light().text.primary),
            );
        for (label, value) in evidence.sections() {
            section = section.child(
                div()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .gap_1()
                    .child(
                        Label::new(label)
                            .size(font::META)
                            .color(light().text.tertiary),
                    )
                    .child(
                        div()
                            .whitespace_normal()
                            .text_size(font::DESCRIPTION)
                            .line_height(font::DESCRIPTION_LINE_HEIGHT)
                            .text_color(light().text.secondary)
                            .child(value),
                    ),
            );
        }
        section.child(
            div()
                .id(SharedString::from(format!("{reveal_id}-layout")))
                .flex_none()
                .track_scroll(&self.resources.layouts[&reveal_id])
                .child(
                    Button::new(SharedString::from(reveal_id))
                        .variant(ButtonVariant::Ghost)
                        .label(t("resources.reveal_run"))
                        .tooltip(t("resources.reveal_run_hint"))
                        .track_focus(&focus)
                        .disabled(!reveal_enabled)
                        .on_click(cx.listener(move |view, event, window, cx| {
                            if !view.consume_button_key_click(&click_id, event) {
                                view.activate_resources_run(&click_run, window, cx);
                            }
                        }))
                        .on_activate(cx.listener(move |view, _, window, cx| {
                            if view.open_menu.is_none() {
                                view.note_button_key_activate(&activate_id);
                                view.activate_resources_run(&activate_run, window, cx);
                                cx.stop_propagation();
                            }
                        })),
                ),
        )
    }

    pub(super) fn resources_element(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let servers = self.resources.servers.clone();
        // 没有证据 Run 时不走时间线。有多个 Run 时只分组一次，定位规则与
        // 逐次 `run_timeline_target` 相同。
        let run_ids = self.projection.evidence_run_ids();
        let timeline_rows: Vec<TimelineRow> = if run_ids.is_empty() {
            Vec::new()
        } else {
            self.projection.timeline_rows()
        };
        let evidence = run_ids
            .into_iter()
            .map(|run_id| {
                let reveal_enabled =
                    run_timeline_target_in_rows(&timeline_rows, &self.projection, &run_id)
                        .is_some();
                (run_evidence_view(&self.projection, &run_id), reveal_enabled)
            })
            .collect::<Vec<_>>();
        let failure = match &self.resources.fetch {
            ResourcesFetch::Failed(reason) => Some(reason.clone()),
            _ => None,
        };
        let mut ids = vec!["resources-refresh".to_string()];
        if failure.is_some() {
            ids.push("resources-query-error-details".into());
        }
        for server in &servers {
            let id = resources_server_id(&server.name);
            ids.push(id.clone());
            if server.last_error.is_some() {
                ids.push(format!("resources-error-details-{id}"));
            }
        }
        for (view, _) in &evidence {
            ids.push(resources_run_section_id(&view.run_id));
            ids.push(resources_reveal_run_id(&view.run_id));
        }
        self.resources.layouts.retain(|id, _| ids.contains(id));
        self.resources
            .details_focus
            .retain(|id, _| ids.contains(id));
        self.resources.details_open.retain(|id| ids.contains(id));
        self.resources.run_focus.retain(|id, _| ids.contains(id));
        for id in ids {
            self.resources.layouts.entry(id).or_default();
        }
        let header = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px_2()
            .py_1()
            .flex_none()
            .border_b_1()
            .border_color(light().border.subtle)
            .child(
                Label::new(t("resources.title"))
                    .size(font::BODY)
                    .line_height(font::SECTION_LINE_HEIGHT)
                    .color(light().text.primary),
            )
            .child(div().flex_1())
            .child(
                div()
                    .id("resources-refresh-layout")
                    .flex_none()
                    .track_scroll(&self.resources.layouts["resources-refresh"])
                    .child(
                        Button::new("resources-refresh")
                            .variant(ButtonVariant::Ghost)
                            .padding(ButtonPadding::Horizontal(metrics::PADDING_SM))
                            .text_color(light().text.secondary)
                            .child(icon_sized(Icon::Refresh, px(metrics::ICON_SM)))
                            .tooltip(t("resources.tooltip_refresh"))
                            .track_focus(&self.resources_refresh_focus)
                            .disabled(!self.resources_can_refresh())
                            .on_click(cx.listener(|view, event, _, cx| {
                                if !view.consume_button_key_click("resources-refresh", event) {
                                    view.activate_resources_refresh(cx);
                                }
                            }))
                            .on_activate(cx.listener(|view, _, _, cx| {
                                if view.open_menu.is_none() {
                                    view.note_button_key_activate("resources-refresh");
                                    view.activate_resources_refresh(cx);
                                    cx.stop_propagation();
                                }
                            })),
                    ),
            );
        let mut list = div()
            .id("mcp-server-list")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .track_scroll(&self.resources.scroll)
            .overflow_y_scroll();
        for (view, reveal_enabled) in &evidence {
            list = list.child(self.run_evidence_element(view, *reveal_enabled, cx));
        }
        list = list.child(
            div()
                .flex()
                .flex_col()
                .flex_none()
                .gap_1()
                .px_3()
                .py_2()
                .child(
                    Label::new(t("resources.mcp_title"))
                        .size(font::BODY)
                        .line_height(font::SECTION_LINE_HEIGHT)
                        .color(light().text.primary),
                )
                .child(
                    div()
                        .whitespace_normal()
                        .text_size(font::META)
                        .line_height(font::META_LINE_HEIGHT)
                        .text_color(light().text.tertiary)
                        .child(t("resources.mcp_candidates")),
                ),
        );
        if let Some(reason) = failure {
            list = list.child(div().p_3().flex_none().child(self.resources_error_element(
                "resources-query-error-details".into(),
                "resources.query_error",
                reason,
                cx,
            )));
            if !servers.is_empty() {
                list = list.child(stale_notice(t("resources.retained")));
            }
        } else if servers.is_empty() {
            list = list.child(resources_placeholder(match self.resources.fetch {
                ResourcesFetch::Idle => "resources.unavailable",
                ResourcesFetch::Fetching => "resources.loading",
                _ => "resources.empty",
            }));
        }
        for server in &servers {
            let id = resources_server_id(&server.name);
            let mut row = div()
                .id(SharedString::from(format!("{id}-layout")))
                .track_scroll(&self.resources.layouts[&id])
                .flex_none()
                .px_3()
                .py_2()
                .child(mcp_server_name_row(server))
                .child(
                    div()
                        .whitespace_normal()
                        .text_size(font::META)
                        .line_height(font::META_LINE_HEIGHT)
                        .text_color(light().text.tertiary)
                        .child(mcp_server_meta_text(server)),
                );
            if let Some(error) = &server.last_error {
                row = row.child(self.resources_error_element(
                    format!("resources-error-details-{id}"),
                    "resources.server_error",
                    error.clone(),
                    cx,
                ));
            }
            list = list.child(row);
        }
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(header)
            .when_some(self.resources.stale_reason.clone(), |body, reason| {
                body.child(stale_notice(reason))
            })
            .child(list)
    }
}

/// 占位文案按 i18n key 取主文案与说明（同源；不能按翻译后的串匹配）。
fn resources_placeholder(key: &'static str) -> EmptyState {
    let description = match key {
        "resources.unavailable" => t("resources.unavailable_desc"),
        "resources.loading" => t("resources.loading_desc"),
        "resources.empty" => t("resources.empty_desc"),
        _ => t("common.placeholder_no_details"),
    };
    let mut placeholder = EmptyState::labeled(
        Icon::Resources,
        t(key).to_string(),
        description.to_string(),
        light().text.primary,
    )
    .top_aligned();
    if key == "resources.loading" {
        placeholder = placeholder.child(loading_skeleton("resources.loading-skeleton"));
    }
    placeholder
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resources_state_defaults_to_idle_and_rejects_stale_epochs() {
        let mut state = ResourcesPanelState::default();
        assert_eq!(state.fetch, ResourcesFetch::Idle);
        let first = state.begin_refresh();
        let second = state.begin_refresh();
        assert!(!state.apply_servers(first, Vec::new()));
        assert!(state.apply_servers(
            second,
            vec![McpServerEntry {
                name: "fetch".into(),
                transport: "stdio".into(),
                state: "ready".into(),
                tool_count: 2,
                last_error: None,
            }]
        ));
        assert_eq!(state.fetch, ResourcesFetch::Ready);
        assert_eq!(state.servers.len(), 1);
    }

    #[test]
    fn disconnect_keeps_ready_resources_stale_and_invalidates_old_responses() {
        let mut state = ResourcesPanelState::default();
        let epoch = state.begin_refresh();
        assert!(state.apply_servers(
            epoch,
            vec![McpServerEntry {
                name: "fetch".into(),
                transport: "stdio".into(),
                state: "ready".into(),
                tool_count: 2,
                last_error: None,
            }]
        ));
        state.mark_stale("connection lost");
        assert_eq!(state.fetch, ResourcesFetch::Ready);
        assert_eq!(state.servers.len(), 1);
        assert_eq!(state.stale_reason.as_deref(), Some("connection lost"));
        assert!(!state.mark_failed_for_epoch(epoch, "late failure"));
    }

    #[test]
    fn authoritative_receipt_lands_and_marks_page_available() {
        let mut state = ResourcesPanelState::default();
        assert!(!state.available);
        let epoch = state.begin_refresh();
        assert!(state.apply_servers(
            epoch,
            vec![McpServerEntry {
                name: "fetch".into(),
                transport: "stdio".into(),
                state: "ready".into(),
                tool_count: 2,
                last_error: None,
            }]
        ));
        assert!(state.available);
        let inflight = state.begin_refresh();
        state.stale_reason = Some("connection lost".into());
        state.action_error = Some("Could not test MCP server · boom".into());
        // 回执落地、解除 stale、清除 action_error，并 bump epoch 使在途
        // mcp_list 失效。
        state.apply_authoritative_servers(Vec::new());
        assert_eq!(state.fetch, ResourcesFetch::Ready);
        assert!(state.stale_reason.is_none());
        assert!(state.servers.is_empty());
        assert!(state.available);
        assert!(state.action_error.is_none());
        assert!(
            !state.apply_servers(
                inflight,
                vec![McpServerEntry {
                    name: "stale".into(),
                    transport: "stdio".into(),
                    state: "ready".into(),
                    tool_count: 1,
                    last_error: None,
                }]
            ),
            "in-flight mcp_list must not overwrite a later receipt"
        );
        assert!(state.servers.is_empty());
    }
}
