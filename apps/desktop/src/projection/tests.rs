//! DesktopProjection 定向测试。

use super::*;
use pawork_client::{AppEventEnvelope, ResumeDisposition, ResumeOutcome, Snapshot, TimelinePage};
use serde_json::{json, Value};

fn snapshot_with_sessions(entries: Vec<Value>) -> Snapshot {
    serde_json::from_value(json!({
        "instance_id": "instance-1",
        "snapshot_sequence": 0,
        "generated_at": 1,
        "sections": [
            {
                "kind": "workspaces",
                "revision": 1,
                "data": [{ "id": "ws-default", "name": "default", "trusted": true }]
            },
            { "kind": "session_tree", "revision": 2, "data": entries }
        ]
    }))
    .expect("decode Snapshot")
}

#[test]
fn provider_status_entries_map_host_wire_to_readonly_labels() {
    let data = json!({
        "providers": [
            {
                "provider_id": "glm-coding",
                "display_name": "Z.AI GLM Coding Plan",
                "endpoint_label": "https://api.z.ai",
                "auth_methods": ["api_key"],
                "auth": {
                    "type": "connected",
                    "method": "api_key",
                    "masked_credential": "sk-…ab12"
                },
                "credentials": [
                    {
                        "kind": "api_key",
                        "masked_credential": "sk-…ab12",
                        "expired": false,
                        "expires_at": null
                    }
                ],
                "use_proxy": true,
                "catalog": { "type": "remote", "fetched_at": "2026-09-02T08:00:00Z" }
            },
            {
                "provider_id": "kimi",
                "display_name": "Kimi",
                "endpoint_label": "https://api.moonshot.cn",
                "auth_methods": ["api_key", "oauth"],
                "auth": { "type": "none" },
                "credentials": [],
                "use_proxy": false,
                "catalog": {
                    "type": "fixed_fallback",
                    "snapshot_label": "models.dev@v1",
                    "fetched_at": null
                }
            }
        ],
        "default": null,
        "role_defaults": { "naming": null, "vision": null, "search": null }
    });
    let loaded = serde_json::from_value::<ProviderAuthStatusData>(data.clone())
        .expect("parse provider status");
    let entries = &loaded.providers;
    assert_eq!(entries.len(), 2);
    assert!(entries[0].use_proxy);
    assert!(!entries[1].use_proxy);
    assert_eq!(entries[0].auth_methods_label(), "API key");
    assert_eq!(entries[0].auth_label(), "Connected");
    assert_eq!(
        entries[0].catalog_label(),
        "Remote catalog · fetched 2026-09-02T08:00:00Z"
    );
    assert_eq!(entries[1].auth_methods_label(), "API key / OAuth");
    assert_eq!(entries[1].auth_label(), "Not connected");
    // ADR-056 D2：credentials 必填；api_key 单条 / 空数组（键保留）均
    // 合法解码，masked 为脱敏串。
    assert_eq!(entries[0].credentials.len(), 1);
    assert_eq!(entries[0].credentials[0].kind, "api_key");
    assert_eq!(entries[0].credentials[0].masked_credential, "sk-…ab12");
    assert!(!entries[0].credentials[0].expired);
    assert_eq!(entries[0].credentials[0].expires_at, None);
    assert!(entries[1].credentials.is_empty());
    assert_eq!(
        entries[1].catalog_label(),
        "Built-in catalog fallback · models.dev@v1"
    );
    assert_eq!(loaded.default, None);
}

#[test]
fn provider_status_entries_fail_closed_on_malformed_payload() {
    // default 合法（null），钉住错误只来自 providers 侧。
    let payload = |providers: Value| json!({ "providers": providers, "default": null, "role_defaults": { "naming": null, "vision": null, "search": null } });
    // 缺 providers 数组：整体 fail-closed。
    assert!(serde_json::from_value::<ProviderAuthStatusData>(payload(json!("nope"))).is_err());
    // 单条缺 auth / 未知 auth 状态：不静默丢条目。
    assert!(
        serde_json::from_value::<ProviderAuthStatusData>(payload(json!([
            { "provider_id": "glm-coding", "display_name": "Z.AI", "endpoint_label": "e" }
        ])))
        .is_err()
    );
    // auth_methods 缺失 / 非数组 / 含非字符串项：fail-closed，不默认空表。
    assert!(
        serde_json::from_value::<ProviderAuthStatusData>(payload(json!([
            {
                "provider_id": "glm-coding",
                "display_name": "Z.AI",
                "endpoint_label": "e",
                "auth": { "type": "none" },
                "catalog": { "type": "remote", "fetched_at": "t" }
            }
        ])))
        .is_err()
    );
    assert!(
        serde_json::from_value::<ProviderAuthStatusData>(payload(json!([
            {
                "provider_id": "glm-coding",
                "display_name": "Z.AI",
                "endpoint_label": "e",
                "auth_methods": "api_key",
                "auth": { "type": "none" },
                "catalog": { "type": "remote", "fetched_at": "t" }
            }
        ])))
        .is_err()
    );
    assert!(
        serde_json::from_value::<ProviderAuthStatusData>(payload(json!([
            {
                "provider_id": "glm-coding",
                "display_name": "Z.AI",
                "endpoint_label": "e",
                "auth": { "type": "mystery" },
                "catalog": { "type": "remote", "fetched_at": "t" }
            }
        ])))
        .is_err()
    );
}

#[test]
fn provider_status_default_parses_host_default() {
    // 主路径：default 对象 → Some(pair)；null → None（Host 权威语义）。
    let mut data = json!({
        "default": { "provider_id": "kimi", "model_id": "kimi-k2-0905-preview" },
        "role_defaults": { "naming": null, "vision": null, "search": null }
    });
    data["providers"] = json!([]);
    let loaded =
        serde_json::from_value::<ProviderAuthStatusData>(data.clone()).expect("parse default");
    assert_eq!(
        loaded.default,
        Some(DefaultModelPair {
            provider_id: "kimi".to_string(),
            model_id: "kimi-k2-0905-preview".to_string(),
        })
    );
    let mut none = json!({ "default": null, "role_defaults": { "naming": null, "vision": null, "search": null } });
    none["providers"] = json!([]);
    assert_eq!(
        serde_json::from_value::<ProviderAuthStatusData>(none.clone())
            .expect("parse null default")
            .default,
        None
    );
}

#[test]
fn provider_status_default_fails_closed_on_malformed_payload() {
    let payload = |default: Value| json!({ "providers": [], "default": default, "role_defaults": { "naming": null, "vision": null, "search": null } });
    // 缺顶层 default / 缺 role_defaults：整体 fail-closed，不静默当 null。
    assert!(serde_json::from_value::<ProviderAuthStatusData>(json!({ "providers": [] })).is_err());
    assert!(serde_json::from_value::<ProviderAuthStatusData>(
        json!({ "providers": [], "default": null })
    )
    .is_err());
    // 非对象非 null / 缺 model_id / 字段非字符串：同样 fail-closed。
    assert!(serde_json::from_value::<ProviderAuthStatusData>(payload(json!("kimi"))).is_err());
    assert!(serde_json::from_value::<ProviderAuthStatusData>(payload(
        json!({ "provider_id": "kimi" })
    ))
    .is_err());
    assert!(
        serde_json::from_value::<ProviderAuthStatusData>(payload(json!({
            "provider_id": "kimi",
            "model_id": 7
        })))
        .is_err()
    );
}

#[test]
fn set_default_confirmation_syncs_composer_projection() {
    let mut projection = DesktopProjection::default();
    // 确认后重查 provider_auth_status：权威 default 先落地 Settings 状态。
    projection
        .settings_providers
        .apply_loaded(ProviderAuthStatusData {
            providers: Vec::new(),
            default: Some(DefaultModelPair {
                provider_id: "kimi".to_string(),
                model_id: "kimi-k2-0905-preview".to_string(),
            }),
            role_defaults: Default::default(),
        });
    projection.set_pending_model("glm-coding".into(), "glm-4.7".into());
    // Host Data 确认到达：selected_model 同步为已确认默认，pending 清空
    //（Composer 同步；不改会话 / 草稿 / Run）。
    projection.confirm_role_default_pair(
        SettingsRole::Conversation,
        Some(DefaultModelPair {
            provider_id: "kimi".to_string(),
            model_id: "kimi-k2-0905-preview".to_string(),
        }),
    );
    assert_eq!(
        projection.selected_model,
        Some(("kimi".to_string(), "kimi-k2-0905-preview".to_string()))
    );
    assert_eq!(projection.pending_model, None);
    assert_eq!(
        projection.effective_model(),
        Some(&("kimi".to_string(), "kimi-k2-0905-preview".to_string()))
    );
    assert_eq!(
        projection.settings_providers.default_model,
        projection.selected_model
    );
}

/// OPT-3b / ADR-055 D5：role_defaults 随 provider_auth_status 落地，四
/// 角色 set / clear 回执按角色收敛；conversation 清除只落 Settings，不
/// 臆造 Composer 有效模型。
#[test]
fn role_defaults_apply_and_confirm_per_role() {
    let pair = |provider_id: &str, model_id: &str| DefaultModelPair {
        provider_id: provider_id.to_string(),
        model_id: model_id.to_string(),
    };
    let mut projection = DesktopProjection::default();
    projection
        .settings_providers
        .apply_loaded(ProviderAuthStatusData {
            providers: Vec::new(),
            default: Some(pair("kimi", "kimi-k2-0905-preview")),
            role_defaults: RoleDefaultsData {
                naming: Some(pair("glm", "glm-4.7")),
                vision: None,
                search: Some(pair("deepseek", "deepseek-v4-flash")),
            },
        });
    assert_eq!(
        projection
            .settings_providers
            .role_value(SettingsRole::Conversation),
        Some(&("kimi".to_string(), "kimi-k2-0905-preview".to_string()))
    );
    assert_eq!(
        projection
            .settings_providers
            .role_value(SettingsRole::Naming),
        Some(&("glm".to_string(), "glm-4.7".to_string()))
    );
    assert_eq!(
        projection
            .settings_providers
            .role_value(SettingsRole::Vision),
        None
    );
    assert_eq!(
        projection
            .settings_providers
            .role_value(SettingsRole::Search),
        Some(&("deepseek".to_string(), "deepseek-v4-flash".to_string()))
    );

    projection.confirm_role_default_pair(SettingsRole::Vision, Some(pair("kimi", "kimi-vlm")));
    assert_eq!(
        projection
            .settings_providers
            .role_value(SettingsRole::Vision),
        Some(&("kimi".to_string(), "kimi-vlm".to_string()))
    );
    projection.confirm_role_default_pair(SettingsRole::Search, None);
    assert_eq!(
        projection
            .settings_providers
            .role_value(SettingsRole::Search),
        None
    );

    projection.set_pending_model("glm".into(), "glm-4.7".into());
    projection.confirm_role_default_pair(SettingsRole::Conversation, None);
    assert_eq!(
        projection
            .settings_providers
            .role_value(SettingsRole::Conversation),
        None
    );
    // 清除 conversation 不改 Composer：pending 保留，不臆造有效模型。
    assert_eq!(
        projection.pending_model,
        Some(("glm".to_string(), "glm-4.7".to_string()))
    );
}

#[test]
fn default_model_unavailable_flag_tracks_connection_and_catalog() {
    let mut projection = DesktopProjection::default();
    let entry = |auth: ProviderAuthState| ProviderAuthStatusEntry {
        provider_id: "kimi".into(),
        display_name: "Kimi".into(),
        endpoint_label: "https://api.kimi.com".into(),
        auth_methods: vec!["oauth".into()],
        credentials: Vec::new(),
        selection_mode: Default::default(),
        auth,
        catalog: ProviderCatalogState::Unavailable {
            error: "offline".into(),
            fetched_at: None,
        },
        use_proxy: true,
    };
    // 目录为空（尚未加载 / model_list 失败）：即使已连接且有默认，
    // 也区分「无目录数据」与「目录明确不含」，不误报失效。
    projection.settings_providers.providers = vec![entry(ProviderAuthState::Connected {
        method: "oauth".into(),
        masked_credential: None,
    })];
    projection.settings_providers.default_model =
        Some(("kimi".into(), "kimi-k2-0905-preview".into()));
    assert!(!projection.default_model_unavailable());
    let saved_default = projection.settings_providers.default_model.clone();
    projection.selected_model = saved_default.clone();
    projection.set_models(vec![]);
    // 成功加载为空（包括全禁用）明确失效，保留默认与 Composer，不静默换绑。
    assert!(projection.default_model_unavailable());
    assert_eq!(projection.settings_providers.default_model, saved_default);
    assert_eq!(projection.selected_model, saved_default);
    projection.set_models(vec![ModelEntry {
        provider_id: "kimi".into(),
        id: "kimi-k2-0905-preview".into(),
        display_name: "Kimi K2".into(),
        ..ModelEntry::default()
    }]);
    // 无默认：不误报失效。
    projection.settings_providers.default_model = None;
    assert!(!projection.default_model_unavailable());
    // 默认 provider 未连接：显式失效。
    projection
        .settings_providers
        .apply_loaded(ProviderAuthStatusData {
            providers: vec![entry(ProviderAuthState::None)],
            default: Some(DefaultModelPair {
                provider_id: "kimi".into(),
                model_id: "kimi-k2-0905-preview".into(),
            }),
            role_defaults: Default::default(),
        });
    assert!(projection.default_model_unavailable());
    // 已连接但默认 model 不在该 provider 当前目录：显式失效。
    projection.settings_providers.providers[0].auth = ProviderAuthState::Connected {
        method: "oauth".into(),
        masked_credential: None,
    };
    projection.settings_providers.default_model = Some(("kimi".into(), "kimi-latest".into()));
    assert!(projection.default_model_unavailable());
    // 已连接且在当前目录：可用。
    projection.settings_providers.default_model =
        Some(("kimi".into(), "kimi-k2-0905-preview".into()));
    assert!(!projection.default_model_unavailable());
}

#[test]
fn provider_status_refresh_failure_keeps_last_list_and_default() {
    // 页级刷新失败（OperationFailed → apply_failed）：保留旧列表与
    // 默认项，只记录错误，不伪造空态。
    let mut state = SettingsProvidersState::default();
    state.apply_loaded(ProviderAuthStatusData {
        providers: vec![ProviderAuthStatusEntry {
            provider_id: "kimi".into(),
            display_name: "Kimi".into(),
            endpoint_label: "https://api.kimi.com".into(),
            auth_methods: vec!["oauth".into()],
            credentials: Vec::new(),
            selection_mode: Default::default(),
            auth: ProviderAuthState::None,
            catalog: ProviderCatalogState::Unavailable {
                error: "offline".into(),
                fetched_at: None,
            },
            use_proxy: true,
        }],
        default: Some(DefaultModelPair {
            provider_id: "kimi".to_string(),
            model_id: "kimi-k2-0905-preview".to_string(),
        }),
        role_defaults: Default::default(),
    });
    state.apply_failed("query failed");
    assert_eq!(state.providers.len(), 1);
    assert_eq!(
        state.default_model,
        Some(("kimi".to_string(), "kimi-k2-0905-preview".to_string()))
    );
    assert_eq!(state.query.error.as_deref(), Some("query failed"));
    assert!(!state.query.loading);
}

#[test]
fn provider_card_expansion_defaults_collapsed_and_trims_to_list() {
    // ADR-056 D4：展开态按 provider_id 记忆；默认全部折叠；权威重查后
    // 只保留仍存在的条目，不为消失的 provider 维持幽灵展开位。
    let entry = |provider_id: &str| ProviderAuthStatusEntry {
        provider_id: provider_id.into(),
        display_name: provider_id.into(),
        endpoint_label: String::new(),
        auth_methods: vec!["api_key".into()],
        credentials: Vec::new(),
        selection_mode: Default::default(),
        auth: ProviderAuthState::None,
        catalog: ProviderCatalogState::Unavailable {
            error: "offline".into(),
            fetched_at: None,
        },
        use_proxy: true,
    };
    let mut state = SettingsProvidersState::default();
    state.apply_loaded(ProviderAuthStatusData {
        providers: vec![entry("kimi"), entry("glm")],
        default: None,
        role_defaults: Default::default(),
    });
    assert!(!state.provider_expanded("kimi"));
    assert!(!state.provider_expanded("glm"));
    state.toggle_provider_expanded("kimi");
    assert!(state.provider_expanded("kimi"));
    // 再点一次折叠；不同 provider 互不影响。
    state.toggle_provider_expanded("kimi");
    assert!(!state.provider_expanded("kimi"));
    state.toggle_provider_expanded("glm");
    assert!(state.provider_expanded("glm"));
    assert!(!state.provider_expanded("kimi"));
    // 权威重查（glm 已消失）：kimi 展开保留、glm 展开随清单裁剪。
    state.toggle_provider_expanded("kimi");
    state.apply_loaded(ProviderAuthStatusData {
        providers: vec![entry("kimi")],
        default: None,
        role_defaults: Default::default(),
    });
    assert!(state.provider_expanded("kimi"));
    assert!(!state.provider_expanded("glm"));
    // 查询失败保留旧清单与展开态（不清、不伪造）。
    state.apply_failed("query failed");
    assert!(state.provider_expanded("kimi"));
}

#[test]
fn general_settings_parses_host_proxy_url() {
    assert_eq!(
        serde_json::from_value::<GeneralSettingsData>(
            json!({ "proxy_url": "http://127.0.0.1:7890" })
        )
        .expect("parse proxy_url string")
        .proxy_url,
        Some("http://127.0.0.1:7890".into())
    );
    assert_eq!(
        serde_json::from_value::<GeneralSettingsData>(json!({ "proxy_url": null }))
            .expect("parse null proxy_url")
            .proxy_url,
        None
    );
    let mut state = SettingsGeneralState::default();
    state.apply_loaded(GeneralSettingsData {
        proxy_url: Some("http://127.0.0.1:7890".into()),
    });
    assert!(state.query.available);
    assert_eq!(state.proxy_url.as_deref(), Some("http://127.0.0.1:7890"));
    state.apply_loaded(GeneralSettingsData { proxy_url: None });
    assert_eq!(state.proxy_url, None);
    assert!(state.query.available);
}

#[test]
fn general_settings_fails_closed_on_malformed_payload() {
    assert!(serde_json::from_value::<GeneralSettingsData>(json!({})).is_err());
    assert!(serde_json::from_value::<GeneralSettingsData>(json!({ "proxy_url": 7 })).is_err());
    assert!(
        serde_json::from_value::<GeneralSettingsData>(json!({ "proxy_url": { "url": "x" } }))
            .is_err()
    );
    let mut state = SettingsGeneralState::default();
    state.apply_failed("malformed payload");
    assert!(!state.query.available);
    assert_eq!(state.proxy_url, None);
    assert_eq!(state.query.error.as_deref(), Some("malformed payload"));
}

#[test]
fn general_settings_stale_keeps_last_value_and_disables_writes() {
    let mut state = SettingsGeneralState::default();
    state.apply_loaded(GeneralSettingsData {
        proxy_url: Some("http://127.0.0.1:7890".into()),
    });
    assert!(state.writes_enabled(true));
    state.mark_stale("socket closed");
    assert_eq!(state.proxy_url.as_deref(), Some("http://127.0.0.1:7890"));
    assert!(state.query.available);
    assert_eq!(state.query.stale_reason.as_deref(), Some("socket closed"));
    assert!(!state.writes_enabled(true));
    assert!(!state.writes_enabled(false));
    state.apply_failed("query failed");
    assert_eq!(state.proxy_url.as_deref(), Some("http://127.0.0.1:7890"));
    assert!(state.query.available);
}

