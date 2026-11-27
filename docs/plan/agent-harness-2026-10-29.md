# Agent / Harness 调研与 Pawork 优化计划

> 调研日期：2026-10-29；成稿日期：2026-10-30。Pawork 基线：`main` / `a1115fd18c33e3d38716148e671b0002718bf5e9`，开始调研时工作区干净。
> 状态：**调研完成；用户于 2026-10-30 授权的 R1～R7 已分别开新对话串行交付**，实施、验证与保留问题见[执行记录](agent-harness-execution-2026-10-30.md)。调研阶段核对官方资料与本仓源码，没有运行竞品、请求真实 Provider 或开展性能对照实验；下文事实为实施前快照，不代表后续实施状态。

Pawork 已有较完整的 Agent 运行底座。下一阶段最有价值的方向是提高长任务的事实保留、验收可信度和并行写入的安全性。优先修正可直接从源码确认的缺口，再用小规模真实任务决定上下文与性能优化的投入。

这里的 **agent** 指模型驱动的决策与工具调用主体；**harness** 指围绕它的上下文组织、工具执行、权限、状态恢复、预算和验收机制。下文比较机制，不按 star、模型榜单或营销中的自治程度排名。

## 1. 官方资料对照

以下是调研日读取的公开文档或源码快照，公开说明不等于本轮实测。闭源产品只能证明文档所述工作流，不能据此推断内部实现。OpenCode 使用 v2 文档；DeepSeek Harness 为 developer preview；实验性机制单独标注。

