# pawork-cli

> `pawork` 二进制的子命令层与三条程序化通道（`--json` / headless JSONL / ACP stdio）。位于宿主装配链中层：被 [apps/pawork](pawork.md) 独家消费，向下依赖 acp / gui-server / gateway / app / protocol / client / storage / transport / domain / engine / models（内部 11 包，依赖方向见 [../../architecture.md](../../architecture.md)）。

## 1. 职责与边界

- **职责**：clap 解析；七运行模式（chat / run / headless / acp / gui / service / gateway）与运维子命令；把 `AppCore`（[app.md](app.md)）装配成各通道所需宿主形态；终端渲染与终端审批交互。
- **同进程原则**：执行宿主仍是与 Core 同进程的 `pawork`。普通 `run()` 解析参数后加载 `AppCore` 再分发；`chat/run --gui-host` 显式作为已有 `pawork gui serve` 的认证客户端，在加载 Core 前分流，Run 由该 Host 的 Core 执行。`service` / `status` / `doctor` / `watch` / `shutdown` 同样在加载 Core **之前**运行（纯本机检查 / 系统服务操作，不需要 Provider 装配）。
- **边界**：ACP 通道不持有 Provider 凭证、不构造第二个 Core、不消费 GUI Connection Protocol frame；Core 执行统一走窄 port `AcpCommandHost`。`gui serve` 经 `pawork-app::GuiHostAdapter` 实现 `pawork_gui_server::GuiHost` 并装配 `GuiServer` 提供服务，本包不直接实现协议服务器。
- **不做**：Provider 调用、持久化实现、Policy 判定——全部由下层承载；本包只做参数解析、装配、翻译与呈现。

## 2. 模块与文件地图

| 路径 | 行数量级 | 承载内容 |
| --- | --- | --- |
| `src/lib.rs` | ~1300 | `Cli`（全局参数）与 `Command` 及全部子命令 enum（`SessionsCommand` / `AuthCommand` / `GuiCommand` / `AcpCommand` / `ServiceCommand` / `McpCommand` / `TasksCommand` / `PlanCommand` / `AgentsCommand` / `GatewayCommand`）；`run()` / `run_inner()` 分发（GUI / Tasks / Gateway 分支把同一次 data-dir 解析同时注入 Core 与对应宿主）；`run_models`（ADR-064 起 `--purpose <PURPOSE>` 可重复按 canonical 用途交集过滤，未知值 Usage 错误；用途无匹配时明确提示筛选结果为空；`--json` 条目增五布尔 `capabilities`）；`approval_host` 选择；`CliError`；clap 解析单元测试 |
| `src/chat.rs` | ~810 | `run_chat`（REPL + 单次）、`run_once`、`run_json`（`--json` 驱动）；REPL 斜杠命令处理；`drive_turn` Ctrl-C 取消；轮末 usage 行；`map_turn_error`；`--image` / `--video-url` 附件装配（合计上限 4；本地图片的拒绝、8 MiB 上限、描述符二次检查与文本说明 part 在本文件，base64 / MIME 调用 `pawork_app` 的 `base64_encode` / `image_media_type`）；`video_content_from_url`（`pub(crate)`，供 `chat_host`） |
| `src/chat_host.rs` | ~1660 | `--gui-host` 客户端：`GuiHostConnection`、WorkspaceList 根匹配、SessionCreate/Open、RunStart、空闲心跳、断线 Timeline、REPL 拒绝 `/compact` / `/model` / `/provider` / `/plan` |
| `src/sessions.rs` | ~700 | `sessions list/show/export/import/fork` 实现；`.jsonl` 首行签名嗅探（Codex 信封 / Claude 本地行 / Pi 默认）；`format_millis`（无时区库的 UTC 格式化） |
| `src/auth.rs` | ~120 | `auth list/set-key/login/logout`；OAuth 登录等待 5 分钟（`LOGIN_TIMEOUT`）；只显示掩码 |
| `src/gui.rs` | ~280 | `gui serve`：消费 `run_inner` 已解析的 Host data directory，派生单实例 socket/pid/token，向认证握手注入同一路径；单实例由实例级 `gui.lock` 独占锁保证（R-04，装配期获取，不再有探测-绑定竞态）、`TokenStore`、socket 目录 0o700、pid 文件（bind 成功后发布）、`GuiServer` accept 循环；握手能力由 `pawork_protocol::app::registry::gui_supported_capabilities()` **派生**（无手写清单）；R-11：`ConnectionSet` 登记活跃连接 + 每连接 reaper（`wait_done` 就绪即移除，探测短连接不再累积），退出按「关 listener → close 全部连接 → 逐 `wait_done` 收口 → 删除 PID → drop Host 持有者 → pty/Core shutdown → 随 Core 释放实例锁」排序，core 仍被共享时告警而不静默跳过 shutdown |
| `src/headless.rs` | ~510 | `headless --json-stdio`：`HeadlessHandler`（hello 协商、capability gate、compat import/history、事件轮询）；`HOST_CAPABILITIES` 常量 |
| `src/acp.rs` | ~590 | `acp serve` 进程循环：stdin 逐行 JSON-RPC 解析、`session/prompt` 并发 inflight、事件泵任务（泵退出即结束帧循环）、outbox 冲刷、EOF 后 30s drain 收尾；SQLite 重开后的 ACP 命令幂等回归；泵退出后帧循环结束的回归 |
| `src/gateway.rs` | ~110 | `gateway serve`（绑 127.0.0.1、PID 发布、Ctrl-C/SIGTERM 收尾）与 token 管理 / status / shutdown 的 Core 前处理（见 §3） |
| `src/ops.rs` | ~500 | `status` / `watch` / `shutdown` / `doctor`；`gui_socket_path` / `gui_token_path` / `gui_pid_path` 命名；`GuiPidRegistration` 发布 GUI 专属 PID 登记，`shutdown` 发信号前查验该登记；token 文件读取组装握手 proof；`InstanceReport` |
| `src/output.rs` | ~50 | crate 内 stdout 写出与 flush；关闭管道的 `BrokenPipe` 作为正常结束，其余写错误保持显式失败 |
| `src/service.rs` | ~450 | `service install/start/stop`：三平台（launchd plist / systemd user unit / Windows SCM）定义生成（R-15：systemd ExecStart 双引号包裹 + 反斜杠/双引号转义 + `%` 翻倍，plist `<string>` XML 五字符转义——含空格或 `&`/`<` 的路径解析后 argv 完整）；默认 dry-run；`--apply` 执行；stop 回收步骤（`TeardownStep`） |
| `src/vcs.rs` | ~200 | `diff`（分页 10 文件/页、git 概况走 stderr）与 `rollback`（列表 / 询问 / 确认 / Blob 还原） |
| `src/mcp.rs` | ~50 | `mcp list/test`：`McpServerStatus` 行渲染（name / transport / state / tools / last_error），`--json` 直接序列化数组 |
| `src/usage.rs` | ~50 | `usage`：`usage_overview` 投影（provider / session / LocalLedger / 配额窗口） |
| `src/tasks.rs` | ~190 | `tasks list/status/cancel`；`register` 因 Catalog CLI 无执行体而明确拒绝；cancel 把活动任务经鉴权 GUI 连接路由到当前实例 Host（API ≥1.23），旧 Host / 不在线 / CLI 宿主任务显式报错 |
| `src/plan.rs` | ~140 | `plan show/create/replace/submit/approve/reject`；session 缺省 `latest`，create 仅在无既有会话时新建，查询存储等错误原样失败 |
| `src/agents.rs` | ~35 | `agents demo`：多 Agent 编排演示报告输出 |
| `src/import.rs` | ~80 | `import <tool>`：compat 配置导入向导（预览 / 确认 / 应用） |
| `src/approval.rs` | ~125 | `InteractiveApprovals`：stderr 打印审批摘要 + 从 stdin 读 `y`/`a`/`n`；取消 token 优先（biased select） |
| `src/adapter.rs` | ~260 | `AppCore` → `GuiHostAdapter` 装配助手；`command_envelope` / `wrap_response` / `stamp_automation`（Automation 身份戳）；`CliAcpCommandHost`（实现 `AcpCommandHost` 窄 port；`stamp_acp_command` / `stamp_acp_query` 保留合法 `acp:<client>` 身份） |
| `src/render.rs` | ~630 | `TextSink`（`AgentEventSink` 实现）：文本流 → stdout，thinking / 工具活动 / 审批往返 / 沙箱回退 notice / 截断提示 → stderr；SEARCH-1 起 ServerTool 活动行（Started 登记、Completed `⚙ name · N citations`、Failed `✗`，引用逐条显示标题与 URL，晚于 Completed 的引用仍显示；中间进度帧不刷屏） |
| `src/error.rs` | ~80 | `format_provider_error`：`ProviderErrorKind` → 中文可读错误（不重试、不打印 Secret） |