#[test]
fn permissions_settings_parses_host_triple() {
    // 主路径：四元组解析（null global = 未设置）+ 全五档 wire 串往返。
    let data = serde_json::from_value::<PermissionsSettingsData>(json!({
        "approval_mode": "ask_for_writes",
        "workspace_trusted": true,
        "trust_workspaces_global": null,
        "workspace_id": "workspace-1"
    }))
    .expect("parse permissions settings");
    assert_eq!(data.approval_mode, ApprovalModeWire::AskForWrites);
    assert!(data.workspace_trusted);
    assert_eq!(data.trust_workspaces_global, None);
    assert_eq!(data.workspace_id, "workspace-1");
    for mode in [
        ApprovalModeWire::AlwaysAsk,
        ApprovalModeWire::AskForWrites,
        ApprovalModeWire::AskForDangerous,
        ApprovalModeWire::NeverAsk,
        ApprovalModeWire::ReadOnly,
    ] {
        let parsed = serde_json::from_value::<PermissionsSettingsData>(json!({
            "approval_mode": mode.as_str(),
            "workspace_trusted": false,
            "trust_workspaces_global": true,
            "workspace_id": "workspace-1"
        }))
        .expect("known mode parses");
        assert_eq!(parsed.approval_mode, mode);
    }
    let mut state = SettingsPermissionsState::default();
    state.apply_loaded(data);
    assert!(state.query.available);
    assert_eq!(state.approval_mode, Some(ApprovalModeWire::AskForWrites));
    assert!(state.writes_enabled(true));
    // 写回执按字段确认（回执即写后状态）。
    state.confirm_approval_mode(ApprovalModeWire::NeverAsk);
    assert_eq!(state.approval_mode, Some(ApprovalModeWire::NeverAsk));
    state.confirm_workspace_trusted(false);
    assert!(!state.workspace_trusted);
}

#[test]
fn permissions_settings_fails_closed_on_malformed_payload() {
    assert!(serde_json::from_value::<PermissionsSettingsData>(json!({})).is_err());
    assert!(serde_json::from_value::<PermissionsSettingsData>(
        json!({ "approval_mode": "always_ask" })
    )
    .is_err());
    assert!(serde_json::from_value::<PermissionsSettingsData>(json!({
        "approval_mode": "yolo",
        "workspace_trusted": false,
        "trust_workspaces_global": null,
        "workspace_id": "workspace-1"
    }))
    .is_err());
    assert!(serde_json::from_value::<PermissionsSettingsData>(json!({
        "approval_mode": 7,
        "workspace_trusted": false,
        "trust_workspaces_global": null,
        "workspace_id": "workspace-1"
    }))
    .is_err());
    assert!(serde_json::from_value::<PermissionsSettingsData>(json!({
        "approval_mode": "read_only",
        "workspace_trusted": "yes",
        "trust_workspaces_global": null,
        "workspace_id": "workspace-1"
    }))
    .is_err());
    assert!(serde_json::from_value::<PermissionsSettingsData>(json!({
        "approval_mode": "read_only",
        "workspace_trusted": false,
        "trust_workspaces_global": "true",
        "workspace_id": "workspace-1"
    }))
    .is_err());
    // 缺 workspace_id 同样 fail-closed（ADR-048 D1 实现期修订字段）。
    assert!(serde_json::from_value::<PermissionsSettingsData>(json!({
        "approval_mode": "read_only",
        "workspace_trusted": false,
        "trust_workspaces_global": null
    }))
    .is_err());
    let mut state = SettingsPermissionsState::default();
    state.apply_failed("malformed payload");
    assert!(!state.query.available);
    assert_eq!(state.approval_mode, None);
    assert!(!state.workspace_trusted);
    assert_eq!(state.query.error.as_deref(), Some("malformed payload"));
}

#[test]
fn permissions_settings_stale_keeps_last_values_and_disables_writes() {
    let mut state = SettingsPermissionsState::default();
    state.apply_loaded(
        serde_json::from_value::<PermissionsSettingsData>(json!({
            "approval_mode": "ask_for_dangerous",
            "workspace_trusted": true,
            "trust_workspaces_global": null,
            "workspace_id": "workspace-1"
        }))
        .expect("parse"),
    );
    assert!(state.writes_enabled(true));
    state.mark_stale("socket closed");
    assert_eq!(state.approval_mode, Some(ApprovalModeWire::AskForDangerous));
    assert!(state.workspace_trusted);
    assert_eq!(state.trust_workspaces_global, None);
    assert!(state.query.available);
    assert_eq!(state.query.stale_reason.as_deref(), Some("socket closed"));
    assert!(!state.writes_enabled(true));
    assert!(!state.writes_enabled(false));
    // 写失败保旧（fail-closed）：值不动，只记录错误。
    state.apply_failed("set approval mode failed");
    assert_eq!(state.approval_mode, Some(ApprovalModeWire::AskForDangerous));
    assert!(state.workspace_trusted);
    assert!(state.query.available);
}

#[test]
fn terminal_settings_main_path_confirms_full_state_and_sizes_new_terminal() {
    // 主路径：解析应用 + 全态写串联 + 初始尺寸取生效值（ADR-050 D2-D4）。
    let mut state = SettingsTerminalState::default();
    assert_eq!(state.effective_size(), (80, 24), "unqueried falls back");
    state.apply_loaded(
        serde_json::from_value::<TerminalSettingsData>(json!({
            "shell": "/bin/zsh", "columns": 120, "rows": 40
        }))
        .expect("parse terminal settings"),
    );
    assert!(state.query.available);
    assert!(state.writes_enabled(true));
    assert_eq!(state.shell.as_deref(), Some("/bin/zsh"));
    assert_eq!(state.effective_size(), (120, 40));
    // 全态写回执（shell=null 清除 + 新尺寸）即写后状态。
    state.apply_confirmed(
        serde_json::from_value::<TerminalSettingsData>(json!({
            "shell": null, "columns": 100, "rows": 30
        }))
        .expect("parse clear receipt"),
    );
    assert_eq!(state.shell, None);
    assert_eq!(state.effective_size(), (100, 30));
    // 新建终端投影初始尺寸取生效值（不置 resize_confirmed，回执才确认）。
    let mut projection = DesktopProjection::default();
    projection.workspace_id = Some("ws-1".into());
    projection.settings_terminal = state;
    projection.apply_terminal_created("ws-1".into(), "term-1".into());
    let (columns, rows) = projection.settings_terminal.effective_size();
    assert!(projection.apply_terminal_initial_size("term-1", columns, rows));
    assert_eq!(
        (projection.terminal.columns, projection.terminal.rows),
        (100, 30)
    );
    assert!(!projection.terminal.resize_confirmed);
}

#[test]
fn terminal_settings_fails_closed_on_malformed_payload() {
    assert!(serde_json::from_value::<TerminalSettingsData>(json!({})).is_err());
    assert!(
        serde_json::from_value::<TerminalSettingsData>(json!({ "columns": 80, "rows": 24 }))
            .is_err()
    );
    assert!(serde_json::from_value::<TerminalSettingsData>(json!({
        "shell": null, "rows": 24
    }))
    .is_err());
    assert!(serde_json::from_value::<TerminalSettingsData>(json!({
        "shell": 7, "columns": 80, "rows": 24
    }))
    .is_err());
    assert!(serde_json::from_value::<TerminalSettingsData>(json!({
        "shell": null, "columns": "80", "rows": 24
    }))
    .is_err());
    assert!(serde_json::from_value::<TerminalSettingsData>(json!({
        "shell": null, "columns": 80, "rows": 70000
    }))
    .is_err());
    let mut state = SettingsTerminalState::default();
    state.apply_failed("malformed payload");
    assert!(!state.query.available);
    assert_eq!(state.shell, None);
    assert_eq!((state.columns, state.rows), (0, 0));
    assert_eq!(state.query.error.as_deref(), Some("malformed payload"));
}

fn settings_state_with_provider(auth_methods: &[&str]) -> SettingsProvidersState {
    let mut state = SettingsProvidersState::default();
    state.apply_loaded(ProviderAuthStatusData {
        providers: vec![ProviderAuthStatusEntry {
            provider_id: "kimi".into(),
            display_name: "Kimi".into(),
            endpoint_label: "https://api.moonshot.cn".into(),
            auth_methods: auth_methods
                .iter()
                .map(|method| method.to_string())
                .collect(),
            credentials: Vec::new(),
            selection_mode: Default::default(),
            auth: ProviderAuthState::None,
            catalog: ProviderCatalogState::Unavailable {
                error: "offline".into(),
                fetched_at: None,
            },
            use_proxy: true,
        }],
        default: None,
        role_defaults: Default::default(),
    });
    state
}

fn provider_auth(state: &SettingsProvidersState) -> &ProviderAuthState {
    &state.providers[0].auth
}

#[test]
fn auth_changed_states_parse_and_apply_to_provider_auth() {
    // wire 形态（tag=type / content=data）六态解析。
    assert_eq!(
        parse_auth_change(&json!({ "type": "pending" })),
        Ok(AuthChange::Pending)
    );
    assert_eq!(
        parse_auth_change(&json!({
            "type": "succeeded",
            "data": { "method": "api_key", "masked_credential": "sk-…ab12" }
        })),
        Ok(AuthChange::Succeeded {
            method: "api_key".into(),
            masked_credential: "sk-…ab12".into()
        })
    );
    assert_eq!(
        parse_auth_change(&json!({
            "type": "failed",
            "data": { "error": "invalid key" }
        })),
        Ok(AuthChange::Failed {
            error: "invalid key".into()
        })
    );
    assert_eq!(
        parse_auth_change(&json!({ "type": "cancelled" })),
        Ok(AuthChange::Cancelled)
    );
    assert_eq!(
        parse_auth_change(&json!({ "type": "expired" })),
        Ok(AuthChange::Expired)
    );
    assert_eq!(
        parse_auth_change(&json!({ "type": "removed" })),
        Ok(AuthChange::Removed)
    );

    // Pending → Connecting。
    let mut state = settings_state_with_provider(&["oauth"]);
    state.apply_auth_changed_value("kimi", &json!({ "type": "pending" }));
    assert_eq!(*provider_auth(&state), ProviderAuthState::Connecting);

    // auth_start 回执登记等待详情；Succeeded 清等待、置 Connected，
    // 并置再查询提示（认证成功≠目录成功）。
    state.apply_auth_started(
        "kimi",
        AuthStartData {
            verification_url: "https://example/verify".into(),
            user_code: Some("ABCD".into()),
            expires_at: Some("2026-09-02T09:00:00Z".into()),
        },
    );
    assert_eq!(state.oauth_waits["kimi"].user_code.as_deref(), Some("ABCD"));
    state.apply_auth_changed_value(
        "kimi",
        &json!({
            "type": "succeeded",
            "data": { "method": "oauth", "masked_credential": "mo…cd" }
        }),
    );
    assert_eq!(
        *provider_auth(&state),
        ProviderAuthState::Connected {
            method: "oauth".into(),
            masked_credential: Some("mo…cd".into())
        }
    );
    assert!(!state.oauth_waits.contains_key("kimi"));
    assert!(state.take_pending_status_refresh());
    assert!(!state.pending_status_refresh);

    // Failed → Error（只承载 Host 已脱敏 message）。
    state.apply_auth_changed_value(
        "kimi",
        &json!({ "type": "failed", "data": { "error": "denied" } }),
    );
    assert_eq!(
        *provider_auth(&state),
        ProviderAuthState::Error {
            message: "denied".into()
        }
    );

    // Cancelled / Expired / Removed → None + 瞬态 note + 清等待。
    for (kind, note) in [
        ("cancelled", "Authorization cancelled"),
        ("expired", "Authorization expired"),
        ("removed", "Connection removed"),
    ] {
        state.apply_auth_started(
            "kimi",
            AuthStartData {
                verification_url: "u".into(),
                user_code: None,
                expires_at: None,
            },
        );
        state.apply_auth_changed_value("kimi", &json!({ "type": kind }));
        assert_eq!(*provider_auth(&state), ProviderAuthState::None, "{kind}");
        assert_eq!(state.auth_notes.get("kimi").map(String::as_str), Some(note));
        assert!(!state.oauth_waits.contains_key("kimi"), "{kind}");
        if kind == "removed" {
            assert!(state.take_pending_status_refresh(), "{kind}");
        } else {
            assert!(!state.pending_status_refresh, "{kind}");
        }
    }
    // 下一次权威状态到达即清空瞬态反馈。
    let providers = state.providers.clone();
    state.apply_loaded(ProviderAuthStatusData {
        providers,
        default: None,
        role_defaults: Default::default(),
    });
    assert!(state.auth_notes.is_empty());
}

#[test]
fn malformed_auth_change_fails_closed_without_state_landing() {
    let mut state = settings_state_with_provider(&["api_key"]);
    for payload in [
        json!({ "type": "mystery" }),
        json!({ "type": "succeeded", "data": { "method": "api_key" } }),
        json!({ "data": { "error": "x" } }),
    ] {
        assert!(!state.apply_auth_changed_value("kimi", &payload));
        assert_eq!(*provider_auth(&state), ProviderAuthState::None);
    }
    assert!(state
        .error
        .as_deref()
        .unwrap_or_default()
        .contains("malformed auth change"));
    assert!(state.oauth_waits.is_empty());
    assert!(state.auth_notes.is_empty());
    assert!(!state.pending_status_refresh);
}

#[test]
fn replace_flow_terminal_keeps_old_credential_and_triggers_requery() {
    // Connected 起点的 Replace 流程：Cancelled / Expired / Failed 不清
    // 旧凭证（Host 未删除），保留现状态并触发权威重查。
    let mut state = settings_state_with_provider(&["oauth"]);
    state.providers[0].auth = ProviderAuthState::Connected {
        method: "oauth".into(),
        masked_credential: Some("mo…cd".into()),
    };
    state.begin_auth_flow("kimi");
    // 乐观 / Pending 先置 Connecting（终态到达前的 UI 状态）。
    state.apply_auth_changed_value("kimi", &json!({ "type": "pending" }));
    assert_eq!(*provider_auth(&state), ProviderAuthState::Connecting);

    for kind in ["cancelled", "expired"] {
        state.apply_auth_changed_value("kimi", &json!({ "type": kind }));
        assert_eq!(
            *provider_auth(&state),
            ProviderAuthState::Connecting,
            "{kind}: replace keeps the old credential pending requery"
        );
        assert!(state.pending_status_refresh, "{kind}");
        assert!(state.take_pending_status_refresh());
    }

    // Failed：不降级 Error，失败原因走瞬态 note，重查置位。
    state.apply_auth_changed_value(
        "kimi",
        &json!({ "type": "failed", "data": { "error": "invalid key" } }),
    );
    assert_eq!(*provider_auth(&state), ProviderAuthState::Connecting);
    assert!(state.pending_status_refresh);
    assert_eq!(
        state.auth_notes.get("kimi").map(String::as_str),
        Some("Replacement failed · invalid key")
    );
    assert!(state.take_pending_status_refresh());

    // Removed：凭证确实删除，仍复位 ProviderAuthState::None。
    state.providers[0].auth = ProviderAuthState::Connected {
        method: "oauth".into(),
        masked_credential: Some("mo…cd".into()),
    };
    state.begin_auth_flow("kimi");
    state.apply_auth_changed_value("kimi", &json!({ "type": "removed" }));
    assert_eq!(*provider_auth(&state), ProviderAuthState::None);
    assert!(state.take_pending_status_refresh());

    // 权威数据到达即清基线（后续事件回到首连语义）。
    state.providers[0].auth = ProviderAuthState::Connected {
        method: "oauth".into(),
        masked_credential: Some("mo…cd".into()),
    };
    state.begin_auth_flow("kimi");
    let providers = state.providers.clone();
    let default_model = state.default_model.clone();
    state.apply_loaded(ProviderAuthStatusData {
        providers,
        default: default_model.map(|(provider_id, model_id)| DefaultModelPair {
            provider_id,
            model_id,
        }),
        role_defaults: Default::default(),
    });
    assert!(state.auth_replacing_connected.is_empty());
}

fn session_entry(id: &str, title: &str, updated: u64) -> Value {
    session_entry_in(id, title, updated, None)
}

fn session_entry_in(id: &str, title: &str, updated: u64, workspace_id: Option<&str>) -> Value {
    let mut entry = json!({
        "session_id": id,
        "title": title,
        "created_at_ms": 1,
        "updated_at_ms": updated,
        "active_branch": "main",
        "archived": false
    });
    if let Some(workspace_id) = workspace_id {
        entry["workspace_id"] = json!(workspace_id);
    }
    entry
}

fn session_entry_with_head(
    id: &str,
    title: &str,
    updated: u64,
    head_sequence: u64,
    workspace_id: Option<&str>,
) -> Value {
    let mut entry = session_entry_in(id, title, updated, workspace_id);
    entry["branches"] = json!([{
        "branch_id": "main",
        "head_sequence": head_sequence,
        "active": true
    }]);
    entry
}

fn event(sequence: u64, payload: Value) -> AppEventEnvelope {
    serde_json::from_value(json!({
        "api_version": { "major": 1, "minor": 1 },
        "instance_id": "instance-1",
        "event_id": format!("app-{sequence}"),
        "global_sequence": sequence,
        "stream": { "type": "session", "id": "s-1" },
        "stream_sequence": sequence,
        "timestamp": 1_000 + sequence,
        "source": { "type": "core" },
        "payload": payload
    }))
    .expect("decode AppEventEnvelope")
}

fn run_changed(sequence: u64, state: &str) -> AppEventEnvelope {
    event(
        sequence,
        json!({ "type": "run_changed", "data": { "run_id": "r-1", "state": state } }),
    )
}

fn assistant_delta(sequence: u64, message_id: &str, delta: &str) -> AppEventEnvelope {
    event(
        sequence,
        json!({
            "type": "assistant_delta",
            "data": { "run_id": "r-1", "message_id": message_id, "delta": delta }
        }),
    )
}

fn page(items: Vec<Value>, complete: bool) -> TimelinePage {
    serde_json::from_value(json!({
        "items": items,
        "head_sequence": items.len() as u64,
        "complete": complete
    }))
    .expect("decode TimelinePage")
}

fn history_item(sequence: u64, kind: &str, extra: Value) -> Value {
    let mut item = json!({
        "sequence": sequence,
        "event_id": format!("hist-{sequence}"),
        "kind": kind,
        "run_id": "r-1",
        "timestamp": "2000"
    });
    if let Some(fields) = extra.as_object() {
        for (key, value) in fields {
            item[key] = value.clone();
        }
    }
    item
}

fn raw_entry(sequence: u64, kind: TimelineEntryKind, run_id: Option<&str>) -> TimelineEntry {
    TimelineEntry {
        sequence,
        event_id: format!("raw-{sequence}"),
        kind,
        fork_boundary: None,
        timestamp: "2000".into(),
        run_id: run_id.map(str::to_string),
    }
}

fn tool_entry(sequence: u64, run_id: &str, name: &str, status: &str) -> TimelineEntry {
    raw_entry(
        sequence,
        TimelineEntryKind::ToolCall {
            name: name.into(),
            status: status.into(),
            detail: None,
            arguments: None,
        },
        Some(run_id),
    )
}

fn terminal_entry(sequence: u64, boundary: ForkBoundary) -> TimelineEntry {
    let mut entry = raw_entry(
        sequence,
        TimelineEntryKind::RunState("run terminal".into()),
        Some("r-1"),
    );
    entry.fork_boundary = Some(boundary);
    entry
}

