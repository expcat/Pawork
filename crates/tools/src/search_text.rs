//! `search_text` 工具。
//!
//! 固定串/正则匹配、文件过滤(glob)、ignore 规则、结果限制、上下文行、Unicode。

use std::io::Read;
use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use globset::GlobSet;
use ignore::WalkBuilder;
use pawork_domain::AgentTool;
use pawork_domain::ToolError;
use pawork_domain::ToolEventSink;
use pawork_domain::ToolExecutionContext;
use pawork_domain::ToolRequest;
use pawork_domain::ToolResult;
use pawork_domain::{
    CancellationToken, ContentPart, TextContent, ToolCapability, ToolDescriptor, ToolHosting,
    ToolKind, WorkspaceId,
};
use pawork_workspace::WorkspaceService;
use regex::Regex;
use serde_json::{json, Value};

use crate::common::opt_bool;
use crate::common::opt_u64;
use crate::common::require_str;
use crate::common::resolve_write_rel;
use crate::common::workspace_roots;
use crate::common::BuiltinToolError;

const DEFAULT_MAX_RESULTS: u64 = 100;
const DEFAULT_CONTEXT_LINES: u64 = 2;
const MAX_OUTPUT_BYTES: u64 = 256 * 1024;

/// 单文件读取上限（R-14）：超过即跳过并在 metadata 计数报告——超限
/// 文件不得完整装入内存，搜索结果对其不完整，经 `skipped_oversize`
/// 与 `truncated` 如实可见，不冒充完整搜索。
const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;

/// `search_text` 工具。
#[derive(Clone)]
pub struct SearchTextTool {
    workspaces: WorkspaceService,
}

impl SearchTextTool {
    pub fn new(workspaces: WorkspaceService) -> Self {
        Self { workspaces }
    }
}

#[async_trait]
impl AgentTool for SearchTextTool {
    fn descriptor(&self) -> ToolDescriptor {
        ToolDescriptor {
            name: "search_text".into(),
            description: "Search text (fixed string or regex) across workspace files, respecting ignore rules, with context lines.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "pattern": { "type": "string" },
                    "is_regex": { "type": "boolean" },
                    "glob": { "type": "string" },
                    "max_results": { "type": "integer", "minimum": 1 },
                    "context_lines": { "type": "integer", "minimum": 0 },
                    "case_sensitive": { "type": "boolean" }
                },
                "required": ["pattern"]
            }),
            capability: ToolCapability::ReadOnly,
            kind: ToolKind::ClientFunction,
            hosting: ToolHosting::Local,
            capabilities: Vec::new(),
            requires_approval: false,
            read_only: true,
            supports_concurrency: true,
            default_timeout_ms: Some(15_000),
            max_output_bytes: MAX_OUTPUT_BYTES,
            allowed_in_untrusted_workspace: true,
        }
    }

    async fn execute(
        &self,
        request: ToolRequest,
        context: ToolExecutionContext,
        _sink: &dyn ToolEventSink,
        cancel: CancellationToken,
    ) -> Result<ToolResult, ToolError> {
        let service = self.workspaces.clone();
        let workspace_id = context.workspace_id;
        let input = request.input;
        let result =
            tokio::task::spawn_blocking(move || search(&service, &workspace_id, &input, &cancel))
                .await
                .map_err(|error| ToolError {
                    kind: pawork_domain::ToolErrorKind::Internal,
                    message: format!("search_text worker failed: {error}"),
                    retryable: false,
                    retry_after_ms: None,
                })?;
        match result {
            Ok(result) => Ok(result),
            Err(SearchTextError::Cancelled) => Err(ToolError::cancelled("search_text cancelled")),
            Err(error) => Err(BuiltinToolError::from(error).into()),
        }
    }
}

fn search(
    service: &WorkspaceService,
    workspace_id: &WorkspaceId,
    input: &Value,
    cancel: &CancellationToken,
) -> Result<ToolResult, SearchTextError> {
    search_inner(service, workspace_id, input, cancel, MAX_FILE_BYTES)
}

