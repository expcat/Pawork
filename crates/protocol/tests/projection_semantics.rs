//! 投影 reducer 语义测试（R3 波 C，自 desktop projection.rs 随迁）。
//!
//! 覆盖：assistant 去重合并、分页去重与 committed 替换、live/分页交错、
//! resume 三态基线、run 态文案两端一致（CR08-08）。

use pawork_domain::{
    AgentEvent, AgentEventEnvelope, Citation, EventSequence, RunId, ServerToolEvent, ToolCallId,
};
use pawork_protocol::projection::{
    project_event, project_server_tool_event, TimelineEntry, TimelineEntryKind, TimelineProjection,
};
use pawork_protocol::{
    AppEventEnvelope, GlobalSequence, ResumeDisposition, TimelineItem, TimelineItemKind,
};

fn event(sequence: u64, payload: serde_json::Value) -> AppEventEnvelope {
    serde_json::from_value(serde_json::json!({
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
        serde_json::json!({ "type": "run_changed", "data": { "run_id": "r-1", "state": state } }),
    )
}

fn assistant_delta(sequence: u64, message_id: &str, delta: &str) -> AppEventEnvelope {
    event(
        sequence,
        serde_json::json!({
            "type": "assistant_delta",
            "data": { "run_id": "r-1", "message_id": message_id, "delta": delta }
        }),
    )
}

fn thinking_delta(sequence: u64, message_id: &str, delta: &str) -> AppEventEnvelope {
    event(
        sequence,
        serde_json::json!({
            "type": "thinking_delta",
            "data": { "run_id": "r-1", "message_id": message_id, "delta": delta }
        }),
    )
}

fn tool_started(sequence: u64, tool_call_id: &str, name: &str) -> AppEventEnvelope {
    event(
        sequence,
        serde_json::json!({
            "type": "tool_started",
            "data": { "run_id": "r-1", "tool_call_id": tool_call_id, "name": name }
        }),
    )
}

fn tool_output(sequence: u64, tool_call_id: &str, delta: &str) -> AppEventEnvelope {
    event(
        sequence,
        serde_json::json!({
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

fn tool_completed(sequence: u64, tool_call_id: &str, success: bool) -> AppEventEnvelope {
    event(
        sequence,
        serde_json::json!({
            "type": "tool_completed",
            "data": { "run_id": "r-1", "tool_call_id": tool_call_id, "success": success }
        }),
    )
}

/// 类型化历史条目（历史臂不再手工解构 JSON）。
fn history_item(sequence: u64, kind: TimelineItemKind) -> TimelineItem {
    TimelineItem {
        sequence,
        event_id: format!("hist-{sequence}"),
        kind,
        run_id: Some("r-1".into()),
        text: None,
        message_id: None,
        thinking_text: None,
        tool_name: None,
        status: None,
        detail: None,
        timestamp: "2000".into(),
    }
}

fn item_with(
    mut item: TimelineItem,
    text: Option<&str>,
    tool_name: Option<&str>,
    status: Option<&str>,
    detail: Option<&str>,
) -> TimelineItem {
    item.text = text.map(str::to_string);
    item.tool_name = tool_name.map(str::to_string);
    item.status = status.map(str::to_string);
    item.detail = detail.map(str::to_string);
    item
}

fn assistant_texts(projection: &TimelineProjection) -> Vec<&str> {
    projection
        .entries
        .iter()
        .filter_map(|entry| match &entry.kind {
            TimelineEntryKind::AssistantMessage { text } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

#[test]
fn assistant_deltas_merge_until_message_or_run_changes() {
    let mut projection = TimelineProjection::default();

    assert!(projection.apply_event(&assistant_delta(1, "m-1", "a")));
    assert!(projection.apply_event(&assistant_delta(2, "m-1", "b")));
    assert!(projection.apply_event(&assistant_delta(3, "m-2", "c")));
    assert_eq!(projection.entries.len(), 2);
    assert_eq!(assistant_texts(&projection), vec!["ab", "c"]);
}

#[test]
fn timeline_items_dedup_by_sequence_and_merge_committed_text() {
    let mut projection = TimelineProjection::default();

    let first = vec![
        item_with(
            history_item(1, TimelineItemKind::UserMessage),
            Some("hi"),
            None,
            None,
            None,
        ),
        item_with(
            history_item(2, TimelineItemKind::AssistantDelta),
            Some("He"),
            None,
            None,
            None,
        ),
        item_with(
            history_item(3, TimelineItemKind::AssistantDelta),
            Some("llo"),
            None,
            None,
            None,
        ),
        item_with(
            history_item(4, TimelineItemKind::AssistantMessage),
            Some("Hello"),
            None,
            None,
            None,
        ),
    ];
    for item in &first {
        projection.apply_item(item);
    }
    // 重放同页：sequence 去重，条目数不变。
    for item in &first {
        projection.apply_item(item);
    }
    assert_eq!(projection.entries.len(), 2);
    assert!(matches!(
        &projection.entries[1].kind,
        TimelineEntryKind::AssistantMessage { text } if text == "Hello"
    ));
    // committed 替换后条目携带 committed 的 sequence。
    assert_eq!(projection.entries[1].sequence, 4);

    let second = vec![
        item_with(
            history_item(3, TimelineItemKind::AssistantDelta),
            Some("llo"),
            None,
            None,
            None,
        ),
        item_with(
            history_item(5, TimelineItemKind::ToolStarted),
            None,
            Some("fs_read"),
            Some("running"),
            None,
        ),
        item_with(
            history_item(6, TimelineItemKind::ToolOutput),
            Some("42 bytes"),
            None,
            None,
            None,
        ),
        item_with(
            history_item(7, TimelineItemKind::ToolCompleted),
            None,
            Some("fs_read"),
            Some("succeeded"),
            None,
        ),
    ];
    for item in &second {
        projection.apply_item(item);
    }
    assert_eq!(projection.entries.len(), 3);
    assert!(matches!(
        &projection.entries[2].kind,
        TimelineEntryKind::ToolCall { name, status, detail, .. }
            if name == "fs_read" && status == "succeeded" && detail.as_deref() == Some("42 bytes")
    ));

    // 页数据之外先到的 live 事件重放（同 sequence）不再重复。
    assert!(!projection.apply_event(&assistant_delta(2, "m-1", "He")));
}

#[test]
fn historical_assistant_rounds_in_same_run_remain_distinct() {
    let mut projection = TimelineProjection::default();
    let items = [
        item_with(
            history_item(1, TimelineItemKind::AssistantDelta),
            Some("first "),
            None,
            None,
            None,
        ),
        item_with(
            history_item(2, TimelineItemKind::AssistantMessage),
            Some("first answer"),
            None,
            None,
            None,
        ),
        item_with(
            history_item(3, TimelineItemKind::AssistantDelta),
            Some("second "),
            None,
            None,
            None,
        ),
        item_with(
            history_item(4, TimelineItemKind::AssistantMessage),
            Some("second answer"),
            None,
            None,
            None,
        ),
    ];
    for item in &items {
        projection.apply_item(item);
    }

    assert_eq!(
        assistant_texts(&projection),
        vec!["first answer", "second answer"]
    );
    assert_eq!(
        projection
            .entries
            .iter()
            .map(|entry| entry.sequence)
            .collect::<Vec<_>>(),
        vec![2, 4]
    );
}

#[test]
fn historical_committed_replacement_preserves_sequence_order() {
    let mut projection = TimelineProjection::default();
    projection.apply_item(&item_with(
        history_item(5, TimelineItemKind::AssistantDelta),
        Some("draft"),
        None,
        None,
        None,
    ));
    projection.apply_item(&item_with(
        history_item(7, TimelineItemKind::ToolStarted),
        None,
        Some("fs_read"),
        Some("running"),
        None,
    ));
    projection.apply_item(&item_with(
        history_item(8, TimelineItemKind::AssistantMessage),
        Some("committed"),
        None,
        None,
        None,
    ));

    assert_eq!(
        projection
            .entries
            .iter()
            .map(|entry| entry.sequence)
            .collect::<Vec<_>>(),
        vec![7, 8]
    );
    assert_eq!(assistant_texts(&projection), vec!["committed"]);
}

#[test]
fn historical_committed_reconciles_live_anchor_and_absorbs_late_delta() {
    let mut projection = TimelineProjection::default();

    assert!(projection.apply_event(&assistant_delta(2, "m-1", "draft")));
    projection.apply_item(&item_with(
        history_item(4, TimelineItemKind::AssistantMessage),
        Some("committed"),
        None,
        None,
        None,
    ));

    assert_eq!(assistant_texts(&projection), vec!["committed"]);
    assert_eq!(projection.entries[0].sequence, 4);
    // committed 已是权威全文；后到、但 sequence 更早的同 message delta 不得
    // 再次追加，也不得新开重复 assistant 条目。
    assert!(!projection.apply_event(&assistant_delta(3, "m-1", " late")));
    assert_eq!(assistant_texts(&projection), vec!["committed"]);

    // 新 message 仍能开启下一轮 assistant 输出。
    assert!(projection.apply_event(&assistant_delta(5, "m-2", "next")));
    assert_eq!(assistant_texts(&projection), vec!["committed", "next"]);
}

#[test]
fn older_historical_committed_does_not_clear_newer_live_anchor() {
    let mut projection = TimelineProjection::default();

    assert!(projection.apply_event(&assistant_delta(10, "m-new", "new")));
    projection.apply_item(&item_with(
        history_item(4, TimelineItemKind::AssistantMessage),
        Some("old"),
        None,
        None,
        None,
    ));
    assert!(projection.apply_event(&assistant_delta(11, "m-new", " answer")));

    assert_eq!(assistant_texts(&projection), vec!["old", "new answer"]);
    assert_eq!(
        projection
            .entries
            .iter()
            .map(|entry| entry.sequence)
            .collect::<Vec<_>>(),
        vec![4, 10]
    );
}

#[test]
fn concurrent_historical_tools_keep_outputs_by_tool_call_id() {
    let mut projection = TimelineProjection::default();
    let call_a = r#"{"_pawork_tool_call_id":"call-a"}"#;
    let call_b = r#"{"_pawork_tool_call_id":"call-b"}"#;
    let items = [
        item_with(
            history_item(1, TimelineItemKind::ToolStarted),
            None,
            Some("fs_read"),
            Some("running"),
            Some(call_a),
        ),
        item_with(
            history_item(2, TimelineItemKind::ToolStarted),
            None,
            Some("shell"),
            Some("running"),
            Some(call_b),
        ),
        item_with(
            history_item(3, TimelineItemKind::ToolOutput),
            Some("output-a"),
            None,
            None,
            Some(call_a),
        ),
        item_with(
            history_item(4, TimelineItemKind::ToolOutput),
            Some("output-b"),
            None,
            None,
            Some(call_b),
        ),
        item_with(
            history_item(5, TimelineItemKind::ToolCompleted),
            None,
            Some("fs_read"),
            Some("succeeded"),
            Some(call_a),
        ),
        item_with(
            history_item(6, TimelineItemKind::ToolCompleted),
            None,
            Some("shell"),
            Some("failed"),
            Some(call_b),
        ),
    ];
    for item in &items {
        projection.apply_item(item);
    }

    let tools = projection
        .entries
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
        .collect::<Vec<_>>();
    assert_eq!(
        tools,
        vec![
            ("fs_read", "succeeded", Some("output-a")),
            ("shell", "failed", Some("output-b")),
        ]
    );
}

#[test]
fn duplicate_live_start_enriches_legacy_history_tool_anchor() {
    let mut projection = TimelineProjection::default();
    projection.apply_item(&item_with(
        history_item(10, TimelineItemKind::ToolStarted),
        None,
        Some("fs_read"),
        Some("running"),
        None,
    ));

    let output = tool_output(11, "call-1", "42 bytes");
    assert!(!projection.apply_event(&output));
    assert!(projection.apply_event(&tool_started(10, "call-1", "fs_read")));
    assert!(!projection.apply_event(&output));
    assert!(projection.apply_event(&tool_completed(12, "call-1", true)));

    assert_eq!(projection.entries.len(), 1);
    assert!(matches!(
        &projection.entries[0].kind,
        TimelineEntryKind::ToolCall { name, status, detail, .. }
            if name == "fs_read"
                && status == "succeeded"
                && detail.as_deref() == Some("42 bytes")
    ));
}

#[test]
fn duplicate_live_tool_output_is_not_appended_twice() {
    let mut projection = TimelineProjection::default();
    assert!(projection.apply_event(&tool_started(1, "call-1", "fs_read")));
    let output = tool_output(2, "call-1", "chunk");
    assert!(projection.apply_event(&output));
    assert!(!projection.apply_event(&output));

    assert!(matches!(
        &projection.entries[0].kind,
        TimelineEntryKind::ToolCall { detail, .. }
            if detail.as_deref() == Some("chunk")
    ));
}

#[test]
fn history_recovers_live_tool_output_dispatched_before_its_start() {
    let mut projection = TimelineProjection::default();
    let output = tool_output(11, "call-1", "chunk");
    assert!(!projection.apply_event(&output));

    let call = Some(r#"{"_pawork_tool_call_id":"call-1"}"#);
    let start = item_with(
        history_item(10, TimelineItemKind::ToolStarted),
        None,
        Some("fs_read"),
        None,
        call,
    );
    let history_output = item_with(
        history_item(11, TimelineItemKind::ToolOutput),
        Some("chunk"),
        None,
        None,
        call,
    );
    projection.apply_item(&history_output);
    assert!(projection.entries.is_empty());
    projection.apply_item(&start);
    assert!(matches!(
        &projection.entries[0].kind,
        TimelineEntryKind::ToolCall { detail, .. }
            if detail.as_deref() == Some("chunk")
    ));
    let entries = projection.entries.clone();
    projection.apply_item(&history_output);
    assert!(!projection.apply_event(&output));
    assert_eq!(projection.entries, entries);
}

#[test]
fn history_backfills_older_tool_output_in_sequence_order() {
    let start = tool_started(10, "call-1", "fs_read");
    let older = tool_output(11, "call-1", "A");
    let newer = tool_output(12, "call-1", "B");
    let mut live = TimelineProjection::default();
    for event in [&start, &older, &newer] {
        assert!(live.apply_event(event));
    }

    let mut mixed = TimelineProjection::default();
    assert!(mixed.apply_event(&start));
    assert!(mixed.apply_event(&newer));
    let history_older = item_with(
        history_item(11, TimelineItemKind::ToolOutput),
        Some("A"),
        None,
        None,
        Some(r#"{"_pawork_tool_call_id":"call-1"}"#),
    );
    mixed.apply_item(&history_older);
    assert!(!mixed.apply_event(&older));

    assert!(matches!(
        &live.entries[0].kind,
        TimelineEntryKind::ToolCall { detail, .. } if detail.as_deref() == Some("AB")
    ));
    assert_eq!(mixed.entries, live.entries);
}

#[test]
fn history_backfills_older_citation_after_status_only_completion() {
    let run = RunId::from("r-1");
    let call = ToolCallId::from("search-1");
    let citation = |title: &str| ServerToolEvent::CitationAdded {
        tool_call_id: call.clone(),
        citation: Citation {
            title: Some(title.into()),
            ..Citation::empty()
        },
    };
    let events = [
        ServerToolEvent::Started {
            tool_call_id: call.clone(),
            name: "web_search".into(),
            arguments: None,
        },
        citation("A"),
        citation("B"),
        ServerToolEvent::Completed {
            tool_call_id: call,
            summary: None,
            artifacts: vec![],
        },
    ];
    let mut live = TimelineProjection::default();
    let mut mixed = TimelineProjection::default();
    let mut before_start = TimelineProjection::default();
    let mut frames = Vec::new();
    let mut page = Vec::new();
    for (sequence, server_event) in (1..).zip(events) {
        let payload = project_server_tool_event(&run, &server_event).unwrap();
        let wire = event(sequence, serde_json::to_value(payload).unwrap());
        let stored = AgentEventEnvelope::new(
            wire.event_id.clone(),
            "s-1".into(),
            run.clone(),
            EventSequence::new(sequence),
            wire.timestamp,
            AgentEvent::ServerTool(server_event),
        );
        assert!(live.apply_event(&wire));
        if sequence != 2 {
            assert!(mixed.apply_event(&wire));
        }
        match sequence {
            3 => assert!(!before_start.apply_event(&wire)),
            4 => assert!(before_start.apply_event(&wire)),
            _ => {}
        }
        frames.push(wire);
        page.push(project_event(&stored).unwrap());
    }
    for item in &page {
        mixed.apply_item(item);
    }

    assert_eq!(mixed.entries, live.entries);
    assert!(matches!(
        &mixed.entries[0].kind,
        TimelineEntryKind::ToolCall { status, detail, .. }
            if status == "succeeded" && detail.as_deref() == Some("A\nB\n")
    ));

    // B and the completion arrived live. The page supplies the start and A.
    for item in &page[..2] {
        before_start.apply_item(item);
    }
    assert_eq!(before_start.entries, live.entries);

    // B and the completion can also arrive in a page before the live start.
    let mut history_first = TimelineProjection::default();
    for item in &page[2..] {
        history_first.apply_item(item);
    }
    for frame in &frames[..2] {
        assert!(history_first.apply_event(frame));
    }
    assert_eq!(history_first.entries, live.entries);

    let mut legacy_start = page[0].clone();
    legacy_start.detail = None;
    let mut legacy_a = page[1].clone();
    legacy_a.detail = None;
    for apply_legacy_a in [false, true] {
        let mut legacy = TimelineProjection::default();
        legacy.apply_item(&legacy_start);
        if apply_legacy_a {
            legacy.apply_item(&legacy_a);
        }
        assert!(!legacy.apply_event(&frames[2]));
        assert!(legacy.apply_event(&frames[3]));

        let mut paged = legacy.clone();
        paged.apply_item(&page[0]);
        paged.apply_item(&page[1]);
        assert_eq!(paged.entries, live.entries);

        let merged = legacy.apply_event(&frames[0]);
        legacy.apply_item(&page[1]);
        assert_eq!(legacy.entries, live.entries);
        assert!(merged);
    }
}

#[test]
fn history_completion_keeps_newer_tool_output_already_visible() {
    let call = Some(r#"{"_pawork_tool_call_id":"call-1"}"#);
    let streamed = tool_output(11, "call-1", "streamed");
    let after = tool_output(13, "call-1", "引用");
    let result = item_with(
        history_item(12, TimelineItemKind::ToolCompleted),
        Some(""),
        Some("fs_read"),
        Some("succeeded"),
        call,
    );

    let start = tool_started(9, "call-1", "fs_read");
    let mut ordered = TimelineProjection::default();
    ordered.apply_event(&start);
    let mut mixed = ordered.clone();
    ordered.apply_event(&tool_output(10, "call-1", "older"));
    ordered.apply_event(&streamed);
    ordered.apply_item(&result);
    assert!(matches!(
        &ordered.entries[0].kind,
        TimelineEntryKind::ToolCall { detail, .. } if detail.as_deref() == Some("")
    ));
    ordered.apply_event(&after);

    mixed.apply_event(&streamed);
    mixed.apply_event(&tool_completed(12, "call-1", true));
    mixed.apply_event(&after);
    mixed.apply_item(&result);
    mixed.apply_item(&item_with(
        history_item(10, TimelineItemKind::ToolOutput),
        Some("older"),
        None,
        None,
        call,
    ));
    assert_eq!(mixed.entries, ordered.entries);
    assert!(matches!(
        &mixed.entries[0].kind,
        TimelineEntryKind::ToolCall { detail, .. } if detail.as_deref() == Some("引用")
    ));

    // The history completion can also create the first tool entry.
    let mut completion_first = TimelineProjection::default();
    assert!(!completion_first.apply_event(&streamed));
    assert!(!completion_first.apply_event(&after));
    completion_first.apply_item(&result);
    let mut history_start = history_item(9, TimelineItemKind::ToolStarted);
    history_start.event_id = start.event_id.to_string();
    history_start.timestamp = start.timestamp.as_unix_millis().to_string();
    completion_first.apply_item(&item_with(history_start, None, Some("fs_read"), None, call));
    assert_eq!(completion_first.entries, ordered.entries);
}

#[test]
fn live_tool_survives_earlier_page_insert_without_duplicate() {
    let mut projection = TimelineProjection::default();

    assert!(projection.apply_event(&tool_started(10, "call-1", "fs_read")));
    assert_eq!(projection.entries.len(), 1);
    assert!(matches!(
        &projection.entries[0].kind,
        TimelineEntryKind::ToolCall { name, status, .. }
            if name == "fs_read" && status == "running"
    ));

    projection.apply_item(&item_with(
        history_item(5, TimelineItemKind::UserMessage),
        Some("hi"),
        None,
        None,
        None,
    ));
    assert_eq!(projection.entries.len(), 2);
    assert!(matches!(
        &projection.entries[0].kind,
        TimelineEntryKind::UserMessage { text } if text == "hi"
    ));

    assert!(projection.apply_event(&tool_completed(11, "call-1", true)));
    let tools: Vec<(&str, &str)> = projection
        .entries
        .iter()
        .filter_map(|entry| match &entry.kind {
            TimelineEntryKind::ToolCall { name, status, .. } => {
                Some((name.as_str(), status.as_str()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(tools, vec![("fs_read", "succeeded")]);
}

#[test]
fn live_assistant_survives_earlier_page_insert_without_split() {
    let mut projection = TimelineProjection::default();

    assert!(projection.apply_event(&assistant_delta(10, "m-1", "Hello")));
    projection.apply_item(&item_with(
        history_item(5, TimelineItemKind::UserMessage),
        Some("hi"),
        None,
        None,
        None,
    ));
    assert!(projection.apply_event(&assistant_delta(11, "m-1", " world")));

    assert_eq!(assistant_texts(&projection), vec!["Hello world"]);
    assert!(matches!(
        &projection.entries[0].kind,
        TimelineEntryKind::UserMessage { text } if text == "hi"
    ));
}

#[test]
fn replay_continues_timeline_without_replacing_baseline() {
    let mut projection = TimelineProjection::default();
    assert!(projection.apply_event(&assistant_delta(2, "m-1", "Hello")));
    assert_eq!(projection.entries.len(), 1);

    projection.apply_resume_disposition(&ResumeDisposition::Replay {
        from_sequence: GlobalSequence(3),
        through_sequence: GlobalSequence(4),
    });
    assert!(projection.apply_event(&assistant_delta(3, "m-1", " ")));
    assert!(projection.apply_event(&assistant_delta(4, "m-1", "world")));
    assert_eq!(projection.entries.len(), 1);
    assert_eq!(assistant_texts(&projection), vec!["Hello world"]);
    // 同 sequence 再来一遍不得双份。
    assert!(!projection.apply_event(&assistant_delta(3, "m-1", " ")));
}

#[test]
fn snapshot_required_discards_stale_baseline() {
    let mut projection = TimelineProjection::default();
    assert!(projection.apply_event(&assistant_delta(1, "m-1", "stale")));
    assert!(!projection.apply_event(&tool_output(3, "call-1", "stale")));
    assert_eq!(projection.entries.len(), 1);

    projection.apply_resume_disposition(&ResumeDisposition::SnapshotRequired {
        earliest_available_sequence: GlobalSequence(8),
    });
    assert_eq!(projection.entries.len(), 0);
    // 基线清空后同 sequence 重建不误判重复。
    assert!(projection.apply_event(&assistant_delta(1, "m-1", "fresh")));
    assert!(projection.apply_event(&tool_started(2, "call-1", "fs_read")));
    assert!(matches!(
        &projection.entries[1].kind,
        TimelineEntryKind::ToolCall { detail: None, .. }
    ));
}

#[test]
fn up_to_date_keeps_baseline() {
    let mut projection = TimelineProjection::default();
    assert!(projection.apply_event(&assistant_delta(1, "m-1", "keep")));
    projection.apply_resume_disposition(&ResumeDisposition::UpToDate {
        current_sequence: GlobalSequence(1),
    });
    assert_eq!(projection.entries.len(), 1);
    assert_eq!(assistant_texts(&projection), vec!["keep"]);
}

#[test]
fn run_state_labels_agree_between_live_and_history_arms() {
    // CR08-08 根治点：同一 run 生命周期 live 与历史臂文案一致。
    for (state, kind, label) in [
        ("created", TimelineItemKind::RunStarted, "run started"),
        ("completed", TimelineItemKind::RunCompleted, "run completed"),
        ("cancelled", TimelineItemKind::RunCancelled, "run cancelled"),
        ("failed", TimelineItemKind::RunFailed, "run failed"),
    ] {
        let mut live = TimelineProjection::default();
        assert!(live.apply_event(&run_changed(1, state)));
        let mut history = TimelineProjection::default();
        history.apply_item(&history_item(1, kind));
        let live_label = match &live.entries[0].kind {
            TimelineEntryKind::RunState(text) => text.clone(),
            other => panic!("live arm should render run state, got {other:?}"),
        };
        let history_label = match &history.entries[0].kind {
            TimelineEntryKind::RunState(text) => text.clone(),
            other => panic!("history arm should render run state, got {other:?}"),
        };
        assert_eq!(live_label, history_label);
        assert_eq!(live_label, label);
    }
}

#[test]
fn run_terminal_entries_mark_typed_fork_boundary() {
    // R6/ADR-040 D5：fork 只许切在 run 终止边界。历史臂仅
    // RunCompleted/RunCancelled/RunFailed 标记；RunStarted / message 不是。
    let mut history = TimelineProjection::default();
    let kinds = [
        TimelineItemKind::RunStarted,
        TimelineItemKind::RunCompleted,
        TimelineItemKind::RunCancelled,
        TimelineItemKind::RunFailed,
        TimelineItemKind::UserMessage,
    ];
    for (index, kind) in kinds.into_iter().enumerate() {
        history.apply_item(&item_with(
            history_item(index as u64 + 1, kind),
            Some("hi"),
            None,
            None,
            None,
        ));
    }
    let boundaries: Vec<bool> = history
        .entries
        .iter()
        .map(|entry| entry.is_fork_boundary())
        .collect();
    assert_eq!(boundaries, vec![false, true, true, true, false]);
    // 标记不改变渲染文案（golden / 两臂对拍保持不变）。
    assert!(matches!(
        &history.entries[1].kind,
        TimelineEntryKind::RunState(text) if text == "run completed"
    ));

    // live 臂：仅 RunState::{Completed,Cancelled,Failed} 是边界；
    // Created / StreamingResponse / Interrupted 不是。
    let mut live = TimelineProjection::default();
    let states = [
        "created",
        "streaming_response",
        "interrupted",
        "completed",
        "cancelled",
        "failed",
    ];
    for (index, state) in states.into_iter().enumerate() {
        assert!(live.apply_event(&run_changed(index as u64 + 1, state)));
    }
    let boundaries: Vec<bool> = live
        .entries
        .iter()
        .map(|entry| entry.is_fork_boundary())
        .collect();
    assert_eq!(boundaries, vec![false, false, false, true, true, true]);

    // message / tool 条目同样不可 fork。
    let mut misc = TimelineProjection::default();
    assert!(misc.apply_event(&assistant_delta(1, "m-1", "draft")));
    assert!(misc.apply_event(&tool_started(2, "call-1", "fs_read")));
    assert!(misc.entries.iter().all(|entry| !entry.is_fork_boundary()));
}

#[test]
fn fifty_thousand_timeline_entries_iter_without_clone() {
    let mut projection = TimelineProjection::default();
    projection.entries.reserve(50_000);
    for sequence in 0..50_000u64 {
        projection
            .entries
            .push(pawork_protocol::projection::TimelineEntry {
                sequence,
                event_id: format!("e{sequence}"),
                kind: TimelineEntryKind::RunState("x".into()),
                fork_boundary: None,
                timestamp: "1".into(),
                run_id: None,
            });
    }
    let started = std::time::Instant::now();
    let count = projection
        .entries
        .iter()
        .map(|entry| entry.sequence)
        .count();
    let elapsed = started.elapsed();
    assert_eq!(count, 50_000);
    assert!(
        elapsed.as_millis() < 100,
        "borrowed timeline iter should stay cheap, took {elapsed:?}"
    );
}

const STREAM_PARTS: [&str; 6] = ["你", "好", "，\n", "世界", "。", "\n结束"];

fn project_ordered_parts(order: &[u64], thinking: bool) -> TimelineProjection {
    let mut projection = TimelineProjection::default();
    for &sequence in order {
        let delta = STREAM_PARTS[(sequence - 1) as usize];
        let applied = if thinking {
            projection.apply_event(&thinking_delta(sequence, "m-1", delta))
        } else {
            projection.apply_event(&assistant_delta(sequence, "m-1", delta))
        };
        assert!(applied, "sequence {sequence} thinking={thinking}");
    }
    projection
}

#[test]
fn ordered_deltas_match_reordered_deltas() {
    let expected: String = STREAM_PARTS.concat();
    for thinking in [false, true] {
        let ordered = project_ordered_parts(&[1, 2, 3, 4, 5, 6], thinking);
        // 倒序时每一片都不大于当前最大序号，只能整段重拼。
        let reversed = project_ordered_parts(&[6, 5, 4, 3, 2, 1], thinking);
        assert_eq!(ordered.entries, reversed.entries, "thinking={thinking}");
        assert_eq!(ordered.entries.len(), 1);
        assert_eq!(ordered.entries[0].sequence, 1);
        assert_eq!(ordered.entries[0].run_id.as_deref(), Some("r-1"));
        assert_eq!(
            ordered.entries[0].event_id,
            if thinking {
                "thinking:r-1:m-1"
            } else {
                "app-1"
            }
        );
        let text = match &ordered.entries[0].kind {
            TimelineEntryKind::AssistantMessage { text } | TimelineEntryKind::Thinking { text } => {
                text.as_str()
            }
            other => panic!("stream row, got {other:?}"),
        };
        assert_eq!(text, expected);

        // 递增追加之后再补中间缺片，正文仍按序号拼回，说明分片没有丢。
        let mut late = project_ordered_parts(&[1, 2, 4, 5, 6], thinking);
        let applied = if thinking {
            late.apply_event(&thinking_delta(3, "m-1", STREAM_PARTS[2]))
        } else {
            late.apply_event(&assistant_delta(3, "m-1", STREAM_PARTS[2]))
        };
        assert!(applied);
        assert_eq!(
            late.entries, ordered.entries,
            "late middle thinking={thinking}"
        );
    }
}

#[test]
fn sequential_live_deltas_are_replaced_by_committed_text() {
    let mut projection = TimelineProjection::default();
    assert!(projection.apply_event(&thinking_delta(1, "m-1", "思")));
    assert!(projection.apply_event(&thinking_delta(2, "m-1", "考")));
    assert!(projection.apply_event(&assistant_delta(3, "m-1", "你")));
    assert!(projection.apply_event(&assistant_delta(4, "m-1", "好")));

    let mut committed = item_with(
        history_item(8, TimelineItemKind::AssistantMessage),
        Some("正文"),
        None,
        None,
        None,
    );
    committed.message_id = Some("m-1".into());
    committed.thinking_text = Some("思考全文".into());
    projection.apply_item(&committed);

    assert_eq!(projection.entries.len(), 2);
    assert_eq!(projection.entries[0].sequence, 1);
    assert_eq!(projection.entries[0].event_id, "thinking:r-1:m-1");
    assert_eq!(projection.entries[0].run_id.as_deref(), Some("r-1"));
    assert!(matches!(
        &projection.entries[0].kind,
        TimelineEntryKind::Thinking { text } if text == "思考全文"
    ));
    assert_eq!(projection.entries[1].sequence, 8);
    assert_eq!(projection.entries[1].event_id, "hist-8");
    assert_eq!(projection.entries[1].run_id.as_deref(), Some("r-1"));
    assert!(matches!(
        &projection.entries[1].kind,
        TimelineEntryKind::AssistantMessage { text } if text == "正文"
    ));

    assert!(!projection.apply_event(&thinking_delta(9, "m-1", "再")));
    assert!(!projection.apply_event(&assistant_delta(10, "m-1", "再")));
    assert_eq!(projection.entries.len(), 2);
    assert!(matches!(
        &projection.entries[0].kind,
        TimelineEntryKind::Thinking { text } if text == "思考全文"
    ));
    assert!(matches!(
        &projection.entries[1].kind,
        TimelineEntryKind::AssistantMessage { text } if text == "正文"
    ));
}

#[test]
fn sequential_deltas_keep_place_among_other_runs_and_messages() {
    let mut projection = TimelineProjection::default();
    assert!(projection.apply_event(&assistant_delta(10, "m-1", "Hello")));
    // 与 Desktop 乐观回显相同：借用当前最后一条的 sequence，追加在流式行之后。
    let sequence = projection.entries.last().unwrap().sequence;
    projection.entries.push(TimelineEntry {
        sequence,
        event_id: "local-echo-r-2".into(),
        kind: TimelineEntryKind::UserMessage {
            text: "echo".into(),
        },
        fork_boundary: None,
        timestamp: "5000".into(),
        run_id: Some("r-2".into()),
    });
    projection.apply_item(&item_with(
        history_item(5, TimelineItemKind::UserMessage),
        Some("hi"),
        None,
        None,
        None,
    ));
    assert!(projection.apply_event(&assistant_delta(12, "m-1", " ")));
    let mut other_run = item_with(
        history_item(11, TimelineItemKind::RunStarted),
        None,
        None,
        None,
        None,
    );
    other_run.run_id = Some("r-2".into());
    projection.apply_item(&other_run);
    assert!(projection.apply_event(&assistant_delta(13, "m-2", "other")));
    assert!(projection.apply_event(&assistant_delta(14, "m-1", "world")));

    let rows: Vec<_> = projection
        .entries
        .iter()
        .map(|entry| {
            let text = match &entry.kind {
                TimelineEntryKind::UserMessage { text }
                | TimelineEntryKind::AssistantMessage { text }
                | TimelineEntryKind::Thinking { text } => text.as_str(),
                TimelineEntryKind::RunState(text) => text.as_str(),
                _ => "",
            };
            (
                entry.sequence,
                entry.event_id.as_str(),
                entry.run_id.as_deref(),
                text,
            )
        })
        .collect();
    assert_eq!(
        rows,
        vec![
            (5, "hist-5", Some("r-1"), "hi"),
            (10, "app-10", Some("r-1"), "Hello world"),
            (10, "local-echo-r-2", Some("r-2"), "echo"),
            (11, "hist-11", Some("r-2"), "run started"),
            (13, "app-13", Some("r-1"), "other"),
        ]
    );

    let mut thinking = TimelineProjection::default();
    assert!(thinking.apply_event(&thinking_delta(20, "m-9", "思")));
    assert!(thinking.apply_event(&tool_started(21, "call-9", "fs_read")));
    assert!(thinking.apply_event(&thinking_delta(22, "m-9", "考")));
    assert_eq!(thinking.entries[0].sequence, 20);
    assert_eq!(thinking.entries[0].event_id, "thinking:r-1:m-9");
    assert!(matches!(
        &thinking.entries[0].kind,
        TimelineEntryKind::Thinking { text } if text == "思考"
    ));
    assert_eq!(thinking.entries[1].sequence, 21);
    assert!(matches!(
        &thinking.entries[1].kind,
        TimelineEntryKind::ToolCall { name, .. } if name == "fs_read"
    ));
}

#[test]
fn same_sort_key_ahead_of_stream_is_reinserted_before_that_row() {
    // 同排序键已经排在流式行前面时，下一次 delta 仍按插入规则把它挪到这组最前。
    let mut projection = TimelineProjection::default();
    assert!(projection.apply_event(&assistant_delta(10, "m-1", "A")));
    let sequence = projection.entries[0].sequence;
    projection.entries.insert(
        0,
        TimelineEntry {
            sequence,
            event_id: "same-key-before".into(),
            kind: TimelineEntryKind::UserMessage {
                text: "before".into(),
            },
            fork_boundary: None,
            timestamp: "1".into(),
            run_id: Some("r-9".into()),
        },
    );
    assert!(projection.apply_event(&assistant_delta(11, "m-1", "B")));
    assert_eq!(projection.entries.len(), 2);
    assert_eq!(projection.entries[0].event_id, "app-10");
    assert_eq!(projection.entries[0].sequence, sequence);
    assert_eq!(projection.entries[0].run_id.as_deref(), Some("r-1"));
    assert!(matches!(
        &projection.entries[0].kind,
        TimelineEntryKind::AssistantMessage { text } if text == "AB"
    ));
    assert_eq!(projection.entries[1].event_id, "same-key-before");
    assert!(matches!(
        &projection.entries[1].kind,
        TimelineEntryKind::UserMessage { text } if text == "before"
    ));
}

#[test]
fn duplicate_stream_event_id_collapses_on_the_next_delta() {
    // 同 event_id 的额外行会在下一次 delta 被一起去掉，只留按序号拼回的一条。
    let mut projection = TimelineProjection::default();
    assert!(projection.apply_event(&assistant_delta(10, "m-1", "A")));
    let mut duplicate = projection.entries[0].clone();
    if let TimelineEntryKind::AssistantMessage { text } = &mut duplicate.kind {
        text.push_str("-dup");
    }
    projection.entries.push(duplicate);
    assert!(projection.apply_event(&assistant_delta(11, "m-1", "B")));
    assert_eq!(projection.entries.len(), 1);
    assert_eq!(projection.entries[0].event_id, "app-10");
    assert_eq!(projection.entries[0].sequence, 10);
    assert!(matches!(
        &projection.entries[0].kind,
        TimelineEntryKind::AssistantMessage { text } if text == "AB"
    ));
}
