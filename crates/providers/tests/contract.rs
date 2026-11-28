//! Provider Contract Tests：用本地 TCP / wiremock 驱动共享传输与通道适配器。
//!
//! 覆盖 ADR-015 用例集：text、tool call、multiple tool calls、usage+stop、
//! cancel、timeout、rate limit、malformed stream、partial JSON、reconnect、context overflow。
//! 全程不接触真实网络与真实 auth 文件。
//!
//! 流断言与 SSE 样例收敛于 `tests/common`（MOCK-7）；`RecordingProviderSink`
//! 复用 `pawork-testkit`。

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::thread;
use std::time::Duration;

use async_trait::async_trait;
use pawork_domain::ModelProvider;
use pawork_domain::{
    CancellationToken, ContentPart, Message, MessageId, MessageMetadata, MessageRole, ModelId,
    StopReason, TextContent,
};
use pawork_domain::{
    CanonicalModelRequest, CredentialKind, PromptCachePreference, ProviderError, ProviderErrorKind,
    ProviderEventSink, ProviderStreamEvent, RequestBudget, ResolvedCredential, ResponseFormat,
    ToolChoice,
};
use pawork_providers::responses::{ResponsesTransport, ResponsesTransportConfig};
#[cfg(feature = "anthropic")]
use pawork_providers::{AnthropicConfig, AnthropicProvider};
use pawork_providers::{OpenAiCompatibleConfig, OpenAiCompatibleProvider};
use pawork_testkit::RecordingProviderSink;
use wiremock::matchers::{body_partial_json, header, method, path};
use wiremock::{Match, Mock, MockServer, Request, ResponseTemplate};

mod common;

use common::contract;

/// 匹配「请求不带 Authorization 头」。
struct NoAuthorizationHeader;

impl Match for NoAuthorizationHeader {
    fn matches(&self, request: &Request) -> bool {
        request.headers.get("authorization").is_none()
    }
}

fn user(text: &str) -> Message {
    Message {
        id: MessageId::new("m1"),
        role: MessageRole::User,
        content: vec![ContentPart::Text(TextContent { text: text.into() })],
        metadata: MessageMetadata::default(),
    }
}

fn request(model: &str) -> CanonicalModelRequest {
    CanonicalModelRequest {
        session_id: None,
        request_id: pawork_domain::RequestId::from("r1"),
        model: ModelId::from(model),
        messages: vec![user("hi")],
        tools: Vec::new(),
        hosted_tools: Vec::new(),
        extensions: Vec::new(),
        tool_choice: ToolChoice::Auto,
        thinking: None,
        temperature: Some(0.0),
        max_output_tokens: Some(128),
        stop_sequences: Vec::new(),
        response_format: ResponseFormat::Text,
        prompt_cache: PromptCachePreference::Automatic,
        budget: RequestBudget::default(),
        provider_options: BTreeMap::new(),
        trace_id: Some("trace-1".into()),
        reasoning: None,
    }
}

fn provider(server: &MockServer, timeout: Option<Duration>) -> OpenAiCompatibleProvider {
    provider_at(server.uri(), timeout)
}

fn provider_at(base_url: impl Into<String>, timeout: Option<Duration>) -> OpenAiCompatibleProvider {
    let mut config = OpenAiCompatibleConfig::new(base_url).with_provider_id("test");
    // 测试环境禁用系统代理，避免 NO_PROXY/系统代理干扰本地 mock server
    config.http = pawork_providers::net::http::HttpClientConfig::builder()
        .disable_system_proxy()
        .build();
    if let Some(t) = timeout {
        config.request_timeout = Some(t);
    }
    OpenAiCompatibleProvider::new(
        config,
        Some(ResolvedCredential::new(CredentialKind::ApiKey, "sk-test")),
    )
    .expect("构造 adapter")
}

#[derive(Clone)]
struct CancelAfterTextSink {
    inner: RecordingProviderSink,
    cancel: CancellationToken,
}

#[async_trait]
impl ProviderEventSink for CancelAfterTextSink {
    async fn emit(&self, event: ProviderStreamEvent) -> Result<(), ProviderError> {
        let should_cancel = matches!(event, ProviderStreamEvent::TextDelta(_));
        self.inner.emit(event).await?;
        if should_cancel {
            self.cancel.cancel();
        }
        Ok(())
    }
}

