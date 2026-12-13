//! Pawork CLI：七运行模式 + 运维子命令。
//!
//! `--json`（`chat --prompt` / `run`）：stdout 只打 `HeadlessResponse` JSONL
//!（`type=event|response|error`），无 hello。文本与日志走 stderr。
//! `--json` 或非 TTY 下审批 fail-closed（一律拒绝）。

macro_rules! print {
    ($($arg:tt)*) => {{
        $crate::output::print_stdout(format_args!($($arg)*));
    }};
}

macro_rules! println {
    () => {{
        $crate::output::println_stdout(format_args!(""));
    }};
    ($($arg:tt)*) => {{
        $crate::output::println_stdout(format_args!($($arg)*));
    }};
}

mod acp;
mod adapter;
mod agents;
mod approval;
mod auth;
mod chat;
mod chat_host;
mod error;
mod gateway;
mod gui;
mod headless;
mod import;
mod mcp;
mod ops;
mod output;
mod plan;
mod render;
mod service;
mod sessions;
mod tasks;
mod usage;
mod vcs;

use std::io::IsTerminal;
use std::process::ExitCode;
use std::sync::Arc;

use clap::{Parser, Subcommand};
use pawork_app::{
    consume_data_dir_outcome, default_data_dir_outcome, normalize_instance, parse_approval_mode,
    AppCore, AppError, AppLoadOptions, ApprovalPromptHost, DenyAllApprovals, GuiApprovalHost,
};
use thiserror::Error;

use crate::approval::InteractiveApprovals;

pub use error::format_provider_error;

#[derive(Debug, Error)]
pub enum CliError {
    #[error(transparent)]
    App(#[from] AppError),
    #[error("{0}")]
    Turn(String),
    #[error("{0}")]
    Usage(String),
    #[error("已取消")]
    Cancelled,
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

#[derive(Parser, Debug)]
#[command(name = "pawork", version, about = "Pawork — 可对话 CLI（会话可落盘）")]
pub struct Cli {
    /// 覆盖 config 中的 default_provider（配置里的 provider id）
    #[arg(long, short = 'p', global = true)]
    pub provider: Option<String>,
    /// 覆盖 config 中的 default_model（上游 model id）
    #[arg(long, short = 'm', global = true)]
    pub model: Option<String>,
    /// 隔离实例名（数据目录子路径；默认 `default`）
    #[arg(long, global = true, default_value = "default")]
    pub instance: String,
    /// 机器可读输出。chat/run：stdout 为 HeadlessResponse JSONL（无 hello）。
    #[arg(long, global = true)]
    pub json: bool,
    /// 审批强度。默认 `read-only`（沿用 V1：不改模式就不会写入）。
    #[arg(
        long,
        global = true,
        value_name = "MODE",
        help = "always-ask|ask-for-writes|ask-for-dangerous|never-ask|read-only"
    )]
    pub approval_mode: Option<String>,
    /// 显式信任本进程打开的 workspace；只覆盖本次运行，不写配置文件。
    #[arg(long, global = true)]
    pub trust_workspaces: bool,
    /// 本次进程的 computer_native 表面。host 是本机后台（默认）；
    /// isolated 选用容器内 Firefox GuestSurface；wayland 选用 CU-26 专用
    /// Wayland guest seat。只覆盖本次运行，不写配置。
    #[arg(long, global = true, value_name = "MODE", default_value = "host")]
    pub computer_native: String,
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand, Debug)]
pub enum Command {
    /// 本机可复用的 OpenAI 兼容模型 API。
    Gateway {
        #[command(subcommand)]
        command: GatewayCommand,
    },
    /// 流式多轮对话
    Chat {
        /// 单次提问后退出（非 REPL）
        #[arg(long)]
        prompt: Option<String>,
        /// 续聊：完整 session id、唯一前缀，或 `latest`
        #[arg(long)]
        resume: Option<String>,
        /// 续聊时切换到指定 branch（需 `--resume`）
        #[arg(long)]
        branch: Option<String>,
        /// 本地图片（png / jpeg / gif / webp，每个不超过 8 MiB）。可重复。
        /// 只作用于本次 `--prompt`；REPL 与 `--json` 不接受。
        #[arg(long = "image", value_name = "PATH")]
        images: Vec<String>,
        /// 远程视频的 HTTP(S) URL。可重复，与 `--image` 合计最多 4 项。
        /// 只作用于本次 `--prompt`；REPL 与 `--json` 不接受。
        #[arg(long = "video-url", value_name = "URL")]
        video_urls: Vec<String>,
        /// 显式借用已有 GUI Host（pawork gui serve）运行本轮；缺省仍走本
        /// 进程 Executor Core。--gui-host=<SOCKET> 覆盖默认 socket 路径。
        #[arg(
            long = "gui-host",
            value_name = "SOCKET",
            num_args = 0..=1,
            require_equals = true
        )]
        gui_host: Option<Option<std::path::PathBuf>>,
    },
    /// 列出 / 查看已落盘会话
    Sessions {
        #[command(subcommand)]
        command: SessionsCommand,
    },
    /// 非交互单次任务（`--json` 输出 HeadlessResponse JSONL）
    Run {
        /// 用户提示（位置参数）
        prompt: String,
        /// 本地图片（png / jpeg / gif / webp，每个不超过 8 MiB）。可重复。
        /// `--json` 不接受。
        #[arg(long = "image", value_name = "PATH")]
        images: Vec<String>,
        /// 远程视频的 HTTP(S) URL。可重复，与 `--image` 合计最多 4 项。
        /// `--json` 不接受。
        #[arg(long = "video-url", value_name = "URL")]
        video_urls: Vec<String>,
        /// 显式借用已有 GUI Host（pawork gui serve）运行本轮；缺省仍走本
        /// 进程 Executor Core。--gui-host=<SOCKET> 覆盖默认 socket 路径。
        #[arg(
            long = "gui-host",
            value_name = "SOCKET",
            num_args = 0..=1,
            require_equals = true
        )]
        gui_host: Option<Option<std::path::PathBuf>>,
    },
    /// 列出当前 provider 的模型目录
    Models {
        /// 按用途过滤（ADR-064）：text / image_input / image_output /
        /// video_input / web_search，可重复取交集。
        #[arg(long = "purpose", value_name = "PURPOSE")]
        purposes: Vec<String>,
    },
    /// 凭证管理（auth 文件为主，env 为显式 fallback）
    Auth {
        #[command(subcommand)]
        command: AuthCommand,
    },
    /// GUI 服务（S7 最小切片：本机单客户端）
    Gui {
        #[command(subcommand)]
        command: GuiCommand,
    },
    /// 会话累计改动（结构化 hunk；可分页）
    Diff {
        /// 完整 session id、唯一前缀，或 `latest`
        #[arg(long)]
        session: Option<String>,
        /// 从 1 起的文件页（每页 10 个文件）
        #[arg(long)]
        page: Option<usize>,
    },
    /// 回滚到写前 checkpoint（Blob 还原，不用 `git reset --hard`）
    Rollback {
        /// `{run_id}` 或 `{run_id}/{tool_call_id}`；省略则列出并询问
        checkpoint: Option<String>,
        /// 完整 session id、唯一前缀，或 `latest`
        #[arg(long)]
        session: Option<String>,
        /// 跳过确认；无 id 时回滚最近一个 run
        #[arg(long)]
        yes: bool,
    },
    /// MCP server 列表 / 连通性
    Mcp {
        #[command(subcommand)]
        command: McpCommand,
    },
    /// 从本机 Claude / Codex / Grok / Cursor / Pi 配置导入（只读源文件）
    Import {
        /// claude|codex|grok|cursor|pi
        tool: String,
        /// 跳过确认并写入 `.pawork/`
        #[arg(long)]
        yes: bool,
        /// 只预览，不写入
        #[arg(long)]
        dry_run: bool,
    },
    /// Headless JSONL（SDK / 编程驱动；必须 `--json-stdio`）
    Headless {
        /// stdout 只写 JSONL 协议帧（含 hello 握手）
        #[arg(long)]
        json_stdio: bool,
    },
    /// ACP 编辑器通道
    Acp {
        #[command(subcommand)]
        command: AcpCommand,
    },
    /// 系统服务（默认 dry-run，`--apply` 才改系统）
    Service {
        #[command(subcommand)]
        command: ServiceCommand,
    },
    /// 本机 gui serve 状态
    Status,
    /// 订阅本机 gui serve 事件直到 Ctrl-C
    Watch,
    /// 向本机 gui serve 发 SIGTERM
    Shutdown,
    /// 本机装配自检（含握手探测）
    Doctor,
    /// 用量与本地配额（LocalLedger）
    Usage {
        /// 完整 session id、唯一前缀，或 `latest`
        #[arg(long)]
        session: Option<String>,
    },
    /// 后台任务
    Tasks {
        #[command(subcommand)]
        command: TasksCommand,
    },
    /// Plan 审批
    Plan {
        #[command(subcommand)]
        command: PlanCommand,
    },
    /// 多 Agent 编排
    Agents {
        #[command(subcommand)]
        command: AgentsCommand,
    },
}

