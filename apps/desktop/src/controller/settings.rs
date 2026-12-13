//! Settings / 认证查询与写命令；Data 载荷走 protocol 类型。

use super::*;

impl DesktopController {
    pub fn load_models(&self) {
        let Some(client) = self.current_client() else {
            return;
        };
        let events = self.event_sender();
        self.runtime.spawn(async move {
            let query = model_list_query();
            match client
                .query(query, command_source(), actor_identity())
                .await
            {
                Ok(response) => match parse_models(&response) {
                    Ok(models) => {
                        let _ = events.send(ControllerEvent::ModelsLoaded(models)).await;
                    }
                    Err(reason) => {
                        send_receipt(
                            &events,
                            ControllerEvent::OperationFailed {
                                action: "load models",
                                reason,
                            },
                        )
                        .await
                    }
                },
                Err(error) => {
                    send_receipt(
                        &events,
                        ControllerEvent::OperationFailed {
                            action: "load models",
                            reason: error.to_string(),
                        },
                    )
                    .await
                }
            }
        });
    }

    /// 拉取全量模型目录（model_list include_disabled=true；OPT-3a /
    /// ADR-055 D4）。返回是否已派出（断线时由 UI 保留 stale 只读结果）。
    pub fn load_model_catalog(&self) -> bool {
        let Some(client) = self.current_client() else {
            return false;
        };
        let events = self.event_sender();
        self.runtime.spawn(async move {
            let query = model_catalog_query();
            match client
                .query(query, command_source(), actor_identity())
                .await
            {
                Ok(response) => match parse_models(&response) {
                    Ok(models) => {
                        let _ = events
                            .send(ControllerEvent::ModelCatalogLoaded(models))
                            .await;
                    }
                    Err(reason) => {
                        send_receipt(
                            &events,
                            ControllerEvent::OperationFailed {
                                action: "load model catalog",
                                reason,
                            },
                        )
                        .await
                    }
                },
                Err(error) => {
                    send_receipt(
                        &events,
                        ControllerEvent::OperationFailed {
                            action: "load model catalog",
                            reason: error.to_string(),
                        },
                    )
                    .await
                }
            }
        });
        true
    }

    /// 单模型启用 / 禁用（set_model_enabled，OPT-3a / ADR-055 D2/D3；
    /// 非重放命令）。Data 回执即写后状态 + cleared_roles：UI 按回执收敛
    /// 弹层与 Composer，不重查全目录；Error / 传输失败经 OperationFailed
    /// 呈现，不动现有状态。
    pub fn set_model_enabled(&self, provider_id: String, model_id: String, enabled: bool) {
        let Some(client) = self.current_client() else {
            self.emit_reliable(ControllerEvent::OperationFailed {
                action: "set model enabled".into(),
                reason: "not connected".into(),
            });
            return;
        };
        let events = self.event_sender();
        self.runtime.spawn(async move {
            let command = set_model_enabled_command(&provider_id, &model_id, enabled);
            let response = match client
                .command(command, command_source(), actor_identity())
                .await
            {
                Ok(response) => response,
                Err(error) => {
                    send_receipt(
                        &events,
                        ControllerEvent::OperationFailed {
                            action: "set model enabled",
                            reason: error.to_string(),
                        },
                    )
                    .await;
                    return;
                }
            };
            let receipt = match parse_model_enabled_confirmation(&response) {
                Ok(receipt) => receipt,
                Err(reason) => {
                    send_receipt(
                        &events,
                        ControllerEvent::OperationFailed {
                            action: "set model enabled",
                            reason,
                        },
                    )
                    .await;
                    return;
                }
            };
            let _ = events
                .send(ControllerEvent::ModelEnabledConfirmed {
                    provider_id: receipt.provider_id,
                    model_id: receipt.model_id,
                    enabled: receipt.enabled,
                    cleared_roles: receipt.cleared_roles,
                })
                .await;
        });
    }

