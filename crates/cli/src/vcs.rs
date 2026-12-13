//! `pawork diff` / `pawork rollback`。

use std::io::{self, IsTerminal, Write};

use pawork_app::{render_session_diff, AppCore, CheckpointSummary};
use tokio::io::{AsyncBufReadExt, BufReader};

use crate::CliError;

pub async fn run_diff(
    core: &AppCore,
    session: Option<String>,
    page: Option<usize>,
    json: bool,
) -> Result<(), CliError> {
    let session = crate::sessions::resolve_session(core, session.as_deref()).await?;
    let mut diff = core.session_diff(&session).await?;
    if let Some(page) = page {
        let paged = pawork_app::paginate_diff(std::mem::take(&mut diff.files), page, 10);
        diff.files = paged.files;
        if json {
            if let Some(git) = &diff.git {
                eprintln!(
                    "git {} dirty={} worktree={}",
                    git.branch,
                    git.dirty_files,
                    git.work_dir.display()
                );
            }
            println!(
                "{}",
                serde_json::json!({
                    "session_id": diff.session_id,
                    "page": paged.page,
                    "page_size": paged.page_size,
                    "total_files": paged.total_files,
                    "files": diff.files,
                    "git": diff.git,
                })
            );
            return Ok(());
        }
    } else if json {
        if let Some(git) = &diff.git {
            eprintln!(
                "git {} dirty={} worktree={}",
                git.branch,
                git.dirty_files,
                git.work_dir.display()
            );
        }
        println!(
            "{}",
            serde_json::to_string(&diff).map_err(|error| CliError::Turn(error.to_string()))?
        );
        return Ok(());
    }
    if let Some(git) = &diff.git {
        eprintln!(
            "git {}  {} dirty  {}",
            git.branch,
            git.dirty_files,
            git.work_dir.display()
        );
    }
    let text = render_session_diff(&diff);
    if text.is_empty() {
        eprintln!("(no session changes)");
        return Ok(());
    }
    println!("{text}");
    Ok(())
}

pub async fn run_rollback(
    core: &AppCore,
    checkpoint: Option<String>,
    session: Option<String>,
    yes: bool,
    json: bool,
) -> Result<(), CliError> {
    let session = crate::sessions::resolve_session(core, session.as_deref()).await?;
    let listed = core.list_checkpoints(&session).await?;
    let spec = match checkpoint {
        Some(id) => id,
        None if json || !io::stdin().is_terminal() => {
            return Err(CliError::Usage(
                "rollback requires an explicit checkpoint id when --json or stdin is not a TTY"
                    .into(),
            ));
        }
        None if yes => latest_run_id(&listed)
            .ok_or_else(|| CliError::Usage("no checkpoints in this session".into()))?
            .to_string(),
        None => {
            if listed.is_empty() {
                return Err(CliError::Usage("no checkpoints in this session".into()));
            }
            print_checkpoint_list(&listed);
            prompt_checkpoint().await?
        }
    };
    let summary = listed
        .iter()
        .find(|item| item.checkpoint_id == spec)
        .cloned();
    if !yes && !json && io::stdin().is_terminal() {
        let files = summary
            .as_ref()
            .map(|item| item.files.clone())
            .unwrap_or_default();
        if !confirm_restore(&files)? {
            return Err(CliError::Cancelled);
        }
    }
    let outcome = core.rollback(&session, &spec).await?;
    if json {
        println!(
            "{}",
            serde_json::to_string(&outcome).map_err(|error| CliError::Turn(error.to_string()))?
        );
        return Ok(());
    }
    println!("rolled back {}", outcome.checkpoint_id);
    for path in &outcome.restored {
        println!("  restored {path}");
    }
    Ok(())
}

fn latest_run_id(listed: &[CheckpointSummary]) -> Option<&str> {
    listed
        .iter()
        .rev()
        .find(|item| item.tool_call_id.is_none())
        .or_else(|| listed.last())
        .map(|item| item.checkpoint_id.as_str())
}

fn print_checkpoint_list(listed: &[CheckpointSummary]) {
    for item in listed {
        let kind = if item.tool_call_id.is_some() {
            "call"
        } else {
            "run"
        };
        println!(
            "{}\t{}\t{} file(s)",
            item.checkpoint_id,
            kind,
            item.files.len()
        );
    }
}

async fn prompt_checkpoint() -> Result<String, CliError> {
    eprint!("checkpoint id: ");
    if let Err(error) = io::stderr().flush() {
        tracing::debug!(%error, "checkpoint prompt stderr flush failed");
    }
    let mut line = String::new();
    let mut reader = BufReader::new(tokio::io::stdin());
    reader.read_line(&mut line).await?;
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Err(CliError::Usage("checkpoint id is required".into()));
    }
    // 未知 id 不在 CLI 层拦截，由 core 侧回滚失败兜底（见包 Spec §8）。
    Ok(trimmed.to_string())
}

fn confirm_restore(files: &[String]) -> Result<bool, CliError> {
    if files.is_empty() {
        eprint!("Restore checkpoint files? [y/N] ");
    } else {
        eprintln!("files:");
        for path in files {
            eprintln!("  {path}");
        }
        eprint!("Restore {} file(s)? [y/N] ", files.len());
    }
    if let Err(error) = io::stderr().flush() {
        tracing::debug!(%error, "restore confirm stderr flush failed");
    }
    let mut line = String::new();
    io::stdin().read_line(&mut line)?;
    Ok(matches!(line.trim(), "y" | "Y"))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use pawork_testkit::MockProvider;

    use super::*;

    #[tokio::test]
    async fn rollback_yes_json_still_requires_explicit_checkpoint() {
        let directory = tempfile::tempdir().expect("tempdir");
        let (store, _) =
            pawork_storage::session::SessionStore::open(directory.path().join("session.db"))
                .await
                .expect("store");
        let core = AppCore::from_parts(
            Arc::new(MockProvider::sequence(Vec::new())),
            None,
            pawork_domain::ModelId::from("model-1"),
            pawork_domain::ProviderId::from("mock"),
            Some(store),
        );
        let session = core.create_session("rollback").await.expect("session");

        let error = run_rollback(&core, None, Some(session.as_str().to_string()), true, true)
            .await
            .expect_err("non-interactive rollback must not select the latest checkpoint");
        assert!(
            matches!(error, CliError::Usage(message) if message.contains("explicit checkpoint id"))
        );
    }
}