#[derive(Subcommand, Debug)]
pub enum TasksCommand {
    List,
    Status {
        task: String,
    },
    Cancel {
        task: String,
    },
    Register {
        #[arg(long)]
        kind: Option<String>,
    },
}

#[derive(Subcommand, Debug)]
pub enum PlanCommand {
    Show {
        #[arg(long)]
        session: Option<String>,
    },
    Create {
        #[arg(long)]
        session: Option<String>,
        #[arg(long)]
        title: String,
        #[arg(long = "step", required = true)]
        step: Vec<String>,
    },
    Replace {
        #[arg(long)]
        session: Option<String>,
        #[arg(long)]
        title: String,
        #[arg(long = "step", required = true)]
        step: Vec<String>,
    },
    Submit {
        #[arg(long)]
        session: Option<String>,
    },
    Approve {
        #[arg(long)]
        session: Option<String>,
    },
    Reject {
        #[arg(long)]
        session: Option<String>,
        #[arg(long)]
        reason: String,
    },
}

#[derive(Subcommand, Debug)]
pub enum AgentsCommand {
    Demo {
        #[arg(long)]
        cancel: bool,
        #[arg(long)]
        budget_tokens: Option<u64>,
    },
}

#[derive(Subcommand, Debug)]
pub enum SessionsCommand {
    /// 按更新时间列出未归档会话
    List,
    /// 显示会话元数据与投影消息
    Show { session: String },
    /// 导出 Pawork session（export v3 JSON）
    Export {
        /// 完整 session id、唯一前缀，或 `latest`
        #[arg(long)]
        session: Option<String>,
        /// 输出路径；默认 `{session_id}.export.json`
        #[arg(long)]
        out: Option<std::path::PathBuf>,
    },
    /// 导入 session（export v3 / compat / pi）
    Import {
        /// 单文件路径;省略时须提供 --from
        path: Option<std::path::PathBuf>,
        /// export|compat|pi
        #[arg(long)]
        format: Option<String>,
        /// compat 来源：claude|codex|grok|cursor
        #[arg(long)]
        source: Option<String>,
        /// 从本机会话目录批量导入:claude|codex(与 <path> 互斥)
        #[arg(
            long,
            value_name = "claude|codex",
            conflicts_with_all = ["path", "format", "source"]
        )]
        from: Option<String>,
    },
    /// 从历史事件处分叉出新 branch
    Fork {
        /// 完整 session id、唯一前缀，或 `latest`
        #[arg(long)]
        session: Option<String>,
        /// 父事件 id
        event: String,
        /// 不切换到新 branch（默认会 switch，与 Host SessionFork 一致）
        #[arg(long)]
        no_switch: bool,
    },
}

