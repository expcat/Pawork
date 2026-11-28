//! Pawork GUI Connection Protocol typed 连接 SDK。
//!
//! [`GuiClient`] 包装 [`pawork-transport`] 的 [`GuiTransportClient`] /
//! [`GuiConnection`] 与 [`pawork-protocol`] 的帧编解码，为 Desktop GUI 与协议
//! 测试客户端提供有类型的连接面：
//!
//! - `connect`：传输连接 + 握手（认证 + 版本协商）；获授 Snapshots 时消费首帧 Snapshot；
//! - Command / Query 请求-响应往返（按 request_id 关联；同 command_id 重放
//!   由服务端幂等存储返回首次响应）；
//! - Subscribe / Unsubscribe 与 `next_event` 事件读取；
//! - Snapshot 请求与 Resume（Replay 补发 / SnapshotRequired 降级重建）；
//! - Ack / Heartbeat（自动回 Pong，心跳往返校验）；
//! - `close` 断开与 `connect_with_resume` 重连辅助（按 last_global_sequence
//!   重建缺失事件）。
//!
//! 错误一律是结构化 [`ClientError`]；SDK 不向调用方泄漏内部帧字节，意外的
//! 帧只以 [`ClientError::UnexpectedFrame`] 的类别标签呈现，不携带原始内容。
//!
//! 本 crate 不依赖任何 GUI 框架，也不链接 pawork-app（GUI server 只在
//! 契约测试的 dev-dependencies 装配）。

pub mod headless;

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use pawork_domain::{CommandId, ConnectionId, GuiClientId, QueryId, Timestamp};
use pawork_protocol::app::registry::{command_entry, query_entry};
use pawork_protocol::{
    decode_server_frame, decode_server_frame_checked, encode_client_frame, ApiHandle, ClientFrame,
    HandshakeRequest, HandshakeResponse, ProtocolCodecError, ProtocolError, ResumeRequest,
    ResumeResponse, ServerFrame, SubscribeRequest, SUPPORTED_API_VERSIONS,
};
use pawork_transport::{
    ConnectionInfo, GuiConnection, TransportError, TransportErrorKind, TransportFrame,
};
use thiserror::Error;
use tokio::sync::Mutex as AsyncMutex;

pub use pawork_domain::VideoContent;
pub use pawork_domain::{
    TaskUsageContext, TaskUsageCost, TaskUsageCostKind, TaskUsageCurrencyTotal, TaskUsageCursor,
    TaskUsageGroup, TaskUsageGroupBy, TaskUsageOperation, TaskUsageOperationReport, TaskUsageQuery,
    TaskUsageRecord, TaskUsageReport, TaskUsageSource, TaskUsageStatus, TaskUsageTotals,
    UsageTaskRef,
};
/// 重连 disposition（服务端判定结果，[`SessionInfo`] / [`ResumeOutcome`] 使用）。
pub use pawork_protocol::ResumeDisposition;

/// Desktop 等上层 crate 的唯一业务依赖面：协议类型与本机传输。
pub use pawork_protocol::client_auth::TOKEN_SCHEME;
pub use pawork_protocol::projection;
pub use pawork_protocol::{
    ActorIdentity, ApiVersion, AppCommand, AppCommandEnvelope, AppEvent, AppEventEnvelope,
    AppQuery, AppQueryEnvelope, AppResponse, AppResponseEnvelope, ApprovalModeWire, AuthStartData,
    ClientAuthentication, CommandSource, ComputerActionKind, ComputerAppFamily,
    ComputerAppIdentity, ComputerCapabilitySupport, ComputerGrantKind, ComputerTargetApproveParams,
    ComputerTargetCapability, ComputerTargetIdentity, ComputerTargetListData,
    ComputerTargetRevokeParams, ComputerTargetScope, ComputerTargetState, DefaultModelPair,
    EventStream, GeneralSettingsData, GlobalSequence, GuiCapability, ObservationEvidenceEntry,
    ObservationEvidenceStatus, ObservationImageData, ObservationListData, PermissionsSettingsData,
    ProtocolErrorCode, ProviderAccountSelectionMode, ProviderAuthState, ProviderAuthStatusData,
    ProviderAuthStatusEntry, ProviderCatalogState, ProviderCredentialStatus, ProviderUseProxyData,
    QuotaMeasure, QuotaOverviewQuery, QuotaOverviewView, QuotaReset, QuotaUnit, QuotaWindow,
    RoleDefaultsData, RunState, Snapshot, SubagentInfo, SubagentListData, SubagentModelRule,
    SubagentSettingsData, TerminalExitReason, TerminalSettingsData, TimelineItem, TimelineItemKind,
    TimelinePage, WindowReadView, MAX_COMPUTER_TARGET_LIST_RESPONSE_BYTES,
    MAX_COMPUTER_TARGET_LIST_TARGETS, MAX_OBSERVATION_LIST_LIMIT,
    MAX_OBSERVATION_LIST_RESPONSE_BYTES, MAX_OBSERVATION_READ_BYTES,
};
pub use pawork_transport::{ConnectOptions, GuiTransportClient, LocalTransport, TransportEndpoint};

/// 客户端连接配置。
#[derive(Clone, Debug)]
pub struct ClientConfig {
    /// 单次协议操作的等待上限（握手、往返、事件读取等）。
    pub timeout: Duration,
    /// 握手时向服务端声明的客户端名称。
    pub client_name: String,
    /// 握手时向服务端声明的客户端版本。
    pub client_version: String,
    /// 请求的能力；服务端按自身能力筛选后授予（见 [`GuiClient::capabilities`]）。
    pub capabilities: Vec<GuiCapability>,
    /// 支持的 API 版本候选表；服务端取 major 相同的最高共同 minor。
    pub supported_api_versions: Vec<ApiVersion>,
}

impl Default for ClientConfig {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(10),
            client_name: "gui-client".into(),
            client_version: env!("CARGO_PKG_VERSION").into(),
            capabilities: vec![
                GuiCapability::Events,
                GuiCapability::Snapshots,
                GuiCapability::Approvals,
            ],
            supported_api_versions: SUPPORTED_API_VERSIONS.to_vec(),
        }
    }
}

/// 握手成功后固定的会话信息。
#[derive(Clone, Debug)]
pub struct SessionInfo {
    pub handle: ApiHandle,
    pub client_id: GuiClientId,
    pub connection_id: ConnectionId,
    pub capabilities: Vec<GuiCapability>,
    /// Host 在已认证握手中发布的实际数据目录展示值。
    pub host_data_dir: Option<String>,
    /// 服务端按重连历史计算的初始 resume disposition（首连通常为
    /// `SnapshotRequired`）。
    pub resume: ResumeDisposition,
}

/// Resume 结果：disposition 与随 disposition 补发的内容。
#[derive(Clone, Debug)]
pub struct ResumeOutcome {
    pub disposition: ResumeDisposition,
    /// `Replay` 时补发的缺失事件（global_sequence 严格递增）。
    pub replayed: Vec<AppEventEnvelope>,
    /// `SnapshotRequired` 时随后的重建快照。
    pub snapshot: Option<Snapshot>,
}

/// 结构化客户端错误类别（供匹配，不携带内部帧）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClientErrorKind {
    Transport,
    Codec,
    HandshakeRejected,
    Protocol,
    Version,
    Timeout,
    Disconnected,
    ProtocolViolation,
    Internal,
}