#[test]
fn subagent_conversation_selects_pages_and_filters_live_events() {
    let mut conversation = SubagentConversationState::default();
    assert!(conversation.select_agent("child-1"));
    let generation = conversation.begin_loading();
    let child_event = |sequence: u64, payload: Value| {
        serde_json::from_value(json!({
            "api_version": { "major": 1, "minor": 1 },
            "instance_id": "instance-1",
            "event_id": format!("app-{sequence}"),
            "global_sequence": sequence,
            "stream": { "type": "session", "id": "child-1" },
            "stream_sequence": sequence,
            "timestamp": 1_000 + sequence,
            "source": { "type": "core" },
            "payload": payload
        }))
        .expect("decode child AppEventEnvelope")
    };
    let history = page(
        vec![
            history_item(1, "user_message", json!({ "text": "Fix the failing test" })),
            history_item(
                2,
                "assistant_message",
                json!({ "text": "Working on it", "message_id": "m-child-1" }),
            ),
        ],
        true,
    );
    conversation.apply_page("child-1", generation, &history);
    assert!(!conversation.loading);
    assert_eq!(conversation.timeline.entries.len(), 2);
    // 同页重放（终态后的权威重查）：去重，不双份。
    conversation.apply_page("child-1", generation, &history);
    assert_eq!(conversation.timeline.entries.len(), 2);
    // 其他会话的事件与非被选代理的页面 fail-closed 忽略。
    assert!(!conversation.apply_live_event(&assistant_delta(9, "m-x", "noise")));
    conversation.apply_page("child-2", generation, &history);
    assert_eq!(conversation.timeline.entries.len(), 2);
    // 子会话 live 事件按 stream 过滤后喂独立 reducer。
    let delta = child_event(
        5,
        json!({
            "type": "assistant_delta",
            "data": { "run_id": "r-child", "message_id": "m-child-2", "delta": "done" }
        }),
    );
    assert!(conversation.apply_live_event(&delta));
    assert_eq!(conversation.timeline.entries.len(), 3);
    // 过代际回执丢弃：Refresh / 终态重查并发时旧链的迟到失败不得污染
    // 新链（新链成功后 error 已清，旧链失败按旧代际到达应被忽略）。
    let refreshed = conversation.begin_loading();
    assert_ne!(refreshed, generation);
    conversation.apply_page("child-1", refreshed, &history);
    assert_eq!(conversation.error, None);
    conversation.apply_failed("child-1", generation, "stale chain failure");
    assert_eq!(conversation.error, None);
    conversation.apply_failed("child-1", refreshed, "connection lost");
    assert_eq!(conversation.error.as_deref(), Some("connection lost"));
    // 换代理即整体复位。
    assert!(conversation.select_agent("child-2"));
    assert!(conversation.timeline.entries.is_empty());
    assert_eq!(conversation.error, None);
}

#[test]
fn snapshot_rebuilds_sessions_and_events_rebuild_timeline() {
    let snapshot = snapshot_with_sessions(vec![
        session_entry("s-old", "Old", 10),
        session_entry("s-new", "New", 20),
    ]);
    let mut projection = DesktopProjection::from_snapshot(&snapshot);
    assert_eq!(projection.workspace_id.as_deref(), Some("ws-default"));
    // 按 updated_at_ms 倒序，最新 session 在最前。
    assert_eq!(projection.sessions[0].session_id, "s-new");
    assert_eq!(projection.sessions.len(), 2);

    projection.set_connection(ConnectionState::Connected {
        instance_id: "instance-1".into(),
    });
    projection.select_session("s-1");

    assert!(projection.apply_event(&run_changed(1, "created")));
    assert!(projection.apply_event(&assistant_delta(2, "m-1", "Hello ")));
    assert!(projection.apply_event(&assistant_delta(3, "m-1", "world")));
    assert!(projection.apply_event(&run_changed(4, "completed")));
    // 终态清空 active_run_id，Composer 恢复可用。
    assert_eq!(projection.active_run_id, None);

    let texts: Vec<String> = projection
        .timeline
        .iter()
        .map(|entry| match &entry.kind {
            TimelineEntryKind::AssistantMessage { text } => format!("assistant:{text}"),
            TimelineEntryKind::RunState(state) => format!("run:{state}"),
            other => format!("other:{other:?}"),
        })
        .collect();
    assert_eq!(
        texts,
        vec![
            "run:run started".to_string(),
            "assistant:Hello world".to_string(),
            "run:run completed".to_string()
        ]
    );
}

#[test]
fn approval_card_clears_on_terminal_run() {
    let mut projection = DesktopProjection::default();
    projection.select_session("s-1");
    assert!(projection.apply_event(&event(
        1,
        json!({
            "type": "tool_approval_required",
            "data": {
                "run_id": "r-1",
                "tool_call_id": "call-1",
                "reason": "write_file · notes.txt · Approve workspace file write"
            }
        }),
    )));
    assert_eq!(
        projection
            .pending_approval
            .as_ref()
            .map(|item| item.tool_name.as_str()),
        Some("write_file")
    );
    assert!(projection.apply_event(&run_changed(2, "cancelled")));
    assert_eq!(projection.pending_approval, None);
}

#[test]
fn snapshot_pending_approval_keeps_tool_preview() {
    let snapshot = snapshot_with_runs_and_approvals(
        vec![],
        vec![json!({
            "run_id": "r-live",
            "session_id": "s-1",
            "tool_call_id": "call-terminal",
            "tool_name": "terminal",
            "message": "tool `terminal` requires explicit approval",
            "relative_path": null,
            "preview": "{\n  \"action\": \"write\",\n  \"command\": \"printf 'TERM-0916-OK\\n'\"\n}"
        })],
    );
    let mut projection = DesktopProjection::from_snapshot(&snapshot);
    projection.select_session("s-1");
    let pending = projection
        .pending_approval
        .as_ref()
        .expect("pending approval");
    assert_eq!(pending.tool_name, "terminal");
    assert_eq!(
        pending.reason,
        "terminal · tool `terminal` requires explicit approval"
    );
    assert_eq!(
        pending.detail.as_deref(),
        Some("{\n  \"action\": \"write\",\n  \"command\": \"printf 'TERM-0916-OK\\n'\"\n}")
    );
}

#[test]
fn live_approval_event_preserves_snapshot_preview() {
    let snapshot = snapshot_with_runs_and_approvals(
        vec![],
        vec![json!({
            "run_id": "r-live",
            "session_id": "s-1",
            "tool_call_id": "call-terminal",
            "tool_name": "terminal",
            "message": "tool `terminal` requires explicit approval",
            "relative_path": null,
            "preview": "{\n  \"action\": \"write\"\n}"
        })],
    );
    let mut projection = DesktopProjection::from_snapshot(&snapshot);
    projection.select_session("s-1");
    assert!(projection.apply_event(&event(
        1,
        json!({
            "type": "tool_approval_required",
            "data": {
                "run_id": "r-live",
                "tool_call_id": "call-terminal",
                "reason": "tool `terminal` requires approval"
            }
        }),
    )));
    let pending = projection
        .pending_approval
        .as_ref()
        .expect("pending approval");
    assert_eq!(pending.tool_name, "terminal");
    assert_eq!(
        pending.reason,
        "terminal · tool `terminal` requires explicit approval"
    );
    assert_eq!(
        pending.detail.as_deref(),
        Some("{\n  \"action\": \"write\"\n}")
    );
}

#[test]
fn pending_model_is_overwritten_by_diagnostic() {
    let mut projection = DesktopProjection::default();
    projection.select_session("s-1");
    projection.set_pending_model("mock".into(), "model-2".into());
    assert!(projection.apply_event(&event(
        1,
        json!({
            "type": "diagnostic",
            "data": {
                "level": "info",
                "code": "model.switched",
                "message": "{\"to\":{\"provider\":\"mock\",\"model\":\"model-2\"}}"
            }
        }),
    )));
    assert_eq!(
        projection
            .selected_model
            .as_ref()
            .map(|(provider, model)| (provider.as_str(), model.as_str())),
        Some(("mock", "model-2"))
    );
    assert_eq!(projection.pending_model, None);
}

#[test]
fn sandbox_fallback_diagnostic_appears_on_timeline() {
    let mut projection = DesktopProjection::default();
    projection.select_session("s-1");
    assert!(projection.apply_event(&event(
        1,
        json!({
            "type": "diagnostic",
            "data": {
                "level": "info",
                "code": "sandbox.fallback",
                "message": "{\"message\":\"沙箱回退：isolation=soft backend=native_restricted\"}"
            }
        }),
    )));
    assert!(matches!(
        &projection.timeline[0].kind,
        TimelineEntryKind::RunState(text) if text.contains("沙箱回退")
    ));
}

fn snapshot_with_runs_and_approvals(runs: Vec<Value>, approvals: Vec<Value>) -> Snapshot {
    serde_json::from_value(json!({
        "instance_id": "instance-1",
        "snapshot_sequence": 0,
        "generated_at": 1,
        "sections": [
            {
                "kind": "session_tree",
                "revision": 1,
                "data": [session_entry("s-1", "One", 20)]
            },
            { "kind": "active_runs", "revision": 2, "data": runs },
            { "kind": "pending_tool_approvals", "revision": 3, "data": approvals }
        ]
    }))
    .expect("decode Snapshot")
}

#[test]
fn snapshot_active_runs_restore_cancel_target_on_select() {
    let snapshot = snapshot_with_runs_and_approvals(
        vec![json!({
            "run_id": "r-live",
            "session_id": "s-1",
            "started_at_ms": 1_700_000_000_000_u64
        })],
        vec![json!({
            "run_id": "r-live",
            "session_id": "s-1",
            "tool_call_id": "call-9",
            "tool_name": "write_file",
            "message": "Approve workspace file write",
            "relative_path": "notes.txt"
        })],
    );
    let mut projection = DesktopProjection::from_snapshot(&snapshot);
    assert_eq!(projection.active_run_id, None);
    projection.select_session("s-1");
    assert_eq!(projection.active_run_id.as_deref(), Some("r-live"));
    assert_eq!(projection.active_run_started_at_ms, Some(1_700_000_000_000));
    assert_eq!(
        projection
            .pending_approval
            .as_ref()
            .map(|item| item.tool_call_id.as_str()),
        Some("call-9")
    );
    assert_eq!(
        projection.run_status_label(1_700_000_045_000),
        "↑ — · ↓ — · Duration 00:45"
    );
}

#[test]
fn session_live_status_running_needs_input_priority_and_plain() {
    let snapshot = snapshot_with_runs_and_approvals(
        vec![
            json!({
                "run_id": "r-run",
                "session_id": "s-run",
                "started_at_ms": 10_u64
            }),
            json!({
                "run_id": "r-both",
                "session_id": "s-both",
                "started_at_ms": 11_u64
            }),
        ],
        vec![
            json!({
                "run_id": "r-both",
                "session_id": "s-both",
                "tool_call_id": "c-both",
                "tool_name": "write_file",
                "message": "Approve workspace file write"
            }),
            json!({
                "run_id": "r-wait",
                "session_id": "s-wait",
                "tool_call_id": "c-wait",
                "tool_name": "bash",
                "message": "Approve command"
            }),
        ],
    );
    let mut projection = DesktopProjection::from_snapshot(&snapshot);
    assert_eq!(
        projection.session_live_status("s-run"),
        Some(SessionLiveStatus::Running)
    );
    // 与 Running 并存时 Needs input 优先。
    assert_eq!(
        projection.session_live_status("s-both"),
        Some(SessionLiveStatus::NeedsInput)
    );
    assert_eq!(
        projection.session_live_status("s-wait"),
        Some(SessionLiveStatus::NeedsInput)
    );
    // 无 live 状态：不声明语义（空心灰圆）。
    assert_eq!(projection.session_live_status("s-idle"), None);

    // live ToolApprovalRequired 归属当时的 active session。
    projection.select_session("s-1");
    assert!(projection.apply_event(&event(
        1,
        json!({
            "type": "tool_approval_required",
            "data": {
                "run_id": "r-live",
                "tool_call_id": "c-live",
                "reason": "bash · run.sh · Approve command"
            }
        }),
    )));
    assert_eq!(
        projection.session_live_status("s-1"),
        Some(SessionLiveStatus::NeedsInput)
    );

    // 无 session 归属字段的 snapshot pending 归 active session
    // （与 pending_for_active_session 同规）。
    let orphan: Snapshot = serde_json::from_value(json!({
        "instance_id": "instance-1",
        "snapshot_sequence": 0,
        "generated_at": 1,
        "sections": [
            {
                "kind": "pending_tool_approvals",
                "revision": 1,
                "data": [
                    {
                        "run_id": "r-x",
                        "tool_call_id": "c-x",
                        "tool_name": "bash",
                        "message": "Approve command"
                    }
                ]
            }
        ]
    }))
    .expect("decode Snapshot");
    let mut orphan_projection = DesktopProjection::from_snapshot(&orphan);
    assert_eq!(orphan_projection.session_live_status("s-any"), None);
    orphan_projection.select_session("s-1");
    assert_eq!(
        orphan_projection.session_live_status("s-1"),
        Some(SessionLiveStatus::NeedsInput)
    );
}

#[test]
fn run_status_label_uses_final_order_and_vertical_separators() {
    let mut projection = DesktopProjection::default();
    assert_eq!(projection.run_status_label(0), "↑ — · ↓ — · Duration —");
    projection.select_session("s-1");
    let usage_page = page(
        vec![history_item(
            1,
            "run_completed",
            json!({
                "text": r#"{"input_tokens":12,"output_tokens":7}"#
            }),
        )],
        true,
    );
    projection.apply_timeline_page(&usage_page);
    projection.apply_timeline_page(&usage_page);
    assert_eq!(projection.run_status_label(0), "↑ 12 · ↓ 7 · Duration —");
    projection.select_session("s-2");
    assert_eq!(projection.run_status_label(0), "↑ — · ↓ — · Duration —");
    // active run 缺权威起始时间：时长诚实显示 —，不编造 mm:ss。
    projection.active_run_id = Some("r-unknown-start".into());
    assert_eq!(projection.run_status_label(0), "↑ — · ↓ — · Duration —");
}

#[test]
fn run_status_label_adds_tokens_per_second_when_span_is_known() {
    let mut projection = DesktopProjection::default();
    projection.select_session("s-1");
    let usage_page = page(
        vec![
            history_item(
                1,
                "user_message",
                json!({ "text": "hi", "timestamp": "1000" }),
            ),
            history_item(
                2,
                "run_completed",
                json!({
                    "text": r#"{"input_tokens":12,"output_tokens":7}"#,
                    "timestamp": "1400"
                }),
            ),
        ],
        true,
    );
    projection.apply_timeline_page(&usage_page);
    assert_eq!(
        projection.run_status_label(0),
        "↑ 12 · ↓ 7 · Duration 00:00 · 18 tok/s"
    );
}

#[test]
fn run_status_label_previews_visible_text_then_snaps_to_terminal_usage() {
    let mut projection = DesktopProjection::default();
    projection.select_session("s-1");
    projection.note_session_run("s-1", "r-1", 1_000);
    assert!(projection.note_user_echo("s-1", "r-1", "hello world", 1_000));
    assert!(projection.apply_event(&assistant_delta(2, "m-1", "你好")));
    let live = projection.run_usage_display(Some("r-1"), 3_500);
    assert!(live.estimated);
    assert_eq!(live.input_tokens, Some(4));
    assert_eq!(live.output_tokens, Some(2));
    assert_eq!(live.duration_text(), "00:02");
    assert_eq!(
        projection.run_status_label(3_500),
        "↑ 4 · ↓ 2 · Duration 00:02"
    );

    assert!(projection.apply_event(&assistant_delta(3, "m-1", "世界")));
    let grown = projection.run_usage_display(Some("r-1"), 4_000);
    assert!(grown.output_tokens.unwrap() > live.output_tokens.unwrap());

    projection.apply_timeline_page(&page(
        vec![history_item(
            4,
            "run_completed",
            json!({
                "text": r#"{"input_tokens":12,"output_tokens":7}"#,
                "timestamp": "4000"
            }),
        )],
        true,
    ));
    projection.active_run_id = None;
    projection.active_run_started_at_ms = None;
    let frozen = projection.run_usage_display(Some("r-1"), 9_000);
    assert!(!frozen.estimated);
    assert_eq!(frozen.input_tokens, Some(12));
    assert_eq!(frozen.output_tokens, Some(7));
    assert_eq!(frozen.duration_text(), "00:03");
}

#[test]
fn run_status_label_terminal_without_persisted_usage_shows_unknown() {
    let mut projection = DesktopProjection::default();
    projection.select_session("s-1");
    assert!(projection.note_user_echo("s-1", "r-1", "hello world", 1_000));
    assert!(projection.apply_event(&assistant_delta(2, "m-1", "你好")));
    // 终态（无 active run）且无持久化 usage：字符估算只服务 live，
    // 终态按「缺失为未知」显示 —，不拿估算冒充权威读数。
    let terminal = projection.run_usage_display(Some("r-1"), 9_000);
    assert!(!terminal.live);
    assert!(!terminal.estimated);
    assert_eq!(terminal.input_tokens, None);
    assert_eq!(terminal.output_tokens, None);
    assert_eq!(terminal.tok_s, None);
    assert_eq!(
        projection.run_status_label(9_000),
        "↑ — · ↓ — · Duration 00:00"
    );
}

#[test]
fn visible_token_segments_match_concat_and_idle_run_is_unknown() {
    use super::session::{estimate_visible_tokens, VisibleTokenEstimate};

    // 中英混排，且有一段从英文单词中间切开，最后一段只有空白。
    // latin 必须跨段保留，不能各段取整后再相加。
    let segments = ["中ab", "cd文", "xy", " z ", "\t"];
    let joined = segments.concat();
    let mut estimate = VisibleTokenEstimate::new();
    for segment in segments {
        estimate.feed(segment);
    }
    let segmented = estimate.finish();
    assert_eq!(segmented, estimate_visible_tokens(&joined));
    let separate: u64 = segments
        .iter()
        .map(|segment| estimate_visible_tokens(segment))
        .sum();
    assert_ne!(segmented, separate);

    let mut projection = DesktopProjection::default();
    projection.active_run_id = Some("r-1".into());
    projection.timeline.entries = vec![
        raw_entry(
            1,
            TimelineEntryKind::UserMessage {
                text: "中ab".into(),
            },
            Some("r-1"),
        ),
        raw_entry(
            2,
            TimelineEntryKind::AssistantMessage { text: "he".into() },
            Some("r-1"),
        ),
        raw_entry(
            3,
            TimelineEntryKind::UserMessage {
                text: "cd文".into(),
            },
            Some("r-1"),
        ),
        raw_entry(
            4,
            TimelineEntryKind::AssistantMessage { text: "ll".into() },
            Some("r-1"),
        ),
        raw_entry(
            5,
            TimelineEntryKind::UserMessage { text: "xy".into() },
            Some("r-1"),
        ),
        raw_entry(
            6,
            TimelineEntryKind::Thinking {
                text: "o尾".into()
            },
            Some("r-1"),
        ),
        raw_entry(
            7,
            TimelineEntryKind::UserMessage { text: " z ".into() },
            Some("r-1"),
        ),
        raw_entry(
            8,
            TimelineEntryKind::UserMessage { text: "\t".into() },
            Some("r-1"),
        ),
        // 其它 Run 的正文不计入本轮预览。
        raw_entry(
            9,
            TimelineEntryKind::UserMessage {
                text: "zzzzzzzz".into(),
            },
            Some("r-other"),
        ),
        raw_entry(
            10,
            TimelineEntryKind::AssistantMessage {
                text: "其他".into(),
            },
            Some("r-other"),
        ),
    ];
    let live = projection.run_usage_display(Some("r-1"), 5_000);
    assert!(live.live);
    assert!(live.estimated);
    assert!(live.tok_s.is_none());
    assert_eq!(live.input_tokens, Some(segmented));
    assert_eq!(live.output_tokens, Some(estimate_visible_tokens("hello尾")));

    projection.active_run_id = None;
    let idle = projection.run_usage_display(Some("r-1"), 9_000);
    assert!(!idle.live);
    assert!(!idle.estimated);
    assert_eq!(idle.input_tokens, None);
    assert_eq!(idle.output_tokens, None);
    assert_eq!(idle.input_text(), "—");
    assert_eq!(idle.output_text(), "—");
}