模块均私有；公开 clap 类型、`run` 与 `format_provider_error`。ACP 公共 API 直接消费 [acp](acp.md)，不保留 channels 外壳。

OPT-1 / ADR-053：`gui::run_gui` 经 `AppCore::set_approval_host` 只接线 GUI 审批回调，保留加载后的 Global/逐项目配置与显式启动覆盖来源。正式启动脚本默认跟随保存配置，环境 `PAWORK_DESKTOP_APPROVAL_MODE` / `PAWORK_DESKTOP_TRUST_WORKSPACES=1` 仍可显式覆盖当次启动。

## 3. 对外 API 面

`src/gateway.rs`：第七运行入口 `gateway serve [--port 17432]`，以及 `gateway token issue --client <name>` / `list` / `revoke <id>`、`gateway status` / `shutdown`。类型为 `GatewayCommand` / `GatewayTokenCommand`；token 命令在 Core 装配前执行，无供应商网络操作。状态/停止核对活跃实例登记、独占锁与 PID。HTTP 和通用接入方法见 [model-gateway](../model-gateway.md)。现有顶层 status/shutdown 与 service 命令仍只操作 GUI。clap 帮助为中文：`gateway` 是本机可复用的 OpenAI 兼容模型 API；`serve` 只在 127.0.0.1 上提供服务；`token` 按客户端签发、列出或撤销，签发明文只显示一次，列表不含明文；`status` / `shutdown` 分别查看与停止本机网关。命令名、`--port` 默认 17432 和 token 行为不变。

### 3.1 Rust API（消费方仅 [apps/pawork](pawork.md) 与集成测试）

- `pub async fn run() -> ExitCode`——唯一入口；错误打印到 stderr 并返回 `FAILURE`。
- `pub struct Cli` / `pub enum Command` 及各子命令 enum（clap derive，测试可 `try_parse_from`）。
- ACP wire/actor/port 由 [pawork-acp](acp.md) 导出，CLI 仅实现私有 `CliAcpCommandHost` 并装配 stdio。
- `pub use format_provider_error`。

### 3.2 全局参数

| 参数 | 含义 | 默认 |
| --- | --- | --- |
| `--provider` / `-p` | 覆盖 config 的 default_provider（配置里的 provider id） | 配置值 |
| `--model` / `-m` | 覆盖 config 的 default_model（上游 model id） | 配置值 |
| `--instance` | 隔离实例名（数据目录子路径，影响 socket / token / pid / db 命名） | `default` |
| `--json` | 机器可读输出；chat/run 时 stdout 为 `HeadlessResponse` JSONL（无 hello） | 关 |
| `--approval-mode MODE` | 审批强度五档（见 §4.7） | `read-only`（沿用 V1：不改模式就不会写入） |
| `--trust-workspaces` | 显式信任本进程打开的 workspace；不写配置，仅供可信启动方使用 | 关 |
| `--computer-native <MODE>` | CU-21：`host` 选本机后台、`isolated` 显式选容器 GuestSurface；CU-26：`wayland` 显式选专用 Wayland guest seat；只覆盖本次 Host 装配，不写配置 | `host` |

### 3.3 子命令（以源码 `Command` enum 为准）

**会话与对话**

| 命令 | 用途 | 关键参数 | 输出 / 交互形态 | 安全 / 审批语义 |
| --- | --- | --- | --- | --- |
| `chat` | 流式多轮对话（REPL）或单次提问 | `--prompt`（单次后退出）、`--resume`（完整 id / 唯一前缀 / `latest`）、`--branch`（需 `--resume`，进入前切 branch）、`--image`（可重复；png / jpeg / gif / webp，每个不超过 8 MiB；只用于本次 `--prompt`，REPL 与 `--json` 拒绝） | 文本：assistant 增量 → stdout，thinking / 工具活动 / 提示 → stderr；非 TTY 无 `--prompt` 时读 stdin 一行；`--json` 需 `--prompt` | TTY 用 `InteractiveApprovals`（y/a/n）；`--json` 或 stdin 非 TTY 一律 `DenyAllApprovals` |
| `run <prompt>` | 非交互单次任务 | 位置参数 prompt、`--image`（可重复，限制同 `chat`；`--json` 拒绝） | 同 `chat --prompt`；`--json` 输出 `HeadlessResponse` JSONL | 同上（fail-closed） |
| `sessions list` | 按更新时间列未归档会话 | — | 文本 tab 分隔（id / 更新时间 / 标题）；`--json` 数组 | 只读 |
| `sessions show <session>` | 会话元数据 + 投影消息 | 位置参数支持前缀 / `latest` | 元数据、usage、逐条消息、model switches（读 `model.switched` Diagnostic 事件投影 from/to） | 只读 |
| `sessions export` | 导出 export v3 JSON | `--session`、`--out`（默认 `{session_id}.export.json`） | 写文件并回显路径；`--json` 且无 `--out` 时文档直接打 stdout | 只读源会话 |
| `sessions import` | 导入会话 | `<path>` 或 `--from claude\|codex`（与 path/format/source 互斥）；`--format export\|compat\|pi`；`--source claude\|codex\|grok\|cursor` | 省略 format 按文件名 + `.jsonl` 首行签名嗅探；批量模式输出逐文件状态（imported / deduplicated / error）与汇总，有失败则以错误退出 | 只读源文件；写本机 session 库 |
| `sessions fork <event>` | 从历史事件分叉新 branch | `--session`、`--no-switch`（默认切换，与 Host SessionFork 一致） | branch id 形如 `fork-{millis}-{事件前8字符}` | 只写本会话分支元数据 |

