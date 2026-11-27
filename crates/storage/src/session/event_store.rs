use pawork_domain::{
    canonical_hint_key, is_provider_hint_key, AgentEvent, AgentEventEnvelope, PrincipalId,
    SessionId, TenantId, Timestamp, ToolResult, WorkspaceId, MAX_HINT_VALUE_BYTES,
};
use rusqlite::{params, OptionalExtension};
use serde_json::Value;

use crate::session::{projection::apply_projection, SessionStore, SessionStoreError};

pub const DEFAULT_BRANCH_ID: &str = "main";
const REDACTED_SECRET: &str = "[REDACTED]";

/// P15-7 / R5-T6 安全边界：ReasoningItem 的 `opaque_metadata` /
/// `continuation_metadata` 在 Event Store 边界统一走
/// `provider_hints.<provider>.<key>` 命名空间规则（`pawork_domain::provider_hints`）。
/// 命名空间内键须经 Secret 键扫描、大小上限与已知形状校验后才可保留；
/// 命名空间外键（含嵌套 `data` 等任意载荷）按原形状脱敏；普通 `data` 键
/// （如 TranscriptItem 的 serde content 键）不做全局脱敏。旧拼写
/// （`responses.summary_entries`、`openai.responses.summary_entries`、
/// `anthropic_block_kind`）读路径映射为规范键，写路径永不产出。
const RESPONSES_SUMMARY_ENTRIES_SUFFIX: &str = ".responses.summary_entries";
const BLOCK_KIND_SUFFIX: &str = ".block_kind";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppendReceipt {
    pub event_id: String,
    pub sequence: u64,
    pub branch_id: String,
}

impl SessionStore {
    /// ADR-043（schema v13）：Session→Workspace 归属写穿（UPDATE sessions 的
    /// workspace_id 列）。弱引用：不校验 workspace 是否真实登记（跨 Host 不
    /// 保证存在），尚未登记的 canonical id 原样保留。会话不存在报
    /// [`SessionStoreError::SessionNotFound`]（fail-closed，不留半绑定）。
    pub async fn set_session_workspace(
        &self,
        session_id: &SessionId,
        workspace_id: &WorkspaceId,
    ) -> Result<(), SessionStoreError> {
        let session_id = session_id.to_string();
        let workspace_id = workspace_id.to_string();
        let lookup = session_id.clone();
        let updated = self
            .database()
            .call(move |connection| {
                connection.execute(
                    "UPDATE sessions SET workspace_id=?1 WHERE session_id=?2",
                    params![workspace_id, lookup],
                )
            })
            .await??;
        if updated == 0 {
            return Err(SessionStoreError::SessionNotFound(session_id));
        }
        Ok(())
    }

    pub async fn create_session(
        &self,
        session_id: &SessionId,
        title: impl Into<String>,
        created_at: Timestamp,
    ) -> Result<(), SessionStoreError> {
        // legacy 便捷入口（P18-2 前调用方 / 测试）：固定归属默认本地身份。
        // 生产路径必须使用 [`Self::create_session_with_identity`] 显式携带
        // 身份上下文，禁止无 tenant 归属地创建 session。
        self.create_session_with_identity(
            session_id,
            title,
            created_at,
            &TenantId::new("local/default"),
            &PrincipalId::new("local/user"),
        )
        .await
    }

    /// ADR-043：以默认本地身份原子创建 session、main 分支与 workspace 归属。
    pub async fn create_session_with_workspace(
        &self,
        session_id: &SessionId,
        title: impl Into<String>,
        created_at: Timestamp,
        workspace_id: &WorkspaceId,
    ) -> Result<(), SessionStoreError> {
        self.create_session_with_identity_and_workspace(
            session_id,
            title,
            created_at,
            &TenantId::new("local/default"),
            &PrincipalId::new("local/user"),
            Some(workspace_id),
        )
        .await
    }

    /// 以显式身份上下文创建 session（P18-2）：tenant/principal 必须非空，
    /// 缺失身份由调用方（身份解析层）fail-closed 保证，存储层不默认补全。
    pub async fn create_session_with_identity(
        &self,
        session_id: &SessionId,
        title: impl Into<String>,
        created_at: Timestamp,
        tenant_id: &TenantId,
        principal_id: &PrincipalId,
    ) -> Result<(), SessionStoreError> {
        self.create_session_with_identity_and_workspace(
            session_id,
            title,
            created_at,
            tenant_id,
            principal_id,
            None,
        )
        .await
    }

    async fn create_session_with_identity_and_workspace(
        &self,
        session_id: &SessionId,
        title: impl Into<String>,
        created_at: Timestamp,
        tenant_id: &TenantId,
        principal_id: &PrincipalId,
        workspace_id: Option<&WorkspaceId>,
    ) -> Result<(), SessionStoreError> {
        let session_id = session_id.to_string();
        let title = title.into();
        let tenant_id = tenant_id.to_string();
        let principal_id = principal_id.to_string();
        let workspace_id = workspace_id.map(ToString::to_string);
        if tenant_id.trim().is_empty() || principal_id.trim().is_empty() {
            return Err(SessionStoreError::ProjectionInvariant(
                "session identity tenant/principal must be non-blank".into(),
            ));
        }
        let timestamp = i64::try_from(created_at.as_unix_millis()).map_err(|_| {
            SessionStoreError::ProjectionInvariant("timestamp exceeds SQLite INTEGER".into())
        })?;
        self.database()
            .call(move |connection| -> Result<(), SessionStoreError> {
                let transaction = connection.transaction()?;
                transaction.execute(
                    "INSERT INTO sessions(session_id, title, created_at_ms, updated_at_ms, active_branch, tenant_id, principal_id, workspace_id) \
                     VALUES (?1, ?2, ?3, ?3, ?4, ?5, ?6, ?7)",
                    params![
                        session_id,
                        title,
                        timestamp,
                        DEFAULT_BRANCH_ID,
                        tenant_id,
                        principal_id,
                        workspace_id
                    ],
                )?;
                transaction.execute(
                    "INSERT INTO session_branches(branch_id, session_id, head_sequence) VALUES (?1, ?2, 0)",
                    params![DEFAULT_BRANCH_ID, session_id],
                )?;
                transaction.commit()?;
                Ok(())
            })
            .await??;
        Ok(())
    }

    /// 创建 branch；同一 `(session, branch_id, parent, fork point)` 的重复调用
    /// 视为幂等成功，便于 compaction 在事件追加前崩溃后安全重试。相同 id 但
    /// parent / fork point 不同仍返回 [`SessionStoreError::BranchAlreadyExists`]。
    pub async fn create_branch(
        &self,
        session_id: &SessionId,
        branch_id: impl Into<String>,
        parent_branch_id: Option<String>,
        forked_from_event_id: Option<String>,
    ) -> Result<(), SessionStoreError> {
        let session_id = session_id.to_string();
        let branch_id = branch_id.into();
        self.database()
            .call(move |connection| -> Result<(), SessionStoreError> {
                let session_exists: bool = connection.query_row(
                    "SELECT EXISTS(SELECT 1 FROM sessions WHERE session_id=?1)",
                    [&session_id],
                    |row| row.get(0),
                )?;
                if !session_exists {
                    return Err(SessionStoreError::SessionNotFound(session_id));
                }
                let existing: Option<(Option<String>, Option<String>)> = connection
                    .query_row(
                        "SELECT parent_branch_id, forked_from_event_id FROM session_branches \
                         WHERE session_id=?1 AND branch_id=?2",
                        params![session_id, branch_id],
                        |row| Ok((row.get(0)?, row.get(1)?)),
                    )
                    .optional()?;
                if let Some((existing_parent, existing_fork)) = existing {
                    if existing_parent == parent_branch_id
                        && existing_fork == forked_from_event_id
                    {
                        return Ok(());
                    }
                    return Err(SessionStoreError::BranchAlreadyExists {
                        session_id,
                        branch_id,
                    });
                }
                let head_sequence = if let Some(event_id) = forked_from_event_id.as_deref() {
                    connection
                        .query_row(
                            "SELECT sequence FROM session_events WHERE session_id=?1 AND event_id=?2",
                            params![session_id, event_id],
                            |row| row.get::<_, i64>(0),
                        )
                        .optional()?
                        .ok_or_else(|| SessionStoreError::ParentEventNotFound(event_id.into()))?
                } else {
                    0
                };
                connection.execute(
                    "INSERT INTO session_branches(branch_id, session_id, parent_branch_id, forked_from_event_id, head_sequence) VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![branch_id, session_id, parent_branch_id, forked_from_event_id, head_sequence],
                )?;
                Ok(())
            })
            .await??;
        Ok(())
    }

    /// 切换 session 的 active branch；后续 [`SessionStore::append_event`] 只允许写入该 branch。
    /// 数据层保留；本波 UX 不暴露。
    pub async fn switch_branch(
        &self,
        session_id: &SessionId,
        branch_id: impl Into<String>,
    ) -> Result<(), SessionStoreError> {
        let session_id = session_id.to_string();
        let branch_id = branch_id.into();
        self.database()
            .call(move |connection| -> Result<(), SessionStoreError> {
                let transaction = connection.transaction()?;
                let exists: bool = transaction.query_row(
                    "SELECT EXISTS(SELECT 1 FROM sessions WHERE session_id=?1)",
                    [&session_id],
                    |row| row.get(0),
                )?;
                if !exists {
                    return Err(SessionStoreError::SessionNotFound(session_id));
                }
                let branch_exists: bool = transaction.query_row(
                    "SELECT EXISTS(SELECT 1 FROM session_branches \
                     WHERE session_id=?1 AND branch_id=?2)",
                    params![session_id, branch_id.clone()],
                    |row| row.get(0),
                )?;
                if !branch_exists {
                    return Err(SessionStoreError::BranchNotFound {
                        session_id,
                        branch_id,
                    });
                }
                transaction.execute(
                    "UPDATE sessions SET active_branch=?1 WHERE session_id=?2",
                    params![branch_id, session_id],
                )?;
                transaction.commit()?;
                Ok(())
            })
            .await?
    }

