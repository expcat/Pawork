//! Pawork Checkpoint 与回滚（P4-11）。
//!
//! 基于 [`crate::blob::ArtifactStore`]（内容寻址 Blob Store）实现写操作的
//! 快照与按 tool call / run 粒度的回滚。本阶段不依赖 git-service（Phase 7 尚未
//! 实现），因此**绝不**执行 `git reset --hard`，仅靠 Blob 还原。
//!
//! ## 设计要点
//!
//! - `snapshot_before_write`：写前把将被改/删文件的当前内容存为 Blob（去重），
//!   记录 pre 内容 `BlobId` + unix 模式 + 是否存在，挂到该 tool_call 的 change 记录。
//! - `rollback_checked`：在读取记录路径的锁内校验本次回滚的全部目标，再逆序从 Blob
//!   恢复记录路径或删除新增文件。恢复写入使用同目录 tmp+sync+rename。
//! - 路径解析：`roots` 切片逐个 `join(relative_path)` + `canonicalize`，校验在某
//!   root 内，拒绝 `..` 穿越与绝对路径。
//!
//! ## 关于实现细节
//!
//! `FileSnapshot.pre_blob` 经 [`BlobId`] 的 hex serde 派生，磁盘 JSON 仍是
//! 64 字符 hex 字符串（与 V1 手写绕道形状兼容）。`state` 的锁用
//! `std::sync::Mutex` 而非 `tokio::sync::Mutex`：`list_changes` 是同步访问器，
//! 该锁不跨 `.await`。写入由异步锁串行化，状态文件落盘后才发布内存快照。

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use super::atomic::atomic_write_bytes;
use crate::blob::{ArtifactStore, ArtifactStoreError, BlobId};

use serde::{Deserialize, Serialize};

/// 单个文件在某次写操作前的快照。
///
/// `pre_blob` / `pre_hash` 均为 `None` 表示写前该文件不存在（新增文件）。
/// `pre_blob` 序列化为 64 字符 hex 字符串。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileSnapshot {
    pub relative_path: String,
    pub existed: bool,
    pub pre_blob: Option<BlobId>,
    pub pre_hash: Option<String>,
    pub unix_mode: Option<u32>,
}

/// 单次 tool call 改动的一组文件快照。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeRecord {
    pub tool_call_id: String,
    pub files: Vec<FileSnapshot>,
}

/// 一个 run 的完整 checkpoint。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunCheckpoint {
    pub run_id: String,
    pub created_at_ms: u64,
    pub head: Option<String>,
    pub changes: Vec<ChangeRecord>,
}