**目录与凭证**

| 命令 | 用途 | 关键参数 | 输出 / 交互形态 | 安全 / 审批语义 |
| --- | --- | --- | --- | --- |
| `models` | 列 provider 模型目录 | 全局 `-p` 可切目录视角；`--purpose text/image_input/image_output/video_input/web_search`（ADR-064，可重复取交集） | 文本按六首发通道顺序聚合 + config 自定义 provider，无静态条目的通道提示「login/set-key 后运行期探测」；定价按 micros → 每 M token 货币展示；`--json` 形状标注 unstable（条目含 `capabilities`） | 目录兜底装配（允许默认 provider 缺凭证） |
| `auth list` | 各通道凭证状态 | — | 表格：provider / kind / source / **掩码** / 过期时间；ADR-056 起双形态通道两类已存凭证各占一行 | 不显示明文 |
| `auth set-key <provider>` | 写入 API key | — | key 从 stdin 单行读入；结果只回显掩码 | 明文只经 stdin 进 auth 文件，不回显、不落日志 |
| `auth login <provider>` | OAuth 登录 | — | PKCE 回调或 Device Flow；URL / user code 走 stderr；最长等待 5 分钟 | token 落 auth 文件 default 条目 |
| `auth logout <provider>` | 删除凭证 | — | 删 auth 文件 default 条目 | env fallback 不受影响 |

**改动、回滚与扩展**

| 命令 | 用途 | 关键参数 | 输出 / 交互形态 | 安全 / 审批语义 |
| --- | --- | --- | --- | --- |
| `diff` | 会话累计改动（结构化 hunk） | `--session`、`--page`（每页 10 文件，从 1 起） | 文本渲染或 `--json` 对象（含分页元数据）；git 概况（branch / dirty / worktree）始终走 stderr | 只读 |
| `rollback` | 回滚到写前 checkpoint | `[checkpoint]`（`{run_id}` 或 `{run_id}/{tool_call_id}`）、`--session`、`--yes` | 无 id：TTY 打印列表并询问；`--yes` 自动取最近一个 run；确认 `y/N` 后 Blob 还原并逐文件回显（不用 `git reset --hard`） | `--json` / 非 TTY 必须显式 checkpoint id（拒绝隐式选择） |
| `mcp list` | 列已配置 MCP server 与已发现工具 | — | 表格：name / transport / state / tools / 错误 | 只读 |
| `mcp test [name]` | ping / list_tools 探测 | 省略 name 探测全部 | 同上（带探测结果）；全量模式完成全部探测并输出完整表格，再按是否有失败决定退出码 | 只发探测请求 |
| `import <tool>` | 导入外部工具配置 | `claude\|codex\|grok\|cursor\|pi`；`--yes`（跳过确认）；`--dry-run`（只预览） | 预览 → 确认 → 应用报告（applied / skipped / plan 路径 / 源文件未变提示） | 只读源文件；写 `.pawork/`；非交互必须 `--yes` 或 `--dry-run` |

**程序化通道与 GUI / 服务**

| 命令 | 用途 | 关键参数 | 输出 / 交互形态 | 安全 / 审批语义 |
| --- | --- | --- | --- | --- |
| `headless` | JSONL 协议入口（SDK / 编程驱动） | `--json-stdio`（必须显式给出，否则 Usage 错误） | stdout 只写 JSONL 协议帧（含 hello 握手）；见 §4.4 | 审批走 `GuiApprovalHost`；capability gate fail-closed |
| `acp serve` | ACP 编辑器通道（JSON-RPC stdio） | 裸 `acp`（无 `serve`）是解析错误 | stdio JSON-RPC（wire protocolVersion 1）；见 §4.5 | 审批转成 `session/request_permission`；registry `acp` 列准入 |
| `gui serve` | 本机 GUI 协议服务（单客户端切片） | `--socket`（覆盖默认路径） | 前台阻塞 accept 循环；Ctrl-C 退出；单实例由装配期 `gui.lock` 独占保证（R-04），冲突即拒绝装配 | Token 认证（`gui.token`）；socket 目录 0o700；审批走 `GuiApprovalHost` 转发给 GUI 客户端 |
| `service install` | 生成（或写入）开机常驻定义 | `--apply`（缺省 dry-run 只打印 plan 与激活提示） | plan 文本（macOS launchd plist / Linux systemd user unit / Windows `sc create`）；`--json` 输出对象（service / action / dry_run / plan / platform） | 默认不改系统；服务入口硬编码为 `<exe> --instance <i> gui serve` |
| `service start` | 启动已安装服务 | `--apply` | `launchctl load` / `systemctl --user start` / `sc start` | 同上 |
| `service stop` | 停止并回收服务 | `--apply` | 回收步骤序列：前缀命令尽力执行，**最后一步（删单元文件 / `sc delete`）必须落地**，避免 KeepAlive / 登录再拉起 | 同上 |

**运维与其他**（`service` / 下列前四条在加载 `AppCore` 之前运行）

| 命令 | 用途 | 关键参数 | 输出 / 交互形态 | 安全 / 审批语义 |
| --- | --- | --- | --- | --- |
| `status` | 本机 gui serve 状态 | 全局 `--instance` | `InstanceReport`：instance / data_dir / socket(+listening) / pid_file / session_db / pid | 只做 300ms socket 探测 |
| `watch` | 订阅本机 gui serve 事件直到 Ctrl-C | 全局 `--instance` | `--json` 输出 `HeadlessResponse::Event` JSONL；文本模式事件提示行走 stderr | 需 token 文件组装握手 proof，缺失显式失败 |
| `shutdown` | 停止本机 gui serve | 全局 `--instance` | 读取 pid 文件并核对该 PID 的 GUI 专属登记锁，再执行 Unix `kill -TERM` 或 Windows `taskkill /F` | PID 缺失或该登记锁未持有时返回错误，包括崩溃遗留 PID 和同实例网关 PID |
| `doctor` | 本机装配自检 | 全局 `--instance` | status 全量 + 监听时追加握手探测（`GuiClient` 3s 超时，报告 client id 与能力数；失败原因附于 `handshake:` 行） | 同 `watch` |
| `usage` | 用量与本地配额（LocalLedger） | `--session` | provider / session 用量 / ledger 累计 / 配额窗口（used / limit / remaining / confidence） | 只读 |
| `tasks list/status/cancel` | 后台任务 | `status`/`cancel` 接 task id | 表格或 `--json`；cancel 回显级联取消的 id 列表 | `register` 保留解析但始终 Usage 拒绝，Catalog CLI 不登记无执行体任务 |
| `plan show/create/replace/submit/approve/reject` | Plan 审批流 | `--session`（默认 `latest`）、`--title`、`--step`（可重复、create/replace 必填）、`reject --reason` | `plan_id@version 标题 评审状态` + 步骤清单 | 评审状态机由 app 层承载；create 仅在 `latest` 返回 SessionNotFound 时新建，存储、权限等错误不触发新建 |
| `agents demo` | 多 Agent 编排演示 | `--cancel`、`--budget-tokens` | 报告：parent / workers / cancelled / budget-gate / 事件序列 | — |

