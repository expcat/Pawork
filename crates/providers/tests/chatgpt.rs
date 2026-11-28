use pawork_domain::{
    CancellationToken, ContentPart, Message, MessageId, MessageMetadata, MessageRole, ModelId,
    StopReason, TextContent,
};
use pawork_domain::{
    CanonicalModelRequest, CredentialKind, ModelProvider, PromptCachePreference, ProviderErrorKind,
    ProviderStreamEvent, RequestBudget, ResolvedCredential, ResponseFormat, TokenUsage, ToolChoice,
};
use pawork_providers::net::http::HttpClientConfig;
use pawork_providers::{ChatGptConfig, ChatGptProvider};
use pawork_testkit::RecordingProviderSink;
use std::collections::BTreeMap;
use wiremock::matchers::{body_partial_json, header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

mod common;

fn request() -> CanonicalModelRequest {
    CanonicalModelRequest {
        session_id: Some(pawork_domain::SessionId::from("session-other-provider")),
        request_id: pawork_domain::RequestId::new("r1"),
        model: ModelId::new("codex-test"),
        messages: vec![Message {
            id: MessageId::new("m1"),
            role: MessageRole::User,
            content: vec![ContentPart::Text(TextContent { text: "hi".into() })],
            metadata: MessageMetadata::default(),
        }],
        tools: Vec::new(),
        hosted_tools: Vec::new(),
        extensions: Vec::new(),
        tool_choice: ToolChoice::Auto,
        thinking: None,
        reasoning: None,
        temperature: None,
        max_output_tokens: Some(128),
        stop_sequences: Vec::new(),
        response_format: ResponseFormat::Text,
        prompt_cache: PromptCachePreference::Automatic,
        budget: RequestBudget::default(),
        provider_options: BTreeMap::new(),
        trace_id: Some("trace-1".into()),
    }
}

fn provider(server: &MockServer) -> ChatGptProvider {
    let mut config = ChatGptConfig::new("acct-test").with_base_url(server.uri());
    config.client_version = "1.2.3".into();
    config.http = HttpClientConfig::builder().disable_system_proxy().build();
    ChatGptProvider::new(
        config,
        Some(ResolvedCredential::new(
            CredentialKind::OAuthBearer,
            "oauth-test",
        )),
    )
    .unwrap()
}

#[tokio::test]
async fn oauth_headers_models_and_responses_path_are_wired() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/models"))
        .and(query_param("client_version", "1.2.3"))
        .and(header("authorization", "Bearer oauth-test"))
        .and(header("chatgpt-account-id", "acct-test"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "models": [{"slug": "codex-test", "display_name": "Codex Test", "context_window": 200000}]
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/responses"))
        .and(header("authorization", "Bearer oauth-test"))
        .and(header("chatgpt-account-id", "acct-test"))
        .and(header("originator", "codex_cli_rs"))
        .and(body_partial_json(serde_json::json!({
            "model": "codex-test",
            "stream": true,
            "store": false
        })))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(common::responses_text_stream_body(
                    "resp_1",
                    &["hello"],
                    (3, 1),
                )),
        )
        .expect(1)
        .mount(&server)
        .await;

    let provider = provider(&server);
    let models = provider.list_models(None).await.unwrap();
    assert_eq!(models[0].id.as_str(), "codex-test");
    let sink = RecordingProviderSink::default();
    let summary = provider
        .stream(&request(), &sink, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(summary.stop_reason, StopReason::Completed);
    assert_eq!(summary.response_id.as_deref(), Some("resp_1"));
    assert!(server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .all(|request| !request.headers.contains_key("x-opencode-session")));
    server.verify().await;
}

#[tokio::test]
async fn incomplete_response_emits_cached_usage_before_completion() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/responses"))
        .respond_with(
            ResponseTemplate::new(200).set_body_string(common::sse_frames(&[concat!(
                r#"{"type":"response.incomplete","response":{"id":"resp_1","status":"incomplete","#,
                r#""incomplete_details":{"reason":"max_output_tokens"},"#,
                r#""usage":{"input_tokens":9,"output_tokens":4,"#,
                r#""input_tokens_details":{"cached_tokens":3,"cache_write_tokens":2}}}}"#,
            )])),
        )
        .mount(&server)
        .await;

    let sink = RecordingProviderSink::default();
    let summary = provider(&server)
        .stream(&request(), &sink, CancellationToken::new())
        .await
        .expect("stream ok");
    assert_eq!(summary.stop_reason, StopReason::MaxTokens);
    assert_eq!(summary.response_id.as_deref(), Some("resp_1"));
    assert_eq!(
        summary.usage,
        TokenUsage {
            input_tokens: 9,
            output_tokens: 4,
            cache_read_tokens: 3,
            cache_write_tokens: 2,
        }
    );
    assert!(matches!(
        sink.events().as_slice(),
        [ProviderStreamEvent::UsageUpdated(usage),
            ProviderStreamEvent::ResponseCompleted(StopReason::MaxTokens)] if usage == &summary.usage
    ));
}

#[tokio::test]
async fn malformed_responses_event_fails_even_if_completion_follows() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/responses"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(concat!(
                    "data: not-json\n\n",
                    "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\"}}\n\n"
                )),
        )
        .expect(1)
        .mount(&server)
        .await;

    let error = provider(&server)
        .stream(
            &request(),
            &RecordingProviderSink::default(),
            CancellationToken::new(),
        )
        .await
        .expect_err("malformed event must terminate the stream");
    assert_eq!(error.kind, ProviderErrorKind::MalformedResponse);
    assert!(server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .all(|request| !request.headers.contains_key("x-opencode-session")));
    server.verify().await;
}
