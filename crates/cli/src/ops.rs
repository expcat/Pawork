//! 运维子命令：`status` / `watch` / `shutdown` / `doctor`。

use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use pawork_app::{
    consume_data_dir_outcome, default_data_dir_outcome, instance_dir, session_db_path_for,
    DEFAULT_INSTANCE,
};
use pawork_client::{ClientConfig, GuiClient};
use pawork_protocol::client_auth::TOKEN_SCHEME;
use pawork_protocol::headless::translate::encode_protocol_response;
use pawork_protocol::{
    headless::HeadlessResponse, AppEvent, ClientAuthentication, GuiCapability,
    SUPPORTED_API_VERSIONS,
};
use pawork_transport::{ConnectOptions, GuiTransportClient, LocalTransport, TransportEndpoint};

use crate::CliError;

pub fn service_name(instance: &str) -> String {
    if instance == DEFAULT_INSTANCE {
        "pawork".into()
    } else {
        format!("pawork.{instance}")
    }
}

pub fn gui_socket_path(data_dir: impl AsRef<Path>, instance: &str) -> PathBuf {
    let data_dir = data_dir.as_ref();
    if instance == DEFAULT_INSTANCE {
        data_dir.join("pawork-gui.sock")
    } else {
        data_dir.join(format!("pawork-gui-{instance}.sock"))
    }
}

pub fn gui_token_path(data_dir: impl AsRef<Path>, instance: &str) -> PathBuf {
    let data_dir = data_dir.as_ref();
    if instance == DEFAULT_INSTANCE {
        data_dir.join("gui.token")
    } else {
        data_dir.join(format!("gui-{instance}.token"))
    }
}

/// 读取与 `TokenStore::load` 相同格式的 token 文件，组装握手 proof。
/// 文件缺失或内容为空时失败，不静默回退为 `None`。
pub fn load_gui_client_authentication(
    data_dir: impl AsRef<Path>,
    instance: &str,
) -> Result<ClientAuthentication, CliError> {
    let path = gui_token_path(data_dir, instance);
    let bytes = std::fs::read(&path).map_err(|error| {
        CliError::Usage(format!(
            "gui token file not found or unreadable ({}): {error}",
            path.display()
        ))
    })?;
    let text = String::from_utf8(bytes).map_err(|_| {
        CliError::Usage(format!(
            "gui token file is empty or malformed: {}",
            path.display()
        ))
    })?;
    let proof = text.trim();
    if proof.is_empty() {
        return Err(CliError::Usage(format!(
            "gui token file is empty or malformed: {}",
            path.display()
        )));
    }
    Ok(ClientAuthentication {
        scheme: TOKEN_SCHEME.into(),
        proof: proof.to_string(),
    })
}

pub fn gui_pid_path(data_dir: impl AsRef<Path>, instance: &str) -> PathBuf {
    instance_dir(data_dir, instance).join("gui-serve.pid")
}

pub async fn run_status(instance: &str, json: bool) -> Result<(), CliError> {
    let report = inspect_instance(instance).await;
    print_report("status", &report, json)
}

pub async fn run_doctor(instance: &str, json: bool) -> Result<(), CliError> {
    let mut report = inspect_instance(instance).await;
    if report.listening {
        report.handshake =
            Some(probe_handshake(&report.socket, &report.data_dir, &report.instance).await);
    }
    print_report("doctor", &report, json)
}