    pub async fn append_event(
        &self,
        branch_id: impl Into<String>,
        event: AgentEventEnvelope,
    ) -> Result<AppendReceipt, SessionStoreError> {
        let branch_id = branch_id.into();
        // Event Store 是持久化安全边界：脱敏、事件序列化与 Projection 写入统一在
        // [`persist_event_in_transaction`] 内完成，保证事实表与 Projection 落盘同一份脱敏事件。
        let event_id = event.event_id.to_string();
        let session_id = event.session_id.to_string();
        let sequence = event.sequence.value();
        let parent_event_id = event.parent_event_id.as_ref().map(ToString::to_string);
        let receipt_branch = branch_id.clone();
        let receipt_event = event_id.clone();

        self.database()
            .call(move |connection| -> Result<(), SessionStoreError> {
                let transaction = connection.transaction()?;
                let branch_exists: bool = transaction
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM session_branches WHERE session_id=?1 AND branch_id=?2)",
                        params![session_id, branch_id],
                        |row| row.get(0),
                    )?;
                if !branch_exists {
                    return Err(SessionStoreError::BranchNotFound {
                        session_id,
                        branch_id,
                    });
                }
                // 只允许向 session 当前 active branch 追加事件，保护多分支并发写。
                let active_branch: String = transaction.query_row(
                    "SELECT active_branch FROM sessions WHERE session_id=?1",
                    [&session_id],
                    |row| row.get(0),
                )?;
                if active_branch != branch_id {
                    return Err(SessionStoreError::BranchNotActive {
                        session_id,
                        active_branch,
                        requested_branch: branch_id,
                    });
                }

                let previous: i64 = transaction.query_row(
                    "SELECT COALESCE(MAX(sequence), 0) FROM session_events WHERE session_id=?1",
                    [&session_id],
                    |row| row.get(0),
                )?;
                let expected = u64::try_from(previous)
                    .ok()
                    .and_then(|value| value.checked_add(1))
                    .ok_or(SessionStoreError::SequenceOverflow)?;
                if sequence != expected {
                    return Err(SessionStoreError::NonContiguousSequence {
                        expected,
                        actual: sequence,
                    });
                }
                if let Some(parent) = parent_event_id.as_deref() {
                    let exists: bool = transaction.query_row(
                        "SELECT EXISTS(SELECT 1 FROM session_events WHERE session_id=?1 AND event_id=?2)",
                        params![session_id, parent],
                        |row| row.get(0),
                    )?;
                    if !exists {
                        return Err(SessionStoreError::ParentEventNotFound(parent.into()));
                    }
                }
                persist_event_in_transaction(&transaction, &branch_id, &event)?;
                transaction.commit()?;
                Ok(())
            })
            .await??;

        Ok(AppendReceipt {
            event_id: receipt_event,
            sequence,
            branch_id: receipt_branch,
        })
    }

    /// 重放整个 session 的事件流，不区分 branch。
    ///
    /// 返回该 session 中 `sequence >= from_sequence` 的事件，按全局 sequence 升序。
    pub async fn replay_events(
        &self,
        session_id: &SessionId,
        from_sequence: u64,
        limit: usize,
    ) -> Result<Vec<AgentEventEnvelope>, SessionStoreError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let session_id = session_id.to_string();
        let from_sequence =
            i64::try_from(from_sequence).map_err(|_| SessionStoreError::SequenceOverflow)?;
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let json_rows = self.database().call(move |connection| -> rusqlite::Result<Vec<String>> {
            let mut statement = connection.prepare(
                "SELECT payload_json FROM session_events WHERE session_id=?1 AND sequence>=?2 ORDER BY sequence ASC LIMIT ?3",
            )?;
            let rows = statement
                .query_map(params![session_id, from_sequence, limit], |row| row.get(0))?
                .collect();
            rows
        }).await??;
        json_rows
            .into_iter()
            .map(|json| decode_persisted_event(&json).map_err(SessionStoreError::from))
            .collect()
    }

    /// 读取整个 session 的尾部事件，不区分 branch。
    ///
    /// 结果按全局 sequence 升序返回；`limit` 仅决定从 session 全局事件流尾部取多少条。
    pub async fn tail_events(
        &self,
        session_id: &SessionId,
        limit: usize,
    ) -> Result<Vec<AgentEventEnvelope>, SessionStoreError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let session_id = session_id.to_string();
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let mut json_rows = self.database().call(move |connection| -> rusqlite::Result<Vec<String>> {
            let mut statement = connection.prepare(
                "SELECT payload_json FROM session_events WHERE session_id=?1 ORDER BY sequence DESC LIMIT ?2",
            )?;
            let rows = statement
                .query_map(params![session_id, limit], |row| row.get(0))?
                .collect();
            rows
        }).await??;
        json_rows.reverse();
        json_rows
            .into_iter()
            .map(|json| decode_persisted_event(&json).map_err(SessionStoreError::from))
            .collect()
    }

    /// 按 branch 分页读取事件，避免大 session 全量加载。
    ///
    /// 返回 `branch_id` 上 `sequence >= from_sequence` 的事件，按 sequence 升序，
    /// 至多 `limit` 条；`limit == 0` 返回空。与 `replay_events`（整个 session、
    /// 不区分 branch）相对，本方法只返回目标 branch 追加的事件，**不能**当
    /// resume 源。祖先前缀 ∪ 本支追加请用 [`SessionStore::events_on_lineage`]。
    /// 不存在的 session / branch 同样返回空，需要严格校验时由调用方（如
    /// compaction 的 `NothingToCompact`）判定。
    pub async fn events_by_branch(
        &self,
        session_id: &SessionId,
        branch_id: impl Into<String>,
        from_sequence: u64,
        limit: usize,
    ) -> Result<Vec<AgentEventEnvelope>, SessionStoreError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let session_id = session_id.to_string();
        let branch_id = branch_id.into();
        let from_sequence =
            i64::try_from(from_sequence).map_err(|_| SessionStoreError::SequenceOverflow)?;
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let json_rows = self
            .database()
            .call(move |connection| -> rusqlite::Result<Vec<String>> {
                let mut statement = connection.prepare(
                    "SELECT payload_json FROM session_events \
                     WHERE session_id=?1 AND branch_id=?2 AND sequence>=?3 \
                     ORDER BY sequence ASC LIMIT ?4",
                )?;
                let rows = statement
                    .query_map(
                        params![session_id, branch_id, from_sequence, limit],
                        |row| row.get(0),
                    )?
                    .collect();
                rows
            })
            .await??;
        json_rows
            .into_iter()
            .map(|json| decode_persisted_event(&json).map_err(SessionStoreError::from))
            .collect()
    }
}

/// 在已开启的事务内写入单条事件：脱敏 → 事实表 `session_events` → Projection
/// → branch head_sequence → session updated_at_ms。
///
/// 调用方负责事务边界（`transaction.commit()`）与所有结构性前置校验（branch 存在、
/// active branch、sequence 连续、parent 存在）。脱敏在事务内进行，保证事实表与
/// Projection 落盘同一份脱敏事件。
pub(crate) fn persist_event_in_transaction(
    transaction: &rusqlite::Transaction<'_>,
    branch_id: &str,
    event: &AgentEventEnvelope,
) -> Result<(), SessionStoreError> {
    let event = redact_event_for_persistence(event)?;
    let event_id = event.event_id.to_string();
    let session_id = event.session_id.to_string();
    let run_id = event.run_id.to_string();
    let parent_event_id = event.parent_event_id.as_ref().map(ToString::to_string);
    let sequence = event.sequence.value();
    let sequence_i64 = i64::try_from(sequence).map_err(|_| SessionStoreError::SequenceOverflow)?;
    let schema_version = i64::from(event.schema_version);
    let timestamp = i64::try_from(event.timestamp.as_unix_millis()).map_err(|_| {
        SessionStoreError::ProjectionInvariant("timestamp exceeds SQLite INTEGER".into())
    })?;
    let event_type = event_type(&event.payload);
    let payload_json = serde_json::to_string(&event)?;
    transaction.execute(
        "INSERT INTO session_events(event_id, session_id, branch_id, run_id, parent_event_id, sequence, event_type, schema_version, timestamp_ms, payload_json) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![event_id, session_id, branch_id, run_id, parent_event_id, sequence_i64, event_type, schema_version, timestamp, payload_json],
    )?;
    apply_projection(transaction, &event, branch_id)?;
    transaction.execute(
        "UPDATE session_branches SET head_sequence=?1 WHERE session_id=?2 AND branch_id=?3",
        params![sequence_i64, session_id, branch_id],
    )?;
    transaction.execute(
        "UPDATE sessions SET updated_at_ms=?1 WHERE session_id=?2",
        params![timestamp, session_id],
    )?;
    Ok(())
}

fn redact_event_for_persistence(
    event: &AgentEventEnvelope,
) -> Result<AgentEventEnvelope, serde_json::Error> {
    let mut value = serde_json::to_value(event)?;
    canonicalize_legacy_hint_keys(&mut value);
    redact_sensitive_json(&mut value);
    serde_json::from_value(value)
}

/// Apply the event persistence boundary to a tool result before its content is
/// written to another persistence medium. This redacts structured JSON fields;
/// it does not scan arbitrary strings inside tool output.
pub fn redact_tool_result_for_persistence(
    result: &ToolResult,
) -> Result<ToolResult, serde_json::Error> {
    let mut value = serde_json::to_value(result)?;
    canonicalize_legacy_hint_keys(&mut value);
    redact_sensitive_json(&mut value);
    serde_json::from_value(value)
}

