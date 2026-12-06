use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use rayon::prelude::*;
use serde::Serialize;

use crate::config::Config;
use crate::git::{GitInspect, inspect_repo};

#[derive(Debug, Clone, Serialize)]
pub struct ArtifactDir {
    pub path: PathBuf,
    pub name: String,
    pub bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct DiscoveredRepo {
    pub path: PathBuf,
    pub git: GitInspect,
    pub total_bytes: u64,
    pub artifacts: Vec<ArtifactDir>,
    pub artifact_bytes: u64,
    pub last_modified_unix: i64,
}

/// Discover all Git repositories and linked worktrees under `roots` in parallel.
pub fn discover_repos(roots: &[PathBuf], cfg: &Config) -> Vec<DiscoveredRepo> {
    let mut repo_paths = Vec::new();
    let mut seen = HashSet::new();

    let skip_dirs: HashSet<String> = cfg
        .artifact_dirs
        .iter()
        .cloned()
        .chain(["__pycache__".into(), ".git".into(), ".hg".into(), ".svn".into()])
        .collect();

    for root in roots {
        if !root.is_dir() {
            continue;
        }
        collect_git_roots(root, &skip_dirs, &cfg.exclude_paths, &mut seen, &mut repo_paths, 0);
    }

    repo_paths
        .into_par_iter()
        .filter_map(|path| {
            let git = inspect_repo(&path, &cfg.artifact_dirs).ok()?;
            let (total_bytes, artifacts, last_modified_unix) =
                measure_repo_and_artifacts(&path, &cfg.artifact_dirs);
            let artifact_bytes = artifacts.iter().map(|a| a.bytes).sum();
            let effective_last_mod = match git.last_commit_unix {
                Some(commit_ts) => last_modified_unix.max(commit_ts),
                None => last_modified_unix,
            };
            Some(DiscoveredRepo {
                path,
                git,
                total_bytes,
                artifacts,
                artifact_bytes,
                last_modified_unix: effective_last_mod,
            })
        })
        .collect()
}

fn collect_git_roots(
    dir: &Path,
    skip_dirs: &HashSet<String>,
    exclude_paths: &[String],
    seen: &mut HashSet<PathBuf>,
    out: &mut Vec<PathBuf>,
    depth: usize,
) {
    if depth > 6 {
        return;
    }
    let dir_str = dir.to_string_lossy();
    if exclude_paths.iter().any(|ex| !ex.is_empty() && dir_str.contains(ex)) {
        return;
    }

    if dir.join(".git").exists() {
        if seen.insert(dir.to_path_buf()) {
            out.push(dir.to_path_buf());
        }
        // Do not descend into nested repos/submodules inside a worktree
        return;
    }

    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if is_reparse_or_symlink(&meta) || !meta.is_dir() {
            continue;
        }
        if let Some(name) = path.file_name().and_then(|n| n.to_str())
            && skip_dirs.contains(name)
        {
            continue;
        }
        collect_git_roots(&path, skip_dirs, exclude_paths, seen, out, depth + 1);
    }
}

fn measure_repo_and_artifacts(root: &Path, artifact_names: &[String]) -> (u64, Vec<ArtifactDir>, i64) {
    let artifact_set: HashSet<&str> = artifact_names.iter().map(|s| s.as_str()).collect();
    let mut artifact_dirs = Vec::new();
    let mut non_artifact_bytes = 0u64;
    let mut newest_unix = 0i64;

    find_artifacts_and_measure(
        root,
        root,
        &artifact_set,
        &mut artifact_dirs,
        &mut non_artifact_bytes,
        &mut newest_unix,
    );

    let artifact_total: u64 = artifact_dirs.iter().map(|a| a.bytes).sum();
    (non_artifact_bytes + artifact_total, artifact_dirs, newest_unix)
}

fn find_artifacts_and_measure(
    repo_root: &Path,
    dir: &Path,
    artifact_set: &HashSet<&str>,
    artifacts: &mut Vec<ArtifactDir>,
    non_artifact_bytes: &mut u64,
    newest_unix: &mut i64,
) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if is_reparse_or_symlink(&meta) {
            continue;
        }

        if let Ok(mtime) = meta.modified()
            && let Ok(dur) = mtime.duration_since(SystemTime::UNIX_EPOCH)
        {
            let ts = dur.as_secs() as i64;
            if ts > *newest_unix {
                *newest_unix = ts;
            }
        }

        if meta.is_dir() {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if name == ".git" {
                *non_artifact_bytes += dir_size_fast(&path);
                continue;
            }
            if path != repo_root && artifact_set.contains(name) {
                let bytes = dir_size_fast(&path);
                if bytes > 0 {
                    let dir_name = name.to_string();
                    artifacts.push(ArtifactDir {
                        path,
                        name: dir_name,
                        bytes,
                    });
                }
                continue;
            }
            find_artifacts_and_measure(
                repo_root,
                &path,
                artifact_set,
                artifacts,
                non_artifact_bytes,
                newest_unix,
            );
        } else if meta.is_file() {
            *non_artifact_bytes += meta.len();
        }
    }
}

pub fn dir_size_fast(root: &Path) -> u64 {
    let mut total = 0u64;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if is_reparse_or_symlink(&meta) {
                continue;
            }
            if meta.is_dir() {
                stack.push(path);
            } else if meta.is_file() {
                total += meta.len();
            }
        }
    }
    total
}

pub fn is_reparse_or_symlink(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
    }
    false
}