pub async fn run_watch(instance: &str, json: bool) -> Result<(), CliError> {
    let report = inspect_instance(instance).await;
    if !report.listening {
        return Err(CliError::Usage(format!(
            "no gui serve listening on {} (start with `pawork --instance {} gui serve`)",
            report.socket, report.instance
        )));
    }
    let authentication = load_gui_client_authentication(&report.data_dir, &report.instance)?;
    let transport = Arc::new(LocalTransport::default());
    let client = GuiClient::connect(
        transport,
        TransportEndpoint::Local {
            address: report.socket.clone(),
        },
        ConnectOptions {
            timeout_ms: 5_000,
            client_label: Some("pawork-watch".into()),
            max_frame_bytes: 1024 * 1024,
        },
        Some(authentication),
    )
    .await
    .map_err(|error| CliError::Usage(error.to_string()))?;
    client
        .subscribe_all()
        .await
        .map_err(|error| CliError::Usage(error.to_string()))?;
    if !json {
        eprintln!("watching {} (Ctrl-C to stop)", report.socket);
    }
    loop {
        tokio::select! {
            event = client.next_event() => {
                match event {
                    Ok(envelope) => {
                        if json {
                            let frame = HeadlessResponse::Event { envelope };
                            let line = encode_protocol_response(&frame)
                                .map_err(|error| CliError::Usage(error.to_string()))?;
                            println!("{line}");
                        } else {
                            eprintln!("{}", event_hint(&envelope.payload));
                        }
                    }
                    Err(error) => return Err(CliError::Usage(error.to_string())),
                }
            }
            _ = tokio::signal::ctrl_c() => break,
        }
    }
    Ok(())
}

pub async fn run_shutdown(instance: &str, json: bool) -> Result<(), CliError> {
    let data_dir = consume_data_dir_outcome(default_data_dir_outcome());
    let pid = signal_gui_host(&gui_pid_path(data_dir, instance), send_term)?;
    if json {
        println!(
            "{}",
            serde_json::json!({
                "ok": true,
                "action": "shutdown",
                "pid": pid,
                "instance": instance,
            })
        );
    } else {
        #[cfg(unix)]
        eprintln!("sent SIGTERM to pid {pid}");
        #[cfg(windows)]
        eprintln!("forcefully terminated pid {pid} with taskkill /F");
    }
    Ok(())
}

fn signal_gui_host(
    pid_file: &Path,
    signal: impl FnOnce(u32) -> Result<(), CliError>,
) -> Result<u32, CliError> {
    let pid = std::fs::read_to_string(pid_file)
        .ok()
        .and_then(|text| text.trim().parse::<u32>().ok())
        .filter(|&pid| pid != 0)
        .ok_or_else(|| CliError::Usage(format!("no pid file at {}", pid_file.display())))?;
    match try_lock_gui_pid(&gui_pid_lock_path(pid_file, pid), false) {
        Ok(None) => {
            signal(pid)?;
            return Ok(pid);
        }
        Ok(Some(_)) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    Err(CliError::Usage(format!(
        "pid {pid} recorded in {} does not hold this instance's GUI Host registration lock (stale pid file)",
        pid_file.display()
    )))
}

fn gui_pid_lock_path(pid_file: &Path, pid: u32) -> PathBuf {
    pid_file.with_extension(format!("{pid}.lock"))
}

/// 仅 `gui serve` 发布此 PID 的登记，锁持续持有到 PID 文件撤下。
pub(crate) struct GuiPidRegistration<'a> {
    pid_file: &'a Path,
    lock_path: PathBuf,
    lock: Option<File>,
}

impl<'a> GuiPidRegistration<'a> {
    pub(crate) fn publish(pid_file: &'a Path) -> Result<Self, CliError> {
        let lock_path = gui_pid_lock_path(pid_file, std::process::id());
        let lock = try_lock_gui_pid(&lock_path, true)?.ok_or_else(|| {
            CliError::Usage(format!(
                "GUI Host registration is busy: {}",
                lock_path.display()
            ))
        })?;
        let registration = Self {
            pid_file,
            lock_path,
            lock: Some(lock),
        };
        write_pid_file(pid_file)?;
        Ok(registration)
    }
}

impl Drop for GuiPidRegistration<'_> {
    fn drop(&mut self) {
        remove_pid_file(self.pid_file);
        drop(self.lock.take());
        let _ = std::fs::remove_file(&self.lock_path);
    }
}

