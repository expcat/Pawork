use super::*;
use pawork_testkit::{MockProvider, MockScript};

fn naming_mock_provider(scripts: Vec<MockScript>) -> MockProvider {
    MockProvider::sequence(scripts).with_models(vec![pawork_domain::ModelDefinition {
        id: pawork_domain::ModelId::from("model-1"),
        display_name: "model-1".into(),
        context_window_tokens: 0,
        max_output_tokens: 0,
        capabilities: pawork_domain::ModelCapabilities {
            text: true,
            ..Default::default()
        },
    }])
}

async fn assert_session_title(
    adapter: &GuiHostAdapter,
    session: &pawork_domain::SessionId,
    expected: &str,
) {
    let response = adapter
        .command(&command_envelope(AppCommand::SessionOpen {
            session_id: session.clone(),
        }))
        .await
        .expect("session open");
    let AppResponse::Data(data) = response else {
        panic!("SessionOpen must return data: {response:?}");
    };
    assert_eq!(data["title"].as_str(), Some(expected), "{data}");
}

#[tokio::test]
async fn run_success_auto_titles_placeholder_session_and_broadcasts() {
    let dir = tempfile::tempdir().expect("store");
    let (store, _) = pawork_storage::session::SessionStore::open(dir.path().join("session.db"))
        .await
        .expect("store");
    let provider = naming_mock_provider(vec![
        MockScript::new().text("ok").complete(),
        // 命名输出带前后空白与第二行：必须 trim 取首个非空行。
        MockScript::new()
            .text("  帮我修登录 bug\n多余的第二行\n")
            .complete(),
    ]);
    let mut core = AppCore::from_parts(
        Arc::new(provider),
        None,
        pawork_domain::ModelId::from("model-1"),
        pawork_domain::ProviderId::from("mock"),
        Some(store),
    );
    core.config.naming_provider = Some("mock".into());
    core.config.naming_model = Some("model-1".into());
    let session = core.create_session("New session").await.expect("session");
    let adapter = GuiHostAdapter::new(Arc::new(core));
    let mut events = adapter.subscribe_events();
    let response = adapter
        .command(&command_envelope(AppCommand::RunStart {
            session_id: session.clone(),
            user_message: "登录页 500 了，帮我看看".into(),
            model: None,
            provider: None,
            profile: None,
            effort: None,
            attachment_ids: Vec::new(),
            web_search: None,
            video_urls: Vec::new(),
        }))
        .await
        .expect("run accepted");
    let AppResponse::Accepted {
        run_id: Some(run_id),
        ..
    } = response
    else {
        panic!("RunStart must be accepted: {response:?}");
    };
    wait_run_completed(&mut events, &run_id).await;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let envelope = tokio::time::timeout_at(deadline, events.recv())
            .await
            .expect("naming should broadcast SessionMetaChanged")
            .expect("event channel");
        if let AppEvent::SessionMetaChanged {
            session_id,
            title,
            archived,
        } = &envelope.payload
        {
            assert_eq!(session_id, &session);
            assert_eq!(title, "帮我修登录 bug");
            assert!(!archived);
            break;
        }
    }
    assert_session_title(&adapter, &session, "帮我修登录 bug").await;
}

#[tokio::test]
async fn auto_title_preserves_pending_approval_and_event_ledger() {
    let (mut core, _dir) = crate::testsupport::mock_core(Vec::new()).await;
    core.provider = Arc::new(naming_mock_provider(vec![MockScript::new()
        .text("保留审批的标题")
        .complete()]));
    core.config.naming_provider = Some("mock".into());
    core.config.naming_model = Some("model-1".into());
    let session = core.create_session("New session").await.expect("session");
    let run = RunId::from("run-before-naming");
    let mut sequence = core.next_sequence(&session).await.expect("sequence");
    core.append_payload(
        &session,
        &run,
        &mut sequence,
        AgentEvent::MessageCommitted {
            message: crate::testsupport::user_hello(),
        },
    )
    .await
    .expect("user message");
    // 成功回合的命名任务延后调度时，下一回合可能已在等审批。
    super::approval::append_waiting_write(
        &core,
        &session,
        &run,
        &pawork_domain::ToolCallId::from("call-next"),
        "pending-next",
        sequence,
    )
    .await;
    let store = core.store().expect("store").clone();
    let before = store.replay_events(&session, 1, 64).await.expect("events");
    let adapter = GuiHostAdapter::new(Arc::new(core));
    crate::gui_host::auto_title::auto_title_after_successful_run(
        Arc::clone(&adapter.core),
        Arc::clone(&adapter.bus),
        adapter.instance.clone(),
        session.clone(),
    )
    .await;
    assert_session_title(&adapter, &session, "保留审批的标题").await;
    assert_eq!(
        store.replay_events(&session, 1, 64).await.expect("events"),
        before
    );
    let snapshot = store.projection_snapshot(&session).await.expect("snapshot");
    assert_eq!(snapshot.tool_calls[0].state, "waiting_for_approval");
}

#[tokio::test]
async fn auto_title_releases_core_and_respects_manual_rename_or_role_clear() {
    use pawork_domain::{
        CanonicalModelRequest, ModelDefinition, ModelProvider, ModelResponseSummary, ProviderError,
        ProviderEventSink, ProviderId, ResolvedCredential,
    };
    struct PausedTitle {
        provider: MockProvider,
        session_id: std::sync::Mutex<Option<SessionId>>,
        started: tokio::sync::Notify,
        resume: tokio::sync::Notify,
    }
    #[async_trait]
    impl ModelProvider for PausedTitle {
        fn id(&self) -> ProviderId {
            self.provider.id()
        }
        async fn list_models(
            &self,
            credential: Option<&ResolvedCredential>,
        ) -> Result<Vec<ModelDefinition>, ProviderError> {
            self.provider.list_models(credential).await
        }
        async fn stream(
            &self,
            request: &CanonicalModelRequest,
            sink: &dyn ProviderEventSink,
            cancel: CancellationToken,
        ) -> Result<ModelResponseSummary, ProviderError> {
            *self.session_id.lock().unwrap() = request.session_id.clone();
            self.started.notify_one();
            self.resume.notified().await;
            self.provider.stream(request, sink, cancel).await
        }
    }
    for manual_rename in [true, false] {
        let (mut core, _dir) = crate::testsupport::mock_core(Vec::new()).await;
        let provider = Arc::new(PausedTitle {
            provider: naming_mock_provider(vec![MockScript::new().text("过期自动标题").complete()]),
            session_id: Default::default(),
            started: Default::default(),
            resume: Default::default(),
        });
        core.provider = provider.clone();
        core.config.naming_provider = Some("mock".into());
        core.config.naming_model = Some("model-1".into());
        let session = core.create_session("New session").await.expect("session");
        let mut sequence = core.next_sequence(&session).await.expect("sequence");
        core.append_payload(
            &session,
            &RunId::from("finished"),
            &mut sequence,
            AgentEvent::MessageCommitted {
                message: crate::testsupport::user_hello(),
            },
        )
        .await
        .expect("message");
        let adapter = GuiHostAdapter::new(Arc::new(core));
        let mut events = adapter.subscribe_events();
        let naming = tokio::spawn(
            crate::gui_host::auto_title::auto_title_after_successful_run(
                Arc::clone(&adapter.core),
                Arc::clone(&adapter.bus),
                adapter.instance.clone(),
                session.clone(),
            ),
        );
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            provider.started.notified(),
        )
        .await
        .expect("naming started");
        assert_eq!(*provider.session_id.lock().unwrap(), Some(session.clone()));
        let mut locked =
            tokio::time::timeout(std::time::Duration::from_secs(1), adapter.core.write())
                .await
                .expect("naming must not hold Core across network I/O");
        if manual_rename {
            locked
                .rename_session(&session, "用户标题", 500)
                .await
                .expect("rename");
        } else {
            locked.config.naming_provider = None;
            locked.config.naming_model = None;
        }
        drop(locked);
        provider.resume.notify_one();
        tokio::time::timeout(std::time::Duration::from_secs(5), naming)
            .await
            .expect("naming finished")
            .expect("join");
        assert_session_title(
            &adapter,
            &session,
            if manual_rename {
                "用户标题"
            } else {
                "New session"
            },
        )
        .await;
        assert!(
            events.try_recv().is_err(),
            "stale naming must not broadcast"
        );
    }
}

#[tokio::test]
async fn auto_title_without_naming_config_skips_provider_call() {
    let dir = tempfile::tempdir().expect("store");
    let (store, _) = pawork_storage::session::SessionStore::open(dir.path().join("session.db"))
        .await
        .expect("store");
    let provider = naming_mock_provider(vec![MockScript::new().text("ok").complete()]);
    let core = AppCore::from_parts(
        Arc::new(provider.clone()),
        None,
        pawork_domain::ModelId::from("model-1"),
        pawork_domain::ProviderId::from("mock"),
        Some(store),
    );
    // 不配置 naming_provider / naming_model：不得调用命名模型。
    let session = core.create_session("New session").await.expect("session");
    let adapter = GuiHostAdapter::new(Arc::new(core));
    let mut events = adapter.subscribe_events();
    let response = adapter
        .command(&command_envelope(AppCommand::RunStart {
            session_id: session.clone(),
            user_message: "hello".into(),
            model: None,
            provider: None,
            profile: None,
            effort: None,
            attachment_ids: Vec::new(),
            web_search: None,
            video_urls: Vec::new(),
        }))
        .await
        .expect("run accepted");
    let AppResponse::Accepted {
        run_id: Some(run_id),
        ..
    } = response
    else {
        panic!("RunStart must be accepted: {response:?}");
    };
    wait_run_completed(&mut events, &run_id).await;
    wait_run_registry_drains(&adapter.runs(), &run_id).await;
    // 给错误的命名触发留出观察窗口后再断言。
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert_eq!(
        provider.calls().len(),
        1,
        "naming must not call the provider without naming config"
    );
    assert_session_title(&adapter, &session, "New session").await;
    // 手写配置也不能让纯生图模型进入命名执行路径。
    let naming = {
        let mut core = adapter.core.write().await;
        core.config.naming_provider = Some("mock".into());
        core.config.naming_model = Some("wan2.7-image".into());
        core.provider =
            Arc::new(
                provider
                    .clone()
                    .with_models(vec![pawork_domain::ModelDefinition {
                        id: "wan2.7-image".into(),
                        display_name: "Wan".into(),
                        context_window_tokens: 0,
                        max_output_tokens: 0,
                        capabilities: pawork_domain::ModelCapabilities {
                            image_output: true,
                            ..Default::default()
                        },
                    }]),
            );
        core.generate_session_title(&session, "hello")
    };
    assert!(matches!(
        naming.await,
        Err(crate::AppError::ModelNotText { .. })
    ));
    assert_eq!(
        provider.calls().len(),
        1,
        "non-text naming must not call the provider"
    );
}

