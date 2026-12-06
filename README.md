# wtsweep

Universal, cross-platform Cargo CLI for managing Git worktree bloat (e.g., from AI coding agents like T3 Code, Claude Code, Codex, and Cursor).

## 3-Tier Safe Policy

1. **Tier 1 — Remove Clean & Synced Worktrees (zero data loss):** Linked worktrees with a clean working tree whose `HEAD` is reachable on a remote and idle for `>= stale_days` are removed via `git worktree remove` + `git worktree prune`. Locked worktrees and main repositories are never deleted.
2. **Tier 2 — Strip Regenerable Build Artifacts Only (zero code loss):** Idle dirty or unpushed worktrees keep all source files and Git state untouched — only regenerable build directories (`target/`, `node_modules/`, `.venv/`, `bin/`, `obj/`, `.next/`, `.turbo/`, `dist/`, `build/`) are removed.
3. **Tier 3 — Safe Local WIP Checkpoint (opt-in):** Creates a local-only Git snapshot ref (`refs/wip/<branch>-<timestamp>`) using a temporary index without touching `HEAD`, your working tree, or pushing anything. Automatically skips merge conflicts, secret files (`.env*`, `*.key`, `*.pem`, etc.), and files over the configured size limit.

## Usage

```bash
# Install directly from GitHub
cargo install --git https://github.com/KB01111/wtsweep

# Or install locally from source
cargo install --path .

# Generate config with auto-detected worktree roots
wtsweep init

# Read-only audit across configured or explicit roots
wtsweep scan
wtsweep scan --root ~/.t3/worktrees --json

# Preview cleanup (dry-run is the default!)
wtsweep clean --root ~/.t3/worktrees --stale 3d

# Apply cleanup (Tier 1 + Tier 2)
wtsweep clean --root ~/.t3/worktrees --stale 3d --apply

# Preview or create safe local WIP checkpoints
wtsweep checkpoint --root ~/.t3/worktrees --stale 7d
wtsweep checkpoint --root ~/.t3/worktrees --stale 7d --apply

# Register or remove native OS periodic cleanup (Task Scheduler / launchd / systemd)
wtsweep schedule install --stale 5d --apply
wtsweep schedule status
wtsweep schedule remove
```

Also installs as a Cargo subcommand (`cargo wtsweep ...`).
