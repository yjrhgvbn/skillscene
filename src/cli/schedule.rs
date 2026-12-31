use std::fs::{self, OpenOptions};
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use chrono::Utc;
use serde::{Deserialize, Serialize};

use crate::cli::commands::{apply_cli_auto_sync, cli_auto_sync_enabled};
use crate::cli::upgrade::{
    check_cli_update_cached, get_cached_cli_update_status, CliUpdateStatus, UpgradeEndpoints,
};
use crate::cli::{CliContext, CommandOutput, ScheduleCommand};
#[cfg(not(target_os = "macos"))]
use crate::error::AppError;
use crate::error::Result;
use crate::store::{
    apply_skill_updates_batch, check_all_skill_updates, is_interval_elapsed,
    validate_update_interval_hours, ProcessLock, SkillScenePaths, StateDb, UpdateMode,
};

pub const ENV_NO_UPDATE_CHECK: &str = "SKILLSCENE_NO_UPDATE_CHECK";
pub const ENV_FORCE_UPDATE_NOTICE: &str = "SKILLSCENE_FORCE_UPDATE_NOTICE";
pub const ENV_SCHEDULE_NO_OS_REGISTER: &str = "SKILLSCENE_SCHEDULE_NO_OS_REGISTER";

const LAUNCHD_LABEL: &str = "com.skillscene.autoupdate";
#[cfg(target_os = "linux")]
const SYSTEMD_UNIT_NAME: &str = "skillscene-autoupdate";
#[cfg(target_os = "windows")]
const WINDOWS_TASK_NAME: &str = "SkillSceneAutoUpdate";
const CRONTAB_BEGIN: &str = "# BEGIN SKILLSCENE AUTO-UPDATE";
const CRONTAB_END: &str = "# END SKILLSCENE AUTO-UPDATE";
const MAX_LOG_BYTES: u64 = 256 * 1024;

/// Status of the OS-level periodic background auto-update schedule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduleStatus {
    pub supported: bool,
    /// `"launchd" | "systemd" | "crontab" | "schtasks" | "unsupported"`
    pub backend: String,
    pub enabled: bool,
    pub interval_hours: u32,
    pub allow_removals: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_path: Option<PathBuf>,
    pub log_path: PathBuf,
    #[serde(default)]
    pub recent_logs: Vec<String>,
}

/// Summary report produced by `schedule run-now` and internal `__bg-check`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackgroundUpdateReport {
    pub skipped_busy: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cli_update: Option<CliUpdateStatus>,
    pub skills_checked: usize,
    pub skills_outdated: usize,
    pub skills_updated: usize,
    pub skills_failed: usize,
    pub auto_synced: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_error: Option<String>,
}

fn is_env_truthy(var: &str) -> bool {
    std::env::var(var)
        .ok()
        .map(|v| {
            matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        })
        .unwrap_or(false)
}

fn xml_escape(raw: &str) -> String {
    raw.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn shell_single_quote(raw: &str) -> String {
    format!("'{}'", raw.replace('\'', "'\\''"))
}

fn resolve_runner_binary(ctx: &CliContext) -> PathBuf {
    let bridge = ctx.paths.bridge_binary();
    if bridge.is_file() {
        bridge
    } else {
        std::env::current_exe().unwrap_or(bridge)
    }
}

/// Appends one timestamped line to `<home>/logs/autoupdate.log` with bounded 256 KB rotation.
pub fn append_autoupdate_log(paths: &SkillScenePaths, message: &str) {
    let log_path = paths.autoupdate_log_file();
    if let Some(parent) = log_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(meta) = fs::metadata(&log_path) {
        if meta.len() > MAX_LOG_BYTES {
            let trimmed = read_recent_autoupdate_logs(paths, 200).join("\n");
            let _ = fs::write(&log_path, format!("{trimmed}\n"));
        }
    }
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&log_path) {
        let ts = Utc::now().to_rfc3339();
        let _ = writeln!(f, "[{ts}] {message}");
    }
}

/// Reads the last `max_lines` non-empty lines from `<home>/logs/autoupdate.log`.
pub fn read_recent_autoupdate_logs(paths: &SkillScenePaths, max_lines: usize) -> Vec<String> {
    let log_path = paths.autoupdate_log_file();
    let Ok(content) = fs::read_to_string(&log_path) else {
        return Vec::new();
    };
    let lines: Vec<String> = content
        .lines()
        .map(str::trim_end)
        .filter(|l| !l.is_empty())
        .map(ToString::to_string)
        .collect();
    if lines.len() <= max_lines {
        lines
    } else {
        lines[lines.len() - max_lines..].to_vec()
    }
}