#[test]
fn timeline_rows_append_live_metrics_until_terminal() {
    let mut projection = DesktopProjection::default();
    projection.timeline.entries = vec![raw_entry(
        1,
        TimelineEntryKind::UserMessage { text: "go".into() },
        Some("r-1"),
    )];
    projection.active_run_id = Some("r-1".into());
    assert_eq!(
        projection.timeline_rows(),
        vec![
            TimelineRow::Message { entry_index: 0 },
            TimelineRow::LiveRunMetrics,
        ]
    );
    projection.active_run_id = None;
    assert_eq!(
        projection.timeline_rows(),
        vec![TimelineRow::Message { entry_index: 0 }]
    );
}

/// R3 Wave A 审查修复（P1）：live RunChanged 非终态登记 run 成员（含
/// 非 active 的后台会话），终态按 run_id 移除并清 pendings——rail
/// 状态点不假阴性也不陈旧残留。
#[test]
fn session_live_status_tracks_live_run_changed_membership() {
    let mut projection = DesktopProjection::default();
    projection.select_session("s-1");
    // live 非终态：active 会话登记 Running。
    assert!(projection.apply_event(&run_changed(1, "created")));
    assert_eq!(
        projection.session_live_status("s-1"),
        Some(SessionLiveStatus::Running)
    );
    // 后台会话的 RunChanged 同样登记（不过 active 闸门）。
    let background = serde_json::from_value(json!({
        "api_version": { "major": 1, "minor": 1 },
        "instance_id": "instance-1",
        "event_id": "app-2",
        "global_sequence": 2,
        "stream": { "type": "session", "id": "s-2" },
        "stream_sequence": 2,
        "timestamp": 1_002,
        "source": { "type": "core" },
        "payload": { "type": "run_changed", "data": { "run_id": "r-2", "state": "created" } }
    }))
    .expect("decode AppEventEnvelope");
    assert!(projection.apply_event(&background));
    assert_eq!(
        projection.session_live_status("s-2"),
        Some(SessionLiveStatus::Running)
    );
    // 终态移除：蓝点不残留；同 run 的 pending 一并清除。
    assert!(projection.apply_event(&event(
        3,
        json!({
            "type": "tool_approval_required",
            "data": {
                "run_id": "r-1",
                "tool_call_id": "c-1",
                "reason": "bash · run.sh · Approve command"
            }
        }),
    )));
    assert_eq!(
        projection.session_live_status("s-1"),
        Some(SessionLiveStatus::NeedsInput)
    );
    assert!(projection.apply_event(&run_changed(4, "completed")));
    assert_eq!(projection.session_live_status("s-1"), None);
    assert!(projection.snapshot_pendings.is_empty());
    // 后台会话终态同样清除（用 completed：failed / interrupted 会按
    // R3 Wave B 语义派生 Blocked，另行专项测试）。
    let background_done = serde_json::from_value(json!({
        "api_version": { "major": 1, "minor": 1 },
        "instance_id": "instance-1",
        "event_id": "app-5",
        "global_sequence": 5,
        "stream": { "type": "session", "id": "s-2" },
        "stream_sequence": 5,
        "timestamp": 1_005,
        "source": { "type": "core" },
        "payload": { "type": "run_changed", "data": { "run_id": "r-2", "state": "completed" } }
    }))
    .expect("decode AppEventEnvelope");
    assert!(projection.apply_event(&background_done));
    assert_eq!(projection.session_live_status("s-2"), None);
    assert!(projection.active_runs.is_empty());
}

#[test]
fn note_session_run_marks_running_before_live_run_changed() {
    let mut projection = DesktopProjection::default();
    projection.select_session("s-1");
    projection.note_session_run("s-1", "r-1", 1_000);
    assert_eq!(
        projection.session_live_status("s-1"),
        Some(SessionLiveStatus::Running)
    );
    assert_eq!(projection.active_run_id.as_deref(), Some("r-1"));
    // 随后的 live RunChanged 不得重复登记。
    assert!(projection.apply_event(&run_changed(1, "created")));
    assert_eq!(
        projection
            .active_runs
            .iter()
            .filter(|run| run.run_id == "r-1")
            .count(),
        1
    );
    assert!(projection.apply_event(&run_changed(2, "completed")));
    assert_eq!(projection.session_live_status("s-1"), None);
}

/// R4 Wave B WS-4a：用户消息乐观回显——active session 回执即上屏，
/// 后续 wire 事件严格落在 echo 之后；非 active 不产生行。
#[test]
fn note_user_echo_appends_active_then_wire_events_land_after() {
    // entries 为空的理论分支：sequence 兜底 0。
    let mut fresh = DesktopProjection::default();
    fresh.select_session("s-1");
    assert!(fresh.note_user_echo("s-1", "r-0", "first", 1_000));
    assert_eq!(fresh.timeline.len(), 1);
    assert_eq!(fresh.timeline[0].sequence, 0);

    let mut projection = DesktopProjection::default();
    projection.select_session("s-1");
    assert!(projection.apply_event(&assistant_delta(4, "m-1", "before")));
    assert!(projection.note_user_echo("s-1", "r-2", "hello", 5_000));
    let echo = projection.timeline.last().expect("echo appended");
    // 借用最大 wire sequence，不占号段、不进 seen。
    assert_eq!(echo.sequence, 4);
    assert_eq!(echo.event_id, "local-echo-r-2");
    assert_eq!(echo.run_id.as_deref(), Some("r-2"));
    assert_eq!(echo.timestamp, "5000");
    assert!(matches!(
        &echo.kind,
        TimelineEntryKind::UserMessage { text } if text == "hello"
    ));
    // 后续 wire 事件（sequence 严格更大）有序插到 echo 之后。
    assert!(projection.apply_event(&run_changed(5, "created")));
    assert_eq!(projection.timeline.len(), 3);
    assert_eq!(
        projection
            .timeline
            .last()
            .expect("wire after echo")
            .event_id,
        "app-5"
    );
    // 非 active session（发送后已切走）不 echo：重放会补。
    assert!(!projection.note_user_echo("s-2", "r-3", "away", 6_000));
    assert_eq!(projection.timeline.len(), 3);
    let persisted = page(
        vec![history_item(
            6,
            "user_message",
            json!({"run_id": "r-2", "text": "hello"}),
        )],
        true,
    );
    projection.apply_timeline_page(&persisted);
    projection.apply_timeline_page(&persisted);
    assert_eq!(projection.timeline.len(), 3);
    assert!(!projection
        .timeline
        .iter()
        .any(|entry| entry.event_id == "local-echo-r-2"));
    assert!(!projection.note_user_echo("s-1", "r-2", "hello", 6_000));
}

/// R4 Wave B 评审 P2 修复：早死路径（engine 未报终态）的合成
/// RunChanged{Failed} 由宿主 publish_raw 分配 2^60 起的合成序号
/// （crates/app gui_host SYNTHETIC_SEQUENCE_BASE，不占真实持久化号段），
/// 有序插入落在用户消息乐观回显之后；seq-0 旧行为会插到时间线顶端。
#[test]
fn synthetic_terminal_after_user_echo_lands_at_bottom() {
    const SYNTHETIC_BASE: u64 = 1 << 60;
    let mut projection = DesktopProjection::default();
    projection.select_session("s-1");
    assert!(projection.apply_event(&assistant_delta(4, "m-1", "before")));
    assert!(projection.note_user_echo("s-1", "r-1", "blocked message", 5_000));
    assert!(projection.apply_event(&run_changed(SYNTHETIC_BASE, "failed")));
    assert_eq!(projection.timeline.len(), 3);
    assert_eq!(projection.timeline[0].event_id, "app-4");
    assert_eq!(projection.timeline[1].event_id, "local-echo-r-1");
    assert_eq!(
        projection.timeline[2].event_id,
        format!("app-{SYNTHETIC_BASE}")
    );
    assert!(matches!(
        &projection.timeline[2].kind,
        TimelineEntryKind::RunState(label) if label == "run failed"
    ));
    // 条目序列保持升序不变量（insert_entry 的 partition_point 前提）。
    assert!(
        projection.timeline[1].sequence <= projection.timeline[2].sequence,
        "entries must stay ascending by sequence: {:?}",
        projection
            .timeline
            .iter()
            .map(|entry| entry.sequence)
            .collect::<Vec<_>>()
    );
}

#[test]
fn background_tool_approval_marks_needs_input_without_active_session() {
    let mut projection = DesktopProjection::default();
    projection.select_session("s-1");
    let background = serde_json::from_value(json!({
        "api_version": { "major": 1, "minor": 1 },
        "instance_id": "instance-1",
        "event_id": "app-2",
        "global_sequence": 2,
        "stream": { "type": "session", "id": "s-2" },
        "stream_sequence": 2,
        "timestamp": 1_002,
        "source": { "type": "core" },
        "payload": {
            "type": "tool_approval_required",
            "data": {
                "run_id": "r-2",
                "tool_call_id": "c-2",
                "reason": "bash · run.sh · Approve command"
            }
        }
    }))
    .expect("decode AppEventEnvelope");
    assert!(projection.apply_event(&background));
    assert_eq!(
        projection.session_live_status("s-2"),
        Some(SessionLiveStatus::NeedsInput)
    );
    assert_eq!(projection.session_live_status("s-1"), None);
    assert!(projection.pending_approval.is_none());
    let background_done = serde_json::from_value(json!({
        "api_version": { "major": 1, "minor": 1 },
        "instance_id": "instance-1",
        "event_id": "app-3",
        "global_sequence": 3,
        "stream": { "type": "session", "id": "s-2" },
        "stream_sequence": 3,
        "timestamp": 1_003,
        "source": { "type": "core" },
        "payload": {
            "type": "tool_completed",
            "data": {
                "run_id": "r-2",
                "tool_call_id": "c-2",
                "success": true
            }
        }
    }))
    .expect("decode AppEventEnvelope");
    assert!(projection.apply_event(&background_done));
    assert_eq!(projection.session_live_status("s-2"), None);
}

/// 审批归属键是 (run_id, tool_call_id)：Host `tool_approve` 按该对解析，
/// 省略 id 的 Provider 由 stream 回落 `call-{index}`，跨 run 必然同名。
/// 另一 run 的同名审批不得挤掉已有待审批——rail 的 Needs input 与
/// 重选会话后的审批卡都依赖 snapshot_pendings 保留两条。
#[test]
fn approval_with_same_tool_call_id_in_other_run_keeps_both_pendings() {
    let mut projection = DesktopProjection::default();
    projection.select_session("s-1");
    assert!(projection.apply_event(&session_event(
        1,
        "s-1",
        json!({
            "type": "tool_approval_required",
            "data": {
                "run_id": "r-1",
                "tool_call_id": "call-0",
                "reason": "write_file · a.txt · Approve workspace file write"
            }
        }),
    )));
    assert!(projection.apply_event(&session_event(
        2,
        "s-2",
        json!({
            "type": "tool_approval_required",
            "data": {
                "run_id": "r-2",
                "tool_call_id": "call-0",
                "reason": "write_file · b.txt · Approve workspace file write"
            }
        }),
    )));
    assert_eq!(
        projection.session_live_status("s-1"),
        Some(SessionLiveStatus::NeedsInput)
    );
    assert_eq!(
        projection.session_live_status("s-2"),
        Some(SessionLiveStatus::NeedsInput)
    );
    projection.select_session("s-2");
    assert_eq!(
        projection
            .pending_approval
            .as_ref()
            .map(|pending| pending.run_id.as_str()),
        Some("r-2")
    );
    projection.select_session("s-1");
    assert_eq!(
        projection
            .pending_approval
            .as_ref()
            .map(|pending| pending.run_id.as_str()),
        Some("r-1")
    );
}

/// R3 Wave B：Blocked live 派生——最近一条 RunChanged 为终态且
/// failed / interrupted 记 Blocked；非终态与 completed / cancelled
/// 清除；优先级 NeedsInput > Running > Blocked；快照重建清空、
/// Replay 重放终态事件重新派生。
#[test]
fn session_live_status_blocked_derivation_and_clearing() {
    let mut projection = DesktopProjection::default();
    projection.select_session("s-1");
    assert_eq!(SessionLiveStatus::Blocked.label(), "Blocked");

    // 后台会话 failed / interrupted 终态 → Blocked。
    assert!(projection.apply_event(&session_event(
        1,
        "s-2",
        json!({ "type": "run_changed", "data": { "run_id": "r-2", "state": "failed" } }),
    )));
    assert_eq!(
        projection.session_live_status("s-2"),
        Some(SessionLiveStatus::Blocked)
    );
    // 已 Blocked 的重复终态无成员增量，返回 false 是正确语义。
    projection.apply_event(&session_event(
        2,
        "s-2",
        json!({ "type": "run_changed", "data": { "run_id": "r-2", "state": "interrupted" } }),
    ));
    assert_eq!(
        projection.session_live_status("s-2"),
        Some(SessionLiveStatus::Blocked)
    );

    // completed / cancelled 终态不算 Blocked（「最近一条」语义清除）。
    assert!(projection.apply_event(&session_event(
        3,
        "s-2",
        json!({ "type": "run_changed", "data": { "run_id": "r-2", "state": "completed" } }),
    )));
    assert_eq!(projection.session_live_status("s-2"), None);
    // 已清除后的再次非 Blocked 终态无增量，返回 false 是正确语义。
    projection.apply_event(&session_event(
        4,
        "s-2",
        json!({ "type": "run_changed", "data": { "run_id": "r-3", "state": "cancelled" } }),
    ));
    assert_eq!(projection.session_live_status("s-2"), None);

    // failed 后同 session 非终态 RunChanged 清除（新一轮 run 开始）。
    assert!(projection.apply_event(&session_event(
        5,
        "s-2",
        json!({ "type": "run_changed", "data": { "run_id": "r-4", "state": "failed" } }),
    )));
    assert_eq!(
        projection.session_live_status("s-2"),
        Some(SessionLiveStatus::Blocked)
    );
    assert!(projection.apply_event(&session_event(
        6,
        "s-2",
        json!({ "type": "run_changed", "data": { "run_id": "r-5", "state": "created" } }),
    )));
    // 新 run 登记成员：Running（优先级高于 Blocked，且 blocked 已清）。
    assert_eq!(
        projection.session_live_status("s-2"),
        Some(SessionLiveStatus::Running)
    );
    assert!(projection.apply_event(&session_event(
        6,
        "s-2",
        json!({ "type": "run_changed", "data": { "run_id": "r-5", "state": "completed" } }),
    )));
    assert_eq!(projection.session_live_status("s-2"), None);

    // 快照重建清空 blocked（wire 无终态来源，诚实）；Replay 重放终态
    // 事件可重新派生。
    assert!(projection.apply_event(&session_event(
        7,
        "s-2",
        json!({ "type": "run_changed", "data": { "run_id": "r-6", "state": "interrupted" } }),
    )));
    assert_eq!(
        projection.session_live_status("s-2"),
        Some(SessionLiveStatus::Blocked)
    );
    let snapshot = snapshot_with_sessions(vec![session_entry("s-2", "Two", 20)]);
    projection.apply_snapshot_required(&snapshot);
    assert_eq!(projection.session_live_status("s-2"), None);
    assert!(projection.apply_replay(&[session_event(
        8,
        "s-2",
        json!({ "type": "run_changed", "data": { "run_id": "r-7", "state": "failed" } }),
    )]));
    assert_eq!(
        projection.session_live_status("s-2"),
        Some(SessionLiveStatus::Blocked)
    );

    // 优先级：snapshot active run（Running）与 pending（NeedsInput）
    // 均压过 live 派生的 Blocked。
    let snapshot = snapshot_with_runs_and_approvals(
        vec![json!({
            "run_id": "r-run",
            "session_id": "s-run",
            "started_at_ms": 10_u64
        })],
        vec![json!({
            "run_id": "r-wait",
            "session_id": "s-wait",
            "tool_call_id": "c-wait",
            "tool_name": "bash",
            "message": "Approve command"
        })],
    );
    let mut priority = DesktopProjection::from_snapshot(&snapshot);
    assert!(priority.apply_event(&session_event(
        9,
        "s-run",
        json!({ "type": "run_changed", "data": { "run_id": "r-x", "state": "failed" } }),
    )));
    assert_eq!(
        priority.session_live_status("s-run"),
        Some(SessionLiveStatus::Running)
    );
    assert!(priority.apply_event(&session_event(
        10,
        "s-wait",
        json!({ "type": "run_changed", "data": { "run_id": "r-y", "state": "failed" } }),
    )));
    assert_eq!(
        priority.session_live_status("s-wait"),
        Some(SessionLiveStatus::NeedsInput)
    );
}

/// R3 Wave B：unread 通道——非 active session 的 Session-stream 活动
/// 事件记 unread；active 自身活动不记；select_session 清除；首连 /
/// 快照重建不产生（仍存标记保留、消失清除、新 session 无）；
/// Replay 重放后台活动同样记 unread。
#[test]
fn session_unread_marks_background_activity_and_clears_on_select() {
    let mut projection = DesktopProjection::default();
    projection.select_session("s-1");
    assert!(!projection.session_unread("s-2"));

    // 拍板集合逐类事件：RunChanged / AssistantDelta / ToolStarted /
    // ToolOutput / ToolCompleted / Diagnostic。
    let activities = [
        json!({ "type": "run_changed", "data": { "run_id": "r-2", "state": "created" } }),
        json!({ "type": "assistant_delta", "data": { "run_id": "r-2", "message_id": "m-1", "delta": "hi" } }),
        json!({ "type": "tool_started", "data": { "run_id": "r-2", "tool_call_id": "c-1", "name": "fs_read" } }),
        json!({ "type": "tool_output", "data": { "run_id": "r-2", "tool_call_id": "c-1", "delta": "chunk", "truncated": false } }),
        json!({ "type": "tool_completed", "data": { "run_id": "r-2", "tool_call_id": "c-1", "success": true } }),
        json!({ "type": "diagnostic", "data": { "level": "info", "code": "sandbox.fallback", "message": "{}" } }),
    ];
    for (index, payload) in activities.into_iter().enumerate() {
        projection.apply_event(&session_event(index as u64 + 1, "s-2", payload));
        assert!(
            projection.session_unread("s-2"),
            "activity #{index} should keep unread"
        );
    }
    // active session 自身的活动不记 unread。
    assert!(projection.apply_event(&assistant_delta(20, "m-9", "active")));
    assert!(!projection.session_unread("s-1"));

    // select_session（打开 / 切换）清除；切走后新活动重新记 unread。
    projection.select_session("s-2");
    assert!(!projection.session_unread("s-2"));
    projection.select_session("s-1");
    assert!(projection.apply_event(&session_event(
        21,
        "s-2",
        json!({ "type": "run_changed", "data": { "run_id": "r-9", "state": "created" } }),
    )));
    assert!(projection.session_unread("s-2"));

    // 快照重建：仍存 session 的 unread 保留；新增 session（本地新建
    // 同走快照）不产生 unread；全新投影（首连）无 unread。
    let snapshot = snapshot_with_sessions(vec![
        session_entry("s-1", "One", 20),
        session_entry("s-2", "Two", 10),
    ]);
    projection.apply_snapshot_required(&snapshot);
    assert!(projection.session_unread("s-2"));
    assert!(!projection.session_unread("s-new"));
    let fresh = DesktopProjection::from_snapshot(&snapshot);
    assert!(!fresh.session_unread("s-2"));

    // Replay 重放后台活动同样记 unread（断线期间发生的事用户未看过）。
    let mut replayed = DesktopProjection::default();
    replayed.select_session("s-1");
    assert!(replayed.apply_replay(&[session_event(
        1,
        "s-2",
        json!({ "type": "assistant_delta", "data": { "run_id": "r-2", "message_id": "m-1", "delta": "while away" } }),
    )]));
    assert!(replayed.session_unread("s-2"));
}

