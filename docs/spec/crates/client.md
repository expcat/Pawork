# pawork-client

> GUI Connection Protocol 的 typed 连接面（`GuiClient`）+ headless SDK（`headless::PaworkClient`，R1 由原 sdk crate 并入）。生产依赖仅 `pawork-domain` / `pawork-protocol` / `pawork-transport`；是外部进程（Desktop、编程驱动）唯一允许的业务 crate。

## 1. 职责与边界

- 两个连接面：
  1. `GuiClient`（crate 根）——经 `pawork-transport` 的字节帧连接 CLI 的 GUI Connection Protocol：握手、Command / Query、订阅、Snapshot / Resume、Ack / Heartbeat。
  2. `headless::PaworkClient`——经 stdio JSONL 驱动 `pawork headless --json-stdio` 宿主的 Rust Agent SDK：typed 请求 / 事件流 / 背压 / compat 导入。
- 不嵌入 Core、不实例化 Provider、不加载 GUI framework、不做业务决策；纯 client。
- 作为 Desktop 的唯一业务依赖面，re-export 下游所需的 protocol 帧类型与 `LocalTransport`，Desktop 不得再直接依赖 protocol / app / engine。
- `pawork-app` 只是 dev-dep（供 probe / contract 进程内装配），生产构建不含。

## 2. 模块与文件地图

