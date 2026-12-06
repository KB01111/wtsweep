use std::env;
use std::process::Command;

use anyhow::{Context, Result, bail};
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct ScheduleStatus {
    pub platform: &'static str,
    pub installed: bool,
    pub detail: String,
}

const TASK_NAME: &str = "wtsweep-daily-clean";

pub fn install_schedule(stale: &str, time: &str, apply: bool) -> Result<ScheduleStatus> {
    let exe = env::current_exe().context("could not resolve wtsweep binary path")?;
    let exe_str = exe.to_string_lossy().to_string();
    let apply_flag = if apply { " --apply" } else { "" };

    #[cfg(windows)]
    {
        let tr = format!("\"{exe_str}\" clean --stale {stale}{apply_flag}");
        let out = Command::new("schtasks")
            .args([
                "/Create",
                "/TN",
                TASK_NAME,
                "/SC",
                "DAILY",
                "/ST",
                time,
                "/TR",
                &tr,
                "/F",
            ])
            .output()
            .context("failed to run schtasks")?;
        if !out.status.success() {
            bail!(
                "schtasks /Create failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        Ok(ScheduleStatus {
            platform: "windows-task-scheduler",
            installed: true,
            detail: format!("Task '{TASK_NAME}' scheduled daily at {time}: {tr}"),
        })
    }

    #[cfg(target_os = "macos")]
    {
        let mut parts = time.split(':');
        let hour: u32 = parts.next().unwrap_or("3").parse().unwrap_or(3);
        let minute: u32 = parts.next().unwrap_or("30").parse().unwrap_or(30);
        let home = directories::BaseDirs::new()
            .context("could not locate home directory")?
            .home_dir()
            .to_path_buf();
        let plist_dir = home.join("Library").join("LaunchAgents");
        std::fs::create_dir_all(&plist_dir)?;
        let plist_path = plist_dir.join(format!("dev.wtsweep.{TASK_NAME}.plist"));
        let mut args_xml = format!(
            "<string>{exe_str}</string>\n    <string>clean</string>\n    <string>--stale</string>\n    <string>{stale}</string>"
        );
        if apply {
            args_xml.push_str("\n    <string>--apply</string>");
        }
        let plist = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>dev.wtsweep.{TASK_NAME}</string>
  <key>ProgramArguments</key>
  <array>
    {args_xml}
  </array>
  <key>StartCalendarInterval</key>
  <dict><key>Hour</key><integer>{hour}</integer><key>Minute</key><integer>{minute}</integer></dict>
</dict>
</plist>
"#
        );
        std::fs::write(&plist_path, plist)?;
        let _ = Command::new("launchctl").args(["unload"]).arg(&plist_path).output();
        let out = Command::new("launchctl").args(["load"]).arg(&plist_path).output()?;
        if !out.status.success() {
            bail!(
                "launchctl load failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        Ok(ScheduleStatus {
            platform: "macos-launchd",
            installed: true,
            detail: format!("Loaded {} (daily at {:02}:{:02})", plist_path.display(), hour, minute),
        })
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let home = directories::BaseDirs::new()
            .context("could not locate home directory")?
            .home_dir()
            .to_path_buf();
        let unit_dir = home.join(".config").join("systemd").join("user");
        std::fs::create_dir_all(&unit_dir)?;
        let service = format!(
            "[Unit]\nDescription=wtsweep daily worktree cleanup\n\n[Service]\nType=oneshot\nExecStart=\"{exe_str}\" clean --stale {stale}{apply_flag}\n"
        );
        let timer = format!(
            "[Unit]\nDescription=Run wtsweep daily\n\n[Timer]\nOnCalendar=*-*-* {time}:00\nPersistent=true\n\n[Install]\nWantedBy=timers.target\n"
        );
        std::fs::write(unit_dir.join(format!("{TASK_NAME}.service")), service)?;
        std::fs::write(unit_dir.join(format!("{TASK_NAME}.timer")), timer)?;
        let _ = Command::new("systemctl").args(["--user", "daemon-reload"]).output();
        let out = Command::new("systemctl")
            .args(["--user", "enable", "--now", &format!("{TASK_NAME}.timer")])
            .output()?;
        if !out.status.success() {
            bail!(
                "systemctl --user enable failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        Ok(ScheduleStatus {
            platform: "linux-systemd-user",
            installed: true,
            detail: format!("Enabled {TASK_NAME}.timer daily at {time}"),
        })
    }
}