/// R3 Wave B 导航回归：断线（Disconnected）不清 active_session_id /
/// unread / blocked——连接态与导航态解耦，Reconnect 后可续。
#[test]
fn disconnect_preserves_active_unread_and_blocked() {
    let mut projection = DesktopProjection::default();
    projection.select_session("s-1");
    assert!(projection.apply_event(&session_event(
        1,
        "s-2",
        json!({ "type": "run_changed", "data": { "run_id": "r-2", "state": "failed" } }),
    )));
    assert!(projection.apply_event(&session_event(
        2,
        "s-3",
        json!({ "type": "assistant_delta", "data": { "run_id": "r-3", "message_id": "m-1", "delta": "bg" } }),
    )));
    projection.set_connection(ConnectionState::Disconnected {
        reason: "heartbeat timeout".into(),
    });
    assert_eq!(projection.active_session_id.as_deref(), Some("s-1"));
    assert_eq!(
        projection.session_live_status("s-2"),
        Some(SessionLiveStatus::Blocked)
    );
    assert!(projection.session_unread("s-3"));
    assert!(projection.show_reconnect());
}

/// R3 Wave B 导航回归：apply_snapshot_required 换基线——active 仍存
/// 则保留并清其 unread、消失则置 None；消失 session 的 unread 清除、
/// 仍存保留；blocked 清空（wire 无终态来源）。
#[test]
fn snapshot_required_keeps_active_clears_unread_and_prunes_vanished() {
    let mut projection = DesktopProjection::default();
    projection.select_session("s-1");
    assert!(projection.apply_event(&session_event(
        1,
        "s-2",
        json!({ "type": "run_changed", "data": { "run_id": "r-2", "state": "failed" } }),
    )));
    // unread 已记的后续活动事件无增量，返回 false 是正确语义。
    projection.apply_event(&session_event(
        2,
        "s-2",
        json!({ "type": "assistant_delta", "data": { "run_id": "r-2", "message_id": "m-1", "delta": "bg" } }),
    ));
    // 公开路径下 active 不产生 unread（select 即清）；直接置位以钉住
    // 「保留仍存 active 并清其 unread」这条拍板规则。
    projection.unread_sessions.insert("s-1".into());

    let keeps = snapshot_with_sessions(vec![
        session_entry("s-1", "One", 20),
        session_entry("s-new", "New", 10),
    ]);
    projection.apply_snapshot_required(&keeps);
    assert_eq!(projection.active_session_id.as_deref(), Some("s-1"));
    assert!(!projection.session_unread("s-1"));
    assert!(!projection.session_unread("s-2"));
    assert!(!projection.session_unread("s-new"));
    assert_eq!(projection.session_live_status("s-2"), None);

    // active 消失：置 None（UI 侧焦点回退 scope 触发器）。
    assert!(projection.apply_event(&session_event(
        3,
        "s-3",
        json!({ "type": "run_changed", "data": { "run_id": "r-3", "state": "created" } }),
    )));
    assert!(projection.session_unread("s-3"));
    let drops = snapshot_with_sessions(vec![session_entry("s-new", "New", 10)]);
    projection.apply_snapshot_required(&drops);
    assert_eq!(projection.active_session_id, None);
    assert!(!projection.session_unread("s-3"));
}

#[test]
fn reconnect_shows_only_for_disconnected_or_failed() {
    let mut projection = DesktopProjection::default();
    projection.connection = ConnectionState::Connecting;
    assert!(!projection.show_reconnect());
    projection.connection = ConnectionState::Connected {
        instance_id: "i-1".into(),
    };
    assert!(!projection.show_reconnect());
    projection.connection = ConnectionState::Disconnected {
        reason: "heartbeat timeout".into(),
    };
    assert!(projection.show_reconnect());
    projection.connection = ConnectionState::Failed {
        reason: "no token".into(),
    };
    assert!(projection.show_reconnect());
}

#[test]
fn workspace_empty_hint_requires_no_session_and_no_entries() {
    let mut projection = DesktopProjection::default();
    assert!(projection.workspace_empty_hint_visible());
    // 有 active session（即使条目尚未加载）不显示引导。
    projection.active_session_id = Some("s-1".into());
    assert!(!projection.workspace_empty_hint_visible());
    // Disconnected 保留旧条目时不显示引导。
    projection.active_session_id = None;
    projection.connection = ConnectionState::Disconnected {
        reason: "connection lost".into(),
    };
    projection.timeline.entries.push(TimelineEntry {
        sequence: 1,
        event_id: "e-1".into(),
        kind: TimelineEntryKind::UserMessage {
            text: "kept entries".into(),
        },
        fork_boundary: None,
        timestamp: "2026-08-27T00:00:00Z".into(),
        run_id: None,
    });
    assert!(!projection.workspace_empty_hint_visible());
}

#[test]
fn context_meter_uses_catalog_window_and_stays_honest() {
    let mut projection = DesktopProjection::default();
    assert_eq!(projection.context_meter_label(), "Context · unavailable");
    projection.set_models(vec![ModelEntry {
        provider_id: "glm-coding".into(),
        id: "glm-4.7".into(),
        display_name: "GLM 4.7".into(),
        context_window_tokens: Some(200_000),
        ..ModelEntry::default()
    }]);
    projection.set_pending_model("glm-coding".into(), "glm-4.7".into());
    assert_eq!(projection.context_meter_label(), "Context · — / 200000");
    projection.run_diagnostics.push(RunDiagnostic {
        sequence: 1,
        event_id: "budget-1".into(),
        code: "context.request_budget".into(),
        details: json!({
            "provider_id": "glm-coding",
            "model": "glm-4.7",
            "estimated_input_tokens": 12_345,
            "estimate_available": true
        }),
        run_id: Some("run-1".into()),
    });
    assert_eq!(
        projection.context_meter_label(),
        "Last request · 12345 / 200000"
    );
    projection.run_diagnostics.push(RunDiagnostic {
        sequence: 2,
        event_id: "budget-other-model".into(),
        code: "context.request_budget".into(),
        details: json!({
            "provider_id": "glm-coding",
            "model": "other",
            "estimated_input_tokens": 99_999,
            "estimate_available": true
        }),
        run_id: Some("run-2".into()),
    });
    assert_eq!(
        projection.context_meter_label(),
        "Last request · 12345 / 200000"
    );
    projection.models[0].context_window_tokens = Some(0);
    assert_eq!(projection.context_meter_label(), "Context · unavailable");
}

#[test]
fn run_diagnostics_join_live_history_and_goal_without_active_run_guessing() {
    let mut projection = DesktopProjection::default();
    projection.select_session("s-1");
    projection.active_run_id = Some("active-other".into());
    let live = event(
        10,
        json!({
            "type": "diagnostic",
            "data": {
                "level": "info",
                "code": "resources.injected",
                "message": json!({"layers": [], "source_run_id": "source-run"}).to_string()
            }
        }),
    );
    projection.apply_event(&live);
    projection.apply_event(&live);
    assert_eq!(projection.run_diagnostics.len(), 1);
    assert_ne!(live.event_id.as_str(), "evt-domain-run-10");
    assert_eq!(
        projection.run_diagnostics[0].run_id.as_deref(),
        Some("source-run")
    );

    projection.apply_timeline_page(&page(
        vec![
            json!({
                "sequence": 10,
                "event_id": "evt-domain-run-10",
                "kind": "diagnostic",
                "run_id": "history-must-not-replace-live",
                "detail": "resources.injected: {\"layers\":[]}",
                "timestamp": "2000"
            }),
            json!({
                "sequence": 11,
                "event_id": "goal-11",
                "kind": "diagnostic",
                "run_id": "tracking-run",
                "detail": "goal.run_started: {\"goal_id\":\"goal-1\",\"run_id\":\"actual-goal-run\"}",
                "timestamp": "2000"
            }),
            json!({
                "sequence": 12,
                "event_id": "history-12",
                "kind": "diagnostic",
                "run_id": "history-run",
                "detail": "context_hard_truncated: {\"dropped_messages\":2,\"source_run_id\":\"ignored-in-history\"}",
                "timestamp": "2000"
            }),
        ],
        true,
    ));
    assert_eq!(projection.run_diagnostics.len(), 3);
    assert_eq!(
        projection.run_diagnostics[1].run_id.as_deref(),
        Some("actual-goal-run")
    );
    assert_eq!(
        projection.run_diagnostics[2].run_id.as_deref(),
        Some("history-run")
    );

    for (sequence, estimated_input_tokens) in [(13, 100), (14, 200)] {
        projection.apply_event(&event(
            sequence,
            json!({
                "type": "diagnostic",
                "data": {
                    "level": "info",
                    "code": "context.request_budget",
                    "message": json!({
                        "source_run_id": "source-run",
                        "estimated_input_tokens": estimated_input_tokens
                    }).to_string()
                }
            }),
        ));
    }
    projection.apply_timeline_page(&page(
        vec![json!({
            "sequence": 13,
            "event_id": "history-budget-13",
            "kind": "diagnostic",
            "run_id": "source-run",
            "detail": "context.request_budget: {\"estimated_input_tokens\":50}",
            "timestamp": "2000"
        })],
        true,
    ));
    let budgets: Vec<_> = projection
        .run_diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.code == "context.request_budget")
        .collect();
    assert_eq!(budgets.len(), 1);
    assert_eq!(budgets[0].sequence, 14);
    assert_eq!(budgets[0].details["estimated_input_tokens"], 200);

    projection.apply_event(&event(
        15,
        json!({
            "type": "diagnostic",
            "data": {
                "level": "info",
                "code": "session.unrelated",
                "message": json!({"source_run_id": "source-run"}).to_string()
            }
        }),
    ));
    assert!(projection
        .run_diagnostics
        .iter()
        .all(|diagnostic| diagnostic.code != "session.unrelated"));

    projection.apply_event(&event(
        16,
        json!({
            "type": "diagnostic",
            "data": {
                "level": "info",
                "code": "resources.injected",
                "message": json!({"layers": []}).to_string()
            }
        }),
    ));
    assert_eq!(projection.run_diagnostics[4].run_id, None);
    assert_eq!(projection.active_run_id.as_deref(), Some("active-other"));
    projection.select_session("s-2");
    assert!(projection.run_diagnostics.is_empty());
}

#[test]
fn models_loaded_flag_marks_catalog_query_completion() {
    let mut projection = DesktopProjection::default();
    // 初始未加载：空 models 只能显示 loading，不得误报为全部禁用。
    assert!(!projection.models_loaded);
    // 空结果也算「已加载」：这是全关空态的判定依据。
    projection.set_models(Vec::new());
    assert!(projection.models_loaded);
    // 断线 / 重连：目录必须重查，不复用上一连接的「已加载」。
    projection.set_connection(ConnectionState::Disconnected {
        reason: "lost".into(),
    });
    assert!(!projection.models_loaded);
    projection.set_models(Vec::new());
    projection.set_connection(ConnectionState::Connecting);
    assert!(!projection.models_loaded);
    // 连接建立本身不置位：只由 ModelsLoaded 落地。
    projection.set_connection(ConnectionState::Connected {
        instance_id: "dev".into(),
    });
    assert!(!projection.models_loaded);
}

fn day_ms(days: u64) -> u64 {
    days * 86_400_000
}

fn snapshot_with_named_workspaces(workspaces: Vec<Value>, sessions: Vec<Value>) -> Snapshot {
    serde_json::from_value(json!({
        "instance_id": "instance-1",
        "snapshot_sequence": 0,
        "generated_at": 1,
        "sections": [
            { "kind": "workspaces", "revision": 1, "data": workspaces },
            { "kind": "session_tree", "revision": 2, "data": sessions }
        ]
    }))
    .expect("decode Snapshot")
}

#[test]
fn task_rail_groups_date_then_project_and_keeps_unassigned() {
    let now = day_ms(20);
    let snapshot = snapshot_with_named_workspaces(
        vec![
            json!({ "id": "ws-alpha", "name": "Alpha" }),
            json!({ "id": "ws-beta", "name": "Beta" }),
        ],
        vec![
            session_entry_in("s-today-beta", "Beta today", now + 2, Some("ws-beta")),
            session_entry_in("s-today-alpha-new", "Alpha new", now + 1, Some("ws-alpha")),
            session_entry_in("s-today-alpha-old", "Alpha old", now, Some("ws-alpha")),
            session_entry_in("s-yesterday", "Y", now - day_ms(1), Some("ws-alpha")),
            session_entry_in("s-week", "W", now - day_ms(3), Some("ws-beta")),
            session_entry_in("s-old", "Old", now - day_ms(20), Some("ws-alpha")),
            session_entry("s-orphan", "Orphan", now - day_ms(1)),
        ],
    );
    let projection = DesktopProjection::from_snapshot(&snapshot);
    assert_eq!(projection.workspace_name(None), UNASSIGNED_PROJECT);
    assert_eq!(projection.workspace_name(Some("ws-alpha")), "Alpha");

    let timeline = projection.timeline_groups(None, now + 3);
    assert_eq!(
        timeline
            .iter()
            .map(|group| group.bucket)
            .collect::<Vec<_>>(),
        vec![
            DateBucket::Today,
            DateBucket::Yesterday,
            DateBucket::Previous7Days,
            DateBucket::Earlier
        ]
    );
    let today = &timeline[0];
    assert_eq!(
        today
            .projects
            .iter()
            .map(|project| project.name.as_str())
            .collect::<Vec<_>>(),
        vec!["Beta", "Alpha"]
    );
    assert_eq!(
        today.projects[1]
            .tasks
            .iter()
            .map(|task| task.session_id.as_str())
            .collect::<Vec<_>>(),
        vec!["s-today-alpha-new", "s-today-alpha-old"]
    );
    assert!(today.projects.iter().all(|project| {
        project
            .tasks
            .iter()
            .all(|task| task.workspace_id.as_deref() != Some("title-guess"))
    }));

    let earlier = timeline.last().expect("earlier");
    assert_eq!(earlier.projects[0].name, "Alpha");
    assert_eq!(earlier.projects[0].tasks[0].session_id, "s-old");

    let projects = projection.project_groups(None);
    assert_eq!(
        projects
            .iter()
            .map(|project| (project.name.as_str(), project.task_count()))
            .collect::<Vec<_>>(),
        vec![("Beta", 2), ("Alpha", 4), (UNASSIGNED_PROJECT, 1)]
    );
    assert!(projects.last().expect("unassigned").is_unassigned());
    assert_eq!(
        projects.last().expect("unassigned").tasks[0].session_id,
        "s-orphan"
    );

    let scoped = projection.project_groups(Some("ws-beta"));
    assert_eq!(scoped.len(), 1);
    assert_eq!(scoped[0].name, "Beta");
    assert_eq!(scoped[0].task_count(), 2);
}

#[test]
fn timeline_skips_redundant_project_header_for_unassigned_or_scoped_singleton() {
    let now = day_ms(20);
    let unassigned =
        DesktopProjection::from_snapshot(&snapshot_with_sessions(vec![session_entry(
            "s-orphan", "Orphan", now,
        )]));
    let today = &unassigned.timeline_groups(None, now)[0];
    assert!(today.skip_project_header(None));

    let snapshot = snapshot_with_named_workspaces(
        vec![
            json!({ "id": "ws-alpha", "name": "Alpha" }),
            json!({ "id": "ws-beta", "name": "Beta" }),
        ],
        vec![
            session_entry_in("s-alpha", "Alpha", now, Some("ws-alpha")),
            session_entry_in("s-beta", "Beta", now, Some("ws-beta")),
        ],
    );
    let projection = DesktopProjection::from_snapshot(&snapshot);
    let mixed = projection.timeline_groups(None, now);
    assert!(!mixed[0].skip_project_header(None));

    let scoped = projection.timeline_groups(Some("ws-alpha"), now);
    assert_eq!(scoped.len(), 1);
    assert!(scoped[0].skip_project_header(Some("ws-alpha")));
    assert!(!scoped[0].skip_project_header(None));
}

#[test]
fn task_rail_empty_state_and_scope_options() {
    let empty = DesktopProjection::default();
    assert!(empty.timeline_groups(None, 1).is_empty());
    assert!(empty.project_groups(None).is_empty());
    assert_eq!(
        empty.project_scope_options(),
        vec![(None, "All projects".into())]
    );

    let snapshot = snapshot_with_named_workspaces(
        vec![json!({ "id": "ws-default", "name": "default" })],
        vec![session_entry_in("s-1", "One", 10, Some("ws-default"))],
    );
    let projection = DesktopProjection::from_snapshot(&snapshot);
    assert_eq!(
        projection.project_scope_options(),
        vec![
            (None, "All projects".into()),
            (Some("ws-default".into()), "default".into())
        ]
    );
}

#[test]
fn grouping_switch_does_not_change_active_session() {
    let snapshot = snapshot_with_named_workspaces(
        vec![json!({ "id": "ws-default", "name": "default" })],
        vec![
            session_entry_in("s-1", "One", 20, Some("ws-default")),
            session_entry_in("s-2", "Two", 10, Some("ws-default")),
        ],
    );
    let mut projection = DesktopProjection::from_snapshot(&snapshot);
    projection.select_session("s-2");
    let before = projection.active_session_id.clone();
    let _timeline = projection.timeline_groups(None, 20);
    let _projects = projection.project_groups(None);
    assert_eq!(projection.active_session_id, before);
    assert!(projection
        .project_groups(None)
        .iter()
        .flat_map(|project| &project.tasks)
        .any(|task| task.session_id == "s-2"));
}

fn resume_outcome(
    disposition: ResumeDisposition,
    replayed: Vec<AppEventEnvelope>,
    snapshot: Option<Snapshot>,
) -> ResumeOutcome {
    ResumeOutcome {
        disposition,
        replayed,
        snapshot,
    }
}

#[test]
fn session_tree_accepts_flat_sessions_and_branch_nodes() {
    let flat = snapshot_with_sessions(vec![session_entry("s-1", "One", 20)]);
    let projection = DesktopProjection::from_snapshot(&flat);
    assert_eq!(projection.sessions[0].session_id, "s-1");
    assert!(projection.sessions[0].active);
    assert_eq!(projection.sessions[0].parent_branch_id, None);

    let branched = snapshot_with_sessions(vec![json!({
        "branch_id": "br-2",
        "parent_branch_id": "br-1",
        "forked_from_event_id": "evt-9",
        "active": true,
        "title": "Forked",
        "updated_at_ms": 40,
        "workspace_id": "ws-default"
    })]);
    let projection = DesktopProjection::from_snapshot(&branched);
    assert_eq!(projection.sessions[0].session_id, "br-2");
    assert_eq!(
        projection.sessions[0].parent_branch_id.as_deref(),
        Some("br-1")
    );
    assert_eq!(
        projection.sessions[0].forked_from_event_id.as_deref(),
        Some("evt-9")
    );

    let wrapped = snapshot_with_named_workspaces(
        vec![json!({ "id": "ws-default", "name": "default" })],
        vec![],
    );
    let mut wrapped_json = serde_json::to_value(&wrapped).expect("snapshot json");
    wrapped_json["sections"][1]["data"] = json!({
        "nodes": [{
            "branch_id": "br-wrap",
            "parent_branch_id": null,
            "forked_from_event_id": null,
            "active": false,
            "name": "Wrapped",
            "updated_at_ms": 5
        }]
    });
    let wrapped: Snapshot = serde_json::from_value(wrapped_json).expect("decode wrapped");
    let projection = DesktopProjection::from_snapshot(&wrapped);
    assert_eq!(projection.sessions[0].session_id, "br-wrap");
    assert!(!projection.sessions[0].active);
    assert_eq!(projection.sessions[0].title, "Wrapped");
}