/// 解码落盘事件信封：整信封解码前先把 legacy hint 键映射为规范命名空间键，
/// 旧库行读得出；写路径（[`redact_event_for_persistence`]）已保证新行永不
/// 产出旧拼写。投影表行（messages 等）与非信封读取链统一走
/// [`decode_persisted_json`]，不得直接 `serde_json::from_str` 绕过映射。
pub(crate) fn decode_persisted_event(json: &str) -> Result<AgentEventEnvelope, serde_json::Error> {
    decode_persisted_json(json)
}

/// 通用落盘 JSON 解码入口（信封与投影行共用）：先应用 legacy → canonical
/// hint 键映射，再反序列化为目标类型；错误类型与 `serde_json::from_str`
/// 一致，调用方的错误映射语义保持不变。
pub(crate) fn decode_persisted_json<T: serde::de::DeserializeOwned>(
    json: &str,
) -> Result<T, serde_json::Error> {
    // 快路径：载荷不含任何旧拼写 JSON 键时直接反序列化，跳过 Value 往返
    // 与全树遍历。必须匹配带引号的完整旧键，避免规范键
    // `provider_hints.openai.responses.summary_entries` 误中慢路径。
    if !json.contains("\"responses.summary_entries\"")
        && !json.contains("\"openai.responses.summary_entries\"")
        && !json.contains("\"anthropic_block_kind\"")
    {
        return serde_json::from_str(json);
    }
    let mut value = serde_json::from_str::<Value>(json)?;
    canonicalize_legacy_hint_keys(&mut value);
    serde_json::from_value(value)
}