/// Renders a macOS user LaunchAgent `.plist` for `com.skillscene.autoupdate`.
pub fn render_launchd_plist(
    binary: &Path,
    home: &Path,
    user_home: &Path,
    interval_hours: u32,
    allow_removals: bool,
    log_path: &Path,
) -> String {
    let interval_secs = u64::from(interval_hours.max(1)) * 3600;
    let mut args = vec![
        binary.to_string_lossy().into_owned(),
        "--home".to_string(),
        home.to_string_lossy().into_owned(),
        "--user-home".to_string(),
        user_home.to_string_lossy().into_owned(),
        "schedule".to_string(),
        "run-now".to_string(),
    ];
    if allow_removals {
        args.push("--allow-removals".to_string());
    }
    let args_xml: String = args
        .iter()
        .map(|a| format!("        <string>{}</string>\n", xml_escape(a)))
        .collect();
    let log_xml = xml_escape(&log_path.to_string_lossy());

    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{LAUNCHD_LABEL}</string>
    <key>ProgramArguments</key>
    <array>
{args_xml}    </array>
    <key>StartInterval</key>
    <integer>{interval_secs}</integer>
    <key>RunAtLoad</key>
    <false/>
    <key>EnvironmentVariables</key>
    <dict>
        <key>PATH</key>
        <string>/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin</string>
        <key>{ENV_NO_UPDATE_CHECK}</key>
        <string>1</string>
    </dict>
    <key>StandardOutPath</key>
    <string>{log_xml}</string>
    <key>StandardErrorPath</key>
    <string>{log_xml}</string>
</dict>
</plist>
"#
    )
}

/// Parses `(interval_hours, allow_removals)` from a generated launchd plist.
pub fn parse_launchd_plist_meta(xml: &str) -> (Option<u32>, bool) {
    let allow_removals = xml.contains("--allow-removals");
    let interval_hours = xml
        .split("<key>StartInterval</key>")
        .nth(1)
        .and_then(|rest| rest.split("<integer>").nth(1))
        .and_then(|rest| rest.split("</integer>").next())
        .and_then(|num| num.trim().parse::<u64>().ok())
        .map(|secs| ((secs / 3600).max(1)) as u32);
    (interval_hours, allow_removals)
}

/// Renders a Linux `systemd --user` service unit file.
pub fn render_systemd_service(
    binary: &Path,
    home: &Path,
    user_home: &Path,
    allow_removals: bool,
) -> String {
    let mut exec = format!(
        "{} --home {} --user-home {} schedule run-now",
        shell_single_quote(&binary.to_string_lossy()),
        shell_single_quote(&home.to_string_lossy()),
        shell_single_quote(&user_home.to_string_lossy()),
    );
    if allow_removals {
        exec.push_str(" --allow-removals");
    }
    format!(
        "[Unit]\nDescription=SkillScene periodic skill and version update\n\n[Service]\nType=oneshot\nEnvironment={ENV_NO_UPDATE_CHECK}=1\nExecStart={exec}\n"
    )
}

/// Renders a Linux `systemd --user` timer unit file.
pub fn render_systemd_timer(interval_hours: u32) -> String {
    let hours = interval_hours.max(1);
    format!(
        "[Unit]\nDescription=Run SkillScene auto-update every {hours}h\n\n[Timer]\nOnBootSec=10m\nOnUnitActiveSec={hours}h\nPersistent=true\n\n[Install]\nWantedBy=timers.target\n"
    )
}

/// Renders a managed crontab entry block for Linux hosts without `systemd --user`.
pub fn render_crontab_block(
    binary: &Path,
    home: &Path,
    user_home: &Path,
    interval_hours: u32,
    allow_removals: bool,
    log_path: &Path,
) -> String {
    let hours = interval_hours.max(1);
    let cron_expr = if hours >= 24 {
        let days = (hours / 24).clamp(1, 30);
        if days == 1 {
            "15 4 * * *".to_string()
        } else {
            format!("15 4 */{days} * *")
        }
    } else {
        format!("15 */{hours} * * *")
    };
    let mut cmd = format!(
        "{ENV_NO_UPDATE_CHECK}=1 {} --home {} --user-home {} schedule run-now",
        shell_single_quote(&binary.to_string_lossy()),
        shell_single_quote(&home.to_string_lossy()),
        shell_single_quote(&user_home.to_string_lossy()),
    );
    if allow_removals {
        cmd.push_str(" --allow-removals");
    }
    let log_q = shell_single_quote(&log_path.to_string_lossy());
    format!("{CRONTAB_BEGIN}\n{cron_expr} {cmd} >> {log_q} 2>&1\n{CRONTAB_END}\n")
}

