//! `pawork acp serve`：ACP JSON-RPC stdio 入口。

use std::sync::Arc;
use std::time::Duration;

use pawork_acp::wire::{JsonRpcError, ERROR_PARSE};
use pawork_acp::OutboxItem;
use pawork_acp::{AcpEventPumpStatus, AcpHost, JsonRpcMessage};
use pawork_app::AppCore;
use pawork_protocol::adapter::SessionRegistry;
use pawork_storage::session::SqliteClientSessionRegistryStore;
use serde_json::{json, Value};
use tokio::io::{stdin, stdout, AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::Mutex;
use tokio::task::JoinHandle;

use crate::adapter::CliAcpCommandHost;
use crate::CliError;

const ACP_PUMP_INTERVAL: Duration = Duration::from_millis(5);
const ACP_DRAIN_TIMEOUT: Duration = Duration::from_secs(30);
const ACP_INFLIGHT_JOIN_TIMEOUT: Duration = Duration::from_secs(2);

pub async fn run_acp_serve(core: AppCore) -> Result<(), CliError> {
    let store = core
        .store()
        .map_err(|error| CliError::Usage(error.to_string()))?
        .clone();
    let adapter = Arc::new(crate::adapter::adapter_with_gui_approvals(core));
    let backend = Arc::new(SqliteClientSessionRegistryStore::new(store));
    let registry = Arc::new(
        SessionRegistry::new(backend)
            .await
            .map_err(|error| CliError::Usage(error.to_string()))?,
    );
    let host = Arc::new(AcpHost::new(
        Arc::new(CliAcpCommandHost::new(adapter)),
        registry,
    ));
    run_loop(host, BufReader::new(stdin()), stdout()).await
}

async fn run_loop<R, W>(host: Arc<AcpHost>, reader: R, writer: W) -> Result<(), CliError>
where
    R: tokio::io::AsyncBufRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let writer = Arc::new(Mutex::new(writer));
    let pump_host = Arc::clone(&host);
    let pump_writer = Arc::clone(&writer);
    // 泵退出后事件不再进入 actor：必须同时结束帧循环，否则新的 session/prompt
    // 仍会被 Core 接受执行，却没有任何回译，挂到 stdin EOF 为止。
    let (pump_stopped_tx, pump_stopped_rx) = tokio::sync::oneshot::channel::<&'static str>();
    let pump = tokio::spawn(async move {
        let reason = loop {
            let status = pump_host.drain_and_pump().await;
            if let Err(error) = flush_outbox(&pump_host, &pump_writer).await {
                tracing::warn!(%error, "acp pump flush_outbox failed");
                break "outbound write failed";
            }
            match status {
                AcpEventPumpStatus::Drained => {}
                AcpEventPumpStatus::Lagged => {
                    eprintln!("acp: event subscriber lagged; fail-closed");
                    break "event subscription lagged";
                }
                AcpEventPumpStatus::Closed => break "event stream closed",
                AcpEventPumpStatus::ActorUnavailable => break "ACP actor unavailable",
            }
            tokio::time::sleep(ACP_PUMP_INTERVAL).await;
        };
        // 帧循环已先结束（EOF / 读错）时接收端已释放，发送失败无需处理。
        let _ = pump_stopped_tx.send(reason);
        reason
    });

    let (result, inflight) = run_frame_loop(
        Arc::clone(&host),
        Arc::clone(&writer),
        reader,
        pump_stopped_rx,
    )
    .await;
    let deadline = tokio::time::Instant::now() + ACP_DRAIN_TIMEOUT;
    let mut drain_failure = None;
    while host.has_active_runs() && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(ACP_PUMP_INTERVAL).await;
        match host.drain_and_pump().await {
            AcpEventPumpStatus::Drained => {}
            AcpEventPumpStatus::Lagged => {
                drain_failure = Some("event subscription lagged");
                break;
            }
            AcpEventPumpStatus::Closed => {
                drain_failure = Some("event stream closed");
                break;
            }
            AcpEventPumpStatus::ActorUnavailable => {
                drain_failure = Some("ACP actor unavailable");
                break;
            }
        }
        if let Err(error) = flush_outbox(&host, &writer).await {
            tracing::warn!(%error, "acp drain flush_outbox failed");
        }
    }
    pump.abort();
    // abort 不会丢弃已完成任务的返回值；同时完成时仍保留真实停止原因。
    let pump_failure = pump.await.ok();
    if let Err(error) = flush_outbox(&host, &writer).await {
        tracing::warn!(%error, "acp teardown flush_outbox failed");
        host.resolve_queued_prompts();
    }
    join_inflight(inflight).await;
    let result = match (result, drain_failure.or(pump_failure)) {
        (Err(error), _) => Err(error),
        (Ok(()), Some(reason)) => Err(std::io::Error::other(format!(
            "acp event pump stopped: {reason}"
        ))),
        (Ok(()), None) => Ok(()),
    };
    result.map_err(CliError::Io)
}

