# R3 · Goal 证据与停滞处理

2026-10-30，按[调研计划 R3](agent-harness-2026-10-29.md#r3--保留人工完成权补齐证据和停滞处理)完成 Goal 证据关联和有界停滞处理。证据可定位到真实工具或审批事件，连续三轮重复且无新增结果会暂停；Human criterion 完成权、预算保护和重启显式恢复保持不变。

| 状态 | 结论 |
| --- | --- |
| 已实现 | 可信 Goal→Run 关联、可定位证据、三轮停滞暂停、恢复检测区间及不可信证据 prompt 边界 |
| 自动验证 | `pawork-app` 的 Goal 定向测试 6 项通过，Rust 格式检查通过 |
| 真实验收 | 未调用真实 Provider；本轮使用现有 MockProvider 验证 Host 行为 |
| 人工验收 | 未进行 Desktop 真窗口验收，本轮无 GUI 展示改动；展示归 R6 |
| 发布与归档 | 未提交、未推送、未发布、未归档；协调状态由[执行记录](agent-harness-execution-2026-10-30.md)维护者回写 |
| 阻塞 | R3 无未解决阻塞；R1 / T4 的 ACP 重启审批问题不在本轮范围 |

## 1. 实际写入集

工作分支为 `main`，基准 HEAD 为 `a1115fd18c33e3d38716148e671b0002718bf5e9`。保留 R1 / R2 及协调对话的未提交改动，未修改路线图、调研计划、执行记录或 ACP 修复。

| 文件 | 本轮变化 |
| --- | --- |
| [app/src/goal_host.rs](../../crates/app/src/goal_host.rs) | 从可信关联派生证据、构造安全 prompt、识别停滞并保留持久关联 |
| [app/src/gui_host/handlers/goal.rs](../../crates/app/src/gui_host/handlers/goal.rs) | Goal 循环注入证据、终态后持会话槽追加关联、按停滞原因暂停 |
| [app/src/gui_host/tests/run.rs](../../crates/app/src/gui_host/tests/run.rs) | 覆盖三轮暂停、显式恢复、持久终态后的关联、连续序号及重启重放 |
| [App Spec](../spec/crates/app.md) | 同步 Goal 证据、停滞、prompt 边界与验证行为 |
| 本记录 | 实施结果、验证命令与真实边界 |

没有新增生产依赖、事件变体、wire 命令、存储字段或测试框架。既有 `Diagnostic(code="goal.run_started")` 承载 `goal_id + Accepted run_id`。

## 2. 实现与边界

Goal Run 到达持久终态后，Host 持有现有 `SessionSlotGuard` 完成 `next_sequence + append`，避免与流式 Run、Plan 等命令争用同一序号。`goal_progress` 沿当前 lineage 先收集这些显式关联，再读取对应工具与审批事件；手动 Run、兄弟分支和其它 Goal 不提供证据，也不重置停滞。

每项证据保留 `event_id / sequence / run_id / tool_call_id`、最多 240 字符的结果摘要和已有 artifact/截图引用。模型只能以报告中的 `criterion-N` 文本关联实际证据，不能据此完成 Human criterion。Goal prompt 最多带最近 12 项证据，将摘要转为带引号和转义的 JSON 字符串，并标明它是不可信历史数据而非指令或完成裁决。

停滞指纹只包含稳定的动作与结果语义，不包含 tool-call ID、耗时等 metadata。连续 3 个 Goal Run 重复相同失败、拒绝或动作且没有新结果时暂停，原因附最后证据定位；只读调研产生新结果时不会误判。`GoalResumed / GoalSteered` 开启新检测区间并保留旧证据，恢复后不会因旧停滞点立即再次暂停。

既有预算下禁 spawn、Human 完成权、显式暂停/恢复和 Host 重启边界均未改变。证据尚未投射到 Desktop，留待 R6。

## 3. 自动验证

最终代码执行：

```bash
cargo test --offline -p pawork-app --lib goal_

rustfmt --edition 2021 --check \
  crates/app/src/goal_host.rs \
  crates/app/src/gui_host/handlers/goal.rs \
  crates/app/src/gui_host/tests/run.rs
```

Cargo 结果为 6 passed、0 failed，rustfmt 与 `git diff --check` 均通过。覆盖证据定位、artifact/截图引用、prompt 引用/转义与不可信边界、只读新结果、手动 Run 与兄弟分支隔离、第三轮重复失败暂停、显式恢复后的第四个 Run、持久终态后的关联、连续事件序号、重启重放，以及既有预算、Human 完成和重启显式恢复回归。prompt 断言加入现有证据主路径，没有新增测试体系。

Validated: `cargo test --offline -p pawork-app --lib goal_`（6 passed）、3 个 Rust 文件 rustfmt 检查及 `git diff --check`。

Targeted regressions: Goal 证据来源与定位、不可信 prompt 数据、三轮停滞、恢复区间、持久关联与序号、重启重放、预算和 Human 完成边界。

Full workspace gate: NOT RUN（当前未设置全量门禁）。