    /// 单模型推理强度偏好全态写（set_model_reasoning，ADR-063 /
    /// API 1.21）。Data 回执即写后状态，经 `ModelReasoningConfirmed`
    /// 投递；Error / 传输失败经 OperationFailed 呈现，不动现有状态。
    pub fn set_model_reasoning(
        &self,
        provider_id: String,
        model_id: String,
        default_effort: Option<String>,
        supported_efforts: Option<Vec<String>>,
    ) {
        let Some(client) = self.current_client() else {
            self.emit_reliable(ControllerEvent::OperationFailed {
                action: "set model reasoning".into(),
                reason: "not connected".into(),
            });
            return;
        };
        let events = self.event_sender();
        self.runtime.spawn(async move {
            let command = set_model_reasoning_command(
                &provider_id,
                &model_id,
                default_effort.as_deref(),
                supported_efforts.as_deref(),
            );
            let response = match client
                .command(command, command_source(), actor_identity())
                .await
            {
                Ok(response) => response,
                Err(error) => {
                    send_receipt(
                        &events,
                        ControllerEvent::OperationFailed {
                            action: "set model reasoning",
                            reason: error.to_string(),
                        },
                    )
                    .await;
                    return;
                }
            };
            match parse_model_reasoning_confirmation(&response) {
                Ok(receipt) => {
                    let _ = events
                        .send(ControllerEvent::ModelReasoningConfirmed {
                            provider_id: receipt.provider_id,
                            model_id: receipt.model_id,
                            default_effort: receipt.default_effort,
                            manual_efforts: receipt.manual_efforts,
                        })
                        .await;
                }
                Err(reason) => {
                    send_receipt(
                        &events,
                        ControllerEvent::OperationFailed {
                            action: "set model reasoning",
                            reason,
                        },
                    )
                    .await
                }
            }
        });
    }

    /// provider 全量模型启用 / 禁用（set_provider_models_enabled，OPT-3a；
    /// 全关由 Host 按当前目录展开，空目录 fail-closed）。回执语义同
    /// set_model_enabled。
    pub fn set_provider_models_enabled(&self, provider_id: String, enabled: bool) {
        let Some(client) = self.current_client() else {
            self.emit_reliable(ControllerEvent::OperationFailed {
                action: "set provider models enabled".into(),
                reason: "not connected".into(),
            });
            return;
        };
        let events = self.event_sender();
        self.runtime.spawn(async move {
            let command = set_provider_models_enabled_command(&provider_id, enabled);
            let response = match client
                .command(command, command_source(), actor_identity())
                .await
            {
                Ok(response) => response,
                Err(error) => {
                    send_receipt(
                        &events,
                        ControllerEvent::OperationFailed {
                            action: "set provider models enabled",
                            reason: error.to_string(),
                        },
                    )
                    .await;
                    return;
                }
            };
            let receipt = match parse_provider_models_enabled_confirmation(&response) {
                Ok(receipt) => receipt,
                Err(reason) => {
                    send_receipt(
                        &events,
                        ControllerEvent::OperationFailed {
                            action: "set provider models enabled",
                            reason,
                        },
                    )
                    .await;
                    return;
                }
            };
            let _ = events
                .send(ControllerEvent::ProviderModelsEnabledConfirmed {
                    provider_id: receipt.provider_id,
                    enabled: receipt.enabled,
                    cleared_roles: receipt.cleared_roles,
                })
                .await;
        });
    }

    /// 拉取 Settings「模型与供应商」页只读状态（provider_auth_status，
    /// provider_id=None → 全部）。返回是否已派出（断线时由 UI 保留 stale
    /// 只读结果，不进入 loading）。
    pub fn load_provider_status(&self) -> bool {
        let Some(client) = self.current_client() else {
            return false;
        };
        let events = self.event_sender();
        self.runtime.spawn(async move {
            match client
                .query(
                    provider_auth_status_query(),
                    command_source(),
                    actor_identity(),
                )
                .await
            {
                Ok(response) => match parse_provider_status_response(&response) {
                    Ok(providers) => {
                        let _ = events
                            .send(ControllerEvent::ProviderStatusLoaded(providers))
                            .await;
                    }
                    Err(reason) => {
                        send_receipt(
                            &events,
                            ControllerEvent::OperationFailed {
                                action: "load provider status",
                                reason,
                            },
                        )
                        .await
                    }
                },
                Err(error) => {
                    send_receipt(
                        &events,
                        ControllerEvent::OperationFailed {
                            action: "load provider status",
                            reason: error.to_string(),
                        },
                    )
                    .await
                }
            }
        });
        true
    }