/// gui-client 的结构化错误。
#[derive(Debug, Error)]
pub enum ClientError {
    #[error("transport error: {0}")]
    Transport(#[from] TransportError),
    #[error("protocol codec error: {0}")]
    Codec(#[from] ProtocolCodecError),
    #[error("handshake was rejected: {0:?}")]
    HandshakeRejected(ProtocolError),
    #[error("server reported a protocol error: {0:?}")]
    Protocol(ProtocolError),
    #[error("server frame api_version is incompatible with the negotiated version: {0:?}")]
    Version(ProtocolError),
    #[error("operation {operation} timed out after {timeout:?}")]
    Timeout {
        operation: &'static str,
        timeout: Duration,
    },
    #[error("connection is closed")]
    Disconnected,
    #[error("unexpected protocol frame while waiting for {context}: {found}")]
    UnexpectedFrame {
        context: &'static str,
        found: &'static str,
    },
    #[error("client internal error: {0}")]
    Internal(String),
}

impl ClientError {
    pub fn kind(&self) -> ClientErrorKind {
        match self {
            ClientError::Transport(_) => ClientErrorKind::Transport,
            ClientError::Codec(_) => ClientErrorKind::Codec,
            ClientError::HandshakeRejected(_) => ClientErrorKind::HandshakeRejected,
            ClientError::Protocol(_) => ClientErrorKind::Protocol,
            ClientError::Version(_) => ClientErrorKind::Version,
            ClientError::Timeout { .. } => ClientErrorKind::Timeout,
            ClientError::Disconnected => ClientErrorKind::Disconnected,
            ClientError::UnexpectedFrame { .. } => ClientErrorKind::ProtocolViolation,
            ClientError::Internal(_) => ClientErrorKind::Internal,
        }
    }

    pub fn is_retryable(&self) -> bool {
        match self {
            ClientError::Transport(error) => error.retryable,
            ClientError::Protocol(error) => error.retryable,
            ClientError::Timeout { .. } | ClientError::Disconnected => true,
            ClientError::Codec(_)
            | ClientError::HandshakeRejected(_)
            | ClientError::Version(_)
            | ClientError::UnexpectedFrame { .. }
            | ClientError::Internal(_) => false,
        }
    }

    pub fn is_auth_failure(&self) -> bool {
        matches!(
            self,
            ClientError::HandshakeRejected(error)
                if error.code == ProtocolErrorCode::AuthenticationFailed
        )
    }

    /// 错误是否表示版本不兼容：握手被拒，或后续 ServerFrame 信封版本与协商
    /// 版本不匹配（[ADR-036]）。
    pub fn is_incompatible_version(&self) -> bool {
        match self {
            ClientError::HandshakeRejected(error) => {
                error.code == ProtocolErrorCode::IncompatibleVersion
            }
            ClientError::Version(_) => true,
            _ => false,
        }
    }

    pub fn is_request_not_found(&self) -> bool {
        matches!(
            self,
            ClientError::Protocol(error)
                if error.code == ProtocolErrorCode::RequestNotFound
        )
    }

    pub fn is_replay_unavailable(&self) -> bool {
        matches!(
            self,
            ClientError::Protocol(error)
                if error.code == ProtocolErrorCode::ReplayUnavailable
        )
    }
}

/// GUI Connection Protocol typed 客户端。
///
/// 连接建立后即可往返 Command / Query、订阅事件、请求 Snapshot / Resume、
/// 发送 Ack / Heartbeat。所有等待操作受
/// [`ClientConfig::timeout`] 约束。
#[derive(Clone)]
pub struct GuiClient {
    conn: Arc<dyn GuiConnection>,
    config: ClientConfig,
    info: Arc<SessionInfo>,
    initial_snapshot: Arc<Mutex<Option<Snapshot>>>,
    /// 等待后续操作消费的帧（当前请求不匹配的帧先缓存，事件帧由此投递）。
    inbox: Arc<Mutex<VecDeque<ServerFrame>>>,
    /// 单连接只允许一个任务读传输层。事件泵与 command/snapshot 并发
    /// `receive` 会把对端响应拆丢；锁内先按调用方类型查 inbox。
    io: Arc<AsyncMutex<()>>,
    /// 串行化快照帧往返（`snapshot` / `resume` 共用）。协议的
    /// `ServerFrame::Snapshot` 不携带 request_id，回复无法与请求在线上
    /// 关联；同一时刻只允许一个等待者，FrameWant::Snapshot 的「任意快照帧」
    /// 匹配才不会取走别人的回复（resume 的 SnapshotRequired 附带快照同样
    /// 无身份，因此两个入口必须共用此锁）。
    snapshot_inflight: Arc<AsyncMutex<()>>,
    /// 每个 SDK 连接实例的请求命名空间。Host 进程重启后 server-assigned
    /// client_id 会从 client-0 重新计数；若这里只用 client_id + 本地序号，
    /// 持久化幂等账本会把新进程请求误判为旧命令重放。
    request_namespace: Arc<str>,
    next_request: Arc<AtomicU64>,
    next_nonce: Arc<AtomicU64>,
    last_acked: Arc<AtomicU64>,
    closed: Arc<AtomicBool>,
}

fn reject_if_newer_than_negotiated(
    since: pawork_protocol::ApiVersion,
    negotiated: pawork_protocol::ApiVersion,
    kind: &str,
    wire_name: &str,
) -> Result<(), ClientError> {
    if since.major == negotiated.major && since.minor <= negotiated.minor {
        return Ok(());
    }
    Err(ClientError::Version(ProtocolError::incompatible_version(
        format!("{kind} {wire_name} requires api_version {since:?}, negotiated {negotiated:?}"),
    )))
}

impl GuiClient {
    /// 连接 + 握手（认证与版本协商）；获授 Snapshots 时消费首帧 Snapshot。
    pub async fn connect(
        transport: Arc<dyn GuiTransportClient>,
        endpoint: TransportEndpoint,
        options: ConnectOptions,
        authentication: Option<ClientAuthentication>,
    ) -> Result<Self, ClientError> {
        Self::connect_with_config(
            transport,
            endpoint,
            options,
            authentication,
            ClientConfig::default(),
        )
        .await
    }

    /// 连接 + 握手（自定义配置）。
    pub async fn connect_with_config(
        transport: Arc<dyn GuiTransportClient>,
        endpoint: TransportEndpoint,
        options: ConnectOptions,
        authentication: Option<ClientAuthentication>,
        config: ClientConfig,
    ) -> Result<Self, ClientError> {
        let conn = transport
            .connect(endpoint, options)
            .await
            .map_err(ClientError::Transport)?;
        let conn: Arc<dyn GuiConnection> = Arc::from(conn);
        Self::handshake(conn, &config, authentication).await
    }

    /// 重连辅助：连接 + 握手后按 `last_global_sequence` Resume，返回新客户端
    /// 与补发结果。`None` 表示不执行 Resume（新客户端直接可用）。
    pub async fn connect_with_resume(
        transport: Arc<dyn GuiTransportClient>,
        endpoint: TransportEndpoint,
        options: ConnectOptions,
        authentication: Option<ClientAuthentication>,
        last_global_sequence: Option<GlobalSequence>,
    ) -> Result<(Self, Option<ResumeOutcome>), ClientError> {
        Self::connect_with_resume_config(
            transport,
            endpoint,
            options,
            authentication,
            last_global_sequence,
            ClientConfig::default(),
        )
        .await
    }

    /// 重连辅助（自定义配置版本）。
    pub async fn connect_with_resume_config(
        transport: Arc<dyn GuiTransportClient>,
        endpoint: TransportEndpoint,
        options: ConnectOptions,
        authentication: Option<ClientAuthentication>,
        last_global_sequence: Option<GlobalSequence>,
        config: ClientConfig,
    ) -> Result<(Self, Option<ResumeOutcome>), ClientError> {
        let client = Self::connect_with_config(
            Arc::clone(&transport),
            endpoint,
            options,
            authentication,
            config,
        )
        .await?;
        let outcome = match last_global_sequence {
            Some(last) => Some(client.resume(last).await?),
            None => None,
        };
        Ok((client, outcome))
    }

    async fn handshake(
        conn: Arc<dyn GuiConnection>,
        config: &ClientConfig,
        authentication: Option<ClientAuthentication>,
    ) -> Result<Self, ClientError> {
        send_frame(
            conn.as_ref(),
            &ClientFrame::Handshake(HandshakeRequest {
                request_id: "handshake".into(),
                client_name: config.client_name.clone(),
                client_version: config.client_version.clone(),
                supported_api_versions: config.supported_api_versions.clone(),
                capabilities: config.capabilities.clone(),
                authentication,
            }),
        )
        .await?;
        let response = match recv_frame(conn.as_ref(), config.timeout, None).await? {
            ServerFrame::Handshake(response) => response,
            ServerFrame::Error(envelope) => {
                return Err(ClientError::HandshakeRejected(envelope.error));
            }
            other => {
                return Err(unexpected_frame("handshake response", &other));
            }
        };
        let (handle, client_id, connection_id, resume, capabilities, host_data_dir) = match response
        {
            HandshakeResponse::Accepted {
                handle,
                client_id,
                connection_id,
                resume,
                capabilities,
                host_data_dir,
                ..
            } => (
                handle,
                client_id,
                connection_id,
                resume,
                capabilities,
                host_data_dir,
            ),
            HandshakeResponse::Rejected { error, .. } => {
                return Err(ClientError::HandshakeRejected(error));
            }
        };
        // Snapshot 是协商能力：未获授时服务端不得发送，客户端也不得阻塞等待。
        let snapshot = if capabilities.contains(&GuiCapability::Snapshots) {
            Some(
                match recv_frame(conn.as_ref(), config.timeout, Some(handle.api_version)).await? {
                    ServerFrame::Snapshot(snapshot) => snapshot,
                    ServerFrame::Error(envelope) => {
                        return Err(ClientError::Protocol(envelope.error));
                    }
                    other => return Err(unexpected_frame("initial snapshot", &other)),
                },
            )
        } else {
            None
        };
        let info = Arc::new(SessionInfo {
            handle: handle.clone(),
            client_id,
            connection_id,
            capabilities,
            host_data_dir,
            resume,
        });
        Ok(Self {
            conn,
            config: config.clone(),
            info,
            initial_snapshot: Arc::new(Mutex::new(snapshot)),
            inbox: Arc::new(Mutex::new(VecDeque::new())),
            io: Arc::new(AsyncMutex::new(())),
            snapshot_inflight: Arc::new(AsyncMutex::new(())),
            request_namespace: Arc::from(new_request_namespace()),
            next_request: Arc::new(AtomicU64::new(0)),
            next_nonce: Arc::new(AtomicU64::new(0)),
            last_acked: Arc::new(AtomicU64::new(0)),
            closed: Arc::new(AtomicBool::new(false)),
        })
    }

    // -----------------------------------------------------------------------
    // 会话信息访问
    // -----------------------------------------------------------------------

    pub fn info(&self) -> &SessionInfo {
        &self.info
    }

    pub fn handle(&self) -> &ApiHandle {
        &self.info.handle
    }

    pub fn client_id(&self) -> &GuiClientId {
        &self.info.client_id
    }

    pub fn connection_id(&self) -> &ConnectionId {
        &self.info.connection_id
    }

    pub fn api_version(&self) -> ApiVersion {
        self.info.handle.api_version
    }

    pub fn capabilities(&self) -> &[GuiCapability] {
        &self.info.capabilities
    }

    pub fn initial_snapshot(&self) -> Option<Snapshot> {
        self.initial_snapshot
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub fn connection_info(&self) -> ConnectionInfo {
        self.conn.info()
    }

    pub fn is_connected(&self) -> bool {
        !self.closed.load(Ordering::Acquire)
    }

    pub fn last_acked_sequence(&self) -> GlobalSequence {
        GlobalSequence(self.last_acked.load(Ordering::Acquire))
    }

    // -----------------------------------------------------------------------
    // Command / Query
    // -----------------------------------------------------------------------

    /// 便捷 Command：SDK 生成 command_id 与时间戳后往返。
    pub async fn command(
        &self,
        command: AppCommand,
        source: CommandSource,
        identity: ActorIdentity,
    ) -> Result<AppResponseEnvelope, ClientError> {
        let id = self.next_request.fetch_add(1, Ordering::Relaxed);
        self.command_envelope(AppCommandEnvelope {
            api_version: self.api_version(),
            command_id: CommandId::from(format!(
                "gui-cmd-{}-{}-{id}",
                self.info.client_id.as_str(),
                self.request_namespace,
            )),
            source,
            identity,
            expected_revision: None,
            idempotency_key: None,
            issued_at: Timestamp::now(),
            command,
        })
        .await
    }

    /// 直接往返一个完整信封（同 command_id 重放由服务端幂等存储返回首次响应）。
    pub async fn command_envelope(
        &self,
        envelope: AppCommandEnvelope,
    ) -> Result<AppResponseEnvelope, ClientError> {
        let entry = command_entry(&envelope.command);
        reject_if_newer_than_negotiated(
            entry.since,
            self.api_version(),
            "command",
            entry.wire_name,
        )?;
        let command_id = envelope.command_id.as_str().to_string();
        self.send_frame(&ClientFrame::Command(envelope)).await?;
        self.await_response(&command_id).await
    }

    /// 便捷 Query：SDK 生成 request_id 与时间戳后往返。
    pub async fn query(
        &self,
        query: AppQuery,
        source: CommandSource,
        identity: ActorIdentity,
    ) -> Result<AppResponseEnvelope, ClientError> {
        let id = self.next_request.fetch_add(1, Ordering::Relaxed);
        self.query_envelope(AppQueryEnvelope {
            api_version: self.api_version(),
            request_id: QueryId::from(format!(
                "gui-query-{}-{}-{id}",
                self.info.client_id.as_str(),
                self.request_namespace,
            )),
            source,
            identity,
            issued_at: Timestamp::now(),
            query,
        })
        .await
    }

    /// 直接往返一个完整查询信封。
    pub async fn query_envelope(
        &self,
        envelope: AppQueryEnvelope,
    ) -> Result<AppResponseEnvelope, ClientError> {
        let entry = query_entry(&envelope.query);
        reject_if_newer_than_negotiated(entry.since, self.api_version(), "query", entry.wire_name)?;
        let request_id = envelope.request_id.as_str().to_string();
        self.send_frame(&ClientFrame::Query(envelope)).await?;
        self.await_response(&request_id).await
    }

    async fn await_response(&self, request_id: &str) -> Result<AppResponseEnvelope, ClientError> {
        loop {
            match self
                .recv_matching(self.config.timeout, FrameWant::Response(request_id))
                .await?
            {
                ServerFrame::Response(envelope) if envelope.request_id.as_str() == request_id => {
                    return Ok(envelope);
                }
                ServerFrame::Error(envelope)
                    if envelope.request_id.as_deref() == Some(request_id) =>
                {
                    return Err(ClientError::Protocol(envelope.error));
                }
                other => self.stash(other),
            }
        }
    }

    // -----------------------------------------------------------------------
    // 订阅 / 事件
    // -----------------------------------------------------------------------

    /// 订阅事件流；`streams` 为空表示全量订阅。
    pub async fn subscribe(
        &self,
        subscription_id: impl Into<String>,
        streams: Vec<EventStream>,
    ) -> Result<(), ClientError> {
        let id = self.next_request.fetch_add(1, Ordering::Relaxed);
        let request_id = format!("subscribe-{id}");
        self.send_frame(&ClientFrame::Subscribe(SubscribeRequest {
            request_id: request_id.clone(),
            subscription_id: subscription_id.into(),
            streams,
        }))
        .await?;
        self.await_subscription_barrier(&request_id).await
    }

    /// 全量订阅（等价于空 streams 的 [`GuiClient::subscribe`]）。
    pub async fn subscribe_all(&self) -> Result<(), ClientError> {
        self.subscribe("all", Vec::new()).await
    }

    pub async fn unsubscribe(&self, subscription_id: &str) -> Result<(), ClientError> {
        let id = self.next_request.fetch_add(1, Ordering::Relaxed);
        let request_id = format!("unsubscribe-{id}");
        self.send_frame(&ClientFrame::Unsubscribe {
            request_id: request_id.clone(),
            subscription_id: subscription_id.into(),
        })
        .await?;
        self.await_subscription_barrier(&request_id).await
    }

    /// Subscribe / Unsubscribe 成功时协议没有专用 Ack。紧随控制帧发送 Heartbeat
    /// 作为有序屏障：服务端必先处理订阅并返回可能的 request-scoped Error，再回
    /// Pong。这样 SDK 不会把 PermissionDenied 误报为 Ok，也不会留下错误帧让后续
    /// Heartbeat 在 inbox 中反复取出再放回。
    async fn await_subscription_barrier(&self, request_id: &str) -> Result<(), ClientError> {
        let nonce = self.next_nonce.fetch_add(1, Ordering::Relaxed);
        self.send_frame(&ClientFrame::Heartbeat { nonce }).await?;
        let mut error = None;
        loop {
            match self
                .recv_matching(
                    self.config.timeout,
                    FrameWant::SubscriptionBarrier { request_id, nonce },
                )
                .await?
            {
                ServerFrame::Error(envelope)
                    if envelope.request_id.as_deref() == Some(request_id) =>
                {
                    error = Some(envelope.error);
                }
                ServerFrame::Pong { nonce: pong } if pong == nonce => {
                    return match error {
                        Some(error) => Err(ClientError::Protocol(error)),
                        None => Ok(()),
                    };
                }
                other => self.stash(other),
            }
        }
    }

    /// 读取下一条事件（受 [`ClientConfig::timeout`] 约束）。
    pub async fn next_event(&self) -> Result<AppEventEnvelope, ClientError> {
        self.next_event_timeout(self.config.timeout).await
    }

    /// 在指定时限内读取下一条事件。
    pub async fn next_event_timeout(
        &self,
        timeout: Duration,
    ) -> Result<AppEventEnvelope, ClientError> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            match self.recv_matching(remaining, FrameWant::Event).await? {
                ServerFrame::Event(event) => return Ok(event),
                ServerFrame::Error(envelope) => return Err(ClientError::Protocol(envelope.error)),
                other => self.stash(other),
            }
        }
    }

    // -----------------------------------------------------------------------
    // Snapshot / Resume
    // -----------------------------------------------------------------------

    /// 请求完整 Snapshot。
    pub async fn snapshot(&self) -> Result<Snapshot, ClientError> {
        // 快照回复帧不带 request_id（见 snapshot_inflight 注释）；先取串行锁，
        // 等待期间到达的快照帧才只可能属于本次请求。
        let _inflight = self.snapshot_inflight.lock().await;
        let id = self.next_request.fetch_add(1, Ordering::Relaxed);
        let request_id = format!("snapshot-{id}");
        self.send_frame(&ClientFrame::SnapshotRequest {
            request_id: request_id.clone(),
        })
        .await?;
        loop {
            match self
                .recv_matching(self.config.timeout, FrameWant::Snapshot(&request_id))
                .await
            {
                Ok(ServerFrame::Snapshot(snapshot)) => return Ok(snapshot),
                Ok(ServerFrame::Error(envelope)) => {
                    return Err(ClientError::Protocol(envelope.error));
                }
                Ok(other) => self.stash(other),
                Err(error) => {
                    // R-12：快照帧无 request_id，超时后迟到的旧快照可能被下一
                    // 请求误收——超时即废弃连接（调用方经既有重连路径恢复），
                    // 旧帧不得成为后续请求的结果。
                    if matches!(error, ClientError::Timeout { .. }) {
                        let _ = self.disconnect().await;
                    }
                    return Err(error);
                }
            }
        }
    }

    /// Resume：按 `last_global_sequence` 请求补发；服务端返回 Replay（补发缺失
    /// 事件）或降级 SnapshotRequired（附带重建 Snapshot）。
    pub async fn resume(
        &self,
        last_global_sequence: GlobalSequence,
    ) -> Result<ResumeOutcome, ClientError> {
        // Resume 的 SnapshotRequired 附带快照同样无身份；与 snapshot 共用
        // 串行锁，避免两条路径互取对方的快照帧。
        let _inflight = self.snapshot_inflight.lock().await;
        let id = self.next_request.fetch_add(1, Ordering::Relaxed);
        let request_id = format!("resume-{id}");
        self.send_frame(&ClientFrame::Resume(ResumeRequest {
            request_id: request_id.clone(),
            last_global_sequence,
        }))
        .await?;

        let mut disposition = None;
        let mut through: Option<u64> = None;
        let mut replayed = Vec::new();
        let mut snapshot = None;
        // Resume 响应前到达的事件与越过 replay 窗口的实时事件留给 next_event。
        // 不能在循环内 stash 回 inbox：FrameWant::Resume 同样匹配 Event / Snapshot
        // 帧，下一次 pop 会原样取回，循环空转且任务永不让出。
        let mut deferred = DeferredResumeFrames {
            inbox: &self.inbox,
            frames: Vec::new(),
        };
        loop {
            let frame = match self
                .recv_matching(self.config.timeout, FrameWant::Resume(&request_id))
                .await
            {
                Ok(frame) => frame,
                Err(error) => {
                    // R-12：resume 可能携带无身份的 Snapshot 帧；超时即废弃连接，
                    // 迟到的旧快照/补发帧不得被后续请求误收（同 snapshot 路径）。
                    if matches!(error, ClientError::Timeout { .. }) {
                        let _ = self.disconnect().await;
                    }
                    return Err(error);
                }
            };
            match frame {
                ServerFrame::Resume(ResumeResponse {
                    request_id: rid,
                    disposition: found,
                }) if rid == request_id => match found {
                    ResumeDisposition::Replay {
                        from_sequence,
                        through_sequence,
                    } => {
                        through = Some(through_sequence.0);
                        disposition = Some(ResumeDisposition::Replay {
                            from_sequence,
                            through_sequence,
                        });
                    }
                    ResumeDisposition::SnapshotRequired {
                        earliest_available_sequence,
                    } => {
                        // 服务端附带第二帧 Snapshot（gui-design §4.1）；收齐后再返回。
                        disposition = Some(ResumeDisposition::SnapshotRequired {
                            earliest_available_sequence,
                        });
                        if snapshot.is_some() {
                            break;
                        }
                    }
                    ResumeDisposition::UpToDate { current_sequence } => {
                        disposition = Some(ResumeDisposition::UpToDate { current_sequence });
                        break;
                    }
                },
                ServerFrame::Event(event) => match through {
                    Some(through_sequence) => {
                        if event.global_sequence.0 <= through_sequence {
                            let done = event.global_sequence.0 == through_sequence;
                            replayed.push(event);
                            if done {
                                break;
                            }
                        } else {
                            deferred.frames.push(ServerFrame::Event(event));
                            break;
                        }
                    }
                    None => deferred.frames.push(ServerFrame::Event(event)),
                },
                ServerFrame::Snapshot(found) => {
                    if matches!(
                        disposition,
                        Some(ResumeDisposition::SnapshotRequired { .. }) | None
                    ) {
                        snapshot = Some(found);
                        if matches!(
                            disposition,
                            Some(ResumeDisposition::SnapshotRequired { .. })
                        ) {
                            break;
                        }
                    } else {
                        deferred.frames.push(ServerFrame::Snapshot(found));
                    }
                }
                ServerFrame::Error(envelope) => {
                    return Err(ClientError::Protocol(envelope.error));
                }
                other => self.stash(other),
            }
        }
        let disposition = disposition.ok_or_else(|| {
            ClientError::Internal("resume response was not received before stream ended".into())
        })?;
        Ok(ResumeOutcome {
            disposition,
            replayed,
            snapshot,
        })
    }

    // -----------------------------------------------------------------------
    // Ack / Heartbeat
    // -----------------------------------------------------------------------

    /// Ack：确认已消费到 `global_sequence`（服务端据此计算重连 Replay 范围）。
    pub async fn ack(&self, global_sequence: GlobalSequence) -> Result<(), ClientError> {
        self.send_frame(&ClientFrame::Ack { global_sequence })
            .await?;
        self.last_acked.store(global_sequence.0, Ordering::Release);
        Ok(())
    }

    /// Heartbeat 往返：发送随机 nonce，等待服务端 Pong 返回。
    pub async fn heartbeat(&self) -> Result<u64, ClientError> {
        let nonce = self.next_nonce.fetch_add(1, Ordering::Relaxed);
        self.heartbeat_with_nonce(nonce).await
    }

    /// 指定 nonce 的 Heartbeat 往返。
    pub async fn heartbeat_with_nonce(&self, nonce: u64) -> Result<u64, ClientError> {
        self.send_frame(&ClientFrame::Heartbeat { nonce }).await?;
        loop {
            match self
                .recv_matching(self.config.timeout, FrameWant::Pong(nonce))
                .await?
            {
                ServerFrame::Pong { nonce: pong } if pong == nonce => return Ok(pong),
                other => self.stash(other),
            }
        }
    }

    // -----------------------------------------------------------------------
    // 断开 / 重连
    // -----------------------------------------------------------------------

    /// 主动断开连接。断开后所有操作返回 [`ClientError::Disconnected`]；
    /// 服务端会话注销但不会取消任何 Run。
    pub async fn close(&self) -> Result<(), ClientError> {
        self.disconnect().await
    }

    /// [`GuiClient::close`] 的别名。
    pub async fn disconnect(&self) -> Result<(), ClientError> {
        if self.closed.swap(true, Ordering::AcqRel) {
            return Ok(());
        }
        self.conn.close().await.map_err(ClientError::Transport)
    }

    // -----------------------------------------------------------------------
    // 内部收发
    // -----------------------------------------------------------------------

    async fn send_frame(&self, frame: &ClientFrame) -> Result<(), ClientError> {
        if self.closed.load(Ordering::Acquire) {
            return Err(ClientError::Disconnected);
        }
        send_frame(self.conn.as_ref(), frame).await
    }

    async fn recv_matching(
        &self,
        timeout: Duration,
        want: FrameWant<'_>,
    ) -> Result<ServerFrame, ClientError> {
        if self.closed.load(Ordering::Acquire) {
            return Err(ClientError::Disconnected);
        }
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            if let Some(frame) = self.pop_inbox(want) {
                return Ok(frame);
            }
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Err(ClientError::Timeout {
                    operation: "receive frame",
                    timeout,
                });
            }
            let frame = {
                let _guard = self.io.lock().await;
                if let Some(frame) = self.pop_inbox(want) {
                    return Ok(frame);
                }
                let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
                if remaining.is_zero() {
                    return Err(ClientError::Timeout {
                        operation: "receive frame",
                        timeout,
                    });
                }
                let received = tokio::time::timeout(remaining, self.conn.receive()).await;
                let bytes = match received {
                    Ok(Ok(bytes)) => bytes,
                    Ok(Err(error)) if error.kind == TransportErrorKind::ConnectionClosed => {
                        self.closed.store(true, Ordering::Release);
                        return Err(ClientError::Disconnected);
                    }
                    Ok(Err(error)) => return Err(ClientError::Transport(error)),
                    Err(_) => {
                        // transport receive 是取消安全的（读进度留在连接内），
                        // 超时不污染流，同连接可安全重试。
                        return Err(ClientError::Timeout {
                            operation: "receive frame",
                            timeout,
                        });
                    }
                };
                decode_server_frame_checked(bytes.as_bytes(), self.api_version())
                    .map_err(decode_error)?
            };
            match frame {
                ServerFrame::Heartbeat { nonce } => {
                    send_frame(self.conn.as_ref(), &ClientFrame::Pong { nonce }).await?;
                }
                other if want.matches(&other) => return Ok(other),
                other => {
                    self.stash(other);
                    tokio::task::yield_now().await;
                }
            }
        }
    }

    /// 把当前请求不匹配的帧放回 inbox 供后续操作消费。
    fn stash(&self, frame: ServerFrame) {
        self.inbox.lock().expect("inbox lock").push_back(frame);
    }

    fn pop_inbox(&self, want: FrameWant<'_>) -> Option<ServerFrame> {
        let mut inbox = self.inbox.lock().expect("inbox lock");
        if let Some(index) = inbox.iter().position(|frame| want.matches(frame)) {
            return Some(inbox.remove(index).expect("inbox index exists"));
        }
        None
    }
}