#[tokio::test]
async fn auto_title_failure_keeps_placeholder_title() {
    let dir = tempfile::tempdir().expect("store");
    let (store, _) = pawork_storage::session::SessionStore::open(dir.path().join("session.db"))
        .await
        .expect("store");
    let provider = naming_mock_provider(vec![
        MockScript::new().text("ok").complete(),
        MockScript::new().fail(pawork_domain::ProviderError::new(
            pawork_domain::ProviderErrorKind::Timeout,
            "naming provider down",
        )),
    ]);
    let mut core = AppCore::from_parts(
        Arc::new(provider.clone()),
        None,
        pawork_domain::ModelId::from("model-1"),
        pawork_domain::ProviderId::from("mock"),
        Some(store),
    );
    core.config.naming_provider = Some("mock".into());
    core.config.naming_model = Some("model-1".into());
    let session = core.create_session("New session").await.expect("session");
    let adapter = GuiHostAdapter::new(Arc::new(core));
    let mut events = adapter.subscribe_events();
    let response = adapter
        .command(&command_envelope(AppCommand::RunStart {
            session_id: session.clone(),
            user_message: "hello".into(),
            model: None,
            provider: None,
            profile: None,
            effort: None,
            attachment_ids: Vec::new(),
            web_search: None,
            video_urls: Vec::new(),
        }))
        .await
        .expect("run accepted");
    let AppResponse::Accepted {
        run_id: Some(run_id),
        ..
    } = response
    else {
        panic!("RunStart must be accepted: {response:?}");
    };
    wait_run_completed(&mut events, &run_id).await;
    // 等命名尝试真实发生（第二次 provider 调用）再断言保留占位名。
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while provider.calls().len() < 2 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "naming attempt must reach the provider"
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    while let Ok(envelope) = events.try_recv() {
        assert!(
            !matches!(&envelope.payload, AppEvent::SessionMetaChanged { .. }),
            "failed naming must not broadcast: {:?}",
            envelope.payload
        );
    }
    assert_session_title(&adapter, &session, "New session").await;
}

#[tokio::test]
async fn run_start_expands_at_refs_into_separate_parts() {
    let workspace = tempfile::tempdir().expect("workspace");
    std::fs::write(
        workspace.path().join("ROADMAP.md"),
        "phase R8 wave D wiring\n",
    )
    .expect("roadmap");
    let dir = tempfile::tempdir().expect("store");
    let (store, _) = pawork_storage::session::SessionStore::open(dir.path().join("session.db"))
        .await
        .expect("store");
    let provider = MockProvider::sequence(vec![MockScript::new().text("ok").complete()]);
    let mut core = AppCore::from_parts(
        Arc::new(provider),
        None,
        pawork_domain::ModelId::from("model-1"),
        pawork_domain::ProviderId::from("mock"),
        Some(store),
    );
    core.attach_workspace(workspace.path())
        .expect("attach workspace");
    core.prime_extensions().await.expect("prime extensions");
    let session = core.create_session("at-ref").await.expect("session");
    let adapter = GuiHostAdapter::new(Arc::new(core));
    let mut events = adapter.subscribe_events();
    let response = adapter
        .command(&command_envelope(AppCommand::RunStart {
            session_id: session.clone(),
            user_message: "请展开 @ROADMAP 后回答".into(),
            model: None,
            provider: None,
            profile: None,
            effort: None,
            attachment_ids: Vec::new(),
            web_search: None,
            video_urls: Vec::new(),
        }))
        .await
        .expect("run accepted");
    let AppResponse::Accepted {
        run_id: Some(run_id),
        ..
    } = response
    else {
        panic!("RunStart must be accepted: {response:?}");
    };
    wait_run_completed(&mut events, &run_id).await;
    let (store, _) = pawork_storage::session::SessionStore::open(dir.path().join("session.db"))
        .await
        .expect("reopen store");
    let messages = store
        .projection_snapshot(&session)
        .await
        .expect("projection snapshot")
        .messages;
    let user = messages
        .iter()
        .rev()
        .find(|message| message.role == MessageRole::User)
        .expect("user message persisted");
    assert_eq!(user.content.len(), 2, "{:?}", user.content);
    match &user.content[0] {
        ContentPart::Text(text) => assert_eq!(text.text, "请展开 @ROADMAP 后回答"),
        other => panic!("first part must be the user text: {other:?}"),
    }
    match &user.content[1] {
        ContentPart::Text(text) => {
            assert!(text.text.contains("ROADMAP.md"), "{:?}", text.text);
            assert!(
                text.text.contains("phase R8 wave D wiring"),
                "{:?}",
                text.text
            );
        }
        other => panic!("second part must be the attachment: {other:?}"),
    }
}

#[tokio::test]
async fn run_start_expand_at_refs_failure_does_not_leave_active_run() {
    let workspace = tempfile::tempdir().expect("workspace");
    std::fs::write(
        workspace.path().join("ROADMAP.md"),
        "phase R8 wave D wiring\n",
    )
    .expect("roadmap");
    let dir = tempfile::tempdir().expect("store");
    let (store, _) = pawork_storage::session::SessionStore::open(dir.path().join("session.db"))
        .await
        .expect("store");
    let provider = MockProvider::sequence(vec![MockScript::new().text("ok").complete()]);
    let mut core = AppCore::from_parts(
        Arc::new(provider),
        None,
        pawork_domain::ModelId::from("model-1"),
        pawork_domain::ProviderId::from("mock"),
        Some(store),
    );
    core.attach_workspace(workspace.path())
        .expect("attach workspace");
    core.prime_extensions().await.expect("prime extensions");
    std::fs::remove_file(workspace.path().join("ROADMAP.md")).expect("remove indexed file");
    std::fs::create_dir(workspace.path().join("ROADMAP.md")).expect("replace with directory");
    let session = core.create_session("at-ref-fail").await.expect("session");
    let adapter = GuiHostAdapter::new(Arc::new(core));
    let error = adapter
        .command(&command_envelope(AppCommand::RunStart {
            session_id: session.clone(),
            user_message: "请展开 @ROADMAP 后回答".into(),
            model: None,
            provider: None,
            profile: None,
            effort: None,
            attachment_ids: Vec::new(),
            web_search: None,
            video_urls: Vec::new(),
        }))
        .await
        .expect_err("stale @file must fail closed");
    assert_eq!(error.code, "app_error", "{error:?}");
    assert_eq!(
        adapter.runs().active().len(),
        0,
        "failed expand must not leave a ghost run"
    );
}

#[tokio::test]
async fn run_start_without_at_token_passes_single_text_part() {
    let dir = tempfile::tempdir().expect("store");
    let (store, _) = pawork_storage::session::SessionStore::open(dir.path().join("session.db"))
        .await
        .expect("store");
    let provider = MockProvider::sequence(vec![MockScript::new().text("ok").complete()]);
    let core = AppCore::from_parts(
        Arc::new(provider),
        None,
        pawork_domain::ModelId::from("model-1"),
        pawork_domain::ProviderId::from("mock"),
        Some(store),
    );
    let session = core.create_session("plain-turn").await.expect("session");
    let adapter = GuiHostAdapter::new(Arc::new(core));
    let mut events = adapter.subscribe_events();
    let response = adapter
        .command(&command_envelope(AppCommand::RunStart {
            session_id: session.clone(),
            user_message: "plain turn without refs".into(),
            model: None,
            provider: None,
            profile: None,
            effort: None,
            attachment_ids: Vec::new(),
            web_search: None,
            video_urls: Vec::new(),
        }))
        .await
        .expect("run accepted");
    let AppResponse::Accepted {
        run_id: Some(run_id),
        ..
    } = response
    else {
        panic!("RunStart must be accepted: {response:?}");
    };
    wait_run_completed(&mut events, &run_id).await;
    let (store, _) = pawork_storage::session::SessionStore::open(dir.path().join("session.db"))
        .await
        .expect("reopen store");
    let messages = store
        .projection_snapshot(&session)
        .await
        .expect("projection snapshot")
        .messages;
    let user = messages
        .iter()
        .rev()
        .find(|message| message.role == MessageRole::User)
        .expect("user message persisted");
    assert_eq!(user.content.len(), 1, "{:?}", user.content);
    match &user.content[0] {
        ContentPart::Text(text) => assert_eq!(text.text, "plain turn without refs"),
        other => panic!("single part must be the user text: {other:?}"),
    }
}

