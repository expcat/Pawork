//! Sessions 侧栏（TaskRail）：分组直接切换、范围菜单、项目块与任务列表。
//!
//! GUI2-01：顶部两行（任务 / 新建、scope / 分组），连接状态位于底部 Local 区、日期桶 → 项目头 → 任务行的列表节奏。
//! 项目 / 会话行统一 36px，标题按项目缩进，时间 / 操作覆盖显示并提供完整标题预览。
//! 几何常量与 AX 树共享 theme::metrics。

use gpui::{
    div, linear_color_stop, linear_gradient, point, prelude::*, px, Animation, AnimationExt,
    AnyElement, ClickEvent, Context, Corner, FontWeight, KeyDownEvent, Pixels, Point, Render, Rgba,
    SharedString, Window,
};
use std::time::Duration;

use crate::projection::{
    ConnectionState, DateBucket, SessionLiveStatus, TaskRailDateGroup, TaskRailGrouping,
    TaskRailProjectGroup,
};
use crate::ui::components::button::{Button, ButtonPadding, ButtonVariant};
use crate::ui::components::dropdown::{Dropdown, MenuPanel, MenuRow};
use crate::ui::components::icon::{icon, icon_sized, Icon};
use crate::ui::components::label::Label;
use crate::ui::components::list_row::ListRow;
use crate::ui::components::panel::Panel;
use crate::ui::i18n::t;
use crate::ui::theme::{font, light, metrics};

use super::{
    now_unix_ms, rail_focus_stops, rail_project_key, rail_project_occurrence_key,
    rail_session_archive_focus_key, rail_session_focus_key, rail_session_rename_focus_key,
    shell_layout, AppView, MenuKind, RAIL_TAB_STOP_IDS,
};

enum RailView {
    Timeline(Vec<TaskRailDateGroup>),
    Projects(Vec<TaskRailProjectGroup>),
}

struct RailSessionTooltip {
    title: SharedString,
    project: SharedString,
    activity: SharedString,
}

impl Render for RailSessionTooltip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .w(px(320.0))
            .p(px(metrics::SPACE_3))
            .flex()
            .flex_col()
            .gap(px(metrics::SPACE_2))
            .rounded(px(metrics::INPUT_MENU_RADIUS))
            .bg(light().surface.raised)
            .border_1()
            .border_color(light().border.subtle)
            .shadow_md()
            .text_size(font::BASE)
            .text_color(light().text.primary)
            .child(div().whitespace_normal().child(self.title.clone()))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(metrics::SPACE_2))
                    .text_size(font::BODY_SM)
                    .text_color(light().text.secondary)
                    .child(icon_sized(Icon::Project, px(metrics::ICON_SM)))
                    .child(div().flex_1().truncate().child(self.project.clone()))
                    .child(self.activity.clone()),
            )
    }
}

/// 相对时间（now / Nm / Nh / Nd）：rail 会话行与 Timeline 条目时间共用
/// （R4 Wave A；epoch millis → 可读相对词，不引入 tz 依赖）。
pub(super) fn relative_activity(updated_at_ms: u64, now_ms: u64) -> String {
    let elapsed = now_ms.saturating_sub(updated_at_ms);
    if elapsed < 60_000 {
        "now".into()
    } else if elapsed < 3_600_000 {
        format!("{}m", elapsed / 60_000)
    } else if elapsed < 86_400_000 {
        format!("{}h", elapsed / 3_600_000)
    } else {
        format!("{}d", elapsed / 86_400_000)
    }
}

/// 会话行 live 状态点：仅 Needs input / Running / Blocked 出实心点；空闲不占位。
fn session_status_dot_color(status: SessionLiveStatus) -> Rgba {
    match status {
        SessionLiveStatus::NeedsInput => light().semantic.warning_text,
        SessionLiveStatus::Running => light().accent.primary,
        SessionLiveStatus::Blocked => light().semantic.danger_text,
    }
}

/// 标题截断槽右侧渐隐；颜色与当前行底（panel / raised / hover）同源。
fn title_fade(color: Rgba) -> gpui::Div {
    div()
        .absolute()
        .top_0()
        .right_0()
        .bottom_0()
        .w(px(metrics::RAIL_TITLE_FADE_WIDTH))
        .bg(linear_gradient(
            90.0,
            linear_color_stop(color, 0.0).opacity(0.0),
            linear_color_stop(color, 1.0),
        ))
}

/// 状态圆点（Ø10，量图 10–11）：实心 = 语义色；空心 = 连接行断线槽
///（描边 text.tertiary，不填充）。会话空闲不再调用。
fn status_dot(filled: bool, color: Rgba) -> gpui::Div {
    let size = metrics::RAIL_STATUS_DOT_SIZE;
    let dot = div().w(px(size)).h(px(size)).rounded_full().flex_none();
    if filled {
        dot.bg(color)
    } else {
        dot.border_1().border_color(color)
    }
}

impl AppView {
    fn session_row_focused(&self, session_id: &str, window: &Window) -> bool {
        [
            rail_session_focus_key(session_id),
            rail_session_rename_focus_key(session_id),
            rail_session_archive_focus_key(session_id),
        ]
        .iter()
        .any(|key| {
            self.rail_row_focus
                .get(key)
                .is_some_and(|focus| focus.is_focused(window))
        })
    }

    pub(super) fn session_actions_visible(&self, session_id: &str, window: &Window) -> bool {
        !self
            .session_rename
            .as_ref()
            .is_some_and(|state| state.session_id == session_id)
            && (self.projection.active_session_id.as_deref() == Some(session_id)
                || self.rail_hovered_session.as_deref() == Some(session_id)
                || self.session_row_focused(session_id, window))
    }

