# Pawork 计划目录

> 更新：2026-11-20。本页只维护未完成任务与环境待验的状态、链接和简介；范围、前置、实现与验收细节写在 `docs/plan/` 的独立文档。现行能力与契约以 [Spec](spec/README.md) 和 [架构](architecture.md) 为准，计划不代表已实现。

## 状态与维护

- 本页只保留未完成的任务和需要其它系统、真实账号或人工条件验证的事项。任务的完成条件全部满足且有证据后，从本页和 `docs/plan/` 同批删除；结果写进对应 Spec，历史从 Git 追溯。
- 已实现或自动 / 模拟验收通过、但真实环境未验的部分，归入下方「环境待验」，不写成真实平台通过。模拟验收不等于真人验收。

## 未完成任务

| 状态 | 任务 | 简介 |
| --- | --- | --- |
| 七项执行交付完成；ACP 缺陷已修复并通过模拟回归，真实 T4、条件项与人工 / 环境待验保留 | [Harness · 长任务保真、验收证据与并行边界](plan/agent-harness-execution-2026-10-30.md) | R1、R2 使用 GPT-6 Astra / max，R3～R7 采用 Kimi K3.1 Pro / max；压缩续做、Goal 门禁、大输出分页、子代理只读与 R6 真窗证据 / `@` 路径候选已核。R7 对齐产品依赖后重复扫描中位数 24.112 ms，裁决不改索引。ACP 命令 ID 已加连接命名空间，SQLite 重开审批回归通过，真实进程 / Provider T4 待验；MCP schema、隔离写入及全仓模糊搜索未实施，Goal Human 待确认；已合入 main，未归档。 |
| UI-01～08 已实施并完成各批定向自动验证；统一真窗复验完成，真实局部状态与用户人工待验，未归档 | [UI · Desktop 字体、外观与交互优化](plan/ui-2026-10-22.md) | UI-08 补齐两窗口 × 三字号的首页 / 长文 / 长标题分支 / 模型与实际用量检查，比较后保留 880px；修正模型 AX 焦点、长分支覆盖底栏用量及附件预览 AX / 关闭命中区，真实 GLM 5.3 单文件只读 Run 已完成。各批覆盖账与未具备的真实状态、完整 Tab / IME / VoiceOver 及人工验收见方案 §9；未宣称全状态通过。 |

Computer use 的目标是：用户继续使用本机键鼠时，Agent 能在后台持续操作目标应用，不抢鼠标、键盘、焦点或剪贴板；用户接管同一目标时让出。未证明的路线明确拒绝，不回退本机全局输入，也不用容器结果替代本机验收。

| 状态 | 任务 | 简介 |
| --- | --- | --- |
| 未实现；仅 `UnsupportedProbe` fail-closed 拒绝回归在位；阻塞：缺独立 Windows 会话 / VM | [CU-22 · Windows 独立会话 / VM 后台能力](plan/cu-22-windows-isolation.md) | 在独立 Windows 会话或 VM 内实现 UIA / 截图 / 定向输入，不使用用户主桌面前台输入。 |
| 设计与契约拒绝回归完成；特权组件未实施；阻塞：用户未启用并裁决特权方案，安装与锁屏序列需真实 macOS | [CU-24 · macOS 锁屏使用独立设计与验证](plan/cu-24-macos-locked-use.md) | 锁屏下的受限后台操作，不把普通 AX 后台操作等同锁屏支持。 |
| 设计完成，本地可做部分已尽；采集与模型音频未实现；阻塞：用户未显式开启音频场景，采集需真实桌面环境 | [CU-25 · 显式授权的目标音频采集](plan/cu-25-audio.md) | 目标音频录制或模型使用链路，并明确二者的能力边界。 |

## 环境待验

前置条件具备后验证真实效果；mock、模拟窗口或本机一般测试不能替代对应环境。

| 状态 | 任务 | 简介 |
| --- | --- | --- |
| 额度查询与拒绝路径已核实（三窗 forbidden）；刷新 / 双账号 / 非零读数待真实账号条件 | [ENV-01 · 真实账号与额度环境验收](plan/env-01-accounts-quota.md) | OAuth 自然临期刷新、双账号切换、非零额度读数与倒计时。 |
| macOS 部分已真机通过；Windows 四项未验，阻塞：缺 Windows 客户机 | [ENV-02 · Windows 原生平台专项验收](plan/env-02-platform-matrix.md) | 实例锁 `share_mode(0)`、Named Pipe 关闭唤醒与连接回收、Exec Job 内核限额。 |
| 两次 HTTP 429；成功往返未验，阻塞：供应商限流 | [ENV-03 · MM-2 视频真实往返验收](plan/env-03-video-roundtrip.md) | 视频理解真实往返，不以目录成功代替。 |
| 临时 example 调正式函数四次 Apple Event -1712；Pawork.app 正文读取未测，阻塞：需 macOS Automation 授权 | [ENV-05 · Chrome / Edge 只读上下文环境复验](plan/env-05-browser-context.md) | 系统 Automation 授权后读取活动标签正文，并经 Desktop 产品链复验。 |
| 三类请求均 Gateway 429；成功往返与实际费用未验，阻塞：供应商限流、无权威账单来源 | [ENV-07 · 网关媒体供应商与账单环境验收](plan/env-07-media-billing.md) | 媒体请求成功往返与供应商权威账单。 |
| 剩余真实系统与人工验收待补，需系统授权、真人操作与外部安装 | [ENV-08 · macOS 真实系统与人工验收汇总](plan/env-08-macos-real-system.md) | Computer use 本机后台、外部浏览器扩展、Desktop 系统交互 / IME / VoiceOver 与 MoMai / YingMai 现场。 |

库激活前置、条件性工程项（RV-2026-10-A / RV-2026-10-C）和阶段外产品候选见 [backlog](spec/backlog.md)。发布与全量门禁维持另行授权（BK-RELEASE-01），不因上述收口视为完成。