async fn run_frame_loop<R, W>(
    host: Arc<AcpHost>,
    writer: Arc<Mutex<W>>,
    reader: R,
    mut pump_stopped: tokio::sync::oneshot::Receiver<&'static str>,
) -> (std::io::Result<()>, Vec<JoinHandle<()>>)
where
    R: tokio::io::AsyncBufRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let mut lines = reader.lines();
    let mut inflight = Vec::new();
    loop {
        // biased：泵已停止时先于 stdin 分支判定，保证泵停止后不再处理新帧。
        let line = tokio::select! {
            biased;
            reason = &mut pump_stopped => {
                let reason = reason.unwrap_or("event pump exited without reporting");
                return (
                    Err(std::io::Error::other(format!(
                        "acp event pump stopped: {reason}"
                    ))),
                    inflight,
                );
            }
            line = lines.next_line() => match line {
                Ok(Some(line)) => line,
                Ok(None) => break,
                Err(error) => return (Err(error), inflight),
            },
        };
        let line = line.trim().to_string();
        if line.is_empty() {
            continue;
        }
        let message = match serde_json::from_str::<Value>(&line) {
            Ok(value) => match JsonRpcMessage::parse(value.clone()) {
                Ok(message) => message,
                Err(error) => {
                    let id = value.get("id").cloned().unwrap_or(Value::Null);
                    if let Err(error) = write_error(&writer, id, &error).await {
                        return (Err(error), inflight);
                    }
                    continue;
                }
            },
            Err(_) => {
                if let Err(error) = write_error(
                    &writer,
                    Value::Null,
                    &JsonRpcError::new(ERROR_PARSE, "Parse error"),
                )
                .await
                {
                    return (Err(error), inflight);
                }
                continue;
            }
        };
        match message {
            JsonRpcMessage::Request(request) => {
                let id = request.id;
                if request.method == "session/prompt" {
                    let prompt_host = Arc::clone(&host);
                    let prompt_writer = Arc::clone(&writer);
                    inflight.push(tokio::spawn(async move {
                        if let Err(error) = dispatch_request(
                            &prompt_host,
                            &prompt_writer,
                            id,
                            request.method,
                            request.params,
                        )
                        .await
                        {
                            tracing::warn!(%error, "acp prompt dispatch_request failed");
                        }
                    }));
                } else if let Err(error) =
                    dispatch_request(&host, &writer, id, request.method, request.params).await
                {
                    return (Err(error), inflight);
                }
            }
            JsonRpcMessage::Notification(notification) => {
                if let Err(error) = host
                    .handle_notification(&notification.method, notification.params)
                    .await
                {
                    eprintln!(
                        "acp: notification `{}` failed: {} (code {})",
                        notification.method, error.message, error.code
                    );
                }
            }
            JsonRpcMessage::Response(response) => {
                if let Err(error) = host.handle_response(response.id, Ok(response.result)).await {
                    eprintln!(
                        "acp: response failed: {} (code {})",
                        error.message, error.code
                    );
                }
            }
            JsonRpcMessage::Error(error_response) => {
                if let Err(error) = host
                    .handle_response(error_response.id, Err(error_response.error))
                    .await
                {
                    eprintln!(
                        "acp: error response failed: {} (code {})",
                        error.message, error.code
                    );
                }
            }
        }
        if let Err(error) = flush_outbox(&host, &writer).await {
            tracing::warn!(%error, "acp frame flush_outbox failed");
            return (Err(error), inflight);
        }
    }
    (Ok(()), inflight)
}