    /// rail 宽由 shell_layout::resolve 按窗口带宽与文本缩放给出
    ///（默认 288 / 窄窗 240 / 150% 文本 320）。
    pub(super) fn sidebar_element(
        &mut self,
        rail_width: Pixels,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Panel {
        let can_create = self.can_create_task();
        // 图标表达下一步动作，而不是重复当前模式。
        let grouping_icon = match self.grouping {
            TaskRailGrouping::Timeline => Icon::Grouping,
            TaskRailGrouping::Projects => Icon::Clock,
        };
        let scope_label = self.scope_label();
        let scope_menu_open = matches!(self.open_menu, Some(MenuKind::Scope));
        let now_ms = now_unix_ms();
        let connection_label = self.connection_status_label();

        // P0-2：二态直接切换；36×36 ghost（OPT-D 命中区 ≥36×36、字形 20px），
        // 只显示目标动作图标，不再打开菜单。
        let grouping_tooltip = SharedString::from(self.grouping.toggle_action_label());
        let grouping_focus = self.grouping_focus.clone();
        let grouping_button = Button::new("task-rail-grouping")
            .track_focus(&grouping_focus)
            .variant(ButtonVariant::Ghost)
            .padding(ButtonPadding::None)
            .width(px(metrics::RAIL_ICON_BUTTON_SIZE))
            .height(px(metrics::RAIL_ICON_BUTTON_SIZE))
            .center()
            .radius(metrics::CONTROL_RADIUS)
            .child(icon(grouping_icon))
            .tooltip(grouping_tooltip)
            .on_click(cx.listener(|view, event, window, cx| {
                // Enter / Space 后的同键 keyup 合成 click 在此吞除，避免切两次。
                if view.consume_button_key_click("task-rail-grouping", event) {
                    return;
                }
                view.toggle_grouping(window, cx);
            }))
            .on_activate(cx.listener(|view, _event, window, cx| {
                view.note_button_key_activate("task-rail-grouping");
                view.toggle_grouping(window, cx);
                cx.stop_propagation();
            }));

        // 项目筛选使用轻量文字行，减少列表上方的边框与视觉层级。
        let scope_focus = self.scope_focus.clone();
        let scope_button = Button::new("project-scope")
            .track_focus(&scope_focus)
            .variant(ButtonVariant::Ghost)
            // 与列表行共用 8px 水平内缩，文字垂直居中。
            .padding(ButtonPadding::Horizontal(metrics::RAIL_TASK_PAD_X))
            .height(px(metrics::RAIL_TOP_ROW_HEIGHT))
            .vcenter()
            .radius(metrics::CONTROL_RADIUS)
            .text_size(font::BASE)
            .text_color(light().text.secondary)
            .width(
                rail_width
                    - window.rem_size() * 1.5
                    - px(metrics::RAIL_INNER_PAD * 2.0 + metrics::RAIL_ICON_BUTTON_SIZE + 1.0),
            )
            .max_width(
                rail_width
                    - window.rem_size() * 1.5
                    - px(metrics::RAIL_INNER_PAD * 2.0 + metrics::RAIL_ICON_BUTTON_SIZE + 1.0),
            )
            .child(
                div()
                    .flex()
                    .w_full()
                    .min_w_0()
                    .items_center()
                    .gap(px(metrics::SPACE_2))
                    .child(
                        div().flex_1().min_w_0().child(
                            div()
                                .truncate()
                                .child(t("rail.filter_label").replace("{}", &scope_label)),
                        ),
                    )
                    .child(icon_sized(Icon::ChevronDown, px(metrics::ICON_SM))),
            )
            .on_click(cx.listener(|view, event, window, cx| {
                // 键盘激活（Slice 5 P2b）后的同键 keyup 合成 click 在此吞除。
                if view.consume_button_key_click("project-scope", event) {
                    return;
                }
                let down = Self::click_down_position(event);
                view.on_toggle_scope_menu(down, window, cx);
            }))
            .on_activate(cx.listener(|view, _event, window, cx| {
                // 菜单已开时让位给根节点菜单 Enter 接管（spec §3.3）。
                if view.open_menu.is_some() {
                    // 双路投递第二路 keyup 合成 click 吞除标记重新武装。
                    view.note_button_key_activate("project-scope");
                    return;
                }
                view.note_button_key_activate("project-scope");
                view.on_toggle_scope_menu(None, window, cx);
                cx.stop_propagation();
            }));
        let mut scope = Dropdown::new(scope_button).panel_anchor(
            Corner::TopLeft,
            point(px(0.0), px(metrics::RAIL_TOP_ROW_HEIGHT)),
        );
        if scope_menu_open {
            scope = scope.panel(self.scope_menu_element(cx));
        }

        // F-03 全局 AddTaskButton：36×36 角标、字形 20px（OPT-D）；禁用
        // 原因 tooltip 逻辑不动。
        let add_task_tooltip = if can_create {
            SharedString::from(t("timeline.new_task_tooltip"))
        } else {
            SharedString::from(self.add_task_disabled_reason())
        };
        let add_task_focus = self.add_task_focus.clone();
        let add_task = Button::new("add-task")
            .track_focus(&add_task_focus)
            .variant(ButtonVariant::Ghost)
            .disabled(!can_create)
            .padding(ButtonPadding::None)
            .width(px(metrics::RAIL_ICON_BUTTON_SIZE))
            .height(px(metrics::RAIL_ICON_BUTTON_SIZE))
            .center()
            .radius(metrics::CONTROL_RADIUS)
            .child(icon(Icon::Plus))
            .tooltip(add_task_tooltip)
            .on_click(cx.listener(|view, event, window, cx| {
                // 键盘激活（Slice 5 P2b）后的同键 keyup 合成 click 在此吞除
                // （防 Enter 新建后 keyup 再触发一次重复建稿）。
                if view.consume_button_key_click("add-task", event) {
                    return;
                }
                view.on_new_session(window, cx);
            }))
            .on_activate(cx.listener(|view, _event, window, cx| {
                // 菜单已开时让位给根节点菜单 Enter 接管（spec §3.3）。
                if view.open_menu.is_some() {
                    // 双路投递第二路 keyup 合成 click 吞除标记重新武装
                    // （防重复新建）。
                    view.note_button_key_activate("add-task");
                    return;
                }
                view.note_button_key_activate("add-task");
                view.on_new_session(window, cx);
                cx.stop_propagation();
            }));

        // F-03 连接行：状态点 + 文案 17px text.secondary（四态文字不只靠颜色，
        // TR-05）；Connected 绿点冻结为 semantic.success_fg，Connecting 蓝
        // （accent.primary），断线 / 失败空心灰。
        let (connection_dot_filled, connection_dot_color) = match &self.projection.connection {
            ConnectionState::Connected { .. } => (true, light().semantic.success_fg),
            ConnectionState::Connecting => (true, light().accent.primary),
            ConnectionState::Disconnected { .. } | ConnectionState::Failed { .. } => {
                (false, light().text.tertiary)
            }
        };

        // 顶部两行；搜索与新建共用任务标题行。
        let search = Button::new("quick-search")
            .track_focus(&self.quick_search.trigger)
            .variant(ButtonVariant::Ghost)
            .padding(ButtonPadding::None)
            .width(px(metrics::RAIL_ICON_BUTTON_SIZE))
            .height(px(metrics::RAIL_ICON_BUTTON_SIZE))
            .center()
            .child(icon(Icon::Search))
            .tooltip(t("quick.title"))
            .on_click(cx.listener(|view, event, window, cx| {
                if view.consume_button_key_click("quick-search", event) {
                    return;
                }
                window.focus(&view.quick_search.trigger);
                view.open_quick_search(window, cx);
            }))
            .on_activate(cx.listener(|view, _, window, cx| {
                view.note_button_key_activate("quick-search");
                view.open_quick_search(window, cx);
                cx.stop_propagation();
            }));
        let mut content = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .px(px(metrics::RAIL_INNER_PAD))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .h(px(metrics::RAIL_TITLE_ROW_HEIGHT))
                    .flex_none()
                    .child(
                        div()
                            .text_size(font::HEADER_TITLE)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(light().text.primary)
                            .child(t("rail.tasks")),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .child(self.shell_element("rail-search-layout").child(search))
                            .child(
                                self.shell_element("rail-add-layout")
                                    .flex_none()
                                    .child(add_task),
                            ),
                    ),
            )
            .child(
                div()
                    .mt(px(metrics::RAIL_TITLE_SCOPE_GAP))
                    .h(px(metrics::RAIL_TOP_ROW_HEIGHT))
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        self.shell_element("rail-scope-layout")
                            .flex()
                            .flex_1()
                            .min_w_0()
                            .child(scope),
                    )
                    .child(
                        self.shell_element("rail-grouping-layout")
                            .flex_none()
                            .child(grouping_button),
                    ),
            );
        // F-02：Reconnect 仅 Disconnected / ConnectFailed；Connecting 不给
        // 重复入口。GUI3-07：全宽 Primary 已下沉到底部 Local 行 Ghost「重试」。
        let reconnect = self.projection.show_reconnect().then(|| {
            let reconnect_focus = self.reconnect_focus.clone();
            self.shell_element("rail-reconnect-layout")
                .flex_none()
                .child(
                    Button::new("reconnect")
                        .track_focus(&reconnect_focus)
                        .variant(ButtonVariant::Ghost)
                        .padding(ButtonPadding::None)
                        .height(px(metrics::RAIL_TOP_ROW_HEIGHT))
                        .vcenter()
                        .text_size(font::BASE)
                        .text_color(light().text.emphasis)
                        .label(t("rail.reconnect"))
                        .tooltip(t("recovery.retry"))
                        .on_click(cx.listener(|view, event, window, cx| {
                            if view.consume_button_key_click("reconnect", event) {
                                return;
                            }
                            view.on_reconnect(window, cx);
                        }))
                        .on_activate(cx.listener(|view, _event, window, cx| {
                            view.note_button_key_activate("reconnect");
                            view.on_reconnect(window, cx);
                            cx.stop_propagation();
                        })),
                )
        });
        content = content.child(self.task_rail_list(now_ms, can_create, window, cx));
        if self.archive_notice_text().is_some() {
            content = content.child(self.archive_notice_element(cx));
        }
        content = content.child(
            self.shell_element("rail-usage-layout")
                .flex_none()
                .mt_auto()
                .child(
                    Button::new("task-usage-open")
                        .label(t("usage.title"))
                        .variant(ButtonVariant::Ghost)
                        .track_focus(&self.task_usage_focus)
                        .on_click(cx.listener(|view, event, _, cx| {
                            if view.consume_button_key_click("task-usage-open", event) {
                                return;
                            }
                            view.open_task_usage(cx);
                        }))
                        .on_activate(cx.listener(|view, _, _, cx| {
                            view.note_button_key_activate("task-usage-open");
                            view.open_task_usage(cx);
                            cx.stop_propagation();
                        })),
                ),
        );
        // TR-12 honest-hidden：只保留「Local」本机身份行，不画头像 / 姓名 /
        // quota（无权威账户 capability）。SET-3 起右侧 gear 是真实 Settings
        // 入口（可见 / 键盘 / AX 同 gate），不是占位图标。
        let settings_focus = self.settings_focus.clone();
        content = content.child(
            div()
                .mt_auto()
                .pt_2()
                .flex()
                .flex_none()
                .flex_row()
                .items_center()
                .gap_2()
                .child(
                    self.shell_element("connection-status")
                        .flex()
                        .flex_row()
                        .flex_1()
                        .min_w_0()
                        .items_center()
                        .gap_2()
                        .child(status_dot(connection_dot_filled, connection_dot_color))
                        .child(
                            div().flex().flex_row().flex_1().min_w_0().child(
                                div()
                                    .text_size(font::BODY_SM)
                                    .text_color(light().text.secondary)
                                    .whitespace_normal()
                                    .child(connection_label),
                            ),
                        ),
                )
                .when_some(reconnect, |row, reconnect| row.child(reconnect))
                .child(
                    self.shell_element("rail-settings-layout")
                        .flex_none()
                        .child(
                            Button::new("open-settings")
                                .track_focus(&settings_focus)
                                .variant(ButtonVariant::Ghost)
                                .padding(ButtonPadding::None)
                                .width(px(metrics::RAIL_ICON_BUTTON_SIZE))
                                .height(px(metrics::RAIL_ICON_BUTTON_SIZE))
                                .center()
                                .radius(metrics::CONTROL_RADIUS)
                                .child(icon(Icon::Settings))
                                .tooltip(t("rail.tooltip_settings"))
                                .on_click(cx.listener(|view, event, window, cx| {
                                    if view.consume_button_key_click("open-settings", event) {
                                        return;
                                    }
                                    view.on_open_settings(window, cx);
                                }))
                                .on_activate(cx.listener(|view, _event, window, cx| {
                                    view.note_button_key_activate("open-settings");
                                    view.on_open_settings(window, cx);
                                    cx.stop_propagation();
                                })),
                        ),
                ),
        );

