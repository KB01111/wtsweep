use comfy_table::{Cell, Color, ContentArrangement, Table, presets::UTF8_FULL_CONDENSED};
use owo_colors::OwoColorize;
use serde::Serialize;

use crate::policy::{ActionOutcome, EvaluatedRepo, Tier};

#[derive(Debug, Serialize)]
pub struct ScanReport {
    pub total_repos: usize,
    pub total_bytes: u64,
    pub tier1_count: usize,
    pub tier1_reclaimable_bytes: u64,
    pub tier2_count: usize,
    pub tier2_reclaimable_bytes: u64,
    pub tier3_count: usize,
    pub protected_count: usize,
    pub items: Vec<EvaluatedRepo>,
}

impl ScanReport {
    pub fn from_items(mut items: Vec<EvaluatedRepo>) -> Self {
        items.sort_by(|a, b| b.repo.total_bytes.cmp(&a.repo.total_bytes));
        let total_repos = items.len();
        let total_bytes = items.iter().map(|i| i.repo.total_bytes).sum();
        let mut tier1_count = 0;
        let mut tier1_reclaimable_bytes = 0;
        let mut tier2_count = 0;
        let mut tier2_reclaimable_bytes = 0;
        let mut tier3_count = 0;
        let mut protected_count = 0;

        for i in &items {
            match i.tier {
                Tier::SafeToRemove => {
                    tier1_count += 1;
                    tier1_reclaimable_bytes += i.reclaimable_bytes;
                }
                Tier::StripArtifacts => {
                    tier2_count += 1;
                    tier2_reclaimable_bytes += i.reclaimable_bytes;
                }
                Tier::CheckpointWip => tier3_count += 1,
                Tier::Protected => protected_count += 1,
            }
        }

        Self {
            total_repos,
            total_bytes,
            tier1_count,
            tier1_reclaimable_bytes,
            tier2_count,
            tier2_reclaimable_bytes,
            tier3_count,
            protected_count,
            items,
        }
    }
}

pub fn print_scan_table(report: &ScanReport) {
    let mut table = Table::new();
    table
        .load_preset(UTF8_FULL_CONDENSED)
        .set_content_arrangement(ContentArrangement::Dynamic)
        .set_header(vec![
            "Tier",
            "Size",
            "Reclaim",
            "Idle",
            "Branch",
            "Path",
            "Reason",
        ]);

    for item in &report.items {
        let (tier_label, color) = match item.tier {
            Tier::SafeToRemove => ("T1 REMOVE", Color::Green),
            Tier::StripArtifacts => ("T2 STRIP", Color::Yellow),
            Tier::CheckpointWip => ("T3 WIP", Color::Cyan),
            Tier::Protected => ("KEEP", Color::DarkGrey),
        };
        let idle_str = if item.idle_hours >= 48 {
            format!("{}d", item.idle_hours / 24)
        } else {
            format!("{}h", item.idle_hours)
        };
        table.add_row(vec![
            Cell::new(tier_label).fg(color),
            Cell::new(format_bytes(item.repo.total_bytes)),
            Cell::new(if item.reclaimable_bytes > 0 {
                format_bytes(item.reclaimable_bytes)
            } else {
                "-".into()
            }),
            Cell::new(idle_str),
            Cell::new(truncate(&item.repo.git.branch, 32)),
            Cell::new(short_path(&item.repo.path.display().to_string(), 48)),
            Cell::new(&item.reason),
        ]);
    }

    println!("{table}");
    println!(
        "\nSummary: {} scanned ({}) | {} Tier-1 remove ({}) | {} Tier-2 strip ({}) | {} Tier-3 WIP | {} protected",
        report.total_repos,
        format_bytes(report.total_bytes),
        report.tier1_count.green(),
        format_bytes(report.tier1_reclaimable_bytes).green(),
        report.tier2_count.yellow(),
        format_bytes(report.tier2_reclaimable_bytes).yellow(),
        report.tier3_count.cyan(),
        report.protected_count,
    );
    let total_reclaim = report.tier1_reclaimable_bytes + report.tier2_reclaimable_bytes;
    println!(
        "Total reclaimable: {}",
        format_bytes(total_reclaim).bold().green()
    );
}

pub fn print_outcomes(outcomes: &[ActionOutcome], apply: bool) {
    if outcomes.is_empty() {
        println!("No eligible items matched the current policy/age threshold.");
        return;
    }

    let mut table = Table::new();
    table
        .load_preset(UTF8_FULL_CONDENSED)
        .set_content_arrangement(ContentArrangement::Dynamic)
        .set_header(vec!["Action", "Reclaimed", "Path", "Detail"]);

    let mut total_bytes = 0u64;
    for o in outcomes {
        total_bytes += o.reclaimed_bytes;
        let detail = match &o.error {
            Some(err) => format!("{} [ERROR: {}]", o.detail, err),
            None => o.detail.clone(),
        };
        let color = if o.error.is_some() {
            Color::Red
        } else if o.applied {
            Color::Green
        } else {
            Color::Yellow
        };
        table.add_row(vec![
            Cell::new(&o.action).fg(color),
            Cell::new(if o.reclaimed_bytes > 0 {
                format_bytes(o.reclaimed_bytes)
            } else {
                "-".into()
            }),
            Cell::new(short_path(&o.path, 52)),
            Cell::new(detail),
        ]);
    }

    println!("{table}");
    if apply {
        println!(
            "\nApplied {} action(s). Total reclaimed: {}",
            outcomes.len(),
            format_bytes(total_bytes).bold().green()
        );
    } else {
        println!(
            "\n[DRY-RUN] {} action(s) planned. Potential reclaim: {} (re-run with --apply to execute)",
            outcomes.len(),
            format_bytes(total_bytes).bold().yellow()
        );
    }
}

pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let head: String = s.chars().take(max.saturating_sub(1)).collect();
        format!("{head}…")
    }
}

fn short_path(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let tail: String = s
            .chars()
            .rev()
            .take(max.saturating_sub(1))
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        format!("…{tail}")
    }
}
