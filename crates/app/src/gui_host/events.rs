use pawork_domain::{AgentEvent, AgentEventEnvelope};
use pawork_protocol::{AppEvent, CommandSource, DiagnosticLevel, RunState};

/// 选择要广播给 GUI 的 App 事件；其余事件仍持久化，只是不进实时流。
pub(in crate::gui_host) fn broadcast_event(envelope: &AgentEventEnvelope) -> Option<AppEvent> {
    let run = envelope.run_id.clone();
    Some(match &envelope.payload {
        AgentEvent::RunStarted { .. } => AppEvent::RunChanged {
            run_id: run,
            state: RunState::Created,
        },
        AgentEvent::AssistantTextDelta { message_id, delta } => AppEvent::AssistantDelta {
            run_id: run,
            message_id: message_id.clone(),
            delta: delta.clone(),
        },
        AgentEvent::AssistantThinkingDelta { message_id, delta } => AppEvent::ThinkingDelta {
            run_id: run,
            message_id: message_id.clone(),
            delta: delta.clone(),
        },
        AgentEvent::ToolCallStarted { tool_call_id, name } => AppEvent::ToolStarted {
            run_id: run,
            tool_call_id: tool_call_id.clone(),
            name: name.clone(),
        },
        AgentEvent::ToolOutputDelta {
            tool_call_id,
            delta,
            ..
        } => AppEvent::ToolOutput {
            run_id: run,
            tool_call_id: tool_call_id.clone(),
            delta: delta.clone(),
            truncated: false,
            artifact_id: None,
        },
        AgentEvent::ToolApprovalRequested { .. } => {
            // Requested 现在在等待前 emit 并落盘；live 卡片仍由
            // on_pending 广播 ToolApprovalRequired，mapper 仍返回 None。
            return None;
        }
        AgentEvent::ToolExecutionCompleted { result, .. } => AppEvent::ToolCompleted {
            run_id: run,
            tool_call_id: result.tool_call_id.clone(),
            success: !result.is_error,
        },
        AgentEvent::ServerTool(event) => {
            return pawork_protocol::projection::project_server_tool_event(&run, event);
        }
        AgentEvent::RunCompleted { .. } => AppEvent::RunChanged {
            run_id: run,
            state: RunState::Completed,
        },
        AgentEvent::RunCancelled { .. } => AppEvent::RunChanged {
            run_id: run,
            state: RunState::Cancelled,
        },
        AgentEvent::RunFailed { .. } => AppEvent::RunChanged {
            run_id: run,
            state: RunState::Failed,
        },
        AgentEvent::Diagnostic { code, details } => map_diagnostic(code, details, &run),
        _ => return None,
    })
}

fn map_diagnostic(
    code: &str,
    details: &serde_json::Value,
    source_run_id: &pawork_domain::RunId,
) -> AppEvent {
    if code.starts_with("degrade.") {
        let level = details
            .get("severity")
            .and_then(serde_json::Value::as_str)
            .map(diagnostic_level_from_str)
            .unwrap_or(DiagnosticLevel::Info);
        let message = details
            .get("message")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| details.to_string());
        return AppEvent::Diagnostic {
            level,
            code: code.to_string(),
            message,
        };
    }
    let mut details = details.clone();
    if let Some(object) = details.as_object_mut() {
        object
            .entry("source_run_id")
            .or_insert_with(|| serde_json::Value::String(source_run_id.as_str().into()));
    }
    AppEvent::Diagnostic {
        level: DiagnosticLevel::Info,
        code: code.to_string(),
        message: details.to_string(),
    }
}

fn diagnostic_level_from_str(value: &str) -> DiagnosticLevel {
    match value {
        "info" => DiagnosticLevel::Info,
        "warning" => DiagnosticLevel::Warning,
        "error" => DiagnosticLevel::Error,
        _ => DiagnosticLevel::Info,
    }
}

// Pin: degrade.* Diagnostic codes stay on AppEvent::Diagnostic. Do not add a
// dedicated AppEvent arm; desktop projection currently ignores these codes.
const _: fn(&str, &serde_json::Value, &pawork_domain::RunId) -> AppEvent = map_diagnostic;