fn spawn_slow_chunked_server(
    chunk_delay: Duration,
) -> (String, thread::JoinHandle<std::io::Result<()>>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind slow stream server");
    let address = listener.local_addr().expect("slow stream address");
    let handle = thread::spawn(move || {
        let (mut stream, _) = listener.accept()?;
        stream.set_read_timeout(Some(Duration::from_secs(2)))?;
        let mut request_bytes = [0_u8; 8192];
        let _ = stream.read(&mut request_bytes)?;
        stream.write_all(
            b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n",
        )?;
        stream.flush()?;

        let chunks = [
            "data: {\"choices\":[{\"delta\":{\"content\":\"a\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"b\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"c\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
            "data: [DONE]\n\n",
        ];
        for chunk in chunks {
            thread::sleep(chunk_delay);
            write!(stream, "{:X}\r\n", chunk.len())?;
            stream.write_all(chunk.as_bytes())?;
            stream.write_all(b"\r\n")?;
            stream.flush()?;
        }
        stream.write_all(b"0\r\n\r\n")?;
        Ok(())
    });
    (format!("http://{address}"), handle)
}

fn spawn_held_open_sse(
    body: String,
) -> (
    String,
    std::sync::mpsc::Sender<()>,
    thread::JoinHandle<std::io::Result<()>>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind stream server");
    let address = listener.local_addr().expect("stream server address");
    let (release, hold_open) = std::sync::mpsc::channel();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept()?;
        stream.set_read_timeout(Some(Duration::from_secs(2)))?;
        let _ = stream.read(&mut [0_u8; 8192])?;
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{body}"
        )?;
        let _ = hold_open.recv();
        Ok(())
    });
    (format!("http://{address}"), release, server)
}

async fn mount_chat_ok(server: &MockServer, body: String) {
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .and(header("authorization", "Bearer sk-test"))
        .and(header("x-trace-id", "trace-1"))
        .and(body_partial_json(serde_json::json!({
            "stream_options": { "include_usage": true }
        })))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(body),
        )
        .mount(server)
        .await;
}

#[tokio::test]
async fn contract_parallel_tool_calls() {
    let server = MockServer::start().await;
    let body = common::sse_body(&[
        r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call-a","function":{"name":"read","arguments":"{\"path\":"}}]}}]}"#,
        r#"{"choices":[{"delta":{"tool_calls":[{"index":1,"id":"call-b","function":{"name":"write","arguments":"{\"x\":1}"}}]}}]}"#,
        r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"a\"}"}}]}}]}"#,
        r#"{"choices":[{"delta":{},"finish_reason":"tool_calls"}]}"#,
    ]);
    mount_chat_ok(&server, body).await;

    let p = provider(&server, None);
    let sink = RecordingProviderSink::default();
    p.stream(
        &request("gpt-4o"),
        &sink,
        pawork_domain::CancellationToken::new(),
    )
    .await
    .expect("stream ok");
    let events = sink.events();
    let concat_args = |id: &str| {
        events
            .iter()
            .filter_map(|event| match event {
                ProviderStreamEvent::ToolCallArgumentsDelta { id: call, json }
                    if call.as_str() == id =>
                {
                    Some(json.as_str())
                }
                _ => None,
            })
            .collect::<String>()
    };
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(
                event,
                ProviderStreamEvent::ToolCallStarted { id, name }
                    if id.as_str() == "call-a" && name == "read"
            ))
            .count(),
        1
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(
                event,
                ProviderStreamEvent::ToolCallStarted { id, name }
                    if id.as_str() == "call-b" && name == "write"
            ))
            .count(),
        1
    );
    assert_eq!(concat_args("call-a"), r#"{"path":"a"}"#);
    assert_eq!(concat_args("call-b"), r#"{"x":1}"#);
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(
                event,
                ProviderStreamEvent::ToolCallCompleted { id } if id.as_str() == "call-a"
            ))
            .count(),
        1
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(
                event,
                ProviderStreamEvent::ToolCallCompleted { id } if id.as_str() == "call-b"
            ))
            .count(),
        1
    );
    assert!(matches!(
        events.last(),
        Some(ProviderStreamEvent::ResponseCompleted(_))
    ));
}

