# Pawork UI 视觉审查与优化方案（2026-11-08）

状态：四项修复及默认浅色已实现；相关自动回归、构建与真窗口复验已完成，等待用户人工验收。完整 Desktop 套件仍有两个本次范围外失败，详见第 7 节。

## 1. 范围与证据

在 macOS 中文界面、1440×1024 窗口中检查「首页 → 已有任务 → 设置 → 外观」，并补查 150% 字号。六张验收截图保存在：

`/Users/wangyizhe/.codex/visualizations/2026/11/08/01a1b9ce-9f34-7713-b80e-f49ec9839040/`

| 步骤 | 画面 | 健康度 | 主要结论 |
| --- | --- | --- | --- |
| 1 | `01-home.png` | 基本健康 | 首页入口明确、Composer 聚焦清楚；无运行时底栏仍显示占位用量，且重复连接文案。 |
| 2 | `02-conversation.png` | 基本健康 | 用户 / 助手层级和阅读列清楚；底栏与 Run 页脚重复，但完成态底栏在滚动历史时仍有价值，不直接删除。 |
| 3 | `03-settings-providers.png` | 可优化 | 连接状态有文字与圆点双通道；已连接和未连接卡片使用同等表面权重，扫读层级偏弱。 |
| 4 | `04-settings-appearance.png` | 有明确视觉误导 | 只读主题行的空色块像未勾选复选框或缺失图标。字号 / 语言选中态清楚。 |
| 5 | `05-appearance-150.png` | 有明确排版缺陷 | 快捷键说明把中文顿号挤到次行行首；其余内容未见重叠或横向溢出。 |
| 6 | `06-conversation-150.png` | 健康 | 任务栏、正文、Composer 和底栏在 150% 下仍可用，未见遮挡或截断投毒。 |

## 2. 保留的优点

- 深色 token、字号、间距和圆角一致，不另起一套视觉风格。
- 当前项同时使用底色、字重和勾选，连接状态同时使用文字与圆点，不依赖单一颜色。
- Composer 焦点、用户 / 助手消息层级、设置导航分组清楚。
- 现有主题测试已断言 secondary / tertiary / placeholder 在实际表面上的 AA 对比度；本轮不做无依据的整体换色。

## 3. 实施范围

### P1：消除外观页的控件误读

在只读「主题 · 深色」色块内复用现有 `Icon::Appearance`，保留文字、只读语义与 AX，不把它改成可选主题控件，也不新增浅色主题。

写入点：`apps/desktop/src/ui/settings/appearance.rs`。

### P1：修复 150% 快捷键说明断行

把「立即生效 / 重启恢复」与快捷键拆成两条说明；快捷键写成「Cmd+= 放大 · Cmd+- 缩小 · Cmd+0 重置」，避免中文顿号成为行首字符。中英文与 AX 同源更新，不引入新的排版框架。

写入点：`apps/desktop/src/ui/settings/appearance.rs`、`apps/desktop/src/ui/i18n.rs`、`apps/desktop/src/ui/accessibility/settings_appearance.rs`。

### P2：拉开提供商卡片层级

保持现有已连接优先排序、卡片内容、展开交互和 AX 不变；已连接卡沿用 raised 表面，未连接卡退回较弱的基础表面与既有细描边。仅用现有 token 降低未连接组的视觉权重，不降低文字对比度，不增加折叠或筛选状态。

写入点：`apps/desktop/src/ui/settings/providers.rs`。纯颜色调整不新增镜像实现测试。

### P2：移除空闲底栏的无效占位与重复连接

- 没有可展示的 Run 时，不渲染 `↑ — · ↓ — · 时长 —`，AX 也不发布空用量节点。
- StatusBar 右栏只显示持久错误或限时反馈；默认连接状态已由 TaskRail 底行承担。
- 无 Run、项目 / 分支和反馈时隐藏整条 StatusBar；有实际内容时保留。
- 活跃 / 完成 Run 的用量口径与 Timeline 页脚不变，完成态底栏不删除。