#[derive(Subcommand, Debug, Clone)]
pub enum AcpCommand {
    /// ACP JSON-RPC stdio
    Serve,
}

#[derive(Subcommand, Debug, Clone)]
pub enum ServiceCommand {
    /// 生成（或写入）开机常驻定义
    Install {
        /// 真正改系统；默认只打印 plan
        #[arg(long)]
        apply: bool,
    },
    /// 启动已安装的服务
    Start {
        #[arg(long)]
        apply: bool,
    },
    /// 停止已安装的服务
    Stop {
        #[arg(long)]
        apply: bool,
    },
}

#[derive(Subcommand, Debug)]
pub enum McpCommand {
    /// 列出已配置 MCP server 与已发现工具
    List,
    /// ping / list_tools 探测一个或全部已配置 server
    Test { name: Option<String> },
}

#[derive(Subcommand, Debug)]
pub enum AuthCommand {
    /// 各通道凭证状态（只显示掩码与来源）
    List,
    /// 从 stdin 读入 API key 并写入 auth 文件 default 条目
    SetKey { provider: String },
    /// OAuth 登录（PKCE 回调或 Device Flow，等待 5 分钟）
    Login { provider: String },
    /// 删除 auth 文件 default 条目（不影响 env fallback）
    Logout { provider: String },
}

#[derive(Subcommand, Debug)]
pub enum GatewayCommand {
    /// 只在 127.0.0.1 上提供服务。
    Serve {
        #[arg(long, default_value_t = 17432)]
        port: u16,
    },
    /// 按客户端签发、列出或撤销网关凭证。
    Token {
        #[command(subcommand)]
        command: GatewayTokenCommand,
    },
    /// 查看本机网关是否在运行。
    Status,
    /// 停止正在运行的本机网关。
    Shutdown,
}
#[derive(Subcommand, Debug)]
pub enum GatewayTokenCommand {
    /// 签发客户端凭证；明文只显示一次。
    Issue {
        /// 客户端名称。
        #[arg(long)]
        client: String,
    },
    /// 列出已签发凭证（不含明文）。
    List,
    /// 按 id 撤销一张凭证。
    Revoke {
        /// 凭证 id。
        id: String,
    },
}

#[derive(Subcommand, Debug)]
pub enum GuiCommand {
    /// 启动本机 GUI 服务（单客户端，Unix socket / Named pipe）。
    Serve {
        /// 覆盖默认 socket 路径（默认在 Pawork 数据目录下）。
        #[arg(long)]
        socket: Option<std::path::PathBuf>,
    },
}

pub async fn run() -> ExitCode {
    match run_inner().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("{err}");
            ExitCode::FAILURE
        }
    }
}