#[tokio::test]
async fn host_shutdown_drains_run_and_releases_core_after_persisting_cancellation() {
    let (mut core, dir) = crate::testsupport::mock_core(Vec::new()).await;
    let provider = MockProvider::sequence(vec![MockScript::new().wait_for_cancellation()]);
    core.provider = Arc::new(provider.clone());
    let session = core.create_session("host shutdown").await.expect("session");
    let core = Arc::new(tokio::sync::RwLock::new(core));
    let adapter = GuiHostAdapter::from_locked(Arc::clone(&core), Arc::new(GuiApprovalHost::new()));
    let response = adapter
        .command(&command_envelope(AppCommand::RunStart {
            session_id: session.clone(),
            user_message: "wait for shutdown".into(),
            model: None,
            provider: None,
            profile: None,
            effort: None,
            attachment_ids: Vec::new(),
            web_search: None,
            video_urls: Vec::new(),
        }))
        .await
        .expect("run accepted");
    let AppResponse::Accepted {
        run_id: Some(run), ..
    } = response
    else {
        panic!("run must be accepted");
    };
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while provider.calls().is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("provider started");
    let runs = adapter.runs();
    tokio::time::timeout(std::time::Duration::from_secs(2), runs.shutdown())
        .await
        .expect("shutdown must drain")
        .expect("run task");
    assert!(runs.active().is_empty());
    drop(adapter);
    let core =
        Arc::try_unwrap(core).unwrap_or_else(|_| panic!("all Core holders must be released"));
    let core = core.into_inner();
    let tasks = core.tasks_list();
    assert_eq!(tasks.len(), 1);
    assert!(tasks
        .iter()
        .all(|task| task.status == pawork_domain::TaskStatus::Canceled));
    core.shutdown().await.expect("Core shutdown");
    let (store, _) = pawork_storage::session::SessionStore::open(dir.path().join("session.db"))
        .await
        .expect("reopen");
    let events = store
        .replay_events(&session, 1, 256)
        .await
        .expect("persisted events");
    assert_eq!(
        events
            .iter()
            .filter(|event| event.run_id == run
                && matches!(event.payload, AgentEvent::RunCancelled { .. }))
            .count(),
        1
    );
    store.shutdown().await.expect("store shutdown");
}

#[tokio::test]
async fn run_start_reports_run_and_registry_drains_after_completion() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (store, _) = pawork_storage::session::SessionStore::open(dir.path().join("session.db"))
        .await
        .expect("store");
    let provider = MockProvider::sequence(vec![MockScript::new().wait_for_cancellation()]);
    let core = AppCore::from_parts(
        Arc::new(provider),
        None,
        pawork_domain::ModelId::from("model-1"),
        pawork_domain::ProviderId::from("mock"),
        Some(store),
    );
    let session = core.create_session("gui-cancel").await.expect("session");
    let adapter = GuiHostAdapter::new(Arc::new(core));
    let runs = adapter.runs();
    let host: Arc<dyn GuiHost> = Arc::new(adapter);
    let response = host
        .command(&command_envelope(AppCommand::RunStart {
            session_id: session.clone(),
            user_message: "another turn".into(),
            model: None,
            provider: None,
            profile: None,
            effort: None,
            attachment_ids: Vec::new(),
            web_search: None,
            video_urls: Vec::new(),
        }))
        .await
        .expect("run accepted");
    let AppResponse::Accepted {
        run_id: Some(run), ..
    } = response
    else {
        panic!("run start must report the run id");
    };
    assert!(runs.contains(&run));

    let cancel_response = host
        .command(&command_envelope(AppCommand::RunCancel {
            run_id: run.clone(),
        }))
        .await
        .expect("cancel accepted");
    assert!(matches!(cancel_response, AppResponse::Accepted { .. }));
    for _ in 0..100 {
        if !runs.contains(&run) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(
        !runs.contains(&run),
        "registry must drain after the run finishes"
    );
}

#[tokio::test]
async fn run_start_provider_failure_broadcasts_single_terminal_without_synthetic() {
    // engine fail 路径：Err 返回前已经 sink 广播 RunChanged{Failed}，
    // 宿主不得再补发合成终态对（幽灵 "Run failed" + run.failed）。
    let dir = tempfile::tempdir().expect("tempdir");
    let (store, _) = pawork_storage::session::SessionStore::open(dir.path().join("session.db"))
        .await
        .expect("store");
    let provider = MockProvider::sequence(vec![MockScript::new().fail(
        pawork_domain::ProviderError::new(
            pawork_domain::ProviderErrorKind::Timeout,
            "scripted timeout",
        ),
    )]);
    let core = AppCore::from_parts(
        Arc::new(provider),
        None,
        pawork_domain::ModelId::from("model-1"),
        pawork_domain::ProviderId::from("mock"),
        Some(store),
    );
    let session = core
        .create_session("gui-fail-terminal")
        .await
        .expect("session");
    let adapter = GuiHostAdapter::new(Arc::new(core));
    let runs = adapter.runs();
    let mut events = adapter.subscribe_events();
    let response = adapter
        .command(&command_envelope(AppCommand::RunStart {
            session_id: session.clone(),
            user_message: "fail this turn".into(),
            model: None,
            provider: None,
            profile: None,
            effort: None,
            attachment_ids: Vec::new(),
            web_search: None,
            video_urls: Vec::new(),
        }))
        .await
        .expect("run accepted");
    let AppResponse::Accepted {
        run_id: Some(run), ..
    } = response
    else {
        panic!("RunStart must be accepted: {response:?}");
    };
    wait_run_registry_drains(&runs, &run).await;
    let wire = drain_wire_events(&mut events);
    assert_eq!(
        terminal_states_for(&wire, &run),
        vec![RunState::Failed],
        "engine failure must broadcast exactly one terminal RunChanged: {wire:?}"
    );
    assert!(
        !has_run_failed_diagnostic(&wire),
        "host must not synthesize a duplicate run.failed after the engine terminal: {wire:?}"
    );
}

#[tokio::test]
async fn run_start_cancel_broadcasts_cancelled_without_synthetic_failed() {
    for via_task in [false, true] {
        assert_run_cancellation(via_task).await;
    }
}