    /// 设置 / 清除默认角色模型（set_default_role_model，OPT-3b /
    /// ADR-055 D5；非重放命令）。Data 回执即写后状态，发
    /// `DefaultRoleModelConfirmed` 直接落地（不重查，同
    /// set_provider_use_proxy 先例）；Error / 传输失败经 OperationFailed
    /// 呈现，不动 UI 现有状态。
    pub fn set_default_role_model(&self, role: SettingsRole, value: Option<(String, String)>) {
        let Some(client) = self.current_client() else {
            self.emit_reliable(ControllerEvent::OperationFailed {
                action: "set default role model".into(),
                reason: "not connected".into(),
            });
            return;
        };
        let pair = value.map(|(provider_id, model_id)| DefaultModelPair {
            provider_id,
            model_id,
        });
        let events = self.event_sender();
        self.runtime.spawn(async move {
            let command = set_default_role_model_command(role.wire_name(), pair.as_ref());
            let response = match client
                .command(command, command_source(), actor_identity())
                .await
            {
                Ok(response) => response,
                Err(error) => {
                    send_receipt(
                        &events,
                        ControllerEvent::OperationFailed {
                            action: "set default role model",
                            reason: error.to_string(),
                        },
                    )
                    .await;
                    return;
                }
            };
            let (confirmed_role, confirmed_value) =
                match parse_default_role_model_confirmation(&response) {
                    Ok(confirmed) => confirmed,
                    Err(reason) => {
                        send_receipt(
                            &events,
                            ControllerEvent::OperationFailed {
                                action: "set default role model",
                                reason,
                            },
                        )
                        .await;
                        return;
                    }
                };
            let _ = events
                .send(ControllerEvent::DefaultRoleModelConfirmed {
                    role: confirmed_role,
                    value: confirmed_value,
                })
                .await;
        });
    }

    /// 拉取 Settings「通用」页（general_settings）。返回是否已派出
    ///（断线时由 UI 保留 stale 只读结果，不进入 loading）。
    pub fn load_general_settings(&self) -> bool {
        let Some(client) = self.current_client() else {
            return false;
        };
        let events = self.event_sender();
        self.runtime.spawn(async move {
            match client
                .query(general_settings_query(), command_source(), actor_identity())
                .await
            {
                Ok(response) => match parse_general_settings_response(&response) {
                    Ok(proxy_url) => {
                        let _ = events
                            .send(ControllerEvent::GeneralSettingsLoaded(proxy_url))
                            .await;
                    }
                    Err(reason) => {
                        send_receipt(
                            &events,
                            ControllerEvent::OperationFailed {
                                action: "load general settings",
                                reason,
                            },
                        )
                        .await
                    }
                },
                Err(error) => {
                    send_receipt(
                        &events,
                        ControllerEvent::OperationFailed {
                            action: "load general settings",
                            reason: error.to_string(),
                        },
                    )
                    .await
                }
            }
        });
        true
    }

    /// 设置或清除 Global `proxy_url`（set_proxy_url）。Data 确认后发
    /// `ProxyUrlConfirmed`（回执即写后状态）；Error / 传输失败经
    /// OperationFailed 呈现，不动 UI 现有生效值。
    pub fn set_proxy_url(&self, proxy_url: Option<String>) {
        let Some(client) = self.current_client() else {
            self.emit_reliable(ControllerEvent::OperationFailed {
                action: "set proxy url".into(),
                reason: "not connected".into(),
            });
            return;
        };
        let events = self.event_sender();
        self.runtime.spawn(async move {
            let command = set_proxy_url_command(proxy_url.as_deref());
            let response = match client
                .command(command, command_source(), actor_identity())
                .await
            {
                Ok(response) => response,
                Err(error) => {
                    send_receipt(
                        &events,
                        ControllerEvent::OperationFailed {
                            action: "set proxy url",
                            reason: error.to_string(),
                        },
                    )
                    .await;
                    return;
                }
            };
            match parse_general_settings_response(&response) {
                Ok(confirmed) => {
                    let _ = events
                        .send(ControllerEvent::ProxyUrlConfirmed(confirmed))
                        .await;
                }
                Err(reason) => {
                    send_receipt(
                        &events,
                        ControllerEvent::OperationFailed {
                            action: "set proxy url",
                            reason,
                        },
                    )
                    .await
                }
            }
        });
    }