#[test]
fn unstarted_sessions_pin_and_reuse_by_workspace() {
    let snapshot = snapshot_with_sessions(vec![
        session_entry_with_head("s-old", "Old", 100, 5, Some("ws-a")),
        session_entry_with_head("s-empty", "New session", 10, 0, Some("ws-a")),
        session_entry_with_head("s-other", "New session", 20, 0, Some("ws-b")),
        session_entry("s-flat", "Flat", 50),
    ]);
    let projection = DesktopProjection::from_snapshot(&snapshot);
    let empty = projection
        .sessions
        .iter()
        .find(|session| session.session_id == "s-empty")
        .expect("empty session");
    assert!(empty.unstarted);
    assert!(
        !projection
            .sessions
            .iter()
            .find(|session| session.session_id == "s-old")
            .expect("old session")
            .unstarted
    );
    assert!(
        !projection
            .sessions
            .iter()
            .find(|session| session.session_id == "s-flat")
            .expect("flat session")
            .unstarted,
        "flat snapshots without branches stay started"
    );
    let groups = projection.project_groups(Some("ws-a"));
    assert_eq!(groups[0].tasks[0].session_id, "s-empty");
    assert_eq!(groups[0].tasks[1].session_id, "s-old");
    assert_eq!(
        projection.unstarted_session_id(Some("ws-a")),
        Some("s-empty")
    );
    assert_eq!(
        projection.unstarted_session_id(Some("ws-b")),
        Some("s-other")
    );
    assert_eq!(projection.unstarted_session_id(None), None);
}

#[test]
fn session_activity_clears_unstarted_and_bumps_updated_at() {
    let mut projection = DesktopProjection::from_snapshot(&snapshot_with_sessions(vec![
        session_entry_with_head("s-1", "New session", 10, 0, Some("ws-a")),
        session_entry_with_head("s-old", "Old", 20, 4, Some("ws-a")),
    ]));
    assert_eq!(projection.sessions[0].session_id, "s-1");
    assert!(projection.sessions[0].unstarted);
    projection.select_session("s-1");
    assert!(projection.apply_event(&run_changed(1, "created")));
    let session = projection
        .sessions
        .iter()
        .find(|session| session.session_id == "s-1")
        .expect("active session");
    assert!(!session.unstarted);
    assert!(session.updated_at_ms >= 1_001);
}

/// ADR-054 D2/D3：SessionMetaChanged 后 controller 重取 snapshot，投影按
/// 快照反映改名与归档（归档会话不再出现在 session_tree → rail 隐藏）。
#[test]
fn snapshot_refresh_reflects_rename_and_archive() {
    let mut projection = DesktopProjection::from_snapshot(&snapshot_with_sessions(vec![
        session_entry("s-1", "Old title", 20),
        session_entry("s-2", "Keep", 10),
    ]));
    assert_eq!(projection.sessions[0].title, "Old title");

    // 改名后的写盘快照：标题更新，排序按 updated_at_ms。
    projection.merge_snapshot(&snapshot_with_sessions(vec![
        session_entry("s-2", "Keep", 10),
        session_entry("s-1", "New title", 30),
    ]));
    let renamed = projection
        .sessions
        .iter()
        .find(|session| session.session_id == "s-1")
        .expect("renamed session survives");
    assert_eq!(renamed.title, "New title");

    // 归档后的快照不再携带该会话（Host 隐藏 archived）；unread 残留清除，
    // 当前选中的归档会话退出选择并清空 Timeline（避免幽灵会话）。
    projection.select_session("s-1");
    projection.unread_sessions.insert("s-1".into());
    projection.merge_snapshot(&snapshot_with_sessions(vec![session_entry(
        "s-2", "Keep", 10,
    )]));
    assert!(projection
        .sessions
        .iter()
        .all(|session| session.session_id != "s-1"));
    assert!(!projection.unread_sessions.contains("s-1"));
    assert!(projection.active_session_id.is_none());
    assert!(projection.timeline.entries.is_empty());
}

/// 与 `event` 相同，但 stream 指向给定 session/branch（wire 无 branch
/// 字段，分支事件以分支自身的 stream id 表达）。
fn session_event(sequence: u64, session: &str, payload: Value) -> AppEventEnvelope {
    serde_json::from_value(json!({
        "api_version": { "major": 1, "minor": 1 },
        "instance_id": "instance-1",
        "event_id": format!("app-{sequence}"),
        "global_sequence": sequence,
        "stream": { "type": "session", "id": session },
        "stream_sequence": sequence,
        "timestamp": 1_000 + sequence,
        "source": { "type": "core" },
        "payload": payload
    }))
    .expect("decode AppEventEnvelope")
}

#[test]
fn switching_branch_within_session_resets_timeline_baseline() {
    // R6：切支沿用 select_session -> reset_baseline -> reload，不加 wire
    // 字段；同一 session 换 branch 也无条件清 entries/seen/anchors。
    let snapshot = snapshot_with_sessions(vec![json!({
        "session_id": "s-1",
        "title": "Branching session",
        "updated_at_ms": 20,
        "active_branch": "main",
        "workspace_id": "ws-default"
    })]);
    let mut projection = DesktopProjection::from_snapshot(&snapshot);
    projection.select_session("s-1");

    let delta = |sequence: u64, session: &str, message_id: &str, text: &str| {
        session_event(
            sequence,
            session,
            json!({
                "type": "assistant_delta",
                "data": { "run_id": "r-1", "message_id": message_id, "delta": text }
            }),
        )
    };
    let tool_started = |sequence: u64, session: &str| {
        session_event(
            sequence,
            session,
            json!({
                "type": "tool_started",
                "data": { "run_id": "r-1", "tool_call_id": "call-1", "name": "fs_read" }
            }),
        )
    };
    let tool_output = |sequence: u64, session: &str| {
        session_event(
            sequence,
            session,
            json!({
                "type": "tool_output",
                "data": {
                    "run_id": "r-1",
                    "tool_call_id": "call-1",
                    "delta": "chunk",
                    "truncated": false
                }
            }),
        )
    };
    let run_completed = |sequence: u64, session: &str| {
        session_event(
            sequence,
            session,
            json!({ "type": "run_changed", "data": { "run_id": "r-1", "state": "completed" } }),
        )
    };

    // 基线：assistant committed tombstone、tool 锚点、run 终态边界。
    assert!(projection.apply_event(&delta(2, "s-1", "m-1", "Hello")));
    projection.apply_timeline_page(&page(
        vec![history_item(
            4,
            "assistant_message",
            json!({ "text": "Hello world" }),
        )],
        true,
    ));
    assert!(!projection.apply_event(&delta(3, "s-1", "m-1", " late")));
    assert!(projection.apply_event(&tool_started(10, "s-1")));
    assert!(projection.apply_event(&tool_output(11, "s-1")));
    assert!(projection.apply_event(&run_completed(12, "s-1")));
    assert_eq!(projection.timeline.len(), 3);
    assert!(projection.timeline[2].is_fork_boundary());

    // 同 session 换 branch：entries / seen / assistant / tool anchors 全清。
    // SessionForked 后 controller 以同一个 session_id 重新 open；active branch
    // 只存在 host/storage，不进 wire，因此这里必须用同 id 再次选中。
    projection.select_session("s-1");
    assert!(projection.timeline.is_empty());
    assert_eq!(projection.active_session_id.as_deref(), Some("s-1"));

    // seen 已清：同 sequence 重放不判重；tombstone 已清：同 message delta
    // 不再被吞；tool 锚点已清：重放重建并回填。
    assert!(projection.apply_event(&delta(2, "s-1", "m-1", "Hello")));
    assert!(projection.apply_event(&delta(3, "s-1", "m-1", " again")));
    assert!(projection.apply_event(&tool_started(10, "s-1")));
    assert!(projection.apply_event(&tool_output(11, "s-1")));
    assert!(projection.apply_event(&run_completed(12, "s-1")));
    assert_eq!(projection.timeline.len(), 3);
    let texts: Vec<String> = projection
        .timeline
        .iter()
        .map(|entry| match &entry.kind {
            TimelineEntryKind::AssistantMessage { text } => format!("assistant:{text}"),
            TimelineEntryKind::ToolCall { detail, .. } => format!("tool:{detail:?}"),
            TimelineEntryKind::RunState(state) => format!("run:{state}"),
            other => format!("other:{other:?}"),
        })
        .collect();
    assert_eq!(
        texts,
        vec![
            "assistant:Hello again".to_string(),
            "tool:Some(\"chunk\")".to_string(),
            "run:run completed".to_string(),
        ]
    );
}

fn terminal_output(sequence: u64, terminal: &str, delta: &str) -> AppEventEnvelope {
    serde_json::from_value(json!({
        "api_version": { "major": 1, "minor": 1 },
        "instance_id": "instance-1",
        "event_id": format!("term-{sequence}"),
        "global_sequence": sequence,
        "stream": { "type": "terminal", "id": terminal },
        "stream_sequence": sequence,
        "timestamp": 1_000 + sequence,
        "source": { "type": "core" },
        "payload": {
            "type": "terminal_output",
            "data": { "terminal_session_id": terminal, "delta": delta }
        }
    }))
    .expect("decode TerminalOutput")
}

fn terminal_exited(sequence: u64, terminal: &str, reason: &str) -> AppEventEnvelope {
    serde_json::from_value(json!({
        "api_version": { "major": 1, "minor": 3 },
        "instance_id": "instance-1",
        "event_id": format!("term-exit-{sequence}"),
        "global_sequence": sequence,
        "stream": { "type": "terminal", "id": terminal },
        "stream_sequence": sequence,
        "timestamp": 1_000 + sequence,
        "source": { "type": "core" },
        "payload": {
            "type": "terminal_exited",
            "data": {
                "terminal_session_id": terminal,
                "exit_code": 0,
                "reason": reason
            }
        }
    }))
    .expect("decode TerminalExited")
}

/// ADR-045：live 终态事件即时刷新（不等断连重连快照），且与快照终态
/// 同口径——旧输出不得复活终态终端。
#[test]
fn terminal_exited_event_marks_terminal_stale_and_blocks_resurrection() {
    let mut projection = DesktopProjection::default();
    projection.workspace_id = Some("ws-a".into());
    projection.apply_terminal_created("ws-a".into(), "term-a".into());
    assert_eq!(
        projection.terminal.runtime_state.as_deref(),
        Some("running")
    );

    assert!(projection.apply_event(&terminal_exited(1, "term-a", "killed")));
    assert_eq!(projection.terminal.runtime_state.as_deref(), Some("killed"));
    assert!(matches!(
        projection.terminal.availability,
        TerminalAvailability::Stale { .. }
    ));
    // 迟到输出仍追加（保留现场），但不得复活 running/Ready。
    assert!(projection.apply_event(&terminal_output(2, "term-a", "late")));
    assert_eq!(projection.terminal.runtime_state.as_deref(), Some("killed"));
    assert!(matches!(
        projection.terminal.availability,
        TerminalAvailability::Stale { .. }
    ));
}

/// ADR-045：关唯一标签后本地移除条目，当前终端回到 not started。
#[test]
fn remove_terminal_clears_current_terminal_after_close() {
    let mut projection = DesktopProjection::default();
    projection.workspace_id = Some("ws-a".into());
    projection.apply_terminal_created("ws-a".into(), "term-a".into());
    projection.apply_event(&terminal_exited(1, "term-a", "exited"));

    assert!(!projection.remove_terminal("term-unknown"));
    assert!(projection.remove_terminal("term-a"));
    assert!(projection.terminals.is_empty());
    assert_eq!(projection.terminal.session_id, None);
    assert!(matches!(
        projection.terminal.availability,
        TerminalAvailability::Stale { .. }
    ));
}

#[test]
fn remove_terminal_selects_sibling_in_workspace() {
    let mut projection = DesktopProjection::default();
    projection.workspace_id = Some("ws-a".into());
    projection.apply_terminal_created("ws-a".into(), "term-a".into());
    projection.apply_terminal_created("ws-a".into(), "term-b".into());
    assert_eq!(projection.terminal.session_id.as_deref(), Some("term-b"));
    assert_eq!(projection.workspace_terminals(Some("ws-a")).len(), 2);
    assert!(projection.select_terminal("term-a"));
    assert_eq!(projection.terminal.session_id.as_deref(), Some("term-a"));
    assert!(projection.remove_terminal("term-a"));
    assert_eq!(projection.terminal.session_id.as_deref(), Some("term-b"));
    assert_eq!(projection.workspace_terminals(Some("ws-a")).len(), 1);
}

#[test]
fn terminal_create_failed_keeps_existing_tab() {
    let mut projection = DesktopProjection::default();
    projection.workspace_id = Some("ws-a".into());
    projection.apply_terminal_created("ws-a".into(), "term-a".into());
    projection.mark_terminal_create_failed("ws-a", "denied");
    assert_eq!(projection.terminal.session_id.as_deref(), Some("term-a"));
    projection.select_terminal_for_workspace(Some("ws-a"));
    assert_eq!(projection.terminal.session_id.as_deref(), Some("term-a"));
}

#[test]
fn terminal_output_appends_without_vt100() {
    let mut projection = DesktopProjection::default();
    assert!(!projection.apply_event(&terminal_output(1, "term-1", "hello")));
    assert!(!projection.apply_event(&terminal_output(2, "term-1", "\nworld")));
    assert_eq!(projection.terminal.session_id, None);
    assert_eq!(projection.terminals[0].output, "hello\nworld");
    assert!(!projection.apply_event(&terminal_output(3, "term-other", "nope")));
    assert!(projection.terminal.output.is_empty());
}

#[test]
fn terminal_created_preserves_output_that_arrived_before_receipt() {
    let mut projection = DesktopProjection::default();
    projection.workspace_id = Some("ws-a".into());
    assert!(!projection.apply_event(&terminal_output(1, "term-a", "shell$ ")));
    assert!(projection.terminal.output.is_empty());
    projection.apply_terminal_created("ws-a".into(), "term-a".into());
    assert_eq!(projection.terminal.output, "shell$ ");
    assert_eq!(projection.terminals[0].output, "shell$ ");
    assert_eq!(projection.terminal.workspace_id.as_deref(), Some("ws-a"));
    assert_eq!(
        projection.terminal.availability,
        TerminalAvailability::Ready
    );
}

#[test]
fn terminal_output_waits_for_workspace_receipt_before_becoming_visible() {
    let mut projection = DesktopProjection::default();
    projection.workspace_id = Some("ws-b".into());
    assert!(!projection.apply_event(&terminal_output(1, "term-a", "shell$ ")));
    assert_eq!(projection.terminal.workspace_id.as_deref(), None);

    projection.apply_terminal_created("ws-a".into(), "term-a".into());
    assert_eq!(projection.terminal.session_id, None);
    projection.select_terminal_for_workspace(Some("ws-a"));
    assert_eq!(projection.terminal.session_id.as_deref(), Some("term-a"));
    assert_eq!(projection.terminal.output, "shell$ ");
}

#[test]
fn terminal_output_trims_back_to_line_start_after_slack() {
    use super::terminal::{TERMINAL_OUTPUT_MAX_BYTES, TERMINAL_OUTPUT_SLACK_BYTES};

    let max = TERMINAL_OUTPUT_MAX_BYTES;
    let slack = TERMINAL_OUTPUT_SLACK_BYTES;
    let line_len = 32;
    let xline = format!("{}\n", "x".repeat(line_len - 1));
    let old_line = format!("OLD{}\n", "a".repeat(line_len - 4));
    let new_line = format!("NEW{}\n", "b".repeat(line_len - 4));
    assert_eq!(xline.len(), line_len);
    assert_eq!(old_line.len(), line_len);
    assert_eq!(new_line.len(), line_len);
    let total = max + slack;
    assert_eq!(total % line_len, 0);
    let lines = total / line_len;
    let mut within = String::with_capacity(total);
    within.push_str(&old_line);
    within.push_str(&xline.repeat(lines - 2));
    within.push_str(&new_line);
    assert_eq!(within.len(), total);

    let mut projection = DesktopProjection::default();
    projection.apply_terminal_output("term-1", &within[..max]);
    assert_eq!(projection.terminals.len(), 1);
    assert_eq!(projection.terminals[0].output.len(), max);
    // 上限之上、余量之内不裁，最旧行仍在。
    projection.apply_terminal_output("term-1", &within[max..]);
    assert_eq!(projection.terminals[0].output.len(), total);
    assert!(projection.terminals[0].output.starts_with("OLD"));
    assert!(projection.terminals[0].output.ends_with(&new_line));

    // 越过余量才裁；裁剪不能跳过运行态回写。
    projection.terminals[0].runtime_state = None;
    projection.terminals[0].availability = TerminalAvailability::Stale {
        reason: "not started".into(),
    };
    projection.apply_terminal_output("term-1", "Z");
    let output = &projection.terminals[0].output;
    let full = format!("{within}Z");
    assert!(output.len() <= max);
    assert!(full.ends_with(output.as_str()));
    assert!(output.starts_with(&xline));
    assert!(output.ends_with('Z'));
    assert!(output.contains("NEW"));
    assert!(!output.contains("OLD"));
    assert_eq!(
        projection.terminals[0].runtime_state.as_deref(),
        Some("running")
    );
    assert_eq!(
        projection.terminals[0].availability,
        TerminalAvailability::Ready
    );
}

#[test]
fn terminal_output_trims_unbroken_multibyte_line_on_char_boundary() {
    use super::terminal::{TERMINAL_OUTPUT_MAX_BYTES, TERMINAL_OUTPUT_SLACK_BYTES};

    let max = TERMINAL_OUTPUT_MAX_BYTES;
    let target = max + TERMINAL_OUTPUT_SLACK_BYTES + 1;
    assert_eq!(target % "你".len(), 0);
    let cut = target - max;
    let chars = target / "你".len();
    let mut text = "你".repeat(chars - 2);
    text.push_str("尾巴");
    assert_eq!(text.len(), target);
    // 应裁位置落在一个「你」的内部。
    assert!(!text.is_char_boundary(cut));

    let mut projection = DesktopProjection::default();
    projection.apply_terminal_output("term-1", &text);
    let output = &projection.terminals[0].output;
    assert!(output.len() <= max);
    // 无换行时只退到最近的字符边界，不会把整窗再丢掉。
    assert!(output.len() + "你".len() > max);
    assert!(text.ends_with(output.as_str()));
    assert!(output.starts_with('你'));
    assert!(output.ends_with("尾巴"));
    assert!(output
        .chars()
        .all(|ch| ch == '你' || ch == '尾' || ch == '巴'));
}

#[test]
fn terminal_selection_prefers_current_then_uses_deterministic_fallback() {
    let mut projection = DesktopProjection::default();
    let terminal = |id: &str| TerminalState {
        session_id: Some(id.into()),
        workspace_id: Some("ws-a".into()),
        runtime_state: Some("running".into()),
        availability: TerminalAvailability::Ready,
        ..TerminalState::default()
    };
    projection.terminals = vec![terminal("term-b"), terminal("term-a")];
    projection.terminal = terminal("term-b");
    assert!(!projection.select_terminal_for_workspace(Some("ws-a")));
    assert_eq!(projection.terminal.session_id.as_deref(), Some("term-b"));

    projection.terminal = terminal("term-other");
    projection.terminal.workspace_id = Some("ws-b".into());
    assert!(projection.select_terminal_for_workspace(Some("ws-a")));
    assert_eq!(projection.terminal.session_id.as_deref(), Some("term-a"));
}