/// Checkpoint / 回滚错误。
#[derive(Debug, thiserror::Error)]
pub enum CheckpointError {
    #[error("checkpoint not found: {0}")]
    NotFound(String),
    #[error("I/O error{context}: {source}")]
    Io {
        context: String,
        #[source]
        source: std::io::Error,
    },
    #[error(transparent)]
    Store(#[from] ArtifactStoreError),
    #[error("relative path escapes workspace root: {0}")]
    PathEscape(String),
    #[error("relative path resolves outside all provided roots: {0}")]
    UnresolvedPath(String),
    #[error("invalid relative path: {0}")]
    InvalidRelativePath(String),
    #[error("invalid persisted checkpoint state: {0}")]
    InvalidState(String),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

const STATE_SCHEMA_VERSION: u32 = 1;
const STATE_FILE: &str = "checkpoint-state-v1.json";

#[derive(Clone, Debug, Serialize, Deserialize)]
struct PersistedCheckpointState {
    schema_version: u32,
    #[serde(default)]
    runs: BTreeMap<String, RunCheckpoint>,
    /// run_id -> tool_call_id -> relative_path -> absolute path。
    #[serde(default)]
    paths: BTreeMap<String, BTreeMap<String, BTreeMap<String, PathBuf>>>,
}

impl Default for PersistedCheckpointState {
    fn default() -> Self {
        Self {
            schema_version: STATE_SCHEMA_VERSION,
            runs: BTreeMap::new(),
            paths: BTreeMap::new(),
        }
    }
}

/// 基于 Blob Store 的 Checkpoint / 回滚服务。
///
/// 克隆只复制句柄；元数据原子持久化到 Artifact Store 根目录，Blob 内容仍由
/// `ArtifactStore` 管理。运行时应优先用 [`CheckpointService::open`] 恢复状态。
#[derive(Clone)]
pub struct CheckpointService {
    store: ArtifactStore,
    state: Arc<Mutex<PersistedCheckpointState>>,
    state_path: Arc<PathBuf>,
    persist_lock: Arc<tokio::sync::Mutex<()>>,
}

impl CheckpointService {
    /// 创建空状态服务。生产路径使用 [`Self::open`] 恢复已有状态文件。
    #[cfg(test)]
    pub(crate) fn new(store: ArtifactStore) -> Self {
        let state_path = store.root().join(STATE_FILE);
        Self {
            store,
            state: Arc::new(Mutex::new(PersistedCheckpointState::default())),
            state_path: Arc::new(state_path),
            persist_lock: Arc::new(tokio::sync::Mutex::new(())),
        }
    }

    /// 打开并恢复持久化的 Run→change→blob/path 映射。
    pub async fn open(store: ArtifactStore) -> Result<Self, CheckpointError> {
        let state_path = store.root().join(STATE_FILE);
        let state = match tokio::fs::read(&state_path).await {
            Ok(bytes) => serde_json::from_slice::<PersistedCheckpointState>(&bytes)?,
            Err(source) if source.kind() == std::io::ErrorKind::NotFound => {
                PersistedCheckpointState::default()
            }
            Err(source) => {
                return Err(CheckpointError::Io {
                    context: format!(" while reading {}", state_path.display()),
                    source,
                });
            }
        };
        if state.schema_version != STATE_SCHEMA_VERSION {
            return Err(CheckpointError::InvalidState(format!(
                "unsupported schema version {}",
                state.schema_version
            )));
        }
        Ok(Self {
            store,
            state: Arc::new(Mutex::new(state)),
            state_path: Arc::new(state_path),
            persist_lock: Arc::new(tokio::sync::Mutex::new(())),
        })
    }

    async fn persist(&self, state: &PersistedCheckpointState) -> Result<(), CheckpointError> {
        let bytes = serde_json::to_vec(state)?;
        write_bytes_atomically((*self.state_path).clone(), bytes).await
    }

    /// 写前快照：读取当前内容（若存在）存 Blob，挂到该 tool_call 的 change 记录。
    ///
    /// 同一 `run_id + tool_call_id + relative_path` 已持久化则复用既有快照。
    pub async fn snapshot_before_write(
        &self,
        run_id: &str,
        tool_call_id: &str,
        roots: &[PathBuf],
        relative_path: &str,
    ) -> Result<FileSnapshot, CheckpointError> {
        let serial = self.persist_lock.clone().lock_owned().await;
        let absolute = resolve_within_roots(roots, relative_path).await?;

        if let Some(existing) = self.existing_snapshot(run_id, tool_call_id, relative_path) {
            tracing::debug!(
                run_id = run_id,
                tool_call_id = tool_call_id,
                relative_path = relative_path,
                "snapshot already recorded; reusing"
            );
            return Ok(existing);
        }

        let service = self.clone();
        let run_id = run_id.to_string();
        let tool_call_id = tool_call_id.to_string();
        let relative_path = relative_path.to_string();
        // 即使调用方取消，拿到 blob 引用的任务也要完成状态提交或释放引用。
        tokio::spawn(async move {
            let _serial = serial;
            service
                .record_snapshot(&run_id, &tool_call_id, relative_path, absolute)
                .await
        })
        .await
        .map_err(|source| CheckpointError::Io {
            context: " while recording checkpoint".to_string(),
            source: std::io::Error::other(source),
        })?
    }

    async fn record_snapshot(
        &self,
        run_id: &str,
        tool_call_id: &str,
        relative_path: String,
        absolute: PathBuf,
    ) -> Result<FileSnapshot, CheckpointError> {
        let (existed, bytes, unix_mode) = match tokio::fs::read(&absolute).await {
            Ok(bytes) => (true, bytes, read_unix_mode(&absolute).await),
            Err(source) if source.kind() == std::io::ErrorKind::NotFound => {
                (false, Vec::new(), None)
            }
            Err(source) => {
                return Err(CheckpointError::Io {
                    context: format!(" while reading {}", absolute.display()),
                    source,
                });
            }
        };

        let (pre_blob, pre_hash) = if existed {
            let outcome = self.store.put(&bytes).await?;
            let hash = blake3::hash(&bytes).to_hex().to_string();
            (Some(outcome.id), Some(hash))
        } else {
            (None, None)
        };

        let snapshot = FileSnapshot {
            relative_path,
            existed,
            pre_blob,
            pre_hash,
            unix_mode,
        };

        let mut state = guard(&self.state).clone();
        let run = state
            .runs
            .entry(run_id.to_string())
            .or_insert_with(|| RunCheckpoint {
                run_id: run_id.to_string(),
                created_at_ms: now_ms(),
                head: None,
                changes: Vec::new(),
            });
        if let Some(change) = run
            .changes
            .iter_mut()
            .find(|change| change.tool_call_id == tool_call_id)
        {
            change.files.push(snapshot.clone());
        } else {
            run.changes.push(ChangeRecord {
                tool_call_id: tool_call_id.to_string(),
                files: vec![snapshot.clone()],
            });
        }
        state
            .paths
            .entry(run_id.to_string())
            .or_default()
            .entry(tool_call_id.to_string())
            .or_default()
            .insert(snapshot.relative_path.clone(), absolute);

        if let Err(error) = self.persist(&state).await {
            if let Some(id) = &snapshot.pre_blob {
                if let Err(release_error) = self.store.release(id).await {
                    tracing::warn!(error = %release_error, "checkpoint blob release failed");
                }
            }
            return Err(error);
        }
        *guard(&self.state) = state;

        tracing::debug!(
            run_id = run_id,
            tool_call_id = tool_call_id,
            relative_path = snapshot.relative_path,
            existed,
            "snapshot recorded"
        );
        Ok(snapshot)
    }

    /// 从 Blob 恢复该 call 改过的所有文件，删除新增文件。返回被恢复的快照。
    /// 需要复核工作区边界的调用方使用 `rollback_checked`。
    pub async fn rollback_tool_call(
        &self,
        run_id: &str,
        tool_call_id: &str,
    ) -> Result<Vec<FileSnapshot>, CheckpointError> {
        self.rollback_checked(run_id, Some(tool_call_id), |_, _| Ok(()))
            .await
    }

    /// 恢复整个 run（按 tool_call 逆序）。
    /// 需要复核工作区边界的调用方使用 `rollback_checked`。
    pub async fn rollback_run(&self, run_id: &str) -> Result<Vec<FileSnapshot>, CheckpointError> {
        self.rollback_checked(run_id, None, |_, _| Ok(())).await
    }

    /// 恢复指定 call 或整个 run。持有 checkpoint 状态锁时逐项调用校验函数，
    /// 传入相对路径和记录的写回目标（缺记录时为 None）。任一校验失败即停止恢复。
    pub async fn rollback_checked(
        &self,
        run_id: &str,
        tool_call_id: Option<&str>,
        validate_target: impl Fn(&str, Option<&Path>) -> Result<(), CheckpointError>,
    ) -> Result<Vec<FileSnapshot>, CheckpointError> {
        let plan = {
            let state = guard(&self.state);
            let run = state
                .runs
                .get(run_id)
                .ok_or_else(|| CheckpointError::NotFound(format!("run {run_id}")))?;
            let changes = match tool_call_id {
                Some(id) => std::slice::from_ref(
                    run.changes
                        .iter()
                        .find(|change| change.tool_call_id == id)
                        .ok_or_else(|| {
                            CheckpointError::NotFound(format!("run {run_id} / tool_call {id}"))
                        })?,
                ),
                None => run.changes.as_slice(),
            };
            let paths = state.paths.get(run_id);
            let mut plan = Vec::with_capacity(changes.len());
            for change in changes.iter().rev() {
                let abs_map = paths.and_then(|calls| calls.get(&change.tool_call_id));
                let mut files = Vec::with_capacity(change.files.len());
                for snapshot in &change.files {
                    let target = abs_map
                        .and_then(|paths| paths.get(&snapshot.relative_path))
                        .map(PathBuf::as_path);
                    validate_target(&snapshot.relative_path, target)?;
                    let target = target.ok_or_else(|| {
                        CheckpointError::NotFound(format!(
                            "resolved path for {}",
                            snapshot.relative_path
                        ))
                    })?;
                    files.push((snapshot.clone(), target.to_path_buf()));
                }
                plan.push((change.tool_call_id.clone(), files));
            }
            plan
        };

        let mut restored = Vec::new();
        for (tool_call_id, files) in plan {
            for (snapshot, target) in files.iter().rev() {
                restore_snapshot(&self.store, snapshot, target).await?;
            }
            tracing::debug!(
                tool_call_id = tool_call_id,
                run_id = run_id,
                restored = files.len(),
                "tool call rolled back"
            );
            restored.extend(files.into_iter().map(|(snapshot, _)| snapshot));
        }
        Ok(restored)
    }

    /// 同步快照：返回某 run 的 checkpoint 克隆。
    pub fn list_changes(&self, run_id: &str) -> Option<RunCheckpoint> {
        let state = guard(&self.state);
        state.runs.get(run_id).cloned()
    }

    fn existing_snapshot(
        &self,
        run_id: &str,
        tool_call_id: &str,
        relative_path: &str,
    ) -> Option<FileSnapshot> {
        let state = guard(&self.state);
        state.runs.get(run_id).and_then(|run| {
            run.changes
                .iter()
                .find(|change| change.tool_call_id == tool_call_id)
                .and_then(|change| {
                    change
                        .files
                        .iter()
                        .find(|file| file.relative_path == relative_path)
                        .cloned()
                })
        })
    }
}

/// 在 `roots` 中解析 `relative_path`，返回首个命中的绝对路径。
///
/// 拒绝绝对路径与 `..` 穿越组件；对已存在文件 `canonicalize` 后二次校验仍在
/// root 内，以捕获指向 root 外的 symlink。新文件则取 `canon_root.join(rel)`。
async fn resolve_within_roots(
    roots: &[PathBuf],
    relative_path: &str,
) -> Result<PathBuf, CheckpointError> {
    if relative_path.is_empty() {
        return Err(CheckpointError::InvalidRelativePath("empty".to_string()));
    }
    let relative = Path::new(relative_path);
    for component in relative.components() {
        match component {
            Component::Prefix(_) | Component::RootDir => {
                return Err(CheckpointError::PathEscape(format!(
                    "absolute component in {relative_path:?}"
                )));
            }
            Component::ParentDir => {
                return Err(CheckpointError::PathEscape(format!(
                    "parent traversal in {relative_path:?}"
                )));
            }
            Component::CurDir | Component::Normal(_) => {}
        }
    }

    for root in roots {
        let canonical_root = match tokio::fs::canonicalize(root).await {
            Ok(path) => path,
            Err(_) => continue,
        };
        let candidate = canonical_root.join(relative_path);
        if !candidate.starts_with(&canonical_root) {
            continue;
        }
        let resolved = match tokio::fs::canonicalize(&candidate).await {
            Ok(path) => path,
            Err(source) if source.kind() == std::io::ErrorKind::NotFound => candidate,
            Err(source) => {
                return Err(CheckpointError::Io {
                    context: format!(" while canonicalizing {}", candidate.display()),
                    source,
                });
            }
        };
        if !resolved.starts_with(&canonical_root) {
            continue;
        }
        return Ok(resolved);
    }

    Err(CheckpointError::UnresolvedPath(relative_path.to_string()))
}

/// 从 Blob 恢复单个文件快照。
async fn restore_snapshot(
    store: &ArtifactStore,
    snapshot: &FileSnapshot,
    target: &Path,
) -> Result<(), CheckpointError> {
    if snapshot.existed {
        if let Some(blob) = &snapshot.pre_blob {
            let content = store.get(blob).await?;
            write_bytes_atomically(target.to_path_buf(), content).await?;
        }
        #[cfg(unix)]
        if let Some(mode) = snapshot.unix_mode {
            use std::os::unix::fs::PermissionsExt;
            let _ = tokio::fs::set_permissions(target, std::fs::Permissions::from_mode(mode)).await;
        }
    } else {
        // 写前不存在的文件视为新增：回滚时删除。
        match tokio::fs::remove_file(target).await {
            Ok(()) => {}
            Err(source) if source.kind() == std::io::ErrorKind::NotFound => {}
            Err(source) => {
                return Err(CheckpointError::Io {
                    context: format!(" while removing {}", target.display()),
                    source,
                });
            }
        }
    }
    Ok(())
}

/// 在 blocking 线程上调用 crate 统一的同步原子写（tmp + fsync + rename）。
async fn write_bytes_atomically(path: PathBuf, content: Vec<u8>) -> Result<(), CheckpointError> {
    let context = format!(" while writing {}", path.display());
    tokio::task::spawn_blocking(move || atomic_write_bytes(&path, &content))
        .await
        .unwrap_or_else(|join| Err(std::io::Error::other(join)))
        .map_err(|source| CheckpointError::Io { context, source })
}

#[cfg(unix)]
async fn read_unix_mode(path: &Path) -> Option<u32> {
    use std::os::unix::fs::PermissionsExt;
    tokio::fs::metadata(path)
        .await
        .ok()
        .map(|metadata| metadata.permissions().mode())
}

#[cfg(not(unix))]
async fn read_unix_mode(_path: &Path) -> Option<u32> {
    None
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

/// 获取 `std::sync::Mutex` 的守卫，从中毒状态恢复（不使用 unwrap/expect）。
fn guard<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poison| poison.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_TEMP: AtomicU64 = AtomicU64::new(1);

    fn temp_root(name: &str) -> PathBuf {
        let unique = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "pawork-checkpoint-{}-{unique}-{name}",
            std::process::id()
        ))
    }