fn search_inner(
    service: &WorkspaceService,
    workspace_id: &WorkspaceId,
    input: &Value,
    cancel: &CancellationToken,
    max_file_bytes: u64,
) -> Result<ToolResult, SearchTextError> {
    if cancel.is_cancelled() {
        return Err(SearchTextError::Cancelled);
    }
    let pattern = require_str(input, "pattern")?;
    let is_regex = opt_bool(input, "is_regex")?.unwrap_or(false);
    let glob = crate::common::opt_str(input, "glob")?;
    let max_results = opt_u64(input, "max_results")?.unwrap_or(DEFAULT_MAX_RESULTS) as usize;
    let context_lines = opt_u64(input, "context_lines")?.unwrap_or(DEFAULT_CONTEXT_LINES) as usize;
    let case_sensitive = opt_bool(input, "case_sensitive")?.unwrap_or(true);

    let roots = workspace_roots(service, workspace_id)?;
    if roots.is_empty() {
        return Err(SearchTextError::Common(BuiltinToolError::Other(
            "workspace has no roots".into(),
        )));
    }

    let glob_set = match glob.as_deref() {
        Some(pattern) if !pattern.is_empty() => Some(build_glob_set(pattern)?),
        _ => None,
    };

    let matcher = build_matcher(&pattern, is_regex, case_sensitive)?;

    let mut matches = Vec::new();
    let mut budget = MAX_OUTPUT_BYTES as usize;
    let mut truncated = false;
    let mut visited = 0usize;
    let mut skipped_oversize = 0usize;

    for root in &roots {
        let walker = WalkBuilder::new(root)
            .hidden(false)
            .follow_links(false)
            .ignore(true)
            .git_ignore(true)
            .git_exclude(true)
            .build();
        for entry in walker {
            visited += 1;
            if visited % 64 == 0 && cancel.is_cancelled() {
                return Err(SearchTextError::Cancelled);
            }
            if matches.len() >= max_results {
                truncated = true;
                break;
            }
            let entry = entry?;
            let Some(ft) = entry.file_type() else {
                continue;
            };
            if !ft.is_file() {
                continue;
            }
            let path = entry.path();
            let rel = match path.strip_prefix(root) {
                Ok(rel) => rel,
                Err(_) => continue,
            };
            if let Some(set) = &glob_set {
                if !set.is_match(rel) && !set.is_match(path) {
                    continue;
                }
            }
            let rel_str = rel.to_string_lossy();
            let Ok(absolute) = resolve_write_rel(std::slice::from_ref(root), rel_str.as_ref())
            else {
                continue;
            };
            if cancel.is_cancelled() {
                return Err(SearchTextError::Cancelled);
            }
            let Ok(file) = std::fs::File::open(&absolute) else {
                continue;
            };
            let oversize = file
                .metadata()
                .map(|meta| meta.len() > max_file_bytes)
                .unwrap_or(false);
            if oversize {
                skipped_oversize += 1;
                continue;
            }
            // 元数据检查后文件仍可能增长；实际读取也必须有硬上限。
            let mut bytes = Vec::new();
            if file
                .take(max_file_bytes.saturating_add(1))
                .read_to_end(&mut bytes)
                .is_err()
            {
                continue;
            }
            if bytes.len() as u64 > max_file_bytes {
                skipped_oversize += 1;
                continue;
            }
            if let Ok(text) = String::from_utf8(bytes) {
                // matches.join("\n") 在匹配块之间插入一个字节。
                let separator_bytes = usize::from(!matches.is_empty());
                let mut file_budget = budget.saturating_sub(separator_bytes);
                let (emitted, budget_exhausted) = scan_file(
                    rel,
                    &text,
                    &matcher,
                    context_lines,
                    &mut file_budget,
                    cancel,
                )?;
                if let Some(emitted) = emitted {
                    if separator_bytes > budget {
                        truncated = true;
                        break;
                    }
                    budget = file_budget;
                    matches.push(emitted);
                }
                if budget_exhausted || matches.len() >= max_results {
                    truncated = true;
                    break;
                }
            }
        }
        if truncated {
            break;
        }
    }

    let truncated = truncated || skipped_oversize > 0;
    let body = matches.join("\n");
    let metadata = json!({
        "pattern": pattern,
        "is_regex": is_regex,
        "matches": matches.len(),
        "truncated": truncated,
        "skipped_oversize": skipped_oversize,
    });
    Ok(ToolResult {
        content: vec![ContentPart::Text(TextContent { text: body })],
        artifacts: Vec::new(),
        metadata,
        truncated,
        success: true,
        error: None,
    })
}

/// 构造正则或固定串匹配器（返回共享匹配器）。
enum Matcher {
    Regex(Regex),
    Fixed {
        needle: String,
        /// 仅 `case_sensitive=false`：行与 needle 同折为小写后比较。
        fold_case: bool,
    },
}