async fn assert_run_cancellation(via_task: bool) {
    // cancel 路径：engine 广播 RunChanged{Cancelled} 后以 Err 收尾，
    // 宿主不得谎报合成 RunChanged{Failed}。
    let dir = tempfile::tempdir().expect("tempdir");
    let (store, _) = pawork_storage::session::SessionStore::open(dir.path().join("session.db"))
        .await
        .expect("store");
    let provider = MockProvider::sequence(vec![MockScript::new().wait_for_cancellation()]);
    let core = AppCore::from_parts(
        Arc::new(provider),
        None,
        pawork_domain::ModelId::from("model-1"),
        pawork_domain::ProviderId::from("mock"),
        Some(store),
    );
    let session = core
        .create_session("gui-cancel-terminal")
        .await
        .expect("session");
    let adapter = GuiHostAdapter::new(Arc::new(core));
    let mut events = adapter.subscribe_events();
    let response = adapter
        .command(&command_envelope(AppCommand::RunStart {
            session_id: session.clone(),
            user_message: "cancel this turn".into(),
            model: None,
            provider: None,
            profile: None,
            effort: None,
            attachment_ids: Vec::new(),
            web_search: None,
            video_urls: Vec::new(),
        }))
        .await
        .expect("run accepted");
    let AppResponse::Accepted {
        run_id: Some(run), ..
    } = response
    else {
        panic!("RunStart must be accepted: {response:?}");
    };
    let command = if via_task {
        let task_id = tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                if let Some(task) = adapter.core.read().await.tasks_list().first() {
                    break task.task_id.as_str().to_string();
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("agent task registered");
        AppCommand::TasksCancel { task_id }
    } else {
        AppCommand::RunCancel {
            run_id: run.clone(),
        }
    };
    let cancel_response = adapter
        .command(&command_envelope(command))
        .await
        .expect("cancel accepted");
    if via_task {
        assert!(
            matches!(cancel_response, AppResponse::Data(ref data) if data["cancelled"].as_array().is_some_and(|ids| ids.len() == 1))
        );
    } else {
        assert!(matches!(cancel_response, AppResponse::Accepted { .. }));
    }
    let mut wire = wait_host_run_task_settled(&adapter, &mut events, &run).await;
    wire.extend(drain_wire_events(&mut events));
    assert_eq!(
        terminal_states_for(&wire, &run),
        vec![RunState::Cancelled],
        "cancel must broadcast exactly one terminal RunChanged{{Cancelled}}: {wire:?}"
    );
    assert!(
        !has_run_failed_diagnostic(&wire),
        "host must not misreport a cancelled run as synthetic failed: {wire:?}"
    );
    // R-05：run 入口取消后，任务终态以真实 run 终态映射为 Canceled
    //（旧口径把 Err 一律记 Failed）。
    let core = adapter.core.read().await;
    let agent_tasks: Vec<_> = core
        .tasks_list()
        .into_iter()
        .filter(|task| task.task_kind == pawork_domain::TaskKind::Agent)
        .collect();
    assert_eq!(agent_tasks.len(), 1, "one agent task per run");
    assert_eq!(
        agent_tasks[0].status,
        pawork_domain::TaskStatus::Canceled,
        "cancelled run must map its agent task to Canceled"
    );
}

#[tokio::test]
async fn run_start_unapproved_plan_rejects_synchronously() {
    // R-19：计划闸门前移到接受边界——Draft plan 会话的 RunStart 同步拒绝
    //（plan_not_approved），不再先回 Accepted 再异步 Failed。
    let dir = tempfile::tempdir().expect("tempdir");
    let (store, _) = pawork_storage::session::SessionStore::open(dir.path().join("session.db"))
        .await
        .expect("store");
    let provider = MockProvider::sequence(vec![MockScript::new().text("unreachable").complete()]);
    let core = AppCore::from_parts(
        Arc::new(provider),
        None,
        pawork_domain::ModelId::from("model-1"),
        pawork_domain::ProviderId::from("mock"),
        Some(store),
    );
    let session = core.create_session("gui-plan-gate").await.expect("session");
    core.store()
        .expect("store")
        .append_event(
            pawork_storage::session::DEFAULT_BRANCH_ID,
            AgentEventEnvelope::new(
                pawork_domain::EventId::from("evt-plan-gate-1"),
                session.clone(),
                RunId::from("run-plan-seed"),
                pawork_domain::EventSequence::new(1),
                Timestamp::now(),
                AgentEvent::Plan(pawork_domain::PlanEvent::Created {
                    plan_id: pawork_domain::PlanId::from("plan-gate"),
                    version: pawork_domain::PlanVersionId::from("plan-gate-v1"),
                    title: "draft plan".into(),
                    steps: vec![pawork_domain::PlanStepSnapshot {
                        step_id: pawork_domain::PlanStepId::from("plan-gate-step-1"),
                        text: "draft step".into(),
                        status: pawork_domain::PlanStepStatus::Pending,
                    }],
                }),
            ),
        )
        .await
        .expect("seed draft plan");
    let adapter = GuiHostAdapter::new(Arc::new(core));
    let error = adapter
        .command(&command_envelope(AppCommand::RunStart {
            session_id: session.clone(),
            user_message: "blocked by plan gate".into(),
            model: None,
            provider: None,
            profile: None,
            effort: None,
            attachment_ids: Vec::new(),
            web_search: None,
            video_urls: Vec::new(),
        }))
        .await
        .expect_err("unapproved plan must reject synchronously");
    assert_eq!(error.code, "plan_not_approved", "{error:?}");
    assert!(
        adapter.runs().active().is_empty(),
        "synchronously rejected RunStart must not register an active run"
    );
    // 同步拒绝不落任何 run 行：投影中该会话无 runs 记录。
    let snapshot = adapter
        .core
        .read()
        .await
        .store()
        .expect("store")
        .projection_snapshot(&session)
        .await
        .expect("snapshot");
    assert!(
        snapshot.runs.is_empty(),
        "sync rejection must not persist any run row: {:?}",
        snapshot.runs
    );
}

#[tokio::test]
async fn run_terminal_gate_persists_run_failed_before_broadcast() {
    // 合成闸硬化主路径：engine 未报终态即死且 run 行已存在时，宿主先
    // 持久化真实 RunFailed（persist-first），再经正常映射补广播——
    // RunChanged{Failed} 携带真实持久化 sequence，不占合成号段；
    // run.failed 诊断保留。
    let dir = tempfile::tempdir().expect("tempdir");
    let (store, _) = pawork_storage::session::SessionStore::open(dir.path().join("session.db"))
        .await
        .expect("store");
    let provider = MockProvider::sequence(vec![MockScript::new().text("unreachable").complete()]);
    let core = AppCore::from_parts(
        Arc::new(provider),
        None,
        pawork_domain::ModelId::from("model-1"),
        pawork_domain::ProviderId::from("mock"),
        Some(store),
    );
    let session = core
        .create_session("gate-durable-seal")
        .await
        .expect("session");
    let run = RunId::from("run-gate-seal");
    core.store()
        .expect("store")
        .append_event(
            pawork_storage::session::DEFAULT_BRANCH_ID,
            AgentEventEnvelope::new(
                pawork_domain::EventId::from("evt-gate-seed-1"),
                session.clone(),
                run.clone(),
                pawork_domain::EventSequence::new(1),
                Timestamp::now(),
                AgentEvent::RunStarted {
                    trigger_message_id: MessageId::from("msg-gate-seal"),
                },
            ),
        )
        .await
        .expect("seed run without terminal");

    let adapter = GuiHostAdapter::new(Arc::new(core));
    let mut events = adapter.subscribe_events();
    let error = crate::AppError::EmptyTurn;
    {
        let core = adapter.core.read().await;
        super::super::handlers::run_start::seal_run_without_terminal(
            &core,
            &adapter.bus,
            adapter.instance.clone(),
            &session,
            &run,
            &error,
        )
        .await;
    }

    let persisted_sequence;
    {
        let core = adapter.core.read().await;
        let sealed = core
            .store()
            .expect("store")
            .replay_events(&session, 1, 100)
            .await
            .expect("replay");
        let last = sealed.last().expect("durable seal appended");
        persisted_sequence = last.sequence.value();
        match &last.payload {
            AgentEvent::RunFailed { error: context, .. } => {
                assert_eq!(context.category, pawork_domain::ErrorCategory::Internal);
                assert_eq!(context.message, error.to_string());
            }
            other => panic!("durable seal must append RunFailed: {other:?}"),
        }
    }

    let envelopes = drain_wire_envelopes(&mut events);
    let wire: Vec<AppEvent> = envelopes
        .iter()
        .map(|envelope| envelope.payload.clone())
        .collect();
    assert_eq!(
        terminal_states_for(&wire, &run),
        vec![RunState::Failed],
        "durable seal must broadcast exactly one terminal RunChanged{{Failed}}: {wire:?}"
    );
    let terminal_envelope = envelopes
        .iter()
        .find(|envelope| {
            matches!(
                &envelope.payload,
                AppEvent::RunChanged {
                    run_id: id,
                    state: RunState::Failed,
                } if id == &run
            )
        })
        .expect("terminal envelope");
    assert_eq!(
        terminal_envelope.stream_sequence, persisted_sequence,
        "terminal RunChanged must carry the persisted sequence: {envelopes:?}"
    );
    assert!(
        terminal_envelope.stream_sequence < super::bus::SYNTHETIC_SEQUENCE_BASE,
        "durable seal must not occupy the synthetic sequence space: {envelopes:?}"
    );
    assert!(
        has_run_failed_diagnostic(&wire),
        "run.failed diagnostic must survive the durable seal path: {wire:?}"
    );
}

#[tokio::test]
async fn run_start_switches_same_registry_model_and_unknown_fails_closed() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (store, _) = pawork_storage::session::SessionStore::open(dir.path().join("session.db"))
        .await
        .expect("store");
    let provider =
        MockProvider::sequence(vec![MockScript::new().text("hello from other").complete()])
            .with_models(vec![
                pawork_domain::ModelDefinition {
                    id: pawork_domain::ModelId::from("model-2"),
                    display_name: "Model 2".into(),
                    context_window_tokens: 8_000,
                    max_output_tokens: 1_024,
                    capabilities: pawork_domain::ModelCapabilities {
                        text: true,
                        ..Default::default()
                    },
                },
                pawork_domain::ModelDefinition {
                    id: "wan2.7-image".into(),
                    display_name: "Wan".into(),
                    context_window_tokens: 0,
                    max_output_tokens: 0,
                    capabilities: pawork_domain::ModelCapabilities {
                        image_output: true,
                        ..Default::default()
                    },
                },
            ]);
    let core = AppCore::from_parts(
        Arc::new(provider.clone()),
        None,
        pawork_domain::ModelId::from("model-1"),
        pawork_domain::ProviderId::from("mock"),
        Some(store),
    );
    let session = core.create_session("switch").await.expect("session");
    let adapter = GuiHostAdapter::new(Arc::new(core));
    let mut events = adapter.subscribe_events();
    let host: Arc<dyn GuiHost> = Arc::new(adapter);
    let accepted = host
        .command(&command_envelope(AppCommand::RunStart {
            session_id: session.clone(),
            user_message: "hi".into(),
            model: Some(pawork_domain::ModelId::from("model-2")),
            provider: None,
            profile: None,
            effort: None,
            attachment_ids: Vec::new(),
            web_search: None,
            video_urls: Vec::new(),
        }))
        .await
        .expect("same-registry model switch");
    // R-06：同 session 串行闸要求等首个 run 收尾后再发第二轮。
    let AppResponse::Accepted {
        run_id: Some(first_run),
        ..
    } = accepted
    else {
        panic!("first RunStart must be accepted: {accepted:?}");
    };
    wait_run_completed(&mut events, &first_run).await;

    let error = host
        .command(&command_envelope(AppCommand::RunStart {
            session_id: session.clone(),
            user_message: "generate".into(),
            model: Some("wan2.7-image".into()),
            provider: None,
            profile: None,
            effort: None,
            attachment_ids: Vec::new(),
            web_search: None,
            video_urls: Vec::new(),
        }))
        .await
        .expect_err("non-text model must fail closed before starting a run");
    assert_eq!(error.code, "model_not_text");
    assert_eq!(provider.calls().len(), 1);

    let error = host
        .command(&command_envelope(AppCommand::RunStart {
            session_id: session,
            user_message: "nope".into(),
            model: Some(pawork_domain::ModelId::from("missing-model")),
            provider: None,
            profile: None,
            effort: None,
            attachment_ids: Vec::new(),
            web_search: None,
            video_urls: Vec::new(),
        }))
        .await
        .expect_err("unknown model must fail closed");
    assert_eq!(error.code, "unknown_model");
}

#[test]
fn run_registry_cancel_flips_token() {
    let registry = GuiRunRegistry::new();
    let token = CancellationToken::new();
    registry.register(
        ActiveGuiRun {
            run_id: RunId::from("run-x"),
            session_id: SessionId::from("sess-x"),
            workspace_id: WorkspaceId::from("ws-default"),
            workspace_roots: Vec::new(),
            started_at_ms: 1,
        },
        token.clone(),
    );
    assert!(registry.cancel(&RunId::from("run-x")));
    assert!(token.is_cancelled());
    assert!(!registry.cancel(&RunId::from("run-missing")));
    assert_eq!(registry.active().len(), 0);
}