/// 幂等按 GUI 客户端列式隔离：command_id / key 保持原值，scope 单独成列。
pub(in crate::gui_host) fn client_scope_from_source(source: &CommandSource) -> String {
    match source {
        CommandSource::LocalGui { client_id } | CommandSource::RemoteGui { client_id, .. } => {
            client_id.as_str().to_string()
        }
        CommandSource::Automation => "automation".into(),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pawork_domain::{EventId, EventSequence, RunId, SessionId, Timestamp};
    use serde_json::json;

    fn envelope(payload: AgentEvent) -> AgentEventEnvelope {
        AgentEventEnvelope::new(
            EventId::from("evt-1"),
            SessionId::from("sess-1"),
            RunId::from("run-1"),
            EventSequence::new(1),
            Timestamp::from_unix_millis(1),
            payload,
        )
    }

    #[test]
    fn thinking_delta_keeps_persisted_message_identity() {
        let message_id = pawork_domain::MessageId::from("assistant-1");
        assert_eq!(
            broadcast_event(&envelope(AgentEvent::AssistantThinkingDelta {
                message_id: message_id.clone(),
                delta: "先核对输入".into(),
            })),
            Some(AppEvent::ThinkingDelta {
                run_id: RunId::from("run-1"),
                message_id,
                delta: "先核对输入".into(),
            })
        );
    }

    #[test]
    fn hosted_search_live_and_replay_keep_sources_and_terminal_status() {
        use pawork_domain::{Citation, ServerToolEvent};
        use pawork_protocol::projection::{project_event, TimelineEntryKind, TimelineProjection};
        for failed in [false, true] {
            let call = pawork_domain::ToolCallId::from("ws-1");
            let events = [
                ServerToolEvent::Started {
                    tool_call_id: call.clone(),
                    name: "web_search".into(),
                    arguments: None,
                },
                // Responses 引用通常在 search item 完成之后才到达。
                if failed {
                    ServerToolEvent::Failed {
                        tool_call_id: call.clone(),
                        message: Some("failed".into()),
                        code: None,
                    }
                } else {
                    ServerToolEvent::Completed {
                        tool_call_id: call.clone(),
                        summary: None,
                        artifacts: vec![],
                    }
                },
                ServerToolEvent::CitationAdded {
                    tool_call_id: call,
                    citation: Citation {
                        title: Some("Reference".into()),
                        url: Some("https://example.test/source".into()),
                        ..Citation::empty()
                    },
                },
            ];
            let mut live = TimelineProjection::default();
            let mut replay = TimelineProjection::default();
            for (i, event) in events.into_iter().enumerate() {
                let mut persisted = envelope(AgentEvent::ServerTool(event));
                persisted.sequence = EventSequence::new(i as u64 + 1);
                persisted.event_id = EventId::from(format!("search-{i}"));
                let payload = broadcast_event(&persisted).expect("search display event");
                let frame = serde_json::from_value(json!({
                    "api_version": {"major": 1, "minor": 17}, "instance_id": "test",
                    "event_id": persisted.event_id, "global_sequence": i + 1,
                    "stream": {"type": "session", "id": "sess-1"}, "stream_sequence": i + 1,
                    "timestamp": 1, "source": {"type": "core"}, "payload": payload,
                }))
                .unwrap();
                live.apply_event(&frame);
                let item = project_event(&persisted).expect("history item");
                replay.apply_item(&item);
                replay.apply_item(&item);
            }
            assert_eq!(live.entries.len(), 1);
            assert_eq!(replay.entries.len(), 1);
            assert_eq!(live.entries[0].kind, replay.entries[0].kind);
            assert!(
                matches!(&live.entries[0].kind, TimelineEntryKind::ToolCall { name, status, detail: Some(detail), .. }
                if name == "web_search" && status == if failed { "failed" } else { "succeeded" }
                && detail.contains("Reference\nhttps://example.test/source"))
            );
        }
    }

    #[test]
    fn degrade_diagnostic_uses_details_severity_and_message() {
        let event = broadcast_event(&envelope(AgentEvent::Diagnostic {
            code: "degrade.tasks_finish_failed".into(),
            details: json!({
                "severity": "error",
                "message": "persist failed",
                "kind": "tasks_finish_failed",
            }),
        }))
        .expect("mapped");
        assert_eq!(
            event,
            AppEvent::Diagnostic {
                level: DiagnosticLevel::Error,
                code: "degrade.tasks_finish_failed".into(),
                message: "persist failed".into(),
            }
        );
    }

    #[test]
    fn degrade_diagnostic_falls_back_when_keys_missing() {
        let details = json!({"task_id": "t1"});
        let event = broadcast_event(&envelope(AgentEvent::Diagnostic {
            code: "degrade.home_dir_fallback".into(),
            details: details.clone(),
        }))
        .expect("mapped");
        assert_eq!(
            event,
            AppEvent::Diagnostic {
                level: DiagnosticLevel::Info,
                code: "degrade.home_dir_fallback".into(),
                message: details.to_string(),
            }
        );
    }

    #[test]
    fn non_degrade_diagnostic_keeps_info_and_details_string() {
        let details = json!({"from": {"model": "a"}});
        let event = broadcast_event(&envelope(AgentEvent::Diagnostic {
            code: "model.switched".into(),
            details: details.clone(),
        }))
        .expect("mapped");
        assert_eq!(
            event,
            AppEvent::Diagnostic {
                level: DiagnosticLevel::Info,
                code: "model.switched".into(),
                message: json!({"from": {"model": "a"}, "source_run_id": "run-1"}).to_string(),
            }
        );
    }

    #[test]
    fn goal_diagnostic_keeps_actual_run_distinct_from_tracking_run() {
        let details = json!({"goal_id": "goal-1", "run_id": "actual-run"});
        let event = broadcast_event(&envelope(AgentEvent::Diagnostic {
            code: "goal.run_started".into(),
            details: details.clone(),
        }))
        .expect("mapped");
        let AppEvent::Diagnostic { message, .. } = event else {
            panic!("expected diagnostic");
        };
        let mapped: serde_json::Value = serde_json::from_str(&message).expect("JSON details");
        assert_eq!(mapped["goal_id"], "goal-1");
        assert_eq!(mapped["run_id"], "actual-run");
        assert_eq!(mapped["source_run_id"], "run-1");
    }

    #[test]
    fn existing_source_run_id_is_not_overwritten() {
        let event = broadcast_event(&envelope(AgentEvent::Diagnostic {
            code: "resources.injected".into(),
            details: json!({"source_run_id": "original", "layers": []}),
        }))
        .expect("mapped");
        let AppEvent::Diagnostic { message, .. } = event else {
            panic!("expected diagnostic");
        };
        let mapped: serde_json::Value = serde_json::from_str(&message).expect("JSON details");
        assert_eq!(mapped["source_run_id"], "original");
    }
}