        Panel::side_right(rail_width)
            // F-01：透明 titlebar 下 traffic lights 悬浮于 rail 左上，
            // 顶部先留 ≥36px 无交互安全区，再进入两行任务导航。
            .child(shell_layout::rail_safe_area())
            .child(content)
    }

    pub(super) fn project_menu_options(&self) -> Vec<(Option<String>, String)> {
        self.projection
            .project_scope_options()
            .into_iter()
            .filter(|(id, _)| {
                !matches!(self.open_menu, Some(MenuKind::ProjectTask)) || id.is_some()
            })
            .collect()
    }

    pub(super) fn scope_menu_element(&self, cx: &mut Context<Self>) -> MenuPanel {
        let kind = self.open_menu.clone().unwrap_or(MenuKind::Scope);
        let current = self.scope_workspace_id.clone();
        let options = self.project_menu_options();
        let add_project_ix = options.len();
        let highlight = self.menu_highlight_effective(
            options
                .iter()
                .position(|(workspace_id, _)| *workspace_id == current)
                .unwrap_or(0),
        );
        let mut panel = MenuPanel::new("scope-menu")
            .track_scroll(&self.scope_menu_scroll)
            .dismiss_on_outside(
                cx.listener(move |view, event: &gpui::MouseDownEvent, _, cx| {
                    view.dismiss_menu_on_outside(kind.clone(), event.position, cx);
                }),
            )
            .children(
                options
                    .into_iter()
                    .enumerate()
                    .map(|(ix, (workspace_id, label))| {
                        let selected = current == workspace_id;
                        let option_id = workspace_id.clone().unwrap_or_else(|| "all".into());
                        MenuRow::new(SharedString::from(format!("scope-{option_id}")))
                            .label(label)
                            .selected(selected)
                            .highlighted(ix == highlight)
                            .on_click(cx.listener(move |view, _event, window, cx| {
                                view.on_select_scope(workspace_id.clone(), window, cx);
                            }))
                    }),
            );
        panel = panel.child(
            MenuRow::new("scope-add-project")
                .label(t("common.add_project"))
                .highlighted(add_project_ix == highlight)
                .on_click(cx.listener(|view, _event, window, cx| {
                    view.on_open_project(window, cx);
                })),
        );
        panel
    }

    fn task_rail_list(
        &mut self,
        now_ms: u64,
        can_create: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let rail = match self.grouping {
            TaskRailGrouping::Timeline => RailView::Timeline(
                self.projection
                    .timeline_groups(self.scope_workspace_id.as_deref(), now_ms),
            ),
            TaskRailGrouping::Projects => RailView::Projects(
                self.projection
                    .project_groups(self.scope_workspace_id.as_deref()),
            ),
        };
        let empty = match &rail {
            RailView::Timeline(groups) => groups.is_empty(),
            RailView::Projects(groups) => groups.is_empty(),
        };
        let mut list = div()
            .id("task-rail")
            // R3 Wave B（§3.6）：grouping / scope 切换后把 active task 滚动到
            // 可见。桶头 / 项目头 / 任务行平铺为直接子元素，scroll_to_item
            // 才能拿到行级 bounds（嵌套块只能滚到块级）。
            .track_scroll(&self.rail_scroll)
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .mt(px(metrics::RAIL_LIST_TOP_GAP))
            // rail 内键盘导航（design §3.6）：↑/↓ 沿焦点链移焦；项目头 ←/→
            // 收起 / 展开（已处目标态 no-op）；Enter / Space 由 ListRow 行级
            // key_down 直接调激活 handler（与 click 同路径，Slice 4），
            // 不经此层；Escape 沿用根节点关闭。
            .on_key_down(cx.listener(
                |view: &mut Self,
                 event: &KeyDownEvent,
                 window: &mut Window,
                 cx: &mut Context<Self>| {
                    view.handle_rail_navigation_key(event, window, cx);
                },
            ));
        if empty {
            return list.child(
                div()
                    .h(px(metrics::RAIL_TASK_ROW_HEIGHT))
                    .flex()
                    .items_center()
                    .child(
                        Label::new(t("rail.no_tasks"))
                            .size(font::BODY_SM)
                            .color(light().text.tertiary),
                    ),
            );
        }
        let mut child_index = 0usize;
        let mut active_child: Option<usize> = None;
        let mut active_header_child: Option<usize> = None;
        let active = self.projection.active_session_id.clone();
        match rail {
            RailView::Timeline(groups) => {
                // Timeline：日期桶头（12px medium text.secondary，行高 24）
                // → 项目块（桶头→首项目 2，项目块间 8）。单项目 Unassigned
                // 或等于当前 scope 时跳过项目头。
                for (group_index, group) in groups.into_iter().enumerate() {
                    let skip_header = group.skip_project_header(self.scope_workspace_id.as_deref());
                    let mut bucket_header = div()
                        .h(px(metrics::RAIL_BUCKET_HEADER_HEIGHT))
                        // 列表溢出时 flex 收缩会把自身定高的桶头压到文字行高；
                        // 任务行与项目头由内层定高撑住，只有桶头需要显式禁止收缩。
                        .flex_none()
                        .flex()
                        .items_center()
                        .pl_2()
                        .child(
                            div()
                                .text_size(font::BODY_SM)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(light().text.secondary)
                                .child(group.bucket.display_label().to_string()),
                        );
                    if group_index > 0 {
                        bucket_header = bucket_header.mt(px(metrics::RAIL_BUCKET_TOP_GAP));
                    }
                    list = list.child(bucket_header);
                    child_index += 1;
                    for (project_index, project) in group.projects.into_iter().enumerate() {
                        // 桶头→首项目 2；项目块间 8（量图反推行位锚点）。
                        let header_gap = if project_index == 0 {
                            metrics::RAIL_BUCKET_TO_PROJECT_GAP
                        } else {
                            metrics::RAIL_PROJECT_BLOCK_GAP
                        };
                        let (children, active_offset, has_active) = self.project_block(
                            &project,
                            Some(group.bucket),
                            header_gap,
                            skip_header,
                            &active,
                            now_ms,
                            can_create,
                            window,
                            cx,
                        );
                        if has_active {
                            if !skip_header {
                                active_header_child = Some(child_index);
                            }
                            if let Some(offset) = active_offset {
                                active_child = Some(child_index + offset);
                            }
                        }
                        child_index += children.len();
                        list = list.children(children);
                    }
                }
            }
            RailView::Projects(groups) => {
                for (project_index, project) in groups.into_iter().enumerate() {
                    // 首项目头顶即列表顶（容器 mt 已留 RAIL_LIST_TOP_GAP）。
                    let header_gap = if project_index > 0 {
                        metrics::RAIL_PROJECT_BLOCK_GAP
                    } else {
                        0.0
                    };
                    let (children, active_offset, has_active) = self.project_block(
                        &project, None, header_gap, false, &active, now_ms, can_create, window, cx,
                    );
                    if has_active {
                        active_header_child = Some(child_index);
                        if let Some(offset) = active_offset {
                            active_child = Some(child_index + offset);
                        }
                    }
                    child_index += children.len();
                    list = list.children(children);
                }
            }
        }
        // §3.6：grouping / scope 切换后的首次 render 把 active task 滚到可见；
        // 其项目折叠时退回头部行；active 被 scope 过滤则诚实跳过。
        if self.rail_scroll_to_active {
            self.rail_scroll_to_active = false;
            if let Some(ix) = active_child.or(active_header_child) {
                self.rail_scroll.scroll_to_item(ix);
            }
        }
        list
    }

    /// 一个项目块（头部行 + 展开态任务行）的直接子元素序列。skip_header 时
    /// 不渲染头 / 定向「+」，任务直接挂桶下，折叠态不隐藏任务。返回
    /// (children, active 任务在 children 内的偏移, 是否含 active 任务)。
    fn project_block(
        &mut self,
        project: &TaskRailProjectGroup,
        bucket: Option<crate::projection::DateBucket>,
        header_gap: f32,
        skip_header: bool,
        active: &Option<String>,
        now_ms: u64,
        can_create: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> (Vec<AnyElement>, Option<usize>, bool) {
        let key = rail_project_key(project.workspace_id.as_deref());
        let expanded = skip_header || !self.collapsed_projects.contains(&key);
        let has_active = project
            .tasks
            .iter()
            .any(|task| active.as_deref() == Some(task.session_id.as_str()));
        let workspace_id = project.workspace_id.clone();
        let mut children = Vec::new();
        if !skip_header {
            let header_id = SharedString::from(format!("project-{key}"));
            let add_id = SharedString::from(format!("project-add-{key}"));
            let header_focus_key = RailStop::ProjectHeader {
                bucket,
                key: key.clone(),
            }
            .focus_key();
            let header_focus = self.rail_row_focus_handle(&header_focus_key, &*cx);
            let toggle_key = key.clone();
            let activate_toggle_key = key.clone();
            let header_row_key = format!("project-{key}");
            let header_row_key_click = header_row_key.clone();
            // UI-2 项目头：chevron、名称、计数与定向「+」共用完整悬停 /
            // 焦点面（R03：高亮必须包住「+」）。「+」仍只建任务、不折叠。
            // Unassigned 无 +。折叠态只显示头。
            let header_row = ListRow::project_header(header_id)
                .radius(metrics::INPUT_MENU_RADIUS)
                .track_focus(&header_focus)
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(metrics::SPACE_2))
                        .flex_1()
                        .min_w_0()
                        .text_size(font::BASE)
                        .font_weight(FontWeight::NORMAL)
                        .text_color(light().text.emphasis)
                        .child(
                            icon_sized(Icon::Project, px(metrics::ICON_SM))
                                .text_color(light().text.secondary),
                        )
                        // 长项目头标题 truncate（flex_1 + min_w_0）。
                        .child(div().flex_1().truncate().child(project.name.clone()))
                        .child(
                            icon_sized(
                                if expanded {
                                    Icon::ChevronDown
                                } else {
                                    Icon::ChevronRight
                                },
                                px(metrics::SPACE_3),
                            )
                            .text_color(light().text.tertiary),
                        ),
                )
                .child({
                    // 与任务行改名 / 归档共用 64px 尾槽：左格计数、右格「+」。
                    // Unassigned 右格留空，计数仍与改名对齐。
                    let mut trailing = div()
                        .w(px(metrics::rail_trailing_width()))
                        .flex_none()
                        .flex()
                        .flex_row()
                        .items_center()
                        .child(
                            div()
                                .w(px(metrics::RAIL_SESSION_ACTION_SIZE))
                                .h(px(metrics::RAIL_SESSION_ACTION_SIZE))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    Label::new(project.task_count().to_string())
                                        .size(font::BODY_SM)
                                        .color(light().text.tertiary),
                                ),
                        );
                    if !project.is_unassigned() {
                        if let Some(workspace_id) = workspace_id {
                            let add_focus = self.rail_row_focus_handle(
                                &RailStop::ProjectAdd {
                                    bucket,
                                    key: key.clone(),
                                }
                                .focus_key(),
                                &*cx,
                            );
                            let project_add_id = add_id.clone();
                            let activate_workspace_id = workspace_id.clone();
                            let activate_project_add_id = project_add_id.clone();
                            trailing = trailing.child(
                                Button::new(add_id)
                                    .track_focus(&add_focus)
                                    .variant(ButtonVariant::Ghost)
                                    .disabled(!can_create)
                                    .padding(ButtonPadding::None)
                                    .width(px(metrics::RAIL_SESSION_ACTION_SIZE))
                                    .height(px(metrics::RAIL_SESSION_ACTION_SIZE))
                                    .center()
                                    .radius(metrics::CONTROL_RADIUS)
                                    .child(icon(Icon::Plus))
                                    .on_click(cx.listener(
                                        move |view, event: &ClickEvent, window, cx| {
                                            // 键盘激活后的同键 keyup 合成 click 在此吞除
                                            // （防 Enter 后 keyup 重复建稿）。
                                            if view.consume_button_key_click(&project_add_id, event)
                                            {
                                                return;
                                            }
                                            view.on_project_add_task(
                                                workspace_id.clone(),
                                                window,
                                                cx,
                                            );
                                            cx.stop_propagation();
                                        },
                                    ))
                                    .on_activate(cx.listener(
                                        move |view, _event: &KeyDownEvent, window, cx| {
                                            // 菜单已开时让位给根节点菜单 Enter 接管。
                                            if view.open_menu.is_some() {
                                                // 双路投递第二路 keyup 合成 click
                                                // 吞除标记重新武装（防重复建稿）。
                                                view.note_button_key_activate(
                                                    &activate_project_add_id,
                                                );
                                                return;
                                            }
                                            view.note_button_key_activate(&activate_project_add_id);
                                            view.on_project_add_task(
                                                activate_workspace_id.clone(),
                                                window,
                                                cx,
                                            );
                                            cx.stop_propagation();
                                        },
                                    )),
                            );
                        } else {
                            trailing = trailing.child(
                                div()
                                    .w(px(metrics::RAIL_SESSION_ACTION_SIZE))
                                    .h(px(metrics::RAIL_SESSION_ACTION_SIZE))
                                    .flex_none(),
                            );
                        }
                    } else {
                        trailing = trailing.child(
                            div()
                                .w(px(metrics::RAIL_SESSION_ACTION_SIZE))
                                .h(px(metrics::RAIL_SESSION_ACTION_SIZE))
                                .flex_none(),
                        );
                    }
                    trailing
                });
            let header = div().mt(px(header_gap)).w_full().child(
                header_row
                    .on_click(cx.listener(move |view, event: &ClickEvent, window, cx| {
                        // 行级键盘激活后的同键 keyup 合成 click 在此吞除。
                        if view.consume_row_key_click(&header_row_key_click, event) {
                            return;
                        }
                        view.on_toggle_project(toggle_key.clone(), window, cx);
                    }))
                    .on_activate(cx.listener(move |view, _event: &KeyDownEvent, window, cx| {
                        // 菜单打开时让位：Enter 由根节点菜单接管（P3a），
                        // 不激活不 stop，事件继续冒泡。
                        if view.open_menu.is_some() {
                            // 双路投递第二路 keyup 合成 click 吞除标记
                            // 重新武装（防展开/收起被反向触发）。
                            view.note_row_key_activate(&header_row_key);
                            return;
                        }
                        view.note_row_key_activate(&header_row_key);
                        view.on_toggle_project(activate_toggle_key.clone(), window, cx);
                        cx.stop_propagation();
                    })),
            );
            children.push(header.into_any_element());
        }
        let mut active_offset = None;
        if expanded {
            for (task_index, task) in project.tasks.iter().enumerate() {
                let session_id = task.session_id.clone();
                let activate_session_id = task.session_id.clone();
                let task_row_key = task.session_id.clone();
                let task_row_key_click = task_row_key.clone();
                let is_active = active.as_deref() == Some(task.session_id.as_str());
                let unread = self.projection.session_unread(&task.session_id);
                let show_actions = self.session_actions_visible(&task.session_id, window);
                let task_focus =
                    self.rail_row_focus_handle(&rail_session_focus_key(&task.session_id), &*cx);
                // ADR-054 D2：该行处于行内改名编辑态时，标题槽换成输入框，
                // 行点击 / 键盘激活让位（不抢编辑焦点）。
                let renaming = self
                    .session_rename
                    .as_ref()
                    .is_some_and(|state| state.session_id == task.session_id);
                let rename_input = self
                    .session_rename
                    .as_ref()
                    .filter(|state| state.session_id == task.session_id)
                    .map(|state| state.input.clone());
                let live_status = self.projection.session_live_status(&task.session_id);
                let row_height = metrics::rail_task_row_height(self.text_scale);
                let indented = !skip_header || live_status.is_some();
                let hovered =
                    self.rail_hovered_session.as_deref() == Some(task.session_id.as_str());
                let fade_color = if is_active {
                    if hovered {
                        light().surface.hover
                    } else {
                        light().surface.raised
                    }
                } else if hovered {
                    light().surface.raised
                } else {
                    light().bg.panel
                };
                // 项目头与首个任务行连续排列；跳过项目头时首行吃桶头间距。
                let row_gap = if task_index == 0 {
                    if skip_header {
                        header_gap
                    } else {
                        metrics::RAIL_PROJECT_TO_TASK_GAP
                    }
                } else {
                    0.0
                };
                let title_slot = match rename_input {
                    Some(input) => div().flex_1().min_w_0().child(input),
                    None => {
                        let title = SharedString::from(
                            crate::ui::i18n::session_title(&task.title).to_string(),
                        );
                        let weight = if is_active {
                            FontWeight::MEDIUM
                        } else if unread {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::NORMAL
                        };
                        let mut label = div()
                            .text_size(font::BASE)
                            .font_weight(weight)
                            .text_color(if is_active {
                                light().text.primary
                            } else {
                                light().text.emphasis
                            })
                            .child(title.clone());
                        let mut title_width = 0.0;
                        let mut travel = 0.0;
                        if hovered || self.session_row_focused(&task.session_id, window) {
                            let mut style = window.text_style();
                            style.font_weight = weight;
                            title_width = f32::from(
                                window
                                    .text_system()
                                    .shape_line(
                                        title.clone(),
                                        font::BASE.to_pixels(window.rem_size()),
                                        &[style.to_run(title.len())],
                                        None,
                                    )
                                    .width,
                            )
                            .ceil();
                            let (_, visible_width) = metrics::rail_session_title_layout(
                                f32::from(self.rail_scroll.bounds().size.width),
                                indented,
                                metrics::rail_trailing_width(),
                            );
                            // 末尾停在操作槽的渐隐之前，确保最后几个字完整可读。
                            let readable_width = visible_width - metrics::RAIL_TITLE_FADE_WIDTH;
                            // 只有真正截断才启动，避免短标题因渐隐产生微小晃动。
                            if readable_width > 0.0 && title_width > visible_width {
                                travel = (title_width - readable_width).max(0.0);
                            }
                        }
                        let label = if travel > 0.0 {
                            // 先停留 0.8s，再以 40px/s 左移，末尾停留 1.2s 后重播。
                            // 失焦时不渲染动画，GPUI 回收计时状态，下次从开头开始。
                            let scrolling = travel / 40.0;
                            let duration = 0.8 + scrolling + 1.2;
                            label = label.w(px(title_width)).whitespace_nowrap().relative();
                            label
                                .with_animation(
                                    SharedString::from(format!(
                                        "session-title-marquee-{}",
                                        task.session_id
                                    )),
                                    Animation::new(Duration::from_secs_f32(duration)).repeat(),
                                    move |label, delta| {
                                        let progress =
                                            ((delta * duration - 0.8) / scrolling).clamp(0.0, 1.0);
                                        label.left(px(-travel * progress))
                                    },
                                )
                                .into_any_element()
                        } else {
                            label.truncate().into_any_element()
                        };
                        div().flex_1().min_w_0().overflow_hidden().child(label)
                    }
                };
                let mut title_row = div().flex().flex_row().items_center().min_w_0().flex_1();
                if indented {
                    title_row = title_row.child(
                        div()
                            .w(px(metrics::RAIL_SESSION_INDENT))
                            .flex_none()
                            .flex()
                            .items_center()
                            .when_some(live_status, |slot, status| {
                                slot.child(status_dot(true, session_status_dot_color(status)))
                            }),
                    );
                }
                title_row = title_row.child(title_slot);
                let mut row = ListRow::task(SharedString::from(session_id.clone()), is_active)
                    .height(row_height)
                    .radius(metrics::INPUT_MENU_RADIUS)
                    .track_focus(&task_focus)
                    .child(title_row);
                if !renaming {
                    row = row
                        .on_click(cx.listener(move |view, event: &ClickEvent, window, cx| {
                            // 行级键盘激活后的同键 keyup 合成 click 在此吞除。
                            if view.consume_row_key_click(&task_row_key_click, event) {
                                return;
                            }
                            view.on_session_clicked(&session_id, window, cx);
                        }))
                        .on_activate(cx.listener(
                            move |view, _event: &KeyDownEvent, window, cx| {
                                // 菜单打开时让位：Enter 由根节点菜单接管（P3a）。
                                if view.open_menu.is_some() {
                                    // 双路投递第二路 keyup 合成 click 吞除标记
                                    // 重新武装（防 session 被二次打开）。
                                    view.note_row_key_activate(&task_row_key);
                                    return;
                                }
                                view.note_row_key_activate(&task_row_key);
                                view.on_session_clicked(&activate_session_id, window, cx);
                                cx.stop_propagation();
                            },
                        ));
                }
                // 右侧覆盖层与同色渐隐遮住标题尾部，不改变标题的 flex 宽度。
                // 上下让出焦点描边；动作仍是行的兄弟节点，点击不会冒泡成打开会话。
                let hovered_id = task.session_id.clone();
                let mut shell = div()
                    .id(SharedString::from(format!(
                        "session-shell-{}",
                        task.session_id
                    )))
                    .mt(px(row_gap))
                    .w_full()
                    .relative()
                    .on_hover(cx.listener(move |view, hovered: &bool, _window, cx| {
                        if *hovered {
                            view.rail_hovered_session = Some(hovered_id.clone());
                        } else if view.rail_hovered_session.as_deref() == Some(hovered_id.as_str())
                        {
                            view.rail_hovered_session = None;
                        }
                        cx.notify();
                    }))
                    .child(row);
                if !renaming {
                    let title =
                        SharedString::from(crate::ui::i18n::session_title(&task.title).to_string());
                    let project_name = SharedString::from(project.name.clone());
                    let activity =
                        SharedString::from(relative_activity(task.updated_at_ms, now_ms));
                    shell = shell.tooltip(move |_, cx| {
                        cx.new(|_| RailSessionTooltip {
                            title: title.clone(),
                            project: project_name.clone(),
                            activity: activity.clone(),
                        })
                        .into()
                    });
                }
                if show_actions {
                    let rename_focus = self.rail_row_focus_handle(
                        &rail_session_rename_focus_key(&task.session_id),
                        &*cx,
                    );
                    let archive_focus = self.rail_row_focus_handle(
                        &rail_session_archive_focus_key(&task.session_id),
                        &*cx,
                    );
                    let begin_rename_id = task.session_id.clone();
                    let activate_rename_id = begin_rename_id.clone();
                    let rename_button = Button::new(format!("session-rename-{}", task.session_id))
                        .track_focus(&rename_focus)
                        .variant(ButtonVariant::Ghost)
                        .disabled(!can_create)
                        .padding(ButtonPadding::None)
                        .width(px(metrics::RAIL_SESSION_ACTION_SIZE))
                        .height(px(metrics::RAIL_SESSION_ACTION_SIZE))
                        .center()
                        .radius(metrics::CONTROL_RADIUS)
                        .text_color(light().text.secondary)
                        .child(icon_sized(Icon::Edit, px(metrics::ICON_SM)))
                        .tooltip(t("taskrail.rename"))
                        .on_click(cx.listener(move |view, event: &ClickEvent, window, cx| {
                            if view.consume_button_key_click(&begin_rename_id, event) {
                                return;
                            }
                            view.begin_session_rename(&begin_rename_id, window, cx);
                            cx.stop_propagation();
                        }))
                        .on_activate(cx.listener(
                            move |view, _event: &KeyDownEvent, window, cx| {
                                if view.open_menu.is_some() {
                                    view.note_button_key_activate(&activate_rename_id);
                                    return;
                                }
                                view.note_button_key_activate(&activate_rename_id);
                                view.begin_session_rename(&activate_rename_id, window, cx);
                                cx.stop_propagation();
                            },
                        ));
                    let archive_click_id = task.session_id.clone();
                    let archive_activate_id = task.session_id.clone();
                    let archive_button =
                        Button::new(format!("session-archive-{}", task.session_id))
                            .track_focus(&archive_focus)
                            .variant(ButtonVariant::Ghost)
                            .disabled(!can_create)
                            .padding(ButtonPadding::None)
                            .width(px(metrics::RAIL_SESSION_ACTION_SIZE))
                            .height(px(metrics::RAIL_SESSION_ACTION_SIZE))
                            .center()
                            .radius(metrics::CONTROL_RADIUS)
                            .text_color(light().text.secondary)
                            .child(icon_sized(Icon::Archive, px(metrics::ICON_SM)).text_color(
                                if can_create {
                                    light().text.secondary
                                } else {
                                    light().text.disabled
                                },
                            ))
                            .tooltip(t("taskrail.archive"))
                            .on_click(cx.listener(move |view, event: &ClickEvent, _window, cx| {
                                if view.consume_button_key_click(&archive_click_id, event) {
                                    return;
                                }
                                view.on_session_archive(archive_click_id.clone(), cx);
                                cx.stop_propagation();
                            }))
                            .on_activate(cx.listener(
                                move |view, _event: &KeyDownEvent, _window, cx| {
                                    if view.open_menu.is_some() {
                                        view.note_button_key_activate(&archive_activate_id);
                                        return;
                                    }
                                    view.note_button_key_activate(&archive_activate_id);
                                    view.on_session_archive(archive_activate_id.clone(), cx);
                                    cx.stop_propagation();
                                },
                            ));
                    shell = shell.child(
                        div()
                            .absolute()
                            .right(px(metrics::RAIL_TRAILING_INSET))
                            .top(px(metrics::FOCUS_RING_WIDTH))
                            .h(px(row_height - metrics::FOCUS_RING_WIDTH * 2.0))
                            .w(px(metrics::rail_trailing_width()))
                            .bg(fade_color)
                            .flex()
                            .items_center()
                            .child(title_fade(fade_color).right(px(metrics::rail_trailing_width())))
                            .child(rename_button)
                            .child(archive_button),
                    );
                } else if !renaming {
                    shell = shell.child(
                        div()
                            .absolute()
                            .right(px(metrics::RAIL_TRAILING_INSET))
                            .top(px(metrics::FOCUS_RING_WIDTH))
                            .h(px(row_height - metrics::FOCUS_RING_WIDTH * 2.0))
                            .w(px(metrics::RAIL_SESSION_META_WIDTH))
                            .bg(fade_color)
                            .flex()
                            .items_center()
                            .justify_end()
                            .child(
                                title_fade(fade_color).right(px(metrics::RAIL_SESSION_META_WIDTH)),
                            )
                            .child(
                                Label::new(relative_activity(task.updated_at_ms, now_ms))
                                    .size(font::BODY_SM)
                                    .color(light().text.tertiary),
                            ),
                    );
                }
                children.push(shell.into_any_element());
                if is_active {
                    active_offset = Some(children.len() - 1);
                }
            }
        }
        (children, active_offset, has_active)
    }

    pub(super) fn toggle_grouping(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.grouping = self.grouping.toggled();
        // 切换时关闭其它浮层并清掉菜单临时态；active session、scope、draft、
        // collapsed projects 均不触碰，焦点稳定留在直接切换按钮。
        self.open_menu = None;
        self.menu_highlight = None;
        self.pending_keyboard_menu_select = None;
        self.pending_outside_close = None;
        self.rail_scroll_to_active = true;
        window.focus(&self.grouping_focus);
        cx.notify();
    }

    pub(super) fn on_toggle_scope_menu(
        &mut self,
        down_position: Option<Point<Pixels>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_menu(MenuKind::Scope, down_position, cx);
        self.pending_scope_menu_scroll = matches!(self.open_menu, Some(MenuKind::Scope));
    }

    pub(super) fn on_select_scope(
        &mut self,
        workspace_id: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(self.open_menu, Some(MenuKind::ProjectTask)) {
            if workspace_id.is_some() && self.can_create_task() {
                self.scope_workspace_id = workspace_id.clone();
                self.close_open_menu(cx);
                self.create_task(workspace_id, window, cx);
            }
            return;
        }
        self.scope_workspace_id = workspace_id;
        self.open_menu = None;
        self.menu_highlight = None;
        self.reconcile_terminal_workspace(cx);
        // §3.6：切 scope 与切分组同规——active 保留 + 滚动到可见。
        self.rail_scroll_to_active = true;
        cx.notify();
    }

    pub(super) fn on_toggle_project(
        &mut self,
        project_key: String,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.collapsed_projects.insert(project_key.clone()) {
            self.collapsed_projects.remove(&project_key);
        }
        cx.notify();
    }

    pub(super) fn on_project_add_task(
        &mut self,
        workspace_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.create_task(Some(workspace_id), window, cx);
    }

    /// rail 内键盘导航（GUI2-01）：↑/↓ 沿焦点链（全局新建 → scope → grouping
    /// → 项目头 / 定向新建 / task 行，与 Tab 序一致）移焦；项目头 ←/→
    /// 收起 / 展开，已处目标态 no-op；Enter / Space 由 ListRow 行级
    /// key_down 直接调激活 handler（与 click 同一路径，Slice 4 修复
    /// enter-gap）。仅当 rail 焦点链上有元素聚焦时接管，不与 composer
    /// 抢键；带修饰键（如 cmd-alt-↓ 全局 cycling）不接管。
    fn handle_rail_navigation_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // 菜单打开时让位：↑/↓/←/→/Enter 属 Grouping/Scope/Model 菜单
        //（根节点接管，P3a），rail 不处理不 stop，事件冒泡到根节点。
        if self.open_menu.is_some() {
            return;
        }
        if event.keystroke.modifiers.modified() {
            return;
        }
        match event.keystroke.key.as_str() {
            "up" | "down" => {
                let forward = event.keystroke.key == "down";
                let stops = self.rail_stops();
                let Some(current) = stops.iter().position(|stop| {
                    self.rail_stop_focus(stop)
                        .is_some_and(|handle| handle.is_focused(window))
                }) else {
                    return;
                };
                let target = if forward {
                    (current + 1).min(stops.len() - 1)
                } else {
                    current.saturating_sub(1)
                };
                if target == current {
                    return;
                }
                if let Some(handle) = self.rail_stop_focus(&stops[target]) {
                    window.focus(&handle);
                }
                cx.stop_propagation();
            }
            "left" | "right" => {
                let expand = event.keystroke.key == "right";
                let stops = self.rail_stops();
                let Some(RailStop::ProjectHeader { key, .. }) = stops.iter().find(|stop| {
                    matches!(stop, RailStop::ProjectHeader { .. })
                        && self
                            .rail_stop_focus(stop)
                            .is_some_and(|handle| handle.is_focused(window))
                }) else {
                    return;
                };
                let changed = if expand {
                    self.collapsed_projects.remove(key)
                } else {
                    self.collapsed_projects.insert(key.clone())
                };
                if changed {
                    cx.notify();
                }
                cx.stop_propagation();
            }
            _ => {}
        }
    }

    pub(super) fn active_task_hidden_by_filter(&self) -> bool {
        self.scope_workspace_id.as_deref().is_some_and(|scope| {
            self.projection
                .active_session_id
                .as_deref()
                .and_then(|id| self.projection.sessions.iter().find(|s| s.session_id == id))
                .is_some_and(|s| s.workspace_id.as_deref() != Some(scope))
        })
    }

    /// scope 行可见文案（render 与 AX 同源）。
    pub(super) fn scope_label(&self) -> String {
        match &self.scope_workspace_id {
            None => t("rail.scope_all_projects").into(),
            Some(id) => self.projection.workspace_name(Some(id)),
        }
    }

    /// 连接行可见文案（render 与 AX 值同源，ADR-042）。
    /// GUI3-07：断线底行不再嵌入原始错误（错误留在主区 recovery）。
    pub(super) fn connection_status_label(&self) -> String {
        match &self.projection.connection {
            ConnectionState::Connected { .. } => match self.projection.resume.label() {
                Some(resume) => t("rail.connection_local_connected_resume").replace("{}", &resume),
                None => t("rail.connection_local_connected").into(),
            },
            ConnectionState::Connecting => t("rail.connection_local_connecting").into(),
            ConnectionState::Disconnected { .. } | ConnectionState::Failed { .. } => {
                t("rail.connection_local_disconnected").into()
            }
        }
    }

    pub(super) fn add_task_disabled_reason(&self) -> String {
        match &self.projection.connection {
            ConnectionState::Connected { .. } => t("rail.newtask_available").into(),
            ConnectionState::Connecting => t("rail.newtask_needs_connection").into(),
            ConnectionState::Disconnected { reason } => {
                t("rail.newtask_disabled_disconnected").replace("{}", reason)
            }
            ConnectionState::Failed { reason } => {
                t("rail.newtask_disabled_failed").replace("{}", reason)
            }
        }
    }
}