/// MOCK-7 覆盖决策：文本流 / usage+stop / 工具调用三切面已合并至
/// api_key_channels 的五通道表驱动用例（需显式 features），此处引用
/// common 样例保持默认死表（无 features）的 happy-path 覆盖，不复制样例。
#[tokio::test]
async fn contract_chat_facets_default_coverage() {
    let server = MockServer::start().await;
    let p = provider(&server, None);

    // 文本流：非空 TextDelta + ResponseCompleted 收尾。
    mount_chat_ok(&server, common::chat_text_stream_body()).await;
    let sink = RecordingProviderSink::default();
    let summary = p
        .stream(
            &request("gpt-4o"),
            &sink,
            pawork_domain::CancellationToken::new(),
        )
        .await
        .expect("stream ok");
    contract::assert_text_stream(&sink.events());
    assert_eq!(summary.stop_reason, StopReason::Completed);

    // usage + stop：usage chunk 在 finish 之后到达，独立断言。
    server.reset().await;
    mount_chat_ok(&server, common::chat_usage_stop_body()).await;
    let usage_sink = RecordingProviderSink::default();
    p.stream(
        &request("gpt-4o"),
        &usage_sink,
        pawork_domain::CancellationToken::new(),
    )
    .await
    .expect("stream ok");
    contract::assert_usage_and_stop(&usage_sink.events(), StopReason::MaxTokens);

    // 单工具调用：Started → Completed 闭合。
    server.reset().await;
    mount_chat_ok(&server, common::chat_tool_call_body()).await;
    let tool_sink = RecordingProviderSink::default();
    p.stream(
        &request("gpt-4o"),
        &tool_sink,
        pawork_domain::CancellationToken::new(),
    )
    .await
    .expect("stream ok");
    contract::assert_single_tool_call(&tool_sink.events());
}

#[tokio::test]
async fn contract_cancel_mid_stream() {
    let server = MockServer::start().await;
    let body = common::sse_body(&[
        r#"{"choices":[{"delta":{"content":"first"}}]}"#,
        r#"{"choices":[{"delta":{"content":"must-not-complete"}}]}"#,
    ]);
    mount_chat_ok(&server, body).await;

    let p = provider(&server, None);
    let cancel = CancellationToken::new();
    let recording = RecordingProviderSink::default();
    let sink = CancelAfterTextSink {
        inner: recording.clone(),
        cancel: cancel.clone(),
    };
    let err = p
        .stream(&request("gpt-4o"), &sink, cancel)
        .await
        .expect_err("收到首个 delta 后取消应失败");
    contract::assert_error_kind(
        &recording.events(),
        Some(&err),
        ProviderErrorKind::Cancelled,
    );
    assert!(recording
        .events()
        .iter()
        .any(|event| matches!(event, ProviderStreamEvent::TextDelta(text) if text == "first")));
}

#[tokio::test]
async fn contract_pre_cancel_does_not_send_request() {
    let server = MockServer::start().await;
    mount_chat_ok(&server, common::sse_body(&[])).await;

    let p = provider(&server, None);
    let cancel = CancellationToken::new();
    cancel.cancel();
    let sink = RecordingProviderSink::default();
    let err = p
        .stream(&request("gpt-4o"), &sink, cancel)
        .await
        .expect_err("预取消应在发送前失败");
    contract::assert_error_kind(&sink.events(), Some(&err), ProviderErrorKind::Cancelled);
    assert!(
        server
            .received_requests()
            .await
            .expect("request recording enabled")
            .is_empty(),
        "预取消不得命中远端"
    );
}

#[tokio::test]
async fn contract_cancellation_wakes_a_stalled_stream_read() {
    let (base_url, release, server) = spawn_held_open_sse(common::sse_frames(&[
        r#"{"choices":[{"delta":{"content":"first"}}]}"#,
    ]));
    let p = provider_at(base_url, None);
    let cancel = CancellationToken::new();
    let sink = RecordingProviderSink::default();
    let request = request("gpt-4o");
    let stream = p.stream(&request, &sink, cancel.clone());
    tokio::pin!(stream);
    let result = tokio::time::timeout(
        Duration::from_secs(3),
        std::future::poll_fn(|cx| {
            let result = std::future::Future::poll(stream.as_mut(), cx);
            // 确认已经收到数据且下一次读取已阻塞，再触发取消。
            if result.is_pending() && !cancel.is_cancelled() && sink.events().len() == 2 {
                cancel.cancel();
            }
            result
        }),
    )
    .await;
    drop(release);
    let error = result.expect("取消应唤醒等待读取的流").expect_err("已取消");
    server
        .join()
        .expect("stream server thread")
        .expect("stream server IO");
    assert_eq!(error.kind, ProviderErrorKind::Cancelled);
}