### 3.4 REPL 斜杠命令（`chat` 交互模式）

| 命令 | 行为 |
| --- | --- |
| `/exit`、`/quit` | 退出（空闲时连按两次 Ctrl-C 亦可） |
| `/compact` | 手动压缩当前会话：与自动链同一 engine 函数与事件序，回显 `before → after` 消息数 |
| `/model [name]` | 无参列当前 provider 静态目录；有参切换并落 `model.switched` 事件 |
| `/provider <id> [model]` | 切换 provider（可选同时切模型），事件流记录变更 |
| `/plan show\|create\|replace\|submit\|approve\|reject` | Plan 操作；create/replace 语法 `Title \| step1 \| step2` |
| `@file` | 消息内的工作区文件引用，经 `expand_at_refs` 展开后进入本轮内容 |

API 1.24 视频：`chat --prompt` / `run` 接受重复 `--video-url <HTTP(S)>`，与 `--image` 合计最多 4 项；按 URL 后缀选择 MIME，校验无内嵌凭据后构造 canonical Video。交互无 prompt 和 JSONL 简写路径不支持该参数，明确返回 Usage 错误；不下载媒体，不写配置默认。`--video-url` 的 clap 帮助为中文，并写明与 `--image` 合计最多 4 项；`chat` 同时写明只作用于本次 `--prompt`，REPL 与 `--json` 不接受，`run` 写明 `--json` 不接受。超过上限时 Usage 为「--image 与 --video-url 每轮合计最多 4 项」。计数仍是两项长度之和大于 4，发生在读取本地图片之前。

CU-10：`chat` / `run` 增加可选 `--gui-host[=<SOCKET>]`，裸标志使用当前 data-dir / instance 的默认 socket，自定义值必须用等号；token 仍来自同一实例。需要 TTY 和 Host API ≥1.27；未指定时沿用本进程 Core。共享模式拒绝 `--json`、`-p/-m`、`--approval-mode`、`--trust-workspaces`、`--branch`、`--image` 和 `--resume latest`，逐条说明原因；resume 仅接受完整 session id 并核对 workspace，视频仍只接受单次 prompt。共享 REPL 的 `/compact`、`/model`、`/provider`、`/plan` 显式拒绝。

## 4. 核心行为与数据流

2026-09-24：`tasks cancel` 将活动任务的稳定 ID 经鉴权 GUI 连接路由到当前实例 Host（API ≥1.23），输出真实取消 ID；终态幂等返回空列表。旧 Host、不在线或 CLI/headless/ACP 任务明确报错并提示原宿主，不修改快照冒充取消。GUI Host 接 SIGINT/SIGTERM 后先取消运行、等待持久终态与连接回收，再执行 Core shutdown；关闭单个 GUI 窗口仍不取消 Run。

1. **启动与装配**（`run_inner`）：
   - clap 解析 → `normalize_instance`；`service` / `status` / `doctor` / `watch` / `shutdown` 五命令直接进入 pre-core 分支返回。
   - `gui serve` 在加载 Core 前只解析一次实际 data directory：同一个 `PathBuf` 同时写入 `AppLoadOptions.data_dir` 并传给 `run_gui`；Core 存储、socket/pid/token 派生和 Accepted 握手元数据因此不会分叉。`--socket` 只覆盖 endpoint，不改变 data directory。
   - 组装 `AppLoadOptions`（provider / model / instance / `parse_approval_mode` / `trust_workspaces` / approval_host）；`--trust-workspaces` 只设置本进程显式覆盖，不修改配置；gui / headless / acp 三命令强制换 `GuiApprovalHost`。
   - 目录与协议入口类命令（models / sessions / auth / diff / rollback / mcp / import / headless / acp / gui / gateway / usage / tasks / plan / agents）用 `AppCore::load_for_catalog`（容忍默认 provider 缺凭证的目录兜底装配），其余（chat / run）用 `AppCore::load`。
   - 普通命令路径在结果返回前执行 `core.shutdown()`，快路径命令（gui / headless / acp / json 驱动）各自负责收尾。
2. **交互式 chat 一轮**：
   - REPL 启动横幅（provider / model / 快捷键说明）走 stderr；`> ` 提示后读行，斜杠命令就地处理；首条普通消息触发 `create_session` 并回显 `session <id>`。
   - `expand_at_refs` 展开 `@file` → 追加 user `Message` → `core.chat_turn` 驱动，事件经 `TextSink` 渲染：assistant 文本增量进 **stdout**；`thinking: …` 前缀行、`⚙ 工具 detail (字节数)` / `✗ 工具 detail (原因)` 活动行、`run_command` 的 `（Ctrl-C 取消当轮）` 提示、`? approve 工具: 原因` 与决策回执行、`[stderr]` 分段（彩色终端红色）、沙箱回退 notice、`已截断` 提示全部进 **stderr**。
   - 需要审批时 `InteractiveApprovals` 在 stderr 打印 `approve <tool> <path> [risk]` + message + preview（写类工具带 diff/hunk 预览），从 stdin 读 `y`（一次）/ `a`（本 run）/ `n`（拒绝）；等待期间收到取消 token 立即返回 `Cancelled`。
   - Ctrl-C 取消当轮（`CancelHandle.cancel(CancelReason::User)` 后等 turn 收尾）；轮末从事件流重放同步本地 history，并打 `tokens: turn in/out | session in/out (cache read/write) | ~费用` 行（registry 无定价条目不编造费用）。取消在 REPL 中不中断循环，单次模式（`--prompt` / `run`）向上抛 `Cancelled`。