    /// 切换供应商级代理开关（set_provider_use_proxy，ADR-052 SET-6h）。
    /// Data 确认后发 `ProviderUseProxyConfirmed`（回执即写后状态）；
    /// Error / 传输失败经 OperationFailed 呈现，不动 UI 现有开关值。
    pub fn set_provider_use_proxy(&self, provider_id: String, use_proxy: bool) {
        let Some(client) = self.current_client() else {
            self.emit_reliable(ControllerEvent::OperationFailed {
                action: "set provider use proxy".into(),
                reason: "not connected".into(),
            });
            return;
        };
        let events = self.event_sender();
        self.runtime.spawn(async move {
            let command = set_provider_use_proxy_command(&provider_id, use_proxy);
            let response = match client
                .command(command, command_source(), actor_identity())
                .await
            {
                Ok(response) => response,
                Err(error) => {
                    send_receipt(
                        &events,
                        ControllerEvent::OperationFailed {
                            action: "set provider use proxy",
                            reason: error.to_string(),
                        },
                    )
                    .await;
                    return;
                }
            };
            match parse_provider_use_proxy_response(&response) {
                Ok(confirmed) => {
                    let _ = events
                        .send(ControllerEvent::ProviderUseProxyConfirmed {
                            provider_id: confirmed.provider_id,
                            use_proxy: confirmed.use_proxy,
                        })
                        .await;
                }
                Err(reason) => {
                    send_receipt(
                        &events,
                        ControllerEvent::OperationFailed {
                            action: "set provider use proxy",
                            reason,
                        },
                    )
                    .await
                }
            }
        });
    }

    /// 拉取 Settings「权限与审批」页（permissions_settings，SET-6b）。返回
    /// 是否已派出（断线时由 UI 保留 stale 只读结果，不进入 loading）。
    pub fn load_permissions_settings(&self) -> bool {
        let Some(client) = self.current_client() else {
            return false;
        };
        let events = self.event_sender();
        self.runtime.spawn(async move {
            match client
                .query(
                    permissions_settings_query(),
                    command_source(),
                    actor_identity(),
                )
                .await
            {
                Ok(response) => match parse_permissions_settings_response(&response) {
                    Ok(data) => {
                        let _ = events
                            .send(ControllerEvent::PermissionsSettingsLoaded(data))
                            .await;
                    }
                    Err(reason) => {
                        send_receipt(
                            &events,
                            ControllerEvent::OperationFailed {
                                action: "load permissions settings",
                                reason,
                            },
                        )
                        .await
                    }
                },
                Err(error) => {
                    send_receipt(
                        &events,
                        ControllerEvent::OperationFailed {
                            action: "load permissions settings",
                            reason: error.to_string(),
                        },
                    )
                    .await
                }
            }
        });
        true
    }

    /// 保存审批默认（set_approval_mode，ADR-053：Global 落盘、只
    /// 影响之后启动的 run）。Data 回执即写后状态；Error / 传输失败经
    /// OperationFailed 呈现，不动 UI 现有生效值。
    pub fn set_approval_mode(&self, mode: ApprovalModeWire) {
        let Some(client) = self.current_client() else {
            self.emit_reliable(ControllerEvent::OperationFailed {
                action: "set approval mode".into(),
                reason: "not connected".into(),
            });
            return;
        };
        let events = self.event_sender();
        let owned_mode = mode.as_str().to_string();
        self.runtime.spawn(async move {
            let command = set_approval_mode_command(&owned_mode);
            let response = match client
                .command(command, command_source(), actor_identity())
                .await
            {
                Ok(response) => response,
                Err(error) => {
                    send_receipt(
                        &events,
                        ControllerEvent::OperationFailed {
                            action: "set approval mode",
                            reason: error.to_string(),
                        },
                    )
                    .await;
                    return;
                }
            };
            match parse_approval_mode_confirmation(&response) {
                Ok(mode) => {
                    let _ = events
                        .send(ControllerEvent::ApprovalModeConfirmed { mode })
                        .await;
                }
                Err(reason) => {
                    send_receipt(
                        &events,
                        ControllerEvent::OperationFailed {
                            action: "set approval mode",
                            reason,
                        },
                    )
                    .await
                }
            }
        });
    }

