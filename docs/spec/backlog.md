# 产品候选与激活规格

> 基线日期：2026-09-01。这里汇总未进入活动线的产品候选和转正规则。产品规则见 [Settings Spec](settings.md)；工程约定见 [AGENTS.md](../../AGENTS.md)。本页不等于排期。

## 1. 候选转正闸门

候选只有同时满足以下条件才进入下一产品线：

1. 用户选择真实目标用户、场景和成功指标，并明确版本/阶段编号；
2. 在本文件登记状态、前置、写入集、复活资产和停止条件；
3. 任务书写清需求/非目标、用户流程、现状证据、契约/迁移、安全/Secret/Policy、GUI/a11y、验证与人工证据；
4. 改冻结契约或架构红线时先起草 ADR，Accepted 后才能实施；
5. 先证明消费面，再复活 `v2-final` 资产；禁止把归档代码整包复制回主干库存；
6. 发布类候选必须先解决 License，并单独定义三平台/供应链/安装/回滚门禁。

小功能直接以任务书承载，只有跨任务共享且内容足够大时才使用 [Feature Spec 模板](feature-template.md)。不会用 P20 或批量空任务书预占未来进度。

## 2. 已确认：多账户与缓存功能族

用户已确认 G1–G6 的方向。G1 同 kind 多账户的 Settings 产品面与 G2 有权威来源后的额度切换已进入 UI-6；其余仍未排期完整产品面。G7/F6 明确维持不内建。

| ID | 功能 | 优先级 | 状态/激活要求 |
| --- | --- | --- | --- |
| G1 | 同 Provider 多账户池与订阅 plan 凭证 | P1 | Settings 同供应商多 OAuth / 多 API key 与账号切换已接线，边界见 [Settings Spec](settings.md)。account factory 与 `pawork accounts` CLI 完整产品面仍未排期。 |
| G2 | 额度窗口跟踪与预算 gate | P1 | Settings 有权威 QuotaSnapshot 后的额度切换已接线，边界见 [Settings Spec](settings.md)；无来源不画数字。完整预算 gate 仍未排期。 |
| G3 | 缓存感知的会话—账户亲和路由 | P1 | 已确认未排期；默认 sticky、新会话再平衡、分类错误 rebind。 |
| G4 | 子 Agent 声明式 provider/model/account 绑定 | P1 | 已确认未排期；需 RouteContext 与 budget gate 接线。 |
| G5 | canonical 输入缓存策略控制 | P1 | 已确认未排期；会扩展 canonical request/usage，必须 golden 先行。 |
| G6 | 账户/端点配置导入 | P2 | 已确认未排期；Secret 必须直接进入 auth backend，不经中间文件。 |
| G7 | 对外账户池网关 | P3 | 明确不内建；近期用 openai-compatible 上游连接外部网关。 |

