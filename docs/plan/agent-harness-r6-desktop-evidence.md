# R6 · Desktop 上下文来源与交付证据

日期：2026-10-30。按[调研计划 R6](agent-harness-2026-10-29.md#r6--让用户看清上下文与交付依据)完成 Desktop 上下文来源、Timeline 交付证据与诚实状态展示。保留 R1～R5 未提交改动，不修改 ROADMAP、调研报告或执行记录。

| 状态 | 结论 |
| --- | --- |
| 已实现 | Run 级资源 / 请求诊断、Timeline 证据定位、Context 匹配、checkpoint 范围说明、Goal 人工待确认展示与 Composer `@` 项目文件候选 |
| 自动门禁 | 受影响 Desktop / App / Engine / Protocol 定向检查及正式 build 通过 |
| 真窗口观察 | 使用正式 Provider 与签名平行 bundle 完成主 Run、Resources、Timeline、Changes、Context、Goal 和 Composer `@` 候选观察 |
| 人工事项 | Goal 的 Human criterion 仍为待确认；未代替用户确认 |
| 发布与归档 | 未提交、未推送、未发布、未归档 |
| 阻塞 | R6 主路径无阻塞；R1 / T4 的 ACP 重启审批缺陷保留未修 |

## 1. 实现与边界

App 在 GUI RunStart 完成附件展开后，从 canonical `ContentPart` 提取显式文件 / 图片事实，排除与原始正文相同的首个 Text part，避免用户手写的附件标记冒充资源。`TurnContext.explicit_resources` 将 kind / resource_id / status 交给 Engine；`resources.explicit_files` 记录实际状态。非 degrade JSON Diagnostic details 增加 `source_run_id`，Goal 跟踪事件仍用 details.run_id 指向实际 Goal Run。`context.request_budget` 记录 provider、model、实际请求 tool_names 和输入估算。

Desktop 将 live 与已加载历史按同会话 stream_sequence 去重，即使两侧 event_id 不同也不重复；只接收 Run 证据 code，诊断仍关联实际 Run。`context.request_budget` 每个 Run 只保留最新值，晚到旧 history 不覆盖新 live。Resources 分 Run 展示注入资源、显式附件、实际请求工具、输入估算，以及压缩 / 降级、硬截断、图片裁剪与 checkpoint 失败；MCP 另列为配置候选，不冒充 Run 工具范围。「在 Timeline 中查看」优先定位该 Run 的 `run_command` 结果，展开工具组 / 结果、关闭 Inspector 并停止跟随，指针、Enter、Space 与 AX 共用路径。

Context meter 只组合 provider/model 匹配的最近请求估算与同项 catalog window。Changes Summary 明确 checkpoint 仅覆盖 `write_file` / `edit_file` / `apply_patch`，Git diff 不是 checkpoint 覆盖证明。Goal criterion 摘要保留 Auto / Human 与 confirmed / pending，Human completion 权仍在用户。

Composer `@` 候选复用 GUI API 1.19 `workspace_files`，按目录查询并本地过滤；目录下钻与精确文件引用共用键盘、指针和 AX 路径。候选使用独立状态与 epoch，切任务后拒绝旧回执；macOS Return 在 root key_down 和正式 `SendMessage` 入口都只选择候选，不发送 Run。

没有新增 Protocol 命令、事件变体、wire / storage schema、生产依赖或测试框架。R6 源码写入集为：

- Engine：[context/mod.rs](../../crates/engine/src/context/mod.rs)、[lib.rs](../../crates/engine/src/lib.rs)、[tool_loop/mod.rs](../../crates/engine/src/tool_loop/mod.rs)、[tool_loop/compaction.rs](../../crates/engine/src/tool_loop/compaction.rs) 及既有工具循环测试。
- App：[app_core.rs](../../crates/app/src/app_core.rs)、[services/run.rs](../../crates/app/src/services/run.rs)、[gui_host/events.rs](../../crates/app/src/gui_host/events.rs)、[gui_host/handlers/run_start.rs](../../crates/app/src/gui_host/handlers/run_start.rs)。
- Desktop：[projection](../../apps/desktop/src/projection)、[resources.rs](../../apps/desktop/src/ui/resources.rs)、[changes.rs](../../apps/desktop/src/ui/changes.rs)、[goal.rs](../../apps/desktop/src/ui/goal.rs)、[i18n.rs](../../apps/desktop/src/ui/i18n.rs)、[controller/files.rs](../../apps/desktop/src/controller/files.rs)、[input_area.rs](../../apps/desktop/src/ui/input_area.rs)、[menus.rs](../../apps/desktop/src/ui/menus.rs) 与既有 accessibility 路由 / 测试。
- 文档：[Desktop Spec](../spec/crates/desktop.md)、[App Spec](../spec/crates/app.md)、[Engine Spec](../spec/crates/engine.md)、[GUI 设计](../gui-design.md)与本记录。

工作区 diff 同时含 R1～R5 与协调任务改动，不能把总 diff 当作 R6 独立写入集。

## 2. 自动验证

以下命令均已通过；Cargo 全程串行并保留 kache：

```bash
cargo check --offline -p pawork-desktop --features gpui/runtime_shaders
cargo test --offline --bins -p pawork-desktop --features gpui/runtime_shaders resources_reveal_run_evidence_across_pointer_keyboard_and_ax
cargo test --offline --bins -p pawork-desktop --features gpui/runtime_shaders context_meter_uses_catalog_window_and_stays_honest
cargo test --offline --bins -p pawork-desktop --features gpui/runtime_shaders tool_summaries_follow_projected_facts_across_pointer_keyboard_and_ax
cargo test --offline --bins -p pawork-desktop --features gpui/runtime_shaders criteria_summary_preserves_human_confirmation_ownership
cargo test --offline --bins -p pawork-desktop --features gpui/runtime_shaders run_diagnostics_join_live_history_and_goal_without_active_run_guessing
cargo test --offline --bins -p pawork-desktop --features gpui/runtime_shaders composer_at_candidates_work_across_keyboard_pointer_and_ax
cargo test --offline --bins -p pawork-desktop --features gpui/runtime_shaders composer_layout_keeps_controls_in_card_and_ax_aligned
cargo test --offline -p pawork-protocol --test projection_golden
cargo test --offline --lib -p pawork-app --features ui-fixture gui_host::events::tests::
cargo test --offline --lib -p pawork-app --features ui-fixture explicit_resources_use_host_parts_not_marker_like_user_text
cargo test --offline --lib -p pawork-engine injected_layers_prepend_system_and_emit_diagnostic
./scripts/build.sh
cargo fmt --all
git diff --check
```

Protocol projection golden 为 9 passed；App diagnostic events 为 7 passed。其余过滤目标均通过。正式构建产物 SHA-256：

```text
pawork          bf62552659e8aba24be4857141fb4e00ba471ca3f2bad2d7e144ab3397a72134
pawork-desktop  591b1820764ede1fb2da5de156af3928b0dc7ff9bc4d34c3aa7b9eccf994b37d
```

定向回归覆盖显式资源真实来源与状态、Diagnostic Run 归属、live / history 去重、实际请求 provider/model/tool_names、Context 未知与跨模型边界、四通道 Timeline 定位、工具结果事实、checkpoint 范围说明和 Human 待确认。Protocol golden 证明既有投影契约未静默变化；未运行全 workspace 门禁。

## 3. 真窗口设置与实际路由

签名平行 bundle 为 `/tmp/pawork-r6-20261030/Pawork-r6.app`，`codesign --verify --deep --strict` 通过。Desktop 与 Host 实例均为 `r6-20261030`：

```bash
target/debug/pawork --instance r6-20261030 \
  --provider glm-coding --model glm-5.3 \
  --approval-mode never-ask --trust-workspaces gui serve
```

socket 为 `/Users/wangyizhe/.pawork/pawork-gui-r6-20261030.sock`，数据库为 `/Users/wangyizhe/.pawork/r6-20261030/session.db`。正式配置中的 `glm-coding` 未禁用且没有 base_url 覆盖，catalog 识别 `glm-5.3` 的 1,000,000-token window。

持久 `provider_request_started` 与 run 投影独立核对如下，原始汇总保留在 `/tmp/pawork-r6-20261030/route-and-runs.txt`：

| Run | Provider / model | 请求数 | 终态 |
| --- | --- | ---: | --- |
| `run-gui-b8b4-18e3367de34bd0f0-2` | `glm-coding / glm-5.3` | 2 | completed |
| `run-gui-b8b4-18e336d2e302cce8-5` | `glm-coding / glm-5.3` | 1 | cancelled |

## 4. 主 Run 真窗口观察

会话 `ses-b8b4-18e33675ca8be260-1` 的主 Run 显式引用 `@crates/engine/src/context/mod.rs`。模型实际调用 `read_file` 与一次 `run_command`；命令产生 700 行标记和末尾 `R6_CONTEXT_EVIDENCE_END_20261030`，Run 成功结束。

真窗口中逐项观察到：

- Resources 显示 `AGENTS.md · 19953 B`，显式文件 `crates/engine/src/context/mod.rs · 完整`，以及实际请求工具和估算 `16510` 输入 token。
- MCP `echo` 独立显示为失败的配置候选。这是该环境的服务状态，不计为 R6 Run 证据或回归。
- 「在 Timeline 中查看」关闭 Inspector，展开正确的双工具组和 `run_command` 结果，并显示「回到底部」。
- Timeline 显示 artifact 引用、`captured_bytes=23833`、`preview_truncated=true`、`source_truncated=false`、`success=true`、`exit_code=0`，没有把预览截断写成源输出截断。
- Changes 显示 0 个任务文件；Summary 明示 checkpoint 三种写工具覆盖范围与 Git diff 的区别。
- Context 显示 `上次请求 · 16510 / 1000000`，provider/model 与窗口来源一致。

artifact 独立读取路径为 `/Users/wangyizhe/.pawork/r6-20261030/artifacts/blobs/5b/0c/5b0cb0da9ec9aeb89b5c7a8942cfe13bd5a2ad2435903c55f34716f97b4a6fe7`。文件为 23,833 字节，含恰好 700 行标记，末尾为 `R6_CONTEXT_EVIDENCE_END_20261030`。窗口截图只在内联 CUA 中检查，未写入仓库。

## 5. Composer `@` 候选真窗口复验

首次平行 bundle 暴露 macOS Return key equivalent 绕过 root key_down、把 `@docs` 误发送的问题；对应 `run-gui-b8b4-18e34431c1fa9af0-9` 已取消，不计为通过证据。修复让正式 `SendMessage` 入口消费候选，并用 `dispatch_action` 加入既有 GPUI 主路径后，使用 `/tmp/pawork-r6-at2-20261030/Pawork-r6-at2.app`（PID 56315，codesign 验证通过）复验。

修复后窗口中，`@docs` 按 Return 得到 `@"docs/` 并展示真实目录项；目录内过滤 `gui` 后，指针插入 `@"docs/gui-design.md" `。加号菜单「引用项目文件」与 AX Press 分别打开候选并插入 `@"README.md" `。主协调在同一窗口独立用 Return 选择 `gui-design.md`，同样成功。两次复验前后持久 `runs` 与非空 `completed_at` 均为 `(3, 3)`，没有新增 Run；验收草稿已清空。

## 6. Goal 与待人工事项

Goal Run `run-gui-b8b4-18e336d2e302cce8-5` 的人工标准为「人工确认 Resources、Timeline 与 Changes 证据」。窗口显示 `criterion-1 · 人工 · 待确认`。该 Run 的真实终态是 `cancelled`：Goal 暂停在 `1/1` 轮、`0/4000` token，并提示「上一轮已停止，请查看结果后再恢复。」

因此本记录只确认 R6 真窗口观察路径可行，不宣称 Goal Run 成功，也不把 Human criterion 记为已确认。用户最终人工签字未另行记录。

## 7. 保留问题

R1 / T4 的 ACP 重启审批缺陷仍未解决：每个 ACP actor 的权限 ID 从 1 重新计数，生成的 `acp-permission-N` 与持久 command ledger 旧键冲突；重启后的新审批拿到旧响应重放，工具没有进入执行，恢复流程最终超时。R6 没有修改 ACP、审批 wire 或幂等账本，不能用本轮 Desktop / Protocol 绿灯覆盖该缺陷。详细三重证据见 [R1 基线](agent-harness-r1-baseline.md#t4--审批取消重启恢复)。

R6 不新增 stage / hunk、提交、推送或发布能力；这些仍按 BK-GIT-02 和用户授权另行评估。

Validated: 上述 Desktop check 与 7 个定向过滤、Protocol projection_golden（9 passed）、App events（7 passed）与显式资源过滤、Engine 注入 / 显式资源 / 请求预算过滤、`./scripts/build.sh`、`cargo fmt --all`、`git diff --check`；签名 bundle、实际路由、artifact 与真窗口观察另见第 3～6 节。

Targeted regressions: 显式资源来源 / 状态、Run 诊断关联与去重、provider/model/tool_names 与 Context 匹配、四通道 Timeline 证据定位、工具结果与截断事实、checkpoint 范围、Goal Human 完成权、Composer 目录 / 文件候选与 SendMessage key equivalent、旧回执拒绝；真实 GLM 主 Run 与取消 Goal Run 分别记录。

Full workspace gate: NOT RUN（当前未设置全量门禁）。
