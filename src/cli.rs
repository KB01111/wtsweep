use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(
    name = "wtsweep",
    version,
    about = "Universal Git worktree cleaner, build-artifact stripper, and safe local WIP checkpointer"
)]
pub struct Cli {
    /// Path to a custom config.toml file
    #[arg(long, global = true)]
    pub config: Option<PathBuf>,

    /// Emit machine-readable JSON output
    #[arg(long, global = true)]
    pub json: bool,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Read-only audit of worktrees, Git status, and reclaimable disk space
    Scan(ScanArgs),

    /// Clean synced worktrees (Tier 1) and strip idle build artifacts (Tier 2). Dry-run by default
    Clean(CleanArgs),

    /// Create safe local-only WIP snapshot refs (Tier 3) without touching HEAD or pushing. Dry-run by default
    Checkpoint(CheckpointArgs),

    /// Generate a default config.toml with auto-detected worktree roots
    Init(InitArgs),

    /// Manage native OS periodic cleanup schedule (Task Scheduler / launchd / systemd)
    Schedule(ScheduleArgs),
}

#[derive(Debug, Args)]
pub struct ScanArgs {
    /// One or more root directories to scan (overrides config roots)
    #[arg(long = "root", value_name = "DIR")]
    pub roots: Vec<PathBuf>,

    /// Minimum idle age (e.g. 3d, 12h, 0d) for Tier 1 cleanup classification
    #[arg(long)]
    pub stale: Option<String>,

    /// Minimum idle age (e.g. 5d, 0d) for Tier 2 artifact-strip classification
    #[arg(long)]
    pub artifact_stale: Option<String>,

    /// Include normal main repositories in output (main repos are never auto-deleted)
    #[arg(long)]
    pub include_main_repos: bool,
}

#[derive(Debug, Args)]
pub struct CleanArgs {
    /// One or more root directories to scan (overrides config roots)
    #[arg(long = "root", value_name = "DIR")]
    pub roots: Vec<PathBuf>,

    /// Minimum idle age (e.g. 3d, 12h, 0d) before removing a clean, remote-synced worktree
    #[arg(long)]
    pub stale: Option<String>,

    /// Minimum idle age (e.g. 5d, 0d) before stripping regenerable build artifacts from dirty/unpushed worktrees
    #[arg(long)]
    pub artifact_stale: Option<String>,

    /// Only run Tier 1 (remove clean synced worktrees); skip Tier 2 artifact stripping
    #[arg(long)]
    pub no_strip_artifacts: bool,

    /// Only run Tier 2 (strip build artifacts); do not remove worktrees
    #[arg(long)]
    pub artifacts_only: bool,

    /// Actually perform deletions (without --apply, clean is strictly a dry-run)
    #[arg(long)]
    pub apply: bool,
}

#[derive(Debug, Args)]
pub struct CheckpointArgs {
    /// One or more root directories to scan (overrides config roots)
    #[arg(long = "root", value_name = "DIR")]
    pub roots: Vec<PathBuf>,

    /// Minimum idle age (e.g. 7d, 0d) before creating a local WIP snapshot ref
    #[arg(long)]
    pub stale: Option<String>,

    /// Include normal main repositories (not just linked worktrees)
    #[arg(long)]
    pub include_main_repos: bool,

    /// Actually create local refs/wip/wtsweep/* snapshots (without --apply, strictly a dry-run)
    #[arg(long)]
    pub apply: bool,
}

#[derive(Debug, Args)]
pub struct InitArgs {
    /// Overwrite existing config file if present
    #[arg(long)]
    pub force: bool,
}

#[derive(Debug, Args)]
pub struct ScheduleArgs {
    #[command(subcommand)]
    pub action: ScheduleAction,
}

#[derive(Debug, Subcommand)]
pub enum ScheduleAction {
    /// Register a daily native OS scheduled cleanup job
    Install {
        /// Idle age threshold passed to `wtsweep clean` (e.g. 5d)
        #[arg(long, default_value = "5d")]
        stale: String,

        /// Daily run time in HH:MM (24-hour local time)
        #[arg(long, default_value = "03:30")]
        time: String,

        /// Include --apply in the scheduled command (otherwise runs dry-run only)
        #[arg(long)]
        apply: bool,
    },

    /// Remove the registered scheduled job
    Remove,

    /// Show current schedule registration status
    Status,
}