#[cfg(target_os = "macos")]
fn launchd_plist_path(user_home: &Path) -> PathBuf {
    user_home
        .join("Library")
        .join("LaunchAgents")
        .join(format!("{LAUNCHD_LABEL}.plist"))
}

#[cfg(target_os = "macos")]
fn current_uid_string() -> Option<String> {
    Command::new("id")
        .arg("-u")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
}

#[cfg(target_os = "linux")]
fn systemd_user_dir(user_home: &Path) -> PathBuf {
    user_home.join(".config").join("systemd").join("user")
}

#[cfg(target_os = "linux")]
fn systemd_available() -> bool {
    Command::new("systemctl")
        .args(["--user", "status"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok()
}

/// Inspects current OS-level periodic auto-update schedule status.
pub fn get_schedule_status(ctx: &CliContext) -> Result<ScheduleStatus> {
    ctx.paths.ensure_layout()?;
    let db = StateDb::open(&ctx.paths.state_db())?;
    let settings = db.get_app_settings()?;
    let default_interval = settings.update_interval_hours;
    let log_path = ctx.paths.autoupdate_log_file();
    let recent_logs = read_recent_autoupdate_logs(&ctx.paths, 15);

    #[cfg(target_os = "macos")]
    {
        let plist_path = launchd_plist_path(&ctx.user_home);
        if plist_path.is_file() {
            let xml = fs::read_to_string(&plist_path).unwrap_or_default();
            let (parsed_hours, allow_removals) = parse_launchd_plist_meta(&xml);
            return Ok(ScheduleStatus {
                supported: true,
                backend: "launchd".to_string(),
                enabled: true,
                interval_hours: parsed_hours.unwrap_or(default_interval),
                allow_removals,
                config_path: Some(plist_path),
                log_path,
                recent_logs,
            });
        }
        Ok(ScheduleStatus {
            supported: true,
            backend: "launchd".to_string(),
            enabled: false,
            interval_hours: default_interval,
            allow_removals: false,
            config_path: Some(plist_path),
            log_path,
            recent_logs,
        })
    }

    #[cfg(target_os = "linux")]
    {
        let dir = systemd_user_dir(&ctx.user_home);
        let timer_path = dir.join(format!("{SYSTEMD_UNIT_NAME}.timer"));
        let service_path = dir.join(format!("{SYSTEMD_UNIT_NAME}.service"));
        if timer_path.is_file() {
            let timer_txt = fs::read_to_string(&timer_path).unwrap_or_default();
            let svc_txt = fs::read_to_string(&service_path).unwrap_or_default();
            let parsed_hours = timer_txt
                .lines()
                .find_map(|l| l.trim().strip_prefix("OnUnitActiveSec="))
                .and_then(|v| v.trim_end_matches('h').parse::<u32>().ok());
            return Ok(ScheduleStatus {
                supported: true,
                backend: "systemd".to_string(),
                enabled: true,
                interval_hours: parsed_hours.unwrap_or(default_interval),
                allow_removals: svc_txt.contains("--allow-removals"),
                config_path: Some(timer_path),
                log_path,
                recent_logs,
            });
        }
        if !is_env_truthy(ENV_SCHEDULE_NO_OS_REGISTER) {
            if let Ok(out) = Command::new("crontab").arg("-l").output() {
                if out.status.success() {
                    let txt = String::from_utf8_lossy(&out.stdout);
                    if txt.contains(CRONTAB_BEGIN) {
                        return Ok(ScheduleStatus {
                            supported: true,
                            backend: "crontab".to_string(),
                            enabled: true,
                            interval_hours: default_interval,
                            allow_removals: txt.contains("--allow-removals"),
                            config_path: None,
                            log_path,
                            recent_logs,
                        });
                    }
                }
            }
        }
        Ok(ScheduleStatus {
            supported: true,
            backend: if systemd_available() {
                "systemd".to_string()
            } else {
                "crontab".to_string()
            },
            enabled: false,
            interval_hours: default_interval,
            allow_removals: false,
            config_path: Some(timer_path),
            log_path,
            recent_logs,
        })
    }

    #[cfg(target_os = "windows")]
    {
        let enabled = if is_env_truthy(ENV_SCHEDULE_NO_OS_REGISTER) {
            false
        } else {
            Command::new("schtasks")
                .args(["/Query", "/TN", WINDOWS_TASK_NAME])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .map(|s| s.success())
                .unwrap_or(false)
        };
        Ok(ScheduleStatus {
            supported: true,
            backend: "schtasks".to_string(),
            enabled,
            interval_hours: default_interval,
            allow_removals: false,
            config_path: None,
            log_path,
            recent_logs,
        })
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        Ok(ScheduleStatus {
            supported: false,
            backend: "unsupported".to_string(),
            enabled: false,
            interval_hours: default_interval,
            allow_removals: false,
            config_path: None,
            log_path,
            recent_logs,
        })
    }
}

/// Installs or updates the OS-level user periodic auto-update schedule.
pub fn enable_schedule(
    ctx: &CliContext,
    interval_hours: Option<u32>,
    allow_removals: bool,
) -> Result<ScheduleStatus> {
    ctx.paths.ensure_layout()?;
    let db = StateDb::open(&ctx.paths.state_db())?;
    let mut settings = db.get_app_settings()?;
    let hours = match interval_hours {
        Some(h) => validate_update_interval_hours(h)?,
        None => settings.update_interval_hours,
    };
    if settings.update_interval_hours != hours || settings.update_mode != UpdateMode::Auto {
        settings.update_interval_hours = hours;
        settings.update_mode = UpdateMode::Auto;
        db.save_app_settings(&settings)?;
    }

    let binary = resolve_runner_binary(ctx);
    let log_path = ctx.paths.autoupdate_log_file();
    let _ = fs::create_dir_all(ctx.paths.logs_dir());
    let skip_os = is_env_truthy(ENV_SCHEDULE_NO_OS_REGISTER);

    #[cfg(target_os = "macos")]
    {
        let plist_path = launchd_plist_path(&ctx.user_home);
        if let Some(parent) = plist_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let xml = render_launchd_plist(
            &binary,
            ctx.paths.home(),
            &ctx.user_home,
            hours,
            allow_removals,
            &log_path,
        );
        fs::write(&plist_path, xml)?;

        if !skip_os {
            let plist_str = plist_path.to_string_lossy().into_owned();
            if let Some(uid) = current_uid_string() {
                let domain = format!("gui/{uid}");
                let _ = Command::new("launchctl")
                    .args(["bootout", &domain, &plist_str])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
                let boot = Command::new("launchctl")
                    .args(["bootstrap", &domain, &plist_str])
                    .output();
                if !boot.as_ref().is_ok_and(|o| o.status.success()) {
                    let _ = Command::new("launchctl")
                        .args(["load", "-w", &plist_str])
                        .status();
                }
            } else {
                let _ = Command::new("launchctl")
                    .args(["unload", &plist_str])
                    .status();
                let _ = Command::new("launchctl")
                    .args(["load", "-w", &plist_str])
                    .status();
            }
        }
        get_schedule_status(ctx)
    }

    #[cfg(target_os = "linux")]
    {
        if skip_os || systemd_available() {
            let dir = systemd_user_dir(&ctx.user_home);
            fs::create_dir_all(&dir)?;
            let svc_path = dir.join(format!("{SYSTEMD_UNIT_NAME}.service"));
            let timer_path = dir.join(format!("{SYSTEMD_UNIT_NAME}.timer"));
            fs::write(
                &svc_path,
                render_systemd_service(&binary, ctx.paths.home(), &ctx.user_home, allow_removals),
            )?;
            fs::write(&timer_path, render_systemd_timer(hours))?;
            if !skip_os {
                let _ = Command::new("systemctl")
                    .args(["--user", "daemon-reload"])
                    .status();
                let out = Command::new("systemctl")
                    .args([
                        "--user",
                        "enable",
                        "--now",
                        &format!("{SYSTEMD_UNIT_NAME}.timer"),
                    ])
                    .output()?;
                if !out.status.success() {
                    return Err(AppError::io_msg(format!(
                        "systemctl enable timer failed: {}",
                        String::from_utf8_lossy(&out.stderr).trim()
                    )));
                }
            }
            return get_schedule_status(ctx);
        }

        // Fallback to user crontab
        let existing = Command::new("crontab")
            .arg("-l")
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default();
        let cleaned = strip_crontab_block(&existing);
        let block = render_crontab_block(
            &binary,
            ctx.paths.home(),
            &ctx.user_home,
            hours,
            allow_removals,
            &log_path,
        );
        let next = if cleaned.trim().is_empty() {
            block
        } else {
            format!("{}\n{}", cleaned.trim_end(), block)
        };
        let mut child = Command::new("crontab")
            .arg("-")
            .stdin(Stdio::piped())
            .spawn()?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(next.as_bytes())?;
        }
        let status = child.wait()?;
        if !status.success() {
            return Err(AppError::io_msg("Failed to install crontab entry"));
        }
        get_schedule_status(ctx)
    }

    #[cfg(target_os = "windows")]
    {
        let _ = &log_path;
        if !skip_os {
            let mut tr = format!(
                "\"{}\" --home \"{}\" --user-home \"{}\" schedule run-now",
                binary.display(),
                ctx.paths.home().display(),
                ctx.user_home.display()
            );
            if allow_removals {
                tr.push_str(" --allow-removals");
            }
            let mo = hours.clamp(1, 23).to_string();
            let out = Command::new("schtasks")
                .args([
                    "/Create",
                    "/F",
                    "/SC",
                    "HOURLY",
                    "/MO",
                    &mo,
                    "/TN",
                    WINDOWS_TASK_NAME,
                    "/TR",
                    &tr,
                ])
                .output()?;
            if !out.status.success() {
                return Err(AppError::io_msg(format!(
                    "schtasks /Create failed: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                )));
            }
        }
        get_schedule_status(ctx)
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        Err(AppError::invalid_config(
            "OS-level background schedule is not supported on this platform",
        ))
    }
}

#[cfg(target_os = "linux")]
fn strip_crontab_block(raw: &str) -> String {
    let mut out = Vec::new();
    let mut inside = false;
    for line in raw.lines() {
        if line.trim() == CRONTAB_BEGIN {
            inside = true;
            continue;
        }
        if line.trim() == CRONTAB_END {
            inside = false;
            continue;
        }
        if !inside {
            out.push(line);
        }
    }
    out.join("\n")
}

/// Disables and removes the OS-level periodic auto-update schedule.
pub fn disable_schedule(ctx: &CliContext) -> Result<ScheduleStatus> {
    ctx.paths.ensure_layout()?;
    let skip_os = is_env_truthy(ENV_SCHEDULE_NO_OS_REGISTER);

    #[cfg(target_os = "macos")]
    {
        let plist_path = launchd_plist_path(&ctx.user_home);
        if !skip_os && plist_path.is_file() {
            let plist_str = plist_path.to_string_lossy().into_owned();
            if let Some(uid) = current_uid_string() {
                let domain = format!("gui/{uid}");
                let _ = Command::new("launchctl")
                    .args(["bootout", &domain, &plist_str])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            } else {
                let _ = Command::new("launchctl")
                    .args(["unload", &plist_str])
                    .status();
            }
        }
        if plist_path.exists() {
            let _ = fs::remove_file(&plist_path);
        }
    }

    #[cfg(target_os = "linux")]
    {
        let dir = systemd_user_dir(&ctx.user_home);
        let timer_path = dir.join(format!("{SYSTEMD_UNIT_NAME}.timer"));
        let svc_path = dir.join(format!("{SYSTEMD_UNIT_NAME}.service"));
        if !skip_os && timer_path.is_file() {
            let _ = Command::new("systemctl")
                .args([
                    "--user",
                    "disable",
                    "--now",
                    &format!("{SYSTEMD_UNIT_NAME}.timer"),
                ])
                .status();
        }
        let _ = fs::remove_file(&timer_path);
        let _ = fs::remove_file(&svc_path);
        if !skip_os {
            let _ = Command::new("systemctl")
                .args(["--user", "daemon-reload"])
                .status();
            if let Ok(out) = Command::new("crontab").arg("-l").output() {
                if out.status.success() {
                    let raw = String::from_utf8_lossy(&out.stdout);
                    if raw.contains(CRONTAB_BEGIN) {
                        let cleaned = strip_crontab_block(&raw);
                        if let Ok(mut child) = Command::new("crontab")
                            .arg("-")
                            .stdin(Stdio::piped())
                            .spawn()
                        {
                            if let Some(mut stdin) = child.stdin.take() {
                                let _ = stdin.write_all(cleaned.as_bytes());
                            }
                            let _ = child.wait();
                        }
                    }
                }
            }
        }
    }

    #[cfg(target_os = "windows")]
    {
        if !skip_os {
            let _ = Command::new("schtasks")
                .args(["/Delete", "/F", "/TN", WINDOWS_TASK_NAME])
                .status();
        }
    }

    get_schedule_status(ctx)
}

/// Runs one background update cycle (used by both `__bg-check` and `schedule run-now`):
/// - Uses a non-blocking lock on `<home>/.bg-check.lock` so concurrent workers never overlap.
/// - Checks SkillScene CLI release version (respecting interval unless `force_check`).
/// - Checks installed skills (and applies updates + auto-sync when `apply_updates` is true).
pub fn run_background_update_cycle(
    ctx: &CliContext,
    endpoints: &UpgradeEndpoints,
    allow_removals: bool,
    apply_updates: bool,
    force_check: bool,
) -> Result<BackgroundUpdateReport> {
    ctx.paths.ensure_layout()?;
    let Some(_bg_lock) = ProcessLock::try_acquire_exclusive(&ctx.paths.bg_check_lock_file())? else {
        return Ok(BackgroundUpdateReport {
            skipped_busy: true,
            cli_update: None,
            skills_checked: 0,
            skills_outdated: 0,
            skills_updated: 0,
            skills_failed: 0,
            auto_synced: false,
            sync_error: None,
        });
    };

    let settings = {
        let db = StateDb::open(&ctx.paths.state_db())?;
        db.get_app_settings()?
    };
    let now = Utc::now();

    // 1. CLI self-update check (silently ignore network failures so skill updates still run)
    let cli_update = {
        let db = StateDb::open(&ctx.paths.state_db())?;
        if force_check
            || is_interval_elapsed(
                settings.cli_update_checked_at.as_deref(),
                settings.update_interval_hours,
                now,
            )
        {
            match check_cli_update_cached(&db, env!("CARGO_PKG_VERSION"), endpoints, true) {
                Ok(status) => Some(status),
                Err(_) => Some(get_cached_cli_update_status(&db, env!("CARGO_PKG_VERSION"))),
            }
        } else {
            Some(get_cached_cli_update_status(&db, env!("CARGO_PKG_VERSION")))
        }
    };

    // 2. Skill update check & optional apply
    let mut skills_checked = 0usize;
    let mut skills_outdated = 0usize;
    let mut skills_updated = 0usize;
    let mut skills_failed = 0usize;
    let mut auto_synced = false;
    let mut sync_error = None;

    let should_check_skills = force_check
        || is_interval_elapsed(
            settings.last_update_check_at.as_deref(),
            settings.update_interval_hours,
            now,
        );

    if should_check_skills {
        let check_res = {
            let db = StateDb::open(&ctx.paths.state_db())?;
            check_all_skill_updates(&ctx.paths, &db)
        };
        if let Ok(report) = check_res {
            skills_checked = report.total;
            skills_outdated = report.outdated_count;

            if apply_updates && report.outdated_count > 0 {
                let outdated_ids: Vec<String> = report
                    .skills
                    .iter()
                    .filter(|s| s.update_available)
                    .map(|s| s.skill_id.clone())
                    .collect();
                let batch_res = {
                    let _lock = ProcessLock::acquire_exclusive(&ctx.paths.process_lock_file())?;
                    let mut db = StateDb::open(&ctx.paths.state_db())?;
                    apply_skill_updates_batch(
                        &ctx.paths,
                        &mut db,
                        Some(&outdated_ids),
                        allow_removals,
                    )
                };
                if let Ok(batch) = batch_res {
                    skills_updated = batch.updated.len();
                    skills_failed = batch.failed.len();
                    if skills_updated > 0 && cli_auto_sync_enabled(ctx) {
                        let dummy = CommandOutput::ok(&serde_json::json!({}), "")?;
                        let synced_out = apply_cli_auto_sync(ctx, dummy);
                        auto_synced = synced_out
                            .json_data
                            .get("auto_synced")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false);
                        sync_error = synced_out
                            .json_data
                            .get("sync_error")
                            .and_then(|v| v.as_str())
                            .map(ToString::to_string);
                    }
                }
            }
        }
    }

    let cli_tag_note = cli_update
        .as_ref()
        .filter(|c| c.update_available)
        .and_then(|c| c.latest_tag.as_deref())
        .map(|tag| format!(" cli_update={tag}"))
        .unwrap_or_default();
    if skills_updated > 0 || skills_outdated > 0 || !cli_tag_note.is_empty() || force_check {
        append_autoupdate_log(
            &ctx.paths,
            &format!(
                "checked={} outdated={} updated={} failed={} synced={}{}",
                skills_checked,
                skills_outdated,
                skills_updated,
                skills_failed,
                auto_synced,
                cli_tag_note
            ),
        );
    }

    Ok(BackgroundUpdateReport {
        skipped_busy: false,
        cli_update,
        skills_checked,
        skills_outdated,
        skills_updated,
        skills_failed,
        auto_synced,
        sync_error,
    })
}

/// Formats optional human-friendly stderr update notices from locally cached state (zero I/O latency).
pub fn format_runtime_update_notices(
    db: &StateDb,
    current_version: &str,
    include_skill_notice: bool,
) -> Vec<String> {
    let Ok(settings) = db.get_app_settings() else {
        return Vec::new();
    };
    if !settings.update_mode.checks_enabled() {
        return Vec::new();
    }
    let zh = !settings.ui_lang.eq_ignore_ascii_case("en");
    let mut lines = Vec::new();

    let cli_status = get_cached_cli_update_status(db, current_version);
    if cli_status.update_available {
        if let Some(latest) = cli_status.latest_version {
            if zh {
                lines.push(format!(
                    "提示: SkillScene 有新版本可用 v{} -> v{}，运行 `skillscene upgrade` 升级",
                    cli_status.current_version, latest
                ));
            } else {
                lines.push(format!(
                    "Update available: SkillScene v{} -> v{}. Run `skillscene upgrade` to update.",
                    cli_status.current_version, latest
                ));
            }
        }
    }

    if include_skill_notice {
        if let Ok(statuses) = db.list_skill_update_statuses() {
            let outdated = statuses.values().filter(|s| s.update_available).count();
            if outdated > 0 {
                if zh {
                    lines.push(format!(
                        "提示: 发现 {} 个技能有新版本可更新，运行 `skillscene lib update` 更新",
                        outdated
                    ));
                } else {
                    lines.push(format!(
                        "Update available: {} skill(s) can be updated. Run `skillscene lib update`.",
                        outdated
                    ));
                }
            }
        }
    }

    lines
}

/// Emits cached runtime update notices to stderr (in interactive non-JSON mode) and,
/// when the configured `update_interval_hours` has elapsed, spawns a detached `__bg-check`
/// process so the current CLI command exits with zero network latency.
pub fn maybe_run_runtime_update_hook(ctx: &CliContext, include_skill_notice: bool) {
    if ctx.json
        || is_env_truthy("CI")
        || is_env_truthy(ENV_NO_UPDATE_CHECK)
        || !ctx.paths.state_db().is_file()
    {
        return;
    }

    let interactive = std::io::stderr().is_terminal() || is_env_truthy(ENV_FORCE_UPDATE_NOTICE);
    if !interactive {
        return;
    }

    let Ok(db) = StateDb::open(&ctx.paths.state_db()) else {
        return;
    };
    let Ok(settings) = db.get_app_settings() else {
        return;
    };
    if !settings.update_mode.checks_enabled() {
        return;
    }

    for line in format_runtime_update_notices(&db, env!("CARGO_PKG_VERSION"), include_skill_notice)
    {
        eprintln!("{line}");
    }

    let now = Utc::now();
    let cli_stale = is_interval_elapsed(
        settings.cli_update_checked_at.as_deref(),
        settings.update_interval_hours,
        now,
    );
    let has_skills = db.list_skills().map(|s| !s.is_empty()).unwrap_or(false);
    let skills_stale = has_skills
        && is_interval_elapsed(
            settings.last_update_check_at.as_deref(),
            settings.update_interval_hours,
            now,
        );

    if cli_stale || skills_stale {
        if let Ok(exe) = std::env::current_exe() {
            let mut bg = Command::new(exe);
            bg.env(ENV_NO_UPDATE_CHECK, "1")
                .args([
                    "--home",
                    &ctx.paths.home().to_string_lossy(),
                    "--user-home",
                    &ctx.user_home.to_string_lossy(),
                    "__bg-check",
                ])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            let _ = bg.spawn();
        }
    }
}

/// CLI handler for hidden `__bg-check` detached background worker.
pub fn handle_bg_check(ctx: &CliContext) -> Result<CommandOutput> {
    let settings = if ctx.paths.state_db().is_file() {
        StateDb::open(&ctx.paths.state_db())
            .ok()
            .and_then(|db| db.get_app_settings().ok())
            .unwrap_or_default()
    } else {
        Default::default()
    };
    if !settings.update_mode.checks_enabled() {
        let rep = BackgroundUpdateReport {
            skipped_busy: false,
            cli_update: None,
            skills_checked: 0,
            skills_outdated: 0,
            skills_updated: 0,
            skills_failed: 0,
            auto_synced: false,
            sync_error: None,
        };
        return CommandOutput::ok(&rep, "");
    }
    let endpoints = UpgradeEndpoints::default();
    let rep = run_background_update_cycle(
        ctx,
        &endpoints,
        false,
        settings.update_mode.auto_applies(),
        false,
    )?;
    CommandOutput::ok(&rep, "")
}

/// CLI handler for `skillscene schedule <status|enable|disable|run-now>`.
pub fn handle_schedule(ctx: &CliContext, cmd: ScheduleCommand) -> Result<CommandOutput> {
    match cmd {
        ScheduleCommand::Status => {
            let status = get_schedule_status(ctx)?;
            let mut lines = vec![format!(
                "Background schedule ({}): {}",
                status.backend,
                if status.enabled {
                    format!(
                        "ENABLED (every {}h, allow_removals={})",
                        status.interval_hours, status.allow_removals
                    )
                } else {
                    "DISABLED".to_string()
                }
            )];
            if let Some(ref cfg) = status.config_path {
                lines.push(format!("  Config: {}", cfg.display()));
            }
            lines.push(format!("  Log:    {}", status.log_path.display()));
            if !status.recent_logs.is_empty() {
                lines.push("  Recent log entries:".to_string());
                for entry in status.recent_logs.iter().rev().take(5).rev() {
                    lines.push(format!("    {entry}"));
                }
            }
            CommandOutput::ok(&status, lines.join("\n"))
        }
        ScheduleCommand::Enable {
            every,
            allow_removals,
        } => {
            let status = enable_schedule(ctx, every, allow_removals)?;
            let human = format!(
                "Enabled {} background auto-update every {}h (allow_removals={}).\n  Log: {}",
                status.backend,
                status.interval_hours,
                status.allow_removals,
                status.log_path.display()
            );
            CommandOutput::ok(&status, human)
        }
        ScheduleCommand::Disable => {
            let status = disable_schedule(ctx)?;
            let human = format!("Disabled {} background auto-update schedule.", status.backend);
            CommandOutput::ok(&status, human)
        }
        ScheduleCommand::RunNow { allow_removals } => {
            let endpoints = UpgradeEndpoints::default();
            let report =
                run_background_update_cycle(ctx, &endpoints, allow_removals, true, true)?;
            let human = if report.skipped_busy {
                "Skipped: another background update is already running.".to_string()
            } else {
                format!(
                    "Scheduled update finished: checked {}, {} outdated, {} updated, {} failed (auto_synced={}).",
                    report.skills_checked,
                    report.skills_outdated,
                    report.skills_updated,
                    report.skills_failed,
                    report.auto_synced
                )
            };
            let mut warnings = Vec::new();
            if let Some(ref err) = report.sync_error {
                warnings.push(format!("Auto-sync failed: {err}"));
            }
            Ok(CommandOutput::ok(&report, human)?.with_warnings(warnings))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn renders_and_parses_launchd_systemd_and_crontab_schedules() {
        let bin = Path::new("/Users/tester/.skillscene/bin/skillscene");
        let home = Path::new("/Users/tester/.skillscene");
        let uhome = Path::new("/Users/tester");
        let log = Path::new("/Users/tester/.skillscene/logs/autoupdate.log");

        let plist = render_launchd_plist(bin, home, uhome, 12, true, log);
        assert!(plist.contains(LAUNCHD_LABEL));
        assert!(plist.contains("<integer>43200</integer>"));
        assert!(plist.contains("--allow-removals"));
        assert_eq!(parse_launchd_plist_meta(&plist), (Some(12), true));

        let svc = render_systemd_service(bin, home, uhome, false);
        assert!(svc.contains("schedule run-now"));
        assert!(!svc.contains("--allow-removals"));

        let timer = render_systemd_timer(6);
        assert!(timer.contains("OnUnitActiveSec=6h"));

        let cron = render_crontab_block(bin, home, uhome, 6, true, log);
        assert!(cron.contains(CRONTAB_BEGIN));
        assert!(cron.contains("15 */6 * * *"));
        assert!(cron.contains("--allow-removals"));
    }

    #[test]
    fn formats_cached_runtime_notices_and_respects_update_mode() {
        let tmp = TempDir::new().unwrap();
        let paths = SkillScenePaths::from_home(tmp.path().join("ss"));
        paths.ensure_layout().unwrap();
        let db = StateDb::open(&paths.state_db()).unwrap();

        db.save_cli_update_cache(
            "9.9.9",
            "https://github.com/yjrhgvbn/skillscene/releases/tag/v9.9.9",
            &Utc::now().to_rfc3339(),
        )
        .unwrap();

        let zh_notices = format_runtime_update_notices(&db, "0.2.2", true);
        assert_eq!(zh_notices.len(), 1);
        assert!(zh_notices[0].contains("v0.2.2 -> v9.9.9"));
        assert!(zh_notices[0].contains("skillscene upgrade"));

        // Switching update_mode to manual silences notices
        let mut settings = db.get_app_settings().unwrap();
        settings.update_mode = UpdateMode::Manual;
        db.save_app_settings(&settings).unwrap();
        assert!(format_runtime_update_notices(&db, "0.2.2", true).is_empty());
    }

    #[test]
    fn schedule_status_always_serializes_empty_recent_logs_array() {
        let status = ScheduleStatus {
            supported: true,
            backend: "launchd".to_string(),
            enabled: true,
            interval_hours: 24,
            allow_removals: false,
            config_path: Some(PathBuf::from(
                "/Users/tester/Library/LaunchAgents/com.skillscene.autoupdate.plist",
            )),
            log_path: PathBuf::from("/Users/tester/.skillscene/logs/autoupdate.log"),
            recent_logs: Vec::new(),
        };
        let json = serde_json::to_value(&status).unwrap();
        assert_eq!(json["recent_logs"], serde_json::json!([]));
    }
}