#[tokio::test]
async fn contract_timeout_is_normalized() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_delay(Duration::from_millis(250))
                .set_body_string(common::sse_body(&[])),
        )
        .mount(&server)
        .await;

    let p = provider(&server, Some(Duration::from_millis(50)));
    let sink = RecordingProviderSink::default();
    let err = p
        .stream(&request("gpt-4o"), &sink, CancellationToken::new())
        .await
        .expect_err("连续无响应应超时");
    contract::assert_error_kind(&sink.events(), Some(&err), ProviderErrorKind::Timeout);
}

#[tokio::test]
async fn contract_long_stream_resets_read_timeout_after_each_chunk() {
    let read_timeout = Duration::from_millis(250);
    let (base_url, server) = spawn_slow_chunked_server(Duration::from_millis(80));
    let p = provider_at(base_url, Some(read_timeout));
    let sink = RecordingProviderSink::default();

    let summary = p
        .stream(&request("gpt-4o"), &sink, CancellationToken::new())
        .await
        .expect("总时长超过 read timeout、但每个 chunk 都及时到达时应成功");
    server
        .join()
        .expect("slow stream server thread")
        .expect("slow stream server IO");

    assert_eq!(summary.stop_reason, StopReason::Completed);
    contract::assert_text_stream(&sink.events());
}

#[tokio::test]
async fn contract_rate_limit_is_normalized() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(
            ResponseTemplate::new(429)
                .insert_header("retry-after", "5")
                .set_body_string("slow down sk-leak-token-429-body"),
        )
        .mount(&server)
        .await;

    let p = provider(&server, None);
    let sink = RecordingProviderSink::default();
    let err = p
        .stream(
            &request("gpt-4o"),
            &sink,
            pawork_domain::CancellationToken::new(),
        )
        .await
        .expect_err("429 应失败");
    contract::assert_error_kind(&sink.events(), Some(&err), ProviderErrorKind::RateLimited);
    assert!(err.retryable);
    assert_eq!(err.retry_after_ms, Some(5_000));
    assert_eq!(err.message, "HTTP 429");
    assert!(!err.message.contains("sk-leak-token-429-body"));
    assert!(!err.message.contains("slow down"));
}

#[tokio::test]
async fn contract_context_overflow_is_normalized() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(413).set_body_string("too large"))
        .mount(&server)
        .await;

    let p = provider(&server, None);
    let sink = RecordingProviderSink::default();
    let err = p
        .stream(
            &request("gpt-4o"),
            &sink,
            pawork_domain::CancellationToken::new(),
        )
        .await
        .expect_err("413 应失败");
    contract::assert_error_kind(
        &sink.events(),
        Some(&err),
        ProviderErrorKind::ContextTooLarge,
    );
    assert!(!err.retryable);
}

#[tokio::test]
async fn contract_malformed_stream_is_interrupted() {
    let server = MockServer::start().await;
    // 只有文本 delta，无 finish_reason 也无 [DONE] → StreamInterrupted
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string("data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n"),
        )
        .mount(&server)
        .await;

    let p = provider(&server, None);
    let sink = RecordingProviderSink::default();
    let err = p
        .stream(
            &request("gpt-4o"),
            &sink,
            pawork_domain::CancellationToken::new(),
        )
        .await
        .expect_err("缺 finish/DONE 应 StreamInterrupted");
    contract::assert_error_kind(
        &sink.events(),
        Some(&err),
        ProviderErrorKind::StreamInterrupted,
    );
}

