use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime};

use anyhow::Result;
use serde::Serialize;

use crate::config::Config;
use crate::discover::{DiscoveredRepo, is_reparse_or_symlink};
use crate::git::{CheckpointResult, create_wip_checkpoint, remove_worktree};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Tier {
    /// Tier 1: Linked worktree is clean (or partial-delete remnant), HEAD is on remote, unlocked, and idle
    SafeToRemove,
    /// Tier 2: Dirty or unpushed worktree/repo is idle and has regenerable build artifacts to strip
    StripArtifacts,
    /// Tier 3: Dirty worktree/repo is idle with no merge conflicts; eligible for safe local WIP snapshot
    CheckpointWip,
    /// Active, locked, conflict, or clean main repo — untouched
    Protected,
}

#[derive(Debug, Clone, Serialize)]
pub struct EvaluatedRepo {
    pub repo: DiscoveredRepo,
    pub tier: Tier,
    pub reason: String,
    pub reclaimable_bytes: u64,
    pub idle_hours: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ActionOutcome {
    pub path: String,
    pub tier: Tier,
    pub action: String,
    pub applied: bool,
    pub reclaimed_bytes: u64,
    pub detail: String,
    pub error: Option<String>,
}

pub fn evaluate_repo(
    repo: DiscoveredRepo,
    stale_age: Duration,
    artifact_stale_age: Duration,
    checkpoint_stale_age: Duration,
) -> EvaluatedRepo {
    let now_unix = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let idle_secs = (now_unix - repo.last_modified_unix).max(0) as u64;
    let idle_dur = Duration::from_secs(idle_secs);
    let idle_hours = idle_secs / 3_600;

    if repo.git.locked {
        return EvaluatedRepo {
            repo,
            tier: Tier::Protected,
            reason: "worktree is locked".into(),
            reclaimable_bytes: 0,
            idle_hours,
        };
    }

    if repo.git.conflicts > 0 {
        let conflicts = repo.git.conflicts;
        return EvaluatedRepo {
            repo,
            tier: Tier::Protected,
            reason: format!("merge conflict ({conflicts} files)"),
            reclaimable_bytes: 0,
            idle_hours,
        };
    }

    // Tier 1: Linked worktree, clean (or partial-delete remnant), synced to remote, idle >= stale_age
    if repo.git.is_linked_worktree
        && (repo.git.is_clean() || repo.git.partial_delete_remnant)
        && repo.git.is_remote_synced()
    {
        if idle_dur >= stale_age {
            let reason = if repo.git.partial_delete_remnant {
                "synced partial-delete remnant".into()
            } else {
                "clean & synced to remote".into()
            };
            let bytes = repo.total_bytes;
            return EvaluatedRepo {
                repo,
                tier: Tier::SafeToRemove,
                reason,
                reclaimable_bytes: bytes,
                idle_hours,
            };
        } else {
            return EvaluatedRepo {
                repo,
                tier: Tier::Protected,
                reason: format!("clean & synced, but active ({idle_hours}h idle)"),
                reclaimable_bytes: 0,
                idle_hours,
            };
        }
    }

    // Tier 2: Dirty or unpushed worktree/repo with regenerable artifacts, idle >= artifact_stale_age
    if repo.artifact_bytes > 0 && idle_dur >= artifact_stale_age {
        let bytes = repo.artifact_bytes;
        let count = repo.artifacts.len();
        let why = if !repo.git.is_clean() {
            "dirty WIP — strip build artifacts only"
        } else if !repo.git.has_remote {
            "local-only repo — strip build artifacts only"
        } else {
            "unpushed commits — strip build artifacts only"
        };
        return EvaluatedRepo {
            repo,
            tier: Tier::StripArtifacts,
            reason: format!("{why} ({count} dirs)"),
            reclaimable_bytes: bytes,
            idle_hours,
        };
    }

    // Tier 3: Dirty worktree/repo idle >= checkpoint_stale_age
    if !repo.git.is_clean() && !repo.git.partial_delete_remnant && idle_dur >= checkpoint_stale_age {
        return EvaluatedRepo {
            repo,
            tier: Tier::CheckpointWip,
            reason: "idle dirty WIP (eligible for local snapshot ref)".into(),
            reclaimable_bytes: 0,
            idle_hours,
        };
    }

    let reason = if !repo.git.is_linked_worktree {
        if !repo.git.is_clean() {
            "main repo with uncommitted changes".into()
        } else if !repo.git.has_remote {
            "main repo (no remote)".into()
        } else if repo.git.ahead > 0 {
            format!("main repo (ahead {})", repo.git.ahead)
        } else {
            "main repo (clean)".into()
        }
    } else if !repo.git.is_clean() {
        format!(
            "dirty ({}M {}U, {}h idle)",
            repo.git.modified + repo.git.staged,
            repo.git.untracked,
            idle_hours
        )
    } else if repo.git.upstream_gone {
        "upstream gone (verify squash-merge)".into()
    } else if repo.git.ahead > 0 {
        format!("unpushed ({} commits ahead)", repo.git.ahead)
    } else if !repo.git.has_remote {
        "no remote configured".into()
    } else {
        "protected".into()
    };

    EvaluatedRepo {
        repo,
        tier: Tier::Protected,
        reason,
        reclaimable_bytes: 0,
        idle_hours,
    }
}

pub fn execute_clean(
    items: &[EvaluatedRepo],
    apply: bool,
    no_strip_artifacts: bool,
    artifacts_only: bool,
) -> Vec<ActionOutcome> {
    let mut outcomes = Vec::new();

    for item in items {
        match item.tier {
            Tier::SafeToRemove if !artifacts_only => {
                let path_str = item.repo.path.display().to_string();
                if !apply {
                    outcomes.push(ActionOutcome {
                        path: path_str,
                        tier: Tier::SafeToRemove,
                        action: "would remove worktree".into(),
                        applied: false,
                        reclaimed_bytes: item.reclaimable_bytes,
                        detail: item.reason.clone(),
                        error: None,
                    });
                } else {
                    let force = item.repo.git.partial_delete_remnant;
                    match remove_worktree(
                        &item.repo.path,
                        item.repo.git.main_repo_path.as_deref(),
                        force,
                    ) {
                        Ok(()) => outcomes.push(ActionOutcome {
                            path: path_str,
                            tier: Tier::SafeToRemove,
                            action: "removed worktree".into(),
                            applied: true,
                            reclaimed_bytes: item.reclaimable_bytes,
                            detail: item.reason.clone(),
                            error: None,
                        }),
                        Err(e) => outcomes.push(ActionOutcome {
                            path: path_str,
                            tier: Tier::SafeToRemove,
                            action: "remove failed".into(),
                            applied: false,
                            reclaimed_bytes: 0,
                            detail: item.reason.clone(),
                            error: Some(e.to_string()),
                        }),
                    }
                }
            }
            Tier::StripArtifacts if !no_strip_artifacts => {
                let path_str = item.repo.path.display().to_string();
                let dir_names: Vec<String> = item
                    .repo
                    .artifacts
                    .iter()
                    .map(|a| a.name.clone())
                    .collect();
                let summary = format!("{} [{}]", item.reason, dir_names.join(", "));
                if !apply {
                    outcomes.push(ActionOutcome {
                        path: path_str,
                        tier: Tier::StripArtifacts,
                        action: "would strip artifacts".into(),
                        applied: false,
                        reclaimed_bytes: item.reclaimable_bytes,
                        detail: summary,
                        error: None,
                    });
                } else {
                    let mut freed = 0u64;
                    let mut errs = Vec::new();
                    for art in &item.repo.artifacts {
                        match safe_remove_dir(&art.path) {
                            Ok(()) => freed += art.bytes,
                            Err(e) => errs.push(format!("{}: {e}", art.path.display())),
                        }
                    }
                    outcomes.push(ActionOutcome {
                        path: path_str,
                        tier: Tier::StripArtifacts,
                        action: if errs.is_empty() {
                            "stripped artifacts".into()
                        } else {
                            "stripped artifacts (partial)".into()
                        },
                        applied: freed > 0,
                        reclaimed_bytes: freed,
                        detail: summary,
                        error: if errs.is_empty() {
                            None
                        } else {
                            Some(errs.join("; "))
                        },
                    });
                }
            }
            _ => {}
        }
    }

    outcomes
}

pub fn execute_checkpoints(
    items: &[EvaluatedRepo],
    cfg: &Config,
    apply: bool,
) -> Vec<ActionOutcome> {
    let mut outcomes = Vec::new();

    for item in items {
        if item.repo.git.is_clean()
            || item.repo.git.partial_delete_remnant
            || item.repo.git.conflicts > 0
        {
            continue;
        }
        let path_str = item.repo.path.display().to_string();
        if !apply {
            outcomes.push(ActionOutcome {
                path: path_str,
                tier: Tier::CheckpointWip,
                action: "would create local WIP ref".into(),
                applied: false,
                reclaimed_bytes: 0,
                detail: format!(
                    "branch={} ({}M {}U)",
                    item.repo.git.branch,
                    item.repo.git.modified + item.repo.git.staged,
                    item.repo.git.untracked
                ),
                error: None,
            });
        } else {
            match create_wip_checkpoint(
                &item.repo.path,
                &item.repo.git.branch,
                &cfg.secret_excludes,
                &cfg.artifact_dirs,
                cfg.max_checkpoint_file_bytes,
            ) {
                Ok(CheckpointResult {
                    ref_name,
                    commit_oid,
                    included_files,
                    skipped_secrets,
                    skipped_large,
                    skipped_artifacts,
                }) => outcomes.push(ActionOutcome {
                    path: path_str,
                    tier: Tier::CheckpointWip,
                    action: "created local WIP ref".into(),
                    applied: true,
                    reclaimed_bytes: 0,
                    detail: format!(
                        "{ref_name} ({}) files={included_files} skipped[secrets={skipped_secrets}, large={skipped_large}, artifacts={skipped_artifacts}]",
                        &commit_oid[..commit_oid.len().min(8)]
                    ),
                    error: None,
                }),
                Err(e) => outcomes.push(ActionOutcome {
                    path: path_str,
                    tier: Tier::CheckpointWip,
                    action: "checkpoint skipped".into(),
                    applied: false,
                    reclaimed_bytes: 0,
                    detail: format!("branch={}", item.repo.git.branch),
                    error: Some(e.to_string()),
                }),
            }
        }
    }

    outcomes
}

/// Remove a directory safely without following symlinks/junctions, clearing read-only flags on Windows.
pub fn safe_remove_dir(path: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if is_reparse_or_symlink(&meta) {
        // Never traverse through a junction or symlink; only unlink the link itself if needed
        return Ok(());
    }
    if meta.is_dir() {
        for entry in fs::read_dir(path)? {
            let entry = entry?;
            let child = entry.path();
            let cmeta = fs::symlink_metadata(&child)?;
            if is_reparse_or_symlink(&cmeta) {
                if cmeta.is_dir() {
                    let _ = fs::remove_dir(&child);
                } else {
                    let _ = fs::remove_file(&child);
                }
            } else if cmeta.is_dir() {
                safe_remove_dir(&child)?;
            } else {
                clear_readonly(&child, &cmeta);
                fs::remove_file(&child)?;
            }
        }
        clear_readonly(path, &meta);
        fs::remove_dir(path)?;
    }
    Ok(())
}

fn clear_readonly(path: &Path, meta: &fs::Metadata) {
    let mut perms = meta.permissions();
    if perms.readonly() {
        perms.set_readonly(false);
        let _ = fs::set_permissions(path, perms);
    }
}