    fn cleanup(root: &Path) {
        let _ = std::fs::remove_dir_all(root);
    }

    struct Harness {
        ws: PathBuf,
        store_dir: PathBuf,
        store: ArtifactStore,
    }

    impl Harness {
        async fn new(name: &str) -> Self {
            let ws = temp_root(&format!("ws-{name}"));
            let store_dir = temp_root(&format!("store-{name}"));
            std::fs::create_dir_all(&ws).expect("create ws");
            let store = ArtifactStore::open(&store_dir).await.expect("open store");
            Self {
                ws,
                store_dir,
                store,
            }
        }

        fn roots(&self) -> Vec<PathBuf> {
            vec![self.ws.clone()]
        }

        async fn shutdown(self) {
            let _ = self.store.shutdown().await;
            cleanup(&self.store_dir);
            cleanup(&self.ws);
        }
    }

    #[tokio::test]
    async fn rollback_restores_original_content() {
        let h = Harness::new("restore").await;
        let svc = CheckpointService::new(h.store.clone());
        let target = h.ws.join("file.txt");
        std::fs::write(&target, b"original").expect("write");

        let snap = svc
            .snapshot_before_write("run1", "tc1", &h.roots(), "file.txt")
            .await
            .expect("snapshot");
        assert!(snap.existed);
        assert!(snap.pre_blob.is_some());
        assert!(snap.pre_hash.is_some());

        std::fs::write(&target, b"CHANGED BY TOOL").expect("overwrite");
        let restored = svc
            .rollback_tool_call("run1", "tc1")
            .await
            .expect("rollback");
        assert_eq!(restored.len(), 1);
        assert_eq!(std::fs::read(&target).expect("read"), b"original");
        h.shutdown().await;
    }