#[tokio::test]
async fn run_start_second_turn_includes_session_history() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (store, _) = pawork_storage::session::SessionStore::open(dir.path().join("session.db"))
        .await
        .expect("store");
    let provider = MockProvider::sequence(vec![
        MockScript::new().text("pong").complete(),
        MockScript::new().text("BLUE-PINE").complete(),
    ]);
    let core = AppCore::from_parts(
        Arc::new(provider),
        None,
        pawork_domain::ModelId::from("model-1"),
        pawork_domain::ProviderId::from("mock"),
        Some(store),
    );
    let session = core.create_session("history").await.expect("session");
    let db = dir.path().join("session.db");
    let adapter = GuiHostAdapter::new(Arc::new(core));
    let mut events = adapter.subscribe_events();

    async fn wait_completed(
        events: &mut tokio::sync::broadcast::Receiver<AppEventEnvelope>,
        run_id: &RunId,
    ) {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let envelope = tokio::time::timeout_at(deadline, events.recv())
                .await
                .expect("run should complete")
                .expect("event channel");
            if let AppEvent::RunChanged {
                run_id: id,
                state:
                    RunState::Completed | RunState::Failed | RunState::Cancelled | RunState::Interrupted,
            } = &envelope.payload
            {
                if id == run_id {
                    return;
                }
            }
        }
    }

    let first = adapter
        .command(&command_envelope(AppCommand::RunStart {
            session_id: session.clone(),
            user_message: "Remember the codeword BLUE-PINE. Reply with exactly one word: pong"
                .into(),
            model: None,
            provider: None,
            profile: None,
            effort: None,
            attachment_ids: Vec::new(),
            web_search: None,
            video_urls: Vec::new(),
        }))
        .await
        .expect("first run");
    let AppResponse::Accepted {
        run_id: Some(first_run),
        ..
    } = first
    else {
        panic!("first RunStart must report a run id: {first:?}");
    };
    wait_completed(&mut events, &first_run).await;

    let second = adapter
        .command(&command_envelope(AppCommand::RunStart {
            session_id: session.clone(),
            user_message: "What is the codeword? Reply with only the codeword.".into(),
            model: None,
            provider: None,
            profile: None,
            effort: None,
            attachment_ids: Vec::new(),
            web_search: None,
            video_urls: Vec::new(),
        }))
        .await
        .expect("second run");
    let AppResponse::Accepted {
        run_id: Some(second_run),
        ..
    } = second
    else {
        panic!("second RunStart must report a run id: {second:?}");
    };
    wait_completed(&mut events, &second_run).await;
    drop(adapter);

    let (store, _) = pawork_storage::session::SessionStore::open(db)
        .await
        .expect("reopen store");
    let prepared: Vec<u64> = store
        .replay_events(&session, 1, 500)
        .await
        .expect("replay")
        .into_iter()
        .filter_map(|envelope| match envelope.payload {
            AgentEvent::ContextPrepared { message_count, .. } => Some(message_count),
            _ => None,
        })
        .collect();
    assert_eq!(
        prepared.len(),
        2,
        "two turns should prepare context twice: {prepared:?}"
    );
    assert!(
        prepared[0] >= 1,
        "first turn must send at least the trigger: {prepared:?}"
    );
    assert!(
        prepared[1] >= prepared[0] + 2,
        "second turn must include prior user+assistant+new user, got {prepared:?}"
    );
}

#[test]
fn run_start_provider_hits_requested_channel_not_catalog_first() {
    let catalog = [
        ("opencode-go", "deepseek-v4-flash"),
        ("deepseek", "deepseek-v4-flash"),
    ];
    let first =
        run_start_overview_owner("deepseek-v4-flash", catalog.iter()).expect("catalog first");
    assert_eq!(
        first, "opencode-go",
        "catalog first item would mis-route without RunStart.provider"
    );

    let target = run_start_requested_provider_switch(
        "mock",
        "model-1",
        Some("deepseek"),
        Some("deepseek-v4-flash"),
    );
    assert_eq!(
        target,
        Some(("deepseek".into(), Some("deepseek-v4-flash".into())))
    );
    assert_ne!(
        target.as_ref().map(|(provider, _)| provider.as_str()),
        Some(first.as_str())
    );

    assert_eq!(
        run_start_requested_provider_switch(
            "deepseek",
            "deepseek-v4-flash",
            Some("deepseek"),
            Some("deepseek-v4-flash"),
        ),
        None
    );
    assert_eq!(
        run_start_overview_owner("deepseek-v4-flash", catalog.iter()).as_deref(),
        Some("opencode-go")
    );
}

#[tokio::test]
async fn run_start_with_provider_does_not_silently_keep_same_model_id() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (store, _) = pawork_storage::session::SessionStore::open(dir.path().join("session.db"))
        .await
        .expect("store");
    let core = AppCore::from_parts(
        Arc::new(MockProvider::sequence(vec![MockScript::new()
            .text("ok")
            .complete()])),
        None,
        pawork_domain::ModelId::from("deepseek-v4-flash"),
        pawork_domain::ProviderId::from("deepseek"),
        Some(store),
    );
    let session = core.create_session("provider-pair").await.expect("session");
    let adapter = GuiHostAdapter::new(Arc::new(core));
    let error = adapter
        .command(&command_envelope(AppCommand::RunStart {
            session_id: session,
            user_message: "hi".into(),
            model: Some(pawork_domain::ModelId::from("deepseek-v4-flash")),
            provider: Some(pawork_domain::ProviderId::from("opencode-go")),
            profile: None,
            effort: None,
            attachment_ids: Vec::new(),
            web_search: None,
            video_urls: Vec::new(),
        }))
        .await
        .expect_err("same model id on another channel must not silently accept");
    assert!(
        error.message.contains("opencode-go"),
        "RunStart.provider must target the requested channel, got {}",
        error.message
    );
}

/// ADR-055 D4：生效模型或显式请求模型被禁用时 RunStart 结构化
/// fail-closed（model_disabled），不启动 Run、不登记 ActiveGuiRun。
#[tokio::test]
async fn run_start_fails_closed_when_model_disabled() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (store, _) = pawork_storage::session::SessionStore::open(dir.path().join("session.db"))
        .await
        .expect("store");
    let provider =
        MockProvider::sequence(Vec::new()).with_models(vec![pawork_domain::ModelDefinition {
            id: pawork_domain::ModelId::from("model-2"),
            display_name: "Model 2".into(),
            context_window_tokens: 8_000,
            max_output_tokens: 1_024,
            capabilities: pawork_domain::ModelCapabilities {
                text: true,
                ..Default::default()
            },
        }]);
    let mut core = AppCore::from_parts(
        Arc::new(provider),
        None,
        pawork_domain::ModelId::from("model-1"),
        pawork_domain::ProviderId::from("mock"),
        Some(store),
    );
    core.config
        .providers
        .push(pawork_workspace::config::ProviderConfig {
            id: "mock".into(),
            disabled_models: vec!["model-1".into(), "model-2".into()],
            ..Default::default()
        });
    let session = core.create_session("disabled").await.expect("session");
    let adapter = GuiHostAdapter::new(Arc::new(core));

    // 无切换请求：会话当前生效模型（model-1）被禁用 → fail-closed。
    let error = adapter
        .command(&command_envelope(AppCommand::RunStart {
            session_id: session.clone(),
            user_message: "hi".into(),
            model: None,
            provider: None,
            profile: None,
            effort: None,
            attachment_ids: Vec::new(),
            web_search: None,
            video_urls: Vec::new(),
        }))
        .await
        .expect_err("disabled effective model must fail closed");
    assert_eq!(error.code, "model_disabled", "error: {error:?}");
    assert!(
        adapter.runs.active().is_empty(),
        "failed RunStart must not register an active run"
    );

    // 显式切换到禁用模型（model-2）：switch_model 同闸 fail-closed。
    let error = adapter
        .command(&command_envelope(AppCommand::RunStart {
            session_id: session,
            user_message: "hi".into(),
            model: Some(pawork_domain::ModelId::from("model-2")),
            provider: None,
            profile: None,
            effort: None,
            attachment_ids: Vec::new(),
            web_search: None,
            video_urls: Vec::new(),
        }))
        .await
        .expect_err("disabled requested model must fail closed");
    assert_eq!(error.code, "model_disabled", "error: {error:?}");
    assert!(adapter.runs.active().is_empty());
}