fn build_matcher(
    pattern: &str,
    is_regex: bool,
    case_sensitive: bool,
) -> Result<Arc<Matcher>, SearchTextError> {
    let matcher = if is_regex {
        let mut builder = regex::RegexBuilder::new(pattern);
        builder.case_insensitive(!case_sensitive);
        Matcher::Regex(
            builder
                .build()
                .map_err(|e| SearchTextError::InvalidInput(format!("invalid regex: {e}")))?,
        )
    } else {
        Matcher::Fixed {
            needle: if case_sensitive {
                pattern.to_string()
            } else {
                pattern.to_lowercase()
            },
            fold_case: !case_sensitive,
        }
    };
    Ok(Arc::new(matcher))
}

fn build_glob_set(pattern: &str) -> Result<GlobSet, SearchTextError> {
    let mut builder = globset::GlobSetBuilder::new();
    for piece in pattern.split(',') {
        let piece = piece.trim();
        if !piece.is_empty() {
            builder.add(
                globset::Glob::new(piece)
                    .map_err(|e| SearchTextError::InvalidInput(format!("invalid glob: {e}")))?,
            );
        }
    }
    builder
        .build()
        .map_err(|e| SearchTextError::InvalidInput(format!("invalid glob: {e}")))
}

/// 扫描单个文件，返回格式化输出（路径:行号:内容 + 上下文）及输出预算
/// 是否中途耗尽；耗尽时该文件未扫完，调用方须标记 `truncated`。
fn scan_file(
    rel: &Path,
    text: &str,
    matcher: &Matcher,
    context_lines: usize,
    budget: &mut usize,
    cancel: &CancellationToken,
) -> Result<(Option<String>, bool), SearchTextError> {
    let lines: Vec<&str> = text.lines().collect();
    let rel_str = rel.display().to_string();
    let mut out = String::new();
    let mut matched_any = false;
    for (idx, line) in lines.iter().enumerate() {
        if idx % 256 == 0 && cancel.is_cancelled() {
            return Err(SearchTextError::Cancelled);
        }
        let hit = match matcher {
            Matcher::Fixed {
                needle,
                fold_case: true,
            } => !needle.is_empty() && line.to_lowercase().contains(needle.as_str()),
            Matcher::Fixed {
                needle,
                fold_case: false,
            } => !needle.is_empty() && line.contains(needle.as_str()),
            Matcher::Regex(re) => re.is_match(line),
        };
        if !hit {
            continue;
        }
        matched_any = true;
        let start = idx.saturating_sub(context_lines);
        let end = idx
            .saturating_add(context_lines)
            .min(lines.len().saturating_sub(1));
        for (c, line_text) in lines.iter().enumerate().take(end + 1).skip(start) {
            let marker = if c == idx { "" } else { "  > " };
            let entry = format!("{rel_str}:{}:{}{line}\n", c + 1, marker, line = line_text);
            if entry.len() > *budget {
                return Ok((Some(out), true));
            }
            *budget -= entry.len();
            out.push_str(&entry);
        }
    }
    Ok((matched_any.then_some(out), false))
}