写入点：`apps/desktop/src/ui/mod.rs`、`apps/desktop/src/ui/accessibility/app.rs`，并只调整受影响的现有断言。

## 4. 非目标

- 不重做 TaskRail / Timeline / Settings 架构，不换主题、字体或设计系统。
- 不根据一批历史「新任务」标题擅自实现自动命名。
- 不删除完成 Run 的底栏用量，不改变协议、Host、Provider 或数据持久化。
- 不补历史测试体系，不新增生产依赖，不运行真实 Provider。

## 5. 验证与文档

1. 定向运行 `cargo test --offline --bins -p pawork-desktop --features gpui/runtime_shaders`；前序失败先收敛，不扩跑 workspace。
2. 经 `scripts/build.sh` 构建，使用独立 bundle 和独立实例做真窗口复验，避免覆盖正在运行的 bundle。
3. 在 1440×1024 的 100% / 150% 下复核首页、已有任务、Models & providers、Appearance；补查 1080×720，确认无重叠、截断、行首顿号和空 AX 用量。
4. 同批更新 `docs/gui-design.md`、`docs/spec/crates/desktop.md` 与本方案状态；分别记录已实现、自动门禁通过、真窗口验证，不混写成用户已验收。

## 6. 证据限制

本轮只覆盖 macOS 中文深色界面与上述路径；未做 VoiceOver、完整键盘遍历、系统级缩放、其它平台或完整 WCAG 合规结论。截图可证明可见排版与状态，不能单独证明全部交互和辅助技术行为。

## 7. 实施与验证结果（2026-11-08）

### 已实现

- 主题色块复用并居中显示 `Icon::Appearance`，只读主题语义不变。
- 字号生效说明与快捷键拆成两条同源说明，中英文与 AX 同步更新。
- Connected Provider 卡使用 raised 表面，其它状态使用基础表面与既有细描边。
- 空 Run 不再显示占位用量；无 Run、项目 / 分支或反馈时隐藏 StatusBar，完成 Run 的真实用量与 `run-status` 保留。

### 自动回归与构建

- `rustfmt --edition 2021 --check` 检查本次触及的 Rust 文件，通过。
- `cargo test --offline --bins -p pawork-desktop --features gpui/runtime_shaders header_actions_and_disconnect_hierarchy` 通过。
- `cargo test --offline --bins -p pawork-desktop --features gpui/runtime_shaders -- --skip image_reference_preserves_draft_and_requires_project_task --skip surfaces_motion_draws_intermediate_switch_and_inspector` 通过：314 passed，0 failed，2 filtered out。
- `./scripts/build.sh` 通过。真窗口 bundle 内的 Desktop 二进制与该次正式构建产物 SHA-256 一致。
- 首轮完整 Desktop 套件为 313 passed / 3 failed；状态栏断言修复后，其相关测试与上述 314 项回归通过。剩余两项单独复跑仍失败：`ui::files::tests::image_reference_preserves_draft_and_requires_project_task`、`ui::tests::surfaces_motion_draws_intermediate_switch_and_inspector`。二者位于本次四项修复之外的功能路径，未擅自扩大写入集，完整套件不记为通过。
- 未运行真实 Provider，未运行全 workspace 门禁。

### 定向回归追加（2026-11-20）

- `image_reference_preserves_draft_and_requires_project_task` 通过：1 passed，0 failed。用例现在只验收图片引用的项目任务限制、草稿保留和引用插入，不再要求点击 Files 普通文本行写入草稿。
- `surfaces_motion_draws_intermediate_switch_and_inspector` 通过：1 passed，0 failed。用例为投影设置实际 workspace 后，确认 Changes Fetching 骨架的四条布局框及短重绘稳定性。
- 既有 `composer_at_candidates_work_across_keyboard_pointer_and_ax` 与 `resources_reveal_run_evidence_across_pointer_keyboard_and_ax` 分别通过：均为 1 passed，0 failed；继续覆盖普通文本 `@` 候选，以及 Resources 的 Run 证据与 MCP 配置候选区分。
- 本次仅调整上述既有用例与文档，未改生产交互；真窗口人工验收仍待做，未运行全 workspace 门禁。

