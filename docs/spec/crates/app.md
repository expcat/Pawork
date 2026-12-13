# pawork-app

> 应用装配门面（assembly host）：把 domain / engine / providers / tools / policy / workspace / exec / storage / git / workflow / orchestration / control-plane 焊成 `AppCore`，并实现 `GuiHost` 服务 GUI Connection Protocol。处于库依赖图顶端，生产上仅被 [pawork-cli](cli.md) 消费（`pawork` 二进制经 cli 间接使用）。

## 1. 职责与边界

**做什么**

- 装配 `AppCore`：配置发现（Builtin → Global → Workspace → CLI 覆盖）、凭证链（auth 文件 → env）、协议中立 provider、内建读写工具 + `run_command` + `computer` + `computer_native`、session store、checkpoint/artifact/protected 存储、usage/quota/audit 控制面。
- 承载一次 run 的宿主编排：`chat_turn` → `pawork_engine::run_session`，事件 persist-first 落库再渲染；审批、压缩、检查点由 `SessionLoopCtx` 桥接进 engine loop。
- 实现 GUI 业务宿主：`gui_host` 将 `AppCore` 适配为 [gui-server](gui-server.md) 的 `GuiHost`，负责 query/command、幂等、timeline 投影与事件总线；连接运行时由 gui-server 承担。
- 提供 CLI 命令背后的领域门面：auth/OAuth、模型目录与切换、diff/checkpoint/rollback、MCP、compat import、tasks、plan gate、usage 报表、多 Agent demo。

**不做什么**

- 不定义既有 GUI wire 契约：GUI 帧形状、`AppCommand`/`AppQuery`/`AppEvent`、timeline 投影规则全部在 [pawork-protocol](protocol.md)；本包只消费。
- 不实现 Provider 协议、通用工具、持久化、Policy 判定本体（分别在 [providers](providers.md) / [tools](tools.md) / [storage](storage.md) / [policy](policy.md)）。
- 不做终端/GUI 渲染（cli 与 desktop 的职责）。Desktop 进程**禁止**依赖本包，只经 protocol + transport 连 CLI（架构红线，见 [../../design.md](../../design.md) §2）。

R4 已把早期巨 match 拆为 `services/` 七个领域服务 + `gui_host/handlers/` 静态分发表；`services/` 与 `CatalogOnlyProvider` 均非公开 API。

## 2. 模块与文件地图

全包约 4 万行（含内嵌测试与 tests/）。src/ 共 77 个 `.rs`，tests/ 3 个，examples/ 1 个。

可见性布局：`gateway_backend` 为 `pub mod`；`gui_host` 与 `services` 目录私有，公开类型统一经 `lib.rs` re-export；`testsupport` 仅 `cfg(test)` 编译。`AppCore` 本体在 `app_core.rs`。