#[derive(Debug, thiserror::Error)]
pub enum SearchTextError {
    #[error(transparent)]
    Common(#[from] BuiltinToolError),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Ignore(#[from] ignore::Error),
    #[error("invalid input: {0}")]
    InvalidInput(String),
    #[error("search cancelled")]
    Cancelled,
}

impl From<SearchTextError> for BuiltinToolError {
    fn from(error: SearchTextError) -> Self {
        match error {
            SearchTextError::Common(common) => common,
            SearchTextError::Io(io) => BuiltinToolError::Io(io),
            SearchTextError::Ignore(e) => BuiltinToolError::Other(e.to_string()),
            SearchTextError::InvalidInput(detail) => BuiltinToolError::InvalidField {
                field: "pattern",
                detail,
            },
            SearchTextError::Cancelled => BuiltinToolError::Other("search_text cancelled".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pawork_domain::ToolErrorKind;
    use pawork_domain::WorkspaceId;
    use std::fs;
    use std::sync::atomic::AtomicU64;
    use std::sync::atomic::Ordering;

    static NEXT: AtomicU64 = AtomicU64::new(1);

    fn temp_root(name: &str) -> tempfile::TempDir {
        tempfile::Builder::new()
            .prefix(&format!(
                "pawork-search-{}-{}-{name}-",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ))
            .tempdir()
            .expect("create temp dir")
    }

    fn make_service() -> (
        WorkspaceService,
        WorkspaceId,
        std::path::PathBuf,
        tempfile::TempDir,
    ) {
        let ws_dir = temp_root("ws");
        let root = ws_dir.path().to_path_buf();
        let service = WorkspaceService::new();
        let id = WorkspaceId::from("ws-1");
        service
            .add(id.clone(), "demo", [root.clone()])
            .expect("add");
        (service, id, root, ws_dir)
    }

    #[test]
    fn fixed_string_match_with_context() {
        let (service, id, root, _ws_dir) = make_service();
        fs::write(root.join("a.rs"), "alpha\nbeta\ngamma\nbeta\n").unwrap();
        let res = search(
            &service,
            &id,
            &json!({"pattern": "beta", "context_lines": 1}),
            &CancellationToken::new(),
        )
        .expect("search");
        assert!(res.success);
        let text = match &res.content[0] {
            ContentPart::Text(t) => &t.text,
            _ => panic!("text"),
        };
        assert!(text.contains("a.rs:2:beta"));
        assert!(text.contains("a.rs:1:"));
        assert!(text.contains("a.rs:3:"));
    }

    #[test]
    fn regex_match() {
        let (service, id, root, _ws_dir) = make_service();
        fs::write(root.join("b.txt"), "foo123bar\nqux\n").unwrap();
        let res = search(
            &service,
            &id,
            &json!({"pattern": "[0-9]+", "is_regex": true, "context_lines": 0}),
            &CancellationToken::new(),
        )
        .expect("search");
        let text = match &res.content[0] {
            ContentPart::Text(t) => &t.text,
            _ => panic!("text"),
        };
        assert!(text.contains("b.txt:1:foo123bar"));
        assert!(!text.contains("qux"));
    }

    #[test]
    fn glob_filter_applies() {
        let (service, id, root, _ws_dir) = make_service();
        fs::write(root.join("a.rs"), "target\n").unwrap();
        fs::write(root.join("b.txt"), "target\n").unwrap();
        let res = search(
            &service,
            &id,
            &json!({"pattern": "target", "glob": "*.rs", "context_lines": 0}),
            &CancellationToken::new(),
        )
        .expect("search");
        let text = match &res.content[0] {
            ContentPart::Text(t) => &t.text,
            _ => panic!("text"),
        };
        assert!(text.contains("a.rs"));
        assert!(!text.contains("b.txt"));
    }

    #[test]
    fn invalid_regex_returns_invalid_input() {
        let (service, id, _root, _ws_dir) = make_service();
        let err = search(
            &service,
            &id,
            &json!({"pattern": "[", "is_regex": true}),
            &CancellationToken::new(),
        )
        .unwrap_err();
        let error: ToolError = BuiltinToolError::from(err).into();
        assert_eq!(error.kind, ToolErrorKind::InvalidInput);
    }

    #[test]
    fn cancelled_search_stops_before_traversal() {
        let (service, id, _root, _ws_dir) = make_service();
        let cancel = CancellationToken::new();
        cancel.cancel();
        let error = search(&service, &id, &json!({"pattern": "x"}), &cancel).unwrap_err();
        assert!(matches!(error, SearchTextError::Cancelled));
    }

    #[test]
    fn oversize_file_is_skipped_and_reported() {
        // R-14：超过单文件上限的文件不得完整装入内存——跳过并如实报告，
        // 结果不冒充完整搜索；未超限文件不受影响。
        let (service, id, root, _ws_dir) = make_service();
        let mut big = "x".repeat(256);
        big.push_str("needle\n");
        fs::write(root.join("big.log"), big).unwrap();
        fs::write(root.join("small.txt"), "needle\n").unwrap();
        let res = search_inner(
            &service,
            &id,
            &json!({"pattern": "needle", "context_lines": 0}),
            &CancellationToken::new(),
            64,
        )
        .expect("search");
        let text = match &res.content[0] {
            ContentPart::Text(t) => t.text.as_str(),
            _ => panic!("text"),
        };
        assert!(text.contains("small.txt"), "{text}");
        assert!(!text.contains("big.log"), "{text}");
        assert!(res.truncated, "跳过文件必须标记结果不完整");
        assert_eq!(res.metadata["skipped_oversize"], json!(1));
    }

    #[test]
    fn fixed_string_case_sensitivity_follows_the_flag() {
        let (service, id, root, _ws_dir) = make_service();
        fs::write(root.join("upper.txt"), "Needle here\n").unwrap();
        fs::write(root.join("lower.txt"), "needle here\n").unwrap();

        // 默认大小写敏感：只命中原样大小写；超大 context_lines 不得溢出。
        let res = search(
            &service,
            &id,
            &json!({"pattern": "Needle", "context_lines": u64::MAX}),
            &CancellationToken::new(),
        )
        .expect("case-sensitive search");
        assert_eq!(res.metadata["matches"], json!(1), "默认必须大小写敏感");
        let text = match &res.content[0] {
            ContentPart::Text(t) => t.text.as_str(),
            _ => panic!("text"),
        };
        assert!(text.contains("upper.txt:1:Needle here"), "{text}");
        assert!(!text.contains("lower.txt"), "{text}");

        let res = search(
            &service,
            &id,
            &json!({"pattern": "NEEDLE", "case_sensitive": false, "context_lines": 0}),
            &CancellationToken::new(),
        )
        .expect("case-insensitive search");
        assert_eq!(
            res.metadata["matches"],
            json!(2),
            "显式不敏感应命中两个文件"
        );
    }

    #[test]
    fn output_budget_exhaustion_marks_truncated() {
        let (service, id, root, _ws_dir) = make_service();
        // 每行约 2 KiB，200 行命中远超 256 KiB 输出预算。
        let line = format!("{}needle\n", "x".repeat(2000));
        fs::write(root.join("big.log"), line.repeat(200)).unwrap();
        let res = search(
            &service,
            &id,
            &json!({"pattern": "needle", "context_lines": 0}),
            &CancellationToken::new(),
        )
        .expect("search");
        assert!(res.truncated, "输出预算耗尽必须标记结果不完整");
        assert_eq!(res.metadata["truncated"], json!(true));
        assert_eq!(res.metadata["matches"], json!(1));
        let text = match &res.content[0] {
            ContentPart::Text(t) => t.text.as_str(),
            _ => panic!("text"),
        };
        assert!(text.len() <= MAX_OUTPUT_BYTES as usize);

        // 两个匹配块各占一半预算，文件间换行使完整输出超限 1 字节。
        let line = "x".repeat(MAX_OUTPUT_BYTES as usize / 2 - "a:1:\n".len());
        for name in ["a", "b"] {
            fs::write(root.join(name), &line).unwrap();
        }
        let res = search(
            &service,
            &id,
            &json!({"pattern": "x", "glob": "a,b", "context_lines": 0}),
            &CancellationToken::new(),
        )
        .expect("search across files");
        let ContentPart::Text(text) = &res.content[0] else {
            panic!("expected text");
        };
        assert!(
            text.text.len() <= MAX_OUTPUT_BYTES as usize,
            "cross-file output was {} bytes",
            text.text.len()
        );
        assert!(res.truncated);
        assert_eq!(res.metadata["truncated"], json!(true));
    }

    #[cfg(unix)]
    #[test]
    fn skips_symlink_escape_and_git_internals() {
        let (service, id, root, _ws_dir) = make_service();
        let outside = temp_root("outside");
        fs::write(outside.path().join("secret.txt"), "unique-search-secret\n").unwrap();
        std::os::unix::fs::symlink(outside.path().join("secret.txt"), root.join("auth-link"))
            .unwrap();
        std::os::unix::fs::symlink("/etc", root.join("etc-link")).unwrap();
        fs::create_dir_all(root.join(".git")).unwrap();
        fs::write(root.join(".git/config"), "unique-git-secret\n").unwrap();
        fs::write(root.join("ok.txt"), "unique-search-secret\n").unwrap();

        let res = search(
            &service,
            &id,
            &json!({"pattern": "unique-search-secret", "context_lines": 0}),
            &CancellationToken::new(),
        )
        .expect("search");
        let text = match &res.content[0] {
            ContentPart::Text(t) => t.text.as_str(),
            _ => panic!("text"),
        };
        assert!(text.contains("ok.txt"), "{text}");
        assert!(!text.contains("auth-link"), "{text}");
        assert!(!text.contains("etc-link"), "{text}");
        assert!(
            !text.contains(&outside.path().display().to_string()),
            "{text}"
        );

        let res = search(
            &service,
            &id,
            &json!({"pattern": "unique-git-secret", "context_lines": 0}),
            &CancellationToken::new(),
        )
        .expect("search");
        let text = match &res.content[0] {
            ContentPart::Text(t) => t.text.as_str(),
            _ => panic!("text"),
        };
        assert!(!text.contains("unique-git-secret"), "{text}");
        assert!(!text.contains(".git"), "{text}");
    }
}
