use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use directories::{BaseDirs, ProjectDirs};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Root directories to scan for Git worktrees and repositories
    pub roots: Vec<PathBuf>,

    /// Default idle duration (in hours) before a clean, remote-synced worktree is eligible for Tier 1 removal
    pub stale_hours: u64,

    /// Default idle duration (in hours) before regenerable build artifacts in dirty/unpushed worktrees are stripped (Tier 2)
    pub artifact_stale_hours: u64,

    /// Default idle duration (in hours) before a dirty worktree is eligible for Tier 3 local WIP checkpointing
    pub checkpoint_stale_hours: u64,

    /// Directory names treated as regenerable build artifacts for Tier 2 stripping
    pub artifact_dirs: Vec<String>,

    /// Glob patterns excluded from Tier 3 WIP snapshots to prevent committing secrets
    pub secret_excludes: Vec<String>,

    /// Maximum single file size (in bytes) included in Tier 3 WIP snapshots
    pub max_checkpoint_file_bytes: u64,

    /// Path substrings to skip completely during scanning
    pub exclude_paths: Vec<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            roots: detect_default_roots(),
            stale_hours: 72,              // 3 days
            artifact_stale_hours: 120,    // 5 days
            checkpoint_stale_hours: 168,  // 7 days
            artifact_dirs: vec![
                "target".into(),
                "node_modules".into(),
                ".venv".into(),
                "venv".into(),
                "bin".into(),
                "obj".into(),
                ".next".into(),
                ".turbo".into(),
                "dist".into(),
                "build".into(),
            ],
            secret_excludes: vec![
                ".env".into(),
                ".env.*".into(),
                "**/.env".into(),
                "**/.env.*".into(),
                "*.key".into(),
                "**/*.key".into(),
                "*.pem".into(),
                "**/*.pem".into(),
                "*.p12".into(),
                "**/*.p12".into(),
                "*.pfx".into(),
                "**/*.pfx".into(),
                "*.kdbx".into(),
                "**/*.kdbx".into(),
                "id_rsa*".into(),
                "**/id_rsa*".into(),
                "*credentials*".into(),
                "**/*credentials*".into(),
                "*secret*".into(),
                "**/*secret*".into(),
            ],
            max_checkpoint_file_bytes: 5 * 1024 * 1024, // 5 MiB
            exclude_paths: vec![],
        }
    }
}

pub fn default_config_path() -> Result<PathBuf> {
    let proj = ProjectDirs::from("dev", "wtsweep", "wtsweep")
        .context("could not determine OS config directory")?;
    Ok(proj.config_dir().join("config.toml"))
}

pub fn detect_default_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(base) = BaseDirs::new() {
        let home = base.home_dir();
        let candidates = [
            home.join(".t3").join("worktrees"),
            home.join(".claude").join("worktrees"),
            home.join(".codex").join("worktrees"),
            home.join(".cursor").join("worktrees"),
        ];
        for c in candidates {
            if c.is_dir() {
                roots.push(c);
            }
        }
    }
    roots
}

pub fn load_config(custom_path: Option<&Path>) -> Result<(Config, Option<PathBuf>)> {
    let path = match custom_path {
        Some(p) => p.to_path_buf(),
        None => default_config_path()?,
    };

    if path.is_file() {
        let raw = fs::read_to_string(&path)
            .with_context(|| format!("failed to read config at {}", path.display()))?;
        let cfg: Config = toml::from_str(&raw)
            .with_context(|| format!("failed to parse TOML config at {}", path.display()))?;
        Ok((cfg, Some(path)))
    } else if custom_path.is_some() {
        bail!("config file not found: {}", path.display());
    } else {
        Ok((Config::default(), None))
    }
}

pub fn write_default_config(custom_path: Option<&Path>, force: bool) -> Result<PathBuf> {
    let path = match custom_path {
        Some(p) => p.to_path_buf(),
        None => default_config_path()?,
    };
    if path.exists() && !force {
        bail!(
            "config already exists at {} (pass --force to overwrite)",
            path.display()
        );
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create config dir {}", parent.display()))?;
    }
    let cfg = Config::default();
    let rendered = toml::to_string_pretty(&cfg).context("failed to serialize default config")?;
    fs::write(&path, rendered)
        .with_context(|| format!("failed to write config to {}", path.display()))?;
    Ok(path)
}

/// Parse human age strings like "0d", "3d", "12h", "30m", or bare integer days like "7".
pub fn parse_age(input: &str) -> Result<Duration> {
    let s = input.trim().to_ascii_lowercase();
    if s.is_empty() {
        bail!("empty duration string");
    }
    if let Some(num) = s.strip_suffix('d') {
        let days: u64 = num
            .trim()
            .parse()
            .with_context(|| format!("invalid day count in '{input}'"))?;
        return Ok(Duration::from_secs(days * 86_400));
    }
    if let Some(num) = s.strip_suffix('h') {
        let hours: u64 = num
            .trim()
            .parse()
            .with_context(|| format!("invalid hour count in '{input}'"))?;
        return Ok(Duration::from_secs(hours * 3_600));
    }
    if let Some(num) = s.strip_suffix('m') {
        let mins: u64 = num
            .trim()
            .parse()
            .with_context(|| format!("invalid minute count in '{input}'"))?;
        return Ok(Duration::from_secs(mins * 60));
    }
    if let Some(num) = s.strip_suffix('s') {
        let secs: u64 = num
            .trim()
            .parse()
            .with_context(|| format!("invalid second count in '{input}'"))?;
        return Ok(Duration::from_secs(secs));
    }
    let days: u64 = s
        .parse()
        .with_context(|| format!("invalid duration '{input}' (expected e.g. 3d, 12h, 0d)"))?;
    Ok(Duration::from_secs(days * 86_400))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_durations() {
        assert_eq!(parse_age("0d").unwrap(), Duration::from_secs(0));
        assert_eq!(parse_age("3d").unwrap(), Duration::from_secs(3 * 86_400));
        assert_eq!(parse_age("12h").unwrap(), Duration::from_secs(12 * 3_600));
        assert_eq!(parse_age("30m").unwrap(), Duration::from_secs(30 * 60));
        assert_eq!(parse_age("7").unwrap(), Duration::from_secs(7 * 86_400));
        assert!(parse_age("abc").is_err());
    }
}