| 路径 | 行数量级 | 承载内容 |
| --- | --- | --- |
| `src/gateway_backend.rs` | — | `GatewayBackend for AppCore`：目录过滤（ADR-064 起 `gateway_models(purposes)` 按 canonical 用途交集过滤，缺省 = 仅 text 模型；条目携带五布尔 `capabilities`）、多模态消息转换（image_url / video_url part → canonical ContentPart，URL 仅语法校验、Host 不下载；远程图片 URL 限 8 KiB，内嵌 data URL 受 HTTP body 2 MiB 上限约束）、`web_search` 请求位 → hosted 工具要求、`capability_gate` 前置闸门、模型/凭证冻结、请求执行、租约与第三方用量；HTTP 与 token 由独立 gateway 包提供；原生视频使用 TokenPlanVideoClient、凭证 / 账号同事务快照、账号限定任务 ID、提交 / 查询并发租约及取消收尾，提供独立目录 / 提交 / 查询，不伪造视频 token 用量；查询按当前认证 client 的原生成记录取得账号和上游 ID，不采用客户端传入 ID 的账号前缀，跨 client / 无原记录返回 404 |
| `src/gateway_tests.rs` | — | `cfg(test)`：AppCore + loopback HTTP + 模拟 Provider 的路由、鉴权、SSE、取消和部分用量回归；视频账号切换仍查询原账号，状态 / 任务身份 / URL / 正文上限拒绝且租约归零，等待上游时断连和 Host 退出均取消并完成租约收尾 |
| `src/gui_host/handlers/subagents.rs` | — | GUI 1.20 子代理设置读取 / 全态写（先原子落盘再更新内存；Global 路径经 `global_config_file`）与列表 / 取消；设置校验并发 1..=16、规则 ≤512、provider/model ≤256、组合去重、权限白名单（ADR-063 起规则增 default_effort / allowed_efforts，非法 effort 名 fail-closed；ADR-064 起规则模型须为 text 模型，否则 `model_not_text` fail-closed）；列表 / 取消校验会话归属；列表条目 ADR-063 起携带生效 effort（规则默认 > 模型级默认） |
| `src/gui_host/handlers/files.rs` | — | GUI 手动文件目录 / 文本读取与带内容版本校验的保存；文件正文不进入幂等账本 |
| `src/gui_host/handlers/attachments.rs` | ~320 | GUI 1.22 本机附件分块暂存：单块 ≤64 KiB、整件 ≤8 MiB、每客户端 / 会话最多 4 件，Host 总声明容量 ≤64 MiB，15 分钟过期；首块按替换后的声明容量校验，通过后才替换同 ID 附件或逐出最旧附件，超限返回 `invalid_attachment` 并保留未过期的暂存附件；仅本机 GUI + minor≥22，以鉴权客户端 / 会话 / 附件 ID 隔离；字节暂存不落盘、不进命令账本，进入 Run 后按正常消息持久化；RunStart 全部校验通过后消费附件，失败可从 offset 0 重传。边界测试覆盖文本附件 ContentPart 的 untrusted 包装，`run_start_uses_staged_attachments_after_capacity_rejection` 验证容量拒绝后 RunStart 仍可消费原有附件。 |
| `src/lib.rs` | ~90 | 模块声明与 crate 根 re-export 单点。EventHub / 幂等家族，以及仅包内使用的 diff 渲染、存储路径、审批决议、Goal 投影、通道查询、`GuiEventBus` 与 `GuiBroadcastSink` 为 `pub(crate)`；`base64_encode` / `image_media_type` 从根公开 |
| `src/ids.rs` | ~20 | `process_unique(prefix)`：`{prefix}-{pid:x}-{nanos:x}-{n}`，进程级 static 计数器。session、CLI / 压缩 / GUI run、workspace、审计、账本 request 与子代理 id 共用 |
| `src/app_core.rs` | ~2200 | `AppLoadOptions`、`AppError`（48 变体错误汇聚）、`CatalogOnlyProvider`（缺凭证 fail-closed 占位 provider）、`AppCore` 结构体与装配（`load`/`load_for_catalog`/`from_config`/`from_parts*`（R-07 删除零消费者的 `load_from`；B14 删除零消费者的同步 `from_resolved`））、会话/运行/usage/diff/checkpoint 门面方法、`SessionTokenEstimatorBridge`、`session_title_from_text`；`AppCore` 不再持有共享 HTTP 客户端字段（R-07 删除只写不读的 `http`），装配期与 `set_proxy_url` 仅经 `http_from_config`（F06 `redirect(Policy::none())`）校验可构造，OAuth / 探测客户端按需经 `provider_http` 新建；CU-10 native：`native: Arc<dyn NativeControl>`（GUI、模型与子 Core 共用 registry / backend / 窗口代际；macOS 真实后端，其余平台 fail-closed）与 `pub(crate)` 门面 `target_states()` / `grant_target()` / `revoke_target()` / `open_target_scope()`（run 起始登记活跃 scope——审查修复 3）/ `close_target_scope()`（终态关闭：清台账并移除活跃登记，终态后的 grant 永久拒绝——审查修复 1/3）；CU-18 fixture-only `cfg(any(test, feature = "ui-fixture"))` `fixture_note_requested_application()` 把已构造应用身份登记进真实 requested 集，不解析/启动/探测/绑定/授权 |
| `src/provider_quota.rs` | — | Go 指定账号三窗 Percent 查询、30s/reset 新鲜度与 Run 前 revision CAS 选择（ADR-060） |
| `src/provider_assembly.rs` | ~1710 | provider 装配单点：`assemble_provider`/`assemble_registry`、Chat / 原生媒体共用的 `api_key_channel_config`、通道→协议解析（KimiOAuth→ChatCompletions 装配 `KimiCodeProvider`；xAI / Kimi Code 双认证按存储形态解析凭证——api key 优先、无则 OAuth 含刷新）、OAuth 刷新装配、`switch_model`/`switch_provider`（含 ModelSwitched 诊断事件；重装配成功清除 provider_pending / provider_stale；ADR-055 D4 起目标模型在 `disabled_models` denylist 时 `AppError::ModelDisabled` fail-closed；ADR-064 起目标模型 `text=false` 时 `AppError::ModelNotText` fail-closed，缺省回落优先 text 模型）、`model_catalog`/`models_overview`/`provider_models` 目录聚合（以 provider+model 去重，保留跨供应商同名模型；成功远端替换该 provider ID 集合，失败回退；xAI / ChatGPT 无静态选择目录，探测失败不预填 grok；config 仅覆盖仍存在 ID 的窗口，kimi-code 静态目录作回退）、`is_credential_pending`、ADR-054/057 `generate_session_title(session_id, first_user_text)`（传递真实会话身份；命名 provider 与当前已装配相同且凭证就绪时复用 adapter，否则全量装配；无工具一次性补全，64 output tokens、同步快照依赖后返回不借用 Core 的任务；装配、目录解析与补全共用 20s 超时，解析后拒绝非 text 命名模型（包含手写配置），输出取首个非空行限长 72）、ADR-052 `provider_proxy` 按 provider 解析生效代理（Global `proxy_url` 统一生效，仅当该 provider 显式 `use_proxy = false` 时绕过；模型装配与 API key 验证、OAuth device start/token exchange/refresh 统一接入，不按 provider 名称特判） |
| `src/idempotency.rs` | ~660 | `IdempotencyStore`：以 storage `CommandLedger`（SQLite）为权威 CAS 持久态，内存 `Notify` 做 InFlight 有界等待；`IdempotencyCheck`{New/Replay/InFlight}、`should_cache`、容量逐出、`IdempotencyStats` |
| `src/protected.rs` | ~620 | Reasoning 保护：`SwappableReasoningProtector`（内存 ↔ 持久动态绑定）、`ProtectedBlobStore` + `FileKeyResolver`（`master.key`）注入；instance 级 `BlobScope` `instance-reasoning` |
| `src/approval.rs` | ~520 | `ApprovalAsk`/`ApprovalResolve`、`ApprovalPromptHost` trait、`GuiApprovalHost`（pending/queued 单锁决议池 + `ToolApprovalRequired` 事件发布）、`DenyAllApprovals`、`PreApprovedResolver`、`parse_approval_mode`、写工具预览（`relative_path_from_input`/`preview_for_tool`；computer 展示结构化动作参数） |
| `src/loop_ctx.rs` | ~543 | `SessionLoopCtx` 实现 `pawork_engine::LoopContext`：审批请求转宿主、工具执行经 `ToolScheduler`（串行工具无论位于首位或中间都独占批次）、写前 checkpoint、压缩（fork recovery branch + snapshot；R-07 统一消息后缀，R2 按完整交互调整 `retained_messages` 切点，水位与 engine 折叠边界同界）、message/request id 发号、事件 emit |
| `src/tool_output.rs` | ~1000 | R4 大输出预算：`run_command` 单文本结果超过 16 KiB 时先走 Storage 结构化写前脱敏，再存既有 `ArtifactStore`，向模型返回约 8 KiB 头 + 8 KiB 尾预览与引用；Host 私有 `read_artifact` 按 ≤64 KiB 字节片重读，校验 active lineage、原调用/结果、session/workspace、引用和当前 Policy |
| `src/extensions.rs` | ~700 | 内建工具注册表（含进程共享的 `computer` 隔离桌面工具及当前 Core 共享 native Host 的 `computer_native`，CU-26 Wayland 表面用 `NativeComputerTool::wayland`）、重建工具表不新建 native Host、沿用本次所选表面；MCP 装配（auto_start/untrusted 拒绝/stdio 沙箱 + env 卫生；MCP secret 服务判定消费 `pawork_auth::locator::is_mcp_secret_service`，R-07 起不再手写前缀判定）、`mcp_list`/`mcp_test`（省略名称时逐项记录失败并继续，返回全部服务器状态；显式单服务器错误语义不变）、`@token` / `@"relative path"` 词法 `at_tokens`、`AT_FILE_MAX_BYTES`（64 KiB）、skill 目录发现 |
| `src/subagents.rs` | ~1380 | 子代理运行时：内建工具 `spawn_agent`/`wait_agent`/`close_agent`（全局启用 + 当前模型 `allow_spawn` 且非 child 会话才暴露；子代理不可再派生）；父子工具权限取规则交集（`computer_native` 同归 `computer` 权限）；child 共享父 Core 的 native Host，但 target grant 按各自 scope 隔离，不继承父授权；`SubagentRun` 生命周期（spawn 登记与 finish 收子共锁，父取消关闭新增入口；发布 spawned 前登记取消令牌，父终态等待收子、失败 / 取消级联；引擎前失败补齐 RunStarted 与真实 failed/cancelled 终态）；`subagent.spawned` Diagnostic + child projection 还原列表真实状态；展示最多 64 项，优先保留活跃子代理，再按创建事件顺序保留最近条目；wait / close / GUI cancel 按指定 ID 查询完整当前 lineage，不受展示截断影响，工具仍校验 parent run 归属；同 Provider 子 Core 记下所持 adapter 的 `provider_auth_revision`（父可复用则沿用父修订，父因认证变化重装配则沿用 `assemble_provider` 同次带回的修订，不把更新后的后端修订贴到旧 adapter）；ADR-063 `resolve_effort`：规则 default_effort > Global [reasoning] 模型级默认 > None（两层显式值均受 allowed_efforts 约束，child Run 不会重新回落到被拒默认），随子请求注入 reasoning 并回报 SubagentInfo.effort |
| `src/auth.rs` | ~660 | `auth_status`（只报来源 file/env/none，不回显 secret；SET-4 起按 auth_methods 数据判定；ADR-056 起双形态通道 api key 命中后继续输出 oauth 行，两类已存凭证各占一行）、`auth_set_key`/`auth_logout`（ADR-056 D1 共存语义：写 api key 不再删 OAuth 条目；logout 仍双类幂等清理）、`oauth_begin`/`oauth_complete`（PKCE 与 Device Flow 编排）、`oauth_finish`（pub(crate)：不持 AppCore 锁的 OAuth 收尾，供 GUI Device Flow 后台轮询任务复用；ADR-056 起 store 后不再移除 api key 条目）、`AuthChannelStatus`/`AuthSource`/`OAuthLogin` |
| `src/hub.rs` | ~410 | `EventHub`：全局序 + ring buffer（默认 4096）+ `tokio::broadcast` 有界订阅；`global_sequence` 连续重写、`replay_from`、越界→`HubError::ReplayUnavailable`、慢订阅者 `Lagged` |
| `src/testsupport.rs` | ~476 | 仅 `cfg(test)`：`RecordingEvents`/`ScriptedProvider`/`mock_core*`、`RecordingSubscriber`、`RecordingCapture`（双注册 Dispatch 钉住 tracing-core interest 缓存，防投毒）及其回归测试 |
| `src/diff.rs` | ~410 | 会话累计 diff：git 仓走 `pawork-git` 且按 session 改动路径过滤，非 git 回退写前快照对比；当前文件路径经 `pawork_policy::resolve_workspace_path` 复核，拒绝越界、`.git` 内部及 symlink 越界；`SessionDiff`/`GitDiffHeader`、`paginate_diff`、`render_session_diff`、`git_status_note`（注入 provider 请求，失败静默省略） |
| `src/control.rs` | ~380 | `ControlPlaneRuntime`（in_memory 用内存账本 / 审计；persistent 用 `SqliteUsageLedger` + `FileAuditStore`；两者共用 `QuotaService` 与 `InMemoryCredentialPool::new(4)`，默认空租约投影）；usage 记录哨兵字段（`record_id = "rec-<run_id>"`、单机 tenant/principal 哨兵）；`ledger_totals`/`ledger_has_run`（R-22 对账判定，fail-closed）/`quota_windows`/`append_audit`；`UsageOverview` 等报表行类型 |
| `src/checkpoint.rs` | ~320 | 写工具识别（write_file/edit_file/apply_patch）、写前快照、`list_checkpoints`/`CheckpointSummary`、`rollback`/`perform_rollback`（在 storage 内复核全部记录目标，通过后恢复文件并持久化 `CheckpointRolledBack`，见 §3.4） |
| `src/import_host.rs` | ~310 | compat 导入宿主包装：`CompatTool::parse`（claude/codex/grok/cursor/pi）、`SessionImportFormat`、payload 落盘（instructions/skill/MCP merge/profile）、源文件指纹快照（`snapshots_match` 防 TOCTOU） |
| `src/instance_lock.rs` | ~320 | 实例级 Host 所有权（R-04/R-24）：`InstanceRole`{Catalog/Executor/GuiHost/Gateway}；`gui.lock` 单实例独占、`sweep.lock` 登记/清扫互斥、`hosts/` 逐进程活跃登记（锁即存活证明，进程退出内核释放）；复用 pawork-auth 文件锁原语 |
| `src/data_dir.rs` | ~300 | 数据目录解析：`PAWORK_DATA_DIR` → `%LOCALAPPDATA%\pawork`(win) → `~/.pawork` → temp 回退；`DataDirOutcome`（HOME 回退附 `DegradeEvent`）、`consume_data_dir_outcome`（唯一告警点）、`normalize_instance` 白名单校验、各实例文件路径 helper |
| `src/devfixture.rs` | ~1350 | `cfg(any(test, feature = "ui-fixture"))` + `#[doc(hidden)]` dev-only（R1 Wave B）：UI fixture 种子器。默认 feature 关闭，不进入生产编译；声明式数据集在写入前校验引用、枚举、相对路径与时间锚点，拒绝绝对路径 / `.` / `..`、默认数据目录与仓库重叠、Unix socket 路径超限以及时间戳溢出/越界；git 基线隔离用户/系统配置与 `GIT_*` 路由环境；seed 先写 `preparing` marker，完整收口后改 `ready`，失败可安全重试且 serve fail-closed。数据经 SessionStore / CheckpointService 公开 API + git/文件写入隔离 root；不依赖 testkit |
| `src/channels.rs` | ~210 | 首发通道 facade：从 providers `CHANNEL_REGISTRY` 派生 `FIRST_PARTY_CHANNELS` / `ChannelKind` / `FirstPartyChannel`（公开）与 `pub(crate)` 的 `first_party_channel` / `is_first_party`，`oauth_override` 允许配置覆盖 OAuth preset；通道登记单点在 providers |
| `src/orchestration_host.rs` | ~293 | S11 多 Agent demo：`run_multi_agent_demo`（Supervisor spawn 双 worker / cancel-tree / budget-gate），固定样例 provider/model id，非通用编排 API；R-16：demo 登记的 Agent 任务持有 ID 并与 supervisor 终态配对收口（取消 → Canceled、完成 → Completed、中途失败 → Failed），不留悬空 Running 任务 |
| `src/plan_host.rs` | ~190 | Plan 审批 gate：`plan_snapshot/create/replace/submit/approve/reject`（事件重放构建 `PlanService`，决议落 audit）；`ensure_plan_allows_execution`（无 Plan 放行，有未批准版本拦截 run 并 audit Deny；重放失败原样上抛，禁止 fail-open） |
| `src/goal_host.rs` | ~1100 | 持续目标宿主（API 1.24）：从 canonical Goal/Run/Usage 事件投影 `GoalSnapshot`；显式开始、暂停、追加预算恢复、转向、人工确认达成/放弃；Host 管理串行 Run 任务并按 Provider 实报 usage 累计预算，耗尽即暂停；Host 重启只读恢复、须显式恢复；R3 从显式关联的 Goal Run 派生可定位证据并识别连续三轮无新增结果的停滞 |
| `src/protocol.rs` | ~140 | 适配器协议选择：`AdapterProtocol`{ChatCompletions/Messages/Responses}，`extra.provider_protocols[id]` → 样例默认表 → ChatCompletions；未知值 fail-closed（`ProtocolError::Unknown`）；纯配置数据，engine 不读 |
| `src/tasks_host.rs` | ~128 | tasks 门面转发 + `parse_task_kind`；`tasks.json` 快照 load/replay 与原子写（独占创建独立 tmp + rename 原子替换，R-03） |
| `src/persist.rs` | ~20 | `pub(crate) PersistThenRender`：先 `append_event`（用 session 当前 active branch）成功再交渲染 sink |
| `src/services/mod.rs` | ~10 | 七服务模块声明（全 `pub(crate)`） |
| `src/services/session.rs` | ~1490 | `SessionService`：会话生命周期、workspace 绑定（ADR-043：初始绑定与 session/main 分支同事务落盘，启动时读取全部绑定并以 `replace_workspace_cache` 原子替换；`bind_session_workspace` 保持仅内存供 devfixture）、事件序号 `next_sequence`、`resolve_session`（前缀/序号）、`resume_messages`（CLI：`seal_orphaned_approvals` 落 Denied）与 `resume_messages_keep_pending`（GUI：保留待审批）；`resolve_waiting_tool_call` 返回落库 envelope 序列供宿主补广播；ADR-054：`create_session_unbound`（落盘 NULL 归属）、`rename_session` / `archive_session` 透传 storage 写口；启动清扫 `seal_interrupted_runs` 覆盖含归档全部会话（R-20），补偿 `RunFailed` 携带崩溃前各 request 最新 `UsageUpdated` 的总和（R-21，同 request 不重复相加、不推测未回报） |
| `src/services/run.rs` | 生产约 640 行，同文件其余为测试 | `RunService`：`chat_turn`/`chat_turn_with_run_id`（ADR-064：入口按当前 Provider 的能力证据 / 默认声明拒绝非 text 模型，含 CLI 直接指定与恢复会话；Plan gate → 账号额度选择（provider_quota）→ TurnContext 装配含 `git_status_note` → ADR-063：effort = RunStart 显式值 > Global [reasoning] 模型级默认，命中即注入 `domain::ReasoningConfig` → SEARCH-1：`web_search = true` 时向请求注入 hosted WebSearch → VISION-1/SEARCH-1 前置闸门 `capability_gate`（图片 / hosted 工具只接受当前 provider 的模型证据，跨通道同名静态声明不能借用；启动时缺当前供应商证据则复用有界目录发现，仍未知或不支持则在推理 HTTP 前拒绝）→ CU-11：同一证据裁决视觉工具暴露——模型未声明 `image_input` 时 `ComputerUse` 标签工具（computer / computer_native）不进本轮工具定义与派发允许表（loop_ctx 对臆造调用回「this model cannot use this tool」，工具执行器不被调用；通过能力闸的 Run 仍会登记内存 scope，此操作不连接桌面；未知模型按空证据 fail-closed，目录发现升级 `image_input` 后按最终证据重建工具定义与允许表；子代理 child 同走该入口）→ engine `run_session` → usage 落账；CU-09：Run 终态（完成 / 取消 / 失败，含子代理 Run——child 同走该入口）统一 `ComputerTool::release_shared` 释放隔离桌面占用（GUI 断连不取消 Run 亦不触发）；CU-10：CLI / GUI / child 进入 engine 前统一 open native scope，Drop 守卫覆盖 open 后早退，显式 close 后 disarm；CU-17：同收尾 `close_target_scope` 关闭该 (workspace, run) scope 的 GUI 目标授权（清台账并移除活跃登记，终态后 late approve 拒绝）；R-05：Agent 任务登记共享本轮 run 取消令牌，run 收尾按真实终态映射任务终态——取消记 Canceled、已收口任务不重复写）、`compact_session` 手动压缩、`append_payload` 事件追加（返回 envelope 供补广播） |
| `src/services/approval.rs` | ~700 | `ApprovalService`：审批模式与宿主装配（启动 `configure`、运行时 `set_mode`）；ADR-053 由 Host 先落盘再更新审批快照，逐项目信任由 AppCore 配置解析、`ApprovalPromptHost` 委派、模式变更时重建 `ToolScheduler` 配置 |
| `src/services/usage.rs` | ~730 | `UsageService`：持有 `ControlPlaneRuntime`；`projected_run_usage` 读取持久 run 投影的已报告用量（错误收尾补账）、`record_completed_usage` 落 `usage-ledger.sqlite3`（成功入账即失效同 scope 本地派生 quota 窗口缓存，R-13；远端权威缓存口径不变）、`reconcile_ledger_from_terminal_runs`（R-22 启动对账：终态已知用量但账本缺记录的 run 幂等补账恰好一次，归属只取自持久 `ProviderRequestStarted`，缺归属不猜；只写账本不改 Run 终态；时间沿用持久用量事件，缺省取终态事件，不挪到补账当天；经 `AppCore::reconcile_usage_ledger` 在 load_with 装配末段按清扫权触发）、`usage_overview`/`session_usage`/`last_run_usage`/`estimate_cost_for` |
| `src/services/extension.rs` | ~830 | `ExtensionService`：workspace roots/file-index、`expand_at_refs`（bare `@token` 经 file-index 模糊匹配、JSON 引号 `@"relative path"` 精确解析相对路径，附件展开为独立 part：文本 64 KiB 有界读取与截断标记；按索引 root 解析，读取前复用 Policy 路径闸拒绝 symlink 越界与特殊文件；VISION-2 起 png/jpeg/gif/webp 图片展开为头标记 Text part + base64 Image part，8 MiB 上限、先查元数据再最多读取上限 + 1 字节，超限给诚实省略标记；模型未声明 `image_input` 时由 `capability_gate` 发 HTTP 前拒绝）、`complete_at`、注入层加载（instructions/skills/profiles）、MCP slot 持有与关停。`base64_encode` / `image_media_type` 从 crate 根公开；`base64_decode` / `base64_decoded_len` / `base64_decode_range` 为 `pub(crate)`（RFC 4648 padded，解码 fail-closed，range 只解码覆盖 quad） |
| `src/services/import.rs` | ~310 | `ImportService`：本机会话扫描、compat 预览/应用（指纹校验 `sources_unchanged`）、`export_session_doc`/`import_session_file`（export/compat/pi 三格式） |
| `src/services/tasks.rs` | ~610 | `TaskService`：`TaskManager` 状态机 + `tasks.json` 持久化（快照到提交经 `persist_lock` 串行，R-03）；注册/查询/取消/收尾；`tasks_start_agent` 共享调用方 run 令牌（R-05）；`tasks_finish_from_run` 以 run 终态为任务终态唯一事实源（Canceled 走 cancel 状态机、已终态跳过）；`seal_orphaned_active_tasks` 孤儿收口（R-23，由 `open_control_plane` 按清扫权触发）；persist 失败发 degrade 不吞错 |
| `src/gui_host/mod.rs` | ~980 | `GuiHostAdapter`：实现 `GuiHost`；ADR-064 非 text 模型选择错误统一映射为 `model_not_text`；`QUERY_HANDLERS`/`COMMAND_HANDLERS` 静态分发表（与 protocol registry `gui.available` 双射，SET-2 起六个 Settings 入口，SET-6a 再增 `general_settings` / `set_proxy_url`，SET-6b 再增 `permissions_settings` / `set_approval_mode` / `workspace_trust`、SET-6c 再增 `mcp_test` / `mcp_server_remove`、SET-6 终端页再增 `terminal_settings` / `set_terminal_settings`（ADR-050）、ADR-052 再增 `set_provider_use_proxy`、ADR-054 再增 `session_rename` / `session_archive`、ADR-055 再增 `set_model_enabled` / `set_provider_models_enabled` / `set_default_role_model`、GUI 1.20 再增 `subagent_settings` / `subagent_list` / `set_subagent_settings` / `subagent_cancel`、ADR-063 再增 `set_model_reasoning`、CU-17 再增 `observation_list` / `observation_image_read` / `computer_target_list` / `computer_target_approve` / `computer_target_revoke`）、幂等 wrap（scope 隔离 + begin/record）、snapshot 组装（含重启后 pending approvals 重建，Workspaces 段输出 v14 注册表全集合）、timeline 分页（limit 默认 200、clamp 1..=500，游标跨未投影事件推进）；SET-2 `auth_flights` 按 provider_id 单飞守卫（auth_start / auth_set_api_key / auth_cancel 共用，Arc 身份防误删他人 flight） |
| `src/gui_host/bus.rs` | ~494 | `GuiEventBus`（`pub(crate)`；内部 `EventHub` 赋全局序 + replay；`hub` / `replay` 为 `pub(crate)`；engine 终态上流时登记 run_id，供宿主合成终态兜底去重；`publish_raw` 合成事件序号从 `SYNTHETIC_SEQUENCE_BASE`=2^60 递增自取，不占真实持久化号段且排在既有时间线内容之后）、`GuiBroadcastSink`（`pub(crate)`；AgentEvent→AppEvent 映射后广播）、`publish_provider_auth`（SET-2：Global 流广播 `AuthChanged`，`EventSource::Provider`，hub 重写全局序）、`GuiRunRegistry`（活跃 GUI run 与 `CancellationToken` 登记；R-06 起附会话执行槽 `try_acquire_session`/`release_session`，同一 Session 同时只允许一个活动 Run） |
| `src/gui_host/{terminal_tool,browser_tool,external_browser_tool}.rs` | — | GUI Run 注册的聊天工具；PTY 共用注册表和广播，Browser 请求绑定发起客户端与 run、一次领取、超时回收；external_browser 复用同一 broker 中继外部浏览器动作 |
| `src/gui_host/auto_title.rs` | ~150 | ADR-054 D4 自动标题编排：GUI RunStart 成功终态后独立 spawn（不阻塞终态事件）；标题仍为占位名 `New session` 且已配置 `naming_provider`/`naming_model` 才经 `AppCore::generate_session_title` 做无工具一次性补全；ADR-055 D4 起命名模型被禁用时跳过命名、保留占位名；素材走 `resume_messages_keep_pending` 只读重放；网络阶段释放 Core 锁，返回后复核命名配置仍有效，经 storage `rename_session_if_title` 原子校验占位名并改名，再广播 `SessionMetaChanged`；未配置/失败/超时静默保留占位名 |
| `src/gui_host/events.rs` | ~312 | `AgentEventEnvelope`→`AppEvent` 投影助手、诊断事件映射、幂等 client scope 推导；R6 非 degrade JSON details 补 `source_run_id`，Goal 跟踪 Run 与实际 Run 保持可分 |
| `src/gui_host/handlers/mod.rs` | ~30 | handler 子模块声明（含 CU-17 `computer`）与 `global_config_file` 唯一实现（R-07 收敛 settings handler；B15 去掉 permissions 私有副本和 subagents 内联。失败都是 `global_config_path()` 为 None，即无法解析当前用户的 Global 配置目录。Unix 取决于用户主目录；Windows 上 LocalAppData 与 RoamingAppData 任一失败即 None，并不查询主目录。文案要求检查用户主目录及系统应用数据目录配置后重试；写盘前失败，不改内存） |
| `src/gui_host/handlers/mcp.rs` | ~150 | SET-6c / ADR-049：`mcp_test`（复用 `AppCore::mcp_test`，未知 server `unknown_mcp_server`）与 `mcp_server_remove`（定序：合并配置校验存在且跨层唯一（同名 server 亦定义于非 Global 层即 Error fail-closed）→ `write_mcp_server_remove` Global 原子写 → `pawork.mcp.<name>` SecretRef 幂等清理（非该命名空间 fail-closed）→ 内存同步（shutdown slot client → 删 slot → 重建 registry）；写盘成功后清密失败仍同步内存，再以 `secret_cleanup` Error 回执；回执 `Data({servers:[...]})` 同 mcp_list 形状） |
| `src/gui_host/handlers/computer.rs` | ~804 | CU-17 / API 1.27 观测与目标 5 handler：`observation_list`（按事件序分页扫描 active lineage 上 `ToolExecutionCompleted` 的 Base64 Image part，limit 缺省 200 钳位 1..=500，游标按事件 sequence 推进不按过滤后条目计数；单页条目序列化字节预算 512 KiB（`MAX_OBSERVATION_LIST_RESPONSE_BYTES`）事件粒度累计，超预算停上一事件边界可续读，页内首条目事件单独超限 response_too_large——审查修复 3）、`observation_image_read`（lineage 精确匹配 sequence + 解码字节分块，limit 1..=64 KiB 与 offset≥byte_length 回 invalid_query，非 Base64 / 无图 / fork 支线同号 not_found；长度走 `base64_decoded_len` 零分配整串扫描（O(n)，切片外非法字符同样拒绝）、切片走 `base64_decode_range` 只解码覆盖 quad，不整图解码——审查修复 4）、`computer_target_list`（按 GUI active runs 及本 session 持久投影中 running 且 native scope 仍 open 的 CLI / child runs 的 (workspace, run) 过滤 `TargetRegistry::target_states()`，条目数上限 256（`MAX_COMPUTER_TARGET_LIST_TARGETS`）与完整响应序列化字节预算 512 KiB（`MAX_COMPUTER_TARGET_LIST_RESPONSE_BYTES`，bundle_id 无长度上限故条目数不足以约束帧大小）超限均 response_too_large——审查修复 3）、`computer_target_approve` / `computer_target_revoke`（幂等；run 须 active 且属该 session 否则 unknown_run，protected 回 forbidden_target，终态关闭后的 late approve 映射 unknown_run（`TargetError::ScopeClosed`——审查修复 1），Website 构造器归一化 origin，回执回显生效 target）；入口 minor<27 显式 unsupported。目标条目的十动作能力矩阵由 `target_capabilities(family, bundle_id)` 静态推导：guest 表面按 bundle_id 特例对齐各自 `admit_action`——`guest.browser.firefox`（CU-21）只声明截图 / ax_read / ax_press，`guest.wayland.*`（CU-26，前缀 `WAYLAND_BUNDLE_PREFIX`，族仍为 Browser）只声明截图 / pointer / targeted_keys，其余动作 Unsupported，且两者 minimized 列全部 Unsupported（表面运行时只接受可见、无重叠窗口）；其它目标走 `background_capability` 族矩阵。内联测试钉住两类 guest 十动作矩阵与 Browser 族通用路径。本轮不新增 AppFamily：身份仍是 Browser，矩阵按 bundle 前缀、不依赖族，新增族延期。生产立场见 [computer-use](computer-use.md) 第 6 节 |
| `src/gui_host/handlers/terminal.rs` | ~785 | TerminalCreate/Write/Resize/Close：经 `PtyService`；创建时固定 `TERM=xterm`，避免无 TTY Host 的 `dumb` 环境令 shell 清屏 / 重绘失效；`terminal_create` 过 PolicyEngine（capability=Process；NeverAsk/ReadOnly 直拒，AskUser fail-closed 落 Deny）；ADR-050 D4：构造 `PtyCreateSpec` 处读生效配置 `[terminal]` 填 `spec.shell` 与 `spec.size`（未设回落 exec 平台默认 80×24、pixel 0；只影响之后创建的终端），策略闸 `classification_shell(spec.shell)` 自动跟随、gate 语义不变；`resolve_terminal_cwd` 按注册表严格解析目标 workspace（未登记 fail-closed）并保留 workspace 相对 cwd 记账（注册表值编码 owner+cwd，字段声明在 gui_host/mod.rs 不动；根目录 canonical 空串经 `terminal_cwd_label` 归一为 `"."`，防面板 cwd 空白）；`terminal_snapshots` 回报该相对 `cwd` 键（SnapshotSection.data 为不透明 JSON，非 golden 帧；记账缺失省略键，Desktop 显示 unknown）；输出经事件广播，需 terminal-streaming capability。ADR-045：`terminal_close` 经 `PtyService::cleanup` 终止进程组并移除 PTY service 条目，再由 `forget_terminal` 从 GuiHost 注册表注销（快照节不再出现），未知/重复 id 报 `not_found`；forwarder 是终态事件唯一广播点——`PtyEvent::Exit` 自带 waiter 已写入的权威 `state`，即使 cleanup 已移除 service map 条目仍无竞态地区分 `Killed`/`Exited` 并携带真实 `exit_code`/`signal`；广播通道关闭（`Closed`）才广播 `Failed`（不臆造退出码）；订阅滞后（`Lagged`）不是终态，shell 仍在运行——`forward_terminal_events` 按已转发游标从 `PtyService::snapshot` 的缓冲补齐被覆写的输出后继续转发，已被补齐覆盖的旧事件按游标跳过，缓冲已滚过的部分无法补回、从缓冲起点接上，会话已不在时不补齐并继续读剩余事件；close 路径自身不广播（与自发 Exit 天然去重） |
| `src/gui_host/handlers/run_start.rs` | ~688 | RunStart：凭证或供应商代理变化使当前 adapter 失效（provider_stale），即使 provider/model 相同，下一轮也先重装配；目录兜底 provider_pending 同样允许连接后重装配。effort 解析（非法名 `invalid_effort` fail-closed）→ R-06 会话执行槽占用（同 Session 已有活动 Run 时 `session_busy` 同步拒绝，占用早于首个 await 保证并发突发确定性，RAII 守卫覆盖所有拒绝路径）→ R-19 计划闸门前移（未批准 Plan `plan_not_approved` 同步拒绝，不再先回 Accepted 再异步 Failed）→ provider/model 切换校验（未知 fail-closed；ADR-055 D4 起切换后生效对被禁用时 `model_disabled` fail-closed，不留幽灵 run）→ 按 session 归属 workspace `expand_at_refs` 展开 → 消费本机 `attachment_ids`（未完成 / 未知 id fail-closed，分类失败不消费暂存；仅附件时丢掉空草稿 Text part）→ 登记 `ActiveGuiRun`（快照 workspace id 与 roots；登记前先 `open_target_scope` 把 scope 加入活跃登记——grant 只接受已 open 的 scope，审查修复 3）→ spawn `chat_turn` 并传入本轮 `web_search`（wrapper 在 approvals 清理前幂等兜底 `close_target_scope`，覆盖 chat_turn 内 `?` 早退绕过终态块的路径——审查修复 1）；模型切换发诊断事件；engine 未报终态即死时由 `seal_run_without_terminal` 收口（run 行缺失时先补持久化 `RunStarted` 再落 `RunFailed`）；R6 从展开后的 canonical parts 提取并传递显式资源 |
| `src/gui_host/handlers/query.rs` | ~330 | WorkspaceList（v14 持久注册表全集合，含 roots）/SessionGet/ModelList（聚合 overview；ADR-055 D4 起 `include_disabled` 缺省 false 过滤禁用模型，条目增 `enabled: bool`，过滤权威在 Host）/RunStatus（ADR-063 起 `ModelList` 条目增 `image_input` / `web_search` / `catalog_efforts?` / `default_effort?` / `manual_efforts?`，目录声明与 Global 偏好合并输出；ADR-064 / API 1.25 起条目增 `text` / `image_output`）/DiffListFiles/DiffGet（按目标 workspace 的最新会话解析，该 workspace 无会话时返回空 files；latest session 已解析时，路径缺失的空结果仍携 `session_id`，供客户端 fail-closed 判 scope；命中单文件时 page_size 为 1，cursor 缺省、非法、0 与越页仍走 `paginate_diff` 并输出 page、total_files、files，complete 在该模型下恒为 true）/QuotaOverview/McpList（`{"servers":[...]}`） |
| `src/gui_host/handlers/session.rs` | ~230 | SessionCreate（ADR-054 D1：`workspace_id` 缺省/null → 无归属落盘 NULL，显式传值绑该 workspace）/SessionOpen/SessionFork（自指定事件建分支并切换 active branch；无绑定会话诚实 Unassigned，不回退当前 workspace）/SessionRename（title trim 后为空报 `invalid_title` 不写盘）/SessionArchive（`archived: bool` 双向，GUI 只暴露归档）；改名/归档写盘成功后回执 Data 写后 session_view 并经 bus 广播 `SessionMetaChanged` |
| `src/gui_host/handlers/approval.rs` | ~90 | ToolApprove：协议决定→domain 决定；live 决议 pending，非 live 走 session store 落 queued 决议、落库成功后经 `GuiBroadcastSink` 补广播（仅 `ToolCompleted` 上 wire）；写工具附预览 |
| `src/gui_host/handlers/{goal,plan,recording}.rs` | — | 持续目标、Plan GUI 与技能录制的 command/query handler（领域投影与状态机分别在 `goal_host.rs` / `plan_host.rs` 与 workflow 层） |
| `src/gui_host/handlers/command.rs` | ~40 | WorkspaceAdd（持久幂等登记入 v14 注册表，同 canonical root 复用 stable id）、RunCancel（翻转注册的 `CancellationToken`） |
| `src/gui_host/handlers/settings/` | 见下行 | SET-2/SET-6a/SET-6b/SET-6 终端页 Host Settings 门面（ADR-046/047/048/050）。查询与完整回执经 protocol `Data` 结构 `serde_json::to_value`（`GeneralSettingsData` / `TerminalSettingsData` / `PermissionsSettingsData` / `ProviderAuthStatusData` / `AuthStartData` / `DefaultModelPair`）；无独立 DTO 的命令回执仍为窄 JSON（`set_approval_mode` 的 `approval_mode` 值为 `ApprovalModeWire`）。明文 key 只在 handler 内存短暂停留，事件/响应仅携带 masked_credential |
| `src/gui_host/handlers/settings/mod.rs` | ~150 | `AuthFlight` 单飞守卫、ISO-8601 helper、`settings_data`、`ApprovalModeWire` ↔ `ApprovalMode`（不再有私有 `approval_mode_wire` 字符串表） |
| `src/gui_host/handlers/settings/catalog.rs` | ~920 | `provider_auth_status`：通道 descriptor 从 `CHANNEL_REGISTRY` 派生 display_name / endpoint_label / auth_methods（八通道）；auth 四态 none/connecting/connected{method,masked}/error，connecting 由 auth_flights 推导，env 命中报 connected 且 `masked_credential: null`；SET-4 A3 按 auth_methods 数据判定（声明 api_key 先查 api key 再查 OAuth meta）；ADR-056 D2 起 Entry 增 `credentials` 逐条存储凭证状态（api_key 在前固定序；env fallback/后端 Err 不入列；oauth `expired` 按 meta expires_at_ms 判定，无 expires_at 视为未过期）；catalog 三态 remote/fixed_fallback/unavailable 经 `models_overview` + `join_all` 并行探测，4s 超时，无持久缓存；SET-5 顶层 `default` 为 `DefaultModelPair` 或 null；`providers[].use_proxy` 输出生效值（未显式 `false` 即 `true`）。`set_provider_use_proxy`（ADR-052）：provider 已知（第一方通道或 config 登记）→ 同一 Core 写锁内 `write_provider_use_proxy` 写 Global 配置并 `AppCore::set_provider_use_proxy` 同步内存，当前 provider 标记待重装配，回执 `ProviderUseProxyData`；未知 provider fail-closed `unknown_provider`，Global 配置目录不可得 `config_unavailable`。`set_default_model`：provider 已知且 model 属可运行目录、未禁用（ADR-055，禁用报 `model_disabled`）且为 text 模型（ADR-064，`text=false` 报 `model_not_text`）→ Core 写锁内复核启用状态，`write_default_model_pair` 写盘并 `AppCore::set_default_model_pair` 同步内存；ADR-055 起响应增 `role_defaults{naming,vision,search}`（半配对 null）。`set_model_enabled` / `set_provider_models_enabled`（ADR-055 D2 / D2a）：校验后持 Core 写锁、读取最新磁盘 denylist，单项更新保留其他已存选择，全关保留暂时离开目录的禁用项；`unknown_model` 优先最近一次 `models_overview` 快照 / 静态回退 / 已在 denylist 的 ID，未命中才探测；全关展开同样优先快照；`write_provider_model_preferences` 一次原子写 Global denylist 与命中角色清除 → 内存同步并回执 `cleared_roles`（固定序 conversation→naming→vision→search）；命中判定按盘上持久化配置（ADR-055 D3a：Global 文件经 Loader 解析，不含 CLI Session/Run 覆盖；内存对仅在与被清持久化对一致时同步置 null）；目录为空 `catalog_unavailable` 不写盘。`set_model_reasoning`（ADR-063，GUI 1.21）：provider/model 对照全量目录 fail-closed，effort 名过 canonical 校验；Core 写锁内 `write_model_reasoning` 原子写 Global `[[reasoning.models]]`（双 None 删条目）并同步内存；回执 Data `{provider_id, model_id, default_effort, manual_efforts}`（键恒在，null = 已清除）。`set_default_role_model`（ADR-055 D5）：role 必填串未知值 `unknown_role` fail-closed，`value` null 清除角色键对、非空校验已知 provider+可运行目录，Core 写锁内复核未禁用后写盘并同步内存 |
| `src/gui_host/handlers/settings/auth.rs` | ~500 | `auth_set_api_key`（trim→`verify_api_key` 10s（Go 为已认证 `/usage`，其余为严格 `/models`）→`store_default_api_key` 原子替换；同 kind 覆盖、保留同 provider 的 OAuth；验证失败 Failed 且旧凭证保留）、`auth_start`（仅 oauth；Device Flow 回 `AuthStartData`；后台 `oauth_finish` 与 CancellationToken select）、`auth_cancel`（仅 OAuth 等待可取消；api_key 验证拒绝取消，D3）、`auth_remove`（与认证写入共用 provider 单飞闸，进行中报 busy；按 auth_methods 清理；env 命中仍清已存条目，无可删项提示 unset；同 handler 承接 `auth_account_select` / `set_selection_mode` / `rename`）；ADR-061 空 `display_name` 跳过入口校验、落盘时由 auth 生成默认名；`auth_account_rename` 写索引、发 `AuthChanged::Succeeded`、回执 `{provider_id, credential_id, display_name}`；凭证写入/移除/重命名成功使当前 adapter 失效，下一轮重新读取凭证 |
| `src/gui_host/handlers/settings/general.rs` | ~65 | Desktop Network 页沿用兼容 wire `general_settings` / `set_proxy_url`：`GeneralSettingsData`。校验用 `http_from_config` 预构 client；非法 URL `invalid_proxy_url`（文案只带解析类别，不含原文 URL）；代理原子写入 workspace 外的用户 Global `config.toml`，写锁内 `set_proxy_url` 禁止 `merge_with` |
| `src/gui_host/handlers/settings/permissions.rs` | ~90 | `permissions_settings` 输出 `PermissionsSettingsData`。`set_approval_mode`：`ApprovalModeWire::from_str`（不收 kebab/`on_failure`），未知值 `invalid_approval_mode` 保旧；ADR-053 先原子写 Global 配置再更新内存。路径经 `global_config_file`，目录不可得时与其它 Settings 写入口同文案、同错误码。`workspace_trust`：id 必须匹配 attached workspace，同一把写锁内校验 attached id、解析 canonical 根路径、写 Global `workspace_trust`、更新内存 |
| `src/gui_host/handlers/settings/terminal.rs` | ~100 | `terminal_settings` / `set_terminal_settings`：`TerminalSettingsData`。shell trim 非空且可解析、columns/rows ∈ 2..=1000，非法 `invalid_terminal_settings` 保旧；`shell: null` 清回平台默认；未设尺寸回落 `PtyWindowSize::default()` = 80×24 |
| `src/gui_host/tests/` | ~8000 | `cfg(test)` 原 `tests.rs` 按域拆为 `mod.rs` + `run` / `session` / `approval` / `idempotency` / `terminal` / `settings` / `computer`（123 条）：双射 pin、timeline 分页、`@` 展开三态、幂等、审批三态与重启后广播收口、合成终态闸门、fork、provider 切换、bus lagged、ADR-045 `terminal_close`、SET-2/4/5/6 settings（含脱敏、xAI / Kimi Code 双认证、proxy/approval/terminal fail-closed） |
| `tests/smoke.rs` | ~110 | env 门控真实 API 冒烟，不进默认测试路径（`live-smoke` feature 显式启用） |
| `tests/timeline_projection_host.rs` | ~160 | host `timeline()` 与 protocol 投影 golden 对拍 |