pub fn remove_schedule() -> Result<ScheduleStatus> {
    #[cfg(windows)]
    {
        let out = Command::new("schtasks")
            .args(["/Delete", "/TN", TASK_NAME, "/F"])
            .output()
            .context("failed to run schtasks /Delete")?;
        if !out.status.success() {
            bail!(
                "schtasks /Delete failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        Ok(ScheduleStatus {
            platform: "windows-task-scheduler",
            installed: false,
            detail: format!("Removed Task Scheduler job '{TASK_NAME}'"),
        })
    }

    #[cfg(target_os = "macos")]
    {
        let home = directories::BaseDirs::new()
            .context("could not locate home directory")?
            .home_dir()
            .to_path_buf();
        let plist_path = home
            .join("Library")
            .join("LaunchAgents")
            .join(format!("dev.wtsweep.{TASK_NAME}.plist"));
        let _ = Command::new("launchctl").args(["unload"]).arg(&plist_path).output();
        if plist_path.exists() {
            std::fs::remove_file(&plist_path)?;
        }
        Ok(ScheduleStatus {
            platform: "macos-launchd",
            installed: false,
            detail: format!("Removed {}", plist_path.display()),
        })
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = Command::new("systemctl")
            .args(["--user", "disable", "--now", &format!("{TASK_NAME}.timer")])
            .output();
        let home = directories::BaseDirs::new()
            .context("could not locate home directory")?
            .home_dir()
            .to_path_buf();
        let unit_dir = home.join(".config").join("systemd").join("user");
        let _ = std::fs::remove_file(unit_dir.join(format!("{TASK_NAME}.service")));
        let _ = std::fs::remove_file(unit_dir.join(format!("{TASK_NAME}.timer")));
        let _ = Command::new("systemctl").args(["--user", "daemon-reload"]).output();
        Ok(ScheduleStatus {
            platform: "linux-systemd-user",
            installed: false,
            detail: format!("Removed {TASK_NAME}.timer"),
        })
    }
}

pub fn query_schedule() -> Result<ScheduleStatus> {
    #[cfg(windows)]
    {
        let out = Command::new("schtasks")
            .args(["/Query", "/TN", TASK_NAME, "/FO", "LIST"])
            .output()
            .context("failed to run schtasks /Query")?;
        let installed = out.status.success();
        let detail = if installed {
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        } else {
            format!("Task '{TASK_NAME}' is not installed")
        };
        Ok(ScheduleStatus {
            platform: "windows-task-scheduler",
            installed,
            detail,
        })
    }

    #[cfg(target_os = "macos")]
    {
        let home = directories::BaseDirs::new()
            .context("could not locate home directory")?
            .home_dir()
            .to_path_buf();
        let plist_path = home
            .join("Library")
            .join("LaunchAgents")
            .join(format!("dev.wtsweep.{TASK_NAME}.plist"));
        let installed = plist_path.is_file();
        Ok(ScheduleStatus {
            platform: "macos-launchd",
            installed,
            detail: if installed {
                format!("Installed at {}", plist_path.display())
            } else {
                "Not installed".into()
            },
        })
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let out = Command::new("systemctl")
            .args(["--user", "is-enabled", &format!("{TASK_NAME}.timer")])
            .output();
        let installed = out.as_ref().map(|o| o.status.success()).unwrap_or(false);
        Ok(ScheduleStatus {
            platform: "linux-systemd-user",
            installed,
            detail: if installed {
                format!("{TASK_NAME}.timer is enabled")
            } else {
                format!("{TASK_NAME}.timer is not installed")
            },
        })
    }
}
