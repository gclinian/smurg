//! Git worktrees (section 10): `git worktree add <folder>/../<folder name>.worktrees/<name> -b
//! smurg/<name>` from the workspace folder. Every git call is an async child process with a time cap.

use crate::error::{ApiError, ApiResult};
use smurg_proto::types::{WorktreeInfo, validate_name};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::process::Command;

const GIT_TIMEOUT: Duration = Duration::from_secs(60);

/// `<folder>/../<folder name>.worktrees`.
pub fn worktrees_dir(folder: &Path) -> PathBuf {
    let name = folder
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "folder".into());
    folder
        .parent()
        .unwrap_or(folder)
        .join(format!("{name}.worktrees"))
}

/// The folder of worktree `name`.
pub fn worktree_path(folder: &Path, name: &str) -> PathBuf {
    worktrees_dir(folder).join(name)
}

struct Out {
    ok: bool,
    stdout: String,
    stderr: String,
}

async fn git(dir: &Path, args: &[&str]) -> ApiResult<Out> {
    let mut cmd = Command::new("git");
    cmd.arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C")
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    crate::os::no_window_async(&mut cmd);
    let out = tokio::time::timeout(GIT_TIMEOUT, cmd.output())
        .await
        .map_err(|_| ApiError::new(smurg_proto::ErrorCode::Timeout, "git took too long"))?
        .map_err(|e| ApiError::internal(format!("cannot run git: {e}")))?;
    Ok(Out {
        ok: out.status.success(),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: one_line(&String::from_utf8_lossy(&out.stderr)),
    })
}

/// Git's message as one clean line (errors are one line, section 9).
fn one_line(s: &str) -> String {
    let joined: Vec<&str> = s.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    smurg_proto::types::clip_line(&joined.join("; "), 500)
}

/// True when `folder` is inside a git work tree.
pub async fn is_repo(folder: &Path) -> bool {
    matches!(git(folder, &["rev-parse", "--is-inside-work-tree"]).await, Ok(o) if o.ok && o.stdout.trim() == "true")
}

/// The checked-out branch of a folder, if it is a git checkout on a branch.
pub async fn current_branch(dir: &Path) -> Option<String> {
    let o = git(dir, &["rev-parse", "--abbrev-ref", "HEAD"]).await.ok()?;
    let b = o.stdout.trim();
    (o.ok && !b.is_empty() && b != "HEAD").then(|| b.to_string())
}

async fn dirty(dir: &Path) -> bool {
    match git(dir, &["status", "--porcelain"]).await {
        Ok(o) if o.ok => !o.stdout.trim().is_empty(),
        _ => false,
    }
}

/// The workspace folder and its smurg worktrees, the folder first.
pub async fn list(folder: &Path) -> ApiResult<Vec<WorktreeInfo>> {
    let main_name = folder
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "folder".into());
    if !is_repo(folder).await {
        return Ok(vec![WorktreeInfo {
            name: main_name,
            branch: None,
            dirty: false,
            main: true,
        }]);
    }
    let mut v = vec![WorktreeInfo {
        name: main_name,
        branch: current_branch(folder).await,
        dirty: dirty(folder).await,
        main: true,
    }];
    let o = git(folder, &["worktree", "list", "--porcelain"]).await?;
    if !o.ok {
        return Err(ApiError::internal(format!("git worktree list: {}", o.stderr)));
    }
    let base = canonical(&worktrees_dir(folder)).await;
    let mut path: Option<PathBuf> = None;
    let mut branch: Option<String> = None;
    let mut entries = Vec::new();
    for line in o.stdout.lines().chain(std::iter::once("")) {
        if let Some(p) = line.strip_prefix("worktree ") {
            path = Some(PathBuf::from(p));
            branch = None;
        } else if let Some(b) = line.strip_prefix("branch ") {
            branch = Some(b.trim_start_matches("refs/heads/").to_string());
        } else if line.is_empty()
            && let Some(p) = path.take()
        {
            entries.push((p, branch.take()));
        }
    }
    for (p, branch) in entries {
        let pc = canonical(&p).await;
        if pc.parent() != Some(base.as_path()) {
            continue;
        }
        let Some(name) = pc.file_name().map(|n| n.to_string_lossy().into_owned()) else {
            continue;
        };
        if validate_name(&name).is_err() {
            continue;
        }
        v.push(WorktreeInfo {
            name,
            branch,
            dirty: dirty(&pc).await,
            main: false,
        });
    }
    Ok(v)
}

async fn canonical(p: &Path) -> PathBuf {
    crate::os::canonicalize_async(p)
        .await
        .unwrap_or_else(|_| p.to_path_buf())
}

/// Creates worktree `name` on a new branch `smurg/<name>`.
pub async fn create(folder: &Path, name: &str) -> ApiResult<WorktreeInfo> {
    validate_name(name).map_err(|_| ApiError::bad(format!("{name:?} is not a valid worktree name")))?;
    if !is_repo(folder).await {
        return Err(ApiError::bad("the workspace folder is not a git repository"));
    }
    let path = worktree_path(folder, name);
    if tokio::fs::try_exists(&path).await.unwrap_or(false) {
        return Err(ApiError::conflict(format!(
            "the worktree {name:?} exists already"
        )));
    }
    let branch = format!("smurg/{name}");
    let path_s = path.to_string_lossy().into_owned();
    // A branch left by an earlier worktree of that name is used again, unless some worktree has it
    // checked out.
    let exists = git(
        folder,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}"),
        ],
    )
    .await
    .is_ok_and(|o| o.ok);
    let o = if exists {
        let wl = git(folder, &["worktree", "list", "--porcelain"]).await?;
        let checked_out = wl
            .stdout
            .lines()
            .any(|l| l.strip_prefix("branch refs/heads/") == Some(branch.as_str()));
        if checked_out {
            return Err(ApiError::conflict(format!(
                "the branch {branch} is checked out in another worktree"
            )));
        }
        git(folder, &["worktree", "add", &path_s, &branch]).await?
    } else {
        git(folder, &["worktree", "add", &path_s, "-b", &branch]).await?
    };
    if !o.ok {
        return Err(ApiError::conflict(format!("git worktree add: {}", o.stderr)));
    }
    Ok(WorktreeInfo {
        name: name.to_string(),
        branch: Some(branch),
        dirty: false,
        main: false,
    })
}

/// Removes worktree `name`; refuses when it has uncommitted changes unless `force`. The branch stays.
pub async fn remove(folder: &Path, name: &str, force: bool) -> ApiResult<()> {
    validate_name(name).map_err(|_| ApiError::bad(format!("{name:?} is not a valid worktree name")))?;
    let path = worktree_path(folder, name);
    if !list(folder).await?.iter().any(|w| !w.main && w.name == name) {
        return Err(ApiError::not_found(format!("no worktree named {name:?}")));
    }
    if !force && dirty(&path).await {
        return Err(ApiError::conflict(format!(
            "the worktree {name:?} has uncommitted changes (use force to remove it anyway)"
        )));
    }
    let path_s = path.to_string_lossy().into_owned();
    let mut args = vec!["worktree", "remove"];
    if force {
        args.push("--force");
    }
    args.push(&path_s);
    let o = git(folder, &args).await?;
    if !o.ok {
        return Err(ApiError::conflict(format!("git worktree remove: {}", o.stderr)));
    }
    Ok(())
}