3. **`--json` 单次驱动**（`chat --prompt --json` / `run --json`）：
   - 不走 `TextSink`，改经 `GuiHostAdapter`：`SessionOpen`（resume）或 `SessionCreate` → `RunStart`（每个命令响应各打一行 `type=response` 帧）。
   - 订阅事件流，逐事件打 `type=event` 帧，直到本 run 的 `RunChanged` 终态（Completed / Cancelled / Failed / Interrupted）。
   - Ctrl-C 发 `RunCancel`（不退出，等终态帧）；事件订阅滞后打 `Backpressure` 错误帧并以错误退出。Completed 退出 0；Cancelled / Failed / Interrupted 均非 0，事件流在终态前关闭也非 0；Cancelled 只由顶层打印一次「已取消」。REPL 模式不支持 `--json`（缺 `--prompt` 直接 Usage 错误）。
4. **headless 会话驱动**（`--json-stdio` 必须显式）：
   - `hello` 握手：`negotiate_api_version_with` 协商 api version，失败回 `IncompatibleApiVersion` 错误帧；授予能力 = 客户端请求 ∩ `HOST_CAPABILITIES`（Sessions / Runs / Streaming / CompatImport / CompatHistory）。
   - 每条命令 / 查询按 **protocol registry** 的 `headless` 列映射到 capability 做 gate：未授予 → `UnsupportedCapability`；registry 未映射（`None`）→ 同样拒绝（fail-closed）。
   - `SessionClientContextReplace` 额外要求目标 session 是本连接经 SessionCreate / SessionOpen 打开的（`owned_sessions`），否则 `CompatRejected`。
   - `CompatImport` / `CompatHistory` 直连 `SessionStore`（支持 dry-run 与游标分页）。授予 Streaming 后 `poll_event` 持续转发事件帧，滞后发 `Backpressure`；未授予时仅节流休眠。协议循环本体（帧解析 / hello 时序）由 `pawork-protocol::headless::stdio::run_loop` 承载（见 [protocol.md](protocol.md)）。
5. **ACP 会话驱动**（`acp serve`）：
   - 进程循环逐行解析 JSON-RPC：`session/prompt` 请求 spawn 为 inflight 任务（prompt 阻塞至 run 终态），其余请求就地串行；通知与响应回执转交 `AcpHost`；每帧后冲刷 outbox。事件泵退出（订阅滞后、出站写失败或事件流关闭）后帧循环随之停止读取 stdin，不再接受新的 prompt；此后沿 drain 收尾路径以错误退出（非零），帧处理后 outbox 冲刷失败同样以错误退出。
   - `AcpHost` 内部是**单 actor**（独立 OS 线程 + current_thread runtime）独占全部可变状态：普通信箱（Mail）串行处理请求 / 事件泵 / outbox drain；`session/cancel` 与 `$/cancel_request` 走**紧急信箱**（UrgentMail，biased 优先），不被队头 prompt 或 Core dispatch 阻塞——Core 调用经 `interruptible_core_call` 挂起期间仍处理紧急件（其余邮件暂存 deferred 队列）。
   - **prompt 串行**只覆盖建立临界区：`reserve_prompt_occupancy`（同 session 已有活跃 prompt → `ERROR_INVALID_REQUEST` 拒绝）→ adapter decode → `RunStart` dispatch → 绑定 run id；绑定后 turn 执行期跨会话可并发。占用窗口内到达的 cancel 记入 `early_session_cancel` / `early_request_cancel` 标志，绑定完成后立即重放。
   - 事件回译：`RunChanged` 终态结算 prompt（映射见 §5），经 outbox 末尾的 `FlushBarrier` 保证此前全部帧写出后才释放；`ToolApprovalRequired` → `session/request_permission` 请求（选项固定 allow-once / reject-once），客户端响应回译为 `ToolApprove` 命令；其余可表示事件 → `session/update` 通知；`Diagnostic` 有意丢弃（不新增 update 臂）。run 归属未知的事件暂存 `held_events`，绑定后冲刷。
   - 订阅滞后 → `fail_closed_all_prompts`：清空 occupancy / pending / run 映射 / held_events，全部未决 prompt 以 Failed 释放，并释放 outbox 中全部屏障；清账本前先拍下已绑定 run 与挂起权限，清空后对每个 run 补发 `RunCancel`、对每个 pending permission 补发 `ToolApprove Deny`（best-effort 补偿，避免 Core 侧悬挂）。连接期和 EOF drain 共用 actor 创建时取得的唯一订阅，真实 Lagged 仍 fail-closed，不伪造序列起点。stdin EOF 后最多 drain 30 秒（`ACP_DRAIN_TIMEOUT`）等待活跃 run 收尾，inflight 任务 join 超时 2 秒后 abort。
6. **gui serve 生命周期**：
   - 单实例由实例级 `gui.lock` 独占锁保证（R-04）：装配期（打开库与 bind 之前）按 `InstanceRole::GuiHost` 获取并持有整个生命周期，锁冲突即拒绝装配——不再有「探测-绑定」竞态，崩溃遗留 socket 文件由 bind 侧 stale 清理兜底。
   - 以 `run_inner` 传入的同一 data directory 加载或生成 `gui.token`（`TokenStore`）→ `HandshakeService`（能力由 registry `gui_supported_capabilities()` 派生，并用 `with_host_data_dir` 注入该目录）+ `TokenAuthenticator` → bind 成功后独占 `gui-serve.<pid>.lock` 并写 pid 文件 → 认证成功的 Accepted 握手发布可选只读元数据 → accept 循环把连接句柄登记进 `ConnectionSet` 并挂 reaper（R-11，`wait_done` 完成信号到达即移除；`SessionHandle` 提前 drop 会令客户端握手 Broken pipe）。
   - SIGINT/SIGTERM 关闭监听后有序收口：触发所有 Run 取消 → close 全部连接并等待 `wait_done` → 等待受管理任务持久终态 → 删除 pid、释放 PID 登记锁与 Host 持有者 → 关闭 PTY 与 Core；Core 仍被持有时显式报错，不再告警后跳过 shutdown。关闭单个 Desktop 窗口不触发 Host 退出。
7. **审批五档与宿主选择**：
   - `--approval-mode` 五档：`always-ask` / `ask-for-writes` / `ask-for-dangerous` / `never-ask` / `read-only`（kebab 与 snake 拼写均可；缺省 `read-only`）。已移除的旧档 `on-failure` 保持拼写兼容，**映射为 `NeverAsk`**；未知档报错并列出合法值。
   - `--trust-workspaces` 与审批档正交：它只声明启动宿主对当前 workspace 的信任，不自动降低审批档，也不让 workspace 内容自我提权。
   - 宿主选择与档位正交：`--json` 或 stdin 非 TTY → `DenyAllApprovals`（fail-closed）；TTY 交互 → `InteractiveApprovals`；gui / headless / acp → `GuiApprovalHost`（审批经通道转发给客户端决策）。