ADR-053 启动：显式 `AppLoadOptions.approval_mode` > Global 审批 > ReadOnly；显式 `trust_workspaces` 仅当次进程，缺省为当前根路径选择 > Global 全项目信任默认。`set_approval_host` 只替换交互入口，GUI/CLI 装配不再把已解析 trust 伪装成显式启动覆盖。Settings 修改当前信任时清除当次启动 trust 覆盖，以保存选择为准；其他项目回到各自配置。Host 持写锁跨写盘和内存更新，失败不改变 scheduler。现有 Settings 测试扩充为落盘/重载、项目隔离、未知模式拒绝与损坏 Global 文件保旧。`session_instructions_follow_target_workspace_trust` 验证 attached 与目标项目信任相反时，AGENTS/Skills 注入只遵循目标项目（含显式 false 覆盖 Global true）。

## 3. 对外 API 面

本机模型网关（[GW-1](../model-gateway.md)）：`gateway_backend.rs` 实现 [gateway](gateway.md) 的 `GatewayBackend`；目录、模型路由、凭证快照、租约和第三方用量记账保留在 AppCore。HTTP/SSE 和可撤销 token 存储在独立 gateway 包。`InstanceRole::Gateway` 独占 gateway.lock，与 GUI 共存且不打开/清扫会话、不启动 MCP。账号选择共用 `select_account_for_provider`。

2026-10-03：每次网关补全在准备阶段把 request ID 派生的租约 session ID 写入冻结的 canonical `ModelRequest.session_id`，让 OpenCode Go 适配器发送必需的 `x-opencode-session`。普通响应与 SSE 均使用各自唯一身份，不新增客户端字段或持久会话；其他通道仍由适配器决定是否发送该头。

### 3.1 装配与生命周期

- `AppLoadOptions { workspace_root, provider, model, data_dir, approval_mode, trust_workspaces, approval_host, auth_backend, instance, instance_role, computer_native }`；`AppLoadOptions::from_cli(provider, model)` 是 CLI 覆盖入口。`trust_workspaces: Option<bool>` 只供可信宿主显式覆盖本进程，`None` 沿用已解析全局配置；不写回配置。`auth_backend` 缺省为 `FileBackend`（auth 文件），测试可注入 `MemoryBackend`。CU-21 / CU-26 的 `ComputerNativeMode::{Host, Isolated, Wayland}` 默认 Host；Isolated / Wayland 只在本次装配、注册工具前由 `select_computer_native` 选定（容器 GuestSurface / `shared_wayland_host()`），不写持久配置。`AppCore` 记下所选表面，Wayland 时装配 `NativeComputerTool::wayland`，工作区挂载、MCP 启动与 MCP 移除重建工具表都沿用同一表面；GUI wire、domain 事件与存储 schema 不变。Wayland 的脚本 Provider live 测试见第 7 节。专用容器上的正式 Host、GPUI 审批与生产例外见 [computer-use](computer-use.md) 第 6 节。身份字段仍是 Browser，本轮不新增 AppFamily。
- `AppCore::load(options) -> Result<AppCore, AppError>`：发现配置（Builtin → Global → Workspace → CLI 覆盖）→ 装配默认 provider（缺凭证即 `AppError::Auth` 失败）→ 打开 `session.db`、checkpoint/artifact/protected 存储与控制面。
- `AppCore::load_for_catalog(options)`：同路径但缺凭证**不失败**，退回 `CatalogOnlyProvider`——目录、凭证、导入等命令可用；chat 在请求时报 `ProviderErrorKind::Authentication`（fail-closed，错误文案引导 `pawork auth set-key/login <id>`）。`provider_pending() -> bool` 暴露该状态。
- `from_config`：跳过发现、注入已解析配置和 `SecretBackend` 的异步装配入口，固定 `allow_pending = false`，OAuth 走请求前刷新。生产 `load` / `load_for_catalog` 经同一个 `from_config_inner`（catalog 传 `allow_pending = true`）。B14 删除同步 `from_resolved`：它自行构造 `FileBackend`，用 `block_on` 调用 `assemble_provider` 且把刷新开关设为 false，包外和正式宿主都没有调用者。
- `from_parts(provider, credential, model, provider_id, store)`：用注入件直接拼 Core，测试与 smoke 专用；测试内部另有 `from_parts_with_protocol` 可再注入 `AdapterProtocol` 与 `ModelRegistry`。
- 装配后增量开口（`&mut self`）：
  - `attach_workspace(root)`：以目录 basename 作为可见名称，通过 `WorkspaceService` 注册并保存 canonical roots，再重建内建工具注册表；空库首个 workspace 固定 `ws-default`，其后 `allocate_workspace_id` 走 `process_unique("ws")`（ADR-044）；
  - `open_store(path)`：打开会话库跑迁移后读 v14 项目注册表、对 legacy 启动目录补登记（注册表为空时固定 `ws-default`）、按注册表重建 WorkspaceService 与内建工具并预载全部 session 归属绑定；`open_checkpoints(root)` / `open_control_plane(dir)`：分别打开检查点服务、usage/quota/audit 运行时；
  - `register_workspace(root) -> WorkspaceRecord`：持久幂等登记（同 canonical root 复用既有 stable id，同 id 异 root fail-closed），GUI `workspace_add` 入口；
  - `configure_approval(mode, trusted)`：设置审批模式与 workspace 信任并重建 `ToolScheduler` 配置（启动装配专用）；
  - `set_approval_mode(mode)` / `set_workspace_trusted(root, trusted)`（ADR-053，pub(crate)）：Host handler 写盘成功后更新配置内存与 scheduler 快照；进行中 run 不变。`workspace_trusted_for_roots` 按实际目标根路径读取逐项目信任，Run/Terminal 与 AGENTS/Skills 指令注入均不借用 attached 项目的信任；
  - `prime_extensions()`：file-index 扫描（失败仅 warn）+ MCP auto-start（失败不拖垮装配）。
- `shutdown(self) -> Result<(), AppError>`：关停 MCP 客户端、落 tasks 快照、关闭 store；消费 self。
- 只读访问器：`provider_id()` / `model()` / `config()` / `auth_backend()` / `store()`（无 store 时 `Err`）/ `workspace_id()` / `workspace_name()` / `workspace_trusted()` / `approval_mode()` / `approval_host()` / `tool_names()` / `turn_context()`；workspace 注册表查询 `registered_workspaces()` / `workspace_by_id()` / `workspace_for_session()` / `latest_session_for_workspace()`。`adapter_protocol()` 只在 `#[cfg(test)]` 编译。
- `AppError`：48 变体的错误汇聚层（ADR-055 增 `ModelDisabled`，GUI wire code `model_disabled`），粗分为透传（Config/Auth/Provider/Engine/Session/Io/Workspace/Tools/Git/Mcp/Checkpoint/…，`#[from]`）与本包语义（MissingDefaultProvider/MissingCredential/OAuthLoginRequired/UnknownModel/StoreNotOpen/AmbiguousSession/EmptyTurn/PlanNotApproved/…）两类；`Display` 文案面向终端用户（含修复指引），任何变体不携带明文 secret。

### 3.2 会话与运行

