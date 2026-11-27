# R4 · 工具 schema 与大输出预算

2026-10-30，按[调研计划 R4](agent-harness-2026-10-29.md#r4--工具-schema-与大输出按预算组织)完成大输出预览、受限分页重读和请求预算计量。相同真实 GLM 任务中，模型从实际 artifact 中部读到 MARKER 并答对；单次样本的 Provider 峰值输入下降 88.17%，但请求数、输出 tokens 和耗时上升，不据此承诺稳定性能或总费用收益。

| 状态 | 结论 |
| --- | --- |
| 已实现 | `run_command` 大输出 artifact 预览、Host 私有 `read_artifact`、归属与当前 Policy 校验、逐请求上下文预算 Diagnostic |
| 自动验证 | App 2 项、Engine 1 项、Storage 1 项定向回归及正式构建通过；rustfmt 与 diff 检查通过 |
| 真实验收 | 固定 prompt 的 before / after 均答对；after 实际分页返回包含第 2500 行的 MARKER |
| 条件项 | 本次 MCP handshake 失败、注册工具为 0，未实施按需 MCP schema；没有测量依据支持该优化 |
| 人工验收 | 未进行 Desktop 真窗口验收；本轮没有 GUI 展示改动 |
| 发布与归档 | 未提交、未推送、未发布、未归档；协调状态由[执行记录](agent-harness-execution-2026-10-30.md)维护者回写 |

## 1. 实际写入集

工作分支为 `main`，基准 HEAD 为 `a1115fd18c33e3d38716148e671b0002718bf5e9`。保留 R1～R3 与协调对话的未提交改动，未修改路线图、调研计划或执行记录。

| 文件 | R4 变化 |
| --- | --- |
| [app/src/tool_output.rs](../../crates/app/src/tool_output.rs) | 大输出脱敏后写 blob、头尾预览、artifact 分页读取、来源归属和 Policy 回归 |
| [app/src/loop_ctx.rs](../../crates/app/src/loop_ctx.rs) | 在工具执行后捕获大输出，并将私有 artifact 读取接入现有执行与权限边界 |
| [app/src/services/run.rs](../../crates/app/src/services/run.rs) | 在 artifact store 与 `run_command` 同时可用时注册私有读取工具，并接通 Run 的 artifact store |
| [app/src/lib.rs](../../crates/app/src/lib.rs) | 加载 Host 私有 `tool_output` 模块 |
| [engine/src/tool_loop/compaction.rs](../../crates/engine/src/tool_loop/compaction.rs) | 分解 Tool 结果与其它 history 的估算 tokens，生成请求预算 details |
| [engine/src/tool_loop/mod.rs](../../crates/engine/src/tool_loop/mod.rs) | 每次实际 Provider 请求前发 `Diagnostic(context.request_budget)` |
| [engine/src/tool_loop/tests.rs](../../crates/engine/src/tool_loop/tests.rs) | 在现有注入层主路径核对预算分解 |
| [storage/src/session/event_store.rs](../../crates/storage/src/session/event_store.rs) | 把事件写前的结构化脱敏边界复用给单个 ToolResult |
| [storage/src/session/mod.rs](../../crates/storage/src/session/mod.rs) | 导出 `redact_tool_result_for_persistence` |
| [App](../spec/crates/app.md) · [Engine](../spec/crates/engine.md) · [Storage](../spec/crates/storage.md) · [Tools Spec](../spec/crates/tools.md) | 回写实际 API、预算口径、安全边界和验证资产 |
| 本记录 | 实现、自动回归与真实前后对照 |

没有新增生产依赖、事件或 wire 变体、存储 schema、第二套 artifact 存储或测试框架。

## 2. 实现与边界

`run_command` 的单文本结果超过 16 KiB 时，Host 先调用 Storage 的 `redact_tool_result_for_persistence`，再把处理后的完整结果写入现有 `ArtifactStore`。hash、captured bytes 和预览都取自处理后的结果；模型看到约 8 KiB 头部加 8 KiB 尾部，以及 artifact id、原始 success / exit / truncated 状态和分页说明。执行器本身的输出上限不变，若原结果已截断，blob 只含实际捕获的前缀，不能恢复执行器已经丢弃的字节。

`read_artifact` 只接受 artifact id、byte offset 和最大 64 KiB 的 limit，不接受文件路径。读取前从 active lineage 核对 ToolCall、完成事件、session、workspace、metadata 与引用；相同 hash 的重复输出必须全部 metadata 一致并分别通过归属校验。完成事件与之前最近的同名 ToolCall 配对，从当前 Policy 明确 `Allow` / `AllowWithConstraints` 的来源中选最近一个。`AskUser` 明确拒绝，不审批也不重跑原命令。未知 id、跨 session、ReadOnly、未信任 workspace、已删除 blob 和切分 UTF-8 均失败关闭。

后续变更（2026-11-20）：分页只在页尾裁掉不完整的 UTF-8 码点并按实际返回字节推进 `next_offset`，字符内部起点仍拒绝，未 EOF 且 limit 放不下下一字符时返回调大 limit 的错误。

脱敏只复用现有结构化 JSON 敏感键规则，不会扫描任意 stdout/stderr 字符串；artifact 仍是明文内容寻址 blob，不能把该入口描述为通用 Secret 检测器。R2 的有界摘要继续保留 artifact 引用，R4 负责在模型需要时重读实际内容。

配置 estimator 时，Engine 在每轮请求前记录 system prompt、tool schema、history、Tool result、其它 history 和总输入估算；未配置 estimator 时不伪造分解。该 Diagnostic 是本地估算，不等同 Provider 实报 usage 或费用。

本次真实基线的 MCP `echo` transport handshake 失败，注册工具为 0。没有可测的 MCP schema 负担，因此未实施按需加载或新的 schema 缓存层；after 新增 `read_artifact` 后，估算 tool schema 从 2,289 增至 2,444 tokens。

## 3. 自动验证

最终代码执行：

```bash
cargo test --offline -p pawork-app --lib tool_output::tests
cargo test --offline -p pawork-engine --lib injected_layers_prepend_system_and_emit_diagnostic
cargo test --offline -p pawork-storage --lib append_redacts_sensitive_values_before_event_projection_and_replay
./scripts/build.sh

rustfmt --edition 2021 --check \
  crates/app/src/tool_output.rs \
  crates/storage/src/session/event_store.rs \
  crates/storage/src/session/mod.rs
```

三组测试分别为 2、1、1 passed，均无失败。正式构建脚本成功并返回 `target/debug/pawork` 与 `target/debug/pawork-desktop` 两个产物路径；本轮使用前者，未运行 Desktop 专项门禁。本次真实对照使用的 Host SHA256 为 `f92e6fb689b9832cf0be2787386e6ed7b216738a46a9d356fcbd795e98f52478`。

主路径连续写入两份相同大输出，覆盖结构化 Secret、真实 blob、重复来源、短预览、正式 `open_store` 重启后的完整分页重组。失败路径覆盖跨 session、ReadOnly、未信任 workspace、`AlwaysAsk`、未知 id 和已删除 blob。重启夹具使用正式 workspace 绑定和 `open_store`，没有放松归属校验。

## 4. 真实 GLM 前后对照

### 环境与固定输入

- Host：`/Volumes/SSD/Code/Lib/Pawork/target/debug/pawork`。
- 工作区 W：`/Volumes/SSD/Code/Lib/Pawork/target/pawork-r4-rqqpir71`；before / after 分别使用 `W/before`、`W/after`。
- 证据目录 E：`/var/folders/vb/n1st0p_x2ll77rchhnk_d55w0000gn/T/pawork-r4-vdgvv42s`。
- 两边逐字使用 `W/prompt.txt`：只调用 `run_command` 原样生成 5000 行，`max_output_bytes=1000000`，再从实际输出回答 MARKER；命令未加管道、重定向或过滤。
- 当次参数均为 `--provider glm-coding --model glm-5.3 --approval-mode never-ask --trust-workspaces --json run`；instance 分别为 `r4-before` / `r4-after`，数据目录隔离。
- before session 为 `ses-3a86-18e32ede04a59418-1`，after session 为 `ses-9791-18e331db4702b908-1`。导出中的 `provider_request_started` 均明确记录 `glm-coding / glm-5.3`。

原命令实际输出为 5000 行、255,022 字节，目标值只在第 2500 行。两边最终答案均为 `MARKER=R4-ORCHID-9021`。

### 结果与代价

| 指标 | before | after |
| --- | ---: | ---: |
| Provider 请求轮数 | 2 | 3 |
| 各轮 input tokens | 2,622 / 66,120 | 2,783 / 7,141 / 7,819 |
| 整次 Run input tokens | 68,742 | 17,743 |
| 各轮 output tokens | 139 / 14 | 219 / 324 / 14 |
| 整次 Run output tokens | 153 | 557 |
| 整次 Run cache read tokens | 2,560 | 9,856 |
| cache write tokens | 0 | 0 |
| Provider 实报单请求峰值 input | 66,120 | 7,819 |
| 本地估算单请求峰值 input | 66,563 | 8,243 |
| 峰值请求的 Tool result 估算 | 63,916 | 5,115 |
| elapsed | 24.302 s | 37.640 s |

这一受控样本中，Provider 实报峰值 input 下降 88.17%，整次 Run input 下降 74.19%；本地估算峰值下降 87.62%，其中 Tool result 估算下降约 92.0%。after 多一次分页请求，output 增加 404 tokens，墙钟时间增加 13.338 秒。缓存读量、输入和输出同时变化，且没有本轮价格与费用证据，所以不把 token 变化换算成费用，也不把单次结果写成稳定性能结论。

after 的 `run_command` 预览为 16,902 字节，不含中部 MARKER。模型随后实际调用：

```text
read_artifact(
  artifact_id=46b7978f18485047d76a192d4817651da34f5bcaed611964826385ac02fa4abd,
  offset=126900,
  limit=2000
)
```

返回 `returned_bytes=2000`、`next_offset=128900`、`total_bytes=255022`、`done=false`，正文包含第 2490～2527 行附近内容，其中第 2500 行明确为 `MARKER=R4-ORCHID-9021`。轨迹证明模型实际读取了包含标记的分页内容，最终答案与该结果一致；标记字面量也存在于 prompt，不能仅凭答对判断分页成功。

### 证据位置与复验范围

原始轨迹与导出保存在 `E/before.stdout.jsonl`、`E/before-export.json`、`E/before.result.json` 及对应 `after.*`；命令原文在 `W/command.txt` 和 `W/prompt.txt`。协调会话已独立核对 after-export 的分页与用量。E 与 target 下的 W 是临时证据位置，后续可能被清理；本记录保留关键参数、事件结果和字节范围。

真实样本只覆盖一次大文本命令及一次居中分页，不证明任意输出形态、自然长任务或所有 Provider 都有同样收益。完整重组、重复 hash、权限拒绝和正式重启由定向回归覆盖。本轮未做 Desktop 真窗口验收，也未执行全 workspace 门禁。

Validated: `cargo test --offline -p pawork-app --lib tool_output::tests`（2 passed）、Engine 与 Storage 各 1 项定向测试、`./scripts/build.sh`、3 个 Rust 文件 rustfmt、Markdown 链接检查、`git diff --check`，以及相同 prompt 的真实 GLM before / after 对照。

Targeted regressions: 大输出短预览、真实 blob、结构化脱敏、重复来源、重启完整分页、跨 session / Policy / 生命周期拒绝、请求预算分解，以及实际 `read_artifact` 中部 MARKER 证据。

Full workspace gate: NOT RUN（当前未设置全量门禁）。