async fn dispatch_request<W: tokio::io::AsyncWrite + Unpin>(
    host: &AcpHost,
    writer: &Arc<Mutex<W>>,
    id: Value,
    method: String,
    params: Option<Value>,
) -> std::io::Result<()> {
    match host.handle_request(id.clone(), &method, params).await {
        Ok(result) => {
            write_frame(
                writer,
                json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            )
            .await
        }
        Err(error) => write_error(writer, id, &error).await,
    }
}

async fn join_inflight(inflight: Vec<JoinHandle<()>>) {
    for task in inflight {
        let abort = task.abort_handle();
        match tokio::time::timeout(ACP_INFLIGHT_JOIN_TIMEOUT, task).await {
            Ok(Ok(())) | Ok(Err(_)) => {}
            Err(_) => abort.abort(),
        }
    }
}

async fn write_frame<W: tokio::io::AsyncWrite + Unpin>(
    writer: &Arc<Mutex<W>>,
    frame: Value,
) -> std::io::Result<()> {
    let mut writer = writer.lock().await;
    let mut line = serde_json::to_string(&frame).expect("json-rpc frame serializes");
    line.push('\n');
    writer.write_all(line.as_bytes()).await?;
    writer.flush().await
}

async fn write_error<W: tokio::io::AsyncWrite + Unpin>(
    writer: &Arc<Mutex<W>>,
    id: Value,
    error: &JsonRpcError,
) -> std::io::Result<()> {
    write_frame(
        writer,
        json!({ "jsonrpc": "2.0", "id": id, "error": error }),
    )
    .await
}

