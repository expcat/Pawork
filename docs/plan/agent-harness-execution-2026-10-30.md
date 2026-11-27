# Agent / Harness 优化执行记录

> 用户于 2026-10-30 授权按[调研计划](agent-harness-2026-10-29.md)分别开启新对话，逐个执行 R1～R7。R1、R2 使用 **GPT-6 Astra / max**；用户随后授权后续任务可使用 K3.1 Pro，R3 起采用 **Kimi K3.1 Pro / max**（`kimi-code/k3.1-pro`，`thinking=max`）。
> 当前状态以工作区、任务对话实际结果和验证日志为准；创建对话不代表实现或验收完成。
> 执行交付：**R1～R7 均已分别开新对话串行交付并核对证据**。基线中发现的缺陷、条件项与环境 / 人工待验仍按下文保留；没有提交、推送、发布或归档。
> 2026-11-27 基线：上述工作区已合入 main，供全量代码扫描使用。归档仍未进行。

所有任务在当前 Pawork 工作区串行执行，前一任务交付并核对结果后再启动下一任务。保留既有未提交改动，不提交、推送或发布；全会话同一时刻只运行一个 Cargo 进程。功能测试的 Provider/model 仍按[验证规格](../spec/verification.md#21-功能测试用模型)使用当次参数，与执行对话的模型配置分开。

| 任务 | 状态 | 执行对话 ID | 结果与证据 |
| --- | --- | --- | --- |
| R1 · 任务基线与外部验收 | 已完成基线交付；真实失败保留 | `01a18892-d4f4-7eb3-8a95-081093389d27` | [基线记录](agent-harness-r1-baseline.md)：T1 / T2 通过，T3 摘要丢失事实，T4 重启审批撞键且有精确字节误报；独立结果与 headless / ACP 测试日志已核对 |
| R2 · 压缩事实与完整工具交互 | 已实现；定向门禁与真实 T3 通过 | `01a188ab-77ef-7310-ba60-a5d9496279eb` | [实施记录](agent-harness-r2-compaction.md)：有界工具事实摘要、完整交互切点与恢复同序；相同六份输入逐字节一致，续做产物精确 40 字节，原事件保留；43 项压缩/恢复、7 项上下文回归及正式构建通过 |
| R3 · Goal 证据与停滞处理 | 已实现；6 项 Goal 定向回归通过 | `01a18a86-5142-7410-b930-574377409a6a` | [实施记录](agent-harness-r3-goal-evidence.md)：持久 Goal→Run 关联、当前 lineage 证据、连续三轮重复暂停、显式恢复新检测区间；源码与实际测试输出已核对，Human 完成权和预算保护保留；GUI 展示归 R6 |
| R4 · 工具 schema 与大输出预算 | 已实现；4 项定向回归与真实对照通过 | `01a18aab-067b-7cf3-92ed-2a8266e80e4d` | [实施记录](agent-harness-r4-tool-output-budget.md)：短预览、会话/lineage/当前 Policy 约束的分页重读及估算诊断。主协调核实实际分片含中部标记；单次样本累计输入 68,742→17,743、峰值下降 88.17%，耗时 24.302→37.640 s；MCP 注册为 0，schema 分支未实施、未验证 |
| R5 · 子代理读写边界 | 已实现；6 项子代理回归与只读审查通过 | `01a18af1-c801-7201-9e1f-94280b80a62e` | [实施记录](agent-harness-r5-subagents.md)：固定四个第一方只读工具，统一检查特殊分流；宽松父 Policy 下九类伪造调用均拒绝、文件无副作用，父能力保留。实际 Cargo 输出已核对，未做真实 Provider 验收；worktree / DAG / 自动合并未激活 |
| R6 · Desktop 上下文与交付证据 | 已实现；定向门禁、正式构建与真窗口复验通过 | `01a18aff-4149-7091-a3f6-8bf7478abfdd` | [实施记录](agent-harness-r6-desktop-evidence.md)：Run 级资源、Context、Timeline 证据定位与 Composer `@` 路径候选已落地；同 session sequence 去重、最新预算及 Return 误发送修复已核对原始测试输出。真实 GLM 主 Run 完成，23,833 字节 artifact 已核；候选复验前后 Run 数均为 (3, 3)。Goal Run cancelled、Human 仍待确认；全仓模糊搜索保留候选 |
| R7 · 定位与索引性能 | 已完成测量与裁决；不改产品实现 | `01a18c30-d29c-7000-b5f9-13595f742c79` | [测量记录](agent-harness-r7-index-performance.md)：临时 harness 的 74 个非自身依赖与产品锁文件逐项一致；5 进程 × 6 次正式 API 扫描，1,334 文件 / 15,650,236 字节，重复扫描中位数 24.112 ms。首进程首扫 524.807 ms，缓存未受控；主协调重算原始 TSV，未证明主要等待或端到端收益，不接 watcher / 新索引 |

## 验收与状态记录

每项交付记录实际改动、验证命令、结果和证据位置，分别说明实现、自动验证、真实验收与阻塞。R4 / R5 / R7 的条件项按测量和真实需求裁决，不能把“没有实现”直接标为通过，也不能为齐功能强行扩建。

R1～R7 已分别创建对话并完成本轮交付，R3 起按用户最新授权使用 Kimi K3.1 Pro / max。R3 仅运行 MockProvider 的 Host 集成回归，未记为真实 Provider 或 Desktop 验收；R4 真实对照仅覆盖一次受控大文本任务，未做 Desktop 验收；R5 使用 MockProvider / 本地模拟 HTTP，未记为真实 Provider 验收。R6 已做真实窗口观察与外部证据核对，Goal Human criterion 未代替用户确认。R7 只对正式扫描 API 作本地实测，模型定位成本与实际 IO 次数未知；没有把“不实施”记成性能提升。调研报告保留实施前快照，已实施行为回写对应 Spec。

条件项继续按原计划裁决：R4 未具备 MCP schema 对照样本；R5 未启用隔离写入、worktree / DAG / 自动 merge，O-06 / O-07 也未修；R6 全仓模糊搜索仍是候选。它们没有因七项对话交付而被标为已实现。

## R1 留存的真实缺陷

- T3 工具事实没有进入摘要、续做失败：已由 R2 修复并用相同输入复验通过，R1 原失败证据保留。真实验证覆盖手动压缩续做，自动触发由定向回归覆盖。
- T4 ACP 权限请求计数跨 Host 从 1 重启，审批命令 id 命中旧持久账本；恢复后审批达到 180 s 上限。此为已确认产品缺陷，R1 仅建基线，尚未修复，不算恢复验收通过。
- T4 模型声称文件含末尾 LF，外部精确字节检查证明没有；后续验收继续检查实际产物，不能仅用 Completed 终态。

2026-11-20 步骤 01 后续：ACP Host 已在两条命令派发入口统一使用 `<connection_id>-<原 acp command_id>`，同连接重试键保持不变，JSON-RPC ID、wire 与审批规则未改。`acp_command_ids_survive_host_reopen` 经真实 CLI adapter、GuiHostAdapter 与 SQLite command ledger 验证两个顺序 Host 重开、resume 后复用请求及权限数字 ID：第二轮产生不同 Run、成功工具结果与唯一完成终态，文件精确含末尾 LF，复用 `session/new` ID 也创建不同会话。该定向回归及 ACP floor / fixtures 43 项均通过；真实进程与 Provider 的 T4 复验仍待做，不改写 R1 原失败结果。

Validated: 分项记录所列定向回归、`./scripts/build.sh` 和实际输出已核对；R2 同输入真实续做、R4 真实单样本对照、R6 真窗口 / 路由 / artifact、R7 对齐依赖后的原始 TSV 已独立核查；2026-11-20 运行 `cargo test --offline -p pawork-cli --lib acp_command_ids_survive_host_reopen` 与 `cargo test --offline -p pawork-acp --test acp_floor --test acp_fixtures` 通过；文档相对链接存在性与 `git diff --check` 通过。

Targeted regressions: 压缩 / 恢复、Goal 可信证据与停滞、分页重读权限、子代理只读边界、Desktop 诊断与 Composer，以及 ACP 跨 Host / SQLite 重开的命令幂等与审批执行；具体目标、feature 和未验证范围见各分项记录。

Full workspace gate: NOT RUN（当前未设置全量门禁）。
