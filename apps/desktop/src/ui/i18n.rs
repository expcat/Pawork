//! 最小 i18n：English / 中文界面语言切换（本地 presentation preference）。
//!
//! 与 `TextScale` 同口径：即时生效，保存到用户目录 desktop.json，重启恢复；不引入任何外部 i18n 框架。`render` 与 `AX` 必须经同一个
//! `t()` 取文案（同源合同）；AX node id 保持英文稳定标识，不翻译。
//! 数据内容（会话标题、provider / model id、路径、wire 错误详情）不翻译。

#[cfg(not(test))]
use std::sync::atomic::{AtomicU8, Ordering};

/// 界面语言。默认 English：既有测试与 AX 断言全部基于默认语言。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    #[default]
    English,
    Chinese,
}

impl Language {
    /// 各语言用自身语言书写的显示名（语言切换器惯例）。
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::English => "English",
            Self::Chinese => "中文",
        }
    }

    /// 稳定标识（按钮 / AX action identifier；不翻译）。
    pub const fn identifier(self) -> &'static str {
        match self {
            Self::English => "settings-language-en",
            Self::Chinese => "settings-language-zh",
        }
    }
}

/// 由 AX action identifier 反查语言；未知 id 返回 None（fail-closed）。
/// 与 settings_text_scale_from_identifier 同口径，供 AX press 派发用。
pub fn language_from_identifier(identifier: &str) -> Option<Language> {
    LANGUAGES
        .iter()
        .copied()
        .find(|language| language.identifier() == identifier)
}

/// 可选语言全集（切换器按序渲染）。
pub const LANGUAGES: [Language; 2] = [Language::English, Language::Chinese];

#[cfg(not(test))]
static CURRENT: AtomicU8 = AtomicU8::new(Language::English as u8);

#[cfg(test)]
std::thread_local! {
    static CURRENT: std::cell::Cell<u8> = const { std::cell::Cell::new(Language::English as u8) };
}

fn current_code() -> u8 {
    #[cfg(not(test))]
    {
        CURRENT.load(Ordering::Relaxed)
    }
    #[cfg(test)]
    {
        CURRENT.with(std::cell::Cell::get)
    }
}

fn store_code(code: u8) {
    #[cfg(not(test))]
    {
        CURRENT.store(code, Ordering::Relaxed);
    }
    #[cfg(test)]
    {
        CURRENT.with(|cell| cell.set(code));
    }
}

/// 当前界面语言。生产构建读进程全局；cfg(test) 读本线程。渲染与 AX 同源入口。
pub fn language() -> Language {
    match current_code() {
        1 => Language::Chinese,
        _ => Language::English,
    }
}

/// 切换界面语言（由 AppView 触发并重渲染）。
pub fn set_language(language: Language) {
    store_code(language as u8);
}