| 路径 | 行数量级 | 承载内容 |
| --- | --- | --- |
| `src/lib.rs` | ~1 980 | `GuiClient` 全部实现：`ClientConfig`、`SessionInfo`、`ResumeOutcome`、`ClientError` / `ClientErrorKind`、私有 `FrameWant` 帧路由、握手 / 往返 / 订阅屏障 / Snapshot / Resume / Ack / Heartbeat；每连接实例 request namespace 防 Host 重启后的幂等键碰撞；对 Desktop 的 re-export（protocol 类型含 Settings 载荷、`projection`、`TOKEN_SCHEME`、transport 四类型，`ApprovalModeWire` / `AuthStartData` / `Computer*` / `Observation*`（CU-17 观测与目标词汇，含三个响应 Data：`ComputerTargetListData` / `ObservationListData` / `ObservationImageData`，常量 `MAX_OBSERVATION_READ_BYTES` / `MAX_OBSERVATION_LIST_LIMIT` / `MAX_OBSERVATION_LIST_RESPONSE_BYTES` / `MAX_COMPUTER_TARGET_LIST_TARGETS` / `MAX_COMPUTER_TARGET_LIST_RESPONSE_BYTES`） / `DefaultModelPair` / `GeneralSettingsData` / `PermissionsSettingsData` / `ProviderAuthStatus*` / `RoleDefaultsData` / `SubagentInfo` / `SubagentListData` / `SubagentModelRule` / `SubagentSettingsData` / `TerminalSettingsData` / `TimelineItemKind` 等）；14 个内联测试 |
| `src/headless/mod.rs` | ~90 | headless SDK 门面：模块文档（版本策略 / 稳定面 / 背压；协议当前版本与 `API_VERSION` 同为 1.27）、re-export（`PaworkClient`、`SdkError`、`EventSubscription`、`SDK_API_VERSION` 与 `SDK_VERSION`；不含 `sdk_version_string`）、`spawn_pawork` 便捷入口、`experimental`（`CompatOutcome`）与 `reexport`（常用协议类型）子模块 |
| `src/headless/client.rs` | ~770 | `PaworkClient`：`spawn` / `from_transport`（自动握手）、typed 高层 API（`create_session` / `run_start` / `cancel` / `run_retry` / `list_workspaces` / `subscribe` / `unsubscribe` / `resume` / `import_compat` / `compat_history` / `close`）、`RouterState`（pending 请求 + 订阅槽）、`reader_loop`（逐行解析 JSONL 并路由）。每个 client 构造时取一份请求命名空间，command / query / compat id 为 `{prefix}-{namespace}-{n}` |
| `src/headless/transport.rs` | ~180 | `Transport` trait（行级 send / recv / close）与 `StdioTransport`（进程 spawn + stdin/stdout 管道）；`PaworkOptions`（binary 默认 `PAWORK_BIN` 或 `pawork`、args 默认 `["headless", "--json-stdio"]`、env、timeout、`working_dir` / `isolated` / `client_name` / `client_version`） |
| `src/headless/stream.rs` | ~110 | `EventSubscription`（有界 `mpsc` 事件通道，可取消）与 `BackpressurePolicy`（Drop 计数丢弃 / Error 显式溢出） |
| `src/headless/error.rs` | ~150 | `SdkError` / `SdkErrorKind`（spawn、I/O、malformed frame、`UnknownResponseType`、`UnsupportedCapability`、`IncompatibleApiVersion`、`RequestFailed`、`Backpressure`、`Cancelled`、`Timeout`、`Protocol(ProtocolErrorKind)`；`as_str` 稳定标签） |
| `src/headless/mock.rs` | ~190 | `MockTransport`：脚本化响应队列 + 已发送行记录（`Clone` 共享），供下游无进程测试。第 N 条脚本响应若已带 `request_id`（顶层或 `envelope` 内），改写为第 N 条已发请求的 id（命名空间 id 无法预写）；不带 id 的帧原样交付，连接级 error 帧的路由断言不受影响。仓库内测试使用 `new` / `push_response` / `push_event` / `sent_lines`。B18 保留零仓库调用的公开方法 `push_responses` / `fail_next_read` / `sent_count` / `assert_sent_json`，不降为 `cfg(test)` 或 `pub(crate)` |
| `src/headless/version.rs` | ~20 | `SDK_VERSION`（crate 版本）、`SDK_API_VERSION`（直接引用 `pawork_protocol::API_VERSION`，现为 1.27）与 `SDK_SUPPORTED_API_VERSIONS`（跟随 `SUPPORTED_API_VERSIONS`）。`sdk_version_string()` 经 `headless::version` 公开，不在根 re-export，也不在命名稳定面；格式保持 `format!("pawork-sdk {SDK_VERSION} (protocol {SDK_API_VERSION:?})")`，B18 保留不改输出。无内联测试，兼容性由握手测试验证 |
| `examples/probe.rs` | ~580 | live 模式测试客户端：`--connect`（外部握手 + WorkspaceList）、`--live-two-gui`、`--live-pty`、`--token`（缺省读 `{data_dir}/gui.token`） |
| `tests/contract.rs` | ~770 | GUI Connection Protocol 契约测试（LocalTransport UDS × 进程内 `GuiServer` + `GuiHostAdapter` + `MockProvider`），9 测试 |
| `tests/probe.rs` + `tests/probe/harness.rs` + `tests/probe/scenarios.rs` | ~1 110 | `--self-test` 13 场景（MemoryTransport 进程内装配）；harness 提供 AppCore / GuiServer / 握手 / CLI 侧命令辅助；默认不编译，`probe-self-test` feature 显式启用 |
| `tests/client_tests.rs` | ~670 | headless SDK 契约测试（MockTransport + `tests/fixtures/` 5 个 JSON/JSONL fixture），24 测试 |
| `tests/spawn_e2e.rs` | ~350 | 真实进程 e2e：spawn 工作区 `pawork` 二进制（缺二进制/无 `headless` 子命令时失败），3 测试；默认不编译，`spawn-e2e` feature 显式启用 |

## 3. 对外 API 面

**GuiClient 连接与会话信息**

- `connect(transport, endpoint, options, authentication)` / `connect_with_config(..., ClientConfig)`：连接 + 握手；获授 `Snapshots` 能力时同步消费首帧 Snapshot（`initial_snapshot()` 取出）。Accepted 握手的可选 `host_data_dir` 原样保留在 `SessionInfo`，不做路径推断或规范化。`connect_with_resume(...)` / `connect_with_resume_config(...)`：握手后按 `last_global_sequence` 自动 Resume，返回 `(client, Option<ResumeOutcome>)`。
- `ClientConfig { timeout（默认 10 s）, client_name, client_version, capabilities（默认 Events + Snapshots + Approvals）, supported_api_versions（默认 SUPPORTED_API_VERSIONS）}`。
- `SessionInfo { handle, client_id, connection_id, capabilities（授予集）, resume（服务端初始 disposition）, host_data_dir? }`：握手成功后固定不变；`host_data_dir` 缺字段解码为 `None`，存在时原样透传给 Desktop。
- `ResumeOutcome { disposition, replayed（Replay 补发的事件，序列严格递增）, snapshot（SnapshotRequired 附带的重建快照）}`。
- 会话信息访问：`info()` / `handle()` / `client_id()` / `connection_id()` / `api_version()` / `capabilities()` / `connection_info()` / `is_connected()` / `last_acked_sequence()`。