| 对象 | 资料中可确认的机制 | 对 Pawork 的启发与适用边界 |
| --- | --- | --- |
| **Codex** | App Server 提供会话恢复、fork、历史读取、压缩和 turn 控制；子代理用独立上下文承接任务。部分接口仍有实验性标记。[App Server](https://learn.chatgpt.com/docs/app-server) · [Subagents](https://learn.chatgpt.com/docs/agent-configuration/subagents) | Pawork 已有对应底座，重点是上下文隔离后的结果交接和写冲突处理；并行会增加 token 消耗，不能默认等于成本降低。 |
| **Claude Code** | 压缩后重建必要上下文；checkpoint / rewind 区分会话与文件；worktree 用于并行工作。[Context](https://code.claude.com/docs/en/context-window) · [Checkpointing](https://code.claude.com/docs/en/checkpointing) · [Worktrees](https://code.claude.com/docs/en/worktrees) | 保留任务约束、未完事项及可重读线索。文件回滚的覆盖范围应清楚展示，不能暗示 shell 与外部副作用都能撤销。 |
| **Cursor** | Agent 与 worktree 工作流围绕独立 checkout、结果审查和带回变更展开。[Agent](https://cursor.com/docs/agent/overview) · [Worktrees](https://cursor.com/docs/configuration/worktrees) | 并行写任务需要工作区隔离和明确的结果审查。其权限模式不替代 Pawork 现有本地 Policy / Sandbox。 |
| **Gemini CLI** | checkpoint 保存文件状态、会话和待执行工具信息；恢复后重新进入工具决策；子代理有独立执行上下文。[Checkpointing](https://geminicli.com/docs/cli/checkpointing/) · [Subagents](https://geminicli.com/docs/core/subagents/) | 恢复会话和重放外部操作应分开处理。借鉴检查点的用户语义，不另造一套快照服务。 |
| **OpenCode v2** | 压缩结合摘要与近期 token 尾部；提供权限和 snapshot 机制，部分压缩能力实验性。[Compaction](https://opencode.ai/v2/docs/compaction/) · [Permissions](https://opencode.ai/v2/docs/permissions/) · [Snapshots](https://opencode.ai/v2/docs/snapshots/) | 保留尾部应考虑 token 与完整工具交互。多 Provider 场景继续保留 canonical 可读摘要，不能依赖仅单一 Provider 可解释的 opaque 状态。 |
| **Pi** | 树形会话记录与追加式压缩条目保留原始历史；模型上下文从记录派生。[Session format](https://pi.dev/docs/latest/session-format) | 持久事实与模型视图分离，Pawork 已有基础。借鉴压缩边界，不照搬与宿主同权限的扩展执行方式。 |
| **Aider** | repo map 根据代码依赖与预算选择符号签名，需要时再读正文。[Repository map](https://aider.chat/docs/repomap.html) | 先衡量定位成本，再评估有预算的符号摘要。无需立即引入完整 LSP、向量库或新的解析依赖。 |
| **DeepSeek Harness** | append-only SessionEvent 派生模型历史；模型可见输入应可从日志重建；通过插件组合能力。[Architecture](https://github.com/deepseek-ai/deepseek-harness/blob/master/docs/architecture.md) | 借鉴请求可追溯性。Pawork 已有端口与依赖边界，没有证据支持再做“万物插件”重构；其 Node / Cordis 运行方式不适用于本仓纯 Rust 架构。 |
| **OpenHands** | condenser 将原始事件记录投影为模型视图；stuck detector 识别重复动作与错误；critic 属实验性评估。[Condenser](https://docs.openhands.dev/sdk/arch/condenser) · [Stuck detector](https://docs.openhands.dev/sdk/guides/agent-stuck-detector) · [Critic](https://docs.openhands.dev/openhands/usage/cli/critic) | Goal 可增加有界的重复失败检测。critic 的概率评分可以辅助审查，不能覆盖命令结果、产物检查与人工验收。 |
| **SWE-agent / mini-swe-agent** | 强调 Agent–Computer Interface：有界文件窗口、收敛搜索、清楚的工具反馈；最小循环仍需明确终态。[ACI](https://swe-agent.com/latest/background/aci/) · [mini FAQ](https://mini-swe-agent.com/latest/faq/) | 优化模型拿到的观察比增加编排层更直接。Pawork 已有行号、截断、退出码等能力，主要补大结果的可重读性；模型提交结果不等于验收通过。 |
| **LangGraph / Deep Agents** | 持久 checkpoint 与 durable execution；harness 层支持大输出卸载、skills 渐进加载和按需工具发现。[Persistence](https://docs.langchain.com/oss/python/langgraph/persistence) · [Durable execution](https://docs.langchain.com/oss/javascript/langgraph/durable-execution) · [Context engineering](https://docs.langchain.com/oss/python/deepagents/context-engineering) · [Skills](https://docs.langchain.com/oss/python/deepagents/skills) | 可借鉴大结果的短预览与引用、按需加载 schema。持久恢复不自动保证外部副作用 exactly-once；不引入其 Python / JS 运行时。 |
| **ZCode** | 官方产品文档将任务、文件、Terminal、Browser 与 Review / Git 连接成桌面工作流。[Agent framework](https://zcode.z.ai/en/docs/agent-framework) | 可用于改进交付动线。闭源实现与宣传中的性能没有本轮可复核的内部证据，不作为算法选择依据。 |
| **Harbor** | 在 Agent 运行后执行独立 verifier，将任务、模型与环境分开记录。[Overview](https://docs.harborframework.com/) · [Verifier](https://docs.harborframework.com/tasks/verifier) | 用外部可观察结果衡量优化。先复用现有 CLI / headless / ACP 与验证资产，不把 Harbor 或 Python 引入产品依赖。 |

这些资料共同指向一个工程判断：长任务质量依赖于可靠的状态、合适的上下文和独立验证，而不是仅扩大上下文窗口或增加代理数量。这是本轮综合推断，不是跨产品性能实验结论。

Anthropic 的长任务研究也强调小步增量、显式进度与外部验收；后续 harness 研究展示 generator / evaluator 分工，同时带来额外成本。这支持按需增加验证，而不支持默认每步调用第二个模型。[Long-running agents](https://www.anthropic.com/research/effective-harnesses-for-long-running-agents) · [Harness design](https://www.anthropic.com/research/harness-design-long-running-apps)

## 2. Pawork 当前事实

本轮先用 CodeGraph 定位相关符号，再对未覆盖部分定向读取。下表是源码和现行 Spec 的核对结果；未重新执行的历史测试与人工验收不算本轮通过。

| 领域 | 当前事实 | 优化判断 |
| --- | --- | --- |
| 运行与持久化 | 已有流式 loop、审批、事件持久化 / 重放、会话 fork、compaction、写前 checkpoint 与 rollback，以及 MCP、ACP / headless。见 [Engine](../spec/crates/engine.md)、[App](../spec/crates/app.md)、[Storage](../spec/crates/storage.md)。 | 保留底座，集中修正模型视图与实际结果之间的缺口。 |
| 压缩输入 | [compaction.rs](../../crates/engine/src/tool_loop/compaction.rs) 的 `summarize_history` 调用 `message_text`；后者只收集顶层 `ContentPart::Text`。而 [message.rs](../../crates/domain/src/message.rs) 的 `ToolResultContent.content` 是嵌套内容。 | 工具结果正文、调用参数与 artifact 引用没有被该提取函数直接纳入摘要输入；是否最终遗忘取决于尾部保留及其他文本是否复述，不能把风险写成每次必现。 |
| 压缩边界与预算 | `compact_messages` 按消息数保留尾部，App / Storage 已按相同后缀对齐；`truncate_for_budget` 按消息删除，当前路径未以完整工具交互组决定切点。`structural_summary` 是首条用户消息与最后消息的截取。内部摘要调用 usage 不进入当前 run 的用量事件。 | 保留现行水位一致性，优先保证工具事实与交互边界；同时把降级摘要和内部调用开销纳入诊断，避免只看用户回合账本判断总成本。 |
| 工具上下文 | [services/run.rs](../../crates/app/src/services/run.rs) 在权限和模型能力过滤后，把所有允许 descriptor 的完整 schema 放入请求；每次 Run 还会调用 `file_index.scan_workspace`。 | 先测量 schema 占比和扫描耗时，再决定延迟加载与增量更新，不能凭直觉承诺提速。 |
| 子代理 | [subagents.rs](../../crates/app/src/subagents.rs) 的描述明确共享工作区；child 绑定父工作区并共享相关扩展与 scheduler。现行 [Orchestration Spec](../spec/crates/orchestration.md) 明确 DAG、worktree、patch merger 未装配到 Host。 | 独立会话不等于独立文件系统。不能把库中存在的 worktree / merge 当成已提供的产品能力。 |
| Goal | [goal.rs](../../crates/app/src/gui_host/handlers/goal.rs) 创建 `Human` criterion，用户触发 `GoalFinish` 才标记 achieved；重启后要求显式恢复。`run_goal` 顺序执行 Run，主要按预算、暂停与失败终止。 | 人工完成权已经存在；新缺口是证据关联和跨轮无进展识别。不能声称当前由模型自报完成。 |
| 工具观察 | [Tools Spec](../spec/crates/tools.md) 已有带行号读取、分页、有界搜索、结构化命令退出码 / timeout / truncated 与 Sandbox 信息。Storage 已有内容寻址 artifact、范围读取和完整性校验；`ToolResultContent.artifacts` 及 appender 已支持保留引用，内建文件与命令工具当前未填充该字段。 | 复用现有执行器、引用结构与 artifact store；区分内部范围读取能力和模型实际可用的重读入口，避免另建 shell、日志存储或大对象服务。 |
| Desktop 与交付 | Changes 当前只读；`@` 展开已有，候选浮层与已加载规则查询仍在 [Backlog](../spec/backlog.md) 的 BK-AT-01 / BK-RES-01，Git 操作为 BK-GIT-02。 | 可优先补上下文可见性与证据定位，不扩成完整 Git 工作台。 |

当前 [ROADMAP](../ROADMAP.md) 仍包含 UI-01～08 剩余真实验收、CU-22 / CU-24 / CU-25 与若干 ENV 待验事项。它们是已有工作或环境缺口，应继续按原状态推进，不能因本次调研被重复立项，或被写成已验收。

## 3. 推荐顺序

优先级按“已确认的正确性风险 → 长任务可验收 → 经测量的效率收益”排序。工作量为相对估计，不是排期承诺；跨包项必须拆成可独立验收的数小时切片。

| 编号 | 优先级 | 优化项 | 预期收益与证据强度 | 相对工作量 |
| --- | --- | --- | --- | --- |
| R1 | P0 | 小规模任务基线与外部验收记录 | 为后续改动提供可比结果；本轮尚无实测收益 | 小 |
| R2 | P0 | 压缩保留工具事实和完整交互边界 | 源码直接确认提取遗漏与消息计数切分，优先处理正确性 | 中，需分片 |
| R3 | P1 | Goal 证据关联与有界停滞处理 | 降低预算空转、便于人工判断；实际频率待基线测量 | 中，需分片 |
| R4 | P1 | 工具 schema 与大输出按预算组织 | 降低无效上下文占用；收益取决于工具数量和任务 | 中，先计量 |
| R5 | P1 | 子代理读写分工，按需隔离写任务 | 降低共享工作区互踩风险；底层装配前有明确缺陷前置项 | 中至大，独立推进 |
| R6 | P1 | Desktop 展示上下文来源与交付证据 | 提高人工验收效率，复用现有界面与协议 | 小至中 |
| R7 | P2 | 按实测改进代码定位和索引刷新 | 可能降低启动与定位成本；当前没有瓶颈数据 | 待 R1 测量后决定 |

```mermaid
flowchart TD
    A["R1：固定任务与验收基线"] --> B["R2：压缩保真"]
    A --> C["R3：Goal 证据与停滞处理"]
    A --> D["R4：计量后优化工具与输出"]
    A --> E["R5：并行写入隔离"]
    C --> F["R6：Desktop 验收与上下文展示"]
    D --> G["R7：有瓶颈再优化定位与索引"]
```

R1 先固定比较方法，不要求等全部真实环境齐备才修 R2。R5 可以独立推进，但首次不应同时启用 DAG、自动 merge 和跨重启编排。

## 4. 各项最小实施方案

### R1 · 先建立能够否定优化的基线

复用 [验证规格](../spec/verification.md) 与现有 CLI / headless / ACP 入口，先选 4 类代表任务：单包修复与定向验证、多文件修改后审查 diff、长对话压缩后续做、审批 / 取消 / 恢复。任务来自现有资产或可丢弃工作区，不另建 benchmark 框架。

每次记录同一初始 commit、任务、模型 / Provider、权限配置、预算、产物及独立检查结果。指标仅保留任务是否通过、是否错误声称成功、耗时、实际报告的输入 / 输出 / cache tokens、可取得的额外摘要调用和失败原因。当前不可见的摘要用量标为缺失，费用无可靠价格或用量时留空；达到预算上限单列，不能记成功。小样本记录原始结果，不编造显著性或收益百分比。

真实 Provider 验证属于后续实施验收，按当前授权仅使用当次 Host 参数的 `glm-coding / glm-5.3` 或 `xai / grok-4.7`，先核目录、启用态与实际路由，不改持久默认。本轮未执行这些调用。

**涉及文档 / 包**：[verification](../spec/verification.md)、[CLI](../spec/crates/cli.md)、[ACP](../spec/crates/acp.md)；优先复用，未证明入口缺口前不改生产代码。**验收**：同一任务可从干净起点复跑，外部检查与模型自述分开，缺环境明确记待验。

### R2 · 压缩保真优先于扩大窗口

第一个切片只修摘要材料：在预算内收集文本、工具名与必要参数、结果成功 / 失败、关键输出和已有 artifact 引用；对输出做有界预览，避免将巨量工具正文重新塞满上下文。该切片不新增产物存储，工具填充大输出引用归 R4。内容继续作为不可信工具数据处理，不提升为系统指令。摘要提示明确保留用户约束、已完成事实、未完事项和可重读证据；多模态正文保留类型与引用，不伪造文字内容。

第二个切片处理边界：按完整工具调用 / 结果交互决定可裁剪单元，再在模型预算内选择近期尾部。现行 [Engine](../spec/crates/engine.md)、[App](../spec/crates/app.md) 与 [Storage](../spec/crates/storage.md) 已按相同消息后缀保持一致；采用新切点时同步调整上下文重建和 compaction 水位 / retention，不能只改 Engine。原始历史仍按现行持久化规则保留，不为了省 token 改写事实记录。先解决保真，再评估是否需要增量摘要。

摘要失败时保留当前可继续运行的降级路径，但明确标出降级原因与信息损失，不能把首尾截取描述成完整事实摘要。模型窗口未知时继续保持诚实的未知状态，不填写猜测窗口。内部摘要调用的用量至少进入诊断记录；改变正式预算账本前核对计费与 Goal 语义。

**验收**：复用现有 compaction / recovery 测试，证明仅存在于工具结果中的修复事实在压缩后仍可用，恢复与压缩后视图一致，调用和结果不被拆散；摘要失败可继续但不虚报保真。缺少覆盖时，仅补一个压缩后续做主路径及必要失败路径。**契约前置**：若涉及冻结 snapshot、事件或用量形状，先确认演进方案并更新 ADR / golden，再实现。

### R3 · 保留人工完成权，补齐证据和停滞处理

首个切片把 criterion 与已有 run / tool call、命令退出码、diff / artifact 或截图引用关联。界面和模型报告使用同一来源。命令成功只证明该检查通过，不自动证明整个任务完成；“已实现”“自动检查通过”“等待人工验收”“已完成”继续分开表达。优先使用现有事件与引用，不新建通用验证引擎。

再用连续相同工具失败、相同拒绝或重复动作且无新增证据识别停滞，达到有界阈值后暂停并给出阻塞原因。先用 R1 轨迹校准阈值，不默认再调用 critic 模型。“没有文件变化”不能单独判定停滞，只读调研与诊断也是有效进展。显式暂停后等待用户恢复，避免自动重派不可逆副作用。

[services/run.rs](../../crates/app/src/services/run.rs) 当前在有预算 Goal 下禁用子代理，是因为子任务账本尚未统一到该预算。保留这项保护；只有共享预算和终态归账得到验证后，才考虑开放。

**涉及包 / Spec**：[App](../spec/crates/app.md) 为主；需要持久证据或 GUI DTO 演进时才涉及 [Domain](../spec/crates/domain.md)、[Storage](../spec/crates/storage.md)、[Protocol](../spec/crates/protocol.md)、[Desktop](../spec/crates/desktop.md)。**验收**：证据可定位到实际结果；重复失败有界暂停；合法只读任务不被误判；Host 重启仍需显式恢复，模型不能标记 Human criterion 完成。持久或 wire 变更先做契约确认。

### R4 · 先计量，再减少工具与输出占用

先在现有请求组装路径统计规则、工具 schema、历史和工具结果的估算 token 占比，记录模型实际用量供对照；估算值与 Provider 计数分开显示。能用诊断日志表达时，不先新增持久 schema。

如果 MCP schema 已构成明显占用，保留简短目录与按需发现入口，仅将选中工具的完整 schema 加入后续请求。沿用当前模型能力过滤和派发允许表，发现工具不等于获得权限；取消、过期连接或权限变化仍在执行时重验。保持请求顺序稳定，并按实际 Provider 能力观察 cache 效果，不承诺所有模型都支持缓存。

如果大工具输出反复挤占窗口，先核对现有 artifact 读取路径能否满足模型重读，再让相关工具复用 [ArtifactStore](../spec/crates/storage.md) 与已有引用字段，返回短预览、大小、是否截断和可重读引用。读取必须继续绑定 workspace / session 与 Policy，不向模型暴露任意绝对路径。沿用现有脱敏及保留策略；引用过期或原始内容未保存时明确失败，不能让模型误以为拿到了完整结果。

**涉及包 / Spec**：[App](../spec/crates/app.md)、[MCP](../spec/crates/mcp.md)、[Tools](../spec/crates/tools.md)、[Storage](../spec/crates/storage.md)，按实测拆开做。**验收**：同任务完成质量不下降，schema / 输出占用确有下降；已拒绝工具不可通过发现绕过；长输出可分页重读并保留退出状态。若占比很小，停止该优化，不为了齐功能增加工具层。

### R5 · 明确共享工作区的并行边界

首个切片明确读任务与写任务：无隔离工作区时优先并行研究、定位和审查；写入任务由主会话串行执行，或明确不重叠的写入集。仅写提示词不是强隔离，界面与工具描述必须如实说明。若要新增只读子代理模式，复用现有权限交集实现，并显式确定默认行为，避免用户误以为所有子代理已隔离。

只有真实任务需要同时修改代码，才接入独立 worktree：记录实际 fork commit、子工作区与交付 diff，父任务审查后显式带回；冲突拒绝并展示，不默认自动 merge。保持父子权限交集、子代理不得继续派生、取消收束和终态回收。

接入前必须核对 [Backlog](../spec/backlog.md) 的 **O-06**（DAG 前向引用的跨租户依赖检查）与 **O-07**（merge 使用真实 fork 基准、读取失败不回退当前文件）。用到相应路径时先修正；不能把旧库直接接线当成完整实现。Goal 子代理预算问题依 R3 单独处理。

**涉及包 / Spec**：[App](../spec/crates/app.md)、[Orchestration](../spec/crates/orchestration.md)、必要的 [Git](../spec/crates/git.md)。**验收**：只读子任务无法写入；隔离写任务不改变父工作区，冲突不会静默覆盖；取消能回收子任务且不丢终态。首次不恢复完整 DAG / 自动 merge 框架。

### R6 · 让用户看清上下文与交付依据

先补 BK-AT-01 / BK-RES-01 的候选与已加载资源展示：能看到本轮规则、显式文件引用、工具 / MCP 可用范围、压缩及降级状态。token 占比已有计量才展示；模型窗口未知时不画虚假的剩余额度。

在现有 Timeline / Changes / Goal 内直接定位验收命令、结果、产物和人工待验项，清楚说明 checkpoint 的实际回滚范围。先把现有证据连起来；stage / hunk / 提交仍按 BK-GIT-02 另行评估，提交、推送与发布继续遵循用户授权。

**涉及包 / Spec**：[Desktop](../spec/crates/desktop.md)、必要的 [Client](../spec/crates/client.md) / [Protocol](../spec/crates/protocol.md)，同时更新 [GUI 设计](../gui-design.md)。**验收**：真实窗口能从任务定位到证据；截断、摘要降级和人工待验不误显示为完整或成功。源码 / 自动门禁通过与真实窗口人工验收分别记录。

### R7 · 有瓶颈再改检索和扫描

先记录代表性仓库中 `scan_workspace` 的耗时、文件规模与实际重复读取。若扫描是主要等待，沿现有 file index / watcher 路径设计增量刷新，并保留 rescan、文件移除与忽略规则变化后的正确性；若扫描成本低，保持当前实现。

若主要成本是模型反复寻找定义，则先改善显式 `@`、有界搜索与可选外部代码索引的使用；仍不足时再评估 Aider 式有预算符号摘要。新增解析依赖、LSP 或向量服务必须有定位成功率 / token / 耗时数据支持，不能作为默认前置工程。

**涉及包 / Spec**：[Workspace](../spec/crates/workspace.md)、必要的 [App](../spec/crates/app.md)。**验收**：同一任务定位正确性不下降，等待或重复读取有可复核改善；监听遗漏可通过完整 rescan 恢复。没有测量收益则不实施。

## 5. 建议的首批切片与验收边界

首批只推进以下紧相关切片；其余建议等实际结果后再排期：

1. **基线记录**：固定任务、模型与独立检查方式，保存初始结果；不改产品行为。
2. **摘要材料修正**：只处理 R2 的工具事实提取和有界预览，运行现有定向回归，同批回写 Engine Spec。
3. **完整工具交互的裁剪**：在现行消息后缀已对齐的基础上选择新切点，同步调整并验证 engine / app / storage；冻结契约如需演进，先提交具体方案确认。
4. **Goal 证据定位**：先关联已有结果，保留 Human 完成权；需要新持久或 wire 形状时另拆契约切片。

后续 R4、R5、R6 选择最能改善基线任务的一项继续，而不是同时扩写全部模块。R7 始终以测量结果作为实施条件。现行 UI / CU / ENV 待验线继续按 [ROADMAP](../ROADMAP.md) 管理，本报告不更改其完成状态。

验证沿用仓库现有定向测试与必要 feature，不补历史覆盖率，不增加框架；全会话只运行一个 Cargo 进程。高风险路径保留权限、路径越界、持久化 / 重放、取消与破坏性操作的对应回归。UI 变化必须有真实窗口证据，真实系统能力仍以对应 ENV / CU 验收为准。

保持 [架构红线](../architecture.md)：CLI / Core 同进程、唯一正式宿主 `pawork`、纯 Rust、Engine 不按 Provider 名称分支、GUI 只经协议连接 CLI。事件与模型视图继续区分，Secret 不落数据库或日志，工具执行继续受 Policy / Sandbox 约束。

## 6. 调研交付时状态

| 状态 | 本轮结果 |
| --- | --- |
| 调研与源码核对 | 已完成，依据见官方资料表与源码锚点 |
| 产品优化实施 | 未进行；R1～R7 为候选建议 |
| 自动验证 | 仅文档链接、格式与差异检查；没有执行产品测试 |
| 竞品 / Pawork 性能对照 | 未进行，不承诺成功率、速度或费用提升比例 |
| 真实窗口 / Provider 人工验收 | 未进行，既有待验项保持原状态 |
| 发布 / 归档 | 未进行；报告保留在活动文档中，未写入已批准 ROADMAP |

Validated: 文档相对链接存在性、`git diff --check` 与最小写入集检查。

Targeted regressions: none（本轮仅调研文档）。

Full workspace gate: NOT RUN（当前未设置全量门禁）。