8. **sessions import 格式嗅探**（省略 `--format` 时的决策序）：
   - 文件名以 `.jsonl` 结尾 → 逐行读到首个**完整**非空行（不截断，超长首行也不误判）解析 JSON 签名：含 `timestamp` + `type` + `payload` → compat / Codex 信封；含 `sessionId` + `type` 且**无** `payload` → compat / Claude 本地行（首行常为 ai-title / queue-operation 等无 message 行）；签名不明确 → Pi 默认。
   - 文件名以 `.export.json` 结尾 → export。
   - 其他文件读全文：JSON 对象含 `"schema_version"` → export；否则 → compat（来源待 `--source` 指定）。
   - 均不匹配 → 显式报错要求 `--format export|compat|pi`，不猜测。
   - `--from claude|codex` 批量路径跳过嗅探：扫描本机会话目录后逐文件按 compat + 对应来源导入。

## 5. 契约与不变量

- **隔离表面选择（CU-21 / CU-26）**：`--computer-native` 只接受 `host` / `isolated` / `wayland`（区分大小写），其它值报 Usage 错误。选 isolated 或 wayland 都不签目标授权，也不把缺失容器或 guest 回退到本机；共享 `--gui-host` 的客户端沿用已连接 Host 的选择。wayland 的专用容器验收、生产例外与未验证限制见 [computer-use](computer-use.md) 第 6 节。

- **显式共享 Host（CU-10）**：`--gui-host` 在 Executor Core 装配前分流，通过既有 `GuiClient` / GUI Connection Protocol 认证；本进程不创建第二个 Core。Host / token 缺失、认证或版本失败如实报错，不回退本地执行。cwd 必须唯一匹配 Host 已登记的 workspace root，resume 必须属于该 workspace。握手名 `pawork-cli` 只供 Host 在 RunStart 固定目标等批开关，不能签授权；目标批准仍经过 GUI 的既有命令与同一 registry。事件 ACK、Resume 和 SessionGet Timeline 用于观察原 run_id；连接全局游标与持久会话游标分别使用，分页末尾不冒充 Run 终态。REPL 等输入期间每 15 秒心跳，保持同一个未完成的读取 future，半行跨心跳不丢字节；心跳失败后下一轮输入先恢复连接。Ctrl-C 监听覆盖当轮观察、重连和 Timeline 查询，恢复后向原 Run 发送 RunCancel 并等待真实终态；协议拒绝只打印一次，传输未送达才在恢复后重试。监听结束或连接断开本身不取消 Run、不新建 Run、不重派发；每轮结束回收信号监听任务。

- **stdout 协议纪律**：`--json` 与 `headless --json-stdio` 下 stdout 只承载 JSONL 协议帧；`acp serve` 的 stdout 只承载 JSON-RPC 帧。文本说明、URL、审批提示、git 概况、日志一律走 stderr。
- **stdout 关闭管道**：crate 内 `print!` / `println!` 与显式 flush 统一经 `output.rs`；下游关闭管道产生的 `BrokenPipe` 正常退出 0，不 panic，其余写错误仍按原错误路径报告。
- **HeadlessResponse 形状**（冻结，见 [../contracts.md](../contracts.md)）：`type = event | response | error`（headless 通道另有 hello / hello_ack 握手对；`--json` 模式无 hello）。错误帧 `kind` 取 `ProtocolErrorKind`（本包用到 IncompatibleApiVersion / UnsupportedCapability / CompatRejected / Backpressure / Internal）。编码统一走 `pawork-protocol::headless::translate::encode_protocol_response`，本包不得自拼 JSON 帧。
- **headless capability gate**：`HOST_CAPABILITIES` 五项由测试钉死快照；registry `headless` 列必须 ⊆ `HOST_CAPABILITIES`（测试断言）；**未映射命令 fail-closed**——`command_entry().headless == None` 一律 `UnsupportedCapability`，不得静默放行（`WorkspaceAdd` 有定向回归）。
- **ACP wire 契约**：`PROTOCOL_VERSION = 1`（整数）；实验 v2 握手显式拒绝（-32602，错误信息点名 experimental v2）；`initialize` 每连接一次。JSON-RPC 错误码固定：-32700 Parse / -32600 InvalidRequest / -32601 MethodNotFound / -32602 InvalidParams / -32603 Internal / -32800 RequestCancelled / -32000 AuthRequired / -32002 ResourceNotFound。params 未知字段（除保留 `_meta`）一律 -32602；`session/request_permission` 响应是嵌套 outcome 形状，扁平形状与未知字段拒绝。`fixtures/v1` 的 golden **先于实现改动**（冻结契约清单见 [../../design.md](../../design.md)）。
- **RunState → StopReason 映射**（ACP prompt 结果）：Completed → `end_turn`；Cancelled / Interrupted → `cancelled`；Failed → JSON-RPC internal error（"prompt turn failed in Core"）。
- **GUI 握手能力派生**：`gui serve` 对外宣告的 capability 集不手写，恒等于 `pawork_protocol::app::registry::gui_supported_capabilities()` 的派生结果——registry 增删命令映射时 GUI 宣告自动跟随；禁止在本包重新出现字面量能力清单。
- **GUI 数据目录单源**：Core 加载、socket/pid/token 路径和 API 1.9 Accepted `host_data_dir` 必须消费 `run_inner` 的同一个解析结果；不得在 `run_gui` 二次读取环境或按 endpoint 反推。`host_data_dir` 只作当前认证客户端的只读展示元数据，不进日志、事件、ledger 或文件操作输入。
- **ACP 命令准入**：registry `acp` 列即 ACP 可达命令全集（当前 `session_create` / `run_start` / `run_cancel` / `tool_approve`，测试钉死）；adapter decode 产物与宿主自构命令都过 `admit_acp_command`，列外命令 `ProtocolUnsupported`。禁止在本包另维护一份命令名字表——三通道可用性一律查 protocol registry（headless 列 / acp 列 / `gui_supported_capabilities()`）。
- **ACP 命令幂等键**：AcpHost 在两条命令派发入口把 adapter 原命令 ID 改为 `<connection_id>-<原 acp command_id>`，再经 `CliAcpCommandHost` 进入 Core；同一连接内重试键不变，跨 Host / SQLite 重开后复用请求或权限数字 ID 不会重放旧账本响应。JSON-RPC ID、wire 与审批规则不变。
- **审批 fail-closed**：`--json` 或 stdin 非 TTY 时任何审批请求都被拒绝（`DenyAllApprovals`）；ACP 权限选项固定 `allow-once` / `reject-once`，未知 option id 拒绝；客户端错误响应视为 Deny，`-32800` 视为 Cancel。
- **通道身份戳**：三条程序化通道进 Core 的命令 / 查询一律 `CommandSource::Automation` + `ActorIdentity::Automation`（名称分别 `cli-json` / `headless` / ACP 侧）；ACP 通道由 `CliAcpCommandHost` 强制 `source=Automation` 并拒绝伪装 User——adapter/host 构造的合法 `acp:<client>` Automation 身份（含 `acp:pawork-acp`）原样保留，其余身份回退为 `acp`；`CliAcpCommandHost` 不改写收到的 `command_id` / `idempotency_key`，ledger scope 仍按 `CommandSource` 取 `automation`。普通 CLI command id 前缀为 `cli-<name>-<进程命名空间>-<n>`（命名空间 = pid + 纳秒，进程级 OnceLock，防 command_ledger 跨进程撞键重放旧响应）；ACP 命令 ID 的连接命名空间见上条。
- **ACP 错误映射为显式表**：`AdapterError` → JSON-RPC 码、`AdapterErrorFrame.code` 字符串 → 码、canonical `ErrorContext.category` → 码三张映射都在 `map.rs` 落表（NotFound → -32002、Authentication/Authorization → -32000、InvalidRequest → -32602、Cancelled → -32800、其余 → -32603）；`Artifact` 响应在 ACP 通道不支持（-32603）。
- **凭证红线**：明文 key 只经 stdin 进 auth 文件；`auth list` 只显示掩码与来源；`format_provider_error` 对认证错误不透传上游消息原文。
- **单实例与文件权限**：`gui serve` 经实例级 `gui.lock` 独占锁防双实例（R-04，装配期获取，先于打开库与 bind）；socket 父目录（位于数据目录内时）强制 0o700；token 文件缺失 / 空内容显式失败，不回退为无认证。
- **实例角色与恢复隔离**（R-04/R-24）：装配按命令决定 `InstanceRole`——`gui serve` → `GuiHost`；`gateway serve` → `Gateway`；`chat` / `run` / `headless` / `acp` / `agents` → `Executor`（登记活跃、确认无其他活跃宿主才清扫）；其余旁路查询（`sessions` / `models` / `usage` / `tasks` 等）→ `Catalog`（不取锁、永不触发启动清扫）。
- **实例命名契约**（`ops.rs` 定义、lib.rs 测试钉死 default 命名不因 instance 参数化回归漂移）：
  - default instance：socket `pawork-gui.sock`、token `gui.token`、系统服务名 `pawork`；
  - 命名 instance `<i>`：socket `pawork-gui-<i>.sock`、token `gui-<i>.token`、服务名 `pawork.<i>`；
  - pid 文件固定为 `<data_dir>/<instance>/gui-serve.pid`（`instance_dir` 来自 `pawork-app`，default 实例同样落在 `default/` 子目录），同目录的 `gui-serve.<pid>.lock` 由对应的 GUI Host 持有。旧版本的 GUI Host 需要重启以发布新登记，顶层 `shutdown` 才能校验其归属。`status` / `watch` / `doctor` / `shutdown` 与 `gui serve` 共用这一组命名函数，不得各自拼路径。