struct DeferredResumeFrames<'a> {
    inbox: &'a Mutex<VecDeque<ServerFrame>>,
    frames: Vec<ServerFrame>,
}

impl Drop for DeferredResumeFrames<'_> {
    fn drop(&mut self) {
        if self.frames.is_empty() {
            return;
        }
        // future 被取消时也同步归还。倒序插到队首，保留这些帧的先后顺序，
        // 并让它们排在往返期间后来入队的事件之前。
        let mut inbox = self.inbox.lock().expect("inbox lock");
        for frame in self.frames.drain(..).rev() {
            inbox.push_front(frame);
        }
    }
}

#[derive(Clone, Copy)]
enum FrameWant<'a> {
    Event,
    Response(&'a str),
    Snapshot(&'a str),
    Resume(&'a str),
    Pong(u64),
    SubscriptionBarrier { request_id: &'a str, nonce: u64 },
}

impl FrameWant<'_> {
    fn matches(self, frame: &ServerFrame) -> bool {
        match self {
            Self::Event => match frame {
                ServerFrame::Event(_) => true,
                ServerFrame::Error(envelope) => envelope.request_id.is_none(),
                _ => false,
            },
            Self::Response(request_id) => match frame {
                ServerFrame::Response(envelope) => envelope.request_id.as_str() == request_id,
                ServerFrame::Error(envelope) => envelope.request_id.as_deref() == Some(request_id),
                _ => false,
            },
            Self::Snapshot(request_id) => match frame {
                // 快照帧无 request_id，无法按身份区分；snapshot_inflight
                // 串行化防并发互取（残留窗口：上次超时后迟到的快照帧
                // 仍可能被本次消费，根治需 wire 演进补 request_id）。
                ServerFrame::Snapshot(_) => true,
                ServerFrame::Error(envelope) => envelope.request_id.as_deref() == Some(request_id),
                _ => false,
            },
            Self::Resume(request_id) => match frame {
                ServerFrame::Resume(response) => response.request_id == request_id,
                ServerFrame::Snapshot(_) | ServerFrame::Event(_) => true,
                ServerFrame::Error(envelope) => envelope.request_id.as_deref() == Some(request_id),
                _ => false,
            },
            Self::Pong(nonce) => {
                matches!(frame, ServerFrame::Pong { nonce: pong } if *pong == nonce)
            }
            Self::SubscriptionBarrier { request_id, nonce } => match frame {
                ServerFrame::Pong { nonce: pong } => *pong == nonce,
                ServerFrame::Error(envelope) => envelope.request_id.as_deref() == Some(request_id),
                _ => false,
            },
        }
    }
}

async fn send_frame(conn: &dyn GuiConnection, frame: &ClientFrame) -> Result<(), ClientError> {
    let bytes = encode_client_frame(frame).map_err(ClientError::Codec)?;
    conn.send(TransportFrame::new(bytes))
        .await
        .map_err(ClientError::Transport)
}

/// 读取并解码一帧（自动回 Pong 服务端 Heartbeat），等待受 `timeout` 约束。
/// `negotiated` 为握手协商版本：`Some` 时校验信封 api_version（[ADR-036]），
/// 握手完成前传 `None` 仅解码。
async fn recv_frame(
    conn: &dyn GuiConnection,
    timeout: Duration,
    negotiated: Option<ApiVersion>,
) -> Result<ServerFrame, ClientError> {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let received = tokio::time::timeout(remaining, conn.receive()).await;
        let bytes = match received {
            Ok(Ok(bytes)) => bytes,
            Ok(Err(error)) if error.kind == TransportErrorKind::ConnectionClosed => {
                return Err(ClientError::Disconnected);
            }
            Ok(Err(error)) => return Err(ClientError::Transport(error)),
            Err(_) => {
                // transport receive 是取消安全的（读进度留在连接内），
                // 超时不污染流，同连接可安全重试。
                return Err(ClientError::Timeout {
                    operation: "receive frame",
                    timeout,
                });
            }
        };
        let frame = match negotiated {
            Some(version) => decode_server_frame_checked(bytes.as_bytes(), version),
            None => decode_server_frame(bytes.as_bytes()).map_err(ProtocolError::from),
        }
        .map_err(decode_error)?;
        match frame {
            ServerFrame::Heartbeat { nonce } => {
                send_frame(conn, &ClientFrame::Pong { nonce }).await?;
            }
            other => return Ok(other),
        }
    }
}

/// 受检解码失败 → [`ClientError`]：版本不兼容单列 [`ClientError::Version`]，
/// 其余（编解码失败经 checked 路径折叠为线上错误）按协议错误呈现。
fn decode_error(error: ProtocolError) -> ClientError {
    if error.code == ProtocolErrorCode::IncompatibleVersion {
        ClientError::Version(error)
    } else {
        ClientError::Protocol(error)
    }
}

fn unexpected_frame(context: &'static str, frame: &ServerFrame) -> ClientError {
    ClientError::UnexpectedFrame {
        context,
        found: frame_label(frame),
    }
}

fn frame_label(frame: &ServerFrame) -> &'static str {
    match frame {
        ServerFrame::Handshake(_) => "handshake",
        ServerFrame::CommandAccepted { .. } => "command accepted",
        ServerFrame::Response(_) => "response",
        ServerFrame::Event(_) => "event",
        ServerFrame::Snapshot(_) => "snapshot",
        ServerFrame::Resume(_) => "resume",
        ServerFrame::ArtifactChunk(_) => "artifact chunk",
        ServerFrame::Error(_) => "error",
        ServerFrame::Heartbeat { .. } => "heartbeat",
        ServerFrame::Pong { .. } => "pong",
    }
}