    /// 当前项目信任保存（workspace_trust，ADR-053：workspace_id 必须匹配
    /// 当前 attached workspace，由 Host 校验；不写盘）。Data 回执即写后
    /// 状态；失败 fail-closed 不动 UI 现有生效值。
    pub fn set_workspace_trust(&self, workspace_id: &str, trusted: bool) {
        let Some(client) = self.current_client() else {
            self.emit_reliable(ControllerEvent::OperationFailed {
                action: "set workspace trust".into(),
                reason: "not connected".into(),
            });
            return;
        };
        let events = self.event_sender();
        let owned_workspace = workspace_id.to_string();
        self.runtime.spawn(async move {
            let command = set_workspace_trust_command(&owned_workspace, trusted);
            let response = match client
                .command(command, command_source(), actor_identity())
                .await
            {
                Ok(response) => response,
                Err(error) => {
                    send_receipt(
                        &events,
                        ControllerEvent::OperationFailed {
                            action: "set workspace trust",
                            reason: error.to_string(),
                        },
                    )
                    .await;
                    return;
                }
            };
            match parse_workspace_trust_confirmation(&response) {
                Ok(trusted) => {
                    let _ = events
                        .send(ControllerEvent::WorkspaceTrustConfirmed { trusted })
                        .await;
                }
                Err(reason) => {
                    send_receipt(
                        &events,
                        ControllerEvent::OperationFailed {
                            action: "set workspace trust",
                            reason,
                        },
                    )
                    .await
                }
            }
        });
    }

    /// 拉取 Settings「终端」页（terminal_settings，SET-6d / ADR-050 D2）。
    /// 返回是否已派出（断线时由 UI 保留 stale 只读结果，不进入 loading）。
    pub fn load_terminal_settings(&self) -> bool {
        let Some(client) = self.current_client() else {
            return false;
        };
        let events = self.event_sender();
        self.runtime.spawn(async move {
            match client
                .query(
                    terminal_settings_query(),
                    command_source(),
                    actor_identity(),
                )
                .await
            {
                Ok(response) => match parse_terminal_settings_response(&response) {
                    Ok(data) => {
                        let _ = events
                            .send(ControllerEvent::TerminalSettingsLoaded(data))
                            .await;
                    }
                    Err(reason) => {
                        send_receipt(
                            &events,
                            ControllerEvent::OperationFailed {
                                action: "load terminal settings",
                                reason,
                            },
                        )
                        .await
                    }
                },
                Err(error) => {
                    send_receipt(
                        &events,
                        ControllerEvent::OperationFailed {
                            action: "load terminal settings",
                            reason: error.to_string(),
                        },
                    )
                    .await
                }
            }
        });
        true
    }

    /// 终端默认值全态写（set_terminal_settings，SET-6d / ADR-050 D3）：
    /// shell/columns/rows 三字段必填全态回传（shell=null 清除回平台默认）。
    /// Data 回执即写后状态经 `TerminalSettingsConfirmed` 投递；Error /
    /// 传输失败经 OperationFailed 呈现，不动 UI 现有生效值。
    pub fn set_terminal_settings(&self, shell: Option<String>, columns: u16, rows: u16) {
        let Some(client) = self.current_client() else {
            self.emit_reliable(ControllerEvent::OperationFailed {
                action: "set terminal settings".into(),
                reason: "not connected".into(),
            });
            return;
        };
        let events = self.event_sender();
        self.runtime.spawn(async move {
            let command = set_terminal_settings_command(shell.as_deref(), columns, rows);
            let response = match client
                .command(command, command_source(), actor_identity())
                .await
            {
                Ok(response) => response,
                Err(error) => {
                    send_receipt(
                        &events,
                        ControllerEvent::OperationFailed {
                            action: "set terminal settings",
                            reason: error.to_string(),
                        },
                    )
                    .await;
                    return;
                }
            };
            match parse_terminal_settings_response(&response) {
                Ok(data) => {
                    let _ = events
                        .send(ControllerEvent::TerminalSettingsConfirmed(data))
                        .await;
                }
                Err(reason) => {
                    send_receipt(
                        &events,
                        ControllerEvent::OperationFailed {
                            action: "set terminal settings",
                            reason,
                        },
                    )
                    .await
                }
            }
        });
    }

    /// 拉取 Settings「子代理」页（subagent_settings）。返回是否已派出
    ///（断线时由 UI 保留 stale 只读结果，不进入 loading）。
    pub fn load_subagent_settings(&self) -> bool {
        let Some(client) = self.current_client() else {
            return false;
        };
        let events = self.event_sender();
        self.runtime.spawn(async move {
            match client
                .query(
                    subagent_settings_query(),
                    command_source(),
                    actor_identity(),
                )
                .await
            {
                Ok(response) => match parse_subagent_settings_response(&response) {
                    Ok(data) => {
                        let _ = events
                            .send(ControllerEvent::SubagentSettingsLoaded(data))
                            .await;
                    }
                    Err(reason) => {
                        send_receipt(
                            &events,
                            ControllerEvent::OperationFailed {
                                action: "load subagent settings",
                                reason,
                            },
                        )
                        .await
                    }
                },
                Err(error) => {
                    send_receipt(
                        &events,
                        ControllerEvent::OperationFailed {
                            action: "load subagent settings",
                            reason: error.to_string(),
                        },
                    )
                    .await
                }
            }
        });
        true
    }