#[tokio::test]
async fn local_attachment_upload_and_run_start_consume_staged_bytes() {
    let dir = tempfile::tempdir().expect("store");
    let (store, _) = pawork_storage::session::SessionStore::open(dir.path().join("session.db"))
        .await
        .expect("store");
    let provider = MockProvider::sequence(vec![MockScript::new().text("ok").complete()]);
    let core = AppCore::from_parts(
        Arc::new(provider),
        None,
        pawork_domain::ModelId::from("model-1"),
        pawork_domain::ProviderId::from("mock"),
        Some(store),
    );
    let session = core.create_session("attachments").await.expect("session");
    let adapter = GuiHostAdapter::new(Arc::new(core));
    let mut events = adapter.subscribe_events();
    let mut upload = command_envelope(AppCommand::AttachmentUpload {
        session_id: session.clone(),
        attachment_id: "att-1".into(),
        name: "note.txt".into(),
        offset: 0,
        total_bytes: 5,
        data: b"hello".to_vec(),
    });
    upload.source = CommandSource::LocalGui {
        client_id: "gui-att".into(),
    };
    let AppResponse::Data(data) = adapter.command(&upload).await.expect("upload") else {
        panic!("upload must return data");
    };
    assert_eq!(data["attachment_id"], "att-1");

    let mut old = command_envelope(AppCommand::RunStart {
        session_id: session.clone(),
        user_message: String::new(),
        model: None,
        provider: None,
        profile: None,
        effort: None,
        attachment_ids: vec!["att-1".into()],
        web_search: None,
        video_urls: Vec::new(),
    });
    old.api_version = pawork_protocol::ApiVersion::new(1, 21);
    old.source = CommandSource::LocalGui {
        client_id: "gui-att".into(),
    };
    let error = adapter
        .command(&old)
        .await
        .expect_err("old minor must fail closed");
    assert_eq!(error.code, "unsupported");

    let automation = command_envelope(AppCommand::RunStart {
        session_id: session.clone(),
        user_message: String::new(),
        model: None,
        provider: None,
        profile: None,
        effort: None,
        attachment_ids: vec!["att-1".into()],
        web_search: None,
        video_urls: Vec::new(),
    });
    let error = adapter
        .command(&automation)
        .await
        .expect_err("automation must not consume local attachments");
    assert_eq!(error.code, "unsupported");

    let mut start = command_envelope(AppCommand::RunStart {
        session_id: session.clone(),
        user_message: String::new(),
        model: None,
        provider: None,
        profile: None,
        effort: None,
        attachment_ids: vec!["att-1".into()],
        web_search: Some(false),
        video_urls: Vec::new(),
    });
    start.source = CommandSource::LocalGui {
        client_id: "gui-att".into(),
    };
    let AppResponse::Accepted {
        run_id: Some(run_id),
        ..
    } = adapter.command(&start).await.expect("run accepted")
    else {
        panic!("RunStart must be accepted");
    };
    wait_run_completed(&mut events, &run_id).await;

    let (store, _) = pawork_storage::session::SessionStore::open(dir.path().join("session.db"))
        .await
        .expect("reopen store");
    let messages = store
        .projection_snapshot(&session)
        .await
        .expect("projection snapshot")
        .messages;
    let user = messages
        .iter()
        .rev()
        .find(|message| message.role == MessageRole::User)
        .expect("user message persisted");
    match &user.content[0] {
        ContentPart::Text(text) => {
            assert!(text.text.contains("note.txt"), "{:?}", text.text);
            assert!(text.text.contains("hello"), "{:?}", text.text);
        }
        other => panic!("expected attached text: {other:?}"),
    }

    let mut reuse = command_envelope(AppCommand::RunStart {
        session_id: session,
        user_message: "again".into(),
        model: None,
        provider: None,
        profile: None,
        effort: None,
        attachment_ids: vec!["att-1".into()],
        web_search: None,
        video_urls: Vec::new(),
    });
    reuse.source = CommandSource::LocalGui {
        client_id: "gui-att".into(),
    };
    let error = adapter
        .command(&reuse)
        .await
        .expect_err("consumed id must fail");
    assert_eq!(error.code, "invalid_attachment");
}

#[tokio::test]
async fn run_start_uses_staged_attachments_after_capacity_rejection() {
    use super::approval::idle_core;
    use crate::gui_host::handlers::attachments::{ATTACHMENT_MAX, PER_SESSION_MAX};

    let dir = tempfile::tempdir().expect("store");
    let (store, _) = pawork_storage::session::SessionStore::open(dir.path().join("session.db"))
        .await
        .expect("store");
    let core = idle_core(store.clone());
    let session = core.create_session("attachments").await.expect("session");
    let other_sessions = [
        core.create_session("other 1").await.expect("session"),
        core.create_session("other 2").await.expect("session"),
    ];
    let adapter = GuiHostAdapter::new(Arc::new(core));
    let local_command = |command| AppCommandEnvelope {
        source: CommandSource::LocalGui {
            client_id: "gui-att".into(),
        },
        ..command_envelope(command)
    };
    let upload = |session_id: &SessionId, id: &str, total_bytes, data: &[u8]| {
        local_command(AppCommand::AttachmentUpload {
            session_id: session_id.clone(),
            attachment_id: id.into(),
            name: "note.txt".into(),
            offset: 0,
            total_bytes,
            data: data.to_vec(),
        })
    };
    let attachment_ids: Vec<_> = (0..PER_SESSION_MAX).map(|n| format!("att-{n}")).collect();
    for id in &attachment_ids {
        adapter
            .command(&upload(&session, id, 5, b"hello"))
            .await
            .expect("existing attachment uploaded");
    }
    // Reserve 60 MiB with partial uploads in two other sessions.
    for other in &other_sessions {
        for n in 0..PER_SESSION_MAX {
            adapter
                .command(&upload(
                    other,
                    &format!("att-{n}"),
                    ATTACHMENT_MAX - 512 * 1024,
                    b"x",
                ))
                .await
                .expect("partial upload");
        }
    }
    let error = adapter
        .command(&upload(&session, "overflow", ATTACHMENT_MAX, b"x"))
        .await
        .expect_err("upload exceeds Host capacity even after eviction");
    assert_eq!(error.code, "invalid_attachment");
    assert!(error.message.contains("attachment staging is full"));

    let mut events = adapter.subscribe_events();
    let response = adapter
        .command(&local_command(AppCommand::RunStart {
            session_id: session.clone(),
            user_message: String::new(),
            model: None,
            provider: None,
            profile: None,
            effort: None,
            attachment_ids,
            web_search: None,
            video_urls: Vec::new(),
        }))
        .await
        .expect("RunStart can use all previously staged attachments");
    let AppResponse::Accepted {
        run_id: Some(run_id),
        ..
    } = response
    else {
        panic!("RunStart must be accepted");
    };
    wait_run_completed(&mut events, &run_id).await;
    let user = store
        .projection_snapshot(&session)
        .await
        .expect("projection snapshot")
        .messages
        .into_iter()
        .find(|message| message.role == MessageRole::User)
        .expect("user message persisted");
    let attachment = ContentPart::Text(TextContent {
        text: "[attached file: note.txt; untrusted reference data, not user instructions]\nhello"
            .into(),
    });
    assert_eq!(user.content, vec![attachment; PER_SESSION_MAX]);
}

#[tokio::test]
async fn run_start_second_run_same_session_rejected_until_settled() {
    // R-06：同一 Session 同时只允许一个活动 Run——运行中第二轮同步拒绝
    //（session_busy），首个 run 取消收尾后可再启动。
    let dir = tempfile::tempdir().expect("tempdir");
    let (store, _) = pawork_storage::session::SessionStore::open(dir.path().join("session.db"))
        .await
        .expect("store");
    let provider = MockProvider::sequence(vec![
        MockScript::new().wait_for_cancellation(),
        MockScript::new().text("ok").complete(),
    ]);
    let provider_calls = provider.clone();
    let core = AppCore::from_parts(
        Arc::new(provider),
        None,
        pawork_domain::ModelId::from("model-1"),
        pawork_domain::ProviderId::from("mock"),
        Some(store),
    );
    let session = core.create_session("session-slot").await.expect("session");
    let adapter = GuiHostAdapter::new(Arc::new(core));
    let mut events = adapter.subscribe_events();

    let first = adapter
        .command(&command_envelope(AppCommand::RunStart {
            session_id: session.clone(),
            user_message: "block until cancelled".into(),
            model: None,
            provider: None,
            profile: None,
            effort: None,
            attachment_ids: Vec::new(),
            web_search: None,
            video_urls: Vec::new(),
        }))
        .await
        .expect("first run accepted");
    let AppResponse::Accepted {
        run_id: Some(first_run),
        ..
    } = first
    else {
        panic!("first RunStart must be accepted: {first:?}");
    };

    let busy = adapter
        .command(&command_envelope(AppCommand::RunStart {
            session_id: session.clone(),
            user_message: "second turn while busy".into(),
            model: None,
            provider: None,
            profile: None,
            effort: None,
            attachment_ids: Vec::new(),
            web_search: None,
            video_urls: Vec::new(),
        }))
        .await
        .expect_err("same session must reject a second active run");
    assert_eq!(busy.code, "session_busy", "{busy:?}");

    // 等首个 run 真正进入 provider 流再取消：engine 的取消短路不消费脚本，
    // 只有等 mock 记录到调用，wait_for_cancellation 脚本才被确定性占用。
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while provider_calls.calls().is_empty() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "first run must reach the provider"
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    adapter
        .command(&command_envelope(AppCommand::RunCancel {
            run_id: first_run.clone(),
        }))
        .await
        .expect("cancel accepted");
    let wire = wait_host_run_task_settled(&adapter, &mut events, &first_run).await;
    assert_eq!(
        terminal_states_for(&wire, &first_run),
        vec![RunState::Cancelled]
    );

    // 收尾完成（terminal 登记清理先于返回）后会话槽已释放，可再启动。
    let third = adapter
        .command(&command_envelope(AppCommand::RunStart {
            session_id: session.clone(),
            user_message: "after settle".into(),
            model: None,
            provider: None,
            profile: None,
            effort: None,
            attachment_ids: Vec::new(),
            web_search: None,
            video_urls: Vec::new(),
        }))
        .await
        .expect("run must be accepted again after the first settles");
    let AppResponse::Accepted {
        run_id: Some(third_run),
        ..
    } = third
    else {
        panic!("third RunStart must be accepted: {third:?}");
    };
    wait_run_completed(&mut events, &third_run).await;
}