/// R-08：畸形 chunk 后即便正常 [DONE] 收尾也必须失败（正文可能已缺失）。
#[tokio::test]
async fn contract_malformed_chunk_fails_even_if_done_follows() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(common::sse_body(&["not-json"])),
        )
        .mount(&server)
        .await;

    let p = provider(&server, None);
    let sink = RecordingProviderSink::default();
    let err = p
        .stream(
            &request("gpt-4o"),
            &sink,
            pawork_domain::CancellationToken::new(),
        )
        .await
        .expect_err("畸形 chunk 不得被 [DONE] 救回为成功");
    contract::assert_error_kind(
        &sink.events(),
        Some(&err),
        ProviderErrorKind::MalformedResponse,
    );
}

#[tokio::test]
async fn contract_error_envelope_fails_even_if_done_follows() {
    let server = MockServer::start().await;
    mount_chat_ok(
        &server,
        common::sse_body(&[
            r#"{"error":{"code":"upstream_error","message":"upstream-private-secret"}}"#,
        ]),
    )
    .await;
    let sink = RecordingProviderSink::default();
    let error = provider(&server, None)
        .stream(&request("gpt-4o"), &sink, CancellationToken::new())
        .await
        .expect_err("错误帧必须终止流");
    assert_eq!(error.kind, ProviderErrorKind::Unknown);
    assert_eq!(
        error.message,
        "chat completions stream error (code=upstream_error)"
    );
    assert!(
        matches!(sink.events().last(), Some(ProviderStreamEvent::Error(emitted)) if emitted == &error)
    );
}

#[tokio::test]
async fn contract_reconnect_after_interrupted_stream() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string("data: {\"choices\":[{\"delta\":{\"content\":\"cut\"}}]}\n\n"),
        )
        .mount(&server)
        .await;

    let p = provider(&server, None);
    let first_sink = RecordingProviderSink::default();
    let first_error = p
        .stream(&request("gpt-4o"), &first_sink, CancellationToken::new())
        .await
        .expect_err("首次断流应失败");
    contract::assert_error_kind(
        &first_sink.events(),
        Some(&first_error),
        ProviderErrorKind::StreamInterrupted,
    );

    server.reset().await;
    mount_chat_ok(
        &server,
        common::sse_body(&[
            r#"{"choices":[{"delta":{"content":"reconnected"}}]}"#,
            r#"{"choices":[{"delta":{},"finish_reason":"stop"}]}"#,
        ]),
    )
    .await;
    let second_sink = RecordingProviderSink::default();
    let summary = p
        .stream(&request("gpt-4o"), &second_sink, CancellationToken::new())
        .await
        .expect("断流后的下一次连接应成功");

    assert_eq!(summary.stop_reason, StopReason::Completed);
    contract::assert_text_stream(&second_sink.events());
}