    /// 子代理设置全态写（set_subagent_settings）。Data 回执即写后完整
    /// 状态，经 `SubagentSettingsConfirmed` 投递；Error / 传输失败经
    /// OperationFailed 呈现，不动 UI 现有生效值。
    pub fn set_subagent_settings(&self, settings: SubagentSettingsData) {
        let Some(client) = self.current_client() else {
            self.emit_reliable(ControllerEvent::OperationFailed {
                action: "set subagent settings",
                reason: "not connected".into(),
            });
            return;
        };
        let events = self.event_sender();
        self.runtime.spawn(async move {
            let command = set_subagent_settings_command(&settings);
            let response = match client
                .command(command, command_source(), actor_identity())
                .await
            {
                Ok(response) => response,
                Err(error) => {
                    send_receipt(
                        &events,
                        ControllerEvent::OperationFailed {
                            action: "set subagent settings",
                            reason: error.to_string(),
                        },
                    )
                    .await;
                    return;
                }
            };
            match parse_subagent_settings_response(&response) {
                Ok(data) => {
                    let _ = events
                        .send(ControllerEvent::SubagentSettingsConfirmed(data))
                        .await;
                }
                Err(reason) => {
                    send_receipt(
                        &events,
                        ControllerEvent::OperationFailed {
                            action: "set subagent settings",
                            reason,
                        },
                    )
                    .await
                }
            }
        });
    }

    /// 拉取某会话的子代理列表（subagent_list；Activity 浮层「子智能体」
    /// 卡）。返回是否已派出（断线时 UI 保留旧数据并停 loading）。
    pub fn load_subagent_list(&self, session_id: String, request_id: u64) -> bool {
        let Some(client) = self.current_client() else {
            return false;
        };
        let events = self.event_sender();
        self.runtime.spawn(async move {
            let result = match client
                .query(
                    subagent_list_query(&session_id),
                    command_source(),
                    actor_identity(),
                )
                .await
            {
                Ok(response) => parse_subagent_list_response(&response),
                Err(error) => Err(error.to_string()),
            };
            let event = match result {
                Ok(data) => ControllerEvent::SubagentListLoaded {
                    session_id,
                    request_id,
                    data,
                },
                Err(reason) => ControllerEvent::SubagentListFailed {
                    session_id,
                    request_id,
                    reason,
                },
            };
            let _ = events.send(event).await;
        });
        true
    }

    pub fn cancel_subagent(&self, session_id: String, agent_id: String) -> bool {
        let Some(client) = self.current_client() else {
            return false;
        };
        let events = self.event_sender();
        self.runtime.spawn(async move {
            let command = serde_json::from_value(json!({
                "method": "subagent_cancel", "params": {"session_id": session_id, "agent_id": agent_id}
            })).expect("subagent_cancel command shape is frozen");
            let result = match client.command(command, command_source(), actor_identity()).await {
                Ok(response) => match response.response {
                    AppResponse::Accepted { .. } => Ok(()),
                    AppResponse::Error(error) => Err(error.message),
                    other => Err(format!("unexpected response: {other:?}")),
                },
                Err(error) => Err(error.to_string()),
            };
            let _ = events.send(ControllerEvent::SubagentCancelFinished { session_id, agent_id, result }).await;
        });
        true
    }

    /// 发起 OAuth 授权（auth_start）。响应只携带 verification_url /
    /// user_code / expires_at，进度经 AuthChanged 事件收敛。
    pub fn auth_start(&self, provider_id: String, display_name: Option<String>) {
        let Some(client) = self.current_client() else {
            self.emit_reliable(ControllerEvent::OperationFailed {
                action: "start provider auth".into(),
                reason: "not connected".into(),
            });
            return;
        };
        let events = self.event_sender();
        self.runtime.spawn(async move {
            let command = if let Some(display_name) = display_name {
                if client.api_version().minor < 15 { return; }
                serde_json::from_value(json!({"method":"auth_account_start", "params": {"provider_id":provider_id, "display_name":display_name, "flow":"oauth"}})).expect("account OAuth command")
            } else { auth_start_command(&provider_id, "oauth") };
            let response = match client
                .command(command, command_source(), actor_identity())
                .await
            {
                Ok(response) => response,
                Err(error) => {
                    send_receipt(
                        &events,
                        ControllerEvent::OperationFailed {
                            action: "start provider auth",
                            reason: error.to_string(),
                        },
                    ).await;
                    return;
                }
            };
            match parse_auth_started(&response) {
                Ok(data) => {
                    let _ = events
                        .send(ControllerEvent::AuthStarted { provider_id, data })
                        .await;
                }
                Err(reason) => send_receipt(
                    &events,
                    ControllerEvent::OperationFailed {
                        action: "start provider auth",
                        reason,
                    },
                ).await,
            }
        });
    }