async fn run_inner() -> Result<(), CliError> {
    let cli = Cli::parse();
    let instance = normalize_instance(&cli.instance)
        .map_err(CliError::Usage)?
        .to_string();
    match &cli.command {
        Command::Service { command } => {
            return service::run_service(command.clone(), &instance, cli.json);
        }
        Command::Status => return ops::run_status(&instance, cli.json).await,
        Command::Doctor => return ops::run_doctor(&instance, cli.json).await,
        Command::Watch => return ops::run_watch(&instance, cli.json).await,
        Command::Shutdown => return ops::run_shutdown(&instance, cli.json).await,
        _ => {}
    }

    // CU-10 #5：显式 --gui-host 借用已有 GUI Host——本进程不加载 Executor
    // Core、不启动 GuiServer；socket/token 缺失按无 Host 失败关闭，不回退本地执行。
    let gui_host_socket = match &cli.command {
        Command::Chat { gui_host, .. } | Command::Run { gui_host, .. } => gui_host.clone(),
        _ => None,
    };
    if gui_host_socket.is_some() {
        let data_dir = consume_data_dir_outcome(default_data_dir_outcome());
        return chat_host::run_on_gui_host(&cli, &instance, &data_dir).await;
    }

    if let Command::Gateway { command } = &cli.command {
        let data_dir = consume_data_dir_outcome(default_data_dir_outcome());
        let directory = pawork_app::instance_dir(&data_dir, &instance);
        if gateway::manage(command, &directory, cli.json)? {
            return Ok(());
        }
    }
    let mut options = AppLoadOptions::from_cli(cli.provider, cli.model);
    let gui_data_dir = matches!(
        &cli.command,
        Command::Gui { .. } | Command::Tasks { .. } | Command::Gateway { .. }
    )
    .then(|| consume_data_dir_outcome(default_data_dir_outcome()));
    options.data_dir = gui_data_dir.clone();
    options.instance = instance.clone();
    // R-04/R-24：实例角色决定所有权与启动清扫资格——执行型命令登记活跃
    // 并在确认无其他活跃宿主时清扫；GUI Host 额外独占 gui.lock；其余
    // （sessions/models/usage/tasks 等旁路查询）Catalog 不清扫活跃 run。
    options.instance_role = match &cli.command {
        Command::Gui { .. } => pawork_app::InstanceRole::GuiHost,
        Command::Gateway { .. } => pawork_app::InstanceRole::Gateway,
        Command::Chat { .. }
        | Command::Run { .. }
        | Command::Headless { .. }
        | Command::Acp { .. }
        | Command::Agents { .. } => pawork_app::InstanceRole::Executor,
        _ => pawork_app::InstanceRole::Catalog,
    };
    options.approval_mode = match cli.approval_mode.as_deref() {
        Some(value) => Some(parse_approval_mode(value).map_err(CliError::Usage)?),
        None => None,
    };
    options.trust_workspaces = cli.trust_workspaces.then_some(true);
    options.computer_native = parse_computer_native(&cli.computer_native)?;
    options.approval_host = Some(approval_host(cli.json));
    if matches!(
        &cli.command,
        Command::Gui { .. } | Command::Headless { .. } | Command::Acp { .. }
    ) {
        options.approval_host = Some(Arc::new(GuiApprovalHost::new()));
    }
    // 目录 / 凭证 / 协议入口允许默认 provider 缺凭证（目录兜底装配）。
    let tolerant = matches!(
        &cli.command,
        Command::Models { .. }
            | Command::Sessions { .. }
            | Command::Auth { .. }
            | Command::Diff { .. }
            | Command::Rollback { .. }
            | Command::Mcp { .. }
            | Command::Import { .. }
            | Command::Headless { .. }
            | Command::Acp { .. }
            | Command::Gui { .. }
            | Command::Gateway { .. }
            | Command::Usage { .. }
            | Command::Tasks { .. }
            | Command::Plan { .. }
            | Command::Agents { .. }
    );
    let mut core = if tolerant {
        AppCore::load_for_catalog(options).await?
    } else {
        AppCore::load(options).await?
    };
    match cli.command {
        Command::Gateway {
            command: GatewayCommand::Serve { port },
        } => {
            return gateway::serve(
                core,
                pawork_app::instance_dir(gui_data_dir.expect("gateway data dir"), &instance),
                port,
            )
            .await;
        }
        Command::Gui { command } => {
            return gui::run_gui(
                core,
                command,
                &instance,
                gui_data_dir.expect("GUI command resolves its data directory before Core load"),
            )
            .await;
        }
        Command::Headless { json_stdio } => return headless::run_headless(core, json_stdio).await,
        Command::Acp {
            command: AcpCommand::Serve,
        } => return acp::run_acp_serve(core).await,
        Command::Chat {
            prompt,
            resume,
            branch,
            images,
            video_urls,
            ..
        } if cli.json => {
            if !images.is_empty() || !video_urls.is_empty() {
                return Err(CliError::Usage(
                    "--image / --video-url 不能与 --json 一起使用（JSONL 路径只发送文本）".into(),
                ));
            }
            return chat::run_json(core, prompt, resume, branch).await;
        }
        Command::Run {
            prompt,
            images,
            video_urls,
            ..
        } if cli.json => {
            if !images.is_empty() || !video_urls.is_empty() {
                return Err(CliError::Usage(
                    "--image / --video-url 不能与 --json 一起使用（JSONL 路径只发送文本）".into(),
                ));
            }
            return chat::run_json(core, Some(prompt), None, None).await;
        }
        command => {
            let result = match command {
                Command::Chat {
                    prompt,
                    resume,
                    branch,
                    images,
                    video_urls,
                    ..
                } => chat::run_chat(&mut core, prompt, resume, branch, images, video_urls).await,
                Command::Sessions { command } => {
                    sessions::run_sessions(&core, command, cli.json).await
                }
                Command::Run {
                    prompt,
                    images,
                    video_urls,
                    ..
                } => chat::run_once(&core, &prompt, images, video_urls).await,
                Command::Models { purposes } => run_models(&core, cli.json, &purposes).await,
                Command::Auth { command } => auth::run_auth(&core, command, cli.json).await,
                Command::Diff { session, page } => {
                    vcs::run_diff(&core, session, page, cli.json).await
                }
                Command::Rollback {
                    checkpoint,
                    session,
                    yes,
                } => vcs::run_rollback(&core, checkpoint, session, yes, cli.json).await,
                Command::Mcp { command } => mcp::run_mcp(&mut core, command, cli.json).await,
                Command::Import { tool, yes, dry_run } => {
                    import::run_import(&core, tool, yes, dry_run, cli.json).await
                }
                Command::Usage { session } => usage::run_usage(&core, session, cli.json).await,
                Command::Tasks { command } => {
                    tasks::run_tasks(
                        &core,
                        command,
                        cli.json,
                        gui_data_dir.as_deref().expect("tasks data dir"),
                        &instance,
                    )
                    .await
                }
                Command::Plan { command } => plan::run_plan(&core, command, cli.json).await,
                Command::Agents { command } => match command {
                    AgentsCommand::Demo {
                        cancel,
                        budget_tokens,
                    } => agents::run_agents_demo(&core, cancel, budget_tokens, cli.json).await,
                },
                Command::Gui { .. }
                | Command::Gateway { .. }
                | Command::Headless { .. }
                | Command::Acp { .. }
                | Command::Service { .. }
                | Command::Status
                | Command::Watch
                | Command::Shutdown
                | Command::Doctor => unreachable!("handled before core dispatch"),
            };
            let shutdown = core.shutdown().await;
            result?;
            shutdown?;
            Ok(())
        }
    }
}