**GuiClient 往返与事件**

- `command(AppCommand, CommandSource, ActorIdentity)` / `query(AppQuery, ...)`：自动装配信封；自动 id 由握手 `client_id` + 每连接实例 request namespace + 自增序号组成，Host 进程重启后也不会与持久化幂等账本中的旧请求碰撞。`command_envelope` / `query_envelope` 仍接受调用方完整信封（显式幂等重放场景）。返回 `AppResponseEnvelope`。
- `subscribe(subscription_id, streams)`（空 `streams` = 全量）/ `subscribe_all()` / `unsubscribe(id)`：协议无订阅专用 Ack，实现用「Heartbeat 屏障」——控制帧后紧发 `Heartbeat{nonce}`，Pong 前出现的 request-scoped Error 即订阅失败（如 `PermissionDenied`），不误报成功、不污染后续 Heartbeat。
- `next_event()` / `next_event_timeout(duration)`：读取下一条 `AppEventEnvelope`；`request_id = None` 的连接级 Error 帧（如 `ReplayUnavailable`）在此路径显式抛出。
- `snapshot()`、`resume(last_global_sequence) -> ResumeOutcome { disposition, replayed, snapshot }`、`ack(global_sequence)`、`heartbeat()` / `heartbeat_with_nonce(nonce) -> nonce`、`close()` / `disconnect()`（幂等）。R-12：Snapshot/Resume 回复帧无 request_id，等待超时即 `disconnect()` 废弃连接（迟到的旧快照不会被后续请求误收；调用方经既有重连路径恢复）。

**GuiClient 错误**

- `ClientError`：`Transport` / `Codec` / `HandshakeRejected` / `Protocol` / `Version` / `Timeout` / `Disconnected` / `UnexpectedFrame` / `Internal`；`kind()` 返回 `ClientErrorKind`。辅助判定：`is_retryable`（Transport/Protocol 按 retryable 位，Timeout/Disconnected 恒可重试）、`is_auth_failure`、`is_incompatible_version`（握手拒绝或后续信封版本漂移，ADR-036）、`is_request_not_found`、`is_replay_unavailable`。错误结构化，不携带原始帧字节。

**headless SDK（`pub mod headless`）**

- `PaworkClient::spawn(PaworkOptions)`：spawn `pawork headless --json-stdio` 并完成 hello/ack 握手（`SDK_API_VERSION` 协商，major 不兼容显式失败）；`from_transport(Box<dyn Transport>, options)` 注入自定义 transport（如 `MockTransport`）。
- 高层 API：`create_session(workspace_id, title)`、`run_start(session_id, message, model)`（effort 为 ADR-063 GUI-only 字段，headless 高层 API 暂不暴露；GUI 1.22 的 attachment_ids / web_search 同样不暴露，构造时使用空列表 / None）、`cancel(run_id)`、`run_retry`、`list_workspaces()`、`resume`、`import_compat` / `compat_history`（compat 导入与历史）、`close()`（取消 in-flight 与后续请求）；握手元信息 `api_version()` / `instance_id()` / `capabilities()`；raw 逃生口 `query_envelope` 直返 `AppResponse`。
- `subscribe(streams, buffer, BackpressurePolicy) -> EventSubscription`：有界事件通道；通道满时 `Drop` 策略丢弃新到的事件并计数（`dropped_events()`），`Error` 策略在溢出时向消费者返回 `SdkErrorKind::Backpressure`。
- `unsubscribe(stream) -> usize` 按完整的 `EventStream` 值移除订阅槽并返回移除数。
- 未知 / 不支持情况全部落显式错误类别（`UnknownResponseType` / `UnsupportedCapability` / `IncompatibleApiVersion`），不静默忽略。稳定面 = `PaworkClient` / `PaworkOptions` / `EventSubscription` / `SdkError` / `Transport` / `MockTransport`；`experimental::CompatOutcome` 可能不发 major 调整。B18（2026-10-08）保留 `MockTransport` 上四个零仓库调用的公开方法；`sdk_version_string` 公开可达但未列入该清单，同样保留，不升格进命名稳定面。

