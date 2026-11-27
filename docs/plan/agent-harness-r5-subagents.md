# R5 · 子代理读写边界

日期：2026-10-30。范围是共享工作区的只读子代理首个切片，保留 R1～R4 未提交改动，不修改主协调持有的 ROADMAP、调研报告与执行记录。

## 已实现

- 子代理用于并行研究、定位与审查，写任务由父会话串行执行。spawn 时在现有父子权限交集上再应用固定只读上限；全局 `[subagents]` 默认权限与普通父 Run 未改。
- child 每个模型请求最多暴露 `read_file`、`find_files`、`list_directory`、`search_text`。这些是按名称与 `ReadOnly + read_only` 双重确认的第一方内置工具；规则权限可继续收窄，不能恢复写能力。
- child 不暴露写工具、`run_command`、PTY/terminal、browser、computer/native、MCP、hosted web search 或子代理工具。MCP 的 `readOnly` 提示不构成例外；`read_artifact` 也不进入 child 工具表。
- `spawn_agent` 的模型工具描述已明确上述共享工作区与只读行为。
- `SessionLoopCtx` 在 `read_artifact`、子代理工具和共享 scheduler 的所有特殊分流之前检查同一份本轮 descriptors。伪造未暴露调用统一返回 Authorization 拒绝，不能经特殊读取或共享执行器绕过。

改动文件：`crates/app/src/subagents.rs`、`crates/app/src/loop_ctx.rs`、`docs/spec/crates/app.md`、`docs/spec/crates/orchestration.md`，以及本记录。

## 自动验证

最终定向命令：

```bash
cargo test --offline --lib -p pawork-app --features ui-fixture subagents::tests::
```

最终 Cargo 日志结果：`running 6 tests`，`6 passed; 0 failed; 0 ignored; 316 filtered out`。仅有既有 `pawork-computer-use::guest::encode_base64` dead-code 警告与 `block v0.1.6` future-incompat 提示。

主回归 `subagent_result_replays_and_tool_restrictions_cannot_be_bypassed` 使用旧版宽权限默认和 `NeverAsk + trusted workspace`，不依赖父 ReadOnly Policy 兜底。它核对：

- 父请求仍含 `write_file` / `run_command`；child 请求恰好只有四个只读工具，hosted tools 为空。
- child 成功读取原文件；伪造 write、shell、PTY、browser、computer、native、MCP、`read_artifact`、孙代理共九类调用均返回 `this model cannot use this tool`。
- `note.txt` 保持 `original`，shell 标记文件不存在；子结果、完成终态与重启重放保持正确。

同一套件还自动通过取消收子与并发拒绝、展示上限不限制控制、跨供应商模型选择与推理持久化、同 Provider adapter/auth revision 两项回归。禁止孙代理、父子权限交集、持久终态及有预算 Goal 禁 spawn 的生产保护均保留。

格式与差异检查：`rustfmt --edition 2021 crates/app/src/subagents.rs crates/app/src/loop_ctx.rs`；`git diff --check` 通过。

## 真实待验与暂不实施

- 本轮使用 MockProvider 与本地模拟 HTTP，未调用真实 Provider；无 GUI 改动，未做真实窗口验收。自动门禁通过不等于真实模型或 Desktop 人工验收。
- 没有真实并行写需求与测量，因此未接入 worktree、DAG 或自动 merge。只有后续任务证明必须同时修改代码时，才提交具体范围与测量供主协调评估。
- O-06 / O-07 保持未激活前置且未修；库内 task graph、worktree、patch merger 仍不算生产实现。取消、预算与终态继续走现有 Supervisor/App 路径。

阻塞：无。

Validated: `cargo test --offline --lib -p pawork-app --features ui-fixture subagents::tests::`（6 passed）；`git diff --check`。

Targeted regressions: 宽松父 Policy 下默认只读、九类伪造调用拒绝、文件无副作用、结果重放、取消收子、并发上限、跨供应商与 auth revision。

Full workspace gate: NOT RUN（当前未设置全量门禁）。