### 真窗口复验

使用独立 bundle `Pawork-ui-visual-fixes-20261108.app` 与独立实例 `ui-visual-fixes-20261108`，未覆盖正在运行的正式 bundle，源会话库未修改。

- 1440×1024：100% / 150% 均检查首页或空任务、已有完成 Run、Models & providers、Appearance。
- 1080×720：100% 检查上述四类页面；150% 重点检查 Appearance（含滚动后的说明区）与已有完成 Run。
- 空任务没有 `status-bar` / `run-status`；完成 Run 显示真实 `↑ 1376 · ↓ 14` 与 `run-status`。
- 主题图标、两行说明和 Provider 卡片表面层级清楚；本次修复内容未见重叠、异常省略号或行首顿号。
- 后置截图保存在 `/Users/wangyizhe/.codex/visualizations/2026/11/08/01a1b9d7-75b5-72d1-9449-ca25e9df894d/after/`。
- 验收后已恢复中文 100%，关闭验收窗口、结束验收 App 进程并停止独立 Host。

当前为已实现、相关自动回归与真窗口技术复验完成，等待用户人工验收；不记为用户已验收或已归档。

## 8. 默认浅色追加（2026-11-08）

用户随后明确要求「默认改为浅色主题」，覆盖第 3 节 P1 的「不新增浅色主题」与第 4 节的「不换主题」。以上深色审查、实施和验证记录保留为当时事实，不改写成浅色验收证据。

### 实现

- `theme.rs` 新增浅色 palette；`install()` 与测试回退均改为浅色，既有直接 `dark()` 取色调用改为 `light()`。原深色 palette 保留，但不新增主题切换、偏好字段或系统主题检测。
- Appearance 的中英文标题与说明改为当前默认浅色；既有只读图标、字号和语言交互不变。
- 既有文字 / 操作表面对比度测试扩展为同时覆盖浅色与深色 palette。
- [GUI 设计](../gui-design.md)、[Desktop 产品 Spec](../spec/desktop.md) 与 [desktop crate Spec](../spec/crates/desktop.md) 已同步当前行为。

### 自动回归与构建

- `rustfmt --edition 2021 --check` 检查本次浅色取色文件与 `i18n.rs`，通过；`git diff --check` 通过。
- `cargo test --offline --bins -p pawork-desktop --features gpui/runtime_shaders ui::theme::tests` 通过：3 passed。
- `cargo test --offline --bins -p pawork-desktop --features gpui/runtime_shaders -- --skip image_reference_preserves_draft_and_requires_project_task --skip surfaces_motion_draws_intermediate_switch_and_inspector` 通过：314 passed，0 failed，2 filtered out。排除项仍是第 7 节登记的两个范围外失败，完整套件不记为通过。
- `./scripts/build.sh` 通过，未运行真实 Provider 或全 workspace 门禁。

### 真窗口复验

使用独立 bundle `Pawork-light-default-20261108.app` 与既有隔离实例 `ui-visual-fixes-20261108`，bundle 内 Desktop 二进制与本次构建产物 SHA-256 一致。经 CUA 真实像素与 AX 检查 1440×1024 的首页、完成 Run、Models & providers、Appearance，并补查 Appearance 与完成 Run 的 150% 字号：默认浅色在各页一致，正文、辅助文字、选中态、状态色与表面层级清晰，未见残留深色区域或新增异常截断。完成 Run 仍显示真实 `↑ 1376 · ↓ 14`，未发起新 Run。

验收后恢复中文 100%，`desktop.json` 已核对为原始值；验收窗口、App 与独立 Host 已关闭。截图为会话内 CUA 证据，未写入仓库。当前等待用户人工验收，不记为用户已验收或已归档。