/// GUI 持有独占锁，检查方可同时持有共享锁。检查方试锁成功即登记已失效。
fn try_lock_gui_pid(path: &Path, publish: bool) -> std::io::Result<Option<File>> {
    let mut options = OpenOptions::new();
    options
        .read(true)
        .write(publish)
        .create(publish)
        .truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    #[cfg(windows)]
    if publish {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(0);
    }
    let file = match options.open(path) {
        Ok(file) => file,
        #[cfg(windows)]
        Err(error) if error.raw_os_error() == Some(32) => return Ok(None), // sharing violation
        Err(error) => return Err(error),
    };
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        use std::os::raw::c_int;

        unsafe extern "C" {
            fn flock(fd: c_int, operation: c_int) -> c_int;
        }

        const LOCK_SH: c_int = 1;
        const LOCK_EX: c_int = 2;
        const LOCK_NB: c_int = 4;
        let mode = if publish { LOCK_EX } else { LOCK_SH };
        // SAFETY: file 在调用及持锁期间拥有有效的 fd。
        if unsafe { flock(file.as_raw_fd(), mode | LOCK_NB) } != 0 {
            let error = std::io::Error::last_os_error();
            if error.kind() == std::io::ErrorKind::WouldBlock {
                return Ok(None);
            }
            return Err(error);
        }
    }
    Ok(Some(file))
}

#[derive(Clone, Debug)]
struct InstanceReport {
    instance: String,
    data_dir: String,
    socket: String,
    pid_file: String,
    session_db: String,
    listening: bool,
    pid: Option<u32>,
    handshake: Option<String>,
}

async fn inspect_instance(instance: &str) -> InstanceReport {
    // 入口 run_inner 已 normalize_instance（拒绝空名/非法字符），这里只持有。
    let instance = instance.to_string();
    let data_dir = consume_data_dir_outcome(default_data_dir_outcome());
    let socket = gui_socket_path(&data_dir, &instance);
    let pid_file = gui_pid_path(&data_dir, &instance);
    let session_db = session_db_path_for(&data_dir, &instance);
    let pid = std::fs::read_to_string(&pid_file)
        .ok()
        .and_then(|text| text.trim().parse().ok());
    let listening = probe_socket(&socket).await;
    InstanceReport {
        instance,
        data_dir: data_dir.display().to_string(),
        socket: socket.display().to_string(),
        pid_file: pid_file.display().to_string(),
        session_db: session_db.display().to_string(),
        listening,
        pid,
        handshake: None,
    }
}

async fn probe_socket(socket: &Path) -> bool {
    let client = LocalTransport::default();
    client
        .connect(
            TransportEndpoint::Local {
                address: socket.display().to_string(),
            },
            ConnectOptions {
                timeout_ms: 300,
                client_label: Some("pawork-status".into()),
                max_frame_bytes: 1024 * 1024,
            },
        )
        .await
        .is_ok()
}

async fn probe_handshake(socket: &str, data_dir: &str, instance: &str) -> String {
    let authentication = match load_gui_client_authentication(data_dir, instance) {
        Ok(authentication) => Some(authentication),
        Err(error) => return format!("failed: {error}"),
    };
    let transport = Arc::new(LocalTransport::default());
    match GuiClient::connect_with_config(
        transport,
        TransportEndpoint::Local {
            address: socket.into(),
        },
        ConnectOptions {
            timeout_ms: 3_000,
            client_label: Some("pawork-doctor".into()),
            max_frame_bytes: 1024 * 1024,
        },
        authentication,
        ClientConfig {
            timeout: Duration::from_secs(3),
            client_name: "pawork-doctor".into(),
            client_version: env!("CARGO_PKG_VERSION").into(),
            capabilities: vec![GuiCapability::Events, GuiCapability::Snapshots],
            supported_api_versions: SUPPORTED_API_VERSIONS.to_vec(),
        },
    )
    .await
    {
        Ok(client) => format!(
            "ok client={} caps={}",
            client.client_id().as_str(),
            client.capabilities().len()
        ),
        Err(error) => format!("failed: {error}"),
    }
}

fn print_report(kind: &str, report: &InstanceReport, json: bool) -> Result<(), CliError> {
    if json {
        println!(
            "{}",
            serde_json::json!({
                "kind": kind,
                "instance": report.instance,
                "data_dir": report.data_dir,
                "socket": report.socket,
                "pid_file": report.pid_file,
                "session_db": report.session_db,
                "listening": report.listening,
                "pid": report.pid,
                "handshake": report.handshake,
            })
        );
    } else {
        println!("instance: {}", report.instance);
        println!("data_dir: {}", report.data_dir);
        println!(
            "socket: {} ({})",
            report.socket,
            if report.listening {
                "listening"
            } else {
                "down"
            }
        );
        println!("session_db: {}", report.session_db);
        if let Some(pid) = report.pid {
            println!("pid: {pid}");
        }
        if let Some(handshake) = &report.handshake {
            println!("handshake: {handshake}");
        }
    }
    Ok(())
}