**re-export（Desktop 依赖面）**

- protocol：`ActorIdentity`、`ApiVersion`、`AppCommand/Query/Event/Response` 及信封、`ClientAuthentication`、`TOKEN_SCHEME`、`CommandSource`、`EventStream`、`GlobalSequence`、`GuiCapability`、`ProtocolErrorCode`、`RunState`、`Snapshot`、`TerminalExitReason`、`TimelineItem/Page`、`ResumeDisposition`、`projection` 模块。
- transport：`ConnectOptions`、`GuiTransportClient`、`LocalTransport`、`TransportEndpoint`。

GUI 1.18 `browser_next` / `browser_respond` 使用既有 query/command 方法；旧 minor 在发网前拒绝，客户端本身不执行网页操作。

API 1.24：crate 根 re-export `VideoContent` 供 Desktop 使用，Plan/Goal/录制沿用 typed command/query，无新客户端协议或直接 Core 依赖。headless 高层 `run_start` 暂不暴露视频参数，明确构造空 `video_urls`；GUI 由协商版本 gate 新入口。

API 1.26：crate 根 re-export domain 的全部 TaskUsage DTO，Desktop 经既有 `GuiClient::query(AppQuery::TaskUsage { query }, …)` 获取 typed report，沿用 registry version gate 和鉴权连接；无新传输、Core 或数据库依赖。headless / ACP 的 task_usage 通道未开放，不能由类型生成推定可调用。

API 1.27：crate 根 re-export CU-17 观测与目标词汇（`Computer*` / `Observation*` 类型、三个响应 Data 与 `MAX_OBSERVATION_READ_BYTES` / `MAX_OBSERVATION_LIST_LIMIT` / `MAX_OBSERVATION_LIST_RESPONSE_BYTES` / `MAX_COMPUTER_TARGET_LIST_TARGETS` / `MAX_COMPUTER_TARGET_LIST_RESPONSE_BYTES` 常量），Desktop 经既有 `query` / `command` 方法发送，registry `since=1.27` 版本门自动生效；无新传输、Core 或 computer-use 依赖。headless / ACP 通道未开放这些消息。

## 4. 核心行为与数据流

UI-6b G2：crate 根增加 `ProviderAccountSelectionMode`、`QuotaOverviewQuery/QuotaOverviewView`、`QuotaUnit/QuotaWindow/QuotaMeasure/QuotaReset/WindowReadView` re-export，Desktop 继续只经本包发送通用 query/command；连接、路由与请求超时机制不变。

**一次 framed 连接全流程（GuiClient）**

