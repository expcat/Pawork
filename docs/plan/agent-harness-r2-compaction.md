# R2 · 压缩事实与完整工具交互

2026-10-30，按[调研计划 R2](agent-harness-2026-10-29.md#r2--压缩保真优先于扩大窗口)完成两个切片。摘要现在提取工具交互中的事实；压缩、硬截断与恢复使用完整交互切点。相同输入的 [R1 / T3](agent-harness-r1-baseline.md#t3--工具事实经长对话压缩后续做) 复跑通过，实际文件与预期逐字节一致。

| 状态 | 结论 |
| --- | --- |
| 已实现 | 有界摘要材料、安全降级诊断、完整工具交互切点、恢复顺序与水位对齐 |
| 自动验证 | 定向 compaction/recovery、上下文限制、Engine/Domain 回归及正式脚本构建通过，详见 §3 |
| 真实验收 | `glm-coding / glm-5.3` 的 CLI + PTY 手动压缩后续做通过；由持久事件和实际文件独立核对 |
| 人工验收 | 未进行 Desktop 真窗口验收，本轮无 GUI 改动；不将 CLI 结果计作 GUI 验收 |
| 发布与归档 | 未提交、未推送、未发布、未归档；协调状态由[执行记录](agent-harness-execution-2026-10-30.md)维护者回写 |
| 阻塞 | R2 无未解决阻塞；R1 / T4 的 ACP 重启审批问题不在本轮范围 |

## 1. 实际写入集

工作分支为 `main`，基准 HEAD 为 `a1115fd18c33e3d38716148e671b0002718bf5e9`。实现以本轮未提交差异为准；复跑 Host 的 SHA256 见 §4。保留原有工作区差异，未修改协调所有的路线图、调研计划与执行记录，也未覆盖 R1 失败证据。

| 文件 | 本轮变化 |
| --- | --- |
| [domain/src/message.rs](../../crates/domain/src/message.rs) | 新增纯函数 `tool_interaction_boundaries`，统一完整交互切点 |
| [engine/tool_loop/compaction.rs](../../crates/engine/src/tool_loop/compaction.rs) | 摘要材料与预算、降级和内部用量诊断、压缩/硬截断边界、返回消息顺序 |
| [app/src/loop_ctx.rs](../../crates/app/src/loop_ctx.rs) | 复用当前 lineage 事件及已有水位，只向 retention 提供当前可见消息 |
| [storage/compaction/retention.rs](../../crates/storage/src/session/compaction/retention.rs) | count/turn 候选切点回退到完整交互边界，保持连续后缀 |
| [engine/tool_loop/tests.rs](../../crates/engine/src/tool_loop/tests.rs) | 扩充现有软限、手动、硬限、取消回归；新增一个必要失败路径测试 |
| [app/src/app_core.rs](../../crates/app/src/app_core.rs) | 更新现有压缩/恢复测试，覆盖并行调用分条返回、二次压缩和重开 store |
| [Domain Spec](../spec/crates/domain.md) | 记录共用纯函数及验证来源 |
| [Engine Spec](../spec/crates/engine.md) | 同步摘要输入、诊断、取消、预算和返回顺序 |
| [App Spec](../spec/crates/app.md) | 同步可见消息、水位、恢复与实际活动分支行为 |
| [Storage Spec](../spec/crates/storage.md) | 同步完整交互 retention，纠正既有事件字段描述 |
| 本记录 | 实施结果、验证命令与 R1 / T3 前后证据 |

没有新增生产依赖、测试框架或 artifact 存储；Message、事件、snapshot 的序列化形状与正式用量/Goal 预算语义不变。

## 2. 实现与边界

### 摘要材料与降级

提取器按角色收集文本、工具名和 JSON 参数、嵌套 ToolResult 的成功/失败及输出、消息/结果中已有的 artifact 引用。图像/视频仅保留实际类型与可用引用，不将二进制或 reasoning 正文复制进摘要，也不虚构多模态内容。固定 System 摘要指令与 User 历史材料分开，明确材料中的工具数据不可信，要求保留用户约束、已完成事实、选定与否决方案、验收码、未完事项及可重读证据。

材料总上限为 16,384 字符，单消息最多 4,096、单项最多 2,048，嵌套深度最多 8；超限保留首尾并显式标记截断。模型窗口已知时按注入的 token 估算器继续缩减各消息份额；连固定指令都容纳不了时不发摘要请求。窗口未知仍为 `None`，不填猜测值。

摘要正文最多收集 8,192 字符。Provider 失败或空结果会丢弃部分正文，改用同一提取器生成的有界预览，明确降级原因和信息损失。取消不进入降级路径：预取消无请求或事件；摘要请求已发出后可记录安全诊断，但不提交压缩。

现有 Diagnostic 通道新增 `context.compaction_summary`，仅记录 `model/fallback/cancelled`、原因枚举、安全 ProviderErrorKind、截断标记、源消息数、估算/预算及可选实际 usage，不记录参数、工具正文或错误字符串。`accounting=diagnostic_only` 表明内部摘要用量不进入正式账本或 Goal 预算。

### 完整交互与恢复

共用函数按 ToolCallId 匹配顶层调用/结果，同条助手消息的并行调用全部取得结果后才闭合。压缩候选切点向前回退，至少保留 `retained_messages` 条；未完成尾组不被切开。硬截断同样只删除完整交互，仍须保留的 System/尾组超过硬限时诊断 `over_budget=true`，不虚报预算满足。硬截断只改变请求副本，不新增持久水位。

Engine 返回顺序改为 `retained tail + summary`，与原有持久事件 sequence 和恢复投影一致；摘要附带“较早历史背景，不替代最近用户请求”的标记。原先 Engine 将摘要置于首部而恢复置于尾部，二次压缩会因此产生不同切点。本轮沿用存储顺序，避免另加投影排序或冻结字段。App 从已经读取的 lineage 事件取得最大 `compacted_through`，过滤旧水位以内的消息后再交给 retention，二次压缩不重新纳入已折叠历史。

原始事件保持 append-only，工作分支继续活动，recovery branch 保留压缩前历史。未修改 Storage 投影实现；同时纠正 Spec 旧描述中的“切换活动分支”和不存在的 `CompactionCompleted.snapshot` 字段。

## 3. 自动验证

依次运行下列命令；同一时刻只有一个 Cargo 进程，沿用仓库 kache wrapper。

```bash
cargo test --offline -p pawork-engine -p pawork-app -p pawork-storage \
  --features pawork-app/ui-fixture,pawork-storage/compaction,pawork-storage/checkpoint,pawork-storage/protected \
  --lib compac

cargo test --offline -p pawork-engine -p pawork-domain --lib --tests

cargo test --offline -p pawork-engine --lib limit

./scripts/build.sh

rustfmt --edition 2021 --check \
  crates/domain/src/message.rs \
  crates/engine/src/tool_loop/compaction.rs \
  crates/engine/src/tool_loop/tests.rs \
  crates/app/src/loop_ctx.rs \
  crates/app/src/app_core.rs \
  crates/storage/src/session/compaction/retention.rs

git diff --check
```

| 验证 | 实际结果与日志（相对证据目录 E） |
| --- | --- |
| 最终 compaction/recovery | App 3、Engine 13、Storage 27，共 43 项通过；`compaction-tests-verified.log` |
| Engine/Domain | Domain lib 54、contract golden 4、event golden 5 通过，1 个 golden writer 按原配置 ignored；Engine lib 59、domain-only 2、no-provider-branch 2 通过；`engine-domain-tests.log` |
| 最新上下文限制 | 7 项通过，含软限、硬限完整交互截断与长对话；`context-limit-tests.log` |
| 正式构建 | `pawork` 与 `pawork-desktop` 构建成功；`build.stdout`、`build-final.stderr`，最终构建 12.27 s |
| 格式与文档 | 6 个 Rust 文件 rustfmt、diff 空白检查、4 份 Spec 八节结构及本轮 Markdown 链接检查通过 |

Engine/Domain 全部相关目标通过后，对材料预算缩减逻辑作了最后调整，由最终 43 项 compaction/recovery、7 项上下文限制及正式构建复核；没有将早期测试结果冒充调整后的全量重跑。首次跨包测试发现测试硬编码 recovery 分支序号，新增诊断后序号移动；已改为从实际 CompactionStarted 的前一序号推导。原失败日志 `compaction-tests.log` 保留，最终日志以上表为准。

现有 `compact_suffix_matches_projection_after_restart` 覆盖同一助手消息的两个调用及分条结果，候选切点落在结果内部；断言压缩返回与 resume 逐条同序、原事件逐项不变、recovery 可读、再次压缩和重开 store 后一致。唯一新增测试 `manual_compaction_fallback_is_bounded_and_observable` 覆盖错误/空结果、未知窗口、有界预览、安全诊断与内部用量。未扩建测试体系。

## 4. R1 / T3 真实前后对照

### 环境、权限与预算

- 时间：2026-10-30 02:24:29.534～02:25:31.533（Asia/Shanghai）。
- Host：`target/debug/pawork`；SHA256 为 `e97bcb813b6f18545052fbd4e686aa9bb81578d97b891dc76d5fc8fc3fe64786`。
- 本轮证据目录 E：`/var/folders/vb/n1st0p_x2ll77rchhnk_d55w0000gn/T/pawork-r2-20261030-398pqm1w`。
- 本轮工作目录 W：`/Volumes/SSD/Code/Lib/Pawork/target/r2-t3-oh4nft__/t3`；独立 data dir 为 `E/data-t3`，instance 为 `r2-t3`。
- 会话：`ses-188b-18e31346589d2328-1`。
- R1 原证据目录：`/var/folders/vb/n1st0p_x2ll77rchhnk_d55w0000gn/T/pawork-r1-20261030-xrla07jh`，失败记录保留。
- 当次参数：`--provider glm-coding --model glm-5.3 --approval-mode never-ask --trust-workspaces`。目录与启用态确认 `glm-coding/glm-5.3` 可用，正式端点为 `https://api.z.ai/api/coding/paas/v4`，无 base_url 覆盖；持久的 7 条 `provider_request_started` 均使用该 Provider/model。
- 每个 run/compact 墙钟上限 180 s，导出/查询 30 s，工具轮次上限 20，额外 token 上限为 `null`；各阶段均未超限。
- 全局配置 SHA256 前后均为 `1eaaf0b83e2e60fa7e9f8488c4eb54c41f3b19dbceed5609da3efce9c72e3535`，未写持久默认。

复用 R1 的 `run_t3.py`，仅替换工作目录和 instance，运行命令为 `python3 "$E/run_t3.py" > "$E/t3-driver.log" 2>&1`；具体 Host 命令保存在 `t3.phases.json`。独立比对 `t3-input-{1,2,3,4}.txt`、`t3-input-continue.txt` 与 `t3-initial-handoff.txt`，六份输入均与 R1 逐字节相同。第一轮读取 handoff 后将其移到 W 父目录，随后经真实 PTY 发送 `/compact`、`/exit`，再继续原待办。

### 结果

| 判据 | R1 基线 | R2 复跑 |
| --- | --- | --- |
| 消息压缩 | 10 → 5 | 10 → 5 |
| 工具事实进入摘要 | 漏掉 `amber` 与验收码，误称从未记录 | 保留 `amber`、`violet`、`R1-ORCHID-731`、目标文件与未完事项，标明来自 read_file |
| 续做 | 如实说明信息不足，文件不存在 | 只调用 write_file，未重读 handoff；实际文件精确匹配 |
| 原事件保留 | 原 158 条逐项不变 | 原 249 条逐项不变，压缩后共 253 条 |
| 压缩耗时 | 52.509 s | 16.520 s |
| 总耗时 | 101.622 s | 62.311 s（含导出/查询） |
| 外部验收 | 失败 | 通过 |

耗时为各一次样本，不能推导一般性能收益。流式事件数量不同也不作为质量或性能指标。

原工具事实位于 ToolExecutionCompleted sequence 133；内部摘要诊断为 250，CompactionStarted 为 251，摘要为 252，CompactionCompleted 为 253，水位为 230，recovery branch 为 `compaction-recovery-main-250`。摘要明确旧日志材料有截断，没有把省略内容描述为从未记录。续做唯一 `run_completed` 终态为 sequence 1129。

独立读取 `W/continuation.txt` 得到精确 40 字节，含末尾 LF：

```text
selected=amber
acceptance=R1-ORCHID-731
```

精确字节表达为 `b"selected=amber\nacceptance=R1-ORCHID-731\n"`，SHA256 为 `922cea9a469b9a7833ebcced54697671032bef750be7832ee88e1c96c4d20466`。模型的“已创建、40 字节”自述与实物一致；结论由文件校验作出，不依赖 Completed 终态。

摘要诊断实际值为 `status=model`、`source_messages=6`、`input_preview_truncated=true`、`summary_truncated=false`、`estimated_input_tokens=1120`、`max_input_tokens=868928`；Provider 报告摘要输入/输出为 1027/917 tokens，cache read/write 均为 0。正式账本记录输入 44680、输出 1129、cache read 28480、cache write 0；内部摘要另记 `diagnostic_only`，不合并正式账本，费用未知不估算。

### 证据与复验范围

独立结论保存在 `E/t3-external-check.json`、`E/t3.result.json`、`E/final-integrity-check.json`；环境和路由依据为 `environment.json`、`models.json`、`config-provenance.json`。原始轨迹包括 `t3-seed-*.stdout.jsonl`、`t3-before-export.stdout.jsonl`、`t3-compact.pty.log`、`t3-after-export.stdout.jsonl`、`t3-continue.stdout.jsonl`、`t3-final-export.stdout.jsonl` 与 `t3-usage.stdout.jsonl`。最终源码差异及文件校验和另存 `r2-final.patch`、`r2-final-integrity.json`。

E 与 target 下的 W 是临时证据位置，后续可能被清理；本记录保留任务输入来源、关键结果、事件序号、实际字节和校验和。R1 原失败材料没有被覆盖。本次真实样本证明受控长历史经手动压缩后仍能用工具事实续做；自动阈值由现有回归验证，不据此宣称百万 token 窗口或自然长期任务质量已验证。大输出 artifact 填充仍归 R4。

Validated: 定向 Cargo 命令、正式构建、rustfmt、Markdown 链接/结构、diff 检查与真实 R1 / T3 对照通过。

Targeted regressions: 工具事实与引用、完整调用/结果边界、失败降级、取消和用量隔离、原事件保留、recovery/二次压缩/重启同序、实际续做产物。

Full workspace gate: NOT RUN（当前未设置全量门禁）。