    #[tokio::test]
    async fn rollback_restores_deleted_file() {
        let h = Harness::new("delete").await;
        let svc = CheckpointService::new(h.store.clone());
        let target = h.ws.join("del.txt");
        std::fs::write(&target, b"keep me").expect("write");

        svc.snapshot_before_write("run", "tc", &h.roots(), "del.txt")
            .await
            .expect("snapshot");
        std::fs::remove_file(&target).expect("tool deletes");
        assert!(!target.exists());

        svc.rollback_tool_call("run", "tc").await.expect("rollback");
        assert!(target.exists());
        assert_eq!(std::fs::read(&target).expect("read"), b"keep me");
        h.shutdown().await;
    }

    #[tokio::test]
    async fn rollback_removes_newly_created_file() {
        let h = Harness::new("new").await;
        let svc = CheckpointService::new(h.store.clone());
        let target = h.ws.join("new.txt");
        assert!(!target.exists());

        let snap = svc
            .snapshot_before_write("run", "tc", &h.roots(), "new.txt")
            .await
            .expect("snapshot");
        assert!(!snap.existed);
        assert!(snap.pre_blob.is_none());

        std::fs::write(&target, b"created").expect("tool creates");
        assert!(target.exists());

        svc.rollback_tool_call("run", "tc").await.expect("rollback");
        assert!(!target.exists(), "new file should be removed on rollback");
        h.shutdown().await;
    }