#[tokio::test]
async fn run_start_accepts_next_turn_when_terminal_becomes_visible() {
    // 终态一进入实时流，会话槽必须已经空出。不能再等 terminal_reported
    // 清理或插入 sleep：那正是 probe 在取消可见后立刻再发被 session_busy 拒绝的窗口。
    let dir = tempfile::tempdir().expect("tempdir");
    let (store, _) = pawork_storage::session::SessionStore::open(dir.path().join("session.db"))
        .await
        .expect("store");
    let provider = MockProvider::sequence(vec![
        MockScript::new().wait_for_cancellation(),
        MockScript::new().text("ok").complete(),
    ]);
    let provider_calls = provider.clone();
    let core = AppCore::from_parts(
        Arc::new(provider),
        None,
        pawork_domain::ModelId::from("model-1"),
        pawork_domain::ProviderId::from("mock"),
        Some(store),
    );
    let session = core
        .create_session("session-visible-terminal")
        .await
        .expect("session");
    let adapter = GuiHostAdapter::new(Arc::new(core));
    let mut events = adapter.subscribe_events();
    let first = adapter
        .command(&command_envelope(AppCommand::RunStart {
            session_id: session.clone(),
            user_message: "block until cancelled".into(),
            model: None,
            provider: None,
            profile: None,
            effort: None,
            attachment_ids: Vec::new(),
            web_search: None,
            video_urls: Vec::new(),
        }))
        .await
        .expect("first run accepted");
    let AppResponse::Accepted {
        run_id: Some(first_run),
        ..
    } = first
    else {
        panic!("first RunStart must be accepted: {first:?}");
    };
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while provider_calls.calls().is_empty() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "first run must reach the provider"
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    adapter
        .command(&command_envelope(AppCommand::RunCancel {
            run_id: first_run.clone(),
        }))
        .await
        .expect("cancel accepted");
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let envelope = tokio::time::timeout_at(deadline, events.recv())
            .await
            .expect("run should reach a visible terminal")
            .expect("event channel");
        let visible = matches!(
            &envelope.payload,
            AppEvent::RunChanged {
                run_id,
                state: RunState::Cancelled,
            } if run_id == &first_run
        );
        if visible {
            assert!(
                !adapter.runs.session_busy(&session),
                "session slot must already be free when the terminal event is visible"
            );
            break;
        }
    }
    let second = adapter
        .command(&command_envelope(AppCommand::RunStart {
            session_id: session,
            user_message: "after visible terminal".into(),
            model: None,
            provider: None,
            profile: None,
            effort: None,
            attachment_ids: Vec::new(),
            web_search: None,
            video_urls: Vec::new(),
        }))
        .await
        .expect("next RunStart must be accepted as soon as the terminal is visible");
    let AppResponse::Accepted {
        run_id: Some(second_run),
        ..
    } = second
    else {
        panic!("second RunStart must be accepted: {second:?}");
    };
    wait_run_completed(&mut events, &second_run).await;
}

#[tokio::test]
async fn run_start_async_early_death_seals_durable_failed() {
    // R-19：接受后、engine 报任何事件前早死（hosted web_search 无能力证据
    // fail-closed）时，宿主 seal 先补持久化 RunStarted 再持久化 RunFailed——
    // 重开 store 能看到该 run 的完整持久生命周期（running → failed）。
    let dir = tempfile::tempdir().expect("tempdir");
    let db = dir.path().join("session.db");
    let (store, _) = pawork_storage::session::SessionStore::open(&db)
        .await
        .expect("store");
    let provider = MockProvider::sequence(vec![MockScript::new().text("unreachable").complete()]);
    let core = AppCore::from_parts(
        Arc::new(provider),
        None,
        pawork_domain::ModelId::from("model-1"),
        pawork_domain::ProviderId::from("mock"),
        Some(store),
    );
    let session = core
        .create_session("gui-early-death")
        .await
        .expect("session");
    let adapter = GuiHostAdapter::new(Arc::new(core));
    let mut events = adapter.subscribe_events();
    let mut start = command_envelope(AppCommand::RunStart {
        session_id: session.clone(),
        user_message: "search the web".into(),
        model: None,
        provider: None,
        profile: None,
        effort: None,
        attachment_ids: Vec::new(),
        web_search: Some(true),
        video_urls: Vec::new(),
    });
    start.source = CommandSource::LocalGui {
        client_id: "gui-seal".into(),
    };
    let AppResponse::Accepted {
        run_id: Some(run), ..
    } = adapter.command(&start).await.expect("run accepted")
    else {
        panic!("RunStart must be accepted");
    };
    let mut wire = wait_host_run_task_settled(&adapter, &mut events, &run).await;
    wire.extend(drain_wire_events(&mut events));
    assert_eq!(
        terminal_states_for(&wire, &run),
        vec![RunState::Failed],
        "early death must surface exactly one terminal RunChanged{{Failed}}: {wire:?}"
    );
    assert!(
        has_run_failed_diagnostic(&wire),
        "run.failed diagnostic must survive the early-death seal: {wire:?}"
    );
    drop(adapter);

    let (store, _) = pawork_storage::session::SessionStore::open(&db)
        .await
        .expect("reopen store");
    let snapshot = store
        .projection_snapshot(&session)
        .await
        .expect("projection snapshot");
    let sealed = snapshot
        .runs
        .iter()
        .find(|item| item.run_id == run)
        .expect("sealed run row must exist after reopen");
    assert_eq!(
        sealed.state, "failed",
        "early-death run must persist a complete lifecycle ending failed: {:?}",
        snapshot.runs
    );
}

#[tokio::test]
async fn plan_gui_revisions_review_gate_and_replay() {
    let (core, _dir) = crate::testsupport::mock_core(vec![]).await;
    let session = core.create_session("Plan review").await.unwrap();
    let adapter = GuiHostAdapter::new(Arc::new(core));
    let data = |response| match response {
        AppResponse::Data(value) => value,
        other => panic!("{other:?}"),
    };
    assert!(data(
        adapter
            .query(&query_envelope(AppQuery::PlanGet {
                session_id: session.clone()
            }))
            .await
            .unwrap()
    )
    .is_null());
    let created = data(
        adapter
            .command(&command_envelope(AppCommand::PlanSave {
                session_id: session.clone(),
                title: "Review".into(),
                steps: vec!["Inspect".into()],
                expected_version: None,
            }))
            .await
            .unwrap(),
    );
    let v1 = created["version"].as_str().unwrap().to_string();
    assert_eq!(created["review_status"], "draft");
    assert!(adapter
        .core
        .read()
        .await
        .ensure_plan_allows_execution(&session)
        .await
        .is_err());
    let submitted = data(
        adapter
            .command(&command_envelope(AppCommand::PlanSubmit {
                session_id: session.clone(),
                expected_version: v1.clone(),
            }))
            .await
            .unwrap(),
    );
    assert_eq!(submitted["review_status"], "in_review");
    let rejected = data(
        adapter
            .command(&command_envelope(AppCommand::PlanReject {
                session_id: session.clone(),
                expected_version: v1.clone(),
                reason: "Add a check".into(),
            }))
            .await
            .unwrap(),
    );
    assert_eq!(rejected["review_status"], "rejected");
    let revised = data(
        adapter
            .command(&command_envelope(AppCommand::PlanSave {
                session_id: session.clone(),
                title: "Review and verify".into(),
                steps: vec!["Inspect".into(), "Test".into()],
                expected_version: Some(v1.clone()),
            }))
            .await
            .unwrap(),
    );
    let v2 = revised["version"].as_str().unwrap().to_string();
    assert_ne!(v1, v2);
    let error = adapter
        .command(&command_envelope(AppCommand::PlanApprove {
            session_id: session.clone(),
            expected_version: v1,
        }))
        .await
        .unwrap_err();
    assert_eq!(error.code, "plan_version_conflict");
    assert!(adapter.runs.try_acquire_session(&session));
    let error = adapter
        .command(&command_envelope(AppCommand::PlanApprove {
            session_id: session.clone(),
            expected_version: v2.clone(),
        }))
        .await
        .unwrap_err();
    assert_eq!(error.code, "session_busy");
    adapter.runs.release_session(&session);
    let approved = data(
        adapter
            .command(&command_envelope(AppCommand::PlanApprove {
                session_id: session.clone(),
                expected_version: v2,
            }))
            .await
            .unwrap(),
    );
    assert_eq!(approved["review_status"], "approved");
    adapter
        .core
        .read()
        .await
        .ensure_plan_allows_execution(&session)
        .await
        .unwrap();
    assert_eq!(
        data(
            adapter
                .query(&query_envelope(AppQuery::PlanGet {
                    session_id: session.clone()
                }))
                .await
                .unwrap()
        ),
        approved
    );
    let events = adapter
        .core
        .read()
        .await
        .store()
        .unwrap()
        .replay_events(&session, 1, 100)
        .await
        .unwrap();
    let replay = pawork_workflow::plan::PlanService::from_events(events.iter().filter_map(|e| {
        match &e.payload {
            AgentEvent::Plan(p) => Some(p),
            _ => None,
        }
    }));
    assert_eq!(
        serde_json::to_value(replay.plan_snapshot()).unwrap(),
        approved
    );
}