static NEXT_REQUEST_NAMESPACE: AtomicU64 = AtomicU64::new(0);

pub(crate) fn new_request_namespace() -> String {
    let sequence = NEXT_REQUEST_NAMESPACE.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    format!("{:x}-{nanos:x}-{sequence:x}", std::process::id())
}

#[cfg(test)]
mod tests {
    use super::*;
    use pawork_domain::{CommandId, QueryId};
    use pawork_protocol::{
        decode_client_frame, encode_server_frame, AppResponse, AppResponseEnvelope, API_VERSION,
    };
    use pawork_transport::{ConnectionLocality, TransportErrorKind};
    use std::future::Future;
    use std::pin::Pin;

    #[test]
    fn request_namespaces_do_not_repeat_within_a_process() {
        assert_ne!(new_request_namespace(), new_request_namespace());
    }

    /// 返回固定帧字节队列的测试连接。gui-client 无 async-trait 依赖，按
    /// `#[async_trait]` 的脱糖签名手工实现 `GuiConnection`。
    struct MockConnection {
        frames: Mutex<VecDeque<TransportFrame>>,
    }

    impl GuiConnection for MockConnection {
        fn send<'life0, 'async_trait>(
            &'life0 self,
            _frame: TransportFrame,
        ) -> Pin<Box<dyn Future<Output = Result<(), TransportError>> + Send + 'async_trait>>
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async { Ok(()) })
        }

        fn receive<'life0, 'async_trait>(
            &'life0 self,
        ) -> Pin<
            Box<dyn Future<Output = Result<TransportFrame, TransportError>> + Send + 'async_trait>,
        >
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move {
                self.frames
                    .lock()
                    .unwrap()
                    .pop_front()
                    .ok_or_else(|| TransportError {
                        kind: TransportErrorKind::ConnectionClosed,
                        message: "no more frames".into(),
                        retryable: false,
                    })
            })
        }

        fn close<'life0, 'async_trait>(
            &'life0 self,
        ) -> Pin<Box<dyn Future<Output = Result<(), TransportError>> + Send + 'async_trait>>
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async { Ok(()) })
        }

        fn info(&self) -> ConnectionInfo {
            ConnectionInfo {
                connection_id: "mock".into(),
                locality: ConnectionLocality::InProcess,
                peer_label: None,
                encrypted: false,
                max_frame_bytes: 1024 * 1024,
            }
        }
    }

    fn response_bytes(api_version: ApiVersion) -> Vec<u8> {
        encode_server_frame(&ServerFrame::Response(AppResponseEnvelope {
            api_version,
            request_id: QueryId::from("q-1"),
            responded_at: Timestamp::from_unix_millis(1),
            response: AppResponse::Accepted {
                command_id: CommandId::from("cmd-1"),
                run_id: None,
            },
        }))
        .expect("encode response")
    }

    fn mock(frames: Vec<TransportFrame>) -> MockConnection {
        MockConnection {
            frames: Mutex::new(VecDeque::from(frames)),
        }
    }

    /// send 记录发出的 ClientFrame，receive 从通道读服务端帧：测试可按已
    /// 发出的请求投递回复，验证请求-回复配对与串行化。
    struct ChannelConnection {
        sent: Mutex<Vec<ClientFrame>>,
        server_rx: AsyncMutex<tokio::sync::mpsc::UnboundedReceiver<TransportFrame>>,
    }

    impl ChannelConnection {
        fn sent_frames(&self) -> Vec<ClientFrame> {
            self.sent.lock().unwrap().clone()
        }
    }

    impl GuiConnection for ChannelConnection {
        fn send<'life0, 'async_trait>(
            &'life0 self,
            frame: TransportFrame,
        ) -> Pin<Box<dyn Future<Output = Result<(), TransportError>> + Send + 'async_trait>>
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move {
                let decoded =
                    decode_client_frame(frame.as_bytes()).expect("client frames are well-formed");
                self.sent.lock().unwrap().push(decoded);
                Ok(())
            })
        }

        fn receive<'life0, 'async_trait>(
            &'life0 self,
        ) -> Pin<
            Box<dyn Future<Output = Result<TransportFrame, TransportError>> + Send + 'async_trait>,
        >
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move {
                self.server_rx
                    .lock()
                    .await
                    .recv()
                    .await
                    .ok_or_else(|| TransportError {
                        kind: TransportErrorKind::ConnectionClosed,
                        message: "no more frames".into(),
                        retryable: false,
                    })
            })
        }

        fn close<'life0, 'async_trait>(
            &'life0 self,
        ) -> Pin<Box<dyn Future<Output = Result<(), TransportError>> + Send + 'async_trait>>
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async { Ok(()) })
        }

        fn info(&self) -> ConnectionInfo {
            ConnectionInfo {
                connection_id: "channel".into(),
                locality: ConnectionLocality::InProcess,
                peer_label: None,
                encrypted: false,
                max_frame_bytes: 1024 * 1024,
            }
        }
    }

    async fn wait_for(mut condition: impl FnMut() -> bool) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while !condition() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "condition not met within deadline"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    /// receive() 会一直挂起，直到 close()；用于验证超时不污染连接、可重试。
    struct HangingConnection {
        closed: AtomicBool,
    }

    impl HangingConnection {
        fn new() -> Self {
            Self {
                closed: AtomicBool::new(false),
            }
        }
    }

    impl GuiConnection for HangingConnection {
        fn send<'life0, 'async_trait>(
            &'life0 self,
            _frame: TransportFrame,
        ) -> Pin<Box<dyn Future<Output = Result<(), TransportError>> + Send + 'async_trait>>
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async { Ok(()) })
        }

        fn receive<'life0, 'async_trait>(
            &'life0 self,
        ) -> Pin<
            Box<dyn Future<Output = Result<TransportFrame, TransportError>> + Send + 'async_trait>,
        >
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move {
                if self.closed.load(Ordering::Acquire) {
                    return Err(TransportError {
                        kind: TransportErrorKind::ConnectionClosed,
                        message: "connection is closed".into(),
                        retryable: false,
                    });
                }
                std::future::pending::<()>().await;
                unreachable!("pending")
            })
        }

        fn close<'life0, 'async_trait>(
            &'life0 self,
        ) -> Pin<Box<dyn Future<Output = Result<(), TransportError>> + Send + 'async_trait>>
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async {
                self.closed.store(true, Ordering::Release);
                Ok(())
            })
        }

        fn info(&self) -> ConnectionInfo {
            ConnectionInfo {
                connection_id: "hanging".into(),
                locality: ConnectionLocality::InProcess,
                peer_label: None,
                encrypted: false,
                max_frame_bytes: 1024 * 1024,
            }
        }
    }

    #[tokio::test]
    async fn recv_frame_rejects_mismatched_version() {
        // 协商为 1.0，服务端帧信封带当前 API_VERSION（minor 过高）：拒绝并归类 Version。
        let conn = mock(vec![TransportFrame::new(response_bytes(API_VERSION))]);
        let error = recv_frame(
            &conn,
            Duration::from_millis(100),
            Some(ApiVersion::new(1, 0)),
        )
        .await
        .expect_err("too-high minor must be rejected");
        assert!(matches!(error, ClientError::Version(_)));
        assert_eq!(error.kind(), ClientErrorKind::Version);
        assert!(error.is_incompatible_version());
    }

    #[tokio::test]
    async fn recv_frame_accepts_matching_version() {
        let conn = mock(vec![TransportFrame::new(response_bytes(API_VERSION))]);
        let frame = recv_frame(&conn, Duration::from_millis(100), Some(API_VERSION))
            .await
            .expect("matching version decodes");
        assert!(matches!(frame, ServerFrame::Response(_)));
    }

    #[tokio::test]
    async fn recv_frame_skips_validation_before_negotiation() {
        // 握手完成前 negotiated=None：只解码，不做版本校验。
        let conn = mock(vec![TransportFrame::new(response_bytes(ApiVersion::new(
            1, 1,
        )))]);
        let frame = recv_frame(&conn, Duration::from_millis(100), None)
            .await
            .expect("pre-negotiation recv decodes without version check");
        assert!(matches!(frame, ServerFrame::Response(_)));
    }

    #[tokio::test]
    async fn recv_matching_stashes_mismatched_frames_for_other_waiters() {
        use pawork_domain::{CoreInstanceId, EventId};
        use pawork_protocol::{EventSource, EventStream};

        let event = ServerFrame::Event(AppEventEnvelope {
            api_version: API_VERSION,
            instance_id: CoreInstanceId::from("instance-1"),
            event_id: EventId::from("event-1"),
            global_sequence: GlobalSequence(1),
            stream: EventStream::Global,
            stream_sequence: 1,
            timestamp: Timestamp::from_unix_millis(1),
            source: EventSource::Core,
            payload: AppEvent::RunChanged {
                run_id: pawork_domain::RunId::from("run-1"),
                state: pawork_protocol::RunState::StreamingResponse,
            },
        });
        let client = GuiClient {
            conn: Arc::new(mock(vec![
                TransportFrame::new(encode_server_frame(&event).expect("encode event")),
                TransportFrame::new(response_bytes(API_VERSION)),
            ])),
            config: ClientConfig::default(),
            info: Arc::new(SessionInfo {
                handle: ApiHandle {
                    instance_id: CoreInstanceId::from("instance-1"),
                    api_version: API_VERSION,
                },
                client_id: GuiClientId::from("client-1"),
                connection_id: ConnectionId::from("conn-1"),
                capabilities: Vec::new(),
                host_data_dir: None,
                resume: ResumeDisposition::SnapshotRequired {
                    earliest_available_sequence: GlobalSequence(0),
                },
            }),
            initial_snapshot: Arc::new(Mutex::new(None)),
            inbox: Arc::new(Mutex::new(VecDeque::new())),
            io: Arc::new(AsyncMutex::new(())),
            snapshot_inflight: Arc::new(AsyncMutex::new(())),
            request_namespace: Arc::from("test-request"),
            next_request: Arc::new(AtomicU64::new(0)),
            next_nonce: Arc::new(AtomicU64::new(0)),
            last_acked: Arc::new(AtomicU64::new(0)),
            closed: Arc::new(AtomicBool::new(false)),
        };

        let waiter = client.clone();
        let response = tokio::spawn(async move {
            waiter
                .recv_matching(Duration::from_secs(1), FrameWant::Response("q-1"))
                .await
        });
        tokio::task::yield_now().await;
        let event_frame = client
            .recv_matching(Duration::from_secs(1), FrameWant::Event)
            .await
            .expect("event waiter receives stashed event");
        assert!(matches!(event_frame, ServerFrame::Event(_)));
        let response_frame = response
            .await
            .expect("response task")
            .expect("response waiter is not starved by the event pump");
        assert!(matches!(response_frame, ServerFrame::Response(_)));
    }

    #[test]
    fn frame_wants_route_errors_by_request_id() {
        use pawork_protocol::{ProtocolError, ProtocolErrorEnvelope};

        let request_error = ServerFrame::Error(ProtocolErrorEnvelope {
            request_id: Some("q-1".into()),
            error: ProtocolError {
                code: ProtocolErrorCode::RequestNotFound,
                message: "bad request".into(),
                retryable: false,
            },
        });
        assert!(FrameWant::Response("q-1").matches(&request_error));
        assert!(!FrameWant::Response("q-2").matches(&request_error));
        assert!(!FrameWant::Event.matches(&request_error));
        assert!(!FrameWant::Snapshot("snapshot-1").matches(&request_error));
        assert!(!FrameWant::Resume("resume-1").matches(&request_error));

        let connection_error = ServerFrame::Error(ProtocolErrorEnvelope {
            request_id: None,
            error: ProtocolError {
                code: ProtocolErrorCode::ReplayUnavailable,
                message: "lagged".into(),
                retryable: true,
            },
        });
        assert!(FrameWant::Event.matches(&connection_error));
        assert!(!FrameWant::Response("q-1").matches(&connection_error));
    }

    #[tokio::test]
    async fn concurrent_snapshot_round_trips_are_serialized() {
        use pawork_domain::CoreInstanceId;
        use pawork_protocol::{ProtocolError, ProtocolErrorEnvelope};

        let (server_tx, server_rx) = tokio::sync::mpsc::unbounded_channel::<TransportFrame>();
        let conn = Arc::new(ChannelConnection {
            sent: Mutex::new(Vec::new()),
            server_rx: AsyncMutex::new(server_rx),
        });
        let mut config = ClientConfig::default();
        config.timeout = Duration::from_secs(2);
        let client = GuiClient {
            conn: conn.clone(),
            config,
            info: Arc::new(SessionInfo {
                handle: ApiHandle {
                    instance_id: CoreInstanceId::from("instance-1"),
                    api_version: API_VERSION,
                },
                client_id: GuiClientId::from("client-1"),
                connection_id: ConnectionId::from("conn-1"),
                capabilities: Vec::new(),
                host_data_dir: None,
                resume: ResumeDisposition::UpToDate {
                    current_sequence: GlobalSequence(0),
                },
            }),
            initial_snapshot: Arc::new(Mutex::new(None)),
            inbox: Arc::new(Mutex::new(VecDeque::new())),
            io: Arc::new(AsyncMutex::new(())),
            snapshot_inflight: Arc::new(AsyncMutex::new(())),
            request_namespace: Arc::from("test-request"),
            next_request: Arc::new(AtomicU64::new(0)),
            next_nonce: Arc::new(AtomicU64::new(0)),
            last_acked: Arc::new(AtomicU64::new(0)),
            closed: Arc::new(AtomicBool::new(false)),
        };

        let waiter_a = client.clone();
        let waiter_b = client.clone();
        let round_trip_a = tokio::spawn(async move { waiter_a.snapshot().await });
        let round_trip_b = tokio::spawn(async move { waiter_b.snapshot().await });

        // 第一个往返 in-flight 期间，第二个 snapshot 不得发出请求：快照回复
        // 无 request_id，并发等待会互取对方的帧。
        wait_for(|| !conn.sent_frames().is_empty()).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(
            conn.sent_frames().len(),
            1,
            "second snapshot must wait for the in-flight round trip"
        );
        let first_request_id = match &conn.sent_frames()[0] {
            ClientFrame::SnapshotRequest { request_id } => request_id.clone(),
            other => panic!("expected SnapshotRequest, got {other:?}"),
        };

        server_tx
            .send(TransportFrame::new(
                encode_server_frame(&ServerFrame::Error(ProtocolErrorEnvelope {
                    request_id: Some(first_request_id.clone()),
                    error: ProtocolError {
                        code: ProtocolErrorCode::RequestNotFound,
                        message: "snapshot failed".into(),
                        retryable: false,
                    },
                }))
                .expect("encode error"),
            ))
            .expect("error frame delivered");

        // 第一个往返结束（锁释放）后，第二个请求才发出；回复各自的调用方。
        wait_for(|| conn.sent_frames().len() >= 2).await;
        let second_request_id = match &conn.sent_frames()[1] {
            ClientFrame::SnapshotRequest { request_id } => request_id.clone(),
            other => panic!("expected SnapshotRequest, got {other:?}"),
        };
        assert_ne!(first_request_id, second_request_id);
        let snapshot = Snapshot {
            instance_id: CoreInstanceId::from("instance-1"),
            snapshot_sequence: GlobalSequence(7),
            generated_at: Timestamp::from_unix_millis(1),
            sections: Vec::new(),
        };
        server_tx
            .send(TransportFrame::new(
                encode_server_frame(&ServerFrame::Snapshot(snapshot)).expect("encode snapshot"),
            ))
            .expect("snapshot frame delivered");
        let (result_a, result_b) = tokio::join!(round_trip_a, round_trip_b);
        let results = [result_a.expect("task a"), result_b.expect("task b")];
        assert_eq!(
            results.iter().filter(|result| result.is_err()).count(),
            1,
            "exactly one round trip fails with its request-scoped error"
        );
        for result in results {
            match result {
                Err(error) => assert!(error.is_request_not_found()),
                Ok(snapshot) => assert_eq!(snapshot.snapshot_sequence, GlobalSequence(7)),
            }
        }
    }

    #[tokio::test]
    async fn next_event_surfaces_replay_unavailable() {
        use pawork_protocol::{ProtocolError, ProtocolErrorEnvelope};

        let error = ServerFrame::Error(ProtocolErrorEnvelope {
            request_id: None,
            error: ProtocolError {
                code: ProtocolErrorCode::ReplayUnavailable,
                message: "lagged".into(),
                retryable: true,
            },
        });
        let client = GuiClient {
            conn: Arc::new(mock(vec![TransportFrame::new(
                encode_server_frame(&error).expect("encode error"),
            )])),
            config: ClientConfig::default(),
            info: Arc::new(SessionInfo {
                handle: ApiHandle {
                    instance_id: pawork_domain::CoreInstanceId::from("instance-1"),
                    api_version: API_VERSION,
                },
                client_id: GuiClientId::from("client-1"),
                connection_id: ConnectionId::from("conn-1"),
                capabilities: Vec::new(),
                host_data_dir: None,
                resume: ResumeDisposition::SnapshotRequired {
                    earliest_available_sequence: GlobalSequence(0),
                },
            }),
            initial_snapshot: Arc::new(Mutex::new(None)),
            inbox: Arc::new(Mutex::new(VecDeque::new())),
            io: Arc::new(AsyncMutex::new(())),
            snapshot_inflight: Arc::new(AsyncMutex::new(())),
            request_namespace: Arc::from("test-request"),
            next_request: Arc::new(AtomicU64::new(0)),
            next_nonce: Arc::new(AtomicU64::new(0)),
            last_acked: Arc::new(AtomicU64::new(0)),
            closed: Arc::new(AtomicBool::new(false)),
        };
        let error = client
            .next_event()
            .await
            .expect_err("ReplayUnavailable must be observable");
        assert!(error.is_replay_unavailable());
        assert_eq!(error.kind(), ClientErrorKind::Protocol);
    }

    #[tokio::test]
    async fn receive_timeout_does_not_poison_connection() {
        let conn = HangingConnection::new();
        let error = recv_frame(&conn, Duration::from_millis(20), None)
            .await
            .expect_err("hanging receive must time out");
        assert!(matches!(error, ClientError::Timeout { .. }));
        let error = recv_frame(&conn, Duration::from_millis(20), None)
            .await
            .expect_err("idle timeout must keep the connection usable");
        assert!(
            matches!(error, ClientError::Timeout { .. }),
            "transport receive 取消安全：超时可重试，不得升级为 Disconnected"
        );

        let client = GuiClient {
            conn: Arc::new(HangingConnection::new()),
            config: ClientConfig::default(),
            info: Arc::new(SessionInfo {
                handle: ApiHandle {
                    instance_id: pawork_domain::CoreInstanceId::from("instance-1"),
                    api_version: API_VERSION,
                },
                client_id: GuiClientId::from("client-1"),
                connection_id: ConnectionId::from("conn-1"),
                capabilities: Vec::new(),
                host_data_dir: None,
                resume: ResumeDisposition::SnapshotRequired {
                    earliest_available_sequence: GlobalSequence(0),
                },
            }),
            initial_snapshot: Arc::new(Mutex::new(None)),
            inbox: Arc::new(Mutex::new(VecDeque::new())),
            io: Arc::new(AsyncMutex::new(())),
            snapshot_inflight: Arc::new(AsyncMutex::new(())),
            request_namespace: Arc::from("test-request"),
            next_request: Arc::new(AtomicU64::new(0)),
            next_nonce: Arc::new(AtomicU64::new(0)),
            last_acked: Arc::new(AtomicU64::new(0)),
            closed: Arc::new(AtomicBool::new(false)),
        };
        let error = client
            .recv_matching(Duration::from_millis(20), FrameWant::Event)
            .await
            .expect_err("hanging recv_matching must time out");
        assert!(matches!(error, ClientError::Timeout { .. }));
        assert!(client.is_connected());
        let error = client
            .recv_matching(Duration::from_millis(20), FrameWant::Event)
            .await
            .expect_err("idle timeout must keep the connection usable");
        assert!(matches!(error, ClientError::Timeout { .. }));
    }

    #[tokio::test]
    async fn snapshot_timeout_discards_connection() {
        // R-12：快照回复帧无 request_id——超时后迟到的旧快照可能被后续
        // 请求误收；最小缓解：超时即废弃连接，后续操作报 Disconnected。
        let mut client = mock_gui_client(API_VERSION);
        client.conn = Arc::new(HangingConnection::new());
        client.config = ClientConfig {
            timeout: Duration::from_millis(30),
            ..ClientConfig::default()
        };
        let error = client
            .snapshot()
            .await
            .expect_err("hanging snapshot must time out");
        assert!(matches!(error, ClientError::Timeout { .. }));
        assert!(!client.is_connected(), "快照超时后连接必须被废弃");
        let follow = client
            .snapshot()
            .await
            .expect_err("discarded connection must reject follow-up");
        assert!(
            matches!(follow, ClientError::Disconnected),
            "废弃连接上的后续请求应为 Disconnected，实际 {follow:?}"
        );
    }

    fn server_event(sequence: u64) -> ServerFrame {
        ServerFrame::Event(AppEventEnvelope {
            api_version: API_VERSION,
            instance_id: pawork_domain::CoreInstanceId::from("instance-1"),
            event_id: pawork_domain::EventId::from(format!("event-{sequence}")),
            global_sequence: GlobalSequence(sequence),
            stream: EventStream::Global,
            stream_sequence: sequence,
            timestamp: Timestamp::from_unix_millis(sequence),
            source: pawork_protocol::EventSource::Core,
            payload: AppEvent::RunChanged {
                run_id: pawork_domain::RunId::from("run-1"),
                state: RunState::StreamingResponse,
            },
        })
    }

    /// 已订阅连接上调用 `resume` 时，Resume 响应前到达的 Event（已缓存在 inbox
    /// 或在线上先到）必须等往返结束再回到 inbox：`FrameWant::Resume` 同样匹配
    /// Event 帧，立即放回会被下一次 pop 原样取回，循环空转且任务永不让出。
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn resume_defers_events_received_before_response() {
        let (server_tx, server_rx) = tokio::sync::mpsc::unbounded_channel::<TransportFrame>();
        let conn = Arc::new(ChannelConnection {
            sent: Mutex::new(Vec::new()),
            server_rx: AsyncMutex::new(server_rx),
        });
        let mut client = mock_gui_client(API_VERSION);
        client.conn = conn.clone();
        // command 往返期间 stash 下来、尚未被 next_event 消费的事件。
        client.stash(server_event(1));

        let resuming = client.clone();
        let resume = tokio::spawn(async move { resuming.resume(GlobalSequence(1)).await });
        wait_for(|| matches!(conn.sent_frames().last(), Some(ClientFrame::Resume(_)))).await;
        let request_id = match &conn.sent_frames()[0] {
            ClientFrame::Resume(request) => request.request_id.clone(),
            other => panic!("expected Resume, got {other:?}"),
        };
        let send = |frame: ServerFrame| {
            server_tx
                .send(TransportFrame::new(
                    encode_server_frame(&frame).expect("encode server frame"),
                ))
                .expect("server frame delivered");
        };
        // 线上顺序：实时事件先于 Resume 响应到达，随后是 Replay(2..=3) 与补发事件。
        send(server_event(4));
        send(ServerFrame::Resume(ResumeResponse {
            request_id,
            disposition: ResumeDisposition::Replay {
                from_sequence: GlobalSequence(2),
                through_sequence: GlobalSequence(3),
            },
        }));
        send(server_event(2));
        send(server_event(3));

        let outcome = tokio::time::timeout(Duration::from_secs(2), resume)
            .await
            .expect("resume must return instead of spinning on the deferred event")
            .expect("resume task")
            .expect("resume round trip");
        let replayed: Vec<u64> = outcome
            .replayed
            .iter()
            .map(|event| event.global_sequence.0)
            .collect();
        assert_eq!(replayed, vec![2, 3]);

        // 未进入 replayed 的事件按到达顺序回到 inbox，留给 next_event。
        let stashed = client
            .next_event()
            .await
            .expect("event stashed before resume survives");
        assert_eq!(stashed.global_sequence, GlobalSequence(1));
        let live = client
            .next_event()
            .await
            .expect("live event ahead of the replay window survives");
        assert_eq!(live.global_sequence, GlobalSequence(4));
        assert!(
            client
                .next_event_timeout(Duration::from_millis(20))
                .await
                .is_err(),
            "no event is duplicated or left behind"
        );

        client.stash(server_event(5));
        send(server_event(6));
        send(ServerFrame::Heartbeat { nonce: 42 });
        let resuming = client.clone();
        let resume = tokio::spawn(async move { resuming.resume(GlobalSequence(4)).await });
        // 收到 Pong 后等 Resume 再次挂起读帧，再加入较晚的事件。
        wait_for(|| {
            matches!(
                conn.sent_frames().last(),
                Some(ClientFrame::Pong { nonce: 42 })
            ) && conn.server_rx.try_lock().is_err()
        })
        .await;
        client.stash(server_event(7));
        resume.abort();
        assert!(resume.await.expect_err("resume cancelled").is_cancelled());
        assert!(client.is_connected());
        for sequence in 5..=7 {
            let event = client
                .next_event_timeout(Duration::from_secs(2))
                .await
                .expect("buffered events survive cancellation");
            assert_eq!(event.global_sequence, GlobalSequence(sequence));
        }
    }

    fn mock_gui_client(api_version: ApiVersion) -> GuiClient {
        GuiClient {
            conn: Arc::new(mock(vec![])),
            config: ClientConfig::default(),
            info: Arc::new(SessionInfo {
                handle: ApiHandle {
                    instance_id: pawork_domain::CoreInstanceId::from("instance-1"),
                    api_version,
                },
                client_id: GuiClientId::from("client-1"),
                connection_id: ConnectionId::from("conn-1"),
                capabilities: vec![],
                host_data_dir: None,
                resume: ResumeDisposition::UpToDate {
                    current_sequence: GlobalSequence(0),
                },
            }),
            initial_snapshot: Arc::new(Mutex::new(None)),
            inbox: Arc::new(Mutex::new(VecDeque::new())),
            io: Arc::new(AsyncMutex::new(())),
            snapshot_inflight: Arc::new(AsyncMutex::new(())),
            request_namespace: Arc::from("ns"),
            next_request: Arc::new(AtomicU64::new(0)),
            next_nonce: Arc::new(AtomicU64::new(0)),
            last_acked: Arc::new(AtomicU64::new(0)),
            closed: Arc::new(AtomicBool::new(false)),
        }
    }

    fn browser_command_envelope(api_version: ApiVersion) -> AppCommandEnvelope {
        AppCommandEnvelope {
            api_version,
            command_id: CommandId::from("cmd-browser-1"),
            source: CommandSource::LocalGui {
                client_id: GuiClientId::from("client-1"),
            },
            identity: ActorIdentity::LocalUser {
                actor_id: pawork_domain::ActorId::from("actor-1"),
                display_name: None,
            },
            expected_revision: None,
            idempotency_key: None,
            issued_at: Timestamp::now(),
            command: AppCommand::BrowserRespond {
                request_id: "browser-1".into(),
                result: serde_json::json!({"ok": true, "data": {}}),
            },
        }
    }

    fn browser_query_envelope(api_version: ApiVersion) -> AppQueryEnvelope {
        AppQueryEnvelope {
            api_version,
            request_id: QueryId::from("query-browser-1"),
            source: CommandSource::LocalGui {
                client_id: GuiClientId::from("client-1"),
            },
            identity: ActorIdentity::LocalUser {
                actor_id: pawork_domain::ActorId::from("actor-1"),
                display_name: None,
            },
            issued_at: Timestamp::now(),
            query: AppQuery::BrowserNext {
                session_id: pawork_domain::SessionId::from("session-1"),
                run_id: pawork_domain::RunId::from("run-1"),
            },
        }
    }

    #[tokio::test]
    async fn command_envelope_rejects_browser_control_on_old_minor() {
        let client = mock_gui_client(ApiVersion::new(1, 17));
        let error = client
            .command_envelope(browser_command_envelope(ApiVersion::new(1, 17)))
            .await
            .expect_err("browser_respond must not be sent on minor 17");
        assert!(matches!(error, ClientError::Version(_)));
        assert!(error.is_incompatible_version());
    }

    #[tokio::test]
    async fn query_envelope_rejects_browser_control_on_old_minor() {
        let client = mock_gui_client(ApiVersion::new(1, 17));
        let error = client
            .query_envelope(browser_query_envelope(ApiVersion::new(1, 17)))
            .await
            .expect_err("browser_next must not be sent on minor 17");
        assert!(matches!(error, ClientError::Version(_)));
        assert!(error.is_incompatible_version());
    }

    #[tokio::test]
    async fn handshake_and_initial_snapshot_map_connection_error_frames() {
        use pawork_protocol::{ProtocolError, ProtocolErrorEnvelope};

        let host_error = ProtocolErrorEnvelope {
            request_id: None,
            error: ProtocolError {
                code: ProtocolErrorCode::Internal,
                message: "host failed".into(),
                retryable: false,
            },
        };
        let conn = Arc::new(mock(vec![TransportFrame::new(
            encode_server_frame(&ServerFrame::Error(host_error.clone())).expect("encode error"),
        )]));
        let error = GuiClient::handshake(conn, &ClientConfig::default(), None)
            .await
            .err()
            .expect("connection-level handshake error must not become UnexpectedFrame");
        assert!(matches!(error, ClientError::HandshakeRejected(_)));
        assert_eq!(error.kind(), ClientErrorKind::HandshakeRejected);

        let accepted = ServerFrame::Handshake(HandshakeResponse::Accepted {
            request_id: "handshake".into(),
            selected_api_version: API_VERSION,
            handle: ApiHandle {
                instance_id: pawork_domain::CoreInstanceId::from("instance-1"),
                api_version: API_VERSION,
            },
            client_id: GuiClientId::from("client-1"),
            connection_id: ConnectionId::from("conn-1"),
            resume: ResumeDisposition::SnapshotRequired {
                earliest_available_sequence: GlobalSequence(0),
            },
            capabilities: vec![GuiCapability::Snapshots],
            host_data_dir: None,
        });
        let conn = Arc::new(mock(vec![
            TransportFrame::new(encode_server_frame(&accepted).expect("encode accepted")),
            TransportFrame::new(
                encode_server_frame(&ServerFrame::Error(host_error))
                    .expect("encode snapshot error"),
            ),
        ]));
        let error = GuiClient::handshake(conn, &ClientConfig::default(), None)
            .await
            .err()
            .expect("connection-level snapshot error must not become UnexpectedFrame");
        assert!(matches!(error, ClientError::Protocol(_)));
        assert_eq!(error.kind(), ClientErrorKind::Protocol);
    }
}