- `create_session(title) -> SessionId`：以当前 workspace 归属建会话，id 为 `process_unique("ses")`；`create_session_with_workspace(title, workspace_id)` 与 `create_session_unbound` 用同一发号（ADR-043 起与 session/main 分支同事务持久化，跨 Host 重启保留；历史无绑定会话仍归 Unassigned）。
- `list_sessions() -> Vec<SessionRecord>`；`get_session(&SessionId) -> SessionRecord`（含 `active_branch` 与可空 `workspace_id`）。
- `resolve_session(spec)`：接受 id 前缀或列表序号，歧义/未命中报 `AppError`。
- `next_sequence(&SessionId) -> u64`：该会话下一事件序号（宿主外持久化事件时用）。
- `bind_session_workspace`（仅进程内缓存，devfixture 用）/ `session_workspace` / `session_workspace_for_record`：会话 ↔ workspace 映射维护与查询；持久化绑定在开库时全量读取并替换缓存，重复开库不泄漏旧绑定；NULL 归 Unassigned，尚未登记的 canonical workspace id 原样保留。
- `resume_messages(&SessionId) -> Vec<Message>`：**CLI resume 语义**——重放 active branch 构造消息序列，孤儿待审批工具调用持久 seal 为 Denied。
- `resume_messages_keep_pending(&SessionId)`：**GUI resume 语义**——同重放但保留待审批，另返回 pending 列表供 snapshot 重建审批卡片。
- `chat_turn(session, messages, sink, cancel) -> ModelResponseSummary`：单轮执行（详见 §4.2）；`sink` 是调用方渲染 sink，宿主内部自动套 `PersistThenRender`，调用方**不要**自己先落库。`chat_turn_with_run_id` 允许外部指定 `RunId`（GUI 路径用，保证响应与事件可关联），末尾 `web_search: Option<bool>` 仅覆盖本轮，None 沿用 Global。
- `compact_session(session_id, sink)`：手动压缩历史（§4.5）。
- `session_title_from_text(text) -> String`：自由函数，从首条用户文本派生会话标题。

### 3.3 模型、凭证与通道

- `list_models()`：当前 provider 实时列举（走网络，缺凭证时经 `CatalogOnlyProvider` 返回静态目录）。
- `model_catalog()` / `models_overview()`：聚合 `CatalogEntry`，**可发网络请求**，GUI ModelList 消费 overview。每次成功聚合写入 `AppCore` 内存快照，供 `set_model_enabled` / 全关展开复用（ADR-055 D2a）；查询与显式 Refresh 仍探测。目录聚合及 Settings 认证状态探测在请求前刷新临期/过期 OAuth，当前 OAuth adapter 临期/过期时也重新装配以免复用旧 bearer；各通道并行执行，刷新、装配、目录请求共用单通道 4s 超时。刷新失败保留真实错误或既有静态回退。ADR-058：成功远端替换该 provider ID 集合与元数据，合法空目录同样替换；失败保留回退。xAI 与 ChatGPT 无静态选择目录，探测失败该通道不出现在列表，用户只从服务端返回的模型里选。静态只补相同 ID 的定价/别名，`[[models]]` 仅覆盖仍存在 ID 的窗口/输出，不复活远端缺失项。`provider_models()` 仅读当前 provider 的内存 registry，不发网络请求。
- `switch_model(model)`：先核对远端目录再切换；静态命中也不能绕过成功远端。4s 超时/错误保留回退，未知或已移除 ID fail-closed；成功同步运行期 registry。
- `switch_provider(provider, model)`：重装配 provider（重新走凭证链与协议解析），成功后发 ModelSwitched 诊断事件；带 provider 而 model 未指明时不得静默保留旧 model id；ADR-055 起目标模型禁用即 `ModelDisabled` fail-closed。
- `auth_status() -> Vec<AuthChannelStatus>`：逐通道报 `AuthSource`{File/Env/None}，永不回显 key 本体。
- `auth_set_key(provider_id, key)` / `auth_logout(provider_id)`：写/删 auth 文件后端。
- `oauth_begin(provider_id) -> OAuthLogin` / `oauth_complete(...)`：PKCE 与 Device Flow 两形态编排；token 落 auth 后端，不回显。
- 通道 facade：公开 `FIRST_PARTY_CHANNELS` / `FirstPartyChannel` / `ChannelKind`；`first_party_channel(id)` / `is_first_party(id)` 为 `pub(crate)`。事实源是 providers `CHANNEL_REGISTRY`，本包不自建通道表；`oauth_override` 允许配置覆盖默认 OAuth preset。

### 3.4 usage、diff、checkpoint