#[test]
fn terminal_snapshot_parses_all_fields_and_selects_active_workspace() {
    let snapshot: Snapshot = serde_json::from_value(json!({
        "instance_id": "instance-1", "snapshot_sequence": 0, "generated_at": 1,
        "sections": [
            { "kind": "workspaces", "revision": 1, "data": [
                { "id": "ws-a", "name": "A" }, { "id": "ws-b", "name": "B" }
            ]},
            { "kind": "session_tree", "revision": 1, "data": [
                { "session_id": "s-b", "title": "B task", "updated_at_ms": 1,
                  "workspace_id": "ws-b" }
            ]},
            { "kind": "terminal_sessions", "revision": 2, "data": [
                { "terminal_session_id": "term-a", "owner_session": "ws-a",
                  "state": "running", "columns": 120, "rows": 40, "dropped_events": 3 },
                { "terminal_session_id": "term-b", "owner_session": "ws-b",
                  "state": "exited", "columns": 90, "rows": 30, "dropped_events": 0 }
            ]}
        ]
    }))
    .expect("terminal snapshot");
    let mut projection = DesktopProjection::from_snapshot(&snapshot);
    assert_eq!(projection.terminals.len(), 2);
    assert_eq!(projection.terminal.session_id.as_deref(), Some("term-a"));
    assert_eq!(
        (projection.terminal.columns, projection.terminal.rows),
        (120, 40)
    );
    assert_eq!(projection.terminal.dropped_events, 3);
    assert_eq!(
        projection.terminal.availability,
        TerminalAvailability::Ready
    );
    projection.select_session("s-b");
    assert_eq!(projection.active_workspace_id(), Some("ws-b"));
    assert_eq!(projection.terminal.session_id.as_deref(), Some("term-b"));
    assert!(matches!(
        projection.terminal.availability,
        TerminalAvailability::Stale { .. }
    ));
}

/// G3：快照恢复解析 Host 回报的 workspace 相对 cwd；缺键（旧 Host /
/// 记账缺失）时诚实显示 unknown，不臆造工作区根 "."。
#[test]
fn terminal_snapshot_restores_cwd_or_shows_unknown() {
    let with_cwd = TerminalState::from_snapshot(&json!({
        "terminal_session_id": "term-a",
        "owner_session": "ws-a",
        "state": "running",
        "columns": 80,
        "rows": 24,
        "cwd": "src/app"
    }))
    .expect("terminal with cwd");
    assert_eq!(with_cwd.cwd, "src/app");

    let without_cwd = TerminalState::from_snapshot(&json!({
        "terminal_session_id": "term-b",
        "owner_session": "ws-a",
        "state": "running"
    }))
    .expect("terminal without cwd");
    assert_eq!(without_cwd.cwd, TERMINAL_CWD_UNKNOWN);

    let empty_cwd = TerminalState::from_snapshot(&json!({
        "terminal_session_id": "term-c",
        "owner_session": "ws-a",
        "state": "running",
        "cwd": ""
    }))
    .expect("terminal with empty cwd");
    assert_eq!(empty_cwd.cwd, TERMINAL_CWD_UNKNOWN);
}

/// G2：write/resize 瞬态失败不把 running 终端锁死（可用性保持
/// Ready，报错保存在对应终端）；非 running 终端保留 Failed 归因。
#[test]
fn terminal_io_failure_keeps_running_terminal_operable() {
    let mut projection = DesktopProjection::default();
    projection.workspace_id = Some("ws-a".into());
    projection.apply_terminal_created("ws-a".into(), "term-a".into());

    assert!(!projection.note_terminal_io_failed("term-a", "transient write error"));
    assert_eq!(
        projection.terminal.last_error.as_deref(),
        Some("transient write error")
    );
    projection.mark_terminal_ready("term-a");
    assert!(projection.terminal.last_error.is_none());
    assert!(matches!(
        projection.terminal.availability,
        TerminalAvailability::Ready
    ));

    projection.terminals[0].runtime_state = Some("exited".into());
    projection.terminal.runtime_state = Some("exited".into());
    assert!(projection.note_terminal_io_failed("term-a", "io error after exit"));
    assert!(matches!(
        projection.terminal.availability,
        TerminalAvailability::Failed { .. }
    ));
}

#[test]
fn up_to_date_snapshot_keeps_timeline_and_terminal_exit_beats_replayed_output() {
    let initial: Snapshot = serde_json::from_value(json!({
        "instance_id": "instance-1", "snapshot_sequence": 1, "generated_at": 1,
        "sections": [
            { "kind": "workspaces", "revision": 1, "data": [
                { "id": "ws-a", "name": "A" }
            ]},
            { "kind": "session_tree", "revision": 1, "data": [
                { "session_id": "s-1", "title": "A task", "updated_at_ms": 1,
                  "workspace_id": "ws-a" }
            ]},
            { "kind": "terminal_sessions", "revision": 1, "data": [
                { "terminal_session_id": "term-a", "owner_session": "ws-a",
                  "state": "running", "columns": 80, "rows": 24 }
            ]}
        ]
    }))
    .expect("initial terminal snapshot");
    let mut projection = DesktopProjection::from_snapshot(&initial);
    projection.select_session("s-1");
    assert!(projection.apply_event(&run_changed(1, "created")));
    let timeline_len = projection.timeline.len();
    projection.set_connection(ConnectionState::Disconnected {
        reason: "socket closed".into(),
    });

    let exited: Snapshot = serde_json::from_value(json!({
        "instance_id": "instance-1", "snapshot_sequence": 1, "generated_at": 2,
        "sections": [
            { "kind": "workspaces", "revision": 2, "data": [
                { "id": "ws-a", "name": "A" }
            ]},
            { "kind": "session_tree", "revision": 2, "data": [
                { "session_id": "s-1", "title": "A task", "updated_at_ms": 1,
                  "workspace_id": "ws-a" }
            ]},
            { "kind": "terminal_sessions", "revision": 2, "data": [
                { "terminal_session_id": "term-a", "owner_session": "ws-a",
                  "state": "exited", "columns": 80, "rows": 24 }
            ]}
        ]
    }))
    .expect("exited terminal snapshot");
    let apply = projection.apply_resume_outcome(
        &resume_outcome(
            ResumeDisposition::UpToDate {
                current_sequence: pawork_client::GlobalSequence(1),
            },
            Vec::new(),
            None,
        ),
        &exited,
    );
    assert_eq!(apply, ResumeApply::Unchanged);
    assert_eq!(projection.timeline.len(), timeline_len);
    assert_eq!(projection.terminal.runtime_state.as_deref(), Some("exited"));
    assert!(matches!(
        projection.terminal.availability,
        TerminalAvailability::Stale { .. }
    ));

    assert!(projection.apply_event(&terminal_output(2, "term-a", "late output")));
    assert_eq!(projection.terminal.output, "late output");
    assert_eq!(projection.terminal.runtime_state.as_deref(), Some("exited"));
    assert!(matches!(
        projection.terminal.availability,
        TerminalAvailability::Stale { .. }
    ));
}

#[test]
fn terminal_disconnect_and_failure_are_honest_states() {
    let mut projection = DesktopProjection::default();
    projection.workspace_id = Some("ws-a".into());
    projection.apply_terminal_created("ws-a".into(), "term-a".into());
    assert!(!projection.terminal.resize_confirmed);
    assert!(projection.apply_terminal_resize("term-a", 100, 30));
    assert!(projection.terminal.resize_confirmed);
    assert_eq!(
        (projection.terminal.columns, projection.terminal.rows),
        (100, 30)
    );
    assert!(projection.mark_terminal_failed("term-a", "write denied"));
    assert!(matches!(
        projection.terminal.availability,
        TerminalAvailability::Failed { .. }
    ));
    assert!(matches!(
        projection.terminals[0].availability,
        TerminalAvailability::Failed { .. }
    ));
    projection.set_connection(ConnectionState::Disconnected {
        reason: "socket closed".into(),
    });
    assert!(matches!(
        projection.terminal.availability,
        TerminalAvailability::Stale { .. }
    ));
    projection.set_connection(ConnectionState::Connected {
        instance_id: "instance-1".into(),
    });
    assert_eq!(
        projection.terminal.availability,
        TerminalAvailability::Ready
    );

    projection.mark_terminal_create_failed("ws-b", "policy denied");
    assert_eq!(projection.terminal.workspace_id.as_deref(), Some("ws-a"));
    projection.select_terminal_for_workspace(Some("ws-b"));
    assert!(matches!(
        projection.terminal.availability,
        TerminalAvailability::Failed { .. }
    ));
    projection.apply_terminal_created("ws-b".into(), "term-b".into());
    assert_eq!(projection.terminal.session_id.as_deref(), Some("term-b"));
    assert!(matches!(
        projection.terminal.availability,
        TerminalAvailability::Ready
    ));
    assert_eq!(
        projection
            .terminals
            .iter()
            .filter(|terminal| terminal.workspace_id.as_deref() == Some("ws-b"))
            .count(),
        1
    );
}

fn tool_started(sequence: u64, tool_call_id: &str, name: &str) -> AppEventEnvelope {
    event(
        sequence,
        json!({
            "type": "tool_started",
            "data": {
                "run_id": "r-1",
                "tool_call_id": tool_call_id,
                "name": name
            }
        }),
    )
}

fn tool_output(sequence: u64, tool_call_id: &str, delta: &str) -> AppEventEnvelope {
    event(
        sequence,
        json!({
            "type": "tool_output",
            "data": {
                "run_id": "r-1",
                "tool_call_id": tool_call_id,
                "delta": delta,
                "truncated": false
            }
        }),
    )
}

#[test]
fn live_tool_output_fills_running_entry() {
    let mut projection = DesktopProjection::default();
    projection.select_session("s-1");
    assert!(projection.apply_event(&tool_started(10, "call-1", "fs_read")));
    assert!(projection.apply_event(&tool_output(11, "call-1", "chunk-a")));
    assert!(matches!(
        &projection.timeline[0].kind,
        TimelineEntryKind::ToolCall { name, status, detail, .. }
            if name == "fs_read" && status == "running" && detail.as_deref() == Some("chunk-a")
    ));
    projection.apply_timeline_page(&page(
        vec![history_item(
            11,
            "tool_output",
            json!({ "tool_name": "fs_read", "text": "chunk-a" }),
        )],
        false,
    ));
    let tools: Vec<_> = projection
        .timeline
        .iter()
        .filter_map(|entry| match &entry.kind {
            TimelineEntryKind::ToolCall {
                name,
                status,
                detail,
                ..
            } => Some((name.as_str(), status.as_str(), detail.as_deref())),
            _ => None,
        })
        .collect();
    assert_eq!(tools, vec![("fs_read", "running", Some("chunk-a"))]);
}

#[test]
fn history_approval_events_leave_traces() {
    let mut projection = DesktopProjection::default();
    projection.select_session("s-1");
    projection.apply_timeline_page(&page(
        vec![
            history_item(
                1,
                "approval_requested",
                json!({ "tool_name": "write_file", "text": "edit src/lib.rs" }),
            ),
            history_item(2, "approval_responded", json!({ "status": "approve_once" })),
        ],
        true,
    ));
    let labels: Vec<&str> = projection
        .timeline
        .iter()
        .filter_map(|entry| match &entry.kind {
            TimelineEntryKind::RunState(text) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(
        labels
            .iter()
            .any(|text| text.contains("approval requested") && text.contains("write_file")),
        "history approval_requested should remain, got {labels:?}"
    );
    assert!(
        labels
            .iter()
            .any(|text| text.contains("approval approve_once")),
        "history approval_responded should remain, got {labels:?}"
    );
    assert!(projection.pending_approval.is_none());
}

#[test]
fn timeline_repagination_keeps_outstanding_pending_approval() {
    // D3：重开会话重放历史时，其它 run 的 approval_responded /
    // tool_completed 不能改写 snapshot 权威的未决议审批（含
    // tool_call_id，供冻结 tool_approve 使用）。
    let snapshot = snapshot_with_runs_and_approvals(
        vec![json!({
            "run_id": "r-2",
            "session_id": "s-1",
            "started_at_ms": 20_u64
        })],
        vec![json!({
            "run_id": "r-2",
            "session_id": "s-1",
            "tool_call_id": "call-2",
            "tool_name": "run_command",
            "message": "Approve command"
        })],
    );
    let mut projection = DesktopProjection::from_snapshot(&snapshot);
    projection.select_session("s-1");
    assert!(projection.pending_approval.is_some());
    projection.apply_timeline_page(&page(
        vec![
            history_item(
                1,
                "approval_requested",
                json!({ "tool_name": "run_command" }),
            ),
            history_item(2, "approval_responded", json!({ "status": "approve_once" })),
            history_item(
                3,
                "tool_completed",
                json!({ "tool_name": "run_command", "status": "succeeded" }),
            ),
            history_item(
                4,
                "approval_requested",
                json!({ "tool_name": "run_command", "run_id": "r-2" }),
            ),
        ],
        true,
    ));
    let pending = projection
        .pending_approval
        .as_ref()
        .expect("outstanding approval must survive timeline repagination");
    assert_eq!(pending.run_id, "r-2");
    assert_eq!(pending.tool_call_id, "call-2");
}

#[test]
fn timeline_earlier_items_in_same_run_keep_later_pending_approval() {
    // 同一 run 可串行执行多个工具：更早工具的 responded/completed
    // 历史条目不能清除 snapshot 中更晚工具的当前审批。历史 wire 的
    // approval_responded 不含 tool_call_id，无法安全做工具级清除。
    let snapshot = snapshot_with_runs_and_approvals(
        vec![],
        vec![json!({
            "run_id": "r-1",
            "session_id": "s-1",
            "tool_call_id": "call-2",
            "tool_name": "run_command",
            "message": "Approve command"
        })],
    );
    let mut projection = DesktopProjection::from_snapshot(&snapshot);
    projection.select_session("s-1");
    assert!(projection.pending_approval.is_some());
    projection.apply_timeline_page(&page(
        vec![
            history_item(1, "approval_responded", json!({ "status": "approve_once" })),
            history_item(
                2,
                "tool_completed",
                json!({ "tool_name": "read_file", "status": "succeeded" }),
            ),
            history_item(
                3,
                "approval_requested",
                json!({ "tool_name": "run_command" }),
            ),
        ],
        true,
    ));
    let pending = projection
        .pending_approval
        .as_ref()
        .expect("later pending approval in the same run must survive history replay");
    assert_eq!(pending.run_id, "r-1");
    assert_eq!(pending.tool_call_id, "call-2");
}

/// R1 Wave B Phase C：读取 `fixtures/ui/expected/snapshot.json`（由
/// `ui_fixture snapshot-dump` 生成的归一化 golden，再生步骤见
/// `fixtures/ui/README.md`），断言 DesktopProjection 分组与状态。
#[test]
fn ui_fixture_expected_snapshot_rebuilds_groups_and_status() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fixtures/ui/expected/snapshot.json"
    );
    let raw = std::fs::read_to_string(path).unwrap_or_else(|error| {
        panic!("读取 {path} 失败（{error}）：golden 由 ui_fixture snapshot-dump 生成，再生步骤见 fixtures/ui/README.md")
    });
    let snapshot: Snapshot = serde_json::from_str(&raw).expect("decode expected snapshot");
    // FIXTURE_NOW_MS 锚点恰为 UTC 午夜；取锚点前 1ms 作参照 now，
    // 使 seed 中 -2h/-2.5h 同日偏移落 Today、四桶齐全（与 app 侧
    // tests/ui_fixture_projection.rs 同一分桶口径）。
    let now_ms = 1_767_225_599_999_u64;

    let mut projection = DesktopProjection::from_snapshot(&snapshot);

    // 会话清单：7 个种子会话全量恢复，最新在前，绑定各自 workspace。
    assert_eq!(projection.sessions.len(), 7);
    assert!(projection.sessions.iter().all(|session| session.active));
    let ids: BTreeSet<&str> = projection
        .sessions
        .iter()
        .map(|session| session.session_id.as_str())
        .collect();
    assert_eq!(
        ids,
        [
            "fx-ses-alpha-today",
            "fx-ses-alpha-yesterday",
            "fx-ses-beta-pending",
            "fx-ses-beta-toolfailed",
            "fx-ses-beta-cancelled",
            "fx-ses-alpha-longtitle",
            "fx-ses-beta-long",
        ]
        .into_iter()
        .collect::<BTreeSet<_>>()
    );
    assert_eq!(projection.sessions[0].session_id, "fx-ses-alpha-today");
    assert_eq!(projection.sessions[0].title, "Refactor launcher tabs");
    let long_title = projection
        .sessions
        .iter()
        .find(|session| session.session_id == "fx-ses-alpha-longtitle")
        .expect("long title session");
    assert!(long_title.title.chars().count() >= 200);
    // 嵌套 fn 而非闭包：返回引用派生自引用参数时，闭包的 Fn 签名
    // 只能固定单一生命周期（error: lifetime may not live long enough），
    // fn 的省略生命周期天然 higher-ranked。
    fn session_workspace<'a>(projection: &'a DesktopProjection, id: &str) -> Option<&'a str> {
        projection
            .sessions
            .iter()
            .find(|session| session.session_id == id)
            .and_then(|session| session.workspace_id.as_deref())
    }
    assert_eq!(
        session_workspace(&projection, "fx-ses-alpha-today"),
        Some("fx-alpha-app")
    );
    assert_eq!(
        session_workspace(&projection, "fx-ses-beta-pending"),
        Some("fx-beta-lib")
    );

    // TaskRail 分组：日期四桶齐全，桶内会话集合与 seed offsets 一致。
    let timeline = projection.timeline_groups(None, now_ms);
    assert_eq!(
        timeline
            .iter()
            .map(|group| group.bucket)
            .collect::<Vec<_>>(),
        vec![
            DateBucket::Today,
            DateBucket::Yesterday,
            DateBucket::Previous7Days,
            DateBucket::Earlier,
        ]
    );
    fn ids_of(group: &TaskRailDateGroup) -> Vec<&str> {
        let mut ids: Vec<&str> = group
            .projects
            .iter()
            .flat_map(|project| project.tasks.iter().map(|task| task.session_id.as_str()))
            .collect();
        ids.sort_unstable();
        ids
    }
    assert_eq!(
        ids_of(&timeline[0]),
        vec!["fx-ses-alpha-today", "fx-ses-beta-pending"]
    );
    assert_eq!(ids_of(&timeline[1]), vec!["fx-ses-alpha-yesterday"]);
    assert_eq!(
        ids_of(&timeline[2]),
        vec!["fx-ses-beta-long", "fx-ses-beta-toolfailed"]
    );
    assert_eq!(
        ids_of(&timeline[3]),
        vec!["fx-ses-alpha-longtitle", "fx-ses-beta-cancelled"]
    );

    // Today 桶内项目分组：按最新活动排序；wire workspaces 段当前只携带
    // 主 workspace，beta 组名回退 id（诚实回退，不臆造名字）。
    let today = &timeline[0];
    assert_eq!(today.projects.len(), 2);
    assert_eq!(
        today.projects[0].workspace_id.as_deref(),
        Some("fx-alpha-app")
    );
    assert_eq!(today.projects[0].name, "alpha-app");
    assert_eq!(
        today.projects[0]
            .tasks
            .iter()
            .map(|task| task.session_id.as_str())
            .collect::<Vec<_>>(),
        vec!["fx-ses-alpha-today"]
    );
    assert_eq!(
        today.projects[1].workspace_id.as_deref(),
        Some("fx-beta-lib")
    );
    assert_eq!(today.projects[1].name, "fx-beta-lib");
    assert_eq!(
        today.projects[1]
            .tasks
            .iter()
            .map(|task| task.session_id.as_str())
            .collect::<Vec<_>>(),
        vec!["fx-ses-beta-pending"]
    );

    // Projects 分组：alpha 3 个任务、beta 4 个；gamma 无会话（空项目态），
    // 无 Unassigned。
    let projects = projection.project_groups(None);
    assert_eq!(
        projects
            .iter()
            .map(|project| (project.workspace_id.as_deref(), project.task_count()))
            .collect::<Vec<_>>(),
        vec![(Some("fx-alpha-app"), 3), (Some("fx-beta-lib"), 4)]
    );
    assert!(!projects.iter().any(|project| project.is_unassigned()));

    // 状态：provider 快照恢复；pending 审批卡随会话选择出现/消失；
    // 纯 seed 数据无 live run。
    assert_eq!(
        projection
            .selected_model
            .as_ref()
            .map(|(provider, model)| (provider.as_str(), model.as_str())),
        Some(("mock", "fixture-model"))
    );
    assert!(projection.active_runs.is_empty());
    assert_eq!(projection.active_run_id, None);
    assert_eq!(projection.pending_approval, None);
    projection.select_session("fx-ses-beta-pending");
    let pending = projection
        .pending_approval
        .as_ref()
        .expect("pending approval restored from snapshot");
    assert_eq!(pending.tool_call_id, "call-fx-ses-beta-pending-0-0");
    assert_eq!(pending.tool_name, "write_file");
    assert!(pending.reason.contains("src/lib.ts"));
    projection.select_session("fx-ses-alpha-today");
    assert_eq!(projection.pending_approval, None);
}