async fn run_models(core: &AppCore, json: bool, purposes: &[String]) -> Result<(), CliError> {
    // ADR-064：--purpose 走 canonical ModelPurpose 词汇，未知值 fail-closed。
    let mut parsed_purposes = Vec::new();
    for purpose in purposes {
        let value = pawork_domain::ModelPurpose::from_wire_name(purpose).ok_or_else(|| {
            CliError::Usage(format!(
                "unknown --purpose {purpose}; expected one of text / image_input / image_output / video_input / web_search"
            ))
        })?;
        if !parsed_purposes.contains(&value) {
            parsed_purposes.push(value);
        }
    }
    let mut catalog = core.models_overview().await;
    catalog.retain(|entry| {
        parsed_purposes.iter().all(|purpose| {
            pawork_models::capabilities_support_purpose(&entry.capabilities, *purpose)
        })
    });
    catalog.sort_by(|a, b| {
        a.provider
            .as_str()
            .cmp(b.provider.as_str())
            .then_with(|| a.id.as_str().cmp(b.id.as_str()))
    });
    let current_provider = core.provider_id().as_str().to_string();
    let providers: Vec<String> = catalog
        .iter()
        .map(|entry| entry.provider.as_str().to_string())
        .collect::<Vec<_>>()
        .windows(2)
        .filter(|pair| pair[0] != pair[1])
        .map(|pair| pair[0].clone())
        .chain(catalog.last().map(|e| e.provider.as_str().to_string()))
        .collect();
    if json {
        // unstable：沿 S1 约定，models 数组随 registry 目录演进为对象形状。
        let models: Vec<serde_json::Value> = catalog
            .iter()
            .map(|entry| {
                serde_json::json!({
                    "id": entry.id.as_str(),
                    "provider": entry.provider.as_str(),
                    "display_name": entry.display_name.as_str(),
                    "context_window_tokens": entry.context_window_tokens,
                    "max_output_tokens": entry.max_output_tokens,
                    "capabilities": {
                        "text": entry.capabilities.text,
                        "image_input": entry.capabilities.image_input,
                        "image_output": entry.capabilities.image_output,
                        "video_input": entry.capabilities.video_input,
                        "web_search": entry
                            .capabilities
                            .hosted_tool_tags
                            .contains(&pawork_domain::ToolCapabilityTag::WebSearch),
                    },
                    "pricing": &entry.pricing,
                })
            })
            .collect();
        println!(
            "{}",
            serde_json::json!({
                "current_provider": current_provider,
                "providers": providers,
                "models": models,
            })
        );
    } else {
        // 八通道按通道表顺序展示（无静态条目的通道标注说明），config 自定义
        // provider 追加在后面，保证聚合视图覆盖全部首发通道。
        let mut ordered: Vec<String> = pawork_app::FIRST_PARTY_CHANNELS
            .iter()
            .map(|channel| channel.id.to_string())
            .collect();
        for provider in &providers {
            if !ordered.contains(provider) {
                ordered.push(provider.clone());
            }
        }
        for provider in &ordered {
            let marker = if *provider == current_provider {
                "  (current)"
            } else {
                ""
            };
            println!("provider: {provider}{marker}");
            let entries: Vec<_> = catalog
                .iter()
                .filter(|e| e.provider.as_str() == provider)
                .collect();
            if entries.is_empty() {
                if parsed_purposes.is_empty() {
                    println!("  (no static models; login/set-key 后运行期探测)");
                } else {
                    println!("  (no models match the requested purposes)");
                }
                continue;
            }
            for entry in entries {
                let pricing = entry.pricing.as_ref().map_or_else(
                    || "pricing n/a".to_string(),
                    |pricing| {
                        format!(
                            "${}/${} per M {}",
                            micros_to_currency(pricing.input_per_mtoken_micros),
                            micros_to_currency(pricing.output_per_mtoken_micros),
                            pricing.currency
                        )
                    },
                );
                println!(
                    "  {:<36} window {:>10}  max output {:>10}  {}",
                    entry.id.as_str(),
                    display_tokens(entry.context_window_tokens),
                    display_tokens(entry.max_output_tokens),
                    pricing,
                );
            }
        }
    }
    Ok(())
}

/// 0 表示目录未登记该字段，展示为 `-` 而非误导性的 0。
fn display_tokens(tokens: u64) -> String {
    if tokens == 0 {
        "-".to_string()
    } else {
        tokens.to_string()
    }
}

/// micros/Mtok → 货币单位（仅展示层转换，运算仍用整数 micros）。
fn micros_to_currency(micros: u64) -> String {
    format!("{}", micros as f64 / 1_000_000.0)
}

fn approval_host(json: bool) -> Arc<dyn ApprovalPromptHost> {
    if json || !std::io::stdin().is_terminal() {
        Arc::new(DenyAllApprovals)
    } else {
        Arc::new(InteractiveApprovals)
    }
}