1. **connect**：`GuiTransportClient::connect(endpoint, options)` 建立字节帧连接（`max_frame_bytes` 通常 1 MiB；local 端点为 UDS 路径 / pipe 名）。
2. **handshake**：发送 `ClientFrame::Handshake`（`request_id = "handshake"`，携带 client 名称 / 版本 / `supported_api_versions` / 请求的 capabilities / 可选 `ClientAuthentication` token）；服务端 `Accepted` 返回 `handle`（协商版本）、`client_id` / `connection_id`、**按服务端能力筛选后授予**的 capabilities、按重连历史计算的初始 `ResumeDisposition`（首连通常 `SnapshotRequired`）；`Rejected` → `ClientError::HandshakeRejected`（如 `IncompatibleVersion` / `AuthenticationFailed`）。连接级 Error 帧在握手阶段映射 `HandshakeRejected`，在首帧 Snapshot 阶段映射 `Protocol`，不得落成 `UnexpectedFrame`。获授 `Snapshots` 时再同步读一帧首个 Snapshot；未获授则不阻塞等待。transport `receive` 取消安全（半帧进度留在连接内），超时可同连接重试；对端关闭映射 `Disconnected`。
3. **subscribe**：`subscribe_all()` 走 Heartbeat 屏障确认订阅生效（见 §3）。
4. **事件泵与并发路由（FrameWant）**：连接实例先生成仅用于自动请求 id 的 namespace（process id + 时间戳 + 进程内序号）；所有读操作经 `recv_matching(timeout, want)`——先查共享 `inbox`（VecDeque 缓存），再持 `io` 互斥锁读传输层；读到不匹配的帧 stash 回 inbox 而不是丢弃。匹配规则：`Response` / `Resume` 按 `request_id` 严格匹配（含 request-scoped Error）；`Snapshot` 载荷帧**不携带 request_id**（协议无身份可关联），`snapshot` / `resume` 往返经 `snapshot_inflight` 串行锁保证同一时刻只有一个快照等待者，任意快照帧匹配因此只命中自己的回复；`Event` want 接受 Event 帧与 **`request_id = None` 的连接级 Error 帧**；`Pong(nonce)` 按 nonce。事件泵与并发 command 因此互不拆包（有内联回归钉住）。
5. **消费事件**：`next_event*` 循环取 Event；收到连接级 Error（如 lag 后的 `ReplayUnavailable`）时显式报错，调用方决定 Resume 或重建。
6. **ack**：消费端定期 `ack(global_sequence)` 声明消费进度（服务端据此裁剪重放窗口），`last_acked_sequence()` 可查。
7. **断线与 Resume**：连接断开后新建客户端（或 `connect_with_resume`），带上次 `global_sequence` 调 `resume`：服务端返回 `Replay`（补发缺失事件，`global_sequence` 严格递增，收在 `ResumeOutcome::replayed`）、`SnapshotRequired`（重放不可用，附重建 Snapshot）或 `UpToDate`。`resume` 暂存响应前取出的事件、越过 replay 窗口的实时事件和 Replay 期间收到的 Snapshot 帧，返回或取消等待时按取出顺序放回 inbox 队首。GUI 断线**不会**取消进行中的 Run（宿主侧语义，contract / probe 双覆盖）。

**headless SDK 数据流**

1. `spawn(PaworkOptions)` 启动宿主进程（默认 args `["headless", "--json-stdio"]`，binary 取 `PAWORK_BIN` 环境变量或 `pawork`，可注入 env / timeout）→ `StdioTransport` 经 stdin/stdout 以 JSONL 行通信。
2. hello/ack 握手：SDK 发 hello（声明 `SDK_API_VERSION` 与请求的 `SdkCapability`），宿主回 ack（实际 `api_version` / `instance_id` / 授予 capabilities）；major 不兼容 → `IncompatibleApiVersion`，未知响应类型 → `UnknownResponseType`，均显式失败。
3. typed API 调用 → 组装 command / query / compat 帧写入 stdin。每个 `PaworkClient` 构造时取一份请求命名空间（pid + 纳秒 + 进程序号，与 GuiClient 每连接命名空间同形、各自取值，不与 CLI `command_namespace` 合并）；id 为 `{prefix}-{namespace}-{n}`（前缀 `cmd` / `qry` / `compat` / `compat-history`），避免 Automation scope 上裸 `cmd-1` 撞持久 command_ledger。`RouterState` 登记 pending → `reader_loop` 后台任务逐行解析 stdout：带 id 的 response 回填对应 pending；event 帧派发到匹配订阅槽的有界通道；**无 id 的 error 帧不误路由到唯一 pending 请求**（连接级信号）。
4. 事件消费：`EventSubscription` 从有界通道拉取；通道满时按 `BackpressurePolicy`——`Drop` 丢弃新到的事件并累加 `dropped_events()`，`Error` 让消费者收到 `SdkErrorKind::Backpressure`。
5. 宿主返回的业务错误（`AppResponse::Error`）映射为 `SdkErrorKind::RequestFailed`（保留错误码与消息）；请求超时 / 进程退出 / `close()` 时，所有 in-flight 与后续请求以 `Timeout` / `Cancelled` 显式失败，`close` 同时回收子进程。

## 5. 契约与不变量