/// 在整棵事件 JSON 内定位 `opaque_metadata` / `continuation_metadata` 地图并
/// 应用 legacy → canonical 键映射；只动这两个地图，其余载荷原样保留。
/// 同一地图同时存在新旧拼写时规范键优先。
fn canonicalize_legacy_hint_keys(value: &mut Value) {
    match value {
        Value::Object(fields) => {
            for (key, child) in fields {
                if key == "opaque_metadata" || key == "continuation_metadata" {
                    canonicalize_hint_map(child);
                } else {
                    canonicalize_legacy_hint_keys(child);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                canonicalize_legacy_hint_keys(item);
            }
        }
        _ => {}
    }
}

fn canonicalize_hint_map(value: &mut Value) {
    let Value::Object(fields) = value else {
        return;
    };
    let renamed: Vec<(String, Value)> = fields
        .iter()
        .filter_map(|(key, child)| {
            let canonical = canonical_hint_key(key)?;
            if fields.contains_key(canonical) {
                None
            } else {
                Some((canonical.to_string(), child.clone()))
            }
        })
        .collect();
    for (canonical, child) in renamed {
        fields.insert(canonical, child);
    }
    fields.retain(|key, _| canonical_hint_key(key).is_none());
}

fn redact_sensitive_json(value: &mut Value) {
    match value {
        Value::Object(fields) => {
            for (key, child) in fields {
                // ReasoningItem 的两个 metadata 地图是持久化安全边界：整体走
                // provider_hints 命名空间规则，不再递归通用脱敏。这两个 JSON
                // 键全 workspace 仅出现在 ReasoningItem 序列化中。
                if key == "opaque_metadata" || key == "continuation_metadata" {
                    sanitize_reasoning_metadata(child);
                } else if is_sensitive_key(key) || is_sensitive_container(key) {
                    redact_value_preserving_shape(child);
                } else {
                    redact_sensitive_json(child);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                redact_sensitive_json(item);
            }
        }
        _ => {}
    }
}

fn redact_value_preserving_shape(value: &mut Value) {
    match value {
        Value::Null => {}
        Value::Bool(value) => *value = false,
        Value::Number(value) => *value = 0.into(),
        Value::String(value) => {
            value.clear();
            value.push_str(REDACTED_SECRET);
        }
        Value::Array(items) => {
            for item in items {
                redact_value_preserving_shape(item);
            }
        }
        Value::Object(fields) => {
            for child in fields.values_mut() {
                redact_value_preserving_shape(child);
            }
        }
    }
}

/// 对 `opaque_metadata` / `continuation_metadata` 应用 provider_hints 命名空间
/// 规则（T6）：仅语法与大小合法的 `provider_hints.<provider>.<key>` 键可能
/// 保留，且须通过既有 Secret 键扫描与单值大小上限；已知形状键按规范后缀校验
/// （`.responses.summary_entries` 数组逐层校验、`.block_kind` 仅 string 放行）。
/// 命名空间外键与违规键整值按原形状脱敏；非对象形态 fail-closed 整体脱敏。
fn sanitize_reasoning_metadata(value: &mut Value) {
    let Value::Object(fields) = value else {
        redact_value_preserving_shape(value);
        return;
    };
    for (key, child) in fields {
        let key = key.as_str();
        if !is_provider_hint_key(key)
            || is_sensitive_key(key)
            || serialized_hint_value_exceeds_limit(child)
        {
            redact_value_preserving_shape(child);
            continue;
        }
        if key.ends_with(RESPONSES_SUMMARY_ENTRIES_SUFFIX) {
            sanitize_summary_entries(child);
        } else if key.ends_with(BLOCK_KIND_SUFFIX) && !child.is_string() {
            redact_value_preserving_shape(child);
        } else {
            // 合法命名空间只决定 hint 是否可透传，不能成为嵌套 Secret 的
            // 逃逸通道。未知扩展值仍递归复用通用 Secret 扫描；安全字段原样
            // 保留，敏感键与 header 容器按既有规则保形脱敏。
            redact_sensitive_json(child);
        }
    }
}

fn serialized_hint_value_exceeds_limit(value: &Value) -> bool {
    serde_json::to_vec(value)
        .map(|encoded| encoded.len() > MAX_HINT_VALUE_BYTES)
        .unwrap_or(true)
}

/// summary 条目 hint 只允许 `{"type": "summary_text", "text": <string>}` 形状；
/// 条目内嵌套未知字段（如 `data`）按原形状脱敏，`type` / `text` 字符串保留。
fn sanitize_summary_entries(value: &mut Value) {
    let Value::Array(entries) = value else {
        redact_value_preserving_shape(value);
        return;
    };
    for entry in entries {
        let Value::Object(fields) = entry else {
            redact_value_preserving_shape(entry);
            continue;
        };
        for (entry_key, entry_value) in fields {
            let is_hint_field =
                matches!(entry_key.as_str(), "type" | "text") && entry_value.is_string();
            if !is_hint_field {
                redact_value_preserving_shape(entry_value);
            }
        }
    }
}

fn is_sensitive_key(key: &str) -> bool {
    let normalized = normalize_json_key(key);
    if [
        "authorization",
        "apikey",
        "accesskey",
        "privatekey",
        "secret",
        "password",
        "cookie",
        "oauthcode",
    ]
    .iter()
    .any(|fragment| normalized.contains(fragment))
    {
        return true;
    }

    if [
        "accesstoken",
        "refreshtoken",
        "authtoken",
        "bearertoken",
        "idtoken",
    ]
    .iter()
    .any(|fragment| normalized.contains(fragment))
    {
        return true;
    }

    // Token 计数/预算是可重放语义，不是凭证。其余 singular token 形态默认按敏感值处理。
    if normalized.contains("token") {
        let known_count_or_metadata = normalized.ends_with("tokens")
            || matches!(
                normalized.as_str(),
                "tokenusage"
                    | "tokencount"
                    | "tokenbudget"
                    | "tokenlimit"
                    | "tokenestimate"
                    | "tokenizer"
                    | "tokenspersecond"
                    | "tokentype"
                    | "tokenendpoint"
            );
        if !known_count_or_metadata {
            return true;
        }
    }

    // P15-7 安全红线：推理凭证原文（OpenAI encrypted_content、Anthropic
    // signature、OpenAI-compatible reasoning_content、xAI continuation bytes）
    // 不得进入持久化事件或投影；Event Store 只允许出现 ProtectedBlobRef 安全引用。
    if [
        "encryptedcontent",
        "signature",
        "reasoningcontent",
        "continuationbytes",
    ]
    .iter()
    .any(|fragment| normalized.contains(fragment))
    {
        return true;
    }

    matches!(
        normalized.as_str(),
        "credential" | "credentials" | "credentialvalue"
    )
}

fn is_sensitive_container(key: &str) -> bool {
    matches!(
        normalize_json_key(key).as_str(),
        "headers" | "requestheaders" | "responseheaders"
    )
}

fn normalize_json_key(key: &str) -> String {
    key.chars()
        .filter(|character| character.is_ascii_alphanumeric())
        .map(|character| character.to_ascii_lowercase())
        .collect()
}

fn event_type(event: &AgentEvent) -> &'static str {
    match event {
        AgentEvent::RunStarted { .. } => "run_started",
        AgentEvent::ContextPrepared { .. } => "context_prepared",
        AgentEvent::ProviderRequestStarted { .. } => "provider_request_started",
        AgentEvent::AssistantTextDelta { .. } => "assistant_text_delta",
        AgentEvent::AssistantThinkingDelta { .. } => "assistant_thinking_delta",
        AgentEvent::ToolCallStarted { .. } => "tool_call_started",
        AgentEvent::ToolCallArgumentsDelta { .. } => "tool_call_arguments_delta",
        AgentEvent::ToolApprovalRequested { .. } => "tool_approval_requested",
        AgentEvent::ToolApprovalResponded { .. } => "tool_approval_responded",
        AgentEvent::ToolExecutionStarted { .. } => "tool_execution_started",
        AgentEvent::ToolOutputDelta { .. } => "tool_output_delta",
        AgentEvent::ToolExecutionCompleted { .. } => "tool_execution_completed",
        AgentEvent::MessageCommitted { .. } => "message_committed",
        AgentEvent::ProviderTranscriptContinued { .. } => "provider_transcript_continued",
        AgentEvent::ServerTool(event) => event.type_name(),
        AgentEvent::TranscriptEnvelope(_) => "transcript_envelope",
        AgentEvent::CompactionStarted { .. } => "compaction_started",
        AgentEvent::CompactionCompleted { .. } => "compaction_completed",
        AgentEvent::CheckpointCreated { .. } => "checkpoint_created",
        AgentEvent::CheckpointRolledBack { .. } => "checkpoint_rolled_back",
        AgentEvent::RunCompleted { .. } => "run_completed",
        AgentEvent::UsageUpdated { .. } => "usage_updated",
        AgentEvent::RunCancelled { .. } => "run_cancelled",
        AgentEvent::RunFailed { .. } => "run_failed",
        AgentEvent::Diagnostic { .. } => "diagnostic",
        AgentEvent::Plan(_) => "plan",
        AgentEvent::Goal(_) => "goal",
        AgentEvent::Task(_) => "task",
        AgentEvent::Automation(_) => "automation",
        AgentEvent::Monitor(_) => "monitor",
        AgentEvent::Memory(_) => "memory",
        AgentEvent::Review(_) => "review",
    }
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeMap, path::PathBuf};

    use pawork_domain::{
        AgentEvent, AgentEventEnvelope, ArtifactId, Citation, CitationSourceKind, ContentPart,
        EventId, EventSequence, Message, MessageId, MessageMetadata, MessageRole, ProgramStream,
        ProtectedBlobRef, ProviderTranscriptEnvelope, ReasoningItem, ReasoningItemId, RunId,
        ServerToolEvent, SessionId, Source, Timestamp, TokenUsage, ToolCallId, TranscriptItem,
    };

    use super::*;

    fn temp_db() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("event-store.sqlite3");
        (dir, path)
    }

    fn event(session: &SessionId, sequence: u64, payload: AgentEvent) -> AgentEventEnvelope {
        AgentEventEnvelope::new(
            EventId::from(format!("event-{sequence}")),
            session.clone(),
            RunId::from("run-1"),
            EventSequence::new(sequence),
            Timestamp::from_unix_millis(1_000 + sequence),
            payload,
        )
    }

    #[tokio::test]
    async fn create_session_writes_explicit_default_active_branch() {
        // R6 波 A：create_session 必须显式写 active_branch，不再依赖
        // v3 DDL 的 DEFAULT 'main'（该默认值随 v12 起从写入路径消失）。
        let (_dir, path) = temp_db();
        let (store, _) = SessionStore::open(&path).await.expect("store");
        let session = SessionId::from("session-explicit-active-branch");
        store
            .create_session(&session, "explicit", Timestamp::from_unix_millis(1))
            .await
            .expect("session");
        let active_branch: String = store
            .database()
            .call(move |connection| {
                connection.query_row(
                    "SELECT active_branch FROM sessions WHERE session_id=?1",
                    [session.to_string()],
                    |row| row.get(0),
                )
            })
            .await
            .expect("actor")
            .expect("active branch");
        assert_eq!(active_branch, DEFAULT_BRANCH_ID);
        store.shutdown().await.expect("shutdown");
    }

    #[tokio::test]
    async fn append_event_rejects_missing_parent_event() {
        let (_dir, path) = temp_db();
        let (store, _) = SessionStore::open(&path).await.expect("store");
        let session = SessionId::from("session-parent");
        store
            .create_session(&session, "parent", Timestamp::from_unix_millis(1))
            .await
            .expect("session");
        store
            .append_event(
                DEFAULT_BRANCH_ID,
                event(
                    &session,
                    1,
                    AgentEvent::RunStarted {
                        trigger_message_id: MessageId::from("t"),
                    },
                ),
            )
            .await
            .expect("append 1");
        let dangling = event(
            &session,
            2,
            AgentEvent::RunCancelled {
                reason: None,
                usage: None,
            },
        )
        .with_parent(EventId::from("does-not-exist"));
        let error = store
            .append_event(DEFAULT_BRANCH_ID, dangling)
            .await
            .expect_err("parent missing");
        assert!(matches!(
            error,
            SessionStoreError::ParentEventNotFound(ref id) if id == "does-not-exist"
        ));
        store.shutdown().await.expect("shutdown");
    }

    #[tokio::test]
    async fn append_redacts_sensitive_values_before_event_projection_and_replay() {
        let (_dir, path) = temp_db();
        let (store, _) = SessionStore::open(&path).await.expect("store");
        let session = SessionId::from("session-redaction");
        store
            .create_session(&session, "redaction", Timestamp::from_unix_millis(1))
            .await
            .expect("session");

        let api_key = "fake-api-key-that-must-not-reach-sqlite";
        let header_secret = "fake-custom-header-secret";
        let access_token = "fake-access-token";
        let secret_key = "fake-secret-key";
        let secret_access_key = "fake-secret-access-key";
        let aws_secret_access_key = "fake-aws-secret-access-key";
        let password_hash = "fake-password-hash";
        let provider_metadata = [
            (
                "provider_options".into(),
                serde_json::json!({
                    "temperature": 0.2,
                    "api_key": api_key,
                }),
            ),
            (
                "headers".into(),
                serde_json::json!({ "X-Custom-Auth": header_secret }),
            ),
            ("access_token".into(), serde_json::json!(access_token)),
            ("secret_key".into(), serde_json::json!(secret_key)),
            (
                "secret_access_key".into(),
                serde_json::json!(secret_access_key),
            ),
            (
                "AWS_SECRET_ACCESS_KEY".into(),
                serde_json::json!(aws_secret_access_key),
            ),
            ("password_hash".into(), serde_json::json!(password_hash)),
            ("safe".into(), serde_json::json!("preserved")),
        ]
        .into_iter()
        .collect();
        store
            .append_event(
                DEFAULT_BRANCH_ID,
                event(
                    &session,
                    1,
                    AgentEvent::MessageCommitted {
                        message: Message {
                            id: MessageId::from("message-redacted"),
                            role: MessageRole::Assistant,
                            content: Vec::new(),
                            metadata: MessageMetadata {
                                usage: Some(TokenUsage {
                                    input_tokens: 12,
                                    output_tokens: 3,
                                    ..TokenUsage::default()
                                }),
                                provider_metadata,
                                ..MessageMetadata::default()
                            },
                        },
                    },
                ),
            )
            .await
            .expect("append");

        let (event_json, projection_json): (String, String) = store
            .database()
            .call(|connection| {
                connection.query_row(
                    "SELECT e.payload_json, m.message_json FROM session_events e \
                     JOIN messages m ON m.message_id='message-redacted' \
                     WHERE e.event_id='event-1'",
                    [],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
            })
            .await
            .expect("database actor")
            .expect("persistence query");
        for forbidden in [
            api_key,
            header_secret,
            access_token,
            secret_key,
            secret_access_key,
            aws_secret_access_key,
            password_hash,
        ] {
            assert!(!event_json.contains(forbidden), "event leaked: {forbidden}");
            assert!(
                !projection_json.contains(forbidden),
                "projection leaked: {forbidden}"
            );
        }
        assert!(event_json.contains(REDACTED_SECRET));
        assert!(projection_json.contains(REDACTED_SECRET));

        let replayed = store.replay_events(&session, 1, 10).await.expect("replay");
        assert_eq!(replayed.len(), 1);
        let AgentEvent::MessageCommitted { message } = &replayed[0].payload else {
            panic!("redacted event must keep its schema");
        };
        let details = &message.metadata.provider_metadata;
        assert_eq!(details["provider_options"]["temperature"], 0.2);
        assert_eq!(details["provider_options"]["api_key"], REDACTED_SECRET);
        assert_eq!(details["headers"]["X-Custom-Auth"], REDACTED_SECRET);
        assert_eq!(details["access_token"], REDACTED_SECRET);
        assert_eq!(details["secret_key"], REDACTED_SECRET);
        assert_eq!(details["secret_access_key"], REDACTED_SECRET);
        assert_eq!(details["AWS_SECRET_ACCESS_KEY"], REDACTED_SECRET);
        assert_eq!(details["password_hash"], REDACTED_SECRET);
        assert_eq!(details["safe"], "preserved");
        assert_eq!(
            message.metadata.usage.as_ref().expect("usage").input_tokens,
            12
        );

        store.shutdown().await.expect("shutdown");
    }

    #[tokio::test]
    async fn server_tool_events_persist_redacted_and_rebuild_exactly() {
        let (_dir, path) = temp_db();
        let (store, _) = SessionStore::open(&path).await.expect("store");
        let session = SessionId::from("session-server-tool");
        store
            .create_session(&session, "server-tool", Timestamp::from_unix_millis(1))
            .await
            .expect("session");

        let secret = "server-tool-secret-that-must-not-reach-sqlite";
        let started = event(
            &session,
            1,
            AgentEvent::ServerTool(ServerToolEvent::Started {
                tool_call_id: ToolCallId::from("server-tool-1"),
                name: "web_search".into(),
                arguments: Some(serde_json::json!({"query": "pawork"})),
            }),
        );
        let citation = event(
            &session,
            2,
            AgentEvent::ServerTool(ServerToolEvent::CitationAdded {
                tool_call_id: ToolCallId::from("server-tool-1"),
                citation: Citation {
                    url: Some("https://example.com".into()),
                    title: Some("Example".into()),
                    source_kind: CitationSourceKind::WebSearch,
                    ..Citation::empty()
                },
            }),
        );
        let source = event(
            &session,
            3,
            AgentEvent::ServerTool(ServerToolEvent::SourceAdded {
                tool_call_id: ToolCallId::from("server-tool-1"),
                source: Source {
                    url: Some("https://example.com".into()),
                    raw_metadata: Some(serde_json::json!({"api_key": secret})),
                    ..Source::default()
                },
            }),
        );
        let output = event(
            &session,
            4,
            AgentEvent::ServerTool(ServerToolEvent::ProgramOutput {
                tool_call_id: ToolCallId::from("server-tool-1"),
                stream: ProgramStream::Stdout,
                delta: None,
                artifact: Some(ArtifactId::from("artifact-log-1")),
            }),
        );
        let completed = event(
            &session,
            5,
            AgentEvent::ServerTool(ServerToolEvent::Completed {
                tool_call_id: ToolCallId::from("server-tool-1"),
                summary: Some("3 results".into()),
                artifacts: vec![ArtifactId::from("artifact-1")],
            }),
        );
        let envelope = event(
            &session,
            6,
            AgentEvent::TranscriptEnvelope(ProviderTranscriptEnvelope {
                items: vec![
                    TranscriptItem::ServerTool(ServerToolEvent::Completed {
                        tool_call_id: ToolCallId::from("server-tool-1"),
                        summary: Some("done".into()),
                        artifacts: Vec::new(),
                    }),
                    TranscriptItem::Text("final".into()),
                ],
                cursor: Some("cursor-1".into()),
                continuation_reference: Some("ref-1".into()),
            }),
        );
        for payload in [started, citation, source, output, completed, envelope] {
            store
                .append_event(DEFAULT_BRANCH_ID, payload)
                .await
                .expect("append server tool event");
        }

        let (event_json, sources_json, event_types): (String, String, Vec<String>) = store
            .database()
            .call(
                |connection| -> rusqlite::Result<(String, String, Vec<String>)> {
                    let event_json: String = connection.query_row(
                        "SELECT payload_json FROM session_events WHERE event_id='event-3'",
                        [],
                        |row| row.get(0),
                    )?;
                    let sources_json: String = connection.query_row(
                        "SELECT sources_json FROM server_tool_events \
                     WHERE tool_call_id='server-tool-1'",
                        [],
                        |row| row.get(0),
                    )?;
                    let mut statement = connection.prepare(
                        "SELECT event_type FROM session_events \
                     WHERE session_id='session-server-tool' ORDER BY sequence",
                    )?;
                    let event_types = statement
                        .query_map([], |row| row.get::<_, String>(0))?
                        .collect::<rusqlite::Result<Vec<_>>>()?;
                    Ok((event_json, sources_json, event_types))
                },
            )
            .await
            .expect("database actor")
            .expect("persistence query");
        assert!(!event_json.contains(secret), "event leaked secret");
        assert!(!sources_json.contains(secret), "projection leaked secret");
        assert!(event_json.contains(REDACTED_SECRET));
        assert_eq!(
            event_types,
            vec![
                "server_tool_started",
                "citation_added",
                "source_added",
                "program_output",
                "server_tool_completed",
                "transcript_envelope"
            ]
        );

        let replayed = store.replay_events(&session, 1, 10).await.expect("replay");
        assert_eq!(replayed.len(), 6);
        let AgentEvent::ServerTool(ServerToolEvent::SourceAdded { source, .. }) =
            &replayed[2].payload
        else {
            panic!("replayed source event must keep its schema");
        };
        assert_eq!(
            source
                .raw_metadata
                .as_ref()
                .expect("raw metadata")
                .get("api_key"),
            Some(&serde_json::json!(REDACTED_SECRET))
        );

        let before = store.projection_snapshot(&session).await.expect("snapshot");
        assert_eq!(before.server_tool_events.len(), 1);
        assert_eq!(before.server_tool_events[0].state, "completed");
        assert_eq!(before.server_tool_events[0].citations.len(), 1);
        assert_eq!(before.server_tool_events[0].sources.len(), 1);
        assert_eq!(before.server_tool_events[0].outputs.len(), 1);
        assert_eq!(before.transcript_envelopes.len(), 1);
        store
            .database()
            .call(|connection| {
                connection.execute(
                    "DELETE FROM server_tool_events WHERE session_id='session-server-tool'",
                    [],
                )?;
                connection.execute(
                    "DELETE FROM transcript_envelopes WHERE session_id='session-server-tool'",
                    [],
                )
            })
            .await
            .expect("actor")
            .expect("delete projection");
        let rebuilt = store.rebuild_projection(&session).await.expect("rebuild");
        assert_eq!(rebuilt, before);

        store.shutdown().await.expect("shutdown");
    }

    #[tokio::test]
    async fn transcript_envelope_embedded_secret_is_redacted_and_rebuilds() {
        let (_dir, path) = temp_db();
        let (store, _) = SessionStore::open(&path).await.expect("store");
        let session = SessionId::from("session-envelope-secret");
        store
            .create_session(&session, "envelope-secret", Timestamp::from_unix_millis(1))
            .await
            .expect("session");

        let secret = "envelope-raw-metadata-secret-must-not-leak";
        store
            .append_event(
                DEFAULT_BRANCH_ID,
                event(
                    &session,
                    1,
                    AgentEvent::TranscriptEnvelope(ProviderTranscriptEnvelope {
                        items: vec![
                            TranscriptItem::ServerTool(ServerToolEvent::SourceAdded {
                                tool_call_id: ToolCallId::from("st-env"),
                                source: Source {
                                    url: Some("https://example.com".into()),
                                    raw_metadata: Some(serde_json::json!({
                                        "api_key": secret,
                                        "kept": "value",
                                    })),
                                    ..Source::default()
                                },
                            }),
                            TranscriptItem::Text("final".into()),
                        ],
                        cursor: Some("cursor-1".into()),
                        continuation_reference: Some("ref-1".into()),
                    }),
                ),
            )
            .await
            .expect("append envelope");

        let (event_json, projection_json): (String, String) = store
            .database()
            .call(|connection| -> rusqlite::Result<(String, String)> {
                let event_json: String = connection.query_row(
                    "SELECT payload_json FROM session_events WHERE event_id='event-1'",
                    [],
                    |row| row.get(0),
                )?;
                let projection_json: String = connection.query_row(
                    "SELECT envelope_json FROM transcript_envelopes \
                     WHERE session_id='session-envelope-secret'",
                    [],
                    |row| row.get(0),
                )?;
                Ok((event_json, projection_json))
            })
            .await
            .expect("actor")
            .expect("persistence query");
        assert!(
            !event_json.contains(secret),
            "event leaked envelope-embedded secret"
        );
        assert!(
            !projection_json.contains(secret),
            "projection leaked envelope-embedded secret"
        );
        assert!(event_json.contains(REDACTED_SECRET));
        assert!(projection_json.contains(REDACTED_SECRET));

        let replayed = store.replay_events(&session, 1, 10).await.expect("replay");
        assert_eq!(replayed.len(), 1);
        let AgentEvent::TranscriptEnvelope(envelope) = &replayed[0].payload else {
            panic!("replayed event must keep its schema");
        };
        let TranscriptItem::ServerTool(ServerToolEvent::SourceAdded { source, .. }) =
            &envelope.items[0]
        else {
            panic!("replayed envelope must contain the source item");
        };
        let raw = source.raw_metadata.as_ref().expect("raw metadata");
        assert_eq!(
            raw.get("api_key"),
            Some(&serde_json::json!(REDACTED_SECRET))
        );
        assert_eq!(raw.get("kept"), Some(&serde_json::json!("value")));

        let before = store.projection_snapshot(&session).await.expect("snapshot");
        assert_eq!(before.transcript_envelopes.len(), 1);
        store
            .database()
            .call(|connection| {
                connection.execute(
                    "DELETE FROM transcript_envelopes \
                     WHERE session_id='session-envelope-secret'",
                    [],
                )
            })
            .await
            .expect("actor")
            .expect("delete projection");
        let rebuilt = store.rebuild_projection(&session).await.expect("rebuild");
        assert_eq!(rebuilt, before);

        store.shutdown().await.expect("shutdown");
    }

    #[tokio::test]
    async fn message_committed_reasoning_persists_safe_reference_only() {
        let (_dir, path) = temp_db();
        let (store, _) = SessionStore::open(&path).await.expect("store");
        let session = SessionId::from("session-reasoning");
        store
            .create_session(&session, "reasoning", Timestamp::from_unix_millis(1))
            .await
            .expect("session");

        let encrypted_content = "fake-openai-encrypted-content-must-not-reach-sqlite";
        let signature = "fake-anthropic-signature-must-not-reach-sqlite";
        let continuation_bytes = "fake-xai-continuation-bytes-must-not-reach-sqlite";
        store
            .append_event(
                DEFAULT_BRANCH_ID,
                event(
                    &session,
                    1,
                    AgentEvent::MessageCommitted {
                        message: Message {
                            id: MessageId::from("message-reasoning"),
                            role: MessageRole::Assistant,
                            content: vec![ContentPart::Reasoning(ReasoningItem {
                                id: ReasoningItemId::from("reasoning-1"),
                                summary: Some("checked constraints".into()),
                                protected_blob_ref: ProtectedBlobRef::from(
                                    "protected-blob-reasoning-1",
                                ),
                                opaque_metadata: BTreeMap::from([
                                    ("provider_kind".into(), serde_json::json!("openai")),
                                    (
                                        "encrypted_content".into(),
                                        serde_json::json!(encrypted_content),
                                    ),
                                    (
                                        pawork_domain::OPENAI_RESPONSES_SUMMARY_ENTRIES_HINT.into(),
                                        serde_json::json!([
                                            {
                                                "type": "summary_text",
                                                "text": "hint entry one",
                                            },
                                            {
                                                "type": "summary_text",
                                                "text": "hint entry two",
                                            },
                                        ]),
                                    ),
                                ]),
                                continuation_metadata: BTreeMap::from([
                                    ("signature".into(), serde_json::json!(signature)),
                                    (
                                        "continuation_bytes".into(),
                                        serde_json::json!(continuation_bytes),
                                    ),
                                    (
                                        pawork_domain::ANTHROPIC_BLOCK_KIND_HINT.into(),
                                        serde_json::json!("thinking"),
                                    ),
                                ]),
                            })],
                            metadata: MessageMetadata::default(),
                        },
                    },
                ),
            )
            .await
            .expect("append reasoning message");

        let (event_json, projection_json): (String, String) = store
            .database()
            .call(|connection| {
                connection.query_row(
                    "SELECT e.payload_json, m.message_json FROM session_events e \
                     JOIN messages m ON m.message_id='message-reasoning' \
                     WHERE e.event_id='event-1'",
                    [],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
            })
            .await
            .expect("database actor")
            .expect("persistence query");
        for forbidden in [encrypted_content, signature, continuation_bytes] {
            assert!(!event_json.contains(forbidden), "event leaked: {forbidden}");
            assert!(
                !projection_json.contains(forbidden),
                "projection leaked: {forbidden}"
            );
        }
        for json in [&event_json, &projection_json] {
            assert!(
                json.contains("protected-blob-reasoning-1"),
                "safe blob ref must persist"
            );
            assert!(json.contains("checked constraints"), "summary must persist");
            assert!(
                json.contains(REDACTED_SECRET),
                "raw reasoning credentials must be redacted"
            );
            assert!(
                json.contains(pawork_domain::OPENAI_RESPONSES_SUMMARY_ENTRIES_HINT)
                    && json.contains("hint entry two"),
                "summary entries hint must persist"
            );
            assert!(
                json.contains(pawork_domain::ANTHROPIC_BLOCK_KIND_HINT)
                    && json.contains("thinking"),
                "anthropic block kind hint must persist"
            );
        }

        let replayed = store.replay_events(&session, 1, 10).await.expect("replay");
        assert_eq!(replayed.len(), 1);
        let AgentEvent::MessageCommitted { message } = &replayed[0].payload else {
            panic!("replayed event must keep its schema");
        };
        let ContentPart::Reasoning(item) = &message.content[0] else {
            panic!("message must carry the reasoning part");
        };
        assert_eq!(item.id.as_str(), "reasoning-1");
        assert_eq!(item.summary.as_deref(), Some("checked constraints"));
        assert_eq!(
            item.protected_blob_ref.as_str(),
            "protected-blob-reasoning-1"
        );
        assert_eq!(item.opaque_metadata["provider_kind"], REDACTED_SECRET);
        assert_eq!(item.opaque_metadata["encrypted_content"], REDACTED_SECRET);
        assert_eq!(
            item.opaque_metadata[pawork_domain::OPENAI_RESPONSES_SUMMARY_ENTRIES_HINT][1]["text"],
            "hint entry two"
        );
        assert_eq!(item.continuation_metadata["signature"], REDACTED_SECRET);
        assert_eq!(
            item.continuation_metadata["continuation_bytes"],
            REDACTED_SECRET
        );
        assert_eq!(
            item.continuation_metadata[pawork_domain::ANTHROPIC_BLOCK_KIND_HINT],
            "thinking"
        );

        let before = store.projection_snapshot(&session).await.expect("snapshot");
        assert_eq!(before.messages.len(), 1);
        let ContentPart::Reasoning(before_item) = &before.messages[0].content[0] else {
            panic!("projection must carry the reasoning part");
        };
        assert_eq!(
            before_item.protected_blob_ref.as_str(),
            "protected-blob-reasoning-1"
        );
        store
            .database()
            .call(|connection| {
                connection.execute(
                    "DELETE FROM messages WHERE session_id='session-reasoning'",
                    [],
                )
            })
            .await
            .expect("actor")
            .expect("delete projection");
        let rebuilt = store.rebuild_projection(&session).await.expect("rebuild");
        assert_eq!(rebuilt, before);
        let ContentPart::Reasoning(rebuilt_item) = &rebuilt.messages[0].content[0] else {
            panic!("rebuilt projection must carry the reasoning part");
        };
        assert_eq!(rebuilt_item.id.as_str(), "reasoning-1");
        assert_eq!(rebuilt_item.summary.as_deref(), Some("checked constraints"));
        assert_eq!(
            rebuilt_item.protected_blob_ref.as_str(),
            "protected-blob-reasoning-1"
        );
        assert_eq!(
            rebuilt_item.continuation_metadata["signature"],
            REDACTED_SECRET
        );
        assert_eq!(
            rebuilt_item.continuation_metadata[pawork_domain::ANTHROPIC_BLOCK_KIND_HINT],
            "thinking"
        );
        assert_eq!(
            rebuilt_item.opaque_metadata[pawork_domain::OPENAI_RESPONSES_SUMMARY_ENTRIES_HINT][0]
                ["text"],
            "hint entry one"
        );

        store.shutdown().await.expect("shutdown");
    }

    #[tokio::test]
    async fn reasoning_metadata_namespace_redacts_nested_data_and_keeps_hints() {
        let (_dir, path) = temp_db();
        let (store, _) = SessionStore::open(&path).await.expect("store");
        let session = SessionId::from("session-reasoning-allowlist");
        store
            .create_session(
                &session,
                "reasoning-allowlist",
                Timestamp::from_unix_millis(1),
            )
            .await
            .expect("session");

        let signature = "fake-anthropic-signature-allowlist";
        let nested_data = "fake-anthropic-nested-data-must-not-reach-sqlite";
        let nested_entry_data = "fake-entry-nested-data-must-not-reach-sqlite";
        let ordinary_data = "ordinary-data-outside-reasoning-kept";
        store
            .append_event(
                DEFAULT_BRANCH_ID,
                event(
                    &session,
                    1,
                    AgentEvent::MessageCommitted {
                        message: Message {
                            id: MessageId::from("message-reasoning-allowlist"),
                            role: MessageRole::Assistant,
                            content: vec![ContentPart::Reasoning(ReasoningItem {
                                id: ReasoningItemId::from("reasoning-allowlist-1"),
                                summary: Some("checked constraints".into()),
                                protected_blob_ref: ProtectedBlobRef::from(
                                    "protected-blob-reasoning-allowlist",
                                ),
                                opaque_metadata: BTreeMap::from([
                                    (
                                        pawork_domain::OPENAI_RESPONSES_SUMMARY_ENTRIES_HINT.into(),
                                        serde_json::json!([
                                            {
                                                "type": "summary_text",
                                                "text": "legal hint A",
                                            },
                                            {
                                                "type": "summary_text",
                                                "text": "legal hint B",
                                                "data": { "payload": nested_entry_data },
                                            },
                                        ]),
                                    ),
                                    (
                                        "encrypted_content".into(),
                                        serde_json::json!("fake-encrypted-content-allowlist"),
                                    ),
                                ]),
                                continuation_metadata: BTreeMap::from([
                                    (
                                        pawork_domain::ANTHROPIC_BLOCK_KIND_HINT.into(),
                                        serde_json::json!("thinking"),
                                    ),
                                    ("signature".into(), serde_json::json!(signature)),
                                    ("data".into(), serde_json::json!({ "payload": nested_data })),
                                ]),
                            })],
                            metadata: MessageMetadata {
                                provider_metadata: BTreeMap::from([(
                                    "data".into(),
                                    serde_json::json!({ "note": ordinary_data }),
                                )]),
                                ..MessageMetadata::default()
                            },
                        },
                    },
                ),
            )
            .await
            .expect("append reasoning message");

        let (event_json, projection_json): (String, String) = store
            .database()
            .call(|connection| {
                connection.query_row(
                    "SELECT e.payload_json, m.message_json FROM session_events e \
                     JOIN messages m ON m.message_id='message-reasoning-allowlist' \
                     WHERE e.event_id='event-1'",
                    [],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
            })
            .await
            .expect("database actor")
            .expect("persistence query");
        for forbidden in [signature, nested_data, nested_entry_data] {
            assert!(!event_json.contains(forbidden), "event leaked: {forbidden}");
            assert!(
                !projection_json.contains(forbidden),
                "projection leaked: {forbidden}"
            );
        }
        for json in [&event_json, &projection_json] {
            assert!(
                json.contains(pawork_domain::ANTHROPIC_BLOCK_KIND_HINT)
                    && json.contains("thinking"),
                "anthropic block kind hint must persist"
            );
            assert!(
                json.contains("legal hint A") && json.contains("legal hint B"),
                "summary entry text hints must persist"
            );
            assert!(
                json.contains(ordinary_data),
                "ordinary data outside reasoning metadata must not be globally redacted"
            );
            assert!(
                json.contains(REDACTED_SECRET),
                "nested reasoning data must be redacted"
            );
        }

        let replayed = store.replay_events(&session, 1, 10).await.expect("replay");
        assert_eq!(replayed.len(), 1);
        let AgentEvent::MessageCommitted { message } = &replayed[0].payload else {
            panic!("replayed event must keep its schema");
        };
        let ContentPart::Reasoning(item) = &message.content[0] else {
            panic!("message must carry the reasoning part");
        };
        let entries = &item.opaque_metadata[pawork_domain::OPENAI_RESPONSES_SUMMARY_ENTRIES_HINT];
        assert_eq!(entries[0]["type"], "summary_text");
        assert_eq!(entries[0]["text"], "legal hint A");
        assert_eq!(entries[1]["text"], "legal hint B");
        assert_eq!(entries[1]["data"]["payload"], REDACTED_SECRET);
        assert_eq!(item.opaque_metadata["encrypted_content"], REDACTED_SECRET);
        assert_eq!(
            item.continuation_metadata[pawork_domain::ANTHROPIC_BLOCK_KIND_HINT],
            "thinking"
        );
        assert_eq!(item.continuation_metadata["signature"], REDACTED_SECRET);
        assert_eq!(
            item.continuation_metadata["data"]["payload"],
            REDACTED_SECRET
        );
        assert_eq!(
            message.metadata.provider_metadata["data"]["note"],
            ordinary_data
        );

        let before = store.projection_snapshot(&session).await.expect("snapshot");
        assert_eq!(before.messages.len(), 1);
        let ContentPart::Reasoning(before_item) = &before.messages[0].content[0] else {
            panic!("projection must carry the reasoning part");
        };
        assert_eq!(
            before_item.continuation_metadata[pawork_domain::ANTHROPIC_BLOCK_KIND_HINT],
            "thinking"
        );
        store
            .database()
            .call(|connection| {
                connection.execute(
                    "DELETE FROM messages WHERE session_id='session-reasoning-allowlist'",
                    [],
                )
            })
            .await
            .expect("actor")
            .expect("delete projection");
        let rebuilt = store.rebuild_projection(&session).await.expect("rebuild");
        assert_eq!(rebuilt, before);
        let ContentPart::Reasoning(rebuilt_item) = &rebuilt.messages[0].content[0] else {
            panic!("rebuilt projection must carry the reasoning part");
        };
        assert_eq!(
            rebuilt_item.continuation_metadata[pawork_domain::ANTHROPIC_BLOCK_KIND_HINT],
            "thinking"
        );
        assert_eq!(
            rebuilt_item.opaque_metadata[pawork_domain::OPENAI_RESPONSES_SUMMARY_ENTRIES_HINT][1]
                ["text"],
            "legal hint B"
        );

        store.shutdown().await.expect("shutdown");
    }

    #[tokio::test]
    async fn legacy_hint_keys_never_persist_and_read_back_canonically() {
        let (_dir, path) = temp_db();
        let (store, _) = SessionStore::open(&path).await.expect("store");
        let session = SessionId::from("session-hints-legacy");
        store
            .create_session(&session, "hints-legacy", Timestamp::from_unix_millis(1))
            .await
            .expect("session");

        fn reasoning(id: &str, opaque_key: &str, continuation_key: &str) -> ReasoningItem {
            ReasoningItem {
                id: ReasoningItemId::from(id),
                summary: Some("checked constraints".into()),
                protected_blob_ref: ProtectedBlobRef::from("protected-blob-legacy"),
                opaque_metadata: BTreeMap::from([(
                    opaque_key.to_string(),
                    serde_json::json!([
                        {"type": "summary_text", "text": "legacy hint entry"},
                    ]),
                )]),
                continuation_metadata: BTreeMap::from([(
                    continuation_key.to_string(),
                    serde_json::json!("thinking"),
                )]),
            }
        }
        fn message(id: &str, item: ReasoningItem) -> Message {
            Message {
                id: MessageId::from(id),
                role: MessageRole::Assistant,
                content: vec![ContentPart::Reasoning(item)],
                metadata: MessageMetadata::default(),
            }
        }

        // 写路径：即使调用方仍携带旧拼写，落盘行也只出现规范命名空间键。
        store
            .append_event(
                DEFAULT_BRANCH_ID,
                event(
                    &session,
                    1,
                    AgentEvent::MessageCommitted {
                        message: message(
                            "message-hints-legacy-1",
                            reasoning(
                                "reasoning-legacy-1",
                                "responses.summary_entries",
                                "anthropic_block_kind",
                            ),
                        ),
                    },
                ),
            )
            .await
            .expect("append legacy-spelled event");
        let persisted: String = store
            .database()
            .call(|connection| {
                connection.query_row(
                    "SELECT payload_json FROM session_events WHERE event_id='event-1'",
                    [],
                    |row| row.get(0),
                )
            })
            .await
            .expect("database actor")
            .expect("persisted payload");
        assert!(persisted.contains(pawork_domain::OPENAI_RESPONSES_SUMMARY_ENTRIES_HINT));
        assert!(persisted.contains(pawork_domain::ANTHROPIC_BLOCK_KIND_HINT));
        assert!(!persisted.contains("\"responses.summary_entries\""));
        assert!(!persisted.contains("\"openai.responses.summary_entries\""));
        assert!(!persisted.contains("\"anthropic_block_kind\""));

        // 读路径：直接 INSERT 携带旧拼写的 payload，模拟 R5 前旧库行
        // （session_events 由 append-only 触发器保护，禁止 UPDATE/DELETE）。
        async fn insert_legacy_row(
            store: &SessionStore,
            session: &SessionId,
            sequence: u64,
            summary_legacy: &str,
        ) {
            let envelope = event(
                session,
                sequence,
                AgentEvent::MessageCommitted {
                    message: message(
                        &format!("message-hints-legacy-{sequence}"),
                        reasoning(
                            &format!("reasoning-legacy-{sequence}"),
                            pawork_domain::OPENAI_RESPONSES_SUMMARY_ENTRIES_HINT,
                            pawork_domain::ANTHROPIC_BLOCK_KIND_HINT,
                        ),
                    ),
                },
            );
            let mut payload = serde_json::to_string(&envelope).expect("serialize legacy row");
            payload = payload.replace(
                &format!(
                    "\"{}\"",
                    pawork_domain::OPENAI_RESPONSES_SUMMARY_ENTRIES_HINT
                ),
                &format!("\"{summary_legacy}\""),
            );
            payload = payload.replace(
                &format!("\"{}\"", pawork_domain::ANTHROPIC_BLOCK_KIND_HINT),
                "\"anthropic_block_kind\"",
            );
            let event_id = envelope.event_id.to_string();
            let session_id = envelope.session_id.to_string();
            let run_id = envelope.run_id.to_string();
            let sequence_i64 = i64::try_from(envelope.sequence.value()).expect("sequence");
            let timestamp = i64::try_from(envelope.timestamp.as_unix_millis()).expect("timestamp");
            let event_type = event_type(&envelope.payload);
            let schema_version = i64::from(envelope.schema_version);
            store
                .database()
                .call(move |connection| {
                    connection.execute(
                        "INSERT INTO session_events(event_id, session_id, branch_id, run_id, parent_event_id, sequence, event_type, schema_version, timestamp_ms, payload_json) VALUES (?1, ?2, ?3, ?4, NULL, ?5, ?6, ?7, ?8, ?9)",
                        params![event_id, session_id, DEFAULT_BRANCH_ID, run_id, sequence_i64, event_type, schema_version, timestamp, payload],
                    )
                })
                .await
                .expect("database actor")
                .expect("insert legacy row");
        }
        insert_legacy_row(&store, &session, 2, "responses.summary_entries").await;
        insert_legacy_row(&store, &session, 3, "openai.responses.summary_entries").await;

        let replayed = store.replay_events(&session, 1, 10).await.expect("replay");
        assert_eq!(replayed.len(), 3);
        for envelope in &replayed {
            let AgentEvent::MessageCommitted { message } = &envelope.payload else {
                panic!("replayed event must keep its schema");
            };
            let ContentPart::Reasoning(item) = &message.content[0] else {
                panic!("message must carry the reasoning part");
            };
            assert!(item
                .opaque_metadata
                .contains_key(pawork_domain::OPENAI_RESPONSES_SUMMARY_ENTRIES_HINT));
            assert!(!item
                .opaque_metadata
                .contains_key("responses.summary_entries"));
            assert!(!item
                .opaque_metadata
                .contains_key("openai.responses.summary_entries"));
            assert_eq!(
                item.opaque_metadata[pawork_domain::OPENAI_RESPONSES_SUMMARY_ENTRIES_HINT][0]
                    ["text"],
                "legacy hint entry"
            );
            assert_eq!(
                item.continuation_metadata[pawork_domain::ANTHROPIC_BLOCK_KIND_HINT],
                serde_json::json!("thinking")
            );
        }

        // rebuild_projection 与 events_on_lineage 同样走共享映射入口，
        // 旧库行经任何读取链都读回规范命名空间键。
        let snapshot = store.rebuild_projection(&session).await.expect("rebuild");
        assert_eq!(snapshot.messages.len(), 3);
        for message in &snapshot.messages {
            let ContentPart::Reasoning(item) = &message.content[0] else {
                panic!("rebuilt message must carry the reasoning part");
            };
            assert!(item
                .opaque_metadata
                .contains_key(pawork_domain::OPENAI_RESPONSES_SUMMARY_ENTRIES_HINT));
            assert!(!item
                .opaque_metadata
                .contains_key("responses.summary_entries"));
            assert!(!item
                .opaque_metadata
                .contains_key("openai.responses.summary_entries"));
            assert_eq!(
                item.continuation_metadata[pawork_domain::ANTHROPIC_BLOCK_KIND_HINT],
                serde_json::json!("thinking")
            );
        }

        let lineage = store
            .events_on_lineage(&session, DEFAULT_BRANCH_ID, 1, 10)
            .await
            .expect("events on lineage");
        assert_eq!(lineage.len(), 3);
        for envelope in &lineage {
            let AgentEvent::MessageCommitted { message } = &envelope.payload else {
                panic!("lineage event must keep its schema");
            };
            let ContentPart::Reasoning(item) = &message.content[0] else {
                panic!("lineage message must carry the reasoning part");
            };
            assert!(item
                .opaque_metadata
                .contains_key(pawork_domain::OPENAI_RESPONSES_SUMMARY_ENTRIES_HINT));
            assert!(!item
                .opaque_metadata
                .contains_key("responses.summary_entries"));
            assert!(!item
                .opaque_metadata
                .contains_key("openai.responses.summary_entries"));
            assert_eq!(
                item.continuation_metadata[pawork_domain::ANTHROPIC_BLOCK_KIND_HINT],
                serde_json::json!("thinking")
            );
        }

        // export_session 也是 session_events.payload_json 的生产读入口；旧库
        // 行导出时必须与 replay / lineage 一样只暴露规范命名空间键。
        let exported = store.export_session(&session).await.expect("export");
        assert_eq!(exported.events.len(), 3);
        for exported_event in &exported.events {
            let AgentEvent::MessageCommitted { message } = &exported_event.event.payload else {
                panic!("exported event must keep its schema");
            };
            let ContentPart::Reasoning(item) = &message.content[0] else {
                panic!("exported message must carry the reasoning part");
            };
            assert!(item
                .opaque_metadata
                .contains_key(pawork_domain::OPENAI_RESPONSES_SUMMARY_ENTRIES_HINT));
            assert!(!item
                .opaque_metadata
                .contains_key("responses.summary_entries"));
            assert!(!item
                .opaque_metadata
                .contains_key("openai.responses.summary_entries"));
            assert_eq!(
                item.continuation_metadata[pawork_domain::ANTHROPIC_BLOCK_KIND_HINT],
                serde_json::json!("thinking")
            );
            assert!(!item
                .continuation_metadata
                .contains_key("anthropic_block_kind"));
        }

        store.shutdown().await.expect("shutdown");
    }

    #[test]
    fn decode_fast_path_ignores_canonical_hint_substring() {
        let canonical = format!(
            r#"{{"k":"{}"}}"#,
            pawork_domain::OPENAI_RESPONSES_SUMMARY_ENTRIES_HINT
        );
        let decoded: serde_json::Value =
            decode_persisted_json(&canonical).expect("canonical hint must decode on fast path");
        assert_eq!(
            decoded["k"],
            pawork_domain::OPENAI_RESPONSES_SUMMARY_ENTRIES_HINT
        );

        let legacy = r#"{"opaque_metadata":{"responses.summary_entries":[{"type":"summary_text","text":"legacy"}]}}"#;
        let mapped: serde_json::Value =
            decode_persisted_json(legacy).expect("legacy hint must map");
        assert!(
            mapped["opaque_metadata"]
                .get(pawork_domain::OPENAI_RESPONSES_SUMMARY_ENTRIES_HINT)
                .is_some(),
            "{mapped:?}"
        );
        assert!(mapped["opaque_metadata"]
            .get("responses.summary_entries")
            .is_none());
    }

    #[tokio::test]
    async fn provider_hints_namespace_enforces_secret_size_and_shape_limits() {
        let (_dir, path) = temp_db();
        let (store, _) = SessionStore::open(&path).await.expect("store");
        let session = SessionId::from("session-hints-limits");
        store
            .create_session(&session, "hints-limits", Timestamp::from_unix_millis(1))
            .await
            .expect("session");

        let secret = "fake-namespaced-api-key-must-not-reach-sqlite";
        let nested_secret = "fake-nested-api-key-must-not-reach-sqlite";
        let oversized_value = "x".repeat(pawork_domain::MAX_HINT_VALUE_BYTES);
        let boundary_value = "y".repeat(pawork_domain::MAX_HINT_VALUE_BYTES - 2);
        let oversized_key = format!(
            "provider_hints.openai.{}",
            "a".repeat(pawork_domain::MAX_HINT_KEY_BYTES)
        );
        assert!(oversized_key.len() > pawork_domain::MAX_HINT_KEY_BYTES);
        store
            .append_event(
                DEFAULT_BRANCH_ID,
                event(
                    &session,
                    1,
                    AgentEvent::MessageCommitted {
                        message: Message {
                            id: MessageId::from("message-hints-limits"),
                            role: MessageRole::Assistant,
                            content: vec![ContentPart::Reasoning(ReasoningItem {
                                id: ReasoningItemId::from("reasoning-limits-1"),
                                summary: Some("checked constraints".into()),
                                protected_blob_ref: ProtectedBlobRef::from("protected-blob-limits"),
                                opaque_metadata: BTreeMap::from([
                                    (
                                        "provider_hints.openai.api_key".into(),
                                        serde_json::json!(secret),
                                    ),
                                    (
                                        "provider_hints.anthropic.usage_tokens".into(),
                                        serde_json::json!(42),
                                    ),
                                    (
                                        oversized_key.clone(),
                                        serde_json::json!("oversized key hint"),
                                    ),
                                    (
                                        "provider_hints.openai.large".into(),
                                        serde_json::json!(oversized_value),
                                    ),
                                    (
                                        "provider_hints.openai.boundary".into(),
                                        serde_json::json!(boundary_value),
                                    ),
                                    (
                                        "provider_hints.openai.note".into(),
                                        serde_json::json!("kept"),
                                    ),
                                    (
                                        "provider_hints.openai.bundle".into(),
                                        serde_json::json!({
                                            "api_key": nested_secret,
                                            "note": "nested-safe-note",
                                        }),
                                    ),
                                ]),
                                continuation_metadata: BTreeMap::from([(
                                    "provider_hints.anthropic.block_kind".into(),
                                    serde_json::json!(7),
                                )]),
                            })],
                            metadata: MessageMetadata::default(),
                        },
                    },
                ),
            )
            .await
            .expect("append reasoning message");

        let (event_json, projection_json): (String, String) = store
            .database()
            .call(|connection| {
                connection.query_row(
                    "SELECT e.payload_json, m.message_json FROM session_events e \
                     JOIN messages m ON m.message_id='message-hints-limits' \
                     WHERE e.event_id='event-1'",
                    [],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
            })
            .await
            .expect("database actor")
            .expect("persistence query");
        assert!(!event_json.contains(nested_secret));
        assert!(!projection_json.contains(nested_secret));

        let replayed = store.replay_events(&session, 1, 10).await.expect("replay");
        assert_eq!(replayed.len(), 1);
        let AgentEvent::MessageCommitted { message } = &replayed[0].payload else {
            panic!("replayed event must keep its schema");
        };
        let ContentPart::Reasoning(item) = &message.content[0] else {
            panic!("message must carry the reasoning part");
        };
        assert_eq!(
            item.opaque_metadata["provider_hints.openai.api_key"],
            REDACTED_SECRET
        );
        assert_eq!(
            item.opaque_metadata["provider_hints.anthropic.usage_tokens"],
            42
        );
        assert_eq!(item.opaque_metadata[&oversized_key], REDACTED_SECRET);
        assert_eq!(
            item.opaque_metadata["provider_hints.openai.large"],
            REDACTED_SECRET
        );
        assert_eq!(
            item.opaque_metadata["provider_hints.openai.boundary"],
            serde_json::json!(boundary_value)
        );
        assert_eq!(item.opaque_metadata["provider_hints.openai.note"], "kept");
        assert_eq!(
            item.opaque_metadata["provider_hints.openai.bundle"]["api_key"],
            REDACTED_SECRET
        );
        assert_eq!(
            item.opaque_metadata["provider_hints.openai.bundle"]["note"],
            "nested-safe-note"
        );
        assert_eq!(
            item.continuation_metadata["provider_hints.anthropic.block_kind"],
            0
        );

        store.shutdown().await.expect("shutdown");
    }

    #[tokio::test]
    async fn events_by_branch_scopes_reads_to_a_single_branch() {
        let (_dir, path) = temp_db();
        let (store, _) = SessionStore::open(&path).await.expect("store");
        let session = SessionId::from("session-branch-scope");
        store
            .create_session(&session, "branch-scope", Timestamp::from_unix_millis(1))
            .await
            .expect("session");
        store
            .append_event(
                DEFAULT_BRANCH_ID,
                event(
                    &session,
                    1,
                    AgentEvent::RunStarted {
                        trigger_message_id: MessageId::from("t1"),
                    },
                ),
            )
            .await
            .expect("main 1");
        store
            .append_event(
                DEFAULT_BRANCH_ID,
                event(
                    &session,
                    2,
                    AgentEvent::RunCancelled {
                        reason: None,
                        usage: None,
                    },
                ),
            )
            .await
            .expect("main 2");
        store
            .create_branch(
                &session,
                "experiment",
                Some(DEFAULT_BRANCH_ID.into()),
                Some("event-1".into()),
            )
            .await
            .expect("fork");
        store
            .create_branch(
                &session,
                "experiment",
                Some(DEFAULT_BRANCH_ID.into()),
                Some("event-1".into()),
            )
            .await
            .expect("identical fork is idempotent");
        assert!(matches!(
            store
                .create_branch(&session, "experiment", None, None)
                .await,
            Err(SessionStoreError::BranchAlreadyExists { .. })
        ));
        store
            .switch_branch(&session, "experiment")
            .await
            .expect("switch");
        store
            .append_event(
                "experiment",
                event(
                    &session,
                    3,
                    AgentEvent::CompactionStarted {
                        source_event_count: 3,
                    },
                ),
            )
            .await
            .expect("experiment 3");

        let sequences = |events: Vec<AgentEventEnvelope>| {
            events
                .into_iter()
                .map(|envelope| envelope.sequence.value())
                .collect::<Vec<_>>()
        };
        let main_events = store
            .events_by_branch(&session, DEFAULT_BRANCH_ID, 1, 10)
            .await
            .expect("main events");
        assert_eq!(sequences(main_events), vec![1, 2]);
        let experiment_events = store
            .events_by_branch(&session, "experiment", 1, 10)
            .await
            .expect("experiment events");
        assert_eq!(sequences(experiment_events), vec![3]);
        // 不存在的 branch 返回空（与 replay 的宽松语义一致）。
        assert!(store
            .events_by_branch(&session, "missing", 1, 10)
            .await
            .expect("missing branch")
            .is_empty());

        store.shutdown().await.expect("shutdown");
    }

    #[tokio::test]
    async fn events_by_branch_paginates_within_a_branch() {
        let (_dir, path) = temp_db();
        let (store, _) = SessionStore::open(&path).await.expect("store");
        let session = SessionId::from("session-branch-page");
        store
            .create_session(&session, "branch-page", Timestamp::from_unix_millis(1))
            .await
            .expect("session");
        for sequence in 1..=3u64 {
            store
                .append_event(
                    DEFAULT_BRANCH_ID,
                    event(
                        &session,
                        sequence,
                        AgentEvent::CompactionStarted {
                            source_event_count: sequence,
                        },
                    ),
                )
                .await
                .expect("append");
        }
        let sequences = |events: Vec<AgentEventEnvelope>| {
            events
                .into_iter()
                .map(|envelope| envelope.sequence.value())
                .collect::<Vec<_>>()
        };
        let first_page = store
            .events_by_branch(&session, DEFAULT_BRANCH_ID, 1, 2)
            .await
            .expect("first page");
        assert_eq!(sequences(first_page), vec![1, 2]);
        let next_page = store
            .events_by_branch(&session, DEFAULT_BRANCH_ID, 3, 2)
            .await
            .expect("next page");
        assert_eq!(sequences(next_page), vec![3]);
        assert!(store
            .events_by_branch(&session, DEFAULT_BRANCH_ID, 1, 0)
            .await
            .expect("zero limit")
            .is_empty());

        store.shutdown().await.expect("shutdown");
    }
}