/// 按 key 返回本地化文案：每个 arm 同时给出 (English, 中文)；
/// 未知 key 原样返回，使漏译在界面上可见而不是静默空白。
pub fn t(key: &'static str) -> &'static str {
    localize(key, language())
}

/// 宿主保留占位标题仅在显示时本地化；不写回，不影响自动命名。
pub fn session_title(title: &str) -> &str {
    if title == "New session" {
        t("timeline.new_title")
    } else {
        title
    }
}

/// 双占位符模板：按序替换前两个 `{}`（如 Resume 重放区间）。
pub fn t2(key: &'static str, first: &str, second: &str) -> String {
    localize_t2(key, first, second, language())
}

/// Provider 目录概览文案（0 模型只报 availability；复数按语言处理）。
pub fn catalog_overview_label(model_count: usize) -> String {
    localize_catalog_overview(model_count, language())
}

/// 纯函数：给定语言取 key 文案，不读全局状态（单测无副作用、不与并行测试竞态）。
fn localize(key: &'static str, lang: Language) -> &'static str {
    let (en, zh) = match key {
        "find.title" => ("Find · ⌘F", "查找 · ⌘F"),
        "find.turn_scope" => (
            "Loaded user turns · Tab select · Enter locate",
            "已加载的用户回合 · Tab 选择 · Enter 定位",
        ),
        "find.turns" => ("Turns", "回合"),
        "find.placeholder" => ("Find in this conversation…", "查找当前对话…"),
        "find.scope" => (
            "Loaded user and assistant messages · Enter next · Shift+Enter previous",
            "已加载的用户与助手正文 · Enter 下一条 · Shift+Enter 上一条",
        ),
        "find.loading" => (
            "Loading history · Searching loaded messages only",
            "历史加载中 · 仅查找已加载正文",
        ),
        "find.previous" => ("Previous matching message", "上一条匹配消息"),
        "find.next" => ("Next matching message", "下一条匹配消息"),
        "find.close" => ("Close conversation navigation", "关闭对话定位"),
        "quick.title" => ("Quick find · ⌘K", "快捷查找 · ⌘K"),
        "quick.placeholder" => ("Find tasks, projects or pages…", "查找任务、项目或页面…"),
        "quick.scope" => (
            "Current task list · ↑↓ select · Enter open",
            "当前任务列表 · ↑↓ 选择 · Enter 打开",
        ),
        "quick.offline" => (
            "Offline · Local appearance, diagnostics, and browser only",
            "已断线 · 仅本地外观、诊断与浏览器可用",
        ),
        "quick.tasks" => ("Tasks · Most recent first", "任务 · 最近更新优先"),
        "quick.pages" => ("Pages", "页面"),
        "quick.actions" => ("Navigation", "导航操作"),
        "quick.settings" => ("Settings", "设置"),
        "quick.panel" => ("Work panel", "工作面板"),
        "quick.changes" => ("Open Changes", "打开变更"),
        "quick.terminal" => ("Open Terminal", "打开终端"),
        "quick.resources" => ("Open Resources", "打开资源"),
        "quick.empty" => ("No results in the current list", "当前列表中没有结果"),
        "quick.clear" => ("Clear query", "清除查询"),
        "quick.close" => ("Close quick find", "关闭快捷查找"),
        "quick.filter_cleared" => (
            "Project filter cleared to show the selected task",
            "已解除项目筛选，显示所选任务",
        ),
        "inspector.project" => ("Project", "项目"),
        "inspector.output" => ("Terminal output", "终端输出"),
        "inspector.hide" => ("Hide inspector", "收起检查器"),
        "timeline.actions" => ("Entry actions", "消息操作"),
        "composer.send" => ("Send", "发送"),
        "composer.message" => ("Message", "消息"),
        "composer.model" => ("Model", "模型"),
        "composer.effort" => ("Effort", "推理强度"),
        "composer.effort_auto" => ("Auto", "自动"),
        "composer.effort_tooltip" => (
            "Reasoning effort for the next run · Auto follows the model default",
            "下一轮运行的推理强度 · 自动跟随模型默认",
        ),
        "rail.new_in_project" => ("New task in {}", "在 {} 中新建任务"),
        "timeline.new_title" => ("New task", "新任务"),
        "timeline.you" => ("You", "你"),
        "timeline.attachment_file" => ("Text file attachment", "文本附件"),
        "timeline.attachment_image" => ("Image attachment", "图片附件"),
        "timeline.tool" => ("Tool", "工具"),
        "tool.group_many" => ("{} tools", "{} 个工具"),
        "tool.group_completed" => ("completed", "已完成"),
        "tool.group_running" => ("running", "运行中"),
        "tool.group_pending" => ("pending", "等待中"),
        "tool.group_failed" => ("failed", "失败"),
        "tool.group_cancelled" => ("cancelled", "已取消"),
        "tool.group_stopped" => ("stopped", "已停止"),
        "tool.group_other" => ("other", "其他"),
        "inspector.tab_files" => ("Files", "文件"),
        "inspector.files_hint" => ("Browse and edit project files", "浏览和编辑项目文件"),
        "files.no_project" => (
            "Select a project to browse its files.",
            "选择项目后浏览文件。",
        ),
        "files.filter" => ("Filter loaded files…", "筛选已展开的文件…"),
        "files.no_matches" => ("No matching files", "没有匹配的文件"),
        "files.hide_sidebar" => ("Hide file sidebar", "收起文件目录"),
        "files.show_sidebar" => ("Show file sidebar", "展开文件目录"),
        "files.source" => ("Edit source", "编辑源码"),
        "files.preview" => ("Preview", "预览"),
        "files.refresh" => ("Refresh", "刷新"),
        "files.reload" => ("Reload", "重新载入"),
        "files.save" => ("Save · ⌘S", "保存 · ⌘S"),
        "files.loading" => ("Loading…", "正在读取…"),
        "files.empty" => ("No files", "没有可浏览的文件"),
        "files.select" => (
            "Select a text file to start editing",
            "选择文本文件开始编辑",
        ),
        "files.truncated" => (
            "Some entries are hidden (up to 1,000 shown)",
            "部分条目未显示（最多 1,000 项）",
        ),
        "files.offline" => (
            "Disconnected · drafts kept; reconnect to save",
            "连接已断开 · 草稿已保留，重连后可保存",
        ),
        "files.saving" => ("Saving…", "正在保存…"),
        "files.unsaved" => ("Unsaved changes", "有未保存的修改"),
        "files.saved" => ("Saved", "已保存"),
        "files.text_limit" => (
            "Text files must be UTF-8, without NUL, and at most 128 KiB.",
            "仅支持不含 NUL、大小不超过 128 KiB 的 UTF-8 文本。",
        ),
        "files.discard_title" => (
            "Discard edits and reload this file?",
            "放弃修改并重新读取文件？",
        ),
        "files.keep" => ("Keep editing", "继续编辑"),
        "files.discard_reload" => ("Discard and reload", "放弃并重新载入"),
        "files.close_file_title" => (
            "Discard changes and close this file?",
            "放弃修改并关闭此文件？",
        ),
        "files.discard_close" => ("Discard and close", "放弃并关闭"),
        "files.close_title" => (
            "Files have unsaved changes or a save in progress. Close anyway?",
            "文件尚未保存或正在保存，仍要关闭窗口？",
        ),
        "files.close_discard" => ("Close anyway", "仍然关闭"),
        "changes.files" => ("Files", "文件"),
        "changes.summary" => ("Summary", "摘要"),
        "changes.session" => ("Task", "任务"),
        "changes.lines" => ("Lines", "行数"),
        "changes.by_status" => ("By status", "按状态"),
        "changes.branch" => ("Branch", "分支"),
        "changes.dirty_files" => ("Dirty files", "未提交文件"),
        "changes.work_dir" => ("Work dir", "工作目录"),
        "changes.checkpoint_scope" => (
            "Pre-write checkpoints cover write_file, edit_file, and apply_patch only. Git diff is not checkpoint coverage.",
            "写入前 checkpoint 仅覆盖 write_file、edit_file 与 apply_patch；Git diff 不代表已有 checkpoint 可回滚。",
        ),
        "inspector.output_dropped" => ("{} output events dropped", "已丢弃 {} 条输出事件"),
        "settings.tools.configure" => (
            "Add a server under [mcp.servers.<name>] in the global config.toml, with transport (stdio command or http url). Restart the Pawork service, then refresh this page.",
            "在全局 config.toml 的 [mcp.servers.<名称>] 中配置 transport（stdio 的 command 或 http 的 url）。重启 Pawork 服务后刷新此页。",
        ),
        "settings.tools.config_path" => ("Global configuration", "全局配置位置"),
        "resources.tool_count" => ("{} tools", "{} 个工具"),
        "model_search.placeholder" => ("Search model name or ID", "搜索模型名称或 ID"),
        "model_search.placeholder_providers" => ("Search provider or model", "搜索供应商或模型"),
        "model_search.manage" => ("Manage models & providers", "管理模型与供应商"),
        "model_search.clear" => ("Clear search", "清除搜索"),
        "model_search.no_results" => ("No matching models", "没有匹配的模型"),
        "model_search.no_providers" => ("No available chat models", "没有可用的对话模型"),
        "model_search.status_unknown" => (
            "Connection and catalog source unverified",
            "连接状态与目录来源尚未确认",
        ),
        "model_search.fallback" => (
            "Fallback catalog · does not verify authentication",
            "备用目录 · 不代表认证成功",
        ),
        "model_search.remote" => ("Remote catalog", "远程目录"),
        "model_search.unavailable" => ("Catalog unavailable", "目录不可用"),
        // ── Settings · Appearance 语言切换 ──
        "settings.appearance.language" => ("Language", "语言"),
        "settings.appearance.language.current" => ("Current · {}", "当前 · {}"),
        "settings.appearance.language.tooltip_current" => {
            ("Current interface language: {}", "当前界面语言：{}")
        }
        "settings.appearance.language.tooltip_set" => {
            ("Switch interface language to {}", "切换界面语言为 {}")
        }
        "settings.appearance.language.hint" => (
            "Applies immediately and is restored after restart.",
            "立即生效，并在重启后恢复。",
        ),
        // ── Settings · Appearance 页 ──
        "settings.appearance.load_failed" => {
            ("Could not load appearance preferences", "无法读取外观设置")
        }
        "settings.appearance.save_failed" => {
            ("Could not save appearance preferences", "无法保存外观设置")
        }
        // ── Settings 读写失败（`ui/events.rs` 的 OperationFailed 回执）──
        "settings.providers.proxy_write_error" => (
            "Could not change provider proxy · {}",
            "无法更改提供商代理 · {}",
        ),
        "settings.providers.models_write_error" => (
            "Could not change model enablement · {}",
            "无法更改模型启用状态 · {}",
        ),
        "settings.providers.reasoning_write_error" => (
            "Could not change reasoning effort · {}",
            "无法更改推理强度 · {}",
        ),
        "settings.roles.write_error" => (
            "Could not save default model · {}",
            "无法保存默认模型 · {}",
        ),
        "settings.network.write_error" => (
            "Could not save proxy URL · {}",
            "无法保存代理 URL · {}",
        ),
        "settings.general.load_error" => (
            "Could not load general settings · {}",
            "无法加载通用设置 · {}",
        ),
        "settings.permissions.mode_write_error" => (
            "Could not switch approval mode · {}",
            "无法切换审批模式 · {}",
        ),
        "settings.permissions.trust_write_error" => (
            "Could not change workspace trust · {}",
            "无法更改项目信任 · {}",
        ),
        "settings.permissions.load_error" => (
            "Could not load permissions settings · {}",
            "无法加载权限设置 · {}",
        ),
        "settings.terminal.write_error" => (
            "Could not save terminal settings · {}",
            "无法保存终端设置 · {}",
        ),
        "settings.terminal.load_error" => (
            "Could not load terminal settings · {}",
            "无法加载终端设置 · {}",
        ),
        "settings.subagents.write_error" => (
            "Could not save subagent settings · {}",
            "无法保存子代理设置 · {}",
        ),
        "settings.subagents.load_error" => (
            "Could not load subagent settings · {}",
            "无法加载子代理设置 · {}",
        ),
        "settings.appearance.title" => ("Appearance", "外观"),
        "settings.appearance.subtitle" => ("Desktop presentation preferences", "桌面显示偏好"),
        "settings.appearance.theme" => ("Theme · Light", "主题 · 浅色"),
        "settings.appearance.theme_note" => (
            "Light is the default theme.",
            "当前默认使用浅色主题。",
        ),
        "settings.appearance.text_size" => ("Text size", "字号"),
        "settings.appearance.current_scale" => ("Current · {}%", "当前 · {}%"),
        "settings.appearance.tooltip_scale_current" => ("Current text size: {}%", "当前字号：{}%"),
        "settings.appearance.tooltip_scale_set" => ("Set text size to {}%", "将字号设为 {}%"),
        "settings.appearance.effect_note" => (
            "Applies immediately and is restored after restart.",
            "立即生效，保存后重启恢复。",
        ),
        "settings.appearance.shortcut_note" => (
            "Cmd+= Zoom in · Cmd+- Zoom out · Cmd+0 Reset",
            "Cmd+= 放大 · Cmd+- 缩小 · Cmd+0 重置",
        ),
        "settings.appearance.sample_body" => (
            "The quick brown fox jumps over the lazy dog.",
            "敏捷的棕色狐狸跳过了懒狗。",
        ),
        "settings.appearance.sample_heading" => ("Page title", "页面标题"),
        "settings.appearance.sample_meta" => ("Source · System interface", "来源 · 系统界面"),
        "settings.tools.failure_summary" => (
            "The server connection failed. Check the details and configuration, then test again.",
            "服务器连接失败。请核对下方详情与配置后再测试。",
        ),
        "settings.appearance.sample_sub" => (
            "Code, tools, and review stay readable at this size.",
            "代码、工具与审阅在此字号下保持清晰可读。",
        ),
        "settings.appearance.sample_code" => ("let answer = 42;", "let answer = 42;"),
        "settings.appearance.scale_button" => ("Text size {}%", "字号 {}%"),
        "settings.appearance.state_current" => ("Current", "当前"),
        "settings.appearance.state_available" => ("Available", "可选"),
        "settings.appearance.sample_title" => ("Text size preview", "字号预览"),
        "settings.appearance.scope_title" => ("Scope", "生效范围"),
        // ── Settings 壳 · 导航 / 通用动作 ──
        "settings.rail_title" => ("Settings", "设置"),
        "settings.back" => ("← Back to workspace", "← 返回工作台"),
        "settings.back_tooltip" => ("Back to workspace", "返回工作台"),
        "settings.nav.providers" => ("Models & providers", "模型与提供商"),
        "settings.nav.general" => ("Network", "网络"),
        "settings.nav.permissions" => ("Approvals", "审批"),
        "settings.nav.tools" => ("Tools & MCP", "工具与 MCP"),
        "settings.nav.terminal" => ("Terminal", "终端"),
        "settings.nav.subagents" => ("Subagents", "子代理"),
        "settings.nav.appearance" => ("Appearance", "外观"),
        "settings.nav.advanced" => ("Advanced", "高级"),
        "settings.nav.about" => ("About", "关于"),
        "settings.nav.group.models" => ("Models", "模型"),
        "settings.nav.group.workspace" => ("Workspace", "工作台"),
        "settings.nav.group.system" => ("System", "系统"),
        "settings.search.placeholder" => ("Search settings", "查找设置"),
        "settings.search.empty" => ("No matching settings", "没有匹配的设置"),
        "settings.nav.state_selected" => ("Selected", "已选中"),
        "settings.refresh" => ("Refresh", "刷新"),
        "settings.save" => ("Save", "保存"),
        "settings.clear" => ("Clear", "清除"),
        "settings.current" => ("Current · {}", "当前 · {}"),
        "settings.status.offline_stale" => (
            "Offline · showing last known state ({})",
            "离线 · 显示最后已知状态（{}）",
        ),
        "settings.status.loading" => ("Loading…", "加载中…"),
        "settings.default_unavailable_note" => (
            "Default model unavailable — the default provider is disconnected or the model is not in its current catalog.",
            "默认模型不可用——默认提供商已断开连接，或该模型不在其当前目录中。",
        ),
        // ── Settings · Network（General 页）──
        "settings.network.title" => ("Network", "网络"),
        "settings.network.subtitle" => ("Host outbound network settings", "Pawork 的网络代理设置"),
        "settings.network.refresh_tooltip" => ("Refresh network settings", "刷新网络设置"),
        "settings.network.save_tooltip" => ("Save proxy URL", "保存代理 URL"),
        "settings.network.clear_tooltip" => ("Clear proxy URL", "清除代理 URL"),
        "settings.network.proxy_title" => ("HTTP proxy", "HTTP 代理"),
        "settings.network.proxy_unset" => (
            "Not set (uses system environment variables)",
            "未设置（使用系统环境变量）",
        ),
        "settings.network.proxy_effect_note" => (
            "New OAuth, verification, and catalog requests use this proxy immediately. Model traffic for the active provider updates after switching providers or restarting the Host.",
            "新的 OAuth、验证与目录请求立即使用此代理。当前提供商的模型流量将在切换提供商或重启 Pawork 服务后更新。",
        ),
        "settings.network.proxy_storage_note" => (
            "Stored in Pawork's per-user config.toml outside all workspaces. Proxy values in workspace .pawork/config.toml files are ignored.",
            "存储在用户的 Pawork 全局 config.toml 中。项目 .pawork/config.toml 文件中的代理值会被忽略。",
        ),
        "settings.network.ax_status" => ("Network status", "网络状态"),
        "settings.network.ax_current_proxy" => ("Current proxy URL", "当前代理 URL"),
        "settings.network.ax_proxy_input" => ("Proxy URL", "代理 URL"),
        "settings.network.ax_effect" => ("Effect", "生效边界"),
        "settings.network.ax_storage" => ("Storage", "存储位置"),
        // ── Settings · Approvals（Permissions 页）──
        "settings.permissions.title" => ("Approvals", "审批"),
        "settings.permissions.subtitle" => (
            "Saved approval default and current workspace trust",
            "默认审批方式与当前项目的信任状态",
        ),
        "settings.permissions.refresh_tooltip" => ("Refresh permissions settings", "刷新权限设置"),
        "settings.permissions.unknown_mode" => ("Unknown", "未知"),
        "settings.permissions.mode_title" => ("Approval mode", "审批模式"),
        "settings.permissions.trust_remove" => ("Remove trust", "移除信任"),
        "settings.permissions.trust_add" => ("Trust workspace", "信任项目"),
        "settings.permissions.trust_toggle_tooltip" => {
            ("Save trust for the current workspace", "保存当前项目信任")
        }
        "settings.permissions.trust_state_trusted" => ("Trusted", "已信任"),
        "settings.permissions.trust_state_untrusted" => ("Not trusted", "未信任"),
        "settings.permissions.session_trust_title" => ("Workspace trust", "项目信任"),
        "settings.permissions.session_trust_desc" => (
            "Remember trust for this workspace after restart",
            "记住当前项目信任，重启后恢复",
        ),
        "settings.permissions.global_readonly" => {
            ("Global default (read only) · {}", "全局默认（只读）· {}")
        }
        "settings.permissions.global_trust_all" => {
            ("Set to trust all workspaces", "已设为信任所有项目")
        }
        "settings.permissions.global_distrust_all" => {
            ("Set to distrust all workspaces", "已设为不信任所有项目")
        }
        "settings.permissions.trust_unset" => (
            "Not set (workspaces are untrusted by default)",
            "未设置（项目默认不受信任）",
        ),
        "settings.permissions.effect_note" => (
            "Saved to global configuration. Approval mode is the default; trust applies to this workspace. Running tasks are unchanged. Explicit launch options override saved values for that launch.",
            "保存到全局配置：审批模式作为默认，信任只针对当前项目。进行中的任务不变；显式启动参数覆盖当次进程。",
        ),
        "settings.permissions.state_current" => ("Current", "当前"),
        "settings.permissions.ax_status" => ("Permissions status", "权限状态"),
        "settings.permissions.ax_global_title" => ("Global default", "全局默认"),
        "settings.permissions.ax_effect" => ("Effect", "生效边界"),
        "settings.permissions.ax_current_mode_desc" => ("Current approval mode", "当前审批模式"),
        // ── Settings · Tools & MCP ──
        "settings.tools.title" => ("Tools & MCP", "工具与 MCP"),
        "settings.tools.subtitle" => (
            "MCP servers, status, and configuration reported by the Host",
            "Pawork 服务报告的 MCP 服务器、状态与配置",
        ),
        "settings.tools.refresh_tooltip" => ("Refresh MCP servers", "刷新 MCP 服务器"),
        "settings.tools.effect_note" => (
            "Test checks the server and refreshes its status. Remove updates the global configuration, clears credentials, and unregisters its tools for this session.",
            "测试会检查服务器并刷新其状态。移除会更新全局配置、清除凭证，并为本次会话注销其工具。",
        ),
        "settings.tools.remove_confirm_note" => (
            "Removing this server updates the global configuration and clears its credentials. Tools already snapshotted by a running task are unchanged.",
            "移除此服务器将更新全局配置并清除其凭证。进行中任务已加载的工具不受影响。",
        ),
        "settings.tools.tooltip_test" => (
            "Ping this server and refresh its state.",
            "检测此服务器并刷新其状态。",
        ),
        "settings.tools.tooltip_remove" => (
            "Remove this server from the Global config and clear its credentials.",
            "从全局配置中移除此服务器并清除其凭证。",
        ),
        "settings.tools.status_error" => (
            "Could not load MCP servers · {}",
            "无法加载 MCP 服务器 · {}",
        ),
        "settings.tools.status_empty" => ("No MCP servers configured.", "尚未配置 MCP 服务器。"),
        "settings.tools.state_configured" => ("Configured", "已配置"),
        "settings.tools.state_disconnected" => ("Disconnected", "已断开"),
        "settings.tools.action_test" => ("Test", "测试"),
        "settings.tools.action_remove" => ("Remove", "移除"),
        "settings.tools.action_confirm_remove" => ("Confirm remove", "确认移除"),
        "settings.tools.action_keep" => ("Keep", "保留"),
        "settings.tools.ax_status" => ("Tools status", "工具状态"),
        "settings.tools.ax_effect" => ("Effect", "生效边界"),
        "settings.tools.ax_server_summary" => ("{} · {} · {} tools", "{} · {} · {} 个工具"),
        // ── Settings · Terminal ──
        "settings.terminal.title" => ("Terminal", "终端"),
        "settings.terminal.subtitle" => (
            "Default shell and size for new terminals",
            "新终端的默认 shell 与尺寸",
        ),
        "settings.terminal.refresh_tooltip" => ("Refresh terminal settings", "刷新终端设置"),
        "settings.terminal.save_tooltip" => (
            "Save terminal defaults (shell, columns, rows)",
            "保存终端默认值（shell、列、行）",
        ),
        "settings.terminal.clear_tooltip" => ("Clear default shell", "清除默认 shell"),
        "settings.terminal.current_shell" => ("Current shell · {}", "当前 shell · {}"),
        "settings.terminal.current_size" => ("Current size · {}", "当前尺寸 · {}"),
        "settings.terminal.shell_label" => ("Shell", "Shell"),
        "settings.terminal.size_label" => ("Size", "尺寸"),
        "settings.terminal.shell_unset" => (
            "Not set (uses the platform default)",
            "未设置（使用平台默认）",
        ),
        "settings.terminal.effect_note" => (
            "Changes apply to newly created terminals; existing terminals are unchanged.",
            "更改仅对新创建的终端生效；已有终端不受影响。",
        ),
        "settings.terminal.ax_status" => ("Terminal status", "终端状态"),
        "settings.terminal.ax_default_shell" => ("Default shell", "默认 shell"),
        "settings.terminal.ax_default_size" => ("Default size", "默认尺寸"),
        "settings.terminal.ax_columns" => ("Columns", "列数"),
        "settings.terminal.ax_rows" => ("Rows", "行数"),
        "settings.terminal.ax_effect" => ("Effect", "生效边界"),
        // ── Settings · Subagents ──
        "settings.subagents.title" => ("Subagents", "子代理"),
        "settings.subagents.subtitle" => (
            "Which models can spawn or serve as subagents, and what they may do",
            "配置哪些模型可发起或充当子代理，以及它们可使用的功能",
        ),
        "settings.subagents.refresh_tooltip" => (
            "Refresh subagent settings",
            "刷新子代理设置",
        ),
        "settings.subagents.save_tooltip" => (
            "Save the concurrency limit",
            "保存并发上限",
        ),
        "settings.subagents.general_label" => ("General", "通用"),
        "settings.subagents.enabled_label" => ("Enable subagents", "启用子代理"),
        "settings.subagents.enabled_note" => (
            "Turn subagents on or off for all projects. Applies to new runs; running subagents are unchanged.",
            "为所有项目开启或关闭子代理。仅对新发起的运行生效；进行中的子代理不受影响。",
        ),
        "settings.subagents.enabled_tooltip" => (
            "Toggle subagents for all projects (applies to new runs)",
            "对所有项目开关子代理（仅对新发起的运行生效）",
        ),
        "settings.subagents.switch_on" => ("On", "开"),
        "settings.subagents.switch_off" => ("Off", "关"),
        "settings.subagents.concurrency_current" => (
            "Current limit · {}",
            "当前上限 · {}",
        ),
        "settings.subagents.concurrency_label" => ("Max concurrent", "并发上限"),
        "settings.subagents.concurrency_hint" => (
            "Allowed range · 1–16",
            "允许范围 · 1–16",
        ),
        "settings.subagents.concurrency_error" => (
            "Enter a whole number from 1 to 16.",
            "请输入 1–16 之间的整数。",
        ),
        "settings.subagents.effect_note" => (
            "Subagent settings apply to new runs; running subagents are unchanged.",
            "子代理设置仅对新发起的运行生效；进行中的子代理不受影响。",
        ),
        "settings.subagents.models_section" => ("Models", "模型"),
        "settings.subagents.models_note" => (
            "Defaults allow spawning and delegating with all permissions. Adjust per model as needed.",
            "默认允许发起与充当子代理并授予全部功能权限；可按模型调整。",
        ),
        "settings.subagents.models_empty" => (
            "No model catalog available. Connect a provider first.",
            "暂无模型目录。请先连接一个提供商。",
        ),
        "settings.subagents.default_badge" => ("Default", "默认"),
        "settings.subagents.custom_badge" => ("Custom", "自定义"),
        "settings.subagents.allow_spawn" => ("Can spawn", "可发起"),
        "settings.subagents.allow_spawn_tooltip" => (
            "Whether this model may spawn subagents",
            "该模型是否可发起子代理",
        ),
        "settings.subagents.allow_delegate" => ("Can delegate", "可充当"),
        "settings.subagents.allow_delegate_tooltip" => (
            "Whether this model may serve as a subagent",
            "该模型是否可作为子代理",
        ),
        "settings.subagents.permission.read" => ("Read", "读取"),
        "settings.subagents.permission.write" => ("Write", "写入"),
        "settings.subagents.permission.terminal" => ("Terminal", "终端"),
        "settings.subagents.permission.network" => ("Network", "网络"),
        "settings.subagents.permission.mcp" => ("MCP", "MCP"),
        "settings.subagents.permission.browser" => ("Browser", "浏览器"),
        "settings.subagents.permission.computer" => ("Computer", "计算机"),
        "settings.subagents.reset" => ("Reset to default", "重置为默认"),
        "settings.subagents.reset_tooltip" => (
            "Remove the custom rule for this model",
            "移除该模型的自定义规则",
        ),
        "settings.subagents.effort_default" => ("Default effort", "默认强度"),
        "settings.subagents.effort_default_tooltip" => (
            "Default reasoning effort when running as subagent · Auto follows the model default",
            "作为子代理运行时的默认推理强度 · 自动跟随模型默认",
        ),
        "settings.subagents.effort_allowed" => ("Allowed efforts", "可选强度"),
        "settings.subagents.effort_allowed_tooltip" => (
            "Efforts this subagent may use · none selected = unrestricted",
            "该子代理可用的推理强度 · 全不选 = 不限",
        ),
        "settings.subagents.effort_auto" => ("Auto", "自动"),
        "settings.subagents.ax_status" => ("Subagents status", "子代理状态"),
        "settings.subagents.ax_enabled" => ("Subagents enabled", "子代理开关"),
        "settings.subagents.ax_concurrency" => ("Max concurrent subagents", "子代理并发上限"),
        "settings.subagents.ax_concurrency_hint" => (
            "Concurrency allowed range",
            "并发允许范围",
        ),
        "settings.subagents.ax_concurrency_error" => (
            "Concurrency input error",
            "并发输入错误",
        ),
        "settings.subagents.ax_effect" => ("Effect", "生效边界"),
        "settings.subagents.ax_models" => ("Model rules", "模型规则"),
        // ── Activity · Subagents ──
        "subagents.cancel" => ("Stop", "停止"),
        "subagents.cancelling" => ("Stopping…", "正在停止…"),
        "subagents.cancel_requested" => (
            "Stop requested; waiting for the agent to finish",
            "已请求停止，等待子代理结束",
        ),
        "subagents.title" => ("Subagents", "子智能体"),
        "subagents.summary" => ("{} running · {} done", "{} 运行中 · {} 完成"),
        "subagents.empty" => ("No subagents", "暂无子代理"),
        "subagents.no_session" => ("No active session", "无活动会话"),
        "subagents.loading" => ("Loading…", "加载中…"),
        "subagents.status.running" => ("Running", "运行中"),
        "subagents.status.waiting" => ("Waiting", "等待中"),
        "subagents.status.completed" => ("Done", "完成"),
        "subagents.status.failed" => ("Failed", "失败"),
        "subagents.status.cancelled" => ("Cancelled", "已取消"),
        "subagents.refresh_tooltip" => ("Refresh subagent conversations", "刷新子代理对话"),
        "subagents.panel_empty" => ("No subagent selected", "未选择子代理"),
        "subagents.open_conversation" => ("Open subagent conversation", "打开子代理对话"),
        "subagents.panel_empty_desc" => (
            "Click a subagent in the Activity popover to follow its conversation.",
            "点击 Activity 浮层中的子代理行，即可查看其对话过程。",
        ),
        "subagents.task_from_main" => ("Main agent → subagent", "主代理 → 子代理"),
        "subagents.result_to_main" => ("Subagent → main agent", "子代理 → 主代理"),
        "subagents.result_in_transcript" => ("The result is shown in the reply above.", "回执内容见上方子代理回复。"),
        "subagents.assistant_label" => ("Subagent", "子代理"),
        "subagents.thinking_label" => ("Thinking", "思考"),
        "subagents.load_failed" => (
            "Could not load subagent conversation",
            "子代理对话加载失败",
        ),
        "subagents.stale_banner" => (
            "Disconnected · content may be outdated",
            "已断线，内容可能过期",
        ),
        // ── Settings · Advanced ──
        "settings.advanced.title" => ("Advanced", "高级"),
        "settings.advanced.subtitle" => (
            "Connection diagnostics and startup target",
            "连接诊断与启动目标",
        ),
        "settings.advanced.reconnect" => ("Reconnect", "重新连接"),
        "settings.advanced.connected" => ("Connected", "已连接"),
        "settings.advanced.unavailable_connect" => (
            "Unavailable · connect to the Host",
            "不可用 · 请连接 Pawork 服务",
        ),
        "settings.advanced.none_granted" => ("None granted", "未授予"),
        "settings.advanced.fresh_snapshot" => ("Fresh snapshot", "全新快照"),
        "settings.advanced.unavailable" => ("Unavailable", "不可用"),
        "settings.advanced.row_connection" => ("Connection", "连接"),
        "settings.advanced.row_runtime" => ("Host runtime ID", "Pawork 服务运行时 ID"),
        "settings.advanced.row_api" => ("GUI API", "GUI API"),
        "settings.advanced.row_capabilities" => ("Granted capabilities", "已授予能力"),
        "settings.advanced.row_endpoint" => ("Endpoint", "端点"),
        "settings.advanced.row_resume" => ("Resume", "恢复"),
        "settings.advanced.row_last_ack" => ("Last acknowledged sequence", "最后确认序列号"),
        "settings.advanced.target_note" => (
            "The endpoint is selected by --instance or --socket when Desktop starts; changing it requires a restart. The Host runtime ID is not a configuration instance name. GUI tokens and token paths are never shown here.",
            "端点在桌面端启动时由 --instance 或 --socket 选定；更改需要重启。Pawork 服务运行时 ID 不是配置实例名。GUI token 及其路径永远不会在此显示。",
        ),
        "settings.advanced.doctor_note" => (
            "Use pawork --instance <name> doctor for Host data directory, PID, socket, and handshake checks. Desktop does not infer an instance name or run that command.",
            "请使用 pawork --instance <name> doctor 检查 Pawork 服务数据目录、PID、socket 与握手。桌面端不会推断实例名，也不会执行该命令。",
        ),
        "settings.advanced.ax_target_title" => ("Startup target boundary", "启动目标边界"),
        "settings.advanced.ax_doctor_title" => ("Host diagnostics boundary", "Pawork 服务诊断边界"),
        // ── Settings · About ──
        "settings.about.title" => ("About", "关于"),
        "settings.about.subtitle" => (
            "Build and current Host connection information",
            "构建与当前 Pawork 服务连接信息",
        ),
        "settings.about.row_desktop_build" => ("Desktop build", "桌面端构建"),
        "settings.about.row_api" => ("GUI API", "GUI API"),
        "settings.about.row_data_dir" => ("Host data directory", "Pawork 服务数据目录"),
        // ── Settings · Providers / Default model ──
        "settings.providers.title" => ("Models & providers", "模型与提供商"),
        "settings.providers.subtitle" => (
            "Connection status and catalog source for each provider",
            "每个提供商的连接状态与目录来源",
        ),
        "settings.providers.refresh_tooltip" => (
            "Refresh provider status and model catalog",
            "刷新提供商状态与模型目录",
        ),
        "settings.providers.section_providers" => ("Providers", "提供商"),
        "settings.providers.no_auth_method" => ("No auth method", "无认证方式"),
        // ── Provider 卡展开区（ADR-056 D4/D5）──
        "settings.providers.expand_tooltip" => ("Show provider settings", "显示提供商设置"),
        "settings.providers.collapse_tooltip" => ("Hide provider settings", "收起提供商设置"),
        "settings.providers.expanded" => ("Expanded", "已展开"),
        "settings.providers.collapsed" => ("Collapsed", "已折叠"),
        "settings.providers.proxy_title" => ("Proxy", "代理"),
        "settings.providers.proxy_subtitle" => (
            "Route requests through a proxy server",
            "通过代理服务器路由请求",
        ),
        "settings.providers.account_alias" => ("Account alias", "账号别名"),
        "settings.providers.account_rename" => ("Rename", "重命名"),
        "settings.providers.account_selected_badge" => ("Selected", "当前"),
        "settings.providers.add_api_key" => ("Add API key", "添加 API key"),
        "settings.providers.add_oauth" => ("Add OAuth account", "添加 OAuth 账号"),
        "settings.providers.account_use" => ("Use", "使用"),
        "settings.providers.account_selected" => {
            ("Selected · next requests", "当前选择 · 后续请求")
        }
        "settings.providers.account_subtitle" => (
            "Selection applies to this provider’s next requests; running requests keep their account.",
            "当前选择用于该供应商的后续请求；正在运行的请求保持原账号。",
        ),
        "settings.providers.account_remove_hint" => (
            "Select another account before removing this one",
            "请先选择其他账号，再移除此账号",
        ),
        "settings.providers.credentials_title" => ("Credentials", "凭证"),
        "settings.providers.credentials_subtitle" => {
            ("Manage your API credentials", "管理你的 API 凭证")
        }
        "settings.providers.credentials_empty" => ("No stored credentials", "没有已存储的凭证"),
        "settings.providers.credentials_kind_api_key" => ("API key", "API key"),
        "settings.providers.credentials_kind_oauth" => ("OAuth", "OAuth"),
        "settings.providers.credentials_expired" => ("Expired", "已过期"),
        "settings.quota.rolling" => ("5-hour window", "5 小时窗口"),
        "settings.quota.weekly" => ("Weekly", "周窗口"),
        "settings.quota.monthly" => ("Monthly", "月窗口"),
        "settings.quota.used" => ("Used {}%", "已用 {}%"),
        "settings.quota.reset" => (
            "Resets in {} (rounded up to a minute)",
            "{} 后重置（向上取整到分钟）",
        ),
        "settings.quota.days" => ("{}d", "{} 天"),
        "settings.quota.hours" => ("{}h", "{} 小时"),
        "settings.quota.minutes" => ("{}m", "{} 分钟"),
        "settings.quota.remaining" => ("Remaining {}%", "剩余 {}%"),
        "settings.quota.remaining_unknown" => ("Remaining unknown", "剩余未知"),
        "settings.quota.reset_due" => (
            "Reset time reached · refresh to confirm",
            "已到重置时间 · 请刷新确认",
        ),
        "settings.quota.estimated" => ("Estimated reset", "预计重置时间"),
        "settings.quota.source" => ("Source: {}", "来源：{}"),
        "settings.quota.source_unknown" => ("unspecified", "未提供"),
        "settings.quota.updated" => ("Fetched {}s ago", "{} 秒前获取"),
        "settings.quota.clock_unknown" => (
            "Fetch time is in the future",
            "获取时间异常（晚于当前时间）",
        ),
        "settings.providers.accounts_title" => ("Accounts", "账号"),
        "settings.roles.inactive" => ("Not active", "尚未生效"),
        "settings.quota.stale" => ("Stale · refresh required", "已过期 · 请刷新"),
        "settings.quota.loading" => ("Loading usage…", "正在获取额度…"),
        "settings.quota.refresh" => ("Refresh usage", "刷新额度"),
        "settings.quota.auto" => (
            "Switch accounts when quota is exhausted",
            "额度耗尽时切换账号",
        ),
        "settings.quota.scope" => (
            "Each account shows its subscription windows, not task token usage. Windows and keys may share limits; do not add them together. The footer has no task quota reading and does not mirror these values.",
            "这里显示各账号的订阅窗口额度，不是任务 token 用量。窗口之间、不同 Key 之间可能共享限制，不能相加。底栏尚无任务额度读数，不同步这里的账号数值。",
        ),
        "settings.providers.usage_title" => ("Usage", "使用量"),
        "settings.providers.usage_unavailable" => ("Usage unavailable", "使用量不可用"),
        "settings.providers.tooltip_remove_credential" => {
            ("Remove the stored credential.", "移除已存储的凭证。")
        }
        "settings.providers.proxy_tooltip_on" => (
            "This provider connects through the global proxy. Activate to bypass.",
            "该提供商经全局代理连接。点击切换为直连。",
        ),
        "settings.providers.proxy_tooltip_off" => (
            "This provider bypasses the global proxy. Activate to use it.",
            "该提供商绕过全局代理直连。点击切换为经代理连接。",
        ),
        "settings.providers.ax_use_proxy" => ("Use proxy toggle", "代理开关"),
        // ── Manage models 弹层与 Switch 状态（OPT-3a/3c / ADR-055）──
        "settings.providers.switch_on" => ("On", "开"),
        "settings.providers.switch_off" => ("Off", "关"),
        "settings.providers.manage_models" => ("Manage models", "管理模型"),
        "settings.providers.manage_models_tooltip" => {
            ("View and manage enabled models", "查看并管理已启用模型")
        }
        "settings.providers.models_title" => ("Models", "模型"),
        "settings.providers.models_count" => ("{} of {} enabled", "已启用 {} / {}"),
        "settings.providers.catalog_scope" => (
            "Catalog discovery does not verify credentials or account access.",
            "发现模型不代表凭证有效，也不代表账号拥有访问权限。",
        ),
        "settings.providers.models_enable_all" => ("Enable all", "全部启用"),
        "settings.providers.models_disable_all" => ("Disable all", "全部禁用"),
        // ── Manage models 弹层推理强度行（ADR-063）──
        "settings.providers.effort_label" => ("Reasoning", "推理强度"),
        "settings.providers.effort_default" => ("Default effort", "默认强度"),
        "settings.providers.effort_allowed" => ("Allowed effort", "可选强度"),
        "settings.providers.effort_default_auto" => ("Auto", "自动"),
        "settings.providers.effort_source_catalog" => ("Catalog range", "目录范围"),
        "settings.providers.effort_source_manual" => ("Manual range", "手动范围"),
        "settings.providers.effort_source_unknown" => {
            ("Range unknown · set manually", "范围未知 · 可手动设置")
        }
        "settings.providers.effort_default_tooltip" => (
            "Default reasoning effort · auto-applied when this model is selected",
            "默认推理强度 · 选择该模型时自动带入",
        ),
        "settings.providers.effort_range_tooltip" => (
            "Allowed reasoning efforts · none selected = unrestricted",
            "可选推理强度 · 全不选 = 不限",
        ),
        "settings.providers.models_empty_title" => ("No models returned", "未返回模型"),
        "settings.providers.models_empty_hint" => {
            ("This provider's catalog is empty.", "该提供商的目录为空。")
        }
        "settings.providers.models_refresh" => ("Refresh catalog", "刷新目录"),
        "settings.providers.models_cleared_roles" => (
            "Disabled models cleared default roles: {}",
            "禁用模型已清除默认角色：{}",
        ),
        "settings.providers.authorize_at" => ("Authorize at {}", "前往授权：{}"),
        "settings.providers.oauth_code" => ("Code {}", "代码 {}"),
        "settings.providers.open_oauth" => ("Open authorization link", "打开授权链接"),
        "settings.providers.copy_oauth_url" => ("Copy link", "复制链接"),
        "settings.providers.copy_oauth_code" => ("Copy code", "复制验证码"),
        "settings.providers.copied" => ("Copied", "已复制"),
        "settings.providers.oauth_expires" => ("Expires {}", "到期时间 {}"),
        "settings.providers.connection_error" => ("Connection error · {}", "连接错误 · {}"),
        "settings.providers.endpoint_row" => ("Endpoint · {}", "端点 · {}"),
        "settings.providers.api_key_empty" => ("API key is empty.", "API key 为空。"),
        // ── Default models 四默认角色（OPT-3b / ADR-055 D5）──
        "settings.roles.title" => ("Default models", "默认模型"),
        "settings.roles.subtitle" => (
            "Conversation and naming defaults apply to future requests. Vision and search selections are saved but not active.",
            "对话与命名默认值用于后续请求；识图与搜索仅保存选择，尚未生效。",
        ),
        "settings.roles.conversation" => ("Conversation", "对话"),
        "settings.roles.naming" => ("Naming", "命名"),
        "settings.roles.vision" => ("Vision", "识图"),
        "settings.roles.search" => ("Search", "搜索"),
        "settings.roles.conversation_desc" => (
            "Smart, general purpose conversations and reasoning across tasks.",
            "通用对话与跨任务推理。",
        ),
        "settings.roles.naming_desc" => (
            "Generate clear, consistent names and identifiers.",
            "生成清晰一致的名称与标识。",
        ),
        "settings.roles.vision_desc" => (
            "Understand and describe images, diagrams, and screenshots.",
            "理解并描述图片、图表与截图。",
        ),
        "settings.roles.search_desc" => (
            "Find relevant information and summarize results.",
            "查找相关信息并汇总结果。",
        ),
        "settings.roles.save_only_vision" => (
            "Not active · preference only. To read an image, choose an image-capable conversation model and attach a project image from Files.",
            "尚未生效 · 仅保存偏好。识图请在对话中选择支持图像的模型，再从文件面板引用项目图片。",
        ),
        "settings.roles.save_only_search" => (
            "Not active · preference only. Hosted search uses the conversation model and requires web_search to be enabled in the Host configuration.",
            "尚未生效 · 仅保存偏好。托管搜索使用当前对话模型，并需在 Host 配置中启用 web_search。",
        ),
        "model_capability.image" => ("Vision", "识图"),
        "model_capability.image_gen" => ("Image gen", "生图"),
        "model_capability.video" => ("Video", "视频"),
        "model_capability.search" => ("Search", "搜索"),
        "model_purpose.filter_text" => ("Chat", "对话"),
        "model_purpose.filter_image_input" => ("Vision", "识图"),
        "model_purpose.filter_video_input" => ("Video", "视频"),
        "model_purpose.filter_web_search" => ("Search", "搜索"),
        "model_purpose.no_models" => ("No enabled models support this purpose", "没有已启用的模型支持此用途"),
        "model_purpose.try_other" => ("Choose Chat or try another purpose.", "切换到「对话」或选择其它用途。"),
        "model_capability.help" => (
            "Choose a purpose, then select a model. Filtering keeps the current model unchanged.",
            "先筛选用途，再选择模型；筛选不会切换当前模型。",
        ),
        "composer.add" => ("Add", "添加"),
        "composer.add_chrome" => ("Attach Chrome current page", "附加 Chrome 当前页面"),
        "composer.add_edge" => ("Attach Edge current page", "附加 Edge 当前页面"),
        "composer.browser_hint" => ("Current tab in the front browser window · preview before sending", "浏览器最前窗口的当前页 · 发送前可预览"),
        "composer.browser_error" => ("Page attachment failed.", "网页附加失败。"),
        "composer.browser_javascript_disabled" => (
            "In {}, manually enable View → Developer → Allow JavaScript from Apple Events, then retry.",
            "请在 {} 中手动勾选「显示 → 开发者 → 允许 Apple 事件中的 JavaScript」后重试。",
        ),
        "composer.browser_automation_denied" => (
            "Allow Pawork to control {} in System Settings → Privacy & Security → Automation, then retry.",
            "请在系统设置「隐私与安全性 → 自动化」中允许 Pawork 访问 {}，然后重试。",
        ),
        "plan.open" => ("Plan", "计划"),
        "plan.title" => ("Plan title", "计划标题"),
        "plan.steps" => ("One step per line", "每行一个步骤"),
        "plan.reason" => ("Reason for rejection", "拒绝原因"),
        "goal.title" => ("Continuous goal", "持续目标"),
        "usage.title" => ("Task usage", "任务消耗"),
        "common.cancel" => ("Cancel", "取消"),
        "goal.active" => ("Running", "运行中"),
        "goal.paused" => ("Paused", "已暂停"),
        "goal.finished" => ("Achieved", "已达成"),
        "goal.abandoned" => ("Abandoned", "已放弃"),
        "goal.tokens_used" => ("Tokens used", "已用 Token"),
        "goal.runs_used" => ("Runs used", "已用轮数"),
        "goal.budget_exhausted" => ("Token budget exhausted; add budget to continue.", "Token 预算已耗尽，追加预算后可继续。"),
        "goal.run_limit_reached" => ("Run limit reached; add runs to continue.", "轮数已耗尽，追加轮数后可继续。"),
        "goal.user_paused" => ("Paused by you.", "已由你暂停。"),
        "goal.host_stopped" => ("Host stopped. Resume explicitly to continue.", "Host 已停止，须明确恢复才能继续。"),
        "goal.run_stopped" => ("The last run stopped; check its result before resuming.", "上一轮已停止，请查看结果后再恢复。"),
        "goal.criterion_auto" => ("Auto", "自动"),
        "goal.criterion_human" => ("Human", "人工"),
        "goal.criterion_pending" => ("pending", "待确认"),
        "goal.criterion_confirmed" => ("confirmed", "已确认"),
        "composer.product_version" => ("Requires a connected Host with API 1.24", "需要连接 API 1.24 的 Host"),
        "video.title" => ("Video URLs", "视频链接"),
        "video.urls" => ("One HTTP(S) video URL per line", "每行一个 HTTP(S) 视频链接"),
        "video.hint" => ("Up to four attachments in total. Remove a line to remove its video. Saved links are sent with your next message.", "附件和视频合计最多四个。删除对应行即可移除视频；保存后随下一条消息发送。"),
        "video.invalid" => ("Use valid HTTP(S) links without credentials; at most four attachments in total.", "请填写不含凭据的 HTTP(S) 链接；附件和视频合计最多四个。"),
        "video.model_required" => ("Choose a model with video input support", "请选择支持视频输入的模型"),
        "goal.objective" => ("Goal title", "目标标题"),
        "goal.criteria" => ("Success criteria, one per line", "成功标准，每行一项"),
        "goal.budget" => ("Token budget to add (positive integer)", "本次追加 Token 预算（正整数）"),
        "goal.runs" => ("Runs to add (1–100)", "本次追加轮数（1–100）"),
        "goal.direction" => ("New direction", "修正方向"),
        "goal.empty" => ("No goal in this task", "当前任务没有持续目标"),
        "goal.invalid_budget" => ("Enter a positive token budget and 1–100 runs.", "请输入正整数 Token 预算与 1–100 轮。"),
        "goal.hint" => ("Uses the Host model without subagents. Closing keeps running; Pause stops the current run. Reported usage triggers the budget stop. Steering stops the current run first. Restart requires explicit Resume.", "使用 Host 当前模型，不启用子代理。关闭窗口会继续运行；暂停会停止当前轮。预算按实际报告用量判断。转向先停止当前轮；Host 重启后须明确恢复。"),
        "goal.start" => ("Start goal", "开始目标"),
        "goal.pause" => ("Pause", "暂停"),
        "goal.resume" => ("Add budget and resume", "追加预算并恢复"),
        "goal.steer" => ("Apply direction", "应用转向"),
        "goal.achieved" => ("Confirm achieved", "确认已达成"),
        "goal.abandon" => ("Abandon", "放弃"),
        "record.title" => ("Record skill", "录制技能"),
        "record.plugins" => ("Plugins", "插件"),
        "record.name" => ("Skill name, e.g. review-changes", "技能名称，如 review-changes"),
        "record.description" => ("Describe when to use this skill", "描述技能适用情景"),
        "record.preview" => ("Generate preview", "生成预览"),
        "record.saved" => ("Saved skill:", "技能已保存："),
        "record.plugins_empty" => ("No plugins installed", "尚未安装插件"),
        "record.recent" => ("Showing recent operations. Select steps, generate and edit the preview.", "仅显示近期操作。选择步骤后生成并编辑预览。"),
        "record.empty" => ("No completed tool operations in this task yet.", "当前任务尚无已完成的工具操作。"),
        "record.operations" => ("1. Recorded operations", "1. 已记录操作"),
        "record.review" => ("2. Review and edit · SKILL.md", "2. 预览与编辑 · SKILL.md"),
        "record.permission_hint" => ("Preview uses recorded task operations. Saving writes project skills and follows project permissions; it does not run the skill.", "预览取自任务已记录的操作。保存会写入项目技能并遵循项目权限，不会执行该技能。"),
        "record.hint" => ("Select operations, then edit the preview before saving.", "选择操作后生成预览，编辑确认后保存。"),
        "record.session_required" => ("Select a project task to record a skill.", "请选择项目中的任务以录制技能。"),
        "record.mcp" => ("MCP resources", "MCP 资源"),
        "record.runtime" => ("This build has no plugin runtime. Skills and MCP are separate resources.", "当前版本未接入插件运行时。技能与 MCP 是独立资源。"),
        "record.save" => ("Save to project skills", "保存到项目技能"),
        "plan.unsaved" => ("Save or refresh your edits before reviewing this version.", "请先保存修改或刷新，再评审此版本。"),
        "plan.hint" => ("Save changes before review. Only the displayed version is approved; approval does not grant extra tool permissions.", "修改后先保存再评审。批准仅针对当前版本，不增加工具权限。"),
        "plan.refresh" => ("Refresh", "刷新"),
        "plan.save" => ("Save revision", "保存版本"),
        "plan.submit" => ("Submit", "提交评审"),
        "plan.approve" => ("Approve", "批准"),
        "plan.reject" => ("Reject", "拒绝"),
        "plan.loading" => ("Waiting for Host…", "等待 Host 回执…"),
        "video.save" => ("Save links", "保存链接"),
        "plan.empty" => ("No plan", "尚无计划"),
        "plan.draft" => ("Draft", "草稿"),
        "plan.in_review" => ("In review", "待评审"),
        "plan.changes_requested" => ("Changes requested", "需要修订"),
        "plan.approved" => ("Approved", "已批准"),
        "plan.rejected" => ("Rejected", "已拒绝"),
        "drawing.title" => ("Drawing", "绘图"),
        "drawing.hint" => ("Draw with the pointer, then attach the PNG to your draft.", "拖动画笔绘图，完成后将 PNG 附加到草稿。"),
        "drawing.undo" => ("Undo stroke", "撤销笔画"),
        "drawing.clear" => ("Clear", "清空"),
        "drawing.attach" => ("Attach drawing", "附加绘图"),
        "drawing.attach_failed" => ("Could not attach: wait for sending to finish or remove an attachment (maximum 4).", "无法附加：请等待发送结束或移除一个附件（最多 4 个）。"),
        "composer.add_folder" => ("Attach folder", "附加文件夹"),
        "composer.local_folder" => ("Read-only text snapshot · up to 128 files / 64 KiB", "只读文本快照 · 最多 128 个文件 / 64 KiB"),
        "composer.folder_platform" => ("Folder snapshots require macOS or 64-bit Linux", "文件夹快照需要 macOS 或 64 位 Linux"),
        "composer.attach_error_folder_limit" => (
            "{} exceeds the folder limit (128 files, 512 entries, 8 levels, 64 KiB). Select a smaller folder.",
            "{} 超出文件夹上限（128 个文件、512 个条目、8 层、64 KiB），请选择更小的目录。",
        ),
        "composer.add_files" => ("Attach files", "附加文件"),
        "composer.add_search" => ("Web search", "网络搜索"),
        "composer.project_files" => ("Reference project file", "引用项目文件"),
        "composer.local_files" => (
            "Choose up to 4 local files: PNG/JPEG/GIF/WebP images (≤8 MiB each) or UTF-8 text (≤64 KiB); no project required",
            "选择本机文件，每次最多 4 个：PNG/JPEG/GIF/WebP 图片（每张 ≤8 MiB）或 UTF-8 文本（≤64 KiB），无需选择项目",
        ),
        "composer.local_images" => (
            "Choose PNG/JPEG/GIF/WebP images, ≤8 MiB each, up to 4 per message; no project required",
            "选择 PNG/JPEG/GIF/WebP 图片，每张 ≤8 MiB，每次最多 4 张，无需选择项目",
        ),
        "composer.search_hint" => ("Toggle web search for this message", "切换本轮网络搜索"),
        "composer.search_on" => ("Web search · On", "网络搜索 · 开启"),
        "composer.send_failed" => ("Message could not be sent", "消息发送失败"),
        "composer.send_failed_reason" => ("Message could not be sent: {}", "消息发送失败：{}"),
        "composer.search_off" => ("Web search · Off", "网络搜索 · 关闭"),
        "composer.remove_attachment" => ("Remove attachment", "移除附件"),
        "composer.preview_attachment" => ("Preview attachment", "预览附件"),
        "composer.preview_close" => ("Close preview", "关闭预览"),
        "composer.attachment_image" => ("Image", "图片"),
        "composer.attachment_text" => ("Text", "文本"),
        "composer.preview_truncated" => ("Preview shows the first 4 KiB", "预览仅显示前 4 KiB"),
        "composer.attach_too_many" => (
            "Attach at most 4 files per message; {} selected",
            "每条消息最多附加 4 个文件，本次共 {} 个",
        ),
        "composer.attach_error_missing_name" => (
            "Selected path has no file name; choose a regular file",
            "所选路径没有文件名，请选择常规文件",
        ),
        "composer.attach_error_not_file" => (
            "{}: choose a regular file, not a folder",
            "{}：请选择常规文件，不要选择文件夹",
        ),
        "composer.attach_error_empty" => (
            "{}: file is empty; choose a file with content",
            "{}：文件为空，请选择有内容的文件",
        ),
        "composer.attach_error_too_large_image" => (
            "{}: image exceeds 8 MiB; choose a smaller PNG/JPEG/GIF/WebP image",
            "{}：图片超过 8 MiB，请选择更小的 PNG/JPEG/GIF/WebP 图片",
        ),
        "composer.attach_error_too_large_text" => (
            "{}: text file exceeds 64 KiB; choose a smaller UTF-8 text file",
            "{}：文本文件超过 64 KiB，请选择更小的 UTF-8 文本文件",
        ),
        "composer.attach_error_unsupported_image" => (
            "{}: not a supported image; choose PNG, JPEG, GIF or WebP",
            "{}：不是受支持的图片，请选择 PNG、JPEG、GIF 或 WebP 图片",
        ),
        "composer.attach_error_unsupported" => (
            "{}: unsupported type; choose PNG/JPEG/GIF/WebP images or UTF-8 text",
            "{}：类型不受支持，请选择 PNG/JPEG/GIF/WebP 图片或 UTF-8 文本",
        ),
        "composer.attach_error_io" => (
            "{}: could not be read; check the file and try again",
            "{}：无法读取，请检查文件后重试",
        ),
        "composer.image_model_required" => ("Choose an image-capable model to send these attachments", "请选择支持图像的模型后发送附件"),
        "composer.search_model_required" => ("Choose a search-capable model or turn off web search", "请选择支持搜索的模型，或关闭网络搜索"),
        "files.attach_image" => ("Attach image", "附加图片"),
        "files.image_needs_task" => (
            "Open a task in this project to attach an image.",
            "请先打开此项目的任务，再引用图片。",
        ),
        "files.image_model_hint" => (
            "Image attached to the draft. Choose an image-capable model before sending.",
            "图片已加入草稿，发送前请选择支持图像的模型。",
        ),
        "settings.roles.not_set" => ("Not set", "未设置"),
        "settings.roles.clear" => ("Clear", "清除"),
        "settings.roles.empty_title" => (
            "No enabled models on connected providers",
            "已连接的提供商没有已启用模型",
        ),
        "settings.roles.empty_hint" => (
            "Connect a provider or enable models to choose defaults.",
            "连接提供商或启用模型后再选择默认项。",
        ),
        "settings.roles.ax_menu" => ("Default model options", "默认模型选项"),
        "settings.providers.api_key_placeholder" => ("Paste API key", "粘贴 API key"),
        "settings.providers.catalog_unavailable" => ("Catalog unavailable", "目录不可用"),
        "settings.providers.catalog_available" => ("Catalog available", "目录可用"),
        "settings.providers.status_error" => (
            "Could not load provider status · {}",
            "无法加载提供商状态 · {}",
        ),
        "settings.providers.status_empty" => (
            "No providers reported by the host.",
            "Pawork 服务未报告任何提供商。",
        ),
        "settings.providers.action_connect_api_key" => ("Connect API key", "连接 API key"),
        "settings.providers.action_connect_oauth" => ("Connect OAuth", "连接 OAuth"),
        "settings.providers.action_replace_oauth" => ("Replace OAuth", "替换 OAuth"),
        "settings.providers.action_cancel" => ("Cancel", "取消"),
        "settings.providers.action_replace_api_key" => ("Replace API key", "替换 API key"),
        "settings.providers.action_verify" => ("Verify", "验证"),
        "settings.providers.action_remove" => ("Remove", "移除"),
        "settings.providers.action_confirm_remove" => ("Remove connection", "移除连接"),
        "settings.providers.action_keep" => ("Keep", "保留"),
        "settings.providers.ax_status" => ("Provider status", "提供商状态"),
        "settings.providers.ax_connection" => ("Connection", "连接"),
        "settings.providers.ax_catalog" => ("Catalog", "目录"),
        "settings.providers.ax_details" => ("Provider details", "提供商详情"),
        "settings.providers.ax_api_key" => ("API key", "API key"),
        // ── 审批模式（render / AX 同源）──
        "approval.mode.always_ask" => ("Always ask", "总是询问"),
        "approval.mode.ask_for_writes" => ("Ask for writes", "写入时询问"),
        "approval.mode.ask_for_dangerous" => ("Ask for dangerous actions", "危险操作时询问"),
        "approval.mode.never_ask" => ("Never ask", "从不询问"),
        "approval.mode.read_only" => ("Read only", "只读"),
        "approval.mode_desc.always_ask" => (
            "Require approval for every tool call",
            "每次工具调用都需要审批",
        ),
        "approval.mode_desc.ask_for_writes" => (
            "Allow reads; require approval for writes",
            "允许读取；写入需要审批",
        ),
        "approval.mode_desc.ask_for_dangerous" => (
            "Allow routine actions; ask before dangerous actions",
            "允许常规操作；危险操作前询问",
        ),
        "approval.mode_desc.never_ask" => (
            "Run automatically; the Host still blocks catastrophic commands",
            "自动运行；Pawork 服务仍会拦截灾难性命令",
        ),
        "approval.mode_desc.read_only" => (
            "Allow read-only actions and block all writes",
            "允许只读操作并拦截所有写入",
        ),
        // ── 连接 / 恢复 / 时间分组 / 任务状态 ──
        "recovery.reconnecting" => ("Reconnecting…", "正在重新连接…"),
        "recovery.wait" => (
            "Waiting for the local service. Your drafts are kept.",
            "正在等待本地服务响应，草稿会保留。",
        ),
        "recovery.disconnected" => ("Not connected", "未连接"),
        "recovery.disconnected_help" => (
            "The connection was interrupted. Reconnect to continue; saved content and drafts are kept.",
            "连接已中断。重新连接后可继续操作，已保存的内容和草稿会保留。",
        ),
        "recovery.failed" => ("Connection failed", "连接失败"),
        "recovery.service_missing" => (
            "The local service is not running or its address is unavailable. Check the address in Connection diagnostics, start the service, then retry.",
            "本地服务未启动，或连接地址不可用。在「连接诊断」核对地址，启动服务后重试。",
        ),
        "recovery.credentials_missing" => (
            "The local connection credential is missing or unreadable. Start the local service and check its address in Connection diagnostics, then retry.",
            "本地连接凭据缺失或无法读取。请启动本地服务，在「连接诊断」核对地址后重试。",
        ),
        "recovery.access_denied" => (
            "Access to the local service was denied. Check the address and access credentials in Connection diagnostics, then retry.",
            "无法访问本地服务。请通过「连接诊断」核对地址，并检查访问凭据与文件权限后重试。",
        ),
        "recovery.timeout" => (
            "The local service did not respond in time. Check that it is running, then retry.",
            "本地服务未在规定时间内响应。检查服务是否运行后重试。",
        ),
        "recovery.connect_help" => (
            "Could not connect to the local service. Open Connection diagnostics for the exact error and address, then retry.",
            "无法连接本地服务。通过「连接诊断」查看具体错误与地址，排除问题后重试。",
        ),
        "recovery.attempt_failed" => ("Connection attempt {} failed", "第 {} 次连接失败"),
        "recovery.retry" => ("Retry connection", "重试连接"),
        "recovery.diagnostics" => ("Connection diagnostics", "连接诊断"),
        "recovery.permissions" => ("View permissions", "查看权限与审批"),
        "recovery.details" => ("Technical details", "展开技术详情"),
        "recovery.hide_details" => ("Hide technical details", "收起技术详情"),
        "recovery.terminal_read_only" => (
            "Read-only mode cannot start a terminal. You can keep reading project files. To run commands, review Permissions and approvals first.",
            "只读模式不能启动终端。你可以继续阅读项目文件；如需执行命令，请先查看「权限与审批」。",
        ),
        "recovery.terminal_read_only_unknown" => (
            "Read-only mode cannot start a terminal. Permissions could not be loaded. Check Connection diagnostics and reconnect before reviewing approval settings.",
            "只读模式不能启动终端。当前无法加载审批设置，请通过「连接诊断」检查并重新连接，再查看审批设置。",
        ),
        "recovery.terminal_failed" => (
            "The terminal operation failed. Check the technical details and terminal settings, then retry the action. Your input is kept.",
            "终端操作失败。请查看技术详情并检查终端设置，再重试原操作。输入内容已保留。",
        ),
        "recovery.terminal_offline" => (
            "The terminal needs a connection. Use Retry connection above the conversation; existing output is kept.",
            "终端需要连接本地服务。请在对话上方重试连接，已有输出会保留。",
        ),
        "recovery.terminal_project" => (
            "Select a project in the sidebar before starting a terminal.",
            "请先在侧栏选择项目，再启动终端。",
        ),
        "recovery.terminal_starting" => ("Starting terminal…", "正在启动终端…"),
        "recovery.terminal_exited" => ("Terminal exited.", "终端已退出。"),
        "recovery.terminal_stopped" => ("Terminal stopped.", "终端已停止。"),
        "recovery.terminal_exit_failed" => ("Terminal exited with an error.", "终端异常退出。"),
        "recovery.model_offline" => ("Model · not connected", "模型 · 未连接"),
        "recovery.model_failed" => ("Model · connection failed", "模型 · 连接失败"),
        "connection.connecting" => ("Connecting…", "连接中…"),
        "connection.connected" => ("Connected · {}", "已连接 · {}"),
        "connection.disconnected" => ("Disconnected · {}", "已断开 · {}"),
        "connection.failed" => ("Connect failed · {}", "连接失败 · {}"),
        "resume.replay" => ("Replay · {}–{}", "重放 · {}–{}"),
        "resume.snapshot_required" => ("Snapshot required · from {}", "需要快照 · 从 {} 开始"),
        "resume.up_to_date" => ("Up to date · {}", "已是最新 · {}"),
        "date.today" => ("Today", "今天"),
        "date.yesterday" => ("Yesterday", "昨天"),
        "date.previous_7_days" => ("Previous 7 days", "最近 7 天"),
        "date.earlier" => ("Earlier", "更早"),
        "live.running" => ("Running", "运行中"),
        "live.needs_input" => ("Needs input", "等待输入"),
        "live.blocked" => ("Blocked", "受阻"),
        "taskrail.unassigned" => ("Unassigned", "未分组"),
        "taskrail.rename" => ("Rename", "重命名"),
        "archive.done" => ("Archived · {}", "已归档 · {}"),
        "archive.kept" => (
            "Content is kept. Undo is available until this window closes.",
            "正文仍保留；关闭此窗口前可撤销。",
        ),
        "archive.undo" => ("Undo archive", "撤销归档"),
        "archive.pending" => ("Updating archive…", "正在更新归档状态…"),
        "archive.failed" => (
            "Archive update could not be confirmed. Reconnect and retry.",
            "归档状态未能确认，请检查连接后重试。",
        ),
        "archive.restored" => ("Task restored", "任务已恢复"),
        "taskrail.archive" => ("Archive", "归档"),
        // ── Workspace chrome · Composer / Input area ──
        "composer.placeholder_running" => (
            "Run in progress — sending is disabled. Cancel remains available.",
            "任务运行中——发送已禁用，仍可取消。",
        ),
        "composer.placeholder_message" => ("Message Pawork…", "给 Pawork 发消息…"),
        "composer.send_tooltip" => (
            "Send message (Enter). Shift+Enter for a new line.",
            "发送消息（Enter），Shift+Enter 换行。",
        ),
        "composer.cancel_ax" => ("Cancel run", "取消运行"),
        "composer.cancel_tooltip" => ("Cancel run (Cmd+.)", "取消运行（Cmd+.）"),
        "composer.cancel_disabled_none" => ("No active run to cancel.", "没有可取消的运行。"),
        "composer.cancel_disabled_disconnected" => {
            ("Cancel needs a live connection.", "取消需要有效连接。")
        }
        "composer.send_disabled_starting" => ("Starting conversation…", "正在开始对话…"),
        "composer.placeholder_waiting" => ("Waiting for connection…", "等待连接…"),
        "composer.placeholder_disconnected" => (
            "Disconnected — click Reconnect before sending.",
            "已断开连接——请先点击重新连接再发送。",
        ),
        "composer.placeholder_connect_failed" => (
            "Connect failed — click Reconnect.",
            "连接失败——请点击重新连接。",
        ),
        "composer.send_disabled_empty" => ("Message is empty.", "消息为空。"),
        "composer.model_tooltip" => ("Select model · {} / {}", "选择模型 · {} / {}"),
        "composer.model_tooltip_none" => ("Select model", "选择模型"),
        "composer.model_loading" => ("Model · loading", "模型 · 加载中"),
        "composer.model_select" => ("Model · select", "模型 · 请选择"),
        "composer.model_disabled_running" => (
            "Model switch is disabled while a run is in progress.",
            "任务运行中不能切换模型。",
        ),
        "composer.model_disabled_loading" => {
            ("Model catalog is still loading.", "模型目录仍在加载。")
        }
        "composer.model_disabled_offline" => (
            "Model switch needs a live connection.",
            "切换模型需要有效连接。",
        ),
        "composer.model_none_available" => ("No enabled models", "无已启用模型"),
        "composer.model_disabled_empty" => (
            "No enabled models on this host. Enable a model in Settings → Models & providers.",
            "此主机没有已启用模型。请在 Settings → Models & providers 启用模型。",
        ),
        "composer.model_menu_empty" => (
            "Enable a model in Settings → Models & providers.",
            "请在 Settings → Models & providers 启用模型。",
        ),
        "composer.model_outside_catalog" => (
            "Current model is outside the connected, enabled catalog. Check it in Manage; the current value is kept.",
            "当前模型未列入已连接且已启用的候选目录。请在管理入口检查，当前值保持不变。",
        ),
        "composer.send_disabled_no_models" => (
            "Sending needs an enabled model. Enable a model in Settings → Models & providers.",
            "发送需要已启用模型。请在 Settings → Models & providers 启用模型。",
        ),
        "composer.workspace_scope" => ("Workspace · {}", "工作区 · {}"),
        "composer.no_project_chip" => ("No project", "无项目"),
        "composer.bind_project" => (
            "Bind a project to read and write files",
            "绑定项目后可读写文件",
        ),
        "composer.project_task" => ("New task in project…", "在项目中新建任务…"),
        "rail.filter_label" => ("Filter · {}", "筛选 · {}"),
        "rail.task_hidden" => (
            "Project filter hides this task from the sidebar; its project is unchanged.",
            "项目筛选已在侧栏隐藏当前任务；任务归属未改变。",
        ),
        "common.add_project" => ("Add project…", "添加项目…"),
        // ── Workspace chrome · Task rail ──
        "rail.reconnect" => ("Retry", "重试"),
        "rail.tooltip_settings" => ("Settings", "设置"),
        "rail.no_tasks" => ("No tasks", "暂无任务"),
        "rail.scope_all_projects" => ("All projects", "所有项目"),
        "rail.connection_local_connected_resume" => {
            ("Local · Connected · {}", "本地 · 已连接 · {}")
        }
        "rail.connection_local_connected" => ("Local · Connected", "本地 · 已连接"),
        "rail.connection_local_connecting" => ("Local · Connecting", "本地 · 连接中"),
        "rail.connection_local_disconnected" => ("Local · Disconnected", "本地 · 已断开"),
        "rail.newtask_available" => ("Create task is available.", "可以创建任务。"),
        "rail.newtask_needs_connection" => (
            "New task needs a live connection.",
            "新建任务需要有效连接。",
        ),
        "rail.newtask_disabled_disconnected" => (
            "New task disabled · disconnected · {}",
            "新建任务不可用 · 连接已断开 · {}",
        ),
        "rail.newtask_disabled_failed" => (
            "New task disabled · connect failed · {}",
            "新建任务不可用 · 连接失败 · {}",
        ),
        "rail.grouping_timeline_view" => ("Timeline view", "时间线视图"),
        "rail.grouping_projects_view" => ("Projects view", "项目视图"),
        "rail.grouping_show_projects" => ("Show projects", "显示项目"),
        "rail.grouping_show_timeline" => ("Show timeline", "显示时间线"),
        // ── Workspace chrome · Timeline / 条目动作 ──
        "timeline.new_task" => ("New task", "新建任务"),
        "timeline.new_task_tooltip" => ("New task (Cmd+N)", "新建任务（Cmd+N）"),
        "timeline.thinking" => ("Thinking", "思考"),
        "timeline.ax_back_to_bottom" => ("Back to bottom", "回到底部"),
        "timeline.copy_code" => ("Copy code", "复制代码"),
        "timeline.code_block" => ("Code", "代码"),
        "timeline.open_link" => ("Open link", "打开链接"),
        "timeline.copy_link" => ("Copy link", "复制链接"),
        "timeline.copy_message" => ("Copy message", "复制正文"),
        "timeline.copied" => ("Copied", "已复制"),
        "timeline.fork_turn" => ("Fork after this turn", "从本回合结束处分叉"),
        "timeline.fork_offline" => ("Reconnect to fork this turn.", "重新连接后可分叉此回合。"),
        "timeline.fork_boundary" => (
            "Use a reply from a finished turn or its footer.",
            "请在已结束回合的回复或页脚处分叉。",
        ),
        "timeline.fork_no_session" => {
            ("Open a task to fork this turn.", "打开任务后可分叉此回合。")
        }
        "timeline.review_changes" => ("Review changes", "查看变更"),
        "rail.tasks" => ("Tasks", "任务"),
        "timeline.empty_task_hint" => (
            "Write a message below to get started.",
            "在下方输入消息，开始这个任务。",
        ),
        "timeline.bind_project" => ("Bind a project", "绑定项目"),
        "timeline.empty_title" => ("Start a conversation", "开始对话"),
        "timeline.empty_hint" => (
            "Type below to start an unassigned conversation, or create a task from the sidebar.",
            "在下方输入即可开始无任务对话，也可从侧栏新建任务。",
        ),
        "tool.status_completed" => ("Completed", "已完成"),
        "tool.in_progress" => ("In progress", "进行中"),
        "tool.generating" => ("Generating", "正在生成"),
        "tool.result_expand" => ("Show full result", "展开全文"),
        "tool.result_collapse" => ("Show less", "收起"),
        // ── Workspace chrome · Composer context meter ──
        "composer.context_meter" => ("Context · — / {}", "上下文 · — / {}"),
        "composer.context_meter_estimate" => ("Last request · {} / {}", "上次请求 · {} / {}"),
        "composer.context_unavailable" => ("Context · unavailable", "上下文 · 不可用"),
        // ── Run 摘要 / 页脚终态（render 与 AX 同源；失败原因取 wire 原文不翻译）──
        "run.ready_for_review" => ("Ready for review", "待审阅"),
        "run.summary_review_desc" => (
            "The run finished. Review the changes from this turn.",
            "运行已完成。请审阅本轮的变更。",
        ),
        "run.footer_completed" => ("Run completed", "运行已完成"),
        "run.phase_started" => ("Run started", "运行已开始"),
        "run.phase_preparing_context" => ("Preparing context", "正在准备上下文"),
        "run.phase_waiting_for_provider" => ("Waiting for provider", "正在等待供应商"),
        "run.phase_streaming_response" => ("Generating response", "正在生成回复"),
        "run.phase_collecting_tool_calls" => ("Collecting tool calls", "正在收集工具调用"),
        "run.phase_waiting_for_approval" => ("Waiting for approval", "正在等待审批"),
        "run.phase_executing_tools" => ("Executing tools", "正在执行工具"),
        "run.phase_appending_tool_results" => ("Appending tool results", "正在追加工具结果"),
        "run.phase_interrupted" => ("Run interrupted", "运行已中断"),
        "run.completed_desc" => ("The run finished.", "运行已完成。"),
        "run.footer_cancelled" => ("Run cancelled", "运行已取消"),
        "run.cancelled_desc" => (
            "The run was cancelled. Output from this turn is preserved.",
            "运行已取消。本轮的输出已保留。",
        ),
        "run.footer_failed" => ("Run failed", "运行失败"),
        "run.failed_desc_fallback" => ("The run failed.", "运行失败。"),
        "run.open_provider_settings" => ("Open provider settings", "打开供应商设置"),
        "run.usage" => ("↑ {input} · ↓ {output}", "↑ {input} · ↓ {output}"),
        "run.tok_s" => ("{} tok/s", "{} tok/s"),
        "run.duration" => ("Duration", "时长"),
        "tool.arguments_missing" => ("Arguments not provided", "未提供参数"),
        "tool.result_missing" => ("Result not provided", "尚无结果数据"),
        "tool.directory_empty" => (
            "Directory {} · 0 entries (empty)",
            "目录 {} · 0 项（空目录）",
        ),
        "tool.result_empty" => ("Empty result", "结果为空"),
        // ── Provider 状态文案（render 与 AX 同源；credential 不出现）──
        "provider.auth_connected" => ("Connected", "已连接"),
        "provider.auth_not_connected" => ("Not connected", "未连接"),
        "provider.auth_connecting" => ("Connecting…", "连接中…"),
        "provider.auth_connection_error" => ("Connection error", "连接错误"),
        "provider.catalog_remote" => ("Remote catalog · fetched {}", "远程目录 · 获取于 {}"),
        "provider.catalog_fallback" => ("Built-in catalog fallback · {}", "内置目录回退 · {}"),
        "provider.catalog_unavailable_error" => ("Catalog unavailable · {}", "目录不可用 · {}"),
        "provider.note_auth_cancelled" => ("Authorization cancelled", "授权已取消"),
        "provider.note_auth_expired" => ("Authorization expired", "授权已过期"),
        "provider.note_connection_removed" => ("Connection removed", "连接已移除"),
        // ── Workspace chrome · 审批卡 ──
        "approval.title" => ("Approval · {}", "审批 · {}"),
        "approval.allow_once" => ("Allow once", "允许一次"),
        "approval.allow_for_run" => ("Allow for run", "允许本次运行"),
        "approval.deny" => ("Deny", "拒绝"),
        "approval.tooltip_allow_once" => (
            "Allow once (Cmd+1 / Cmd+Return)",
            "允许一次（Cmd+1 / Cmd+Return）",
        ),
        "approval.tooltip_allow_for_run" => ("Allow for run (Cmd+2)", "允许本次运行（Cmd+2）"),
        "approval.tooltip_deny" => ("Deny (Cmd+3)", "拒绝（Cmd+3）"),
        "approval.disabled_none_pending" => ("No pending approval.", "没有待处理的审批。"),
        "approval.disabled_needs_connection" => {
            ("Approval needs a live connection.", "审批需要有效连接。")
        }
        // ── Workspace chrome · Changes / Activity / Resources / Inspector ──
        "changes.no_workspace" => ("Select a project", "选择一个项目"),
        "changes.no_workspace_desc" => ("Bind a project to this task to inspect its changes.", "为当前任务绑定项目后即可查看变更。"),
        "changes.session_mismatch" => ("Showing latest-session changes for {}. They do not belong to the active task.", "当前显示最近会话 {} 的变更，不属于正在查看的任务。"),
        "changes.tooltip_refresh" => ("Refresh changes", "刷新变更"),
        "changes.unavailable" => ("Changes unavailable.", "变更不可用。"),
        "changes.unavailable_desc" => (
            "Connect to the Host and open a task to inspect changes.",
            "连接到 Pawork 服务并打开任务后，即可查看变更。",
        ),
        "changes.loading" => ("Loading changes…", "正在加载变更…"),
        "changes.loading_desc" => (
            "Reading the latest session diff.",
            "正在读取最新的会话差异。",
        ),
        "changes.no_active_session" => ("No active session.", "没有活动会话。"),
        "changes.no_active_session_desc" => (
            "Open a task to inspect its changes.",
            "打开任务后即可查看其变更。",
        ),
        "changes.no_latest_result" => (
            "No latest task changes from the Host.",
            "Host 没有返回最近任务的变更。",
        ),
        "changes.no_latest_result_desc" => (
            "This task is open, but the Host has no latest-session diff.",
            "任务已打开，但 Host 最近任务变更为空或不可用。",
        ),
        "changes.scroll_left" => ("Scroll diff left", "向左浏览差异"),
        "changes.scroll_right" => ("Scroll diff right", "向右浏览差异"),
        "changes.empty" => ("No changes in this session yet.", "本次会话还没有变更。"),
        "changes.empty_desc" => (
            "This session has not reported file changes.",
            "该会话尚未报告文件变更。",
        ),
        "changes.diff_select_file" => (
            "Select a file to view its diff.",
            "选择一个文件查看其差异。",
        ),
        "changes.diff_select_file_desc" => (
            "Choose a file above to inspect its diff.",
            "在上方选择一个文件查看其差异。",
        ),
        "changes.diff_loading" => ("Loading diff…", "正在加载差异…"),
        "changes.diff_loading_desc" => (
            "Reading the selected file diff.",
            "正在读取所选文件的差异。",
        ),
        "changes.diff_binary" => ("Binary file — not rendered.", "二进制文件——不渲染。"),
        "changes.diff_no_hunks" => ("No hunks in response.", "响应中没有差异块。"),
        "changes.error_title" => ("Couldn’t load changes", "无法加载变更"),
        "changes.scope_note" => (
            "Host latest-session diff · workspace context is not a filter",
            "最近任务的变更 · 项目筛选不会改变这些结果",
        ),
        "changes.ax_ready" => ("ready · {} files", "已就绪 · {} 个文件"),
        "changes.tab_activity" => ("Activity", "动态"),
        "changes.tab_changes" => ("Changes", "变更"),
        "resources.mcp_title" => ("MCP servers", "MCP 服务器"),
        "resources.ax_scope" => (
            "Run evidence and configured MCP candidates",
            "Run 证据与已配置的 MCP 候选",
        ),
        "resources.ax_ready" => ("ready · {} servers", "已就绪 · {} 个服务器"),
        "resources.title" => ("Resources", "资源"),
        "resources.mcp_candidates" => (
            "Configured candidates only; a Run's actual tools are listed in its request evidence above.",
            "此处仅为配置候选；Run 实际请求的工具范围见上方对应证据。",
        ),
        "resources.reveal_run" => ("Show in Timeline", "在 Timeline 中查看"),
        "resources.reveal_run_hint" => (
            "Open this Run's command result or nearest Timeline evidence.",
            "定位并展开此 Run 的命令结果或最近的 Timeline 证据。",
        ),
        "resources.injected" => ("Rules and injected resources", "规则与已注入资源"),
        "resources.explicit_files" => ("Explicit files and images", "显式文件与图片"),
        "resources.request_tools" => ("Tools in the actual request", "实际请求中的工具"),
        "resources.no_tools" => ("No tools in this request", "本次请求未携带工具"),
        "resources.request_estimate" => ("Last request input estimate", "上次请求输入估算"),
        "resources.estimate_tokens" => ("About {} tokens (estimate, not Provider usage)", "约 {} Token（估算，非 Provider 用量）"),
        "resources.context_status" => ("Context and recovery status", "上下文与恢复状态"),
        "resources.status_complete" => ("complete", "完整"),
        "resources.status_truncated" => ("truncated", "已截断"),
        "resources.status_attached" => ("attached", "已附加"),
        "resources.status_omitted" => ("omitted", "未附加"),
        "resources.compaction" => ("Compaction summary", "压缩摘要"),
        "resources.input_truncated" => ("input preview truncated", "输入预览已截断"),
        "resources.summary_truncated" => ("summary truncated", "摘要已截断"),
        "resources.hard_truncated" => ("Hard truncation dropped {} messages", "硬截断丢弃了 {} 条消息"),
        "resources.over_budget" => ("still over budget", "仍超出预算"),
        "resources.images_trimmed" => ("Trimmed {} observation images / {} bytes", "裁减了 {} 张观测图片 / {} 字节"),
        "resources.checkpoint_failed" => ("Checkpoint snapshot failed; do not assume rollback coverage.", "Checkpoint 快照失败，不能假设已有回滚保障。"),
        "resources.tooltip_refresh" => ("Refresh resources", "刷新资源"),
        "resources.unavailable" => ("Resources unavailable.", "资源不可用。"),
        "resources.unavailable_desc" => (
            "Connect to the Host to inspect MCP resources.",
            "连接到 Pawork 服务后，即可查看 MCP 资源。",
        ),
        "resources.loading" => ("Loading resources…", "正在加载资源…"),
        "resources.loading_desc" => (
            "Reading the current MCP server list.",
            "正在读取当前 MCP 服务器列表。",
        ),
        "resources.empty" => ("No MCP servers configured.", "尚未配置 MCP 服务器。"),
        "resources.empty_desc" => (
            "No server is available from the current Host.",
            "当前 Pawork 服务没有可用的服务器。",
        ),
        "resources.query_error" => ("Resources could not be refreshed. Check the connection and retry.", "资源刷新失败，请检查连接后重试。"),
        "resources.server_error" => ("This MCP server reported an error. Inspect the details to diagnose it.", "此 MCP 服务器报告了错误，可展开详情查看原因。"),
        "resources.retained" => ("Showing the last loaded servers; the list may be out of date.", "保留上次加载的服务器，清单可能已过期。"),
        "resources.details" => ("Show technical details", "展开技术详情"),
        "resources.hide_details" => ("Hide technical details", "收起技术详情"),
        "resources.error_title" => ("Couldn’t load resources", "无法加载资源"),
        // CU-18：Inspector「后台操作」页（computer-use 目标与授权）。
        "computer.title" => ("Computer use", "后台操作"),
        "computer.ax_targets" => ("Computer use targets", "后台操作目标"),
        "computer.ax_idle" => ("idle", "空闲"),
        "computer.ax_loading" => ("loading", "加载中"),
        "computer.ax_ready" => ("ready · {} targets", "已就绪 · {} 个目标"),
        "computer.ax_failed" => ("failed", "失败"),
        "computer.ax_stale" => ("stale", "数据已过期"),
        "inspector.ax_idle" => ("idle", "空闲"),
        "inspector.ax_loading" => ("loading", "加载中"),
        "inspector.ax_failed" => ("failed", "失败"),
        "inspector.ax_stale" => ("stale", "数据已过期"),
        "computer.tooltip_refresh" => ("Refresh targets", "刷新目标"),
        "computer.unavailable" => ("Computer-use targets unavailable.", "后台操作目标不可用。"),
        "computer.unavailable_desc" => (
            "Connect to the Host to inspect computer-use targets.",
            "连接到 Pawork 服务后，即可查看后台操作目标。",
        ),
        "computer.version_required" => ("Host update required.", "需要更新 Pawork 服务。"),
        "computer.version_required_desc" => (
            "This Host version does not support computer-use targets (GUI API 1.27).",
            "当前 Pawork 服务版本不支持后台操作目标（GUI API 1.27）。",
        ),
        "computer.no_task" => ("No task selected.", "未选择任务。"),
        "computer.no_task_desc" => (
            "Open a task to inspect its computer-use targets.",
            "打开一个任务后，即可查看它的后台操作目标。",
        ),
        "computer.no_workspace" => ("Task is not bound to a project.", "任务未绑定项目。"),
        "computer.no_workspace_desc" => (
            "Computer-use targets only exist for tasks bound to a project.",
            "只有绑定项目的任务才会有后台操作目标。",
        ),
        "computer.no_run" => ("No run is active.", "当前没有运行中的 run。"),
        "computer.no_run_desc" => (
            "Targets appear here while a run registers them.",
            "run 登记目标后会显示在这里。",
        ),
        "computer.empty" => ("No computer-use targets.", "暂无后台操作目标。"),
        "computer.empty_desc" => (
            "The active run has not registered any application or website target.",
            "当前 run 尚未登记任何应用或网站目标。",
        ),
        "computer.loading" => ("Loading targets…", "正在加载目标…"),
        "computer.loading_desc" => (
            "Reading the current computer-use target list.",
            "正在读取当前后台操作目标列表。",
        ),
        "computer.error_title" => ("Couldn’t load targets", "无法加载目标"),
        "computer.grant_none" => ("Not authorized", "未授权"),
        "computer.grant_once" => ("Allowed once", "允许一次"),
        "computer.grant_for_run" => ("Allowed for this run", "本 run 已允许"),
        "computer.allow_once" => ("Allow once", "允许一次"),
        "computer.allow_for_run" => ("Allow for this run", "本 run 允许"),
        "computer.revoke" => ("Revoke", "撤销"),
        "computer.bound_window" => ("Window bound", "已绑定窗口"),
        "computer.occupied_other" => ("Occupied by another run", "被其他 run 占用"),
        "computer.paused" => ("Paused by user takeover", "用户接管已暂停"),
        "computer.cap_supported" => ("supported", "支持"),
        "computer.cap_unverified" => ("unverified", "未验证"),
        "computer.cap_unsupported" => ("unsupported", "不支持"),
        "computer.minimized_none" => (
            "No action is supported while minimized.",
            "最小化时没有可用动作。",
        ),
        "computer.minimized_some" => ("While minimized: {}", "最小化时可用：{}"),
        // 原生调用由 Host 进程执行：权限检查落在运行 Host 的应用上，
        // 给目标应用授权不能解决问题。
        "computer.permission_note" => (
            "Some capabilities are unverified. Background actions run in the Pawork Host process: in System Settings → Privacy & Security → Screen Recording and Accessibility, enable the app running the Host (Pawork, or the terminal that launched it).",
            "部分能力未验证。后台操作由 Pawork Host 进程执行：请在 系统设置 → 隐私与安全性 → 屏幕录制 与 辅助功能 中，为运行 Host 的应用（Pawork 或启动它的终端）开启权限。",
        ),
        "computer.scope_note" => (
            "Grants apply to the current run only, are never persisted, and revoking stops background control immediately.",
            "授权仅对当前 run 生效、永不持久化；撤销会立即停止后台操作。",
        ),
        "computer.family_appkit" => ("AppKit app", "AppKit 应用"),
        "computer.family_chromium" => ("Chromium app", "Chromium 应用"),
        "computer.family_browser" => ("Browser", "浏览器"),
        "computer.website_in" => ("in {}", "于 {}"),
        "computer.action_capture_window" => ("capture window", "窗口截图"),
        "computer.action_ax_read" => ("AX read", "AX 读取"),
        "computer.action_ax_semantic_write" => ("AX semantic write", "AX 语义写入"),
        "computer.action_ax_press" => ("AX press", "AX 按压"),
        "computer.action_targeted_keys" => ("targeted keys", "定向按键"),
        "computer.action_menu_shortcut" => ("menu shortcut", "菜单快捷键"),
        "computer.action_menubar_press" => ("menubar press", "菜单栏按压"),
        "computer.action_pointer" => ("pointer", "指针"),
        "computer.action_window_move" => ("window move", "窗口移动"),
        "computer.action_window_resize" => ("window resize", "窗口缩放"),
        "computer.action_failed" => ("Action failed", "操作失败"),
        "computer.action_unavailable" => (
            "action unavailable · not connected or unsupported Host",
            "操作不可用 · 未连接或服务不支持",
        ),
        "computer.stop_task" => ("Stop task", "停止任务"),
        "computer.stop_run" => ("run {}", "run {}"),
        "computer.stop_dispatching" => ("Stopping task", "正在停止任务"),
        "computer.stop_confirming" => (
            "Stop accepted · waiting for run to end",
            "停止已受理 · 等待 run 终止确认",
        ),
        "computer.stop_confirming_note" => (
            "Stop rejected: {} · re-checking current state",
            "停止命令被拒：{} · 正在核对当前状态",
        ),
        "computer.stop_stopped" => (
            "Task stopped · run reached terminal state",
            "任务已停止 · run 已终止",
        ),
        "computer.stop_observe_failed" => (
            "Stop sent, status check failed: {} · refresh to retry",
            "停止已派出，状态核对失败：{} · 可刷新重试",
        ),
        "computer.stop_unknown" => (
            "Stop outcome unknown · connection lost before confirmation",
            "停止结果未知 · 确认前连接中断",
        ),
        "computer.observations_title" => ("Observation evidence", "观测证据"),
        "computer.observations_count" => ("{} observations", "{} 条观测"),
        "computer.observations_loading" => ("Loading observations…", "正在加载观测…"),
        "computer.observations_failed" => ("Couldn’t load observations", "无法加载观测"),
        "computer.observations_empty" => (
            "No observation evidence yet.",
            "暂无观测证据。",
        ),
        "computer.observations_truncated" => (
            "Only the most recent observations are listed.",
            "仅列出最近的观测记录。",
        ),
        "computer.observations_hidden" => (
            "{} earlier observations not shown.",
            "更早的 {} 条观测未展开。",
        ),
        "computer.observation_current" => ("Latest", "当前"),
        "computer.observation_history" => ("History", "历史"),
        "computer.observation_view" => ("View screenshot", "查看截图"),
        "computer.observation_retry" => ("Retry", "重试"),
        "computer.observation_loading" => (
            "Loading screenshot · {} / {}",
            "正在加载截图 · {} / {}",
        ),
        "computer.observation_load_failed" => (
            "Couldn’t load screenshot",
            "无法加载截图",
        ),
        "computer.observation_corrupt" => (
            "Screenshot data failed integrity checks.",
            "截图数据完整性校验失败。",
        ),
        "computer.observation_too_large" => (
            "Screenshot exceeds the preview size budget.",
            "截图超出预览尺寸预算。",
        ),
        "computer.observation_run" => ("run {}", "run {}"),
        "computer.observation_selected" => ("Selected", "已选中"),
        "common.stale_data" => ("Stale data", "旧数据"),
        "common.placeholder_no_details" => {
            ("No additional details are available.", "暂无更多详情。")
        }
        "inspector.tab_changes" => ("Changes", "变更"),
        "inspector.tab_terminal" => ("Terminal", "终端"),
        "inspector.tab_resources" => ("Resources", "资源"),
        "inspector.tab_computer" => ("Computer use", "后台操作"),
        "inspector.tab_browser" => ("Browser", "浏览器"),
        "inspector.tab_subagent" => ("Subagents", "子代理"),
        "inspector.browser_hint" => ("Open a website or local preview", "打开网页或本地预览"),
        "browser.address" => ("Website address", "网页地址"),
        "browser.placeholder" => ("Enter a URL or localhost:port", "输入网址或 localhost:端口"),
        "browser.empty" => (
            "Open a page alongside your conversation",
            "在对话旁打开网页",
        ),
        "browser.back" => ("Back", "后退"),
        "browser.forward" => ("Forward", "前进"),
        "browser.reload" => ("Reload", "刷新"),
        "browser.stop" => ("Stop loading", "停止加载"),
        "browser.go" => ("Open address", "打开地址"),
        "browser.loading" => ("Loading…", "正在加载…"),
        "browser.tabs" => ("Tabs", "标签页"),
        "browser.new_tab" => ("New tab", "新建标签页"),
        "browser.tab_close" => ("Close tab", "关闭标签页"),
        "browser.untitled" => ("New Tab", "新标签页"),
        "browser.tab_agent" => ("Agent", "Agent"),
        "inspector.add_tool" => ("Open a tool", "打开工具"),
        "inspector.home_hint" => ("Keep tools beside your conversation", "在对话旁打开工具"),
        "inspector.changes_hint" => ("Inspect file changes and diffs", "查看文件变更与差异"),
        "inspector.terminal_hint" => ("Open a terminal in this project", "在当前项目中新建终端"),
        "inspector.resources_hint" => ("Browse connected MCP resources", "查看已连接的 MCP 资源"),
        "inspector.computer_hint" => (
            "Approve background app and website control",
            "管理后台操作目标与授权",
        ),
        "inspector.subagent_hint" => (
            "Follow subagent conversations",
            "查看子代理对话过程",
        ),
        "inspector.close_tab" => ("Close tab", "关闭标签页"),
        "inspector.panel" => ("Work panel", "工作面板"),
        "inspector.back_to_conversation" => ("Back to conversation", "返回对话"),
        "inspector.return_for_approval" => (
            "Return to the conversation to handle the approval",
            "返回对话处理审批",
        ),
        "inspector.terminal_new_tab" => ("Terminal", "终端"),
        "header.tooltip_activity" => ("Activity", "动态"),
        // OPT-4b：折叠态 Header 最右的重开入口（tooltip 与 AX name 同源）。
        "header.tooltip_open_inspector" => ("Open inspector", "打开检查器"),
        // ── Workspace chrome · 状态栏提示 ──
        "status.project_opened" => ("Project opened · {}", "已打开项目 · {}"),
        "status.forked" => ("Forked · {}", "已分叉 · {}"),
        "status.terminal_closed" => ("Terminal closed.", "终端已关闭。"),
        "status.action_failed" => ("{} failed: {}", "{} 失败：{}"),
        "status.open_session_failed" => ("open session failed: {}", "打开会话失败：{}"),
        "status.mcp_remove_failed" => (
            "Could not remove MCP server · {}",
            "无法移除 MCP 服务器 · {}",
        ),
        "status.mcp_test_failed" => ("Could not test MCP server · {}", "无法测试 MCP 服务器 · {}"),
        "status.load_changes_failed" => ("Load changes failed: {}", "加载变更失败：{}"),
        "status.load_diff_failed" => ("Load diff failed: {}", "加载差异失败：{}"),
        "status.load_resources_failed" => ("Load resources failed: {}", "加载资源失败：{}"),
        "status.open_project_needs_connection" => (
            "Opening a project needs a live connection.",
            "打开项目需要有效连接。",
        ),
        "status.choose_project_folder" => ("Choose a project folder…", "选择一个项目文件夹…"),
        "status.open_project_prompt" => ("Open Project", "打开项目"),
        "status.opening_project" => ("Opening project…", "正在打开项目…"),
        "status.open_project_cancelled" => ("Open project cancelled.", "已取消打开项目。"),
        "status.open_project_failed" => ("Open project failed: {}", "打开项目失败：{}"),
        "status.no_task_attention" => ("No task needs attention.", "没有需要关注的任务。"),
        "status.changes_not_available" => {
            ("Changes data is not available yet.", "变更数据还不可用。")
        }
        "status.text_scale" => ("Text size · {}%", "字号 · {}%"),
        "status.language" => ("Language · {}", "语言 · {}"),
        _ => (key, key),
    };
    if lang == Language::Chinese {
        zh
    } else {
        en
    }
}

/// 纯函数：双占位符模板按序替换，不读全局状态。
fn localize_t2(key: &'static str, first: &str, second: &str, lang: Language) -> String {
    localize(key, lang)
        .replacen("{}", first, 1)
        .replacen("{}", second, 1)
}

/// 纯函数：目录概览文案。English 按可数名词处理单复数，中文用量词。
fn localize_catalog_overview(model_count: usize, lang: Language) -> String {
    if model_count == 0 {
        return localize("settings.providers.catalog_available", lang).to_string();
    }
    if lang == Language::Chinese {
        format!("{model_count} 个模型")
    } else {
        format!(
            "{model_count} model{}",
            if model_count == 1 { "" } else { "s" }
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 默认 English 是既有测试与 AX 断言的前提；显式钉住。
    /// 测试不写全局 language：避免与并行 bin 测试经 t() 竞态。
    #[test]
    fn default_language_is_english() {
        assert_eq!(language(), Language::English);
        assert_eq!(t("settings.appearance.language"), "Language");
    }

    /// 纯函数覆盖两种语言与未知 key 回退（漏译可见）；数据内容不经 t()，不受影响。
    #[test]
    fn localize_covers_both_languages_and_unknown_key() {
        assert_eq!(
            localize("settings.appearance.language", Language::English),
            "Language"
        );
        assert_eq!(
            localize("settings.appearance.language", Language::Chinese),
            "语言"
        );
        assert_eq!(localize("no.such.key", Language::Chinese), "no.such.key");
        for (key, zh) in [
            ("timeline.you", "你"),
            ("timeline.new_title", "新任务"),
            ("changes.files", "文件"),
            ("changes.summary", "摘要"),
            ("tool.group_completed", "已完成"),
            ("computer.stop_task", "停止任务"),
            ("composer.cancel_ax", "取消运行"),
            ("computer.ax_targets", "后台操作目标"),
            ("computer.ax_ready", "已就绪 · {} 个目标"),
            ("changes.ax_ready", "已就绪 · {} 个文件"),
            ("resources.ax_scope", "Run 证据与已配置的 MCP 候选"),
            ("inspector.ax_stale", "数据已过期"),
            ("inspector.panel", "工作面板"),
            ("inspector.back_to_conversation", "返回对话"),
            ("inspector.return_for_approval", "返回对话处理审批"),
            ("timeline.code_block", "代码"),
            ("run.open_provider_settings", "打开供应商设置"),
            ("run.duration", "时长"),
            ("run.usage", "↑ {input} · ↓ {output}"),
        ] {
            assert_eq!(localize(key, Language::Chinese), zh);
            assert_ne!(localize(key, Language::English), key);
        }
        assert_eq!(session_title("user title"), "user title");
    }

    /// AX press 派发的反查映射：两个语言 id 往返一致，未知 id fail-closed。
    /// 纯函数断言，不写全局语言（与并行 bin 测试的 t() 竞态约束一致）。
    #[test]
    fn language_from_identifier_round_trips_and_rejects_unknown() {
        for language in LANGUAGES {
            assert_eq!(
                language_from_identifier(language.identifier()),
                Some(language)
            );
        }
        assert_eq!(language_from_identifier("settings-language-fr"), None);
        assert_eq!(language_from_identifier("settings-text-scale-100"), None);
    }

    /// cfg(test) 的语言态是线程局部。别的线程读到默认 English，
    /// 也不能把本线程改掉。生产构建仍是进程全局 AtomicU8，这条测试覆盖不到。
    #[test]
    fn language_stays_on_the_calling_thread() {
        struct Reset(Language);
        impl Drop for Reset {
            fn drop(&mut self) {
                set_language(self.0);
            }
        }
        let _reset = Reset(language());
        set_language(Language::Chinese);

        let started = std::sync::Arc::new(std::sync::Barrier::new(2));
        let started_worker = std::sync::Arc::clone(&started);
        let (sender, receiver) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            started_worker.wait();
            let seen = language();
            set_language(Language::English);
            sender.send(seen).expect("send seen language");
        });
        started.wait();
        assert_eq!(receiver.recv().expect("worker language"), Language::English);
        worker.join().expect("language thread");
        assert_eq!(language(), Language::Chinese);
        assert_eq!(t("settings.search.empty"), "没有匹配的设置");
    }
}