#[tokio::test]
async fn contract_done_without_finish_reason_is_completed() {
    let body = common::sse_body(&[r#"{"choices":[{"delta":{"content":"done"}}]}"#]);
    let (base_url, release, server) = spawn_held_open_sse(body);
    let p = provider_at(base_url, None);
    let sink = RecordingProviderSink::default();
    let result = tokio::time::timeout(
        Duration::from_secs(3),
        p.stream(&request("gpt-4o"), &sink, CancellationToken::new()),
    )
    .await;
    drop(release);
    let summary = result
        .expect("收到 [DONE] 后无须等待 HTTP 连接关闭")
        .expect("[DONE] 应正常结束");

    server
        .join()
        .expect("stream server thread")
        .expect("stream server IO");
    assert_eq!(summary.stop_reason, StopReason::Completed);
    assert_eq!(summary.response_id.as_deref(), Some("trace-1"));
}

#[tokio::test]
async fn contract_responses_completion_does_not_wait_for_eof() {
    let mut body = common::responses_text_stream_body("resp_held", &["done"], (3, 2));
    body.push_str("data: not-json");
    let (base_url, release, server) = spawn_held_open_sse(body);
    let mut config = ResponsesTransportConfig::new(base_url, "test");
    config.http = pawork_providers::net::http::HttpClientConfig::builder()
        .disable_system_proxy()
        .build();
    let transport = ResponsesTransport::new(
        config,
        ResolvedCredential::new(CredentialKind::ApiKey, "sk-test"),
    )
    .expect("construct Responses transport");
    let sink = RecordingProviderSink::default();
    let result = tokio::time::timeout(
        Duration::from_secs(3),
        transport.stream(&request("gpt-4o"), &sink, CancellationToken::new()),
    )
    .await;
    drop(release);
    let summary = result
        .expect("response.completed 后无须等待 HTTP 连接关闭")
        .expect("response.completed 应正常结束");

    server
        .join()
        .expect("stream server thread")
        .expect("stream server IO");
    assert_eq!(summary.stop_reason, StopReason::Completed);
    assert_eq!(summary.response_id.as_deref(), Some("resp_held"));
    assert_eq!(summary.usage.input_tokens, 3);
    assert_eq!(summary.usage.output_tokens, 2);
}

#[cfg(feature = "anthropic")]
#[tokio::test]
async fn contract_anthropic_completion_does_not_wait_for_eof() {
    let mut body = common::sse_frames(&[
        r#"{"type":"message_start","message":{"id":"msg_held","usage":{"input_tokens":3,"output_tokens":1}}}"#,
        r#"{"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":2}}"#,
        r#"{"type":"message_stop"}"#,
    ]);
    body.push_str("data: not-json");
    let (base_url, release, server) = spawn_held_open_sse(body);
    let mut config = AnthropicConfig::new(base_url).with_provider_id("test");
    config.http = pawork_providers::net::http::HttpClientConfig::builder()
        .disable_system_proxy()
        .build();
    let provider = AnthropicProvider::new(
        config,
        Some(ResolvedCredential::new(
            CredentialKind::ApiKey,
            "sk-ant-test",
        )),
    )
    .expect("construct Anthropic provider");
    let sink = RecordingProviderSink::default();
    let result = tokio::time::timeout(
        Duration::from_secs(3),
        provider.stream(
            &request("claude-3-5-sonnet"),
            &sink,
            CancellationToken::new(),
        ),
    )
    .await;
    drop(release);
    let summary = result
        .expect("message_stop 后无须等待 HTTP 连接关闭")
        .expect("message_stop 应正常结束");

    server
        .join()
        .expect("stream server thread")
        .expect("stream server IO");
    assert_eq!(summary.stop_reason, StopReason::Completed);
    assert_eq!(summary.response_id.as_deref(), Some("msg_held"));
    assert_eq!(summary.usage.input_tokens, 3);
    assert_eq!(summary.usage.output_tokens, 2);
}

#[tokio::test]
async fn contract_partial_json_tool_arguments() {
    let server = MockServer::start().await;
    // tool arguments 被切成不完整的 JSON 片段，最后用 finish 闭合
    let body = common::sse_body(&[
        r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c1","function":{"name":"read","arguments":"{\"path\":"}}]} }]}"#,
        r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"a.txt\"}"}}]} }]}"#,
        r#"{"choices":[{"delta":{},"finish_reason":"tool_calls"}]}"#,
    ]);
    mount_chat_ok(&server, body).await;

    let p = provider(&server, None);
    let sink = RecordingProviderSink::default();
    p.stream(
        &request("gpt-4o"),
        &sink,
        pawork_domain::CancellationToken::new(),
    )
    .await
    .expect("stream ok");
    // 事件流里应有 ArgumentsDelta 两段
    let arg_deltas: Vec<_> = sink
        .events()
        .iter()
        .filter_map(|e| match e {
            pawork_domain::ProviderStreamEvent::ToolCallArgumentsDelta { json, .. } => {
                Some(json.clone())
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        arg_deltas,
        vec!["{\"path\":".to_string(), "\"a.txt\"}".to_string()]
    );
    contract::assert_single_tool_call(&sink.events());
}

#[tokio::test]
async fn contract_list_models() {
    let server = MockServer::start().await;
    let p = provider(&server, None);
    for (payload, expected_count) in [
        (
            serde_json::json!({"data": [{"id": "gpt-4o"}, {"id": "llama-3"}]}),
            Some(2),
        ),
        (serde_json::json!({"data": []}), Some(0)),
        (serde_json::json!({}), None),
        (serde_json::json!({"data": null}), None),
        (serde_json::json!({"data": [], "has_more": true}), None),
        (serde_json::json!({"data": {}}), None),
        (serde_json::json!({"data": [{}]}), None),
        (serde_json::json!({"data": [{"id": ""}]}), None),
    ] {
        server.reset().await;
        Mock::given(method("GET"))
            .and(path("/models"))
            .and(header("authorization", "Bearer sk-test"))
            .respond_with(ResponseTemplate::new(200).set_body_json(payload))
            .expect(1)
            .mount(&server)
            .await;
        let result = p.list_models(None).await;
        if let Some(count) = expected_count {
            let models = result.expect("valid list");
            assert_eq!(models.len(), count);
            for model in models {
                assert_eq!(model.context_window_tokens, 0);
                assert_eq!(model.max_output_tokens, 0);
                assert!(!model.capabilities.tool_calls);
            }
        } else {
            assert_eq!(result.unwrap_err().kind, ProviderErrorKind::InvalidRequest);
        }
        server.verify().await;
    }
    // 远端纯文本 / 显式 false 必须收窄静态视觉能力；未接线搜索不能被目录授予。
    server.reset().await;
    Mock::given(method("GET"))
        .and(path("/models"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({"data":[
                {"id":"qwen3.8-max", "input_modalities":["text"], "supports_web_search":true},
                {"id":"remote-vision", "input_modalities":["text","image"]},
                {"id":"remote-disabled", "supports_image_in":false, "input_modalities":["image"]},
                {"id":"mimo-v2.5"},
                {"id":"hy3"},
                {"id":"wan2.7-image", "supports_image_in":false}
            ]})),
        )
        .expect(1)
        .mount(&server)
        .await;
    let mut config = OpenAiCompatibleConfig::new(server.uri()).with_provider_id("qwen-token-plan");
    config.http = pawork_providers::net::http::HttpClientConfig::builder()
        .disable_system_proxy()
        .build();
    let provider = OpenAiCompatibleProvider::new(config, None).unwrap();
    let models = provider.list_models(None).await.unwrap();
    assert_eq!(
        models
            .iter()
            .map(|model| model.capabilities.image_input)
            .collect::<Vec<_>>(),
        // 远端完全未声明模态时按 VISION-2 默认表回填（mimo-v2.5 官方全模态；
        // hy3 官方 text-only，回填不改变）。
        [false, true, false, true, false, false]
    );
    let generator = models
        .iter()
        .find(|model| model.id.as_str() == "wan2.7-image")
        .unwrap();
    assert!(generator.capabilities.image_output);
    assert!(!generator.capabilities.text);
    assert!(models
        .iter()
        .all(|model| model.capabilities.hosted_tool_tags.is_empty()));
    server.verify().await;
}

#[tokio::test]
async fn contract_list_models_rejects_oversized_json() {
    let server = MockServer::start().await;
    let body = format!(r#"{{"data":[],"padding":"{}"}}"#, "x".repeat(1024 * 1024));
    Mock::given(method("GET"))
        .and(path("/models"))
        .respond_with(ResponseTemplate::new(200).set_body_string(body))
        .expect(1)
        .mount(&server)
        .await;

    let error = provider(&server, None)
        .list_models(None)
        .await
        .expect_err("JSON 目录不得绕过统一的 1 MiB 读取上限");
    assert_eq!(error.kind, ProviderErrorKind::MalformedResponse);
    assert_eq!(error.message, "JSON response exceeds buffer limit");
    server.verify().await;
}

#[tokio::test]
async fn contract_no_authorization_when_credential_none() {
    let server = MockServer::start().await;
    let body = common::chat_minimal_ok_body();
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .and(NoAuthorizationHeader)
        .and(header("x-trace-id", "trace-1"))
        .and(body_partial_json(serde_json::json!({
            "stream_options": { "include_usage": true }
        })))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(body),
        )
        .mount(&server)
        .await;

    let mut config = OpenAiCompatibleConfig::new(server.uri()).with_provider_id("test");
    config.http = pawork_providers::net::http::HttpClientConfig::builder()
        .disable_system_proxy()
        .build();
    let p = OpenAiCompatibleProvider::new(config, None).expect("构造 adapter");
    let sink = RecordingProviderSink::default();
    p.stream(
        &request("gpt-4o"),
        &sink,
        pawork_domain::CancellationToken::new(),
    )
    .await
    .expect("credential=None 应能完成流式请求");
    contract::assert_text_stream(&sink.events());
}

#[tokio::test]
async fn image_json_response_maps_content_usage_and_completes_once() {
    let server = MockServer::start().await;
    for (prompt, envelope) in [("qwen", true), ("openai", false)] {
        let choice = serde_json::json!({"message":{"role":"assistant","content":[
            {"type":"text","text":"generated"},
            {"type":"image","image":"https://images.example/one.png"},
            {"type":"image_url","image_url":{"url":"https://images.example/two.png"}}
        ]},"finish_reason":"stop"});
        let mut response =
            serde_json::json!({"choices":[choice],"usage":{"input_tokens":7,"output_tokens":2}});
        if envelope {
            response = serde_json::json!({"output":{"choices":response["choices"],"finished":true},"usage":response["usage"]});
        }
        Mock::given(method("POST")).and(path("/v1/chat/completions"))
            .and(body_partial_json(serde_json::json!({"stream":false,"messages":[{"role":"user","content":[{"type":"text","text":prompt}]}]})))
            .respond_with(ResponseTemplate::new(200).set_body_json(response)).expect(1).mount(&server).await;
        let provider = provider_at(format!("{}/v1", server.uri()), None);
        let mut input = request("wan2.7-image");
        input.messages = vec![user(prompt)];
        let sink = RecordingProviderSink::default();
        let summary = provider
            .stream(&input, &sink, CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(summary.stop_reason, StopReason::Completed);
        assert_eq!(summary.usage.input_tokens, 7);
        assert_eq!(summary.usage.output_tokens, 2);
        let events = sink.events();
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, ProviderStreamEvent::ImageOutput { .. }))
                .count(),
            2
        );
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, ProviderStreamEvent::ResponseCompleted(_)))
                .count(),
            1
        );
        assert!(events
            .iter()
            .any(|e| matches!(e, ProviderStreamEvent::UsageUpdated(u) if u.input_tokens == 7)));
    }
    assert!(server.received_requests().await.unwrap().iter().all(|r| {
        let body: serde_json::Value = serde_json::from_slice(&r.body).unwrap();
        body.get("stream_options").is_none()
    }));
}