- `usage_overview(window)` → `UsageOverview`（含 `LedgerTotals` 与 `QuotaWindowLine`）；`session_usage(&SessionId) -> TokenUsage`；`last_run_usage`；`estimate_cost_for(model, usage) -> Option<Cost>`（无定价数据返回 None）。
- `ControlPlaneRuntime::in_memory()` / `persistent(dir)`：usage/quota/audit 运行时装配（cli 直接消费 re-export 的报表行类型）。persistent 只持久化 usage 与 audit；pool 仍是 `InMemoryCredentialPool::new(4)` + `NullLeaseProjection`，仅提供本进程容量准入，没有 `restore` / `reclaim_expired` 启动或周期接线，也不提供跨进程租约协调。持久恢复的触发条件见 [backlog §8](../backlog.md#8-条件性工程项)。本地 `LedgerQuotaAdapter::new` 不配置预算 cap，默认 limit / remaining 为 `Infinite`。
- `session_diff(&SessionId) -> SessionDiff`：git 仓走 `pawork-git` 全量 diff 后按 session 改动路径过滤（含 rename 前路径、untracked 补 hunk）；工作区根取 session 归属 workspace，不使用进程当前 workspace；非 git / 无 git 二进制回退写前快照对比。`GitDiffHeader`（branch/work_dir/dirty_files）仅 git 路径返回。
- `paginate_diff(files, page, page_size) -> DiffPage`；`render_session_diff` 公开，`render_diff_file` 为 `pub(crate)`：统一 diff 文本渲染（二进制标注 `Binary files differ`）。
- `git_status_note(roots) -> Option<String>`：短 git 状态行（branch + dirty 数），任何失败返回 None 不阻断对话。
- `list_checkpoints(&SessionId) -> Vec<CheckpointSummary>`；`rollback(&SessionId, spec) -> RollbackOutcome`：按快照恢复文件并持久化 `CheckpointRolledBack` 事件。恢复前 `perform_rollback` 用 `WorkspaceService::canonicalize_root` 复核会话归属 workspace 的全部 roots，结果均与登记值一致才将 Policy 校验传给 storage。storage 在读取记录路径的状态锁内复核全部目标，要求历史绝对路径规范化后的结果及实际目录项均与 `pawork_policy::resolve_workspace_path` 的工作区内结果一致。root 规范化失败或结果变化、记录缺失、目标无法规范化、越界或不一致均报 `AppError::Checkpoint(CheckpointError::PathEscape)`，整次回滚拒绝且不落 `CheckpointRolledBack`。

UI-6b（[ADR-059](../settings.md#adr-059ui-6b-命名账号与持久选择2026-09-08)）：`auth::effective_provider_account` 统一选择与通道 kind 校验；GUI account 命令复用 settings auth handler、验证器与 OAuth flight。账号写入只取 backend 快照，不等待当前 Run 的 core 读锁。`provider_auth_revision` 与 `request_provider_snapshot` 在 Run/compact 边界检查持久变更，命名入口同样复核；单 Run 始终持同一 adapter。同 Provider 子 Core 记下所持 adapter 自己的修订：复用沿用父修订，重装配沿用该次 `assemble_provider` 带回的修订，不把事后更新的后端修订贴到旧 adapter。之后的账号选择、写入或删除、刷新、临近过期的 OAuth，以及后端读取失败，仍会重装配。旧 logout 全删所有账号，旧 default 替换仍指向原槽。ADR-061 起空名 add/start 由 auth 生成默认展示名；`auth_account_rename` 经同一 remove handler 写索引。

### 3.5 扩展、MCP、导入、tasks/plan/编排

资源注入经 `ExtensionService::load_injected_layers` 在宿主内构造 `ResourceRequest`：只选择生效 profile 与发现的 active skills，按目标 workspace 信任过滤后，把现行八类 `ResourceInstructionKind` 映射成 engine 的文本 `InjectedLayer`。不接入模板选择、参数、渲染或 Hooks / LSP；B4 已删除模板映射死臂，现行 kind 字符串、优先级与 `@file` 附件语义不变（见 [workspace](workspace.md) 与 B4 裁决）。

- `expand_at_refs(session_id, text) -> Vec<ContentPart>`（async，ADR-044 起按 session 归属 workspace 的 file-index 路由）：bare `@token` 保留 file-index 模糊匹配；`@"relative path"` 使用 JSON 字符串转义，支持中文、空格与引号，按 workspace 根顺序精确解析路径，仅在 NotFound 时尝试下一根，路径拒绝等错误不回退；不会误选近似文件。命中时正文作为**独立** part 追加（不拼进 user text），按索引保留的 `root_index` 选择正确根目录，读取前走 `policy::resolve_workspace_path`，拒绝索引后被换成的越界 symlink / 特殊文件；文本最多读 64 KiB + 1 字节并截断标记；VISION-2 起图片扩展名（png/jpg/jpeg/gif/webp，大小写不敏感）展开为头标记 Text part + `ImageSource::Base64` Image part（alt_text 与 MIME 保留引用路径（工作区内图片符号链接不按目标文件名重新分类），原始字节 ≤8 MiB，元数据超限不读取正文，否则最多读上限 + 1 字节；超限行省略标记不静默丢弃）；无 `@` 时返回单 Text part。`complete_at(query, limit)` 补全候选（未索引 workspace 自动先扫描，二进制文件同样入索引可命中）。`workspace_root()`。
- `mcp_list() -> Vec<McpServerStatus>`（name/transport/state/tools/last_error）；`mcp_test(name?)`：真实建连 + ping + list_tools 并刷新 slot 状态；SET-6c 增 `remove_mcp_server(name)`（同会话生效：写盘后同步 extra、shutdown slot、删 slot、按既有 descriptors 重建 registry）与 `mcp_server_secrets_for_removal`（纯函数：收集本 server 的 `pawork.mcp.*` SecretRef，非该命名空间 Err，其它 server 跳过）。
- `scan_local_sessions(source, home_root?)`：只读发现本机会话文件。
- `preview_compat_import(tool, global_root?)` / `apply_compat_import(...)`：compat 配置导入两段式；apply 前用文件指纹快照校验 `sources_unchanged`，落盘 instructions / skills / MCP merge / profiles。`CompatTool::parse` 接受 claude/codex/grok/cursor/pi。
- `export_session_doc(spec?)` / `import_session_file(path, format, source?)`：会话文档导出/导入；`SessionImportFormat`{Export/Compat/Pi}，`parse_session_source` 解析来源名。
- `tasks_list` / `tasks_status(spec)` / `tasks_register(kind)` / `tasks_cancel(spec)` + `parse_task_kind`（agent/automation/monitor/process）。
- `plan_snapshot` / `plan_create` / `plan_replace` / `plan_submit` / `plan_approve` / `plan_reject` + `review_status_label`：Plan 事件持久化在会话事件流内，approve/reject 落 audit。
- `run_multi_agent_demo(options) -> MultiAgentDemoReport`：S11 演示（spawn 双 worker / cancel-tree / budget-gate），非通用编排 API。

### 3.6 GUI 宿主与复用组件

- 连接接口与运行时见 [gui-server](gui-server.md)，本包不 re-export 旧模块。
- `GuiHostAdapter::new(Arc<AppCore>)`：生产 `GuiHost` 实现；公开配套 `GuiRunRegistry`（经 `runs()`）。`GuiEventBus`、`GuiBroadcastSink` 与 `project_timeline_item` 为 `pub(crate)`，事件订阅走 `GuiHost` 端口。
- `GuiHostAdapter::with_connections(Arc<ConnectionManager>)`：注入 GuiServer 同一连接登记。RunStart 只按盖章后的 LocalGui client_id 查询握手名，恰为 `pawork-cli` 才固定本 Run 的目标等批开关；名称只允许等待，不签发授权或提升权限。未注入登记的进程内 Adapter 默认不等待。
- EventHub 家族不再从 crate 根公开。`EventHub` / `HubError` / `DEFAULT_HUB_CAPACITY`（4096）是 `pub(crate)` 重导出，供 `GuiEventBus` 与 `GuiHostAdapter` 使用。`HubSubscription` 只留在私有 `hub` 模块，仍是 `EventHub::subscribe` 的返回类型。`GuiEventBus::hub` / `replay` 收为 `pub(crate)`，避免公开签名把上述类型重新暴露到包外。全局序、ring、broadcast、`Lagged` 与 `ReplayUnavailable` 不变。
- 幂等家族不再从 crate 根公开。`IdempotencyStore` / `IdempotencyCheck`{New/Replay/InFlight} / `IdempotencyError` / `should_cache` / `DEFAULT_IDEMPOTENCY_CAPACITY`（= storage `DEFAULT_COMMAND_LEDGER_CAPACITY`）是 `pub(crate)` 重导出，供 GUI 宿主使用。`IdempotencyStats` 只留在私有 `idempotency` 模块。SQLite CAS、InFlight、record 失败释放、跨 client 与重启语义不变。
- `PersistThenRender { store, render, branch_id }`：`pub(crate)` persist-first 组合子；`branch_id` 必须是 active branch。
- 审批宿主家族：公开 `ApprovalPromptHost` / `GuiApprovalHost` / `DenyAllApprovals` / `ApprovalAsk` / `parse_approval_mode`。`PendingToolApproval`、`ApprovalResolve` 以及 `GuiApprovalHost::pending` / `resolve` 为 `pub(crate)`。
- data_dir 家族：公开 `default_data_dir(_outcome)`、`consume_data_dir_outcome`、`normalize_instance`、`instance_dir`、`session_db_path_for`、`DEFAULT_INSTANCE`（`"default"`）。`artifact_store_path_for` 与 `protected_store_path_for` 为 `pub(crate)`。
- 便捷 re-export：`AdapterProtocol`/`ProtocolError`；`ApprovalMode`/`RiskLevel`（policy）；`SessionRecord`/`SessionExport`（storage）；`PlanSnapshot`/`TaskSnapshot`（workflow）；`DiffFile`/`DiffPage`（git）；`LocalSessionFile`/`LocalSessionSource`（workspace）；`base64_encode`/`image_media_type`（`services/extension.rs`）。`GoalSnapshot` 与 `AppCore::goal_snapshot` 为 `pub(crate)`。

### 聊天控制 Terminal / Browser（2026-09-16）

GUI `run_start` 在既有 ToolScheduler 注册 `terminal` / `browser`，保留内置与 MCP 工具。两者要求可信工作区并经过显式审批；调用与结果沿用持久化 Agent 事件。`terminal_tool.rs` 共用 GUI 的 PtyService 与注册表，校验工作区归属和相对 cwd，提供 list/create/read/write/interrupt/close。PTY 没有命令沙箱；write 返回当时输出，不把 shell 仍运行当命令成功。

`browser_tool.rs` 将请求绑定发起 Run 的 run_id 与本地 GUI 客户端。`browser_next` 按 run 一次领取（Host 先校验 run 活跃且属于所报 session），`browser_respond` 核对领取者；取消或 25s 超时移除请求，run 终态解除绑定。Desktop 在系统 WebKit 执行 navigate/read/click/type/screenshot/back/forward/reload/close 并回报真实结果；click/type 的 `handle` 与 `selector` 二选一，句柄由 Desktop 侧 pawork-browser 做代际 / TTL / 一次性校验。历史重放不执行动作。2026-10-07（CU-14）：动作词汇新增 `tabs`（列出）/ `new_tab` / `select_tab` / `close_tab`（附 `tab_id`，须 `tab-` 前缀且 ≤64 字符），语义保持 Host 不透明——校验放行后由 Desktop 解释归属（创建者即归属者，Agent 不能关用户标签）；`close` 语义调整为只清理本任务的 Agent 标签，清零后退回整面板关闭。execute() 每 run 首个动作先以 `tabs` 探测 Desktop 方言（复审③）：回 `ok:false` + `Unsupported action`（旧 Desktop 有页面）或 `Browser has no page`（旧 Desktop 尚未创建页面；新 Desktop 的 tabs 是只读列举，零标签也成功）即确认旧 Desktop——它认识 `navigate` / `close` 却按旧语义执行（占用户页 / 关用户标签），对未知动作的 fail-closed 保护不了已知动作——本 run 禁用 browser 并提示升级 Desktop；其余探测失败（任务切换 / 超时）不缓存、原样透传。探测缓存随 run_start 装配的 Tool 实例存在，生命周期即一次 run，只付首个动作一次 RTT。wire 不变（BrowserNext/BrowserRespond 方言扩展，见 [protocol Spec](protocol.md) §3 附注）。

2026-10-07（CU-13）：`browser_respond` 与工具输出上限 96KiB 提至 768KiB（截图 JPEG ≤512KiB 的 base64 + 观测 JSON；1MiB 帧上限仍兜底）。`screenshot` 是视觉操作：RunStart 装配时按当前模型的同 provider 目录证据判定 `image_input`，provider 不匹配或无证据时回退静态默认声明（与 `services/run.rs` text 门同款口径；静态目录可把模型锚定在另一 provider，如 glm-5.3-flash ↔ glm-coding，过滤后无回退会永久误拒），否则在访问 broker 前 PermissionDenied（文本模型后端访问次数为零）；成功时 `jpeg_base64` 拆为 `ContentPart::Image`（image/jpeg），URL / 尺寸 / generation 等元数据留在 Text。click/type 成功后 Desktop 回一次新鲜观测（`observation` 或 `observation_error`），由 Host 原样透传。

2026-10-07（CU-15）：`external_browser_tool.rs` 注册独立 `external_browser` 工具，控制用户真实外部 Chrome / Edge（经 Desktop → native messaging 桥 → 固定功能扩展）。干净动作名 `tabs / attach / new_tab / navigate / read / click / type / screenshot / close_tab / close`，发 broker 前翻译成 `ext_*` 前缀方言——仍走 GUI 1.18 BrowserNext/BrowserRespond 的不透明 JSON（wire 零改动），旧 Desktop 对未知 `ext_*` 动作 fail-closed，无需 CU-14 的方言探测。attach 需要 `tab_id`（`xt-` 前缀、≤128 字符、≥5 个非空段）+ `origin`（干净 http(s) origin 形态，无 userinfo/path/query/fragment）；navigate/new_tab 复用 browser 工具的 URL 闸（提取为共享 `validate_web_url_field`）；screenshot 走同一 `image_input` 闸与共享 `screenshot_parts` 转换（Text 元数据 + JPEG Image part）。本工具为每个动作盖章 `task = run_id`（同一 run 的动作共享标签归属），桥强制校验并按 task 记账；站点绑定、句柄代际、归属闸与扩展安装/启用提示全部由桥与扩展侧执行，本工具只做形态闸、task 盖章与中继。

### API 1.24 产品面（2026-09-24）

`gui_host/handlers/plan.rs` 将现行 Plan 生命周期接到 `plan_get/save/submit/approve/reject`。保存、评审携带 expected_version，过期请求拒绝；与 Run 共享会话槽，与 Goal 命令共享状态锁。未批准 Plan 仍阻止执行。

`goal_host.rs` 从 canonical Goal/Run/Usage 事件投影 `GoalSnapshot`；`handlers/goal.rs` 承载显式开始、暂停、追加预算恢复、转向、人工确认达成/放弃。预算和轮数必填，恢复保留未用额度并追加；Host 管理串行 Run 任务，停止等待持久终态。按 Provider 实报 usage 累计，按上下文估算和已观察的预算耗尽取消；这是执行停止界限，不保证上游账单绝对不超额。目标不派生独立计费的子代理，不触发额外自动命名。失败、轮数/预算耗尽、Host 退出即暂停；窗口关闭继续，Host 重启只读恢复、须显式恢复。手动 Run 先暂停遗留 active 目标，避免误计入目标。达成事件清除旧暂停原因，重放后不再提示恢复已完成目标。

R3 复用 `Diagnostic(code="goal.run_started")` 在 Goal Run 的持久终态后记录 `goal_id + run_id`；调用方持 `SessionSlotGuard` 覆盖序号分配与追加，不新增事件变体、wire 命令或存储字段。`goal_progress` 只沿当前 lineage 从这些显式关联派生证据，保留 event/run/tool-call ID、sequence、有界结果摘要及 artifact/截图引用；prompt 仅取最近 12 条，将摘要作为 JSON 字符串引用/转义，并明确标为不可信历史数据。模型报告中的 `criterion-N` 只建立证据关联，不能完成 Human criterion。连续 3 个 Goal Run 重复相同失败、拒绝或动作且没有新语义结果时暂停并附最后证据定位；不同 tool-call ID、耗时不算新结果，只读新结果会重置连续区间。暂停以三次带相同观察的 Run 为准，中间的无工具、无审批完成 Run 不清零。`GoalResumed / GoalSteered` 开启新的停滞检测区间但保留旧证据；手动 Run、兄弟分支和其它 Goal 不参与证据或停滞判定。

`handlers/recording.rs` 从最近 4096 持久事件列出最多 128 次完成操作，可选最多 64 项生成可编辑技能文本；只录工具名和参数、保留失败标记，不复制输出。保存只接受本机 GUI/API 1.24，Host 解析 workspace roots，检查名称、64 KiB 上限及凭据后调用 workspace 安全新建入口。ENV-06 维持非 Unix 写入 Unsupported；Host 用现行 `skill_recording` 错误码返回固定文案 `Skill recording is not supported on this platform`，不回显原始 IO 错误、路径或凭据。已有名称仍报 `A skill with this name already exists`，其它写入失败仍提示权限与 symbolic links。`plugin_list` 返回真实空记录与 `runtime_available=false`；当前没有插件安装器或运行时。

`RunStart.video_urls` 验证版本、HTTP(S) 无凭据引用及视频/附件合计最多 4 项，转成 canonical Video 后进入持久消息/能力 gate；Host 不下载视频。历史共享投影保留 MIME 和 URL。新增 Plan、目标预算/停止/恢复、录制加载与拒绝、视频运行/重放回归；验收状态见 [ROADMAP](../../ROADMAP.md)。

### 任务日志装配（2026-10-04）

`gateway_backend.rs` 在准备完成后、租约 / 上游执行前记调用，正常 / 失败 / 取消都收尾；无效请求、鉴权或准备阶段拒绝不记为已执行尝试。`UsageSink` 只有收到 UsageUpdated 或非零 summary 才确认 Token，默认零值不冒充回传；ImageOutput 计已知图片。费用账本沿用非零 append-only 规则，调用日志同时保留没有用量的请求。Gateway 费用目前未知，不从响应成功推算扣费。

视频提交记计划 5 秒，回执 / 轮询补供应商任务 ID 与确认终态；查询单独作为 query 记录、关联原生成，不增加生成 / Token / 视频秒数。并发轮询保留首先确认的终态，查询自身日志仍收尾。新视频任务跨 client 查询返回 404；无日志 owner 的旧 handle 保留兼容查询且不臆造归属。日志与租约错误带 call ID，释放失败也保留已接收的供应商回执。

`services/run.rs` 同源记录 client=local/pawork（不可签发为外部 token）、source=native_run、operation=coding 的 Run 汇总，按 session → Run 关联，估算费用明确标 estimated，不计单次生成次数；无回传依据的零用量为未知。开始记录失败拒绝执行，且此时尚未登记任务（`tasks_start_agent` 在开始记录成功之后调用），不留无执行体收口的 Running 任务；Run 真终态已落库后，日志收尾失败仅显式 warn，不改变 canonical Run 终态。

GUI `handlers/query.rs::task_usage` 经 API 1.26 读取同一 UsageLedger；Gateway 和 GUI 在相同 data_dir / instance 打开同一 `usage-ledger.sqlite3`，GUI 可汇总各 client。HTTP client/cursor 越权 403、本地操作不可伪造费用。

## 4. 核心行为与数据流

CU-21 沿用唯一 `Core.native: Arc<dyn NativeControl>`。本次进程显式选择 isolated 后，GUI 目标批准、模型工具及 child 仍共用该 Host / registry，授权按各自 scope 隔离；request 不签授权，bind / launch 不自动 ForRun。GUI 1.27 的现有目标能力列表对 `guest.browser.firefox` 只声明非最小化窗口截图、AT-SPI 读树与按压，其它动作拒绝，不套用 macOS 应用族矩阵；wire 与存储 schema 不变。

2026-09-24 修复：GUI Host 管理 Run/自动命名任务，关停先取消 Run 并等待持久终态，回收查询与事件转发器后释放 Core；握手及首个快照等待响应 Host close。`tasks_cancel`（GUI API 1.23）在原 Host 触发真实令牌；重放快照不授予任务所有权。`tasks.json` 在跨进程文件锁内合并各 Host 自有任务事件，避免旁观者旧快照覆盖其他 Host。定向资产：`host_shutdown_drains_run_and_releases_core_after_persisting_cancellation`、`host_close_before_handshake_or_initial_snapshot_finishes`、`independent_hosts_preserve_each_others_tasks_and_cannot_cancel_foreign_tokens`。最新门禁状态见 [ROADMAP](../../ROADMAP.md)。

子代理模型不设厂商或模型家族白名单。`spawn_agent` 可显式指定任意已接入供应商与目录内模型，省略时继承主模型；目标必须已启用且允许充当子代理，工具权限取父子规则交集。R5 起子代理共享父工作区但固定只读，用于并行研究、定位与审查，写入由父会话串行执行：仅 `read_file` / `find_files` / `list_directory` / `search_text` 四个已确认只读的第一方内置工具可进入 child descriptors，父子规则只能继续收窄；write / shell / PTY / MCP / browser / computer / native 与伪造调用统一拒绝，MCP 的 `readOnly` 提示不能取得例外。`read_artifact` 不进入 child 工具表，不能借此间接触达 `run_command`。跨供应商复用正式适配器装配，推理签名等受保护内容绑定该供应商的持久存储；普通会话列表不包含 `child-` 子会话，子代理状态由父会话列表查询返回。

GUI 1.19 文件面板：本机 GUI 用户经 `workspace_files` / `workspace_file_read` / `workspace_file_write` 操作已登记项目的相对路径。目录逐层返回、目录优先、最多 1,000 项；只读写已有 UTF-8 普通文件（≤128 KiB、无 NUL），拒绝路径越界、符号链接及受保护路径。读取返回内容版本；保存必须匹配 `expected_revision`，冲突保留磁盘文件。写后返回路径与新版本，正文不进入日志或命令账本。手动保存不构造 Agent Run，也不授予模型额外权限；模型工具仍走既有 Policy / 审批。

UI-6b G2：新增私有 `provider_quota.rs`，`account_quota` 消费指定存储账号、配置代理与三窗官方读数，转换为 Percent `QuotaOverviewView`；复核 auth revision 拒绝迟到快照。旧无凭证 quota 查询仍返回本地 usage。GUI session 单独异步处理账号 quota，保持收帧/心跳/命令可用，断线丢弃未完成查询。`RunService::chat_turn_with_run_id` 调用 `select_account_for_run`，通过新鲜三窗与原子 CAS 选账号，再取得整轮 provider 快照；选择写持久 Diagnostic，GuiBroadcastSink 发 AuthChanged。Settings 接新模式命令与状态、旧版本 gate；当前 Run/工具续轮、独立命名/压缩保持 G1 身份边界。已有 Settings 回归增加查询归属、实际 Bearer 命中、失败保旧与持久化脱敏检查；`pawork-gui-server` 的 `gui_server_session::slow_account_quota_allows_heartbeat_and_drops_on_disconnect` 验证慢查询时心跳、原 request_id 回复和断线取消。

### 4.1 GUI RunStart 全流程

1. GUI 帧到达 `pawork_gui_server` 帧循环。首帧必须是握手：做协议版本检查，返回 `HandshakeResponse` + 初始 `Snapshot`；非握手首帧直接拒绝并关闭连接。
2. 后续 command 帧被盖上 client 戳（连接身份）并做版本校验；client_context 替换尝试被拒绝。
3. capability 门：所需 capability 未在握手授予的 query/command 在进宿主**之前**被拒（terminal-streaming 相关的 snapshot 分区、事件、命令全路径同规则）。
4. 帧进入 `GuiHostAdapter::command`：由 envelope 推导幂等 scope（不同 GUI client 的相同 `command_id` 不冲突），`IdempotencyStore::begin` 判定三态——
   - `Replay`：直接返回缓存响应，副作用不重放；
   - `InFlight`：有界等待首个执行者（`Notify` + 超时轮询），唤醒丢失也收敛到 SQLite 权威结果；
   - `New`：领到执行权，继续。
5. `COMMAND_HANDLERS` 静态表分发到 `handlers/run_start.rs`：
   - R-06：effort 名解析后、首个 await 前占用会话执行槽——同 Session 已有活动 Run 时 `session_busy` 同步拒绝；RAII 守卫保证此后任何失败路径释放，spawn 成功后转交 run 收尾释放；
   - R-19：计划闸门前移到接受边界——`ensure_plan_allows_execution` 未批准即 `plan_not_approved` 同步拒绝，不再先回 Accepted 再异步 Failed；
   - 若请求携带 provider/model 切换，先经 `provider_assembly` 校验并装配——请求的通道直连装配（不是 catalog 顺位），未知 model fail-closed，带 provider 不得静默沿用旧 model id；切换成功发 ModelSwitched 诊断事件；
   - `expand_at_refs` 展开 `@file` 为独立 ContentPart；
   - **展开成功后才**在 `GuiRunRegistry` 登记 `ActiveGuiRun`（含 `CancellationToken`），任何前置失败不留幽灵 run。
6. spawn 异步任务执行 `RunService::chat_turn`（§4.2），响应帧先行返回 run 受理；run 事件在宿主内经 `PersistThenRender` 先落库，再交 `GuiBroadcastSink` 映射为 `AppEvent` 发进 `GuiEventBus`。
7. `EventHub` 为每条事件赋连续 `global_sequence` 并写 ring buffer；`ConnectionManager` 将事件推入各订阅连接的有界 mpsc 队列；订阅 GUI 收到 Event 帧。
8. 慢客户端队满被标记 lagged 并丢新事件——发布者与其它 GUI 不被阻塞；lagged 连接随后收到 ReplayUnavailable，走 snapshot 恢复（§4.3）。
9. Run 收尾终态闸门（P2 片 2A 起 persist-first）：fail/cancel 路径 engine 在 Err 返回前已经 sink 广播真实终态（`RunChanged{Failed}` / `RunChanged{Cancelled}`），宿主据 `GuiEventBus` 的终态登记（`terminal_reported`）去重，不再补发；只在 engine 未报终态即死（宿主侧早退、能力闸门拒绝等）时由 `seal_run_without_terminal` 收口——R-19 起先查 store 投影，run 行缺失（engine 死于持久化 `RunStarted` 之前）则先补持久化 `RunStarted` 建立合法生命周期，**再 best-effort 持久化真实 `RunFailed`**（`ErrorCategory::Internal`），成功后经 `GuiBroadcastSink` 正常映射按序补广播（先 Created 后 Failed，均携带真实持久化 sequence）；持久化本身失败才退回 `publish_raw` 合成兜底——合成 `stream_sequence` 从 `SYNTHETIC_SEQUENCE_BASE`（2^60）递增自取：真实持久化 sequence 从 1 单调递增不会到达该段，既不触发 reducer seen 去重吞掉真实事件，也让合成条目有序插入落在既有时间线内容（含用户消息乐观回显）之后（seq-0 旧行为曾把合成 "Run failed" 插到时间线顶端，R4 Wave B 评审 P2 修复）；语义仍是宿主兜底而非 engine 事实。两条路径都补发 `run.failed` 诊断供 GUI 展示原因。随后 `GuiRunRegistry` 摘除该 run 并清理终态登记（防无界增长）；成功响应按 `should_cache` 写回幂等 ledger；record 失败计数并释放 inflight（同 `command_id` 可重入），不吞错挂死。

B20 调整 GUI run 终态的实时可见时机：spawn 进入 engine 前登记该 session；sink 接受第一条终态后暂存它与后续同 session 事件，`terminal_reported` 仍在接受时登记，保证 durable seal 不重复补发。收尾先清 native scope、审批、活动 run 和 browser 绑定，再持有同一短同步锁释放会话槽并把暂存事件按原顺序交给既有 EventHub。新 run 的登记与同 session 事件发布等待该锁，旧收尾不能删除新登记，后续事件不能抢到暂存终态前面。持久化顺序、PTY Terminal 流与 Global 流不变，子代理 session 未登记时仍即时发布。

### 4.2 CLI chat_turn 单轮

1. 调用方（cli REPL / exec）持 `Vec<Message>` 调 `AppCore::chat_turn(session, messages, sink, cancel)`。
2. Plan gate：`ensure_plan_allows_execution`——会话存在未批准 Plan 版本则拒（`AppError::PlanNotApproved`，audit 记 Deny）；无 Plan 或已批准放行。事件重放失败（含 StoreNotOpen）原样上抛，不得吞成 Ok 后继续执行。
3. 账号额度选择：`select_account_for_run` 经 `provider_quota` 执行 Go 账号权威额度 / revision CAS 选择，随后冻结本轮 Provider / 凭证快照；当前没有通过 `QuotaService` / 本地 `BudgetCap` 执行的通用 Run 预算预检。`projected_run_usage` 读取持久 run 投影中的已报告用量，用于错误收尾补账。
4. 装配 `TurnContext`：system prompt、注入层（instructions / skills / profiles / AGENTS 文件，经 `load_injected_layers`）、工具定义、`git_status_note` 短状态行（任何 git 失败静默省略，不阻断）。
   - SEARCH-1：默认按全局配置 `web_search = true` 为主请求追加 hosted WebSearch 工具声明，不受子代理模型规则的 `network` 权限影响；GUI 1.22 `RunStart.web_search` 仅覆盖本轮（Some(false) 关闭、缺省沿用 Global）；R5 起子代理始终禁用 hosted WebSearch，保持与四个第一方只读内置工具相同的边界；
   - VISION-1 / SEARCH-1 前置闸门：请求组装后按当前模型的三源能力证据跑 `pawork_models::negotiate::capability_gate`——图片内容要求模型声明 `image_input`（拒绝理由含模型 id 与能力名，CU-11），hosted / extension 工具要求对应标签，已有当前供应商证据且不支持时直接拒绝；启动模型只有其它供应商同名静态项时，先查询当前供应商目录（4 秒上限、可取消），仍未知或不支持则拒绝推理请求。纯文本沿用原路径。
   - CU-11 视觉工具前置门控：工具定义组装前按同一份证据判定 `image_input`；未声明（含未知模型的空证据）时 `ComputerUse` 标签工具不随请求暴露、不进本轮派发允许表，模型臆造的 `computer` / `computer_native` 调用在调度器与各自后端之前被拒，后端访问次数为零；目录发现成功且最终证据升级 `image_input` 时，本轮工具定义与派发允许表按最终证据重建（启动时缺当前 Provider 证据的视觉模型当轮即可用 computer，复审 P2）；声明 `image_input` 的模型照常获得工具并沿用既有图像编码链路。
5. 进入 `pawork_engine::run_session`。`SessionLoopCtx` 作为 `LoopContext` 提供：
   - 审批：转 `ApprovalPromptHost`（CLI 为终端 ask，GUI 为 `GuiApprovalHost`）；
   - 工具执行：经 `ToolScheduler`（并发上限 8，Policy/审批模式约束），写工具执行前先落 checkpoint 快照；同轮多个调用中 `supports_concurrency == false` 的工具（terminal / browser）从并发批中拆出、按输入顺序单独串行执行，结果仍按输入序对齐；
   - 压缩：超阈值时 fork recovery branch 并产快照；
   - id 发号与事件 emit。

   R4 在 `run_command` 返回后、结果事件持久化前捕获超过 16 KiB 的单文本结果。blob 的字节数、hash 和预览均取自 `redact_tool_result_for_persistence` 处理后的结果；该边界只脱敏结构化 JSON 敏感键，不扫描任意 stdout/stderr 字符串。预览保留原始 exit/success/truncated 状态；若执行器已截断，artifact 只含截断前实际捕获的内容。`read_artifact` 仅在 artifact store 与 `run_command` 均可用时进入模型工具表，不接受文件路径。重复内容可共享 hash，但所有来源必须 metadata 一致并分别通过归属校验；每个完成事件与之前最近的同名 ToolCall 配对，从当前 Policy 明确 `Allow` / `AllowWithConstraints` 的来源中取最近一个。`AskUser` 不视为已授权，读取会明确拒绝且不重跑原命令。分页页尾若落在 UTF-8 码点中间，会裁到前一个字符边界并按实际返回字节推进 `next_offset`；字符内部的起点和不足以容纳下一字符的小 limit 均明确拒绝。

   R5 将本轮 descriptors 检查置于 `read_artifact`、子代理工具与共享 scheduler 的所有分流之前。模型即使伪造未暴露的调用，也在特殊读取或执行器入口之前收到同一 Authorization 拒绝；普通父 Run 的全局默认权限不因 child 只读上限而改变。

   R6 在 GUI RunStart 完成 `@` 引用和本机附件展开后，从 canonical `ContentPart` 提取显式文件 / 图片事实，经 `chat_turn_with_run_id_and_resources` 传入 `TurnContext.explicit_resources`。首个 Text part 与原始用户正文完全相同时仍是用户文本，手写的 `[attached …]` 样文本不会冒充附件；其余 Host parts 分别保留 complete / truncated / attached / omitted 状态。Engine 不再解析这些标记。`gui_host/events.rs` 给非 degrade 的 JSON Diagnostic details 补 `source_run_id`，已有值不覆盖；`goal.run_started` 同时保留跟踪 Run 与 details.run_id 指向的实际 Goal Run。`AppEvent::Diagnostic` 变体与 serde 外形不变。
6. 全部 agent 事件先 `append_event`（active branch）成功再进调用方渲染 sink（persist-first）。
7. 收尾：`record_completed_usage` 把 `TokenUsage` 写 `usage-ledger.sqlite3`，`record_id` 用哨兵 `"rec-<run_id>"`（单机形态无上游账号，tenant/principal 亦为默认哨兵，`upstream_attempt = 1`）；`request_id` 为 `process_unique("req")`，即 `req-<pid_hex>-<nanos_hex>-<n>`（账本按 (tenant, account, request_id, attempt) 去重，必须跨 Host 重启唯一——裸 `req-{n}` 重启归零撞键会让新用量被当重放拒收，2026-09-14 实证）。同一函数还发给 session（`ses-`）、CLI run（`run-`）、压缩 run（`compact-`）、GUI run（`run-gui-`）、第二个起的 workspace（`ws-`；首个仍是 `ws-default`）、审计（`aud-`）和子代理（`child-` / `run-child-`）。审批收口落库的工具消息（`msg-`）、计划 / 目标 / 模型切换的旁路 run（`run-plan-` / `run-goal-` / `run-switch-`）与 GUI fork 分支（`fork-`）也走它：这些写入可能来自重启后的另一份 `AppCore`，或另一会话在同一序号上，而 `messages.message_id` 与 `session_events.event_id`（旁路事件为 `evt-resume-{run_id}-{seq}`）都是全局主键；回归 `plan_and_goal_events_persist_in_sessions_at_the_same_sequence`。主循环消息 id 仍是 `msg-{run_id}-{n}`（`next_message`，run id 已唯一）。手动压缩的摘要请求 id 是 `process_unique("req-compact")`，自动命名请求的 id 是 `process_unique("req-naming")`，均不写入 usage 账本。`loop_ctx::next_request_id` 仍是 `req-{run_id}-{n}`。gateway 随机 id 与 instance lock 的十进制 pid 文件名不走这条。返回 `ModelResponseSummary`。

### 4.3 断线 resume / Replay / SnapshotRequired

1. GUI 重连并重新握手后发 Resume（带 last seen `global_sequence` 与 ack 状态）。
2. 宿主对照 `EventHub` 分三态：
   - 已最新 → up-to-date，无补发；
   - 缺口仍在 ring 内 → 逐条补发缺失事件（replay）；
   - 缺口越界（`HubError::ReplayUnavailable`）→ 回 SnapshotRequired，客户端改拉全量 `snapshot()`。
3. snapshot 含会话列表、活跃 run、以及重启后由 waiting 投影重建的 pending approvals（`snapshot_rebuilds_pending_approvals_after_restart` 钉住）。
4. 连接存续期间队列 lagged 同样收敛到 ReplayUnavailable 帧，客户端按 snapshot 路径恢复。
5. 心跳：客户端周期发 Heartbeat 得 Pong；超过 `DEFAULT_HEARTBEAT_TIMEOUT`（30s）无活动由 `ConnectionManager` 清理连接。
6. **断连与心跳超时都不取消 run**——run 继续执行并持续落库，取消只能来自显式 RunCancel 命令（翻转登记的 `CancellationToken`）。

### 4.4 审批等待与恢复（K-02）

1. live 路径：engine 发 `ToolApprovalRequested` → `SessionLoopCtx` 挂起等待决议 → `GuiApprovalHost` 在同一把锁内查 queued / 插 pending 并广播审批事件。先到的 `ToolApprove` 按 `(run_id, tool_call_id)` 入队，后到的 `decide` 立即消费对应决议。不同 run 共用 `tool_call_id` 时可同时保留各自的提前决议。
2. GUI 发 ToolApprove 命令（协议 `ApprovalDecision` 译为 domain 决定；写工具附 `preview_for_tool` 生成的预览）→ live 决议唤醒等待中的 run，放行或拒绝该工具。live 等待期间**不**做持久 seal（决议由 run 自身事件流落库，避免双写）。
3. 非 live（进程重启、run 不在内存）：
   - session 有 waiting 投影 → ToolApprove 决议持久化落库（durable seal），下次 resume 可见；落库成功后经 `GuiBroadcastSink` 逐事件补广播（persist-first），`broadcast_event` 过滤后仅 `ToolExecutionCompleted` 映射 `AppEvent::ToolCompleted`（success=false）上 wire，GUI 借此清 pending 并把 tool 行显示为 failed；`ToolApprovalResponded`/`MessageCommitted` 仍不进实时流，wire 契约不变（`tool_approve_non_live_waiting_broadcasts_tool_completed` 钉住）；
   - 无 waiting 投影 → 决议进 queued 池，等待 run 恢复时消费，不落库。
4. resume 分叉：CLI `resume_messages` 把孤儿待审批 seal 为 Denied（持久化）；GUI `resume_messages_keep_pending` 保留 pending 并随 snapshot 重建审批卡片，用户可继续决议。

### 4.5 compact_session 手动压缩

1. 从 active branch 投影恢复可见消息，Engine 按完整 tool call/result 交互选择切点。`SessionLoopCtx::compact_history` 从同一 lineage 的当前可见消息构造 retention，至少保留 `RETAINED_MESSAGES`（4）条，切点回退到整组调用之前。
2. Storage 在当前 head 建 recovery branch，保留原始 append-only 历史并产出快照；token 估算经 `SessionTokenEstimatorBridge`。原工作分支继续活动，不切到 recovery branch。
3. 内部摘要的安全诊断与 `CompactionStarted / MessageCommitted(summary) / CompactionCompleted` 经 persist-first 追加。`compacted_through` 为未保留消息的最大 sequence，事件/快照形状不变；内部摘要用量只记 Diagnostic，不进入正式 usage 或 Goal 预算。
4. Engine 返回 `retained tail + summary`，与当前投影、后续 resume 和重启同序；再次压缩不会把已折叠的历史纳入新切点。recovery branch 仍可查看压缩前消息。存储错误显式上抛。
5. 取消（R-18）：摘要完成后和 `compact_history` 建 recovery branch 前检查令牌；取消不降级、不提交压缩，已发出摘要请求的用量可安全诊断。`compact_suffix_matches_projection_after_restart` 用真实并行调用与分条结果验证切点、原事件不变、recovery、二次压缩及重开 store 一致；真实续做见 [R2 验证记录](../../plan/agent-harness-r2-compaction.md)。

自动软限压缩发生在 Run 内，摘要期间取消由 Engine 发出 `RunCancelled`，GUI Host 因而已有真实终态，不再补 `RunFailed`。手动压缩不是这条 Run 终态路径，不发 `RunCancelled`。

### 4.6 启动清扫：悬空 run 诚实收口（P2 片 2A）

宿主进程在终态前结束（崩溃 / sink 持久化失败）会在存储留下停在 `running` 的 run，重放侧永不闭合。`open_store` 装配末尾执行 `seal_interrupted_runs`——R-24 起经实例所有权门控：

- `AppLoadOptions.instance_role` 决定资格（CLI 装配映射见 [cli.md](cli.md)）：`Catalog` 旁路查询不取锁、永不清扫；`Executor` / `GuiHost` 在 `open_store` 前经 `instance_lock` 登记活跃记录，并在 `sweep.lock` 临界区内试锁全部登记——发现任何活跃宿主即放弃本次清扫（`can_sweep = false`），否则获得清扫权并持互斥锁至 Run 与 Task 恢复全部完成（`open_control_plane` 末尾释放）。所有权获取先于打开库与恢复写入；`open_control_plane` 后的用量账本启动对账（R-22 `reconcile_usage_ledger`）走同一道 `can_sweep` 门，旁观者不补账。
- `from_parts` 等直连装配（无实例目录语义）不取锁，沿用原清扫语义；生产入口只有 CLI `load` / `load_for_catalog`（必定带角色）。

清扫本身（获得清扫权后）：
1. 遍历全部 session 的 projection，筛出 `runs.state == 'running'` 的 run。
2. 对该 run 的悬空 tool call（非 `completed` 且非 `waiting_for_approval`）逐个追加持久化 `ToolExecutionCompleted{is_error:true, "run interrupted before completion"}`；`waiting_for_approval` 的调用不动——非 cancelled Run 的 pending 重建仍可经非 live durable seal 决议；cancelled Run 的 waiting 行不进入快照，迟到 ToolApprove 不再生成审批决议或 RunFailed，Run 保持 Cancelled。
3. 追加 `RunFailed{ErrorCategory::Internal, "host process ended before the run reached a terminal state"}`——含 waiting 审批的 run 同样收口（run 已是孤儿，审批决议只是后续清理）。
4. 幂等：收口后状态不再是 `running`，重复清扫自然早退；单 session 失败只 warn 后继续，不阻断启动。

存活判定：锁即证明——活跃宿主持有其 `hosts/` 登记文件的独占锁，进程死亡（含 SIGKILL）由内核释放，不存在 PID 复用误判。R-24 后同库多进程场景安全：旁观者（Catalog）与活跃宿主并存时双方都不清扫；全部所有者退出后，下一个获得清扫权的宿主幂等收口。同一时刻多个执行型宿主并发写同一库仍依赖 SQLite 串行化与事件序号约束，不属本清扫的保障范围。

### 4.7 GUI 观测与目标授权（CU-17，API 1.27）

Host 是观测证据与 computer-use 目标的唯一入口（`gui_host/handlers/computer.rs`，wire 语义见 [protocol](protocol.md)）。观测只读持久化历史：`observation_list` 沿会话 active lineage 扫描 `ToolExecutionCompleted` 结果中的 Base64 Image part，单页受条目序列化字节预算（512 KiB）约束——事件粒度停止可续读、单事件超限 fail-closed；`observation_image_read` 对解码后字节分块（`base64_decoded_len` 零分配整串扫描校验字符表与 padding 位置并算长度、`base64_decode_range` 只解码覆盖 quad，不整图解码——审查修复 4，二轮复审收紧为整串校验），不触碰实时帧，也不把观测写回数据库。

目标授权由 `AppCore::native: Arc<dyn NativeControl>` 承载，与 `computer_native` 及子 Core 共用 registry / backend / 窗口代际，GUI 不自行 probe。模型 request 仅登记待批目标、不签授权；目标列表聚合 requested / grant / bound window。同 Core 内非 GUI 登记 Run 由本 session 的持久投影 running 状态与同一 native 活跃 scope 交叉校验；跨 session / workspace、closed / terminal scope 拒绝，late approve 为 unknown_run，protected target 为 forbidden_target。普通 CLI run/chat 与 gui serve 仍属独立 Core；显式 `--gui-host` 则通过既有认证客户端把 RunStart 交给已有 GUI Host 的 Core 执行，GUI 对该 Run 使用同一 native 台账。Website wire 形态仍归一化 origin，但 native 工具因 current_origin 缺信号拒绝网站请求。

GUI run_start 注册前 open；RunService 在进入 engine 前对 CLI / GUI / child 同源 open，Drop 守卫覆盖 open 后早退，显式终态 close 后 disarm，GUI spawn wrapper 仍兜底。close 清该 scope 授权、句柄、待批请求与占用，不影响父 / 其它 Run，不累积终态台账。GUI 断连、切任务或关窗不取消已进入 Host 的 Run。

native 返回结果沿 AgentTool → Scheduler → Engine → ToolExecutionCompleted / 工具 MessageCommitted 持久化，JPEG 为 ImageSource::Base64；取消时若整批有成功结果或严格布尔 `input_dispatched=true` 的事实，则配齐整批工具结果后沿原事件链保存，再结束为 Cancelled，具体见 [engine](engine.md#43-取消传播)。既有 observation 查询 / resume 只读历史、不重捕获。Host 在登记锁外执行 AX / 捕获 / 启动 / 派发，以 ProbeSnapshot 在登记处复核，不克隆 authorizer；原票据与授权代次承接在途撤销，入口、长探测后、派发前及事件组的真实目标活动复核承接接管，不记录全局键盘内容。真实 native / GUI / Provider / 连续用户输入与接管边界待 [ENV-08](../../plan/env-08-macos-real-system.md)。

显式 `--gui-host` 已实现，丢失终态沿既有重连 / Resume 与 SessionGet 分页 Timeline 查询原 run_id，running / unknown 和分页末尾均不作为终态。

App 在 Policy 与通用审批之后、scheduler 之前，为显式 CLI Host Run 的 `computer_native bind/launch` 调用通过 `spawn_blocking` 等待同 scope / bundle 的真实 requested pair；等待释放 registry 锁，grant / revoke / close 唤醒，取消短周期检查，等批不占 native 工具 25 秒执行预算。request / discover 与普通 CLI Run 不等待。取消结果的 Engine 持久化语义见 [engine](engine.md#43-取消传播)。

以上流程的跨包端到端视角（CLI ↔ GUI ↔ engine ↔ storage）见 [../flows.md](../flows.md)。

ADR-057：`gui_host/events` 将持久 `AssistantThinkingDelta` 原样映射到 live `ThinkingDelta`（保留 run/message 身份）；`GuiHost::query` 对 `SessionGet` 按信封版本降级 `timeline_page`，API <1.14 隐去新 kind/字段但不重算游标。历史投影测试同时走正文/工具与思考 fixture，核验真实 Host 的旧 minor 空页仍推进；事件映射测试核验思考身份，自动标题测试核验命名请求 session_id。

WorkspaceList 与 snapshot Workspaces 段均按每个目标 workspace roots 调用 `workspace_trusted_for_roots`，不复用 attached 项目的全局信任值。GUI 文件目录、读取与保存已经在 `spawn_blocking` 中完成；保存的进程内锁覆盖 revision 校验及原子替换，避免两连接使用同一旧 revision 同时成功。

## 5. 契约与不变量

- **wire 契约不在本包**：GUI 帧、`AppCommand`/`AppQuery`/`AppEvent`、timeline 投影的 golden 全部钉在 [pawork-protocol](protocol.md)；本包 host 侧以 `tests/timeline_projection_host.rs` 与 protocol 投影 golden 对拍，保证分页路径与 reducer 历史臂同源。
- **分发表双射 pin**：`QUERY_HANDLERS`/`COMMAND_HANDLERS` 与 protocol registry `gui.available=true` 条目一一对应，由内嵌测试 `dispatch_tables_match_gui_available_registry_entries` 钉死；新增 GUI 能力必须两侧同批。
- **persist-first**：所有 agent 事件先 `append_event` 成功再渲染/广播（`PersistThenRender`）；`branch_id` 必须是 active branch。事件可持久化可重放是架构红线。
- **幂等权威在 SQLite**：`CommandLedger` CAS 是唯一权威；重复 `command_id` 返回缓存响应不重放副作用；key 冲突拒绝；`record` 失败必须计数并释放 inflight。幂等状态在进程重启后存活。
- **EventHub 序列连续**：发布时重写 `global_sequence` 保证连续单调；replay 越界必须显式 `ReplayUnavailable`，禁止静默丢段。
- **断连不取消 run**；慢客户端只降级自身（lagged），不得阻塞发布者或其它 GUI。
- **无终态 run 必收口**：任何持久化了 `RunStarted` 的 run 最终必须有持久化终态——进程内由 engine/合成闸（persist-first）保证，进程死亡遗留由启动清扫（§4.6）幂等收口；重放侧不得出现永远 `running` 的 run。
- **Secret 红线**：明文 key 不进 `AppError` 任何变体、不进日志与数据库；`auth_status` 只报来源；smoke 测试禁止打印 key。SET-2 settings 六入口同样只在内存验证路径短暂持有 key——`AuthChanged` 事件与响应只携带 masked_credential，验证失败保留旧凭证且不回显任何明文。
- **`let _` 仅限 best-effort**：非测试代码不得用 `let _ =` 吞业务结果；当前非测试 4 处均为 best-effort 场景（`provider_quota.rs` URL 凭证脱敏、`gui_host/browser_tool.rs` oneshot 发送、`gui_host/handlers/files.rs` 失败清理临时文件）。
- **HOME 回退单点告警**：只有 `consume_data_dir_outcome` 打一次结构化 warn（`degrade.home_dir_fallback`），路径 helper 保持静默，禁止静默落 temp。
- **usage 哨兵**：单机形态 ledger 记录 `record_id = "rec-<run_id>"`、默认 tenant/principal、`upstream_attempt = 1`，消费方不得把哨兵当真实上游账号。进账本的 `request_id` 与 session / run / workspace / audit 主键一样走 `process_unique`（`{prefix}-{pid:x}-{nanos:x}-{n}`），不按毫秒或实例计数器发号。
- **不按 Provider 名称走特例**（红线）：协议选择只读 `extra.provider_protocols` 配置与样例默认表（`protocol.rs` 是配置数据），未知值 fail-closed。
- **`@` 展开 fail-closed**：无 `@` 零行为变化；展开失败整个 run_start 失败且不留 ActiveGuiRun；附件正文独立 ContentPart，不拼进 user text，单文件上限 64 KiB。
- **workspace 注册表幂等**（ADR-044）：`workspace_add`/`register_workspace` 按 canonical root 幂等，同 root 重登复用 stable id，同 id 异 root fail-closed；Run/资源/diff/terminal cwd 按 session 归属 workspace 解析。会话归属分两态（ADR-054 D1 修订 ADR-044 D3）：显式无项目会话允许以空授权面 `ws-unbound` 运行问答（文件工具 Policy fail-closed）；绑定悬空仍 fail-closed，不得回退到当前/最近项目，仅无可用 root 的测试装配允许 legacy `ws-unbound` 落空授权面。
- **MCP 信任边界**：untrusted workspace 拒绝 stdio auto-start/test；stdio 走沙箱 + env 卫生；MCP secret 独立文件（不复用 Provider auth 后端）。
- **Workspace 信任覆盖**：`AppLoadOptions::trust_workspaces` 只能由可信启动宿主显式提供，优先于全局配置且只存活于当前进程；workspace 内容不能通过自身配置提升信任，Secret/Policy/路径红线不因该覆盖取消。
- **instance 名白名单**：`[A-Za-z0-9._-]` 且禁 `..`，拒绝路径逃逸。
- **实例所有权先于恢复写入**（R-04/R-24）：`open_store` 的启动清扫必须经 `instance_lock` 所有权门控（见 §4.6）；GUI 单实例由 `gui.lock` 在装配期保证，禁止回到「探测-绑定」竞态；实例目录锁文件（`gui.lock` / `sweep.lock` / `hosts/`）只作存活与互斥证明，不写业务数据。
- **compat import 防 TOCTOU**：apply 前对预览时快照的源文件做字节 + mtime 指纹复核，源已变化则 `sources_unchanged = false` 不落盘。
- **tasks 快照原子写**（R-03）：`tasks.json` 写入用 `create_new` 独占创建的独立临时文件（`.tasks.json.<pid>.<n>.tmp`），rename 直接原子替换、不先删原文件——替换失败或中途崩溃时上一份快照仍可读；取快照到提交经 `persist_lock` 串行化，并发保存不共享临时路径、旧快照不后写覆盖新快照。persist 失败发 degrade 事件，不静默吞错。
- **任务/run 取消同体**（R-05）：Agent 任务登记时共享真实 run 的 `CancellationToken`，tasks cancel 与 GUI RunCancel 经同一令牌停止同一执行体；任务终态以 run 真实终态映射（取消记 Canceled 不谎报 Failed），已终态任务 run 收尾跳过，终态仅写一次。
- **孤儿任务按所有权收口**（R-23）：`open_control_plane` 与 `open_store` 的 run 清扫共用同一道实例所有权门（R-24）——仅确认无其他活跃宿主的宿主把重放后仍 Running/Suspended 的任务收为 `Failed`（detail interrupted）并持久化；Catalog 旁路与无清扫权的旁观 Executor 不得误扫；终态跳过，重复恢复幂等。
- **工具调度**：`ToolScheduler` 并发上限 8；审批模式或 workspace trust 变更必须 Arc-swap 重建 scheduler 配置（`configure_approval` / `replace_registry` / SET-6b `set_approval_mode`/`set_workspace_trusted` 负责），禁止运行中就地改 scheduler 审批配置。B1：Run 与 Terminal gate 使用无状态 `PolicyEngine::new()`，每次通过 `PolicyInput::approval_mode` 传入档位；进行中的 Run 仍保留启动时的审批 / trust 快照。

## 6. 依赖关系

**生产内部依赖**：[models](models.md)、[gui-server](gui-server.md)、[gateway](gateway.md)、[mcp](mcp.md)、[domain](domain.md)、[engine](engine.md)、[providers](providers.md)（features：anthropic / chatgpt-oauth / xai-oauth / glm-coding / opencode-go / qwen-token-plan / deepseek / kimi-platform / kimi-code，八通道全开）、[auth](auth.md)、[tools](tools.md)、[computer-use](computer-use.md)、[policy](policy.md)、[workspace](workspace.md)、[exec](exec.md)、[storage](storage.md)（features：compaction / checkpoint / protected）、[git](git.md)、[workflow](workflow.md)、[orchestration](orchestration.md)（`default-features = false`）、[control-plane](control-plane.md)、[protocol](protocol.md)。三方：tokio、reqwest、toml、blake3、getrandom、tracing、serde 系。生产不依赖 [transport](transport.md)。

**下游**：生产仅 [pawork-cli](cli.md)（`pawork` 二进制 → cli → app）；[pawork-client](client.md) 以 dev-dependency 使用本包做集成测试。desktop **禁止**依赖本包。

**dev-dependencies**：pawork-testkit（MockProvider/MockScript）、pawork-transport（features local + memory，供 Host/UI fixture 集成测试起真实 endpoint）、pawork-client（CU-10 以真实 GuiClient 驱动共享 Host 的连接层回归；不加入生产依赖）、wiremock、tempfile。

依赖方向与全局分层见 [../../architecture.md](../../architecture.md) 与 [../../design.md](../../design.md) §2。本包处在 `pawork` 二进制依赖闭包的最大层：合并/归档波以 `cargo tree -p pawork` 断言无环且闭包不膨胀，给本包新增上游依赖须先过对应任务书。

## 7. 测试与验证资产

R4 `tool_output::tests::large_output_previews_and_pages_after_host_restart` 连续写入两份相同大输出，核对结构化 Secret 脱敏、真实 blob、短预览、正式 `open_store` 重启后的完整分页重组与重复来源；`artifact_read_fails_closed_across_scope_policy_and_lifetime` 覆盖跨 session、ReadOnly、未信任 workspace、`AlwaysAsk`、未知 id 与已删除 blob 的 fail-closed 读取。两项使用 MockProvider，不代替真实模型分页验收。

CU-21 增 `gui_host/tests/cu21_live.rs::cu21_isolated_firefox`：默认 ignored，显式要求 `PAWORK_CU21_ISOLATED=1` 与专用容器，缺前置直接失败。测试经正式 `AppLoadOptions.computer_native = Isolated` 装配共享 Host，模拟 Provider 的工具调用与 GUI 用户批准，继续走真实 Scheduler / Engine / Storage；独立 X11 窗口标题、正式 ObservationList / ObservationImageRead 的持久 JPEG 和终态 scope 释放共同核对结果。它不证明真实 Provider、GPUI 窗口或本机后台能力。

CU-26 增 `services/extension.rs::wayland_computer_native_is_selected_only_explicitly`：默认 Core 为 Host 表面，`computer_native` 不含 `observed_*`；显式 `select_computer_native(Wayland)` 后 `Core.native` 即进程共享的 `shared_wayland_host()`，环境名为 `isolated_desktop`，动作集精确为 discover / request / bind / screenshot / observed_click / observed_keys，经 `remove_mcp_server` 重建工具表后保持不变，且不产生目标状态。不连接 guest；Wayland live 测试见下条。

CU-26 增 `gui_host/tests/cu26_live.rs::cu26_wayland_gui_serve_assembly`：默认 ignored，要求 `PAWORK_CU26_WAYLAND=1`、`PAWORK_CU26_EVIDENCE` 证据目录、`PAWORK_ISOLATED_GUEST_TOKEN`，以及正在运行的 `computer_guest --wayland` 与其 Sway 目标，缺前置直接失败。测试按 `pawork gui serve` 的顺序装配 Host（`InstanceRole::GuiHost`、`ComputerNativeMode::Wayland`、`GuiApprovalHost`、`TokenAuthenticator`、`LocalTransport` Unix socket），再用 `pawork-client::GuiClient` 经 token 握手驱动：SessionCreate / RunStart / ToolApprove / ComputerTargetList / ComputerTargetApprove / ObservationList / ObservationImageRead 都走 wire。脚本 Provider 依次调用 discover → request → 批准前 bind（必须 NotAuthorized）→ GUI 目标批准后 bind → screenshot → `observed_click` → 过期租约（必须 StaleHandle）→ `observed_keys` 文本 → Return。外部核对目标终端收到的点击字节与写出的文本；持久侧核对 9 组审批事件和 4 张可读回的观测 JPEG，并确认 Run 结束后目标列表收口。2026-10-13 在独立 user + netns 内通过。它不证明真实 Provider、`pawork` 二进制进程、GPUI 真窗口或专用容器；那些证据见 [computer-use](computer-use.md) 第 6 节。

AC-04 延伸既有 `recorded_operations_save_and_load_as_real_skill`：种入持久操作历史后，正式 Host preview / save 创建真实 `SKILL.md` 与 `manifest.toml`，再以不同 run ID 调用正式 `chat_turn_with_run_id`。`ScriptedProvider` 的测试专用请求捕获联合核对技能正文、持久 `resources.injected` 的 `active_skill` / ID / 字节数及 `RunCompleted`；同一工作区撤销信任后再次 Run，不注入该技能。测试装配显式安装现有资源加载器并在内存设置信任，不代表原操作执行、GUI 点击、真实 Provider 或系统验收。

UI fixture 直接运行 `ui_fixture` Rust example；隔离 root、marker、seed 路径与重放验证由 example 及本包测试承载，使用说明见 [fixture README](../../../fixtures/ui/README.md#7-直接运行-fixture)。独立驱动、扫描脚本及其自测已移除，不再宣称脚本层的 socket 长度与进程归属检查。构建与测试的证据边界见 [验证规格](../verification.md#41-按用途选择入口)。

ENV-06 沿用 `gui_host::handlers::recording::tests` 两条既有回归：Unix 保存 / ResourceLoader 加载、重复不覆盖及 AlreadyExists 文案，Secret / 路径 / source / symlink 拒绝；`cfg(not(unix))` 主路径断言 Unsupported 固定文案与零产物，不以 skip 或提前 return 代替拒绝。2026-10-09 在 macOS 执行 `cargo test -p pawork-app --offline --lib --features ui-fixture gui_host::handlers::recording::tests`，2 passed / 302 filtered；非 Unix 分支未编译、未原生执行，不证明非 Unix 支持。

网关回归：`cargo test -p pawork-app --offline --lib gateway_`。`gateway_tests.rs` 集成宿主测试以真实 loopback HTTP + wiremock 验证模型路由、两种响应、usage/strict、鉴权撤销与 Host/Origin 拒绝；其中 Go 路径同时断言普通 / SSE 请求的上游会话头存在且互不相同，session ID 不进入 JSON 正文；生图路径验证普通 JSON 的 `output.choices` 归一、非流式上游请求和 HTTP 200 错误正文拒绝 / 脱敏。阻塞 provider 验证流式超时错误、断开取消和部分记账。原生视频回归验证一次异步提交、查询 / 失败码脱敏、固定参数及无效请求拒绝。独立 gateway 包的 `tokens` 测试验证多客户端、摘要存储、权限与撤销。测试不访问真实模型。

live-smoke 由 feature 显式选择，缺环境直接失败；验证非空流式文本、唯一成功终态与 `resume_messages` 可恢复的助手内容。普通 `cargo test --offline --tests -p pawork-app --features ui-fixture` 开启 ui-fixture、不开 live-smoke，不请求真实 Provider；真实模型按 [验证规格](../verification.md) 执行。

`ui_fixture_projection` 核对全部已登记 workspace 的根目录、快照 id/name 集合及每个 session 的归属，不依赖返回顺序。

`subagents::tests` 覆盖结果重放、普通任务列表排除子会话、禁止嵌套派发与工具越权、父取消和并发上限。R5 主回归在旧版宽权限默认与 `NeverAsk + trusted workspace` 的宽松父 Policy 下核对父请求仍含写工具、child 请求恰好只有四个只读工具且无 hosted tools，并伪造 write / shell / PTY / browser / computer / native / MCP / `read_artifact` / 孙代理调用，要求九项统一拒绝且文件系统无副作用。`display_limit_keeps_active_and_recent_children_without_limiting_control` 验证超过 64 项且 ID 与创建顺序相反时保留活跃 / 最近子代理、已移出展示项仍可等待 / 取消，以及跨 run / session 的拒绝。`cross_provider_subagents_select_models_and_persist_reasoning` 通过本地模拟 HTTP 接口验证非 GLM 模型的 Chat Completions / Messages 跨供应商派发、实际请求 model、结果回传和推理签名持久化；不等同于真实供应商联网验收。`same_provider_child_reuses_adapter_and_its_auth_revision` 与 `same_provider_child_rebuilds_when_auth_revision_is_stale` 只用 MemoryBackend，不读真实 auth。

`gui_host/tests/chat_controls.rs::computer_approval_image_persistence_and_resume_do_not_repeat_input` 验证 computer 工具在批准前零调用、动作预览、canonical 图片持久化和恢复历史不重执行。隔离桌面连接和输入由 tools / computer-use 定向测试及真实 probe 另验。`run_start_browser_screenshot_gate_falls_back_to_static_default` 验证截图视觉门的 provider 证据回退：错锚目录证据（image_input=false）被过滤后仍按静态默认放行并派发（红证：无回退时零派发超时）。`browser_validate_accepts_tab_actions_and_rejects_malformed`（CU-14）验证 tabs/new_tab/select_tab/close_tab 与 tab_id 形态校验：缺 tab_id、非 `tab-` 前缀、超长与未知动作一律拒绝。

CU-10 native 定向回归：真实 Run 自行 open scope 并持久化 RunStarted，模型先 request；`GuiHostAdapter::from_locked` 通过 LocalGui `ComputerTargetApprove` 对同一 `Core.native` / Run 明确批准 ForRun，再放行模型 bind 与 move_window。`computer_native_engine_persists_screenshot_for_gui_read` 经真实 NativeComputerTool / Scheduler / Engine、临时 SessionStore 验证一次 move 与一次新捕获，结果进入 ToolExecutionCompleted / 工具 MessageCommitted（ImageSource::Base64 JPEG），resume 与既有 ObservationList / ObservationImageRead 回读后计数仍为 1；模型使用工具返回的 Host 窗口句柄。`computer_native_engine_denial_does_not_capture` 同样先取得 GUI 目标批准，但通用工具审批拒绝 move_window：request / bind 成功，动作无 ExecutionStarted、零 move / capture、无持久图片。两项均核对终态 scope / grant 释放；只替代 Provider 与平台外部边界，不证明 Desktop / socket / 真实 AX、TCC、Provider、并发接管或 Engine 取消落库。定向命令 `cargo test -p pawork-app --offline --lib --features ui-fixture computer_native_engine`。

`computer_targets_follow_projection_runs_without_gui_registry` 验证同 Core 内 CLI / child 投影的查询、审批 / 撤销及跨 session、closed / terminal 拒绝，不能替代独立 CLI 进程的批准路由；既有父子凭证回归扩充 Arc 同源、grant 不继承与关闭 child 不影响 parent 的断言。

CU-10 连接层回归，复用上述平台与 Provider 装配：`computer_native_wire_cli_run_completes_after_gui_target_approval`、`computer_native_wire_cli_resume_recovers_terminal_after_disconnect`、`computer_native_wire_cancel_while_waiting_approval_zeros_dispatch`。真实 GuiClient / MemoryTransport / GuiServer 驱动两个连接，共享 ConnectionManager 与 Core.native，分别覆盖等批后 GUI 明确批准到一次动作/新捕获/持久化/观测查询、断线后 Resume 原 Run 零重执行，以及等批取消零派发与持久终态。只替代外部 Provider / 平台，不证明 CLI 私有入口、真实 socket 或 GPUI。

`provider_auth_status_marks_expired_oauth_credential` 同时覆盖刷新拒绝仍标过期、设置目录刷新成功、当前 OAuth adapter 过期后的 overview 重新装配；仅使用本地 HTTP mock。

B14 起，严格装配回归走 `from_config` 加 `MemoryBackend`：未知 provider、缺凭证及 env 名、CLI 覆盖后的 Debug 脱敏、默认 Messages 协议、未知协议 fail-closed。缺默认仍由 `chat_load_still_fails_closed_without_defaults` 覆盖。OAuth 刷新成功与失效关闭仍直接断言 `oauth_credential`。这些测试不读用户 auth 文件，也不调用真实 Provider。

默认验证命令：

```bash
cargo test --offline --tests -p pawork-app --features ui-fixture
```

UI fixture 属显式 opt-in 验证资产；其集成测试与 example 均声明
`required-features = ["ui-fixture"]`，定向命令为：

```bash
cargo test -p pawork-app --offline --lib --tests --features ui-fixture
```

**内嵌 `#[cfg(test)]`（跑在 `--lib`）**，重点覆盖：

- `gui_host/handlers/files.rs`：浏览、编辑、版本冲突，以及旧 minor / 非本地 GUI、路径越界、受保护文件、符号链接、只读文件、二进制与大小上限拒绝。
- `gui_host/handlers/computer.rs`（CU-26）：`wayland_guest_matrix_mirrors_seat_surface_gate` 钉住 `guest.wayland.*` 十动作矩阵与 `WaylandSurface::admit_action` 一致（截图 / pointer / targeted_keys 后台支持，其余及全部 minimized 为 Unsupported）；`firefox_guest_and_browser_family_matrices_do_not_regress` 钉住 Firefox 特例与 Browser 族通用矩阵，并确认近似前缀不误入 Wayland 分支。

- `gui_host/tests/`（117 条，本包最大测试集）：
  - 分发表与 registry `gui.available` 双射 pin（`dispatch_tables_match_gui_available_registry_entries`）；
  - timeline 投影分页与 ModelList 聚合、McpList `{"servers":[...]}` 形状；
  - `run_start` 的 `@` 展开三态：展开成独立 part / 失败不留活跃 run / 无 `@` 单 Text part；二轮带历史；
  - 接受边界（R-06/R-19）：同 Session 活动 Run 期间第二轮 `session_busy` 同步拒绝、取消收尾后可再启动；Draft plan 会话 RunStart `plan_not_approved` 同步拒绝且不落 run 行；engine 无事件早死（web_search 无能力证据 fail-closed）由 seal 补持久化 `RunStarted`+`RunFailed`，重开 store 可见完整 failed 生命周期；
  - 合成终态闸门：engine fail 恰一条 `RunChanged{Failed}` 无合成重复、cancel 恰一条 `RunChanged{Cancelled}` 不被谎报 Failed、persist-first 成功路径落真实 `RunFailed`（持久化失败才退回 ≥2^60 合成段）；
  - 启动清扫（§4.6）：悬空 run 收口幂等、waiting 审批保持 pending 且可决议闭合、tool 行诚实收口；R-24 所有权门控——活跃 Host 存活时 Catalog 旁路装配零额外失败事件、所有者退出后新 Executor 幂等收口（`catalog_open_does_not_seal_active_host_runs`）；`instance_lock.rs` 单测覆盖角色/冲突/stale 清理/互斥释放；
  - 幂等：replay 不重放副作用、跨 client 同 `command_id` 不撞、重启存活、record 失败计数不吞错、InFlight 共享 key 不挂死、唤醒丢失有界轮询收敛、失败释放 inflight 可重入；
  - ToolApprove 三态：live waiting 不 durable seal / 非 live 有 waiting 投影 durable / 无 waiting 保持 queued；`cancelled_run_hides_waiting_approval_and_ignores_late_decision` 覆盖取消后的空 pending 快照、迟到决议忽略与 Run 终态不变；
  - snapshot 重启后重建 pending approvals；SessionCreate / SessionFork（建分支并切换）；
  - provider/model 切换：请求通道直连不走 catalog 顺位、未知 fail-closed、不静默保留旧 id；
  - SET-2 settings：`auth_set_api_key` 主路径（wiremock 验证 Bearer 命中→原子替换→事件/响应/status 全脱敏）与失败路径（401→`auth_verify` Error、旧凭证保留、Failed 事件无明文）；ADR-056 xAI 双认证主路径与 API key/OAuth 共存回归；SET-5 `provider_auth_status` 顶层 `default`（已配置→对象取自生效配置而非 core 选中值 / 未配置→null）各一条，`set_default_model` 主路径串联（写盘成功→同会话重查 status `default` 即新 pair，HOME 重定向临时目录）一条；SET-6a `general_settings`/`set_proxy_url`：设置→重查一致、清除→重查 null、非法 URL fail-closed 保旧值且错误文案不含原文（HOME Drop 守卫）各一条；SET-6b 权限与审批：`set_approval_mode`→重查一致（含未知值 `invalid_approval_mode` 保旧）且 scheduler 同步 Arc-swap 到新 mode、`workspace_trust` 匹配 attached id→内存切换并重建 scheduler trust、id 不匹配→`unknown_workspace` fail-closed 保旧（含 scheduler）各一条；SET-6c MCP 定向回归：`mcp_server_remove` 盘/密/内存三处一致与未知 name 三处皆不动 fail-closed、`mcp_test` 未知 name Error 且 mcp_list 不变；SET-6 终端页 ADR-050：`set_terminal_settings` 设置→清除 shell→重查一致、非法 shell/尺寸 fail-closed 保旧、`terminal_create` 应用配置 shell/size 各一条；自然退出回归同时通过实际 shell 校验 `TERM=xterm`；ADR-055 OPT-3：`set_model_enabled` 启停 roundtrip + `model_list` 两态 + `set_default_model` 拒禁用一条，`cleared_roles` 双角色清除一条、内存 CLI 覆盖下禁用不误删盘上持久化默认对一条（D3a），`set_provider_models_enabled` 全关展开/空目录 fail-closed 一条，`set_default_role_model` 设/清/未知 role/禁用值一条，RunStart 生效对与显式切换双路径 `model_disabled` 且不留幽灵 run 一条；ADR-063：`set_model_reasoning` 设 / 清 / 未知 pair / 非法 effort fail-closed、`model_list` 五新字段、RunStart effort 解析与 RunService 注入回归；
  - `GuiRunRegistry` cancel 翻转 token；bus 经 EventHub 发布与 lagged degrade 帧。
  - `mcp_test_all_reports_every_server_after_failures` 验证全量 MCP 探测在单项失败后继续并返回全部状态；`current_path_rejects_workspace_escape_and_git_internals` 验证 diff 当前文件路径拒绝 workspace 越界与 `.git` 内部路径。
  - 终端输出转发（`handlers/terminal.rs` 内嵌，2026-12-13）：`lagged_terminal_subscription_backfills_output_and_keeps_running` 用容量 4 的广播制造确定的订阅滞后，核对输出从缓冲补齐后每个字节只转发一次、终态仍是 `Exited` 而不是 `Failed`；`lagged_terminal_subscription_resumes_from_what_the_buffer_still_holds` 覆盖缓冲已滚过与会话已不在两种情况；`output_already_covered_by_backfill_is_not_forwarded_twice` 核对按游标跳过与截取。起因是真窗口里终端连续输出 6000 行时停在约 300 行并显示「终端异常退出」，而 shell 仍在运行。修复后未在真窗口复验。
  - `computer`（CU-17，API 1.27）：观测列表字段与分块读取重组、历史回读主路径；失败路径覆盖跨 session run、fork 支线同 sequence / part 图像不串读、part 越界、limit / offset 边界、五个 1.27 入口的 1.26 版本拒绝、unknown_run、protected target 与 run 终态清空授权 / revoke；审查修复回归钉住终态关闭竞态窗口（close 先于 runs.remove 时 late approve 按 unknown_run 拒绝、新 command envelope 避免幂等重放）、列表字节预算事件粒度停止与续读、单事件超限 response_too_large、目标数超 256 拒绝、单条超长 bundle_id 触发响应字节预算与 Base64 字符非法条目不收录 / 读取整串拒绝；extension 单测对拍 `base64_decoded_len` / `base64_decode_range` 与全量解码切片（含切片外非法字符）；CU-18 `fixture_simulated_target_is_listed_approved_and_revoked` 钉住 fixture 登记不自动授权 / 绑定，后续 list / approve / revoke 走正式 GUI handler，撤销后目标清空。
- `hub.rs`：ring 超容量逐出、replay 越界 ReplayUnavailable、全局序连续。
- `idempotency.rs`：容量逐出、SQLite CAS 权威、键冲突拒绝。
- `data_dir.rs`：HOME 回退 DegradeEvent 结构、告警单点（helper 静默 / consume 恰好一次 WARN）、instance 白名单拒路径逃逸。
- `protocol.rs`：extra 覆盖 / 样例默认表 / 未知值 fail-closed。
- `testsupport.rs`：`RecordingCapture` 治愈并屏蔽 tracing interest 缓存投毒的回归（探针双 callsite）；MOCK-7 起承载 OAuth token 端点 wiremock 形状（`token_success_json` / `token_error_json` / `token_mock`），`auth.rs` / `provider_assembly.rs` 的 token 端点 mock 统一引用（与 pawork-auth 的 testsupport 同形、两包各自内联）。
  - `services/*`、`loop_ctx.rs`、`checkpoint.rs`、`control.rs`、`protected.rs`、`approval.rs`、`extensions.rs`：各自带定向单测（resume seal 语义、压缩 lineage、usage 哨兵、审批模式解析、`at_tokens` 词法、VISION-2 `@` 图片附件展开与超限省略、base64 与图片 MIME 表等）；扫描第 11 项 `rollback_refuses_when_parent_dir_now_symlinks_outside_root`（快照后父目录被换成指向 root 外的 symlink，回滚整体拒绝、root 外文件不变、不落 `CheckpointRolledBack`，目录恢复后同一 checkpoint 仍可回滚）、`rollback_refuses_when_policy_and_recorded_target_diverge`（Policy 解析与记录目标分叉时整批拒绝恢复）、`queued_decision_is_not_consumed_by_another_run_with_same_call_id`（队列决策只供同一 run 的同 id 调用消费）、`queued_decisions_with_same_call_id_are_kept_for_each_run`（同一工具调用 ID 的两条提前决议分别消费）；R-05 `tasks_cancel_stops_blocking_run_and_records_canceled_once` / `provider_cancellation_sets_task_terminal_without_cancelling_input_token`（task 入口经共享令牌停止阻塞 run，任务 Canceled 仅写一次、run 持久化 RunCancelled 不谎报 RunFailed）与 `gui_host/tests/run.rs` 取消测试扩充（run 入口取消后任务记 Canceled）；R-23 `orphan_tasks_sealed_only_after_owner_exits`（活跃宿主存在时旁观者不扫、所有者退出后收 Failed 且重复恢复幂等）；R-16 `demo_pairs_worker_task_terminals`（demo 完成 / 取消两臂均无悬空任务）；R-07 `compact_suffix_matches_projection_after_restart`（压缩保留集与 engine 折叠边界、重启重放水位三者同界，早期 System 不豁免）。
  - SEARCH-1 / VISION-1（`services/run.rs`）：`web_search = true` 且模型声明 WebSearch 时注入 hosted 工具并送达 Provider（MockProvider 调用记录断言 `hosted_tools` / `has_image`）；`RunStart.web_search=false/true` 双向覆盖 Global，下一轮仍沿用 Global；无项目上传回归覆盖完整文本持久化与附件只消费一次，暂存边界回归覆盖客户端 / 会话隔离与分块重传；模型未声明时 web search 注入与图片消息均被 `capability_gate` 拒绝（`AppError::Provider`，Provider 零调用，错误含模型 id 与能力名）；同名模型在另一供应商的图像声明也必须拒绝；新增启动模型远端图像能力发现→实际请求携图→持久回复回归；CU-11 `vision_gate_withholds_computer_and_never_dispatches_for_text_models`（文本模型请求同时不含 computer / computer_native，臆造调用在 scheduler 前明确拒绝且 MockTool 计数为零；不等于真实 NativeHost / AX / RFB 探测）与 `vision_gate_keeps_computer_tool_for_vision_models`（视觉模型照常暴露）。 R-02 全链路：wiremock 真 AnthropicProvider 的流错误 message 含敏感文本时，返回错误、持久化 RunFailed 与投影均不含原文，只保留白名单 `type` 且类别可辨认（`provider_stream_error_is_persisted_without_upstream_message`）。
  - 2026-09-15 审查：`extension.rs` 覆盖多根目录的 bare / 引号精确图片引用（第一根路径越界不可回退掩盖）、超大稀疏图片、索引后路径被替换为越界 symlink / 非普通文件；`gui_host/events.rs` 覆盖 hosted 搜索 live / 历史两臂一致、完成 / 失败后追加来源与重复回放去重。Host 用 `protocol::projection::project_server_tool_event` 广播服务端工具展示事件。

**tests/（integration）**——GUI 协议连接测试已迁入 [gui-server](gui-server.md)，本包保留业务宿主集成测试：

| 文件 | 形态 | 覆盖点 |
| --- | --- | --- |
| `tests/timeline_projection_host.rs` | 默认跑 | 真实 `GuiHostAdapter::timeline()` 与 protocol 投影 golden（`paged_interleave.jsonl`）逐条对拍；limit=0 收敛最小窗口、游标跨未投影事件推进 |
| `tests/ui_fixture_projection.rs` | `--features ui-fixture` | R1 Wave B Phase C：devfixture 把 `fixtures/ui/seed.json` 种到隔离 tempdir 后，经真实装配的 `GuiHostAdapter` `snapshot()`/`timeline()` 断言 3 workspaces、7 sessions、四日期桶分布、pending approval 重建、completed 会话条目构成（user/assistant/tool/approval/run 全量对拍 seed turns）、alpha diff 4 文件含 ≥200 字符长行；断言值取自 seed.json |
| `tests/smoke.rs` | `live-smoke` feature + env 门控，默认不编译 | 真实 API 流式冒烟（AssistantTextDelta + RunCompleted）；`cargo test -p pawork-app --features live-smoke --test smoke -- --nocapture`，需 `PAWORK_SMOKE_BASE_URL/API_KEY/MODEL[/PROTOCOL]`，禁止打印 key |
| `examples/ui_fixture.rs` | `--features ui-fixture` dev-only example（非 test bin） | R1 Wave B UI fixture 工具（CLI 冻结）：`seed`（写隔离 root + manifest/ready marker）、`serve`（真实 GuiServer + 按首行前缀分派的 MockProvider；`drop_socket` 可重复触发）、`self-check`（握手+snapshot 校验+RunStart+Resume Replay，每轮先失效旧 `replay_complete`）、`snapshot-dump`（volatile 归一化 + seed 会话过滤）。数据集 `fixtures/ui/seed.json` 与确定性 PTY；验证链路：`seed → serve → self-check → snapshot-dump`。CU-13 模拟验收扩展：`fixture-model` 声明视觉/工具能力并经正式模型目录刷新；`PAWORK_UI_GUI_APPROVAL=1` 时 serve 把同一 `GuiApprovalHost` 装进 Core 走正式审批卡；`fixture:browser <http(s)-url>` 驱动 navigate/read/screenshot/password/file 拒绝/final read，`fixture:browser-ttl <handle>` 复用 read 回执句柄触发真实 TTL 拒绝；工具 ID 使用进程级命名空间 + 进程内计数，避免同一 session.db 重启 Host 后撞全库主键；首张截图与轨迹仅写隔离 root logs。CU-18 起 `register_simulated_target.request` 把模拟应用登记进当前唯一活动 GUI run 的真实 requested 集（不解析/启动/探测/绑定/授权），`dump_targets.request` 输出活动 run 与 registry 快照；CU-19 起 `fixture:observe-hang <http(s)-url>` 先正式 navigate，再自动两张真实 screenshot 后挂起，`observe_more.request` 继续补拍，取消释放 run（navigate 回执不计截图） |

AC-05：上述 `ui_fixture` 的共用 `fixture_core` 经 `open_control_plane(root/data)` 打开临时持久账本，供正式 GUI `task_usage` handler 查询；仍从 `from_parts` 和临时 SessionStore 装配，不读取用户认证或 Global 配置。种入调用记录只用作模拟验收，不表示真实供应商用量或扣费。

验证约定总览见 [../verification.md](../verification.md)；degrade tracing 断言一律使用 `testsupport::RecordingCapture`，禁止裸 `tracing::subscriber::set_default`。

OPT-2 审查回归（2026-09-06）：`auto_title_preserves_pending_approval_and_event_ledger` 验证命名不决议审批且事件账本不变（旧实现先红）；`auto_title_releases_core_and_respects_manual_rename_or_role_clear` 以暂停的 Provider 验证网络等待期间可取得 Core 写锁，手动改名/清除命名配置后旧结果不落盘、不广播。

ADR-058 定向回归：`remote_catalog_replaces_static_ids_and_validates_selection` 覆盖远端替换、元数据/显式窗口覆盖、合法空目录、失败回退与旧 ID 拒选；Go auth 回归覆盖公开目录不能验证、401/畸形响应保留旧凭证、错误/事件脱敏与 rate-limited 认证成功。Settings/mock fixtures 显式提供可选模型，空数组继续按真实空目录处理。

API-key 渠道静态 / 配置回退复用 `ApiKeyChannelConfig::transport_for`：官方表与家族回退只决定路由，未登记聊天 ID 默认 Chat Completions 并进入目录；仅 Messages-only 与 Qwen 非文本不进选择器。显式 transport 覆盖优先，目录 metadata 与实际路由一致。远端替换回归覆盖 503 下 Go Messages 模型拒选、未登记 Chat ID 可选，以及 Responses 路由标记。

UI-6b 扩展已有 key 端到端用例：添加第二个 key、持 Run 读锁选择不阻塞、选中删除拒绝、删除非选中账号保留连接状态、旧 minor 过滤字段、下一 Run 命中第二个 Bearer、ledger/DB 无明文。ADR-061：`auth_account_empty_name_generates_label_and_rename` 覆盖空名生成脱敏默认名、重命名别名与空重命名拒绝。

提交前复核扩展现有 `slow_upstream_queries_allow_writes_heartbeat_and_drop_on_disconnect`：对 ModelList 和账户额度查询分别模拟持读锁等待上游，同连接写命令等待写锁；释放上游后两条响应按各自 request_id 正确返回，等待期间心跳可用、断连取消未完成查询。旧 `FuturesUnordered` 实现先复现写命令超时，连接级 `JoinSet` 修复后通过。

任务消耗扩展现有 Gateway 回归：带小说 / 分部 / 章节的 Chat 元数据不送上游、call ID、全量汇总分页、token client 隔离、本地操作幂等与伪 Token 拒绝、图像 / 无 usage / 失败记录、断连部分用量、视频持久重开 / 跨客户端拒绝 / 并发轮询不重复统计。运行 `cargo test --offline --tests -p pawork-app --features ui-fixture`。

B20 定向回归：`run_start_accepts_next_turn_when_terminal_becomes_visible` 经正式 RunStart / RunCancel、MockProvider 和临时 SessionStore 验证收到取消终态即可发下一轮；`gui_event_bus_old_flush_does_not_clear_or_overtake_new_hold` 验证旧暂存先发布、新登记保留及新终态继续暂存。前者只替代外部 Provider，后者只证明总线并发边界。

R6 定向回归：`gui_host::events::tests::` 覆盖 `source_run_id` 注入、已有值保留及 Goal 实际 Run 区分；`explicit_resources_use_host_parts_not_marker_like_user_text` 覆盖 canonical parts 的完整 / 截断文件、已附加 / 省略图片与标记样用户正文排除。真实 Provider 与 Desktop 联合观察见 [R6 验证记录](../../plan/agent-harness-r6-desktop-evidence.md)。

## 8. 注意事项与已知限制

- **大输出脱敏范围**：R4 artifact 复用事件写前的结构化 JSON 键脱敏，普通 stdout/stderr 文本中的任意 Secret 字符串不会被识别；artifact 仍是明文内容寻址 blob。原命令在当前 Policy 下需要新审批时，`read_artifact` 明确拒绝，不把只读工具自身的放行当作原命令授权。

- **读法建议**：本仓最大库。改 GUI 行为从 `gui_host/mod.rs` 分发表入手；改 run 语义从 `services/run.rs` + `loop_ctx.rs`；改装配从 `app_core.rs::load_with` + `provider_assembly.rs`；改 Settings Data 形状从 `gui_host/handlers/settings/` + [protocol Settings 载荷](protocol.md)。
- **`CatalogOnlyProvider` 语义**：`load_for_catalog` 下 chat 请求必然失败（Authentication），这是有意 fail-closed，不是缺陷；判断入口是 `provider_pending()`。
- **protected 无本包 feature gate**：任务惯称"feature protected"指 storage 侧 feature，由本包 Cargo.toml 常开；`ProtectedBlobStore` 用 instance 级 `BlobScope`（`instance-reasoning`），是已接受偏差（非按 session 隔离）。
- **`orchestration_host` 是 S11 demo**：固定样例 provider/model id 与固定 session id，仅供 `pawork` demo 命令演示 spawn/cancel-tree/budget-gate，不是通用多 Agent API。
- **`AdapterProtocol::Responses`** 是 ChatGPT/xAI OAuth 通道装配用标记（Kimi Code OAuth 固定 ChatCompletions），不可经 `extra.provider_protocols` 配置（解析表只认 chat_completions/messages，未知值报错）。
- **terminal 审批粒度**：`terminal_create` 在 AskUser 模式 fail-closed 落 Deny（命令级交互审批待 wire ADR，见 ADR-041 D2）；`AskForDangerous` 对默认 shell 返回 constrained allow，NeverAsk/ReadOnly 依 D2 拒绝；会话内容不逐条审批。
- **tracing interest 缓存投毒**：与无 subscriber 测试共享 callsite 的断言测试会间歇丢事件（tracing-core 0.1.36 `Interest::never()` 缓存）；`RecordingCapture::install` 以双注册 Dispatch 治愈并钉住，窗口结束调 `dismiss()`。
- **testsupport 环境写**：`set_env`/`remove_env` 直接写进程环境（unsafe），相关测试串行意识自负。
- **Host/UI fixture 测试依赖 dev-features**：pawork-transport 只出现在 dev-dependency（`local` + `memory`），供测试与 `examples/ui_fixture.rs` 使用；连接运行时回归已归 gui-server。本包仅声明默认关闭的 `ui-fixture` feature，用于 opt-in 编译 devfixture / example / 对应集成测试；providers / storage 的 features 仍由本包 Cargo.toml 固定开启。
- **`mcp_test` 有副作用**：会真实建连并 ping 配置的 MCP server，untrusted workspace 下 stdio 直接报 PermissionDenied。
- **diff 回退路径是行级替换**：非 git 工作区的快照对比生成单 hunk 全量替换 diff（非最小编辑距离），二进制以 NUL 字节嗅探；`session_diff` 的改动集来自 checkpoint 服务，未 `open_checkpoints` 时返回空 diff 而非报错，git 判定只看首个 workspace root。
- **`AppCore` 字段全私有或 `pub(crate)`**：消费方只能走方法门面；`Debug` 输出经筛选（provider_id/model/协议/是否有 store 等），不含凭证本体。
- **内部测试装配件不可外用**：`testsupport` 的 `mock_core` / `ScriptedProvider` / `RecordingCapture` 均 `pub(crate)`；tests/ 集成测试改用 pawork-testkit 的 `MockProvider` / `MockScript`。

相关：产品能力总览 [../capabilities.md](../capabilities.md) · 跨包流程 [../flows.md](../flows.md) · 契约清单 [../contracts.md](../contracts.md) · Spec 索引 [../README.md](../README.md) · 任务状态 [AGENTS.md](../../../AGENTS.md)