- **版本协商**：`ClientConfig::supported_api_versions` 默认跟随 `pawork-protocol::SUPPORTED_API_VERSIONS`（1.0–1.27），服务端取 major 相同的最高共同 minor；不兼容必须显式拒绝（`IncompatibleVersion`），后续 ServerFrame 信封版本漂移由 `ClientError::Version` 捕获（ADR-036）。headless 侧 `SDK_API_VERSION` 跟随 `pawork_protocol::API_VERSION`（当前 1.27）同理；`command_envelope` / `query_envelope` 发送前按 registry `since` 做版本门，旧 minor 拒发新命令。
- **帧上限**：经 `ConnectOptions::max_frame_bytes` 与 transport 对齐 1 MiB（见 [transport.md](transport.md)）；本 crate 不改帧格式。
- **FrameWant 路由不变量**：Response / Resume 只按 `request_id` 匹配；Snapshot 载荷帧无 `request_id`（协议帧无身份，补身份需演进 wire 格式），`snapshot` / `resume` 共用 `snapshot_inflight` 串行锁，防止并发等待互取回复；等待超时即废弃整条连接（R-12），迟到 Snapshot 不可能落到下个请求。Event 消费路径独占 `request_id = None` 的错误帧；不匹配帧只 stash 不丢弃——并发调用互不吞帧。
- **幂等重放**：同 `command_id` 的 `command_envelope` 重放由宿主 IdempotencyStore 返回相同响应（probe `command-idempotency` 钉住）。
- **自动请求 id 隔离**：`command` / `query` 的自动 id 在不同 `GuiClient` 连接实例间不复用；即使 Host 重启后 `client_id` 重新从 `client-0` 计数，也不能命中旧进程留下的持久化幂等记录。调用方显式传入 `command_envelope` 的 id 不改写。headless `PaworkClient` 另取一份同形命名空间（不与 GuiClient 或 CLI 合并），`cmd` / `qry` / `compat` 共用该 client 的计数器。
- **Snapshot 能力约定**：未获授 `Snapshots` 时服务端不得发送首帧 Snapshot、客户端不得等待（contract 测试钉住）。
- **安全**：headless spawn 只经 `PaworkOptions`（binary / args / env）配置；GUI 侧认证用 `TOKEN_SCHEME` token 文件；错误与日志不携带原始帧字节。
- **SDK 稳定面**：稳定面内行为改动需 minor 版本 + CHANGELOG；`SdkErrorKind::as_str` 标签冻结（如 `"backpressure"`），下游可安全按标签分支。B18 未改稳定面行为，因此不 bump crate、不新增 CHANGELOG。workspace `publish = false`，且仓库内没有这五个符号的具名外部消费者；这不构成删除公开方法的依据。

## 6. 依赖关系

- **生产依赖**：`pawork-domain`（[domain.md](domain.md)）、`pawork-protocol`（[protocol.md](protocol.md)）、`pawork-transport`（[transport.md](transport.md)）。`default = []`，无 feature。
- **dev-dep**：`pawork-gui-server`（[gui-server.md](gui-server.md)，进程内 GuiServer）、`pawork-app`（[app.md](app.md)，GuiHostAdapter）、`pawork-storage`（SessionStore）、`pawork-testkit`（MockProvider / MockScript）、transport 的 `memory` feature。
- **下游**：`pawork-cli`；`apps/desktop`（**唯一**业务依赖，所需类型全部从本包 re-export）。

## 7. 测试与验证资产