- **ACP 单 actor 不变量**：全部可变状态由 actor 独占，公开 API 经信箱进出（快照经 `watch` 只读发布）；禁止 `std::sync::Mutex` / `RwLock`；同 session 同时至多一个 prompt；prompt 结果必须经 `FlushBarrier` 在此前帧全部写出后才释放；cwd 必须位于已登记 workspace root 内（组件级前缀匹配 + 两侧 canonicalize），不静默 `WorkspaceAdd`。

## 6. 依赖关系

**Cargo 依赖**（内部 11 包）：

- `pawork-acp`：ACP wire、actor 与 `AcpCommandHost`（[acp.md](acp.md)）。
- `pawork-gui-server`：`GuiHost` / `GuiServer` 与连接运行时（[gui-server.md](gui-server.md)）。
- `pawork-gateway`：HTTP/SSE、可撤销 token 与后端端口（[gateway.md](gateway.md)）。

- `pawork-app`：`AppCore` / `AppLoadOptions` / 审批宿主（`ApprovalPromptHost` / `DenyAllApprovals` / `GuiApprovalHost`）/ `GuiHostAdapter` / 各领域投影 API（[app.md](app.md)）。
- `pawork-protocol`（feature `adapter`）：`AppCommand` / `AppEvent` / envelope 家族、headless wire 与 `stdio::run_loop`、`app::registry`（命令三通道可达性）、`adapter::{ClientAdapter, SessionRegistry, …}`、`client_auth`、握手服务（[protocol.md](protocol.md)）。
- `pawork-client`：`GuiClient`（`watch` / `doctor` 的握手与订阅，[client.md](client.md)）。
- `pawork-storage`（`default-features = false`, feature `session`）：`SessionStore` compat import / `SqliteClientSessionRegistryStore`（[storage.md](storage.md)）。
- `pawork-transport`：`LocalTransport` / `TransportEndpoint`（gui serve 监听与运维探测，[transport.md](transport.md)）。
- `pawork-domain` / `pawork-engine`：id 与事件类型 / `AgentEventSink`、`CancelHandle`（[domain.md](domain.md)、[engine.md](engine.md)）。
- `pawork-models`：`capabilities_support_purpose`（`models --purpose` 按 canonical 用途交集过滤，[models.md](models.md)）。

**外部依赖**：clap（derive）、tokio（macros / rt-multi-thread / signal / io-std / io-util / sync / time）、serde_json、async-trait、thiserror、tracing。无 crate feature。

**dev 依赖**：tempfile（临时 workspace root / 会话文件）；`pawork-testkit`（外部 Provider 的受控替身）；`pawork-transport` 的 `memory` feature（共享 Host CLI 控制循环的连接层回归，不改变生产传输）。

**被依赖**：仅 `apps/pawork`（[pawork.md](pawork.md)）。ACP 集成测试随公共 API 迁入 pawork-acp。

## 7. 测试与验证资产

`parses_explicit_workspace_trust_without_persisting_config` 仅验证 `--trust-workspaces` 与 `gui serve` 的解析。`computer_native_defaults_to_host_and_wayland_is_explicit`（CU-26）验证 `--computer-native` 缺省为 host、`wayland` / `isolated` 显式解析，以及 `Wayland` / `x11` / 空串报 Usage。CU-21 正式 Host 的隔离表面装配与 Firefox 集成由 app 的专用 live 测试验证；Wayland 表面的装配由 app 定向回归覆盖；`gui serve` 同款装配 + GUI 审批的 live 测试在 app（`cu26_live`），不经本 crate 的进程入口。

默认验证命令：`cargo test -p pawork-cli --offline --lib --tests`

