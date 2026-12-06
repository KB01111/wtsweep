pub mod cli;
pub mod config;
pub mod discover;
pub mod git;
pub mod output;
pub mod policy;
pub mod schedule;

use std::env;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Result, bail};
use clap::Parser;

use crate::cli::{Cli, Command, ScheduleAction};
use crate::config::{load_config, parse_age, write_default_config};
use crate::discover::discover_repos;
use crate::output::{ScanReport, print_outcomes, print_scan_table};
use crate::policy::{evaluate_repo, execute_checkpoints, execute_clean};
use crate::schedule::{install_schedule, query_schedule, remove_schedule};

pub fn run() -> Result<()> {
    // Support invocation both as `wtsweep <cmd>` and as Cargo subcommand `cargo wtsweep <cmd>`
    let mut raw_args: Vec<String> = env::args().collect();
    if raw_args.len() >= 2 && raw_args[1] == "wtsweep" {
        raw_args.remove(1);
    }
    let cli = Cli::parse_from(raw_args);

    match cli.command {
        Command::Init(args) => {
            let path = write_default_config(cli.config.as_deref(), args.force)?;
            if cli.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "config_path": path,
                        "status": "created"
                    }))?
                );
            } else {
                println!("Created config at {}", path.display());
            }
            Ok(())
        }
        Command::Scan(args) => {
            let (cfg, _) = load_config(cli.config.as_deref())?;
            let roots = resolve_roots(&args.roots, &cfg.roots)?;
            let stale_age = match &args.stale {
                Some(s) => parse_age(s)?,
                None => Duration::from_secs(cfg.stale_hours * 3_600),
            };
            let art_age = match &args.artifact_stale {
                Some(s) => parse_age(s)?,
                None => Duration::from_secs(cfg.artifact_stale_hours * 3_600),
            };
            let ckpt_age = Duration::from_secs(cfg.checkpoint_stale_hours * 3_600);

            let discovered = discover_repos(&roots, &cfg);
            let evaluated: Vec<_> = discovered
                .into_iter()
                .filter(|r| args.include_main_repos || r.git.is_linked_worktree)
                .map(|r| evaluate_repo(r, stale_age, art_age, ckpt_age))
                .collect();

            let report = ScanReport::from_items(evaluated);
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                print_scan_table(&report);
            }
            Ok(())
        }
        Command::Clean(args) => {
            let (cfg, _) = load_config(cli.config.as_deref())?;
            let roots = resolve_roots(&args.roots, &cfg.roots)?;
            let stale_age = match &args.stale {
                Some(s) => parse_age(s)?,
                None => Duration::from_secs(cfg.stale_hours * 3_600),
            };
            let art_age = match &args.artifact_stale {
                Some(s) => parse_age(s)?,
                None => Duration::from_secs(cfg.artifact_stale_hours * 3_600),
            };
            let ckpt_age = Duration::from_secs(cfg.checkpoint_stale_hours * 3_600);

            let discovered = discover_repos(&roots, &cfg);
            let mut evaluated: Vec<_> = discovered
                .into_iter()
                .filter(|r| r.git.is_linked_worktree)
                .map(|r| evaluate_repo(r, stale_age, art_age, ckpt_age))
                .collect();
            evaluated.sort_by(|a, b| b.reclaimable_bytes.cmp(&a.reclaimable_bytes));

            let outcomes = execute_clean(
                &evaluated,
                args.apply,
                args.no_strip_artifacts,
                args.artifacts_only,
            );
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&outcomes)?);
            } else {
                print_outcomes(&outcomes, args.apply);
            }
            Ok(())
        }
        Command::Checkpoint(args) => {
            let (cfg, _) = load_config(cli.config.as_deref())?;
            let roots = resolve_roots(&args.roots, &cfg.roots)?;
            let ckpt_age = match &args.stale {
                Some(s) => parse_age(s)?,
                None => Duration::from_secs(cfg.checkpoint_stale_hours * 3_600),
            };
            let discovered = discover_repos(&roots, &cfg);
            let evaluated: Vec<_> = discovered
                .into_iter()
                .filter(|r| args.include_main_repos || r.git.is_linked_worktree)
                .map(|r| evaluate_repo(r, Duration::MAX, Duration::MAX, ckpt_age))
                .filter(|e| e.idle_hours * 3_600 >= ckpt_age.as_secs())
                .collect();

            let outcomes = execute_checkpoints(&evaluated, &cfg, args.apply);
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&outcomes)?);
            } else {
                print_outcomes(&outcomes, args.apply);
            }
            Ok(())
        }
        Command::Schedule(args) => {
            let status = match args.action {
                ScheduleAction::Install { stale, time, apply } => {
                    let _ = parse_age(&stale)?;
                    install_schedule(&stale, &time, apply)?
                }
                ScheduleAction::Remove => remove_schedule()?,
                ScheduleAction::Status => query_schedule()?,
            };
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&status)?);
            } else {
                println!("[{}] {}", status.platform, status.detail);
            }
            Ok(())
        }
    }
}

fn resolve_roots(cli_roots: &[PathBuf], cfg_roots: &[PathBuf]) -> Result<Vec<PathBuf>> {
    let roots = if !cli_roots.is_empty() {
        cli_roots.to_vec()
    } else {
        cfg_roots.to_vec()
    };
    if roots.is_empty() {
        bail!("no scan roots configured; pass --root <DIR> or run `wtsweep init`");
    }
    Ok(roots)
}