pub(crate) fn send_term(pid: u32) -> Result<(), CliError> {
    #[cfg(unix)]
    {
        let status = std::process::Command::new("kill")
            .args(["-TERM", &pid.to_string()])
            .status()
            .map_err(CliError::Io)?;
        if status.success() {
            Ok(())
        } else {
            Err(CliError::Usage(format!("kill -TERM {pid} failed")))
        }
    }
    #[cfg(windows)]
    {
        let status = std::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/F"])
            .status()
            .map_err(CliError::Io)?;
        if status.success() {
            Ok(())
        } else {
            Err(CliError::Usage(format!("taskkill {pid} failed")))
        }
    }
}

pub fn write_pid_file(path: &Path) -> Result<(), CliError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, format!("{}\n", std::process::id()))?;
    Ok(())
}

pub fn remove_pid_file(path: &Path) {
    if let Err(error) = std::fs::remove_file(path) {
        tracing::debug!(path = %path.display(), %error, "pid file remove failed");
    }
}

fn event_hint(payload: &AppEvent) -> String {
    match payload {
        AppEvent::RunChanged { run_id, state } => {
            format!("run_changed {} {state:?}", run_id.as_str())
        }
        AppEvent::AssistantDelta { run_id, .. } => {
            format!("assistant_delta {}", run_id.as_str())
        }
        AppEvent::ToolStarted { name, .. } => format!("tool_started {name}"),
        AppEvent::ToolCompleted { success, .. } => format!("tool_completed success={success}"),
        AppEvent::SessionChanged { session_id, .. } => {
            format!("session_changed {}", session_id.as_str())
        }
        other => format!("{other:?}")
            .split('{')
            .next()
            .unwrap_or("event")
            .trim()
            .to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shutdown_refuses_pid_with_released_gui_registration() {
        let directory = tempfile::tempdir().expect("tempdir");
        let pid_file = directory.path().join("gui-serve.pid");
        write_pid_file(&pid_file).expect("pid file");
        let lock_path = gui_pid_lock_path(&pid_file, std::process::id());
        let lock = try_lock_gui_pid(&lock_path, true)
            .unwrap()
            .expect("registration");
        drop(lock);
        let error = signal_gui_host(&pid_file, |_| panic!("must not signal a stale PID"))
            .expect_err("a released registration must be refused");
        assert!(error.to_string().contains("stale pid file"), "{error}");
    }

    #[test]
    fn shutdown_refuses_active_gateway_pid_without_signalling() {
        let directory = tempfile::tempdir().expect("tempdir");
        let pid_file = directory.path().join("gui-serve.pid");
        let _gui = GuiPidRegistration::publish(&pid_file).expect("publish GUI PID");
        let gui_pid = std::process::id();
        let signalled = signal_gui_host(&pid_file, |pid| {
            assert_eq!(pid, gui_pid);
            Ok(())
        })
        .expect("an active GUI Host PID can be signalled");
        assert_eq!(signalled, gui_pid);
        let gateway_pid = gui_pid + 1;
        let hosts = directory.path().join("hosts");
        std::fs::create_dir(&hosts).expect("hosts dir");
        let _gateway_role = try_lock_gui_pid(&directory.path().join("gateway.lock"), true)
            .unwrap()
            .expect("gateway lock");
        let _gateway_host = try_lock_gui_pid(&hosts.join(format!("{gateway_pid}-0-0.lock")), true)
            .unwrap()
            .expect("gateway host registration");
        assert!(pawork_app::active_instance_host_pids(directory.path())
            .unwrap()
            .contains(&gateway_pid));
        assert!(pawork_gateway::gateway_is_running(directory.path()).unwrap());
        std::fs::write(&pid_file, format!("{gateway_pid}\n")).expect("stale GUI PID");

        let error = signal_gui_host(&pid_file, |_| panic!("must not signal the gateway"))
            .expect_err("an active gateway PID must be refused");
        assert!(error.to_string().contains("stale pid file"), "{error}");
    }
}