#[tokio::test]
async fn image_json_response_rejects_incomplete_invalid_and_oversized_results() {
    let server = MockServer::start().await;
    let image = serde_json::json!({"choices":[{"message":{"content":[{"type":"image","image":"https://images.example/ok.png"}]},"finish_reason":"stop"}]});
    let mut unfinished = image.clone();
    unfinished["finished"] = false.into();
    let mut truncated = image.clone();
    truncated["choices"][0]["finish_reason"] = "length".into();
    let mut unmarked = image.clone();
    unmarked["choices"][0]
        .as_object_mut()
        .unwrap()
        .remove("finish_reason");
    let mut credentials = image.clone();
    credentials["choices"][0]["message"]["content"][0]["image"] =
        "https://upstream-private-secret@images.example/ok.png".into();
    let cases = vec![
        serde_json::json!({"code":"DataInspectionFailed","message":"upstream-private-secret"})
            .to_string(),
        unfinished.to_string(),
        truncated.to_string(),
        unmarked.to_string(),
        credentials.to_string(),
        serde_json::json!({"choices":[{"message":{"content":"no image"},"finish_reason":"stop"}]})
            .to_string(),
        serde_json::json!({"padding":"x".repeat(1024*1024)}).to_string(),
        "invalid upstream-private-secret JSON".into(),
    ];
    for (i, response) in cases.into_iter().enumerate() {
        let prompt = format!("case-{i}");
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .and(body_partial_json(
                serde_json::json!({"messages":[{"content":[{"type":"text","text":prompt}]}]}),
            ))
            .respond_with(ResponseTemplate::new(200).set_body_string(response))
            .expect(1)
            .mount(&server)
            .await;
        let mut input = request("wan2.7-image");
        input.messages = vec![user(&prompt)];
        let sink = RecordingProviderSink::default();
        let error = provider_at(format!("{}/v1", server.uri()), None)
            .stream(&input, &sink, CancellationToken::new())
            .await
            .unwrap_err();
        assert!(!error.to_string().contains("upstream-private-secret"));
        assert!(!sink.events().iter().any(|e| matches!(
            e,
            ProviderStreamEvent::ImageOutput { .. } | ProviderStreamEvent::ResponseCompleted(_)
        )));
    }
}