设计与决议全文见 [design §3](../design.md#3-已确认扩展功能族g1g7) 和 [references 附录 C（决策 D1–D8）](../references.md#附录-c-决策记录-d1d8-与并入约定原-researchmulti-account-quota-plan-mergemd)。

## 3. 功能对照候选池（26 项）

下表是未排期候选索引；实际合计 **26 项：P1 4、P2 16、P3 6**。红线排除项见 [design §4](../design.md#4-架构红线排除项不实现)。

| ID | 候选 | 优先级 |
| --- | --- | --- |
| A1 | 自定义 slash 命令 / Prompt Templates | P1 |
| A2 | `pawork init` AGENTS.md 生成器 | P1 |
| A3 | Turn 级 undo/redo | P2 |
| A4 | 写后自动格式化 | P2 |
| B1 | webfetch + websearch 内置工具 | P1 |
| B2 | question 结构化问答工具 | P2 |
| B3 | todowrite 轻量任务清单工具 | P2 |
| B4 | 工作区外 References | P2 |
| B6 | 图片生成工具 | P3 |
| B7 | Pawork 作为 MCP Server | P2 |
| B8 | Code Mode / 单轮组合多步工具 | P2 |
| C1 | 能力包打包与 git 分发 | P2 |
| C2 | 用户级 memories | P2 |
| C3 | Connector directory | P2 |
| C4 | LSP 自动安装矩阵 + diagnostics | P3 |
| D1 | 第一方 IDE 扩展 | P1 |
| D2 | GitHub/GitLab CI bot | P2 |
| D3 | 会话公开分享 | P2 |
| D4 | Web UI 浏览器客户端 | P2 |
| D5 | 自更新与多渠道安装器 | P2 |
| D6 | Cloud 执行环境 | P3 |
| D7 | Slack/Linear 等 chat 平台集成 | P3 |
| D8 | 更多订阅 plan 登录 | P2 |
| E1 | Enterprise SSO + 组织配置 | P3 |
| E2 | Bedrock/Vertex 模型源 | P2 |
| F1 | 版本自检 + 可选遥测 + 离线模式 | P3 |

多模态与持续目标的剩余验收见 [ROADMAP](../ROADMAP.md)。Provider 托管搜索不属于 B1 的 Agent 内置 webfetch / websearch 候选。

## 4. 其它产品候选/归档复活面

| ID | 候选 | 当前状态 | 激活条件 |
| --- | --- | --- | --- |
| BK-REMOTE-01 | 远程 GUI transport | 归档/候选 | 主干不保留远程 trait / `Remote` 端点；按当时 API 版本重评 TLS、认证、授权与远程威胁模型后重新设计接口。 |
| BK-WORK-01 | 旧 teams / goal / automation / monitor 框架 | V2 reducer 已归档；无构造点的 `AppEvent::TeamEvent` wire 镜像已于 2026-10-13 删除（B23）；现行有预算 Goal 单独实现于 app | 旧框架仍需独立激活，不把新 Goal 当作整套框架复活；teams 复活时重新定型 wire 事件并先改 golden。 |
| BK-GIT-01 | GUI Branch/Stash/Conflict/History/Commit | 归档/候选 | 产品定义 + host protocol + Policy；不得让 Desktop 直连 Git。 |
| BK-GIT-02 | Desktop stage/unstage/hunk | 候选 | 新增双向 wire、审批/回滚语义和 Accepted ADR；当前 Changes 保持只读。B12（2026-10-08）已归档无消费者的 StageService / HunkStageService；冻结 git_stage 仍三通道不可用，不是实现。当前布局从提交 44a8848ed21caeb02fa6318332f4f882df951e3e 的 `crates/git/src/` 取回。tag `v2-final` 只有旧路径 `vcs/git/src/`，不作为当前布局恢复点，不把归档源码拷回主干。 |
| BK-MCP-01 | MCP HTTP OAuth 登录 | 归档（B13，2026-10-08） | 生产接入前必须另立任务：宿主登录流程、callback 与 state 关联、token 只进独立 `mcp-auth.json` 的 `pawork.mcp.*`（不得写入 Provider 的 `pawork.<provider>.oauth`）、刷新轮换、transport 重建、失效与失败关闭。不新增冻结 wire 之前不能宣称已接线。当前布局从 `3c235c91a07ad348dd68c4dc18c01f4290bb9b2f` 的 `crates/mcp/src/oauth.rs` 取回。tag `v2-final` 的 `extensions/mcp/src/oauth.rs` blob 不同，不作为当前布局恢复点，不把归档源码拷回主干。 |
| BK-EXT-01 | WASM 插件/市场/Hooks/LSP 生态 | 候选 | 只允许纯 Rust/WASM 路线；不引入 Node/Bun/JS Runtime。 |
| BK-EGRESS-01 | egress broker + 域名白名单 | 候选 | 另立 ADR/任务，代理与 Sandbox 两层 enforcement；当前网络 allow-hosts 不存在。 |
| BK-ART-01 | GUI ArtifactStreaming | 候选 | registry/实现/授权/背压/恢复同时落地后才宣告 capability。 |
| BK-TERM-01 | 终端命令级交互审批 | ADR 候选 | 泛化审批事件/命令关联并补 Desktop 渲染；当前 AskUser 对 terminal_create 为 Deny。 |
| BK-AT-01 | Composer `@` 模糊补全 | 路径候选已实现；全仓模糊搜索仍候选 | 已复用 GUI API 1.19 `workspace_files` 按目录查询并在 Desktop 本地过滤，支持目录下钻、精确文件引用及键盘 / 指针 / AX；全仓 file-index 模糊搜索未实现，需另立受控 index query。 |
| BK-RES-01 | Resources 已加载规则分区 | 已实现（R6，2026-10-30） | 复用现有 Run Diagnostic 按实际 Run 展示注入规则 / 资源与显式附件，不新增 Host query；未加载历史不臆造为空。 |
| BK-RESP-01 | 1080–1279 窄窗自适应 | 已接受延期 | TaskRail 240px/Inspector 默认折叠需单独 UI 任务和截图验收。 |
| BK-RELEASE-01 | 发布、全量门禁、三平台矩阵 | 未授权 | License 确定 + 用户明确授权后另立任务。 |

**库激活前置与条件性技术项**：

| ID | 事项 | 触发条件 |
| --- | --- | --- |
| O-03 | control-plane usage 在同步 SQLite 锁内全量取行再聚合 | 先用代表性长账本测量，证明瓶颈再把等价聚合下推 SQL；保留幂等和金额精度 |
| O-04 | Desktop 主会话/子代理分页收集逻辑相似 | 只有同批修改两条路径且减少重复时才抽取共享纯页面收集；UI 身份与过期回执判断保持分开 |
| O-06 | TaskGraph 前向引用可绕过跨租户依赖检查（先登记依赖尚不存在的任务，再登记他租户同名任务） | 接入 Host DAG 前补反向依赖校验，用两种登记顺序验证同一拒绝结果；当前未装配，不计入产品故障。B11（2026-10-08）只把 `with_task_graph` / `retry_task` 收到测试构建，未补该校验，不激活 Host DAG |
| O-07 | Git merge 用合并时父仓 HEAD 作基准，读取失败还回退当前文件 | 激活 patch merge 前保存真实 fork commit，读取失败明确报错并覆盖父侧并发修改；未激活前不宣传为生产自动合并。B11（2026-10-08）只把 `with_patch_merger` / `propose_patch` / `approve_patch` 收到测试构建，未改基准回退，不激活合并 |
| O-08 | Task reducer 迟到/重复 Started 可把完成态改回 Running | 仅在支持增量/容错重放时明确拒绝或幂等语义；不屏蔽合法新生命周期 |

实例 ID 的跨宿主唯一性、远程 transport 的 unpublish/revoke 分工同为条件项：分别在共享同库多宿主、恢复远程传输时复核，不计入当前产品故障数。

## 5. 架构排除项

以下不进入路线图：

- 交互式全屏 TUI；Pawork 采用 CLI 交互 + GPUI Desktop。
- Node/Bun/V8/嵌入式 JS/TS 插件运行时及 hot reload。
- npm 生态作为 Pawork SDK/插件的必需运行时或传输层。
- 当前阶段内建对外账户池网关（G7/F6）；可连接兼容的外部网关。

若要推翻排除项，必须先处理纯 Rust/无 TUI 等架构红线并由用户通过 ADR；普通 Feature Spec 无权覆盖。

## 6. 候选范围

G1/G2 的 Settings 产品面见 [Settings Spec](settings.md)。下列候选仍需独立立项：

1. **本机多账户与成本效率**：G3–G6，以及 G1/G2 超出 UI-6 的部分（account factory、`pawork accounts` CLI、完整预算 gate）；
2. **Desktop 完整编码工作台**：Git 写入、全仓 file-index 模糊搜索等；`@` 路径候选与 Resources 按 Run 展示已加载规则 / 资源已落地，剩余范围仍需独立立项；
3. **分发与集成**：IDE/CI/Web/安装发布等 D 类候选。

如用户选择其中一类，按 §1 闸门创建独立 Feature Spec/任务切片，明确不做项、成功指标与证据预算。发布继续维持 BK-RELEASE-01 未授权状态。

## 7. 活动任务

当前任务与验收状态见 [ROADMAP](../ROADMAP.md)，本页只管理候选和激活条件。MOCK-0b 仍为未获批候选，已有回归资产保留。

## 8. 条件性工程项

下表只登记按触发条件处理的工程项；B 级 API 与产品取舍已于 2026-10-13 全部裁决收口。

| ID | 项 | 说明 | 触发条件 |
| --- | --- | --- | --- |
| RV-2026-10-A | engine 测试骨架 LoopContext 转发收敛 | `crates/engine/src/tool_loop/tests.rs` 多个包装 Context 手工转发 `execute_tools` / `next_message_id` / `next_request_id`，与 ScriptedProvider 近重复；收益中等，不动行为 | 下次改 engine 测试骨架时顺势收敛，不单独立项 |
| RV-2026-10-C | Control-plane 持久租约恢复装配 | B3 保留 `LeaseProjection` / `restore` / TTL / durable-first 库能力及回归；App 当前只有内存池 + 空投影，persistent 装配持久化 usage / audit，未保证跨进程准入 | 出现真实持久 / 跨进程租约消费者后，先明确 Host / Run 所有权、存活判定与失效回收规则，提供持久投影，再接启动恢复与周期回收并验证投影失败和重启；未过 TTL 的 Acquired 不能一律当孤儿回收，恢复语义见 [control-plane Spec](crates/control-plane.md) |

RV-2026-10-B 的原触发条件是「用户对 B 级清单裁决后处理」。该条件已由 B8（2026-10-08）触发并关闭，不再留在上表等待下一次授权。裁决是保留 `crates/workspace/src/import/mcp.rs` 的 `MCP_SECRET_SERVICE_PREFIX` 副本：不让 workspace 依赖 auth，不新建常量包，不把前缀下沉到 domain。auth locator 仍是运行时命名权威；副本只构造导入计划的 service 字符串，须与 `pawork.mcp.`（含末尾点）同批保持字节相同。这次没有物理去重。