    /// 提交并验证 API key（auth_set_api_key，非重放命令）。明文只在本次
    /// 调用栈上转成冻结 wire 命令后即弃：不写日志、不进事件 / projection /
    /// 持久状态；结果（含失败原因）由 Host 经 AuthChanged 下发。
    pub fn auth_set_api_key(
        &self,
        provider_id: String,
        api_key: String,
        display_name: Option<String>,
    ) {
        let Some(client) = self.current_client() else {
            self.emit_reliable(ControllerEvent::OperationFailed {
                action: "verify api key".into(),
                reason: "not connected".into(),
            });
            return;
        };
        let events = self.event_sender();
        self.runtime.spawn(async move {
            let command = if let Some(display_name) = display_name {
                if client.api_version().minor < 15 { return; }
                serde_json::from_value(json!({"method":"auth_account_add_api_key", "params": {"provider_id":provider_id, "display_name":display_name, "api_key":api_key}})).expect("account API key command")
            } else { auth_set_api_key_command(&provider_id, &api_key) };
            if let Err(error) = client
                .command(command, command_source(), actor_identity())
                .await
            {
                send_receipt(
                    &events,
                    ControllerEvent::OperationFailed {
                        action: "verify api key",
                        reason: error.to_string(),
                    },
                ).await;
            }
            // 成功路径无回执事件：Host 已先经 AuthChanged::Succeeded 下发
            // 脱敏凭证，UI 状态由事件泵收敛。
        });
    }

    /// 取消进行中的 OAuth 等待（auth_cancel；对 api_key 验证无效，Host
    /// 返回结构化错误）。Cancelled 事件到达后 UI 复位。
    pub fn auth_cancel(&self, provider_id: String) {
        let Some(client) = self.current_client() else {
            self.emit_reliable(ControllerEvent::OperationFailed {
                action: "cancel provider auth".into(),
                reason: "not connected".into(),
            });
            return;
        };
        let events = self.event_sender();
        self.runtime.spawn(async move {
            let command = auth_cancel_command(&provider_id);
            if let Err(error) = client
                .command(command, command_source(), actor_identity())
                .await
            {
                send_receipt(
                    &events,
                    ControllerEvent::OperationFailed {
                        action: "cancel provider auth",
                        reason: error.to_string(),
                    },
                )
                .await;
            }
        });
    }

    /// 移除凭证（auth_remove；env 来源凭证由 Host 拒绝并说明）。Removed
    /// 事件到达后 UI 复位，失败经 OperationFailed 呈现。
    pub fn auth_remove(&self, provider_id: String) {
        let Some(client) = self.current_client() else {
            self.emit_reliable(ControllerEvent::OperationFailed {
                action: "remove provider auth".into(),
                reason: "not connected".into(),
            });
            return;
        };
        let events = self.event_sender();
        self.runtime.spawn(async move {
            let command = auth_remove_command(&provider_id);
            if let Err(error) = client
                .command(command, command_source(), actor_identity())
                .await
            {
                send_receipt(
                    &events,
                    ControllerEvent::OperationFailed {
                        action: "remove provider auth",
                        reason: error.to_string(),
                    },
                )
                .await;
            }
        });
    }
    pub fn load_account_quota(&self, provider_id: String, credential_id: String, epoch: u64) {
        let Some(client) = self
            .current_client()
            .filter(|c| c.api_version().minor >= 16)
        else {
            return;
        };
        let events = self.event_sender();
        let state = self.state.clone();
        let generation = state.generation.load(Ordering::Acquire);
        self.runtime.spawn(async move {
            let mut query = pawork_client::QuotaOverviewQuery::default_local();
            query.provider_id = Some(provider_id.clone().into());
            query.credential_id = Some(credential_id.clone());
            query.unit = Some(pawork_client::QuotaUnit::Percent);
            let view = match client
                .query(
                    AppQuery::QuotaOverview { query },
                    command_source(),
                    actor_identity(),
                )
                .await
            {
                Ok(response) => match response.response {
                    AppResponse::Data(data) => {
                        serde_json::from_value::<pawork_client::QuotaOverviewView>(data)
                            .ok()
                            .filter(|view| view.scope.provider_id.as_str() == provider_id)
                    }
                    _ => None,
                },
                Err(_) => None,
            };
            if state.generation.load(Ordering::Acquire) == generation && client.is_connected() {
                send_receipt(
                    &events,
                    ControllerEvent::AccountQuotaLoaded {
                        provider_id,
                        credential_id,
                        epoch,
                        view,
                    },
                )
                .await;
            }
        });
    }