    #[tokio::test]
    async fn rollback_removes_newly_created_nested_file() {
        let h = Harness::new("nested").await;
        let svc = CheckpointService::new(h.store.clone());
        let target = h.ws.join("sub").join("deep").join("new.txt");

        svc.snapshot_before_write("run", "tc", &h.roots(), "sub/deep/new.txt")
            .await
            .expect("snapshot");
        std::fs::create_dir_all(target.parent().expect("parent")).expect("mkdir");
        std::fs::write(&target, b"nested").expect("create");
        assert!(target.exists());

        svc.rollback_tool_call("run", "tc").await.expect("rollback");
        assert!(!target.exists());
        h.shutdown().await;
    }

    #[tokio::test]
    async fn rollback_run_restores_all_tool_calls_in_reverse() {
        let h = Harness::new("run").await;
        let svc = CheckpointService::new(h.store.clone());
        let a = h.ws.join("a.txt");
        let b = h.ws.join("b.txt");
        std::fs::write(&a, b"A0").expect("write a");
        std::fs::write(&b, b"B0").expect("write b");

        svc.snapshot_before_write("run", "tc1", &h.roots(), "a.txt")
            .await
            .expect("snap a");
        std::fs::write(&a, b"A1").expect("change a");
        svc.snapshot_before_write("run", "tc2", &h.roots(), "b.txt")
            .await
            .expect("snap b");
        std::fs::write(&b, b"B1").expect("change b");

        let restored = svc.rollback_run("run").await.expect("rollback_run");
        assert_eq!(restored.len(), 2);
        assert_eq!(std::fs::read(&a).expect("read a"), b"A0");
        assert_eq!(std::fs::read(&b).expect("read b"), b"B0");
        h.shutdown().await;
    }