#[test]
fn timeline_rows_group_adjacent_tools_and_absorb_into_summary() {
    let mut projection = DesktopProjection::default();
    projection.timeline.entries = vec![
        raw_entry(
            1,
            TimelineEntryKind::UserMessage { text: "go".into() },
            Some("r-1"),
        ),
        tool_entry(2, "r-1", "read_file", "succeeded"),
        tool_entry(3, "r-1", "edit_file", "succeeded"),
        // 同 run 终态紧邻 → 吸收该组为摘要区域。
        terminal_entry(4, ForkBoundary::Completed),
        // 不同 run 的 tool 不被跨 run 终态吞并（审查 P2 防护）。
        tool_entry(5, "r-2", "bash", "succeeded"),
        terminal_entry(6, ForkBoundary::Completed),
    ];
    let rows = projection.timeline_rows();
    assert_eq!(
        rows,
        vec![
            TimelineRow::Message { entry_index: 0 },
            TimelineRow::RunSummary {
                group: Some(vec![1, 2]),
                terminal: 3,
            },
            TimelineRow::ToolGroup {
                entry_indices: vec![4]
            },
            TimelineRow::RunSummary {
                group: None,
                terminal: 5,
            },
        ]
    );

    // 不同 run 的相邻 tool 不并组。
    let mut projection = DesktopProjection::default();
    projection.timeline.entries = vec![
        tool_entry(1, "r-1", "read_file", "succeeded"),
        tool_entry(2, "r-2", "bash", "running"),
        tool_entry(3, "r-2", "edit_file", "succeeded"),
    ];
    let rows = projection.timeline_rows();
    assert_eq!(
        rows,
        vec![
            TimelineRow::ToolGroup {
                entry_indices: vec![0]
            },
            TimelineRow::ToolGroup {
                entry_indices: vec![1, 2],
            },
        ]
    );
}

#[test]
fn timeline_rows_terminal_absorbs_obsolete_phases() {
    let mut projection = DesktopProjection::default();
    projection.timeline.entries = vec![
        raw_entry(
            1,
            TimelineEntryKind::AssistantMessage { text: "hi".into() },
            Some("r-1"),
        ),
        raw_entry(
            2,
            TimelineEntryKind::RunState("run streaming_response".into()),
            Some("r-1"),
        ),
        raw_entry(
            3,
            TimelineEntryKind::RunState("approval approved".into()),
            Some("r-1"),
        ),
        terminal_entry(4, ForkBoundary::Failed),
        raw_entry(
            5,
            TimelineEntryKind::AssistantMessage { text: " \n".into() },
            Some("r-1"),
        ),
    ];
    let rows = projection.timeline_rows();
    assert_eq!(
        rows,
        vec![
            TimelineRow::Message { entry_index: 0 },
            TimelineRow::RunSummary {
                group: None,
                terminal: 3,
            },
        ]
    );
}

#[test]
fn timeline_rows_keep_latest_phase_across_interleaved_runs() {
    let mut projection = DesktopProjection::default();
    projection.timeline.entries = vec![
        raw_entry(
            1,
            TimelineEntryKind::UserMessage { text: "go".into() },
            Some("r-1"),
        ),
        raw_entry(
            2,
            TimelineEntryKind::RunState("streaming".into()),
            Some("r-1"),
        ),
        raw_entry(
            3,
            TimelineEntryKind::RunState("created".into()),
            Some("r-2"),
        ),
        // 后面还有别的 Run 与无 run 相位，但 r-3 没有更新的 RunState。
        raw_entry(4, TimelineEntryKind::RunState("solo".into()), Some("r-3")),
        raw_entry(5, TimelineEntryKind::RunState("detached".into()), None),
        raw_entry(
            6,
            TimelineEntryKind::Thinking { text: "hmm".into() },
            Some("r-2"),
        ),
        raw_entry(7, TimelineEntryKind::RunState("tool".into()), Some("r-1")),
        raw_entry(
            8,
            TimelineEntryKind::RunState("streaming".into()),
            Some("r-2"),
        ),
        // 无 run_id 的相位互不取代，两条都投影。
        raw_entry(9, TimelineEntryKind::RunState("again".into()), None),
        terminal_entry(10, ForkBoundary::Failed),
        raw_entry(
            11,
            TimelineEntryKind::AssistantMessage { text: " \n".into() },
            Some("r-1"),
        ),
    ];
    assert_eq!(
        projection.timeline_rows(),
        vec![
            TimelineRow::Message { entry_index: 0 },
            TimelineRow::RunPhase { entry_index: 3 },
            TimelineRow::RunPhase { entry_index: 4 },
            TimelineRow::Thinking { entry_index: 5 },
            TimelineRow::RunPhase { entry_index: 7 },
            TimelineRow::RunPhase { entry_index: 8 },
            TimelineRow::RunSummary {
                group: None,
                terminal: 9,
            },
        ]
    );
}

#[test]
fn run_summary_and_footer_texts_map_terminal_boundaries_only() {
    let completed = terminal_entry(1, ForkBoundary::Completed);
    assert_eq!(
        run_summary_texts(&completed, true),
        Some((
            "Ready for review",
            "The run finished. Review the changes from this turn.".to_string()
        ))
    );
    assert_eq!(
        run_summary_texts(&completed, false),
        Some(("Run completed", "The run finished.".to_string()))
    );
    assert_eq!(run_footer_label(&completed), Some("Run completed"));
    assert_eq!(
        run_footer_label(&terminal_entry(2, ForkBoundary::Cancelled)),
        Some("Run cancelled")
    );
    assert_eq!(
        run_footer_label(&terminal_entry(3, ForkBoundary::Failed)),
        Some("Run failed")
    );
    // 非终态（含 Interrupted：无 fork 边界）不产生摘要 / 页脚。
    let phase = raw_entry(
        4,
        TimelineEntryKind::RunState("run interrupted".into()),
        Some("r-1"),
    );
    assert_eq!(run_summary_texts(&phase, false), None);
    assert_eq!(run_footer_label(&phase), None);
}

#[test]
fn failed_run_summary_description_reports_real_reason() {
    let failed_entry = |sequence: u64, label: &str| {
        let mut entry = raw_entry(
            sequence,
            TimelineEntryKind::RunState(label.into()),
            Some("r-1"),
        );
        entry.fork_boundary = Some(ForkBoundary::Failed);
        entry
    };
    // 有原因：摘要卡显示原因原文；原因内部再含分隔符只剥一次前缀。
    assert_eq!(
        run_summary_texts(&failed_entry(1, "run failed · provider timeout"), false),
        Some(("Run failed", "provider timeout".to_string()))
    );
    assert_eq!(
        run_summary_texts(&failed_entry(2, "run failed · a · b"), false),
        Some(("Run failed", "a · b".to_string()))
    );
    // 无原因（live 臂标签）：兜底通用失败文案，不指向不存在的错误详情。
    assert_eq!(
        run_summary_texts(&failed_entry(3, "run failed"), false),
        Some(("Run failed", "The run failed.".to_string()))
    );
    // 剥离失败（非 reducer 格式标签）/ 剥离后为空：同样兜底。
    assert_eq!(
        run_summary_texts(&failed_entry(4, "run terminal"), false),
        Some(("Run failed", "The run failed.".to_string()))
    );
    assert_eq!(
        run_summary_texts(&failed_entry(5, "run failed · "), false),
        Some(("Run failed", "The run failed.".to_string()))
    );
}

#[test]
fn workspace_header_predicates_follow_active_session_and_live_status() {
    let snapshot = snapshot_with_sessions(vec![session_entry("s-1", "Ship it", 10)]);
    let mut projection = DesktopProjection::from_snapshot(&snapshot);
    assert_eq!(projection.workspace_header_title(), None);
    assert_eq!(projection.workspace_header_status(), None);

    projection.select_session("s-1");
    assert_eq!(projection.workspace_header_title(), Some("Ship it"));
    // 空闲会话：无 live 终态可显示（诚实口径，不画 Completed）。
    assert_eq!(projection.workspace_header_status(), None);

    projection.active_runs.push(ActiveRun {
        run_id: "r-1".into(),
        session_id: "s-1".into(),
        started_at_ms: 1,
    });
    assert_eq!(
        projection.workspace_header_status(),
        Some(SessionLiveStatus::Running)
    );
}

/// OPT-3a / ADR-055 D2-D4：全量目录（include_disabled=true）与两类启用
/// 写回执的收敛语义——单模型只动命中条目，provider 全开/全关只动该
/// provider，未知条目忽略；在途标记按 provider 判定。
#[test]
fn model_catalog_and_enablement_receipts_converge_provider_scoped_state() {
    let model = |provider_id: &str, id: &str, enabled: bool| ModelEntry {
        provider_id: provider_id.to_string(),
        id: id.to_string(),
        display_name: format!("{provider_id}/{id}"),
        enabled,
        ..ModelEntry::default()
    };
    let mut projection = DesktopProjection::default();
    projection.settings_providers.apply_model_catalog(vec![
        model("kimi", "kimi-k2", true),
        model("kimi", "kimi-k2-thinking", true),
        model("glm", "glm-4.7", true),
    ]);

    // SetModelEnabled 回执：仅命中 provider×model 收敛，其余不动。
    projection.apply_model_enabled("kimi", "kimi-k2-thinking", false);
    let catalog = &projection.settings_providers.model_catalog;
    assert_eq!(
        (catalog[0].id.as_str(), catalog[0].enabled),
        ("kimi-k2", true)
    );
    assert_eq!(
        (catalog[1].id.as_str(), catalog[1].enabled),
        ("kimi-k2-thinking", false)
    );
    assert_eq!(
        (catalog[2].id.as_str(), catalog[2].enabled),
        ("glm-4.7", true)
    );
    assert_eq!(
        projection
            .models
            .iter()
            .map(|entry| entry.id.as_str())
            .collect::<Vec<_>>(),
        vec!["kimi-k2", "glm-4.7"]
    );
    // 目录暂态滞后的未知 pair 忽略（打开弹层 / Refresh 才重查）。
    projection.apply_model_enabled("kimi", "ghost-x", false);
    assert!(projection.settings_providers.model_catalog[0].enabled);

    // SetProviderModelsEnabled 回执：该 provider 全部条目收敛，其他
    // provider 不动。
    projection.apply_provider_models_enabled("kimi", false);
    let catalog = &projection.settings_providers.model_catalog;
    assert!(!catalog[0].enabled);
    assert!(!catalog[1].enabled);
    assert!(catalog[2].enabled);

    // 在途按 provider 判定：弹层整体禁用防重复提交。
    assert!(ProviderModelWrite::Model {
        provider_id: "kimi".into(),
        model_id: "kimi-k2".into(),
    }
    .targets("kimi"));
    assert!(!ProviderModelWrite::Model {
        provider_id: "kimi".into(),
        model_id: "kimi-k2".into(),
    }
    .targets("glm"));
    assert!(ProviderModelWrite::All {
        provider_id: "glm".into()
    }
    .targets("glm"));
    assert!(!ProviderModelWrite::All {
        provider_id: "glm".into()
    }
    .targets("kimi"));
}

#[test]
fn model_reasoning_receipt_updates_composer_catalog() {
    let model = |id: &str| ModelEntry {
        provider_id: "kimi".into(),
        id: id.into(),
        display_name: id.into(),
        ..ModelEntry::default()
    };
    let mut projection = DesktopProjection::default();
    projection
        .settings_providers
        .apply_model_catalog(vec![model("kimi-k2")]);
    projection.set_models(vec![model("kimi-k2")]);

    projection.apply_model_reasoning(
        "kimi",
        "kimi-k2",
        Some("high".into()),
        Some(vec!["low".into(), "high".into()]),
    );

    assert_eq!(projection.models[0].default_effort.as_deref(), Some("high"));
    assert_eq!(
        projection.models[0].effort_options(),
        vec!["low".to_string(), "high".to_string()]
    );
}

/// 可见 output 的修订号只在字节变化时推进：空追加、尺寸、重选当前终端、
/// 写到别的终端、切到一份相同字节、以及快照把同一份 output 拷回来，都不推进。
#[test]
fn terminal_output_revision_advances_only_when_visible_output_changes() {
    let mut projection = DesktopProjection::default();
    assert_eq!(projection.terminal.output_revision, 0);
    projection.workspace_id = Some("ws-a".into());
    projection.apply_terminal_created("ws-a".into(), "term-a".into());
    assert_eq!(projection.terminal.session_id.as_deref(), Some("term-a"));
    assert_eq!(projection.terminal.output_revision, 0);

    assert!(projection.apply_terminal_output("term-a", "hello"));
    assert_eq!(projection.terminal.output, "hello");
    assert_eq!(projection.terminal.output_revision, 1);

    let stable = projection.terminal.output_revision;
    assert!(projection.apply_terminal_output("term-a", ""));
    assert!(!projection.select_terminal("term-a"));
    assert!(projection.apply_terminal_resize("term-a", 100, 40));
    assert!(!projection.select_terminal_for_workspace(Some("ws-a")));
    assert_eq!(projection.terminal.output, "hello");
    assert_eq!(projection.terminal.output_revision, stable);

    projection.apply_terminal_created("ws-b".into(), "term-b".into());
    assert_eq!(projection.terminal.session_id.as_deref(), Some("term-a"));
    assert!(!projection.apply_terminal_output("term-b", "other"));
    assert_eq!(projection.terminal.output, "hello");
    assert_eq!(projection.terminal.output_revision, stable);
    let (background_output, background_revision) = projection
        .terminals
        .iter()
        .find(|terminal| terminal.session_id.as_deref() == Some("term-b"))
        .map(|terminal| (terminal.output.clone(), terminal.output_revision))
        .expect("background terminal");
    assert_eq!(background_output, "other");
    assert!(background_revision > 0);

    assert!(projection.select_terminal("term-b"));
    assert_eq!(projection.terminal.output, "other");
    assert!(projection.terminal.output_revision > stable);
    let on_other = projection.terminal.output_revision;
    assert!(projection.select_terminal("term-a"));
    assert_eq!(projection.terminal.output, "hello");
    assert!(projection.terminal.output_revision > on_other);

    let mut same = DesktopProjection::default();
    same.workspace_id = Some("ws-a".into());
    same.apply_terminal_created("ws-a".into(), "term-a".into());
    assert!(same.apply_terminal_output("term-a", "same"));
    same.apply_terminal_created("ws-a".into(), "term-b".into());
    assert_eq!(same.terminal.session_id.as_deref(), Some("term-b"));
    assert!(same.terminal.output.is_empty());
    assert!(same.apply_terminal_output("term-b", "same"));
    let before_same = same.terminal.output_revision;
    assert!(same.select_terminal("term-a"));
    assert_eq!(same.terminal.output, "same");
    assert_eq!(same.terminal.session_id.as_deref(), Some("term-a"));
    assert_eq!(same.terminal.output_revision, before_same);

    let mut cleared = DesktopProjection::default();
    cleared.workspace_id = Some("ws-a".into());
    cleared.apply_terminal_created("ws-a".into(), "term-a".into());
    assert!(cleared.apply_terminal_output("term-a", "gone"));
    let before_clear = cleared.terminal.output_revision;
    assert!(cleared.remove_terminal("term-a"));
    assert!(cleared.terminals.is_empty());
    assert_eq!(cleared.terminal.session_id, None);
    assert!(cleared.terminal.output.is_empty());
    assert!(cleared.terminal.output_revision > before_clear);

    let mut reset = DesktopProjection::default();
    reset.workspace_id = Some("ws-a".into());
    reset.apply_terminal_created("ws-a".into(), "term-a".into());
    assert!(reset.apply_terminal_output("term-a", "hello"));
    let before_reset = reset.terminal.output_revision;
    assert!(reset.select_terminal_for_workspace(Some("ws-none")));
    assert!(reset.terminal.output.is_empty());
    assert_eq!(reset.terminal.workspace_id.as_deref(), Some("ws-none"));
    assert!(reset.terminal.output_revision > before_reset);

    let mut restored = DesktopProjection::default();
    restored.workspace_id = Some("ws-a".into());
    restored.apply_terminal_created("ws-a".into(), "term-a".into());
    assert!(restored.apply_terminal_output("term-a", "hello"));
    let before_snapshot = restored.terminal.output_revision;
    let snapshot: Snapshot = serde_json::from_value(json!({
        "instance_id": "instance-1",
        "snapshot_sequence": 0,
        "generated_at": 1,
        "sections": [
            { "kind": "workspaces", "revision": 1, "data": [
                { "id": "ws-a", "name": "A" }
            ]},
            { "kind": "terminal_sessions", "revision": 1, "data": [
                { "terminal_session_id": "term-a", "owner_session": "ws-a",
                  "state": "running", "columns": 80, "rows": 24 }
            ]}
        ]
    }))
    .expect("snapshot");
    restored.merge_snapshot(&snapshot);
    assert_eq!(restored.terminal.session_id.as_deref(), Some("term-a"));
    assert_eq!(restored.terminal.output, "hello");
    assert_eq!(restored.terminal.output_revision, before_snapshot);
}

/// 越过余量的那一次追加会裁掉最旧前缀，并且只把可见修订号推进一次。
#[test]
fn terminal_output_revision_advances_when_trim_discards_prefix() {
    use super::terminal::{TERMINAL_OUTPUT_MAX_BYTES, TERMINAL_OUTPUT_SLACK_BYTES};

    let max = TERMINAL_OUTPUT_MAX_BYTES;
    let slack = TERMINAL_OUTPUT_SLACK_BYTES;
    let line_len = 32;
    let xline = format!("{}\n", "x".repeat(line_len - 1));
    let old_line = format!("OLD{}\n", "a".repeat(line_len - 4));
    let new_line = format!("NEW{}\n", "b".repeat(line_len - 4));
    let total = max + slack;
    let lines = total / line_len;
    let mut within = String::with_capacity(total);
    within.push_str(&old_line);
    within.push_str(&xline.repeat(lines - 2));
    within.push_str(&new_line);
    assert_eq!(within.len(), total);

    let mut projection = DesktopProjection::default();
    projection.workspace_id = Some("ws-a".into());
    projection.apply_terminal_created("ws-a".into(), "term-1".into());
    assert_eq!(projection.terminal.output_revision, 0);

    assert!(projection.apply_terminal_output("term-1", &within[..max]));
    assert_eq!(projection.terminal.output_revision, 1);
    assert_eq!(projection.terminal.output.len(), max);
    assert!(projection.terminal.output.starts_with("OLD"));
    assert_eq!(
        projection.terminal.output_revision,
        projection.terminals[0].output_revision
    );

    assert!(projection.apply_terminal_output("term-1", &within[max..]));
    assert_eq!(projection.terminal.output_revision, 2);
    assert_eq!(projection.terminal.output.len(), total);
    assert!(projection.terminal.output.starts_with("OLD"));

    assert!(projection.apply_terminal_output("term-1", "Z"));
    assert_eq!(projection.terminal.output_revision, 3);
    assert!(projection.terminal.output.len() <= max);
    assert!(!projection.terminal.output.contains("OLD"));
    assert!(projection.terminal.output.ends_with('Z'));
    assert_eq!(
        projection.terminal.output_revision,
        projection.terminals[0].output_revision
    );
}