    pub fn set_account_selection_mode(
        &self,
        provider_id: String,
        mode: pawork_client::ProviderAccountSelectionMode,
        epoch: u64,
    ) {
        let Some(client) = self
            .current_client()
            .filter(|c| c.api_version().minor >= 16)
        else {
            return;
        };
        let events = self.event_sender();
        let state = self.state.clone();
        let generation = state.generation.load(Ordering::Acquire);
        self.runtime.spawn(async move {
            let result = client.command(AppCommand::AuthAccountSetSelectionMode { provider_id: provider_id.clone().into(), mode }, command_source(), actor_identity()).await;
            let succeeded = matches!(result, Ok(ref response) if matches!(response.response, AppResponse::Data(_)));
            let data = match client.query(provider_auth_status_query(), command_source(), actor_identity()).await {
                Ok(response) => parse_provider_status_response(&response).ok(),
                Err(_) => None,
            };
            if state.generation.load(Ordering::Acquire) == generation && client.is_connected() {
                if !succeeded || data.is_none() {
                    send_receipt(&events, ControllerEvent::OperationFailed { action: "change provider account mode", reason: "account mode update failed".into() }).await;
                }
                send_receipt(&events, ControllerEvent::AccountModeFinished { provider_id, epoch, data }).await;
            }
        });
    }

    pub fn auth_account_rename(
        &self,
        provider_id: String,
        credential_id: String,
        display_name: String,
    ) {
        let Some(client) = self
            .current_client()
            .filter(|client| client.api_version().minor >= 17)
        else {
            return;
        };
        let events = self.event_sender();
        self.runtime.spawn(async move {
            if let Err(error) = client
                .command(
                    AppCommand::AuthAccountRename {
                        provider_id: provider_id.clone().into(),
                        credential_id,
                        display_name,
                    },
                    command_source(),
                    actor_identity(),
                )
                .await
            {
                send_receipt(
                    &events,
                    ControllerEvent::OperationFailed {
                        action: "rename provider account",
                        reason: error.to_string(),
                    },
                )
                .await;
            }
            if let Ok(response) = client
                .query(
                    provider_auth_status_query(),
                    command_source(),
                    actor_identity(),
                )
                .await
            {
                if let Ok(data) = parse_provider_status_response(&response) {
                    send_receipt(&events, ControllerEvent::ProviderStatusLoaded(data)).await;
                }
            }
        });
    }

    pub fn auth_account_change(&self, provider_id: String, credential_id: String, remove: bool) {
        let Some(client) = self
            .current_client()
            .filter(|client| client.api_version().minor >= 15)
        else {
            return;
        };
        let events = self.event_sender();
        self.runtime.spawn(async move {
            let command = serde_json::from_value(json!({
                "method": if remove { "auth_account_remove" } else { "auth_account_select" },
                "params": { "provider_id": provider_id, "credential_id": credential_id }
            }))
            .expect("account mutation command");
            if let Err(error) = client
                .command(command, command_source(), actor_identity())
                .await
            {
                send_receipt(
                    &events,
                    ControllerEvent::OperationFailed {
                        action: "change provider account",
                        reason: error.to_string(),
                    },
                )
                .await;
            }
            // 手动选择恢复 manual；从 Host 重查，不猜测选中与模式结果。
            if let Ok(response) = client
                .query(
                    provider_auth_status_query(),
                    command_source(),
                    actor_identity(),
                )
                .await
            {
                if let Ok(data) = parse_provider_status_response(&response) {
                    send_receipt(&events, ControllerEvent::ProviderStatusLoaded(data)).await;
                }
            }
        });
    }
}