/// rail 焦点链停靠点（design §3.6 顺序的静态语义；focus_key 唯一标识，
/// ProjectHeader/ProjectAdd 以日期桶限定避免 Timeline 同项目多桶重复）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum RailStop {
    Search,
    Scope,
    Grouping,
    AddTask,
    ProjectHeader {
        bucket: Option<DateBucket>,
        key: String,
    },
    ProjectAdd {
        bucket: Option<DateBucket>,
        key: String,
    },
    Task {
        session_id: String,
    },
}

impl RailStop {
    pub(super) fn focus_key(&self) -> String {
        match self {
            Self::Search => "quick-search".into(),
            Self::Scope => RAIL_TAB_STOP_IDS[2].into(),
            Self::Grouping => RAIL_TAB_STOP_IDS[3].into(),
            Self::AddTask => RAIL_TAB_STOP_IDS[1].into(),
            Self::ProjectHeader { bucket, key } => {
                rail_project_occurrence_key("project", *bucket, key)
            }
            Self::ProjectAdd { bucket, key } => {
                rail_project_occurrence_key("project-add", *bucket, key)
            }
            Self::Task { session_id } => rail_session_focus_key(session_id),
        }
    }
}

impl AppView {
    /// 当前分组模式下按 GUI2-01 顺序的 rail 焦点链（全局新建 → scope →
    /// grouping → 项目头 / 定向新建 → task 行）；折叠项目只保留头部。
    pub(super) fn rail_stops(&self) -> Vec<RailStop> {
        rail_focus_stops(
            self.grouping,
            self.scope_workspace_id.as_deref(),
            &self.collapsed_projects,
            &self.projection,
            now_unix_ms(),
        )
    }
}