    #[tokio::test]
    async fn rollback_missing_recorded_path_is_not_found() {
        let h = Harness::new("missing-path").await;
        let svc = CheckpointService::new(h.store.clone());
        let target = h.ws.join("orphan.txt");
        std::fs::write(&target, b"original").expect("write");
        svc.snapshot_before_write("run", "tc", &h.roots(), "orphan.txt")
            .await
            .expect("snapshot");
        {
            let mut state = guard(&svc.state);
            state.paths.clear();
        }
        std::fs::write(&target, b"changed").expect("overwrite");
        let err = svc.rollback_tool_call("run", "tc").await.unwrap_err();
        assert!(matches!(err, CheckpointError::NotFound(_)));
        assert_eq!(std::fs::read(&target).expect("read"), b"changed");
        h.shutdown().await;
    }

    #[tokio::test]
    async fn rollback_run_missing_run_is_not_found() {
        let h = Harness::new("missing").await;
        let svc = CheckpointService::new(h.store.clone());
        let err = svc.rollback_run("nope").await.unwrap_err();
        assert!(matches!(err, CheckpointError::NotFound(_)));
        h.shutdown().await;
    }

    #[tokio::test]
    async fn same_tool_call_id_is_isolated_by_run() {
        let h = Harness::new("run-isolation").await;
        let svc = CheckpointService::new(h.store.clone());
        let first = h.ws.join("first.txt");
        let second = h.ws.join("second.txt");
        std::fs::write(&first, b"first-original").expect("write first");
        std::fs::write(&second, b"second-original").expect("write second");

        svc.snapshot_before_write("run-a", "shared-call", &h.roots(), "first.txt")
            .await
            .expect("snapshot first");
        svc.snapshot_before_write("run-b", "shared-call", &h.roots(), "second.txt")
            .await
            .expect("snapshot second");
        std::fs::write(&first, b"first-changed").expect("change first");
        std::fs::write(&second, b"second-changed").expect("change second");

        svc.rollback_tool_call("run-a", "shared-call")
            .await
            .expect("rollback run-a");
        assert_eq!(std::fs::read(&first).unwrap(), b"first-original");
        assert_eq!(std::fs::read(&second).unwrap(), b"second-changed");
        h.shutdown().await;
    }