`spawn_e2e` 以实际 spawn/握手验证 headless 可用性；缺二进制或握手失败必须失败，不能跳过记绿。先用 `scripts/build.sh` 经 Cargo artifact 消息定位正式 Host 并排除 test harness，再设置 `PAWORK_BIN` 执行 `cargo test --offline -p pawork-client --features spawn-e2e --test spawn_e2e`。完整命令与证据边界见 [验证规格](../verification.md#41-按用途选择入口)。

握手、授权和版本拒绝由真实连接与协议测试覆盖。`cargo test --offline --tests -p pawork-client --features probe-self-test` 显式启用 probe-self-test；`spawn-e2e` 须显式选择。

**`tests/probe.rs`（`--self-test` 13 场景，MemoryTransport 进程内装配；`probe-self-test` feature 显式启用）**

- `session-events`：握手消费首帧 Snapshot → GUI 建会话 → RunStart → 收 `AssistantDelta` 流式增量与 `Completed`。
- `snapshot-reconnect`：长跑 Run 中拉 Snapshot 重建 `ActiveRuns` → ack → close 不取消 Run → 重连 Resume + heartbeat。
- `resume-snapshot-fallback`：resume 序列领先服务端 → 必须降级 `SnapshotRequired`。
- `three-gui-sync`：三 GUI 并发订阅，CLI 与 GUI A 发起的 Run 完成事件对所有客户端与 CLI 观察者可见。
- `command-idempotency`：同 `command_id` 信封重放返回逐字段相同的响应。
- `terminal-gate`：先用 `WorkspaceAdd` 注册真实临时目录，`TerminalCreate` 在 `AskForDangerous` + trusted 放行（携带 sandboxed / approval_mode / policy 元数据），随后关闭；`ReadOnly` 档 fail-closed 拒绝。两路快照均确认无残留终端，避免未注册 workspace 提前报错掩盖审批结果。
- `artifact-chunks`：缺失 artifact fail-closed；`ArtifactChunk` 帧编解码往返一致。
- `version-reject`：只声明 2.0 的客户端握手被拒，错误码 `IncompatibleVersion`。
- `disconnect-keeps-run`：GUI close 后 Run 仍活跃，CLI 取消才消失。
- `quota-alert-roundtrip`：`QuotaAlert` 事件线上 JSON 携带 kind/source、`mask_credential_hint` 脱敏（不泄漏原文）、缺字段旧 JSON 解码为 `None`、`QuotaFailureView.adapter_kind` 序列化形态冻结。
- `diff-list-files` / `diff-get`：无会话时返回空 `files`（`diff-get` 另验 `complete = true`）。
- `mcp-list`：未装配 MCP 时 `servers` 为空数组。

**`tests/contract.rs`（LocalTransport UDS 真机装配，9 测试；socket 落 tempdir）**

- `create_session_send_message_and_receive_streaming_run_events`：Accepted 握手的 `host_data_dir` 原样进入 `SessionInfo`，随后建会话 / 发消息 / 收流式 Run 事件。
- `snapshot_and_reconnect_resume_replays_missing_events`：Snapshot + 断线重连，有 last_ack 且 host 能 replay 时 Resume 返回 Replay。
- `resume_falls_back_to_snapshot_required_when_replay_unavailable`：无共享 replay 源时降级 SnapshotRequired。
- `three_gui_clients_sync_runs_from_cli_and_each_other`：三 GUI 同步 CLI 与彼此的 Run 事件。
- `incompatible_version_handshake_is_rejected`：版本不兼容握手被拒。
- `gui_disconnect_does_not_cancel_run`：GUI 断线不取消 Run。
- `ack_and_heartbeat_round_trip`：Ack / Heartbeat 往返。
- `connect_without_snapshots_does_not_wait_for_initial_snapshot`：未获授 Snapshots 时不等待首帧。
- `subscribe_without_events_returns_permission_denied_and_does_not_poison_heartbeat`：未获授 Events 时订阅报 PermissionDenied 且不污染后续 Heartbeat。

（文件头注明两个 V2 用例不迁：同 command_id 重放在 pawork-app 单测覆盖；large artifact 分片读因 V2 无 artifact-store 停止宣告。）

**`tests/client_tests.rs`（headless SDK × MockTransport，24 测试）**：握手三态（版本 / instance / capabilities 暴露、不兼容版本显式失败、未知响应类型显式失败）；`create_session` / `query` / `cancel` 往返 framing；宿主业务错误映射 `RequestFailed`、error 帧携带显式 kind、**无 id error 帧不误路由到唯一 pending**；订阅只路由匹配 stream、背压 Drop 计数 / Error 溢出、退订移除槽位且只移除请求的流（`run/1` 不连带 `run/10`）；fork + resume 生命周期；compat 导入与历史往返；close 取消 in-flight 与后续请求；`tests/fixtures/` 5 个固定协议样例（`hello_ack.json` / `session_response.json` / `error_frames.json` / `run_events.jsonl` / `compat_import_response.json`）端到端解码；raw query 信封直返 `AppResponse`，其 `request_id` 等于实际发出的 query id；两个 `PaworkClient` 的首条 command id 不同且含命名空间段；mock 按序记录发送行，脚本响应里已有的 `request_id` 在投递时回显对应请求（fixture 仍是协议样例）；`SdkErrorKind::as_str` 标签稳定。这些测试不调用 `push_responses` / `fail_next_read` / `sent_count` / `assert_sent_json`。

**`tests/spawn_e2e.rs`（真实进程，3 测试；`PAWORK_BIN` 或 `target/debug/pawork`，缺二进制/无 `headless` 子命令时失败；`spawn-e2e` feature 显式启用）**：spawn + 握手 + 已映射 Command/Query 往返 + 未映射命令 fail-closed + compat 经真实 SessionStore 持久化 + 关闭回收；无凭证时 RunStart 接受后收到 Failed，SessionGet 历史仅有一条对应 Run 的失败终态及缺凭证原因；真实宿主强制执行已授予 capabilities。

**`examples/probe.rs`（live 模式，需真实 `pawork gui serve`）**：`--connect`（握手 + WorkspaceList）、`--live-two-gui`（双客户端、kill 一个后 Resume Replay）、`--live-pty`（开 PTY、写入、断线重连续接）；token 缺省读 `{data_dir}/gui.token`。

**`src/lib.rs` 内联（14）**：FrameWant 匹配矩阵（request-scoped vs 连接级 Error）、事件等待者与响应等待者互不饿死、并发 snapshot 往返串行化（第二个请求等第一个完成，request-scoped Error 与 Snapshot 各回各的调用方）、`next_event` 显式暴露 `ReplayUnavailable`、连接实例 request namespace 不重复、R-12 `snapshot_timeout_discards_connection`（超时废弃连接、后续请求报 Disconnected）、`resume_defers_events_received_before_response`（Resume 响应前到达的 Event 延后放回 inbox，不空转、不丢不重）等。

默认验证入口：`cargo test --offline --tests -p pawork-client --features probe-self-test`；真实子进程按 [验证规格](../verification.md#41-按用途选择入口) 构建 Host 并设置 `PAWORK_BIN` 后执行 `spawn_e2e`。

lib 内联回归覆盖 FrameWant 路由与并发 snapshot 等待；client_tests 与 contract 覆盖握手、授权和版本拒绝。contract 主路径锁定 `host_data_dir` 原样透传，Host 重启后的真实 policy fail-closed 另由 Desktop U2 矩阵覆盖。

opt-in 复跑使用上面的 `probe-self-test` 命令；真实子进程另选 `spawn-e2e`。

握手回归使用 headless `hello_ack.json` 的 1.9 fixture，握手回归断言协商结果 1.9，避免将旧 Host 响应误断言为当前 API_VERSION。

## 8. 注意事项与已知限制

- `snapshot-reconnect` 场景有既有偶发超时记录，见 history；改 probe 相关代码先复跑该场景。
- `spawn_e2e` 依赖已构建的 `pawork` 二进制，不纳入默认死表（`spawn-e2e` feature 门控编译）；显式启用后缺二进制或无 `headless` 子命令必须失败，不得 skip 记绿。
- 三条 `spawn_e2e` 均清空继承环境，以临时工作目录、`HOME`、`XDG_CONFIG_HOME`、`PAWORK_HOME` 和 `PAWORK_DATA_DIR` 运行，避免目录库回退读取本机配置；无凭证场景先订阅再启动合法无项目会话的 Run，在有界等待内校验异步 Failed 与持久化失败原因，不把 Accepted 当作成功。主路径精确校验创建会话的 id/title/workspace，关闭后重启同一数据根的 Host，核对完整 SessionGet 结果与 compat history，防止只验证同进程内存回显。
- `GuiClient` 无后台读任务：事件与响应都在调用方 await 中拉取；长时间不调 `next_event` 时事件会积压在服务端 / inbox。`GuiClient` 是 `Clone`（内部 Arc 共享），可以一个克隆跑事件泵、另一个发 command。
- headless SDK 相反有 `reader_loop` 后台任务；两个连接面的线程模型不同，集成时勿混淆。
- headless `experimental` 模块 API 可能不发 major 调整；生产集成应只用稳定面。
- Desktop 若需要新协议类型，应在本包补 re-export 而不是让 Desktop 直接依赖 `pawork-protocol`（架构红线，见 [../../design.md](../../design.md) §2）。
- 跨包全流程（GUI 连接 / 事件重放）见 [../flows.md](../flows.md) 与 [../../architecture.md](../../architecture.md)；产品能力汇总见 [../README.md](../README.md)。