async fn flush_outbox<W: tokio::io::AsyncWrite + Unpin>(
    host: &AcpHost,
    writer: &Arc<Mutex<W>>,
) -> std::io::Result<()> {
    let mut items = host.drain_outbox_items().into_iter();
    while let Some(item) = items.next() {
        match item {
            OutboxItem::Frame(frame) => {
                if let Err(error) = write_frame(writer, frame).await {
                    AcpHost::release_drained_barriers(items);
                    return Err(error);
                }
            }
            OutboxItem::FlushBarrier {
                completion,
                resolution,
            } => {
                if let Err(error) = completion.send(resolution).await {
                    tracing::debug!(error = ?error, "acp prompt completion dropped");
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use pawork_app::ApprovalMode;
    use pawork_domain::{
        AgentEvent, CancellationToken, CanonicalModelRequest, ModelDefinition, ModelId,
        ModelProvider, ModelResponseSummary, ProviderError, ProviderEventSink, ProviderId,
        ProviderStreamEvent, ResolvedCredential, RunId, SessionId, ToolCallId,
    };
    use pawork_protocol::adapter::ClientSessionId;
    use pawork_storage::session::SessionStore;
    use pawork_testkit::{MockProvider, MockScript};

    use super::*;

    async fn test_host(
        database: &Path,
        workspace: &Path,
        provider: Arc<dyn ModelProvider>,
    ) -> (Arc<AcpHost>, SessionStore) {
        let mut core = AppCore::from_parts(
            provider,
            None,
            ModelId::from("model-1"),
            ProviderId::from("mock"),
            None,
        );
        core.configure_approval(
            ApprovalMode::AskForWrites,
            true,
            Arc::new(pawork_app::GuiApprovalHost::new()),
        );
        core.attach_workspace(workspace).expect("attach workspace");
        core.open_store(database).await.expect("open SQLite");
        let store = core.store().expect("SQLite store").clone();
        let adapter = Arc::new(crate::adapter::adapter_with_gui_approvals(core));
        let registry = Arc::new(
            SessionRegistry::new(Arc::new(SqliteClientSessionRegistryStore::new(
                store.clone(),
            )))
            .await
            .expect("open ACP session registry"),
        );
        let host = Arc::new(AcpHost::new(
            Arc::new(CliAcpCommandHost::new(adapter)),
            registry,
        ));
        host.handle_request(
            json!(1),
            "initialize",
            Some(json!({
                "protocolVersion": 1,
                "clientCapabilities": {},
                "clientInfo": {
                    "name": "acp-reopen-test",
                    "title": "ACP Reopen Test",
                    "version": "1.0.0"
                }
            })),
        )
        .await
        .expect("initialize ACP host");
        (host, store)
    }

    async fn run_approved_prompt(
        host: &Arc<AcpHost>,
        session_id: &str,
        request_id: u64,
    ) -> Result<(RunId, Value), JsonRpcError> {
        let prompt_host = Arc::clone(host);
        let session_id_owned = session_id.to_string();
        let mut prompt = tokio::spawn(async move {
            prompt_host
                .handle_request(
                    json!(request_id),
                    "session/prompt",
                    Some(json!({
                        "sessionId": session_id_owned,
                        "prompt": [{ "type": "text", "text": "write the requested bytes" }]
                    })),
                )
                .await
        });
        let client_session_id = ClientSessionId::new(session_id);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        let mut run_id = None;
        let result = loop {
            host.drain_and_pump().await;
            for frame in host.take_outbox() {
                if frame.get("method").and_then(Value::as_str) != Some("session/request_permission")
                {
                    continue;
                }
                assert_eq!(frame["id"], json!(1), "permission numbering restarts");
                run_id = Some(
                    host.pending_run(&client_session_id)
                        .expect("permission belongs to the current run"),
                );
                host.handle_response(
                    frame["id"].clone(),
                    Ok(json!({
                        "outcome": { "outcome": "selected", "optionId": "allow-once" }
                    })),
                )
                .await
                .expect("approve current run");
            }
            match tokio::time::timeout(Duration::from_millis(25), &mut prompt).await {
                Ok(result) => break result.expect("join prompt"),
                Err(_) => assert!(
                    tokio::time::Instant::now() < deadline,
                    "prompt did not complete after approval"
                ),
            }
        };
        let result = result?;
        Ok((run_id.expect("prompt requested write approval"), result))
    }

    #[tokio::test]
    async fn acp_command_ids_survive_host_reopen() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let workspace = directory.path().join("workspace");
        std::fs::create_dir(&workspace).expect("create workspace");
        let database = directory.path().join("session.db");
        let output = workspace.join("result.txt");
        let provider = Arc::new(MockProvider::sequence(vec![
            MockScript::new()
                .tool_call(
                    "write_file",
                    json!({ "path": "result.txt", "content": "before reopen\n" }),
                )
                .complete_with(pawork_domain::StopReason::ToolUse),
            MockScript::new().text("first complete").complete(),
            MockScript::new()
                .tool_call_chunks(
                    ToolCallId::from("reopened-tool-call"),
                    "write_file",
                    [json!({ "path": "result.txt", "content": "after reopen\n" }).to_string()],
                )
                .complete_with(pawork_domain::StopReason::ToolUse),
            MockScript::new().text("second complete").complete(),
        ]));

        let (first_host, first_store) = test_host(&database, &workspace, provider.clone()).await;
        let cwd = workspace.to_str().expect("UTF-8 workspace path");
        let first_session = first_host
            .handle_request(
                json!(7),
                "session/new",
                Some(json!({ "cwd": cwd, "mcpServers": [] })),
            )
            .await
            .expect("create first session")["sessionId"]
            .as_str()
            .expect("first session ID")
            .to_string();
        let (first_run, first_result) = run_approved_prompt(&first_host, &first_session, 9)
            .await
            .expect("first prompt");
        assert_eq!(first_result["stopReason"], json!("end_turn"));
        assert_eq!(
            std::fs::read(&output).expect("first tool output"),
            b"before reopen\n"
        );
        drop(first_host);
        first_store.shutdown().await.expect("close first SQLite");

        let (second_host, second_store) = test_host(&database, &workspace, provider.clone()).await;
        second_host
            .handle_request(
                json!(7),
                "session/resume",
                Some(json!({ "sessionId": first_session, "cwd": cwd })),
            )
            .await
            .expect("resume original session");
        let (second_run, second_result) = run_approved_prompt(&second_host, &first_session, 9)
            .await
            .expect("second prompt");
        assert_eq!(second_result["stopReason"], json!("end_turn"));
        assert_ne!(first_run, second_run, "reused request ID starts a new run");
        assert_eq!(
            std::fs::read(&output).expect("second tool output"),
            b"after reopen\n"
        );

        let events = second_store
            .replay_events(&SessionId::from(first_session.as_str()), 1, usize::MAX)
            .await
            .expect("replay original session");
        assert_eq!(
            events
                .iter()
                .filter(|event| {
                    event.run_id.as_str() == second_run.as_str()
                        && matches!(
                            &event.payload,
                            AgentEvent::ToolExecutionCompleted { result, .. } if !result.is_error
                        )
                })
                .count(),
            1,
            "new run persisted its successful tool result"
        );
        assert_eq!(
            events
                .iter()
                .filter(|event| {
                    event.run_id.as_str() == second_run.as_str()
                        && matches!(event.payload, AgentEvent::RunCompleted { .. })
                })
                .count(),
            1,
            "new run has exactly one completed terminal event"
        );

        let second_session = second_host
            .handle_request(
                json!(7),
                "session/new",
                Some(json!({ "cwd": cwd, "mcpServers": [] })),
            )
            .await
            .expect("reused session/new ID creates a session")["sessionId"]
            .as_str()
            .expect("second session ID")
            .to_string();
        assert_ne!(first_session, second_session);

        drop(second_host);
        second_store.shutdown().await.expect("close second SQLite");
    }

    #[tokio::test]
    async fn acp_frame_loop_ends_once_event_pump_exits() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let workspace = directory.path().join("workspace");
        std::fs::create_dir(&workspace).expect("create workspace");
        let provider = Arc::new(MockProvider::new(
            MockScript::new().text("streamed").complete(),
        ));
        let (host, store) =
            test_host(&directory.path().join("session.db"), &workspace, provider).await;
        let session = host
            .handle_request(
                json!(1),
                "session/new",
                Some(json!({ "cwd": workspace, "mcpServers": [] })),
            )
            .await
            .expect("create session")["sessionId"]
            .as_str()
            .expect("session ID")
            .to_string();

        // stdin 保持打开、对端已不再读 stdout：泵写出第一个事件帧即失败退出，
        // 帧循环必须随之结束，而不是继续等下一行。
        let (mut stdin, reader) = tokio::io::duplex(4096);
        let (stdout, dropped_reader) = tokio::io::duplex(64);
        drop(dropped_reader);
        let prompt = json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "session/prompt",
            "params": { "sessionId": session, "prompt": [{ "type": "text", "text": "hi" }] },
        });
        tokio::io::AsyncWriteExt::write_all(&mut stdin, format!("{prompt}\n").as_bytes())
            .await
            .expect("feed prompt frame");

        let result = tokio::time::timeout(
            Duration::from_secs(20),
            run_loop(host, tokio::io::BufReader::new(reader), stdout),
        )
        .await
        .expect("frame loop must end once the event pump has exited");
        let message = result.expect_err("pump failure is reported").to_string();
        assert!(message.contains("acp event pump stopped"), "{message}");
        store.shutdown().await.expect("close SQLite");
    }

    struct SlowProvider {
        inner: MockProvider,
        emitted: Arc<AtomicUsize>,
        ready: Arc<tokio::sync::Notify>,
        finish: Arc<tokio::sync::Notify>,
    }

    struct SlowSink<'a> {
        inner: &'a dyn ProviderEventSink,
        emitted: Arc<AtomicUsize>,
        ready: Arc<tokio::sync::Notify>,
        finish: Arc<tokio::sync::Notify>,
    }

    #[async_trait::async_trait]
    impl ProviderEventSink for SlowSink<'_> {
        async fn emit(&self, event: ProviderStreamEvent) -> Result<(), ProviderError> {
            let is_text = matches!(&event, ProviderStreamEvent::TextDelta(_));
            if matches!(&event, ProviderStreamEvent::ResponseCompleted(_)) {
                self.finish.notified().await;
            } else {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            self.inner.emit(event).await?;
            if is_text && self.emitted.fetch_add(1, Ordering::SeqCst) + 1 == 4_200 {
                self.ready.notify_one();
            }
            Ok(())
        }
    }

    #[async_trait::async_trait]
    impl ModelProvider for SlowProvider {
        fn id(&self) -> ProviderId {
            self.inner.id()
        }

        async fn list_models(
            &self,
            credential: Option<&ResolvedCredential>,
        ) -> Result<Vec<ModelDefinition>, ProviderError> {
            self.inner.list_models(credential).await
        }

        async fn stream(
            &self,
            request: &CanonicalModelRequest,
            sink: &dyn ProviderEventSink,
            cancel: CancellationToken,
        ) -> Result<ModelResponseSummary, ProviderError> {
            self.inner
                .stream(
                    request,
                    &SlowSink {
                        inner: sink,
                        emitted: Arc::clone(&self.emitted),
                        ready: Arc::clone(&self.ready),
                        finish: Arc::clone(&self.finish),
                    },
                    cancel,
                )
                .await
        }
    }

    #[tokio::test]
    async fn acp_eof_drains_the_subscription_used_during_the_connection() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let workspace = directory.path().join("workspace");
        std::fs::create_dir(&workspace).expect("create workspace");
        let script = (0..4_200)
            .fold(MockScript::new(), |script, _| script.text("x"))
            .complete();
        let emitted = Arc::new(AtomicUsize::new(0));
        let ready = Arc::new(tokio::sync::Notify::new());
        let finish = Arc::new(tokio::sync::Notify::new());
        let provider = Arc::new(SlowProvider {
            inner: MockProvider::new(script),
            emitted,
            ready: Arc::clone(&ready),
            finish: Arc::clone(&finish),
        });
        let (host, store) =
            test_host(&directory.path().join("session.db"), &workspace, provider).await;
        let session = host
            .handle_request(
                json!(1),
                "session/new",
                Some(json!({ "cwd": workspace, "mcpServers": [] })),
            )
            .await
            .expect("create session")["sessionId"]
            .as_str()
            .expect("session ID")
            .to_string();
        let (mut stdin, reader) = tokio::io::duplex(4096);
        let (stdout, mut output) = tokio::io::duplex(8 * 1024 * 1024);
        let prompt = json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "session/prompt",
            "params": { "sessionId": session, "prompt": [{ "type": "text", "text": "hi" }] },
        });
        tokio::io::AsyncWriteExt::write_all(&mut stdin, format!("{prompt}\n").as_bytes())
            .await
            .expect("feed prompt frame");
        let running = tokio::spawn(run_loop(host, tokio::io::BufReader::new(reader), stdout));

        // 4200 个增量各自 sleep 1ms 并落盘，实测总共约 15 秒。这里的上限只防挂死，
        // 不是性能要求，所以留出数倍余量。
        tokio::time::timeout(Duration::from_secs(60), ready.notified())
            .await
            .expect("publish more than one broadcast capacity");
        drop(stdin);
        tokio::time::sleep(Duration::from_millis(50)).await;
        finish.notify_one();
        let result = tokio::time::timeout(Duration::from_secs(20), running)
            .await
            .expect("EOF drain completes")
            .expect("join run loop");
        result.expect("the live subscription must not lag during EOF drain");
        let mut bytes = Vec::new();
        tokio::io::AsyncReadExt::read_to_end(&mut output, &mut bytes)
            .await
            .expect("read ACP output");
        let output = String::from_utf8(bytes).expect("UTF-8 ACP output");
        assert!(output.contains("\"stopReason\":\"end_turn\""), "{output}");
        store.shutdown().await.expect("close SQLite");
    }
}