    #[tokio::test]
    async fn persisted_mapping_reopens_and_rolls_back() {
        let h = Harness::new("restart-mapping").await;
        let target = h.ws.join("persisted.txt");
        std::fs::write(&target, b"before-crash").expect("write original");
        {
            let svc = CheckpointService::open(h.store.clone())
                .await
                .expect("open first service");
            svc.snapshot_before_write("run", "call", &h.roots(), "persisted.txt")
                .await
                .expect("snapshot");
        }
        std::fs::write(&target, b"after-crash").expect("change file");

        let recovered = CheckpointService::open(h.store.clone())
            .await
            .expect("reopen checkpoint state");
        assert_eq!(recovered.list_changes("run").unwrap().changes.len(), 1);
        recovered
            .rollback_tool_call("run", "call")
            .await
            .expect("rollback after reopen");
        assert_eq!(std::fs::read(&target).unwrap(), b"before-crash");
        h.shutdown().await;
    }

    #[tokio::test]
    async fn snapshot_retry_persists_after_state_write_failure() {
        let h = Harness::new("persist-retry").await;
        let svc = CheckpointService::open(h.store.clone()).await.unwrap();
        let state_path = h.store_dir.join(STATE_FILE);
        let target = h.ws.join("f.txt");
        std::fs::write(&target, b"original").unwrap();
        std::fs::create_dir(&state_path).unwrap();

        let error = svc
            .snapshot_before_write("run", "call", &h.roots(), "f.txt")
            .await
            .unwrap_err();
        assert!(matches!(error, CheckpointError::Io { .. }));
        assert!(svc.list_changes("run").is_none());
        std::fs::remove_dir(&state_path).unwrap();

        let snapshot = svc
            .snapshot_before_write("run", "call", &h.roots(), "f.txt")
            .await
            .expect("retry snapshot");
        let recovered = CheckpointService::open(h.store.clone()).await.unwrap();
        std::fs::write(&target, b"changed").unwrap();
        recovered
            .rollback_tool_call("run", "call")
            .await
            .expect("retry must provide a durable rollback point");
        assert_eq!(std::fs::read(&target).unwrap(), b"original");
        let blob = snapshot.pre_blob.unwrap();
        assert_eq!(h.store.metadata(&blob).await.unwrap().ref_count, 1);
        h.shutdown().await;
    }