fn parse_computer_native(value: &str) -> Result<pawork_app::ComputerNativeMode, CliError> {
    match value {
        "host" => Ok(pawork_app::ComputerNativeMode::Host),
        "isolated" => Ok(pawork_app::ComputerNativeMode::Isolated),
        "wayland" => Ok(pawork_app::ComputerNativeMode::Wayland),
        _ => Err(CliError::Usage(
            "computer-native must be host, isolated, or wayland".into(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use clap::Parser;
    use pawork_app::DEFAULT_INSTANCE;

    use super::*;

    #[test]
    fn computer_native_defaults_to_host_and_wayland_is_explicit() {
        let cli = Cli::try_parse_from(["pawork", "sessions", "list"]).expect("parse");
        assert_eq!(
            parse_computer_native(&cli.computer_native).expect("default"),
            pawork_app::ComputerNativeMode::Host
        );
        let cli =
            Cli::try_parse_from(["pawork", "--computer-native", "wayland", "sessions", "list"])
                .expect("parse");
        assert_eq!(
            parse_computer_native(&cli.computer_native).expect("wayland"),
            pawork_app::ComputerNativeMode::Wayland
        );
        assert_eq!(
            parse_computer_native("isolated").expect("isolated"),
            pawork_app::ComputerNativeMode::Isolated
        );
        for bad in ["Wayland", "x11", ""] {
            assert!(matches!(
                parse_computer_native(bad),
                Err(CliError::Usage(_))
            ));
        }
    }

    #[test]
    fn parses_global_provider_model_and_chat_prompt() {
        let cli = Cli::try_parse_from([
            "pawork",
            "--provider",
            "opencode-go",
            "--model",
            "deepseek-v4-pro",
            "chat",
            "--prompt",
            "hi",
        ])
        .expect("parse");
        assert_eq!(cli.provider.as_deref(), Some("opencode-go"));
        assert_eq!(cli.model.as_deref(), Some("deepseek-v4-pro"));
        assert!(!cli.json);
        assert!(cli.approval_mode.is_none());
        assert!(!cli.trust_workspaces);
        assert_eq!(cli.instance, DEFAULT_INSTANCE);
        match cli.command {
            Command::Chat {
                prompt,
                resume,
                branch,
                images,
                video_urls: _,
                gui_host: _,
            } => {
                assert_eq!(prompt.as_deref(), Some("hi"));
                assert!(resume.is_none());
                assert!(branch.is_none());
                assert!(images.is_empty());
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn parses_sessions_run_resume_and_json() {
        let cli =
            Cli::try_parse_from(["pawork", "--json", "chat", "--resume", "latest"]).expect("parse");
        assert!(cli.json);
        match cli.command {
            Command::Chat { resume, .. } => assert_eq!(resume.as_deref(), Some("latest")),
            other => panic!("unexpected {other:?}"),
        }

        let cli = Cli::try_parse_from(["pawork", "sessions", "list"]).expect("parse");
        assert!(matches!(
            cli.command,
            Command::Sessions {
                command: SessionsCommand::List
            }
        ));

        let cli = Cli::try_parse_from(["pawork", "sessions", "show", "ses-1"]).expect("parse");
        match cli.command {
            Command::Sessions {
                command: SessionsCommand::Show { session },
            } => assert_eq!(session, "ses-1"),
            other => panic!("unexpected {other:?}"),
        }

        let cli = Cli::try_parse_from(["pawork", "run", "explain this"]).expect("parse");
        match cli.command {
            Command::Run {
                prompt,
                images,
                video_urls: _,
                gui_host: _,
            } => {
                assert_eq!(prompt, "explain this");
                assert!(images.is_empty());
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn parses_auth_subcommands() {
        let cli = Cli::try_parse_from(["pawork", "auth", "list"]).expect("parse");
        assert!(matches!(
            cli.command,
            Command::Auth {
                command: AuthCommand::List
            }
        ));

        let cli = Cli::try_parse_from(["pawork", "auth", "set-key", "glm-coding"]).expect("parse");
        match cli.command {
            Command::Auth {
                command: AuthCommand::SetKey { provider },
            } => assert_eq!(provider, "glm-coding"),
            other => panic!("unexpected {other:?}"),
        }

        let cli = Cli::try_parse_from(["pawork", "auth", "login", "chatgpt"]).expect("parse");
        match cli.command {
            Command::Auth {
                command: AuthCommand::Login { provider },
            } => assert_eq!(provider, "chatgpt"),
            other => panic!("unexpected {other:?}"),
        }

        let cli = Cli::try_parse_from(["pawork", "auth", "logout", "xai"]).expect("parse");
        assert!(matches!(
            cli.command,
            Command::Auth {
                command: AuthCommand::Logout { provider }
            } if provider == "xai"
        ));
    }

    #[test]
    fn parses_models_with_short_flags() {
        let cli = Cli::try_parse_from(["pawork", "-p", "glm-coding", "models"]).expect("parse");
        assert_eq!(cli.provider.as_deref(), Some("glm-coding"));
        assert!(matches!(cli.command, Command::Models { .. }));
    }

    #[test]
    fn parses_approval_mode_spellings() {
        for (mode, expected) in [
            ("ask-for-writes", pawork_app::ApprovalMode::AskForWrites),
            ("on-failure", pawork_app::ApprovalMode::NeverAsk),
        ] {
            let cli = Cli::try_parse_from(["pawork", "--approval-mode", mode, "run", "hi"])
                .expect("parse");
            assert_eq!(cli.approval_mode.as_deref(), Some(mode));
            assert_eq!(
                parse_approval_mode(cli.approval_mode.as_deref().expect("mode")).expect("known"),
                expected
            );
        }
    }

    #[test]
    fn parses_explicit_workspace_trust_without_persisting_config() {
        let cli = Cli::try_parse_from([
            "pawork",
            "--trust-workspaces",
            "--approval-mode",
            "ask-for-writes",
            "gui",
            "serve",
        ])
        .expect("parse");
        assert!(cli.trust_workspaces);
        assert!(matches!(
            cli.command,
            Command::Gui {
                command: GuiCommand::Serve { socket: None }
            }
        ));
    }

    #[test]
    fn rejects_unknown_approval_mode_string() {
        let err = parse_approval_mode("yolo").expect_err("unknown");
        assert!(err.contains("unknown approval mode"));
    }

    #[test]
    fn parses_diff_and_rollback() {
        let cli = Cli::try_parse_from(["pawork", "diff", "--session", "latest", "--page", "2"])
            .expect("parse diff");
        match cli.command {
            Command::Diff { session, page } => {
                assert_eq!(session.as_deref(), Some("latest"));
                assert_eq!(page, Some(2));
            }
            other => panic!("unexpected {other:?}"),
        }

        let cli = Cli::try_parse_from([
            "pawork",
            "rollback",
            "run-1/call-1",
            "--session",
            "ses-1",
            "--yes",
        ])
        .expect("parse rollback");
        match cli.command {
            Command::Rollback {
                checkpoint,
                session,
                yes,
            } => {
                assert_eq!(checkpoint.as_deref(), Some("run-1/call-1"));
                assert_eq!(session.as_deref(), Some("ses-1"));
                assert!(yes);
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn parses_mcp_import_and_session_transfer() {
        let cli = Cli::try_parse_from(["pawork", "mcp", "list"]).expect("parse mcp list");
        assert!(matches!(
            cli.command,
            Command::Mcp {
                command: McpCommand::List
            }
        ));

        let cli = Cli::try_parse_from(["pawork", "mcp", "test", "fs"]).expect("parse mcp test");
        match cli.command {
            Command::Mcp {
                command: McpCommand::Test { name },
            } => assert_eq!(name.as_deref(), Some("fs")),
            other => panic!("unexpected {other:?}"),
        }

        let cli = Cli::try_parse_from(["pawork", "import", "claude", "--yes", "--dry-run"])
            .expect("parse import");
        match cli.command {
            Command::Import { tool, yes, dry_run } => {
                assert_eq!(tool, "claude");
                assert!(yes);
                assert!(dry_run);
            }
            other => panic!("unexpected {other:?}"),
        }

        let cli = Cli::try_parse_from([
            "pawork",
            "sessions",
            "export",
            "--session",
            "latest",
            "--out",
            "out.json",
        ])
        .expect("parse sessions export");
        match cli.command {
            Command::Sessions {
                command: SessionsCommand::Export { session, out },
            } => {
                assert_eq!(session.as_deref(), Some("latest"));
                assert_eq!(out.as_deref(), Some(std::path::Path::new("out.json")));
            }
            other => panic!("unexpected {other:?}"),
        }

        let cli = Cli::try_parse_from([
            "pawork",
            "sessions",
            "import",
            "ses.export.json",
            "--format",
            "export",
        ])
        .expect("parse sessions import");
        match cli.command {
            Command::Sessions {
                command:
                    SessionsCommand::Import {
                        path,
                        format,
                        source,
                        from,
                    },
            } => {
                assert_eq!(path, Some(std::path::PathBuf::from("ses.export.json")));
                assert_eq!(format.as_deref(), Some("export"));
                assert!(source.is_none());
                assert!(from.is_none());
            }
            other => panic!("unexpected {other:?}"),
        }

        // --from 批量导入与单文件 format/source 语义互斥。
        assert!(Cli::try_parse_from([
            "pawork", "sessions", "import", "--from", "claude", "--format", "export",
        ])
        .is_err());
        assert!(Cli::try_parse_from([
            "pawork", "sessions", "import", "--from", "codex", "--source", "codex",
        ])
        .is_err());
        assert!(Cli::try_parse_from([
            "pawork",
            "sessions",
            "import",
            "ses.export.json",
            "--from",
            "claude",
        ])
        .is_err());
    }

    #[test]
    fn parses_headless_acp_service_ops_fork_and_instance() {
        let cli = Cli::try_parse_from(["pawork", "headless"]).expect("parse headless");
        match cli.command {
            Command::Headless { json_stdio } => assert!(!json_stdio),
            other => panic!("unexpected {other:?}"),
        }

        let cli = Cli::try_parse_from(["pawork", "headless", "--json-stdio"]).expect("parse");
        assert!(matches!(
            cli.command,
            Command::Headless { json_stdio: true }
        ));

        assert!(Cli::try_parse_from(["pawork", "acp"]).is_err());
        let cli = Cli::try_parse_from(["pawork", "acp", "serve"]).expect("parse acp");
        assert!(matches!(
            cli.command,
            Command::Acp {
                command: AcpCommand::Serve
            }
        ));

        let cli = Cli::try_parse_from(["pawork", "service", "install"]).expect("parse service");
        match cli.command {
            Command::Service {
                command: ServiceCommand::Install { apply },
            } => assert!(!apply),
            other => panic!("unexpected {other:?}"),
        }
        let cli = Cli::try_parse_from(["pawork", "service", "start", "--apply"]).expect("apply");
        assert!(matches!(
            cli.command,
            Command::Service {
                command: ServiceCommand::Start { apply: true }
            }
        ));
        let cli = Cli::try_parse_from(["pawork", "--json", "service", "install", "--apply"])
            .expect("json apply");
        assert!(cli.json);
        assert!(matches!(
            cli.command,
            Command::Service {
                command: ServiceCommand::Install { apply: true }
            }
        ));

        let cli = Cli::try_parse_from(["pawork", "--instance", "dev", "status"]).expect("status");
        assert_eq!(cli.instance, "dev");
        assert!(matches!(cli.command, Command::Status));
        assert!(matches!(
            Cli::try_parse_from(["pawork", "watch"])
                .expect("watch")
                .command,
            Command::Watch
        ));
        assert!(matches!(
            Cli::try_parse_from(["pawork", "shutdown"])
                .expect("shutdown")
                .command,
            Command::Shutdown
        ));
        assert!(matches!(
            Cli::try_parse_from(["pawork", "doctor"])
                .expect("doctor")
                .command,
            Command::Doctor
        ));
        let cli = Cli::try_parse_from(["pawork", "usage", "--session", "latest"]).expect("usage");
        match cli.command {
            Command::Usage { session } => assert_eq!(session.as_deref(), Some("latest")),
            other => panic!("unexpected {other:?}"),
        }
        assert!(matches!(
            Cli::try_parse_from(["pawork", "tasks", "list"])
                .expect("tasks")
                .command,
            Command::Tasks {
                command: TasksCommand::List
            }
        ));
        let cli = Cli::try_parse_from([
            "pawork", "plan", "create", "--title", "t", "--step", "a", "--step", "b",
        ])
        .expect("plan");
        match cli.command {
            Command::Plan {
                command: PlanCommand::Create { title, step, .. },
            } => {
                assert_eq!(title, "t");
                assert_eq!(step, vec!["a", "b"]);
            }
            other => panic!("unexpected {other:?}"),
        }
        let cli = Cli::try_parse_from([
            "pawork",
            "agents",
            "demo",
            "--cancel",
            "--budget-tokens",
            "1",
        ])
        .expect("agents");
        match cli.command {
            Command::Agents {
                command:
                    AgentsCommand::Demo {
                        cancel,
                        budget_tokens,
                    },
            } => {
                assert!(cancel);
                assert_eq!(budget_tokens, Some(1));
            }
            other => panic!("unexpected {other:?}"),
        }

        let cli = Cli::try_parse_from([
            "pawork",
            "sessions",
            "fork",
            "--session",
            "latest",
            "evt-1",
            "--no-switch",
        ])
        .expect("parse fork");
        match cli.command {
            Command::Sessions {
                command:
                    SessionsCommand::Fork {
                        session,
                        event,
                        no_switch,
                    },
            } => {
                assert_eq!(session.as_deref(), Some("latest"));
                assert_eq!(event, "evt-1");
                assert!(no_switch);
            }
            other => panic!("unexpected {other:?}"),
        }

        let cli =
            Cli::try_parse_from(["pawork", "chat", "--resume", "ses-1", "--branch", "fork-1"])
                .expect("parse branch");
        match cli.command {
            Command::Chat {
                resume,
                branch,
                images,
                ..
            } => {
                assert_eq!(resume.as_deref(), Some("ses-1"));
                assert_eq!(branch.as_deref(), Some("fork-1"));
                assert!(images.is_empty());
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn parses_repeatable_image_paths() {
        let cli = Cli::try_parse_from([
            "pawork", "chat", "--prompt", "看图", "--image", "a.png", "--image", "b.jpg",
        ])
        .expect("parse");
        match cli.command {
            Command::Chat { prompt, images, .. } => {
                assert_eq!(prompt.as_deref(), Some("看图"));
                assert_eq!(images, ["a.png", "b.jpg"]);
            }
            other => panic!("unexpected {other:?}"),
        }

        let cli = Cli::try_parse_from([
            "pawork",
            "run",
            "--image",
            "shot.webp",
            "--video-url",
            "https://example.test/a.mp4",
            "--video-url",
            "https://example.test/b.webm",
            "describe",
        ])
        .expect("parse run");
        match cli.command {
            Command::Run {
                prompt,
                images,
                video_urls,
                gui_host: _,
            } => {
                assert_eq!(prompt, "describe");
                assert_eq!(images, ["shot.webp"]);
                assert_eq!(
                    video_urls,
                    ["https://example.test/a.mp4", "https://example.test/b.webm"]
                );
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    /// CU-10 #5：--gui-host 的三形态（缺省 / 裸标志 / 显式 socket）与
    /// require_equals 语义（空格分隔值不歧义地被拒绝）。
    #[test]
    fn parses_gui_host_flag_shapes() {
        let cli = Cli::try_parse_from(["pawork", "run", "do it"]).expect("parse run");
        match &cli.command {
            Command::Run { gui_host, .. } => assert_eq!(gui_host, &None),
            other => panic!("unexpected {other:?}"),
        }

        let cli = Cli::try_parse_from(["pawork", "run", "--gui-host", "do it"]).expect("bare");
        match &cli.command {
            Command::Run {
                gui_host, prompt, ..
            } => {
                assert_eq!(gui_host, &Some(None));
                assert_eq!(prompt, "do it");
            }
            other => panic!("unexpected {other:?}"),
        }

        let cli = Cli::try_parse_from([
            "pawork",
            "chat",
            "--gui-host=/tmp/pawork-custom.sock",
            "--prompt",
            "hi",
        ])
        .expect("explicit socket");
        match &cli.command {
            Command::Chat {
                gui_host, prompt, ..
            } => {
                assert_eq!(
                    gui_host,
                    &Some(Some(std::path::PathBuf::from("/tmp/pawork-custom.sock")))
                );
                assert_eq!(prompt.as_deref(), Some("hi"));
            }
            other => panic!("unexpected {other:?}"),
        }

        assert!(
            Cli::try_parse_from(["pawork", "chat", "--gui-host", "/tmp/x.sock"]).is_err(),
            "require_equals：空格分隔的值必须被拒绝，避免与位置参数歧义"
        );
    }

    #[test]
    fn default_instance_keeps_stable_socket_name() {
        let path = crate::ops::gui_socket_path("/tmp/pawork-data", DEFAULT_INSTANCE);
        assert!(path.ends_with("pawork-gui.sock"), "{path:?}");
        let named = crate::ops::gui_socket_path("/tmp/pawork-data", "dev");
        assert!(named.ends_with("pawork-gui-dev.sock"), "{named:?}");
        let token = crate::ops::gui_token_path("/tmp/pawork-data", DEFAULT_INSTANCE);
        assert!(token.ends_with("gui.token"), "{token:?}");
        let named_token = crate::ops::gui_token_path("/tmp/pawork-data", "dev");
        assert!(named_token.ends_with("gui-dev.token"), "{named_token:?}");
    }
}