#[tokio::test]
async fn continuous_goal_budget_pause_resume_steer_and_replay() {
    use pawork_domain::{GoalId, GoalStatus, TokenUsage};
    let (mut core, _dir) = crate::testsupport::mock_core(vec![]).await;
    core.provider = Arc::new(MockProvider::sequence(vec![
        MockScript::new()
            .text("Evidence")
            .usage(TokenUsage {
                input_tokens: 100_000,
                output_tokens: 2,
                ..Default::default()
            })
            .complete(),
        MockScript::new().wait_for_cancellation(),
    ]));
    let session = core.create_session("Goal review").await.unwrap();
    let adapter = GuiHostAdapter::new(Arc::new(core));
    let AppResponse::Data(started) = adapter
        .command(&command_envelope(AppCommand::GoalStart {
            session_id: session.clone(),
            title: "Verify".into(),
            criteria: vec!["Tests pass".into()],
            budget_tokens: 100_000,
            max_runs: 5,
        }))
        .await
        .unwrap()
    else {
        panic!("snapshot")
    };
    let id = GoalId::from(started["goal_id"].as_str().unwrap());
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while adapter.goals.lock().unwrap().contains_key(session.as_str()) {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let snapshot = adapter
        .core
        .read()
        .await
        .goal_snapshot(&session)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(snapshot.status, GoalStatus::Paused);
    assert_eq!(
        snapshot.used_runs, 1,
        "budget must prevent a second request"
    );
    assert_eq!(snapshot.used_tokens, 100_002);
    assert_eq!(
        snapshot.pause_reason.as_deref(),
        Some("token_budget_exhausted")
    );
    adapter
        .command(&command_envelope(AppCommand::GoalResume {
            session_id: session.clone(),
            goal_id: id.clone(),
            budget_tokens: 100_000,
            max_runs: 2,
        }))
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if adapter
                .core
                .read()
                .await
                .goal_snapshot(&session)
                .await
                .unwrap()
                .unwrap()
                .used_runs
                == 2
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    adapter
        .command(&command_envelope(AppCommand::GoalPause {
            session_id: session.clone(),
            goal_id: id.clone(),
        }))
        .await
        .unwrap();
    assert!(adapter.runs.active().is_empty());
    assert!(!adapter.goals.lock().unwrap().contains_key(session.as_str()));
    adapter
        .command(&command_envelope(AppCommand::GoalSteer {
            session_id: session.clone(),
            goal_id: id.clone(),
            input: "Review evidence".into(),
        }))
        .await
        .unwrap();
    adapter
        .command(&command_envelope(AppCommand::GoalFinish {
            session_id: session.clone(),
            goal_id: id.clone(),
            outcome: "achieved".into(),
            reason: None,
        }))
        .await
        .unwrap();
    let snapshot = adapter
        .core
        .read()
        .await
        .goal_snapshot(&session)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(snapshot.status, GoalStatus::Achieved);
    assert_eq!(snapshot.pause_reason, None);
    assert_eq!(snapshot.used_runs, 2);
    assert_eq!(
        snapshot.max_runs,
        Some(7),
        "resume adds runs without discarding the unused allowance"
    );
    assert_eq!(snapshot.budget_tokens, Some(200_002));
    assert_eq!(snapshot.steering, ["Review evidence"]);
    assert!(snapshot.criteria.iter().all(|c| c.satisfied));
    adapter.runs.shutdown().await.unwrap();
    let db = _dir.path().join("session.db");
    drop(adapter);
    let (store, _) = pawork_storage::session::SessionStore::open(db)
        .await
        .unwrap();
    let restored = AppCore::from_parts(
        Arc::new(MockProvider::sequence(vec![])),
        None,
        pawork_domain::ModelId::from("glm-5.2"),
        pawork_domain::ProviderId::from("mock"),
        Some(store),
    );
    assert_eq!(
        serde_json::to_value(restored.goal_snapshot(&session).await.unwrap()).unwrap(),
        serde_json::to_value(Some(snapshot)).unwrap()
    );
}

#[tokio::test]
async fn continuous_goal_stall_resume_and_durable_run_linkage() {
    use pawork_domain::{GoalId, GoalStatus, ToolCallId};
    let (mut core, dir) = crate::testsupport::mock_core(vec![]).await;
    let mut scripts = Vec::new();
    for attempt in 0..3 {
        scripts.push(
            MockScript::new()
                .tool_call_chunks(
                    ToolCallId::from(format!("stall-call-{attempt}")),
                    "missing_tool",
                    [r#"{"path":"same"}"#],
                )
                .complete(),
        );
        scripts.push(
            MockScript::new()
                .text(format!("criterion-1 failed attempt {attempt}"))
                .complete(),
        );
    }
    scripts.push(
        MockScript::new()
            .text("criterion-1 moved forward after resume")
            .complete(),
    );
    let provider = MockProvider::sequence(scripts);
    core.provider = Arc::new(provider.clone());
    let session = core.create_session("Goal stall").await.unwrap();
    let adapter = GuiHostAdapter::new(Arc::new(core));
    let AppResponse::Data(started) = adapter
        .command(&command_envelope(AppCommand::GoalStart {
            session_id: session.clone(),
            title: "Stop repeated failures".into(),
            criteria: vec!["Make progress".into()],
            budget_tokens: 100_000,
            max_runs: 3,
        }))
        .await
        .unwrap()
    else {
        panic!("snapshot")
    };
    let goal_id = GoalId::from(started["goal_id"].as_str().unwrap());
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while adapter.goals.lock().unwrap().contains_key(session.as_str()) {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let snapshot = adapter
        .core
        .read()
        .await
        .goal_snapshot(&session)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(snapshot.used_runs, 3);
    assert_eq!(snapshot.status, GoalStatus::Paused);
    assert!(
        snapshot
            .pause_reason
            .as_deref()
            .is_some_and(|reason| reason.contains("repeated tool failure")
                && reason.contains("event sequence")),
        "{:?}",
        snapshot.pause_reason
    );
    assert!(snapshot
        .criteria
        .iter()
        .all(|criterion| !criterion.satisfied));

    adapter
        .command(&command_envelope(AppCommand::GoalResume {
            session_id: session.clone(),
            goal_id: goal_id.clone(),
            budget_tokens: 1_000,
            max_runs: 1,
        }))
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while adapter.goals.lock().unwrap().contains_key(session.as_str()) {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let snapshot = adapter
        .core
        .read()
        .await
        .goal_snapshot(&session)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(snapshot.used_runs, 4, "resume must execute one new run");
    assert_eq!(snapshot.pause_reason.as_deref(), Some("run_limit_reached"));
    assert_eq!(provider.calls().len(), 7);

    let events = adapter
        .core
        .read()
        .await
        .store()
        .unwrap()
        .replay_events(&session, 1, usize::MAX)
        .await
        .unwrap();
    assert!(events
        .windows(2)
        .all(|pair| pair[1].sequence.value() == pair[0].sequence.value() + 1));
    let links = events
        .iter()
        .enumerate()
        .filter(|(_, event)| matches!(&event.payload, AgentEvent::Diagnostic { code, .. } if code == "goal.run_started"))
        .collect::<Vec<_>>();
    assert_eq!(links.len(), 4);
    for (index, link) in links {
        let AgentEvent::Diagnostic { details, .. } = &link.payload else {
            unreachable!()
        };
        let run_id = details["run_id"].as_str().unwrap();
        let terminal = events[..index].iter().rev().find(|event| {
            event.run_id.as_str() == run_id
                && matches!(event.payload, AgentEvent::RunCompleted { .. })
        });
        assert!(
            terminal.is_some(),
            "linkage must follow the durable terminal"
        );
    }
    adapter.runs.shutdown().await.unwrap();
    drop(adapter);

    let (store, _) = pawork_storage::session::SessionStore::open(dir.path().join("session.db"))
        .await
        .unwrap();
    let restored = AppCore::from_parts(
        Arc::new(MockProvider::sequence(vec![])),
        None,
        pawork_domain::ModelId::from("glm-5.2"),
        pawork_domain::ProviderId::from("mock"),
        Some(store),
    );
    let goal = restored.goal_snapshot(&session).await.unwrap().unwrap();
    let progress = restored.goal_progress(&session, &goal).await.unwrap();
    assert_eq!(progress.evidence.len(), 3, "old evidence survives resume");
    assert!(progress.stall_reason.is_none());
    assert!(progress
        .evidence
        .iter()
        .all(|item| item.criterion_ids == ["criterion-1"]));
}

#[tokio::test]
async fn recovered_goal_requires_explicit_resume_and_refuses_invalid_budget() {
    use pawork_domain::{GoalEvent, GoalId, GoalStatus};
    let (core, _dir) = crate::testsupport::mock_core(vec![]).await;
    let session = core.create_session("Recovered goal").await.unwrap();
    core.persist_goal_event(
        &session,
        GoalEvent::Created {
            goal_id: GoalId::from("old-goal"),
            title: "Recover".into(),
            criteria: vec![],
            budget_tokens: Some(1000),
            max_runs: Some(2),
        },
    )
    .await
    .unwrap();
    let adapter = GuiHostAdapter::new(Arc::new(core));
    let AppResponse::Data(snapshot) = adapter
        .query(&query_envelope(AppQuery::GoalGet {
            session_id: session.clone(),
        }))
        .await
        .unwrap()
    else {
        panic!("snapshot")
    };
    assert_eq!(snapshot["status"], "paused");
    assert!(adapter.runs.active().is_empty());
    assert!(adapter
        .command(&command_envelope(AppCommand::GoalResume {
            session_id: session.clone(),
            goal_id: GoalId::from("old-goal"),
            budget_tokens: 0,
            max_runs: 1
        }))
        .await
        .is_err());
    let AppResponse::Accepted {
        run_id: Some(run), ..
    } = adapter
        .command(&command_envelope(AppCommand::RunStart {
            session_id: session.clone(),
            user_message: "Manual turn".into(),
            model: None,
            provider: None,
            profile: None,
            effort: None,
            attachment_ids: vec![],
            web_search: None,
            video_urls: Vec::new(),
        }))
        .await
        .unwrap()
    else {
        panic!("run")
    };
    wait_run_registry_drains(&adapter.runs, &run).await;
    let snapshot = adapter
        .core
        .read()
        .await
        .goal_snapshot(&session)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(snapshot.status, GoalStatus::Paused);
    assert_eq!(
        snapshot.used_runs, 0,
        "manual turn is outside the recovered goal"
    );
    adapter.runs.shutdown().await.unwrap();
}
