use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use anyhow::{Context, Result, bail};
use chrono::Utc;
use globset::{Glob, GlobSet, GlobSetBuilder};
use serde::Serialize;
use tempfile::NamedTempFile;

#[derive(Debug, Clone, Serialize)]
pub struct GitInspect {
    pub is_linked_worktree: bool,
    pub main_repo_path: Option<PathBuf>,
    pub branch: String,
    pub head_short: Option<String>,
    pub last_commit_unix: Option<i64>,
    pub last_commit_subject: Option<String>,
    pub staged: usize,
    pub modified: usize,
    pub deleted: usize,
    pub untracked: usize,
    pub conflicts: usize,
    pub has_remote: bool,
    pub upstream: Option<String>,
    pub upstream_gone: bool,
    pub ahead: usize,
    pub behind: usize,
    pub head_on_remote: bool,
    pub locked: bool,
    pub stash_count: usize,
    /// True if all tracked changes are deletions (`D`) and all untracked files are inside regenerable artifact dirs
    pub partial_delete_remnant: bool,
}

impl GitInspect {
    pub fn is_clean(&self) -> bool {
        self.staged == 0
            && self.modified == 0
            && self.deleted == 0
            && self.untracked == 0
            && self.conflicts == 0
    }

    pub fn is_remote_synced(&self) -> bool {
        self.has_remote && (self.head_on_remote || (self.upstream.is_some() && !self.upstream_gone && self.ahead == 0))
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct CheckpointResult {
    pub ref_name: String,
    pub commit_oid: String,
    pub included_files: usize,
    pub skipped_secrets: usize,
    pub skipped_large: usize,
    pub skipped_artifacts: usize,
}

fn run_git(dir: &Path, args: &[&str]) -> Result<Output> {
    Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("failed to run git {:?} in {}", args, dir.display()))
}

fn git_stdout(dir: &Path, args: &[&str]) -> Option<String> {
    let out = run_git(dir, args).ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

pub fn inspect_repo(path: &Path, artifact_dir_names: &[String]) -> Result<GitInspect> {
    let dot_git = path.join(".git");
    let is_linked_worktree = dot_git.is_file();

    let branch_raw = git_stdout(path, &["rev-parse", "--abbrev-ref", "HEAD"])
        .unwrap_or_else(|| "(no-commits)".to_string());
    let head_short = git_stdout(path, &["rev-parse", "--short", "HEAD"]);
    let branch = if branch_raw == "HEAD" {
        match &head_short {
            Some(sha) => format!("DETACHED ({sha})"),
            None => "DETACHED".to_string(),
        }
    } else {
        branch_raw
    };

    let (last_commit_unix, last_commit_subject) =
        match git_stdout(path, &["log", "-1", "--format=%ct%x1f%s"]) {
            Some(line) if !line.is_empty() => {
                let mut parts = line.splitn(2, '\x1f');
                let ts = parts.next().and_then(|s| s.parse::<i64>().ok());
                let subj = parts.next().map(|s| s.to_string());
                (ts, subj)
            }
            _ => (None, None),
        };

    // Parse porcelain v1 status (-z for NUL-separated safe paths)
    let status_out = run_git(path, &["status", "--porcelain", "-z", "-uall"])?;
    let mut staged = 0usize;
    let mut modified = 0usize;
    let mut deleted = 0usize;
    let mut untracked = 0usize;
    let mut conflicts = 0usize;
    let mut non_artifact_untracked = 0usize;

    let artifact_set: HashSet<&str> = artifact_dir_names.iter().map(|s| s.as_str()).collect();

    if status_out.status.success() {
        let mut iter = status_out.stdout.split(|&b| b == 0).peekable();
        while let Some(entry) = iter.next() {
            if entry.len() < 4 {
                continue;
            }
            let x = entry[0] as char;
            let y = entry[1] as char;
            let rel_path = String::from_utf8_lossy(&entry[3..]);

            // Renames/copies have an extra NUL-terminated original path
            if matches!(x, 'R' | 'C') {
                let _ = iter.next();
            }

            if x == '?' && y == '?' {
                untracked += 1;
                if !is_inside_artifact(&rel_path, &artifact_set) {
                    non_artifact_untracked += 1;
                }
                continue;
            }

            if matches!(
                (x, y),
                ('U', _) | (_, 'U') | ('A', 'A') | ('D', 'D')
            ) {
                conflicts += 1;
                continue;
            }

            if x != ' ' {
                if x == 'D' {
                    deleted += 1;
                } else {
                    staged += 1;
                }
            }
            if y != ' ' {
                if y == 'D' {
                    deleted += 1;
                } else {
                    modified += 1;
                }
            }
        }
    }

    let partial_delete_remnant =
        deleted > 0 && staged == 0 && modified == 0 && conflicts == 0 && non_artifact_untracked == 0;

    // Remotes & upstream status
    let remotes = git_stdout(path, &["remote"]).unwrap_or_default();
    let has_remote = !remotes.trim().is_empty();

    let upstream = git_stdout(path, &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"]);
    let mut upstream_gone = false;
    let mut ahead = 0usize;
    let mut behind = 0usize;

    if upstream.is_some() {
        if let Some(counts) = git_stdout(path, &["rev-list", "--left-right", "--count", "HEAD...@{u}"]) {
            let mut parts = counts.split_whitespace();
            ahead = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
            behind = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
        }
    } else if let Some(track) = git_stdout(path, &["for-each-ref", "--format=%(upstream:track)", "HEAD"])
        && track.contains("gone")
    {
        upstream_gone = true;
    }

    // Check if HEAD is reachable from any remote-tracking ref
    let head_on_remote = if has_remote && head_short.is_some() {
        git_stdout(path, &["branch", "-r", "--contains", "HEAD"])
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false)
    } else {
        false
    };

    // Check lock status and main worktree path via `git worktree list --porcelain`
    let (main_repo_path, locked) = inspect_worktree_list(path);

    let stash_count = git_stdout(path, &["stash", "list"])
        .map(|s| s.lines().filter(|l| !l.trim().is_empty()).count())
        .unwrap_or(0);

    Ok(GitInspect {
        is_linked_worktree,
        main_repo_path,
        branch,
        head_short,
        last_commit_unix,
        last_commit_subject,
        staged,
        modified,
        deleted,
        untracked,
        conflicts,
        has_remote,
        upstream,
        upstream_gone,
        ahead,
        behind,
        head_on_remote,
        locked,
        stash_count,
        partial_delete_remnant,
    })
}

fn is_inside_artifact(rel_path: &str, artifact_set: &HashSet<&str>) -> bool {
    for part in rel_path.split(['/', '\\']) {
        if artifact_set.contains(part) || part == "artifacts" {
            return true;
        }
    }
    false
}

fn inspect_worktree_list(path: &Path) -> (Option<PathBuf>, bool) {
    let Some(raw) = git_stdout(path, &["worktree", "list", "--porcelain"]) else {
        return (None, false);
    };

    let target_norm = normalize_path_for_cmp(path);
    let mut main_repo: Option<PathBuf> = None;
    let mut current_wt: Option<PathBuf> = None;
    let mut locked = false;

    for line in raw.lines() {
        if let Some(wt_str) = line.strip_prefix("worktree ") {
            let wt_path = PathBuf::from(wt_str.trim());
            if main_repo.is_none() {
                main_repo = Some(wt_path.clone());
            }
            current_wt = Some(wt_path);
        } else if line.starts_with("locked")
            && let Some(ref cur) = current_wt
            && normalize_path_for_cmp(cur) == target_norm
        {
            locked = true;
        }
    }

    (main_repo, locked)
}

fn normalize_path_for_cmp(p: &Path) -> String {
    let canonical = fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let s = canonical.to_string_lossy().replace('\\', "/");
    let stripped = s.strip_prefix("//?/").unwrap_or(&s);
    if cfg!(windows) {
        stripped.to_ascii_lowercase()
    } else {
        stripped.to_string()
    }
}

/// Safely remove a linked worktree via `git worktree remove` + `git worktree prune`.
pub fn remove_worktree(wt_path: &Path, main_repo: Option<&Path>, force: bool) -> Result<()> {
    let host = main_repo.unwrap_or(wt_path);
    let mut args = vec!["worktree", "remove"];
    if force {
        args.push("--force");
    }
    let wt_str = wt_path.to_string_lossy().to_string();
    args.push(&wt_str);

    let out = run_git(host, &args)?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        bail!("git worktree remove failed for {}: {}", wt_path.display(), stderr.trim());
    }
    let _ = run_git(host, &["worktree", "prune"]);
    Ok(())
}

/// Create a local-only WIP snapshot ref (`refs/wip/wtsweep/<branch>-<ts>`) using a temporary index.
/// Never touches HEAD, never alters the user's real index or working tree, never pushes.
pub fn create_wip_checkpoint(
    repo_path: &Path,
    branch: &str,
    secret_excludes: &[String],
    artifact_dirs: &[String],
    max_file_bytes: u64,
) -> Result<CheckpointResult> {
    let head_oid = git_stdout(repo_path, &["rev-parse", "HEAD"])
        .context("cannot create WIP checkpoint in a repository with no commits yet")?;

    let secret_set = build_globset(secret_excludes)?;
    let artifact_set: HashSet<&str> = artifact_dirs.iter().map(|s| s.as_str()).collect();

    // Collect changed & untracked paths
    let status_out = run_git(repo_path, &["status", "--porcelain", "-z", "-uall"])?;
    if !status_out.status.success() {
        bail!("git status failed in {}", repo_path.display());
    }

    let mut to_add: Vec<String> = Vec::new();
    let mut to_remove: Vec<String> = Vec::new();
    let mut skipped_secrets = 0usize;
    let mut skipped_large = 0usize;
    let mut skipped_artifacts = 0usize;

    let mut iter = status_out.stdout.split(|&b| b == 0).peekable();
    while let Some(entry) = iter.next() {
        if entry.len() < 4 {
            continue;
        }
        let x = entry[0] as char;
        let y = entry[1] as char;
        let rel = String::from_utf8_lossy(&entry[3..]).to_string();
        if matches!(x, 'R' | 'C') {
            let _ = iter.next();
        }
        if matches!((x, y), ('U', _) | (_, 'U') | ('A', 'A') | ('D', 'D')) {
            bail!("refusing to checkpoint {} while merge conflicts exist", repo_path.display());
        }

        if is_inside_artifact(&rel, &artifact_set) {
            skipped_artifacts += 1;
            continue;
        }
        if secret_set.is_match(&rel) {
            skipped_secrets += 1;
            continue;
        }

        let abs = repo_path.join(&rel);
        if abs.exists() {
            let meta = fs::symlink_metadata(&abs)?;
            if meta.is_file() && meta.len() > max_file_bytes {
                skipped_large += 1;
                continue;
            }
            if meta.is_file() {
                to_add.push(rel);
            }
        } else {
            to_remove.push(rel);
        }
    }

    if to_add.is_empty() && to_remove.is_empty() {
        bail!("no eligible files to checkpoint after applying secret/size/artifact guards");
    }

    // Create a temporary index file seeded from HEAD
    let temp_index = NamedTempFile::new().context("failed to create temp git index")?;
    let temp_index_path = temp_index.path().to_path_buf();
    // Remove the empty placeholder file so git initializes a fresh valid index
    let _ = fs::remove_file(&temp_index_path);

    let seed = Command::new("git")
        .arg("-C")
        .arg(repo_path)
        .env("GIT_INDEX_FILE", &temp_index_path)
        .args(["read-tree", &head_oid])
        .output()?;
    if !seed.status.success() {
        bail!(
            "git read-tree failed: {}",
            String::from_utf8_lossy(&seed.stderr).trim()
        );
    }

    if !to_add.is_empty() {
        let mut cmd = Command::new("git");
        cmd.arg("-C")
            .arg(repo_path)
            .env("GIT_INDEX_FILE", &temp_index_path)
            .args(["add", "--force", "--"]);
        for p in &to_add {
            cmd.arg(p);
        }
        let out = cmd.output()?;
        if !out.status.success() {
            bail!(
                "git add into temp index failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
    }

    if !to_remove.is_empty() {
        let mut cmd = Command::new("git");
        cmd.arg("-C")
            .arg(repo_path)
            .env("GIT_INDEX_FILE", &temp_index_path)
            .args(["rm", "--cached", "--ignore-unmatch", "--"]);
        for p in &to_remove {
            cmd.arg(p);
        }
        let _ = cmd.output();
    }

    let write_tree = Command::new("git")
        .arg("-C")
        .arg(repo_path)
        .env("GIT_INDEX_FILE", &temp_index_path)
        .args(["write-tree"])
        .output()?;
    if !write_tree.status.success() {
        bail!(
            "git write-tree failed: {}",
            String::from_utf8_lossy(&write_tree.stderr).trim()
        );
    }
    let tree_oid = String::from_utf8_lossy(&write_tree.stdout).trim().to_string();

    let ts = Utc::now().format("%Y%m%d-%H%M%S").to_string();
    let msg = format!(
        "wip(wtsweep): local snapshot of {branch} at {ts}\n\nincluded={} skipped_secrets={} skipped_large={} skipped_artifacts={}",
        to_add.len() + to_remove.len(),
        skipped_secrets,
        skipped_large,
        skipped_artifacts
    );

    let commit_out = Command::new("git")
        .arg("-C")
        .arg(repo_path)
        .args(["commit-tree", &tree_oid, "-p", &head_oid, "-m", &msg])
        .output()?;
    if !commit_out.status.success() {
        bail!(
            "git commit-tree failed: {}",
            String::from_utf8_lossy(&commit_out.stderr).trim()
        );
    }
    let commit_oid = String::from_utf8_lossy(&commit_out.stdout).trim().to_string();

    let safe_branch: String = branch
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' })
        .collect();
    let ref_name = format!("refs/wip/wtsweep/{safe_branch}-{ts}");

    let upd = run_git(repo_path, &["update-ref", &ref_name, &commit_oid])?;
    if !upd.status.success() {
        bail!(
            "git update-ref failed: {}",
            String::from_utf8_lossy(&upd.stderr).trim()
        );
    }

    let _ = fs::remove_file(&temp_index_path);

    Ok(CheckpointResult {
        ref_name,
        commit_oid,
        included_files: to_add.len() + to_remove.len(),
        skipped_secrets,
        skipped_large,
        skipped_artifacts,
    })
}

fn build_globset(patterns: &[String]) -> Result<GlobSet> {
    let mut builder = GlobSetBuilder::new();
    for pat in patterns {
        builder.add(Glob::new(pat).with_context(|| format!("invalid glob pattern '{pat}'"))?);
    }
    Ok(builder.build()?)
}