    #[tokio::test]
    async fn snapshot_dedupes_same_path_in_call() {
        let h = Harness::new("dedupe").await;
        let svc = CheckpointService::new(h.store.clone());
        std::fs::write(h.ws.join("f.txt"), b"x").expect("write");

        let roots = h.roots();
        let (first, second) = tokio::join!(
            svc.snapshot_before_write("run", "tc", &roots, "f.txt"),
            svc.snapshot_before_write("run", "tc", &roots, "f.txt"),
        );
        let first = first.expect("first");
        let second = second.expect("second");
        assert_eq!(first, second);

        let cp = svc.list_changes("run").expect("list");
        assert_eq!(cp.changes.len(), 1);
        assert_eq!(cp.changes[0].files.len(), 1);

        let blob = first.pre_blob.expect("existing file has pre_blob");
        assert_eq!(
            h.store.metadata(&blob).await.expect("metadata").ref_count,
            1,
            "dedupe path must not leak an extra blob ref"
        );

        svc.rollback_tool_call("run", "tc").await.expect("rollback");
        assert_eq!(std::fs::read(h.ws.join("f.txt")).expect("read"), b"x");
        assert_eq!(h.store.release(&blob).await.expect("release"), 0);
        let report = h.store.gc().await.expect("gc");
        assert_eq!(report.deleted, 1);
        assert!(!h.store.blob_path(&blob).exists(), "gc must reclaim blob");
        h.shutdown().await;
    }

    #[tokio::test]
    async fn rejects_parent_traversal_and_absolute_path() {
        let h = Harness::new("escape").await;
        let svc = CheckpointService::new(h.store.clone());

        let err = svc
            .snapshot_before_write("run", "tc", &h.roots(), "../escape.txt")
            .await
            .unwrap_err();
        assert!(matches!(err, CheckpointError::PathEscape(_)));

        let err = svc
            .snapshot_before_write("run", "tc", &h.roots(), "/etc/passwd")
            .await
            .unwrap_err();
        assert!(matches!(err, CheckpointError::PathEscape(_)));
        h.shutdown().await;
    }

    #[tokio::test]
    async fn unresolved_relative_path_outside_roots() {
        let h = Harness::new("unresolved").await;
        let svc = CheckpointService::new(h.store.clone());
        // 唯一 root 不存在时无法 canonicalize -> UnresolvedPath。
        let bogus_roots = vec![temp_root("does-not-exist")];
        let err = svc
            .snapshot_before_write("run", "tc", &bogus_roots, "f.txt")
            .await
            .unwrap_err();
        assert!(matches!(err, CheckpointError::UnresolvedPath(_)));
        h.shutdown().await;
    }

    #[tokio::test]
    async fn snapshots_serialize_round_trip() {
        let h = Harness::new("serde").await;
        let svc = CheckpointService::new(h.store.clone());
        std::fs::write(h.ws.join("f.txt"), b"hello").expect("write");

        let snap = svc
            .snapshot_before_write("run", "tc", &h.roots(), "f.txt")
            .await
            .expect("snapshot");
        let checkpoint = svc.list_changes("run").expect("list");

        let json = serde_json::to_string(&checkpoint).expect("serialize");
        let back: RunCheckpoint = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(back, checkpoint);
        assert_eq!(back.changes[0].files[0].pre_blob, snap.pre_blob);
        assert_eq!(back.changes[0].files[0].pre_hash, snap.pre_hash);
        h.shutdown().await;
    }
}