| 资产 | 覆盖点 |
| --- | --- |
| `src/lib.rs` 内嵌 tests | 子命令的 clap 解析矩阵（含 `sessions import` 三组互斥断言、`--branch`、`--instance`、CU-10 `--gui-host` 裸标志 / 等号路径 / 共享模式冲突矩阵）；`--approval-mode` kebab 解析、`--trust-workspaces` 全局解析、`on-failure → NeverAsk` 兼容、未知档拒绝；default instance 的 socket / token 命名稳定性 |
| `src/chat.rs` 内嵌 tests | 本地图片成为 base64 part（`cG5nLWJ5dGVz`）与 `image_media_type("photo.JPEG")`；JSON 的 Completed / Cancelled / Failed / Interrupted 终态到进程结果的映射及其他 Run 事件隔离 |
| `src/chat_host.rs` 内嵌 tests | `--gui-host` 与本地 Core 写标志的拒绝；真实 REPL / Run 观察循环经 GuiClient → MemoryTransport → GuiServer → Core，覆盖半行跨心跳、跨空闲与断连后的两轮输入、恢复 connect 等待期间取消原 Run、持久 Cancelled 终态与零新 RunStart。只替换 stdin / 传输 / Provider 外部边界 |
| `src/approval.rs` tests | 审批提示格式（tool / path / risk / preview；edit 与 apply_patch 的 hunk preview） |
| `src/render.rs` tests | 工具活动行（成功字节数 / 失败原因）、`run_command` 取消提示、stderr 红色仅限彩色终端、`已截断` 检测、沙箱回退 notice（现行 / 旧版 Diagnostic 形状、空 note、message 直传与默认串） |
| `src/sessions.rs` tests | `.jsonl` 首行签名嗅探（Codex / Claude / Pi、首行无 message、首行超 8K 不误判）、本地源白名单（拒绝 grok）、`format_millis` epoch 断言 |
| `src/ops.rs` tests | `shutdown` 发信号前核对 GUI 专属登记锁：放行持锁的 GUI PID，锁已释放或 pid 文件指向同实例的活跃 Gateway 时拒绝且不调用发信号函数 |
| `src/service.rs` tests | 三平台 stop 回收计划（macOS unload + 删 plist、Linux stop + disable + 删 unit、Windows sc stop + delete）；`apply_teardown` 真删文件；R-15 systemd ExecStart 引号/转义与 plist XML 转义（纯文本生成断言，不安装系统服务） |
| `src/headless.rs` tests | `WorkspaceAdd` 未映射 fail-closed；已授予 capability 放行；registry headless 列 ⊆ `HOST_CAPABILITIES`；`HOST_CAPABILITIES` 快照钉死 |
| `src/error.rs` tests | 认证 / 限流 / 超时 / 网络四类错误文案（认证错误不透传上游消息） |
| `src/adapter.rs` tests | ACP 身份戳：合法 `acp:<client>` Automation 原样保留、伪装 User / 非 ACP 身份回退 `acp`、`command_id` / `idempotency_key` 不改写 |
| `src/acp.rs` tests | `acp_command_ids_survive_host_reopen`：真实 `CliAcpCommandHost → GuiHostAdapter → SQLite command_ledger`，两个顺序 ACP Host 重开同一 SQLite 并 resume；复用 prompt / 权限数字 ID 后产生不同 Run、成功工具结果和唯一完成终态，写入文件精确含末尾 LF；复用 `session/new` ID 创建不同会话；`acp_frame_loop_ends_once_event_pump_exits`：stdin 保持打开、stdout 对端已丢弃，泵写出失败后 `run_loop` 自行结束并报告 `acp event pump stopped`；`acp_eof_drains_the_subscription_used_during_the_connection` 以超过广播容量的真实事件验证 EOF 后继续消费连接期同一订阅并完成 run |
| `src/vcs.rs` / `src/plan.rs` / `src/tasks.rs` tests | `--yes --json` 无 checkpoint id 仍拒绝；latest 查询的存储错误不新建会话；Catalog 空任务登记拒绝且不产生任务 |

ACP 的 `acp_fixtures` / `acp_floor` target 与 versioned fixtures 已迁入 [acp](acp.md)。共享 Host REPL 控制循环有上述内存连接层回归；真实 TTY / Unix socket、gui serve 网络路径与真实 Provider 不在这些模拟证据范围（验证策略见 [../verification.md](../verification.md)）。

GUI data directory 的同源装配由类型/调用链覆盖，握手字段的 wire 与透传由 protocol/client 定向回归锁定。

## 8. 注意事项与已知限制

- 裸 `pawork acp`（无 `serve`）是 clap 解析错误；`headless` 不带 `--json-stdio` 是显式 Usage 错误（防止把协议帧混进人类终端）。
- REPL 不支持 `--json`；`--branch` 必须与 `--resume` 同用；非 TTY 管道进 `chat` 只读 stdin 第一行作为单次提问（多轮驱动请改用 headless）。
- `--image` 先对路径做 `metadata`：不是普通文件，或大小不在 1 字节到 8 MiB，就拒绝。`File::open` 之后再查已打开描述符是不是普通文件；查询失败也拒绝，然后才最多读取 8 MiB + 1 字节。两次检查看的不是同一个对象：前者是打开前的路径目标，后者是已经打开的文件。路径在两次调用之间被换成可打开的非普通文件时，第二次拒绝且不读内容。这不消除两个普通文件之间的内容替换，也不能避免 `File::open` 在 FIFO 等特殊文件上阻塞。图片数量、类型和大小的中文错误本来就存在，本次不改这些字符串，也不新增打开标志。
- headless 未授予 Streaming 时 `poll_event` 只做 25ms 节流休眠、不转发事件也不报错；客户端要流式必须在 hello 里请求该能力。
- CLI `resume` 会把中途被杀、停在 waiting_for_approval 的孤儿审批 seal 为 Denied——该语义承载于 `pawork-app`（GUI resume 走 keep-pending，差异是有意的）。
- `models --json` 的 models 数组形状标注 unstable，随 registry 目录演进。
- `rollback` 交互式输入的 checkpoint id 不在列表内时不在 CLI 层拦截，由 core 侧回滚失败兜底。
- ACP actor 运行在独立 OS 线程（current_thread runtime）：公开同步 API（drain / fail-closed）带 2s 超时回执，超时降级为 degrade 告警不阻塞 teardown；actor 线程 spawn 失败只记 degrade 事件，宿主进入不可用态（请求回 "ACP host actor is unavailable"）。
- ACP 首轮能力白名单为空（`ACP_SUPPORTED_CAPABILITIES = []`）：客户端声明的能力全部降级记录（可经 `degraded_capabilities()` 审计），`mcpServers` 非空、`additionalDirectories`、image / audio / resource content block、`session/load` 均显式拒绝；`resource_link` 映射为安全文本引用（名称和 URI），不拉取资源。
- `service` 定义模板硬编码 `gui serve` 为服务入口；不支持的平台显式报错。macOS / Linux 的 `install --apply` 只写定义文件，激活需按提示手动执行或 `start --apply`。
- `watch` / `doctor` 的握手探测需要 token 文件本机可读；`doctor` 报告 `handshake: failed: …` 而不中断其余检查。
- 本包自身不安装 tracing subscriber：日志装配与全字段脱敏（`Redactor` / `RedactingFmtLayer`）由宿主二进制承载（见 [pawork.md](pawork.md)），本包只发 `tracing` 事件。
- 状态回写与任务登记见 [AGENTS.md](../../../AGENTS.md)；跨包时序图见 [../flows.md](../flows.md)；产品能力口径见 [../README.md](../README.md)。
