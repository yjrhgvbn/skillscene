use std::cmp::Ordering;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::cli::{CliContext, CommandOutput, UpgradeArgs};
use crate::error::{AppError, ErrorCode, Result};
use crate::schema::GlobalConfig;
use crate::store::{
    github_url_candidates, is_interval_elapsed, resolve_github_mirror, StateDb,
};

pub const DEFAULT_RELEASE_REPO: &str = "yjrhgvbn/skillscene";
const CURL_CONNECT_TIMEOUT_SECS: &str = "10";
const CURL_METADATA_TIMEOUT_SECS: &str = "20";
const CURL_DOWNLOAD_TIMEOUT_SECS: &str = "180";

/// Remote endpoints used to resolve and download SkillScene CLI releases.
#[derive(Debug, Clone)]
pub struct UpgradeEndpoints {
    pub repo: String,
    pub api_latest_url: String,
    pub web_latest_url: String,
    pub download_base_url: String,
    pub release_page_base_url: String,
}

impl UpgradeEndpoints {
    pub fn github(repo: impl Into<String>) -> Self {
        let repo = repo.into();
        Self {
            api_latest_url: format!("https://api.github.com/repos/{repo}/releases/latest"),
            web_latest_url: format!("https://github.com/{repo}/releases/latest"),
            download_base_url: format!("https://github.com/{repo}/releases/download"),
            release_page_base_url: format!("https://github.com/{repo}/releases/tag"),
            repo,
        }
    }
}

impl Default for UpgradeEndpoints {
    fn default() -> Self {
        Self::github(DEFAULT_RELEASE_REPO)
    }
}

/// Cached or live status of whether a newer SkillScene CLI version is available on GitHub Releases.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CliUpdateStatus {
    pub current_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_tag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_url: Option<String>,
    pub update_available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checked_at: Option<String>,
    pub from_cache: bool,
}

/// Structured output returned by `skillscene upgrade` / `skillscene self-update`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpgradeReport {
    pub current_version: String,
    pub target_version: String,
    pub target_tag: String,
    pub target_platform: String,
    /// `"up_to_date" | "update_available" | "downgrade_available" | "upgraded"`
    pub status: String,
    pub update_available: bool,
    pub upgraded: bool,
    pub check_only: bool,
    pub release_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archive: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bridge_path: Option<PathBuf>,
    pub meta_skill_updated: bool,
}

#[derive(Debug, Deserialize)]
struct GitHubLatestRelease {
    #[serde(default)]
    tag_name: String,
    #[serde(default)]
    html_url: Option<String>,
}

struct TempUpgradeDir {
    path: PathBuf,
}

impl TempUpgradeDir {
    fn create() -> Result<Self> {
        let mut suffix_bytes = [0u8; 8];
        let suffix = if getrandom::fill(&mut suffix_bytes).is_ok() {
            hex::encode(suffix_bytes)
        } else {
            format!("{}", std::process::id())
        };
        let path = std::env::temp_dir().join(format!(
            "skillscene-upgrade-{}-{}",
            std::process::id(),
            suffix
        ));
        fs::create_dir_all(&path)?;
        Ok(Self { path })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempUpgradeDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// Detects the Rust release target triple matching `.github/workflows/release.yml`.
pub fn detect_release_target() -> Result<&'static str> {
    target_for_os_arch(std::env::consts::OS, std::env::consts::ARCH)
}

pub(crate) fn target_for_os_arch(os: &str, arch: &str) -> Result<&'static str> {
    match (os, arch) {
        ("macos", "aarch64") => Ok("aarch64-apple-darwin"),
        ("macos", "x86_64") => Ok("x86_64-apple-darwin"),
        ("linux", "x86_64") => Ok("x86_64-unknown-linux-gnu"),
        ("linux", "aarch64") => Ok("aarch64-unknown-linux-gnu"),
        ("windows", "x86_64") => Ok("x86_64-pc-windows-msvc"),
        _ => Err(AppError::with_hint(
            ErrorCode::E_INVALID_CONFIG,
            format!("No prebuilt release binary is published for {os}/{arch}"),
            "Build and install from source with `cargo build --release && ./target/release/skillscene init`.",
        )),
    }
}

pub(crate) fn archive_filename(tag: &str, target: &str) -> String {
    if target.contains("windows") {
        format!("skillscene-{tag}-{target}.zip")
    } else {
        format!("skillscene-{tag}-{target}.tar.gz")
    }
}

pub(crate) fn binary_name_for_target(target: &str) -> &'static str {
    if target.contains("windows") {
        "skillscene.exe"
    } else {
        "skillscene"
    }
}

/// Normalizes a user-supplied or remote version string into a validated `vX.Y.Z` tag.
pub fn normalize_release_tag(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AppError::invalid_config("Release version must not be empty"));
    }
    if trimmed.contains("..")
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || !trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '+'))
    {
        return Err(AppError::invalid_config(format!(
            "Invalid release version/tag '{}'",
            raw
        )));
    }
    let version = trimmed.strip_prefix('v').unwrap_or(trimmed);
    if version.is_empty() {
        return Err(AppError::invalid_config(format!(
            "Invalid release version/tag '{}'",
            raw
        )));
    }
    Ok(format!("v{version}"))
}

pub fn strip_v_prefix(version: &str) -> &str {
    version.trim().strip_prefix('v').unwrap_or(version.trim())
}

#[derive(Debug, PartialEq, Eq)]
struct ParsedSemver {
    major: u64,
    minor: u64,
    patch: u64,
    prerelease: Vec<String>,
}

fn parse_semver(raw: &str) -> Option<ParsedSemver> {
    let clean = strip_v_prefix(raw);
    let without_build = clean.split('+').next()?;
    let (core, pre) = match without_build.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (without_build, None),
    };
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    let prerelease = pre
        .map(|p| p.split('.').map(ToString::to_string).collect())
        .unwrap_or_default();
    Some(ParsedSemver {
        major,
        minor,
        patch,
        prerelease,
    })
}

fn compare_prerelease(a: &[String], b: &[String]) -> Ordering {
    match (a.is_empty(), b.is_empty()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        (false, false) => {
            for (pa, pb) in a.iter().zip(b.iter()) {
                let ord = match (pa.parse::<u64>(), pb.parse::<u64>()) {
                    (Ok(na), Ok(nb)) => na.cmp(&nb),
                    (Ok(_), Err(_)) => Ordering::Less,
                    (Err(_), Ok(_)) => Ordering::Greater,
                    (Err(_), Err(_)) => pa.cmp(pb),
                };
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            a.len().cmp(&b.len())
        }
    }
}

/// Compares two version strings (`0.1.0`, `v0.2.0-rc.1`, etc.) using SemVer ordering.
pub fn compare_versions(a: &str, b: &str) -> Ordering {
    match (parse_semver(a), parse_semver(b)) {
        (Some(sa), Some(sb)) => sa
            .major
            .cmp(&sb.major)
            .then_with(|| sa.minor.cmp(&sb.minor))
            .then_with(|| sa.patch.cmp(&sb.patch))
            .then_with(|| compare_prerelease(&sa.prerelease, &sb.prerelease)),
        _ => strip_v_prefix(a).cmp(strip_v_prefix(b)),
    }
}

/// Parses a `checksums.txt` file (produced by `sha256sum`) and returns the lowercase hex SHA-256
/// digest matching `asset_name`.
pub fn parse_checksum_for_asset(checksums_text: &str, asset_name: &str) -> Result<String> {
    for line in checksums_text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let Some(hash) = parts.next() else {
            continue;
        };
        let Some(raw_name) = parts.next() else {
            continue;
        };
        let normalized_name = raw_name
            .trim_start_matches('*')
            .trim_start_matches("./");
        if normalized_name == asset_name {
            let lower = hash.to_ascii_lowercase();
            if lower.len() != 64 || !lower.chars().all(|c| c.is_ascii_hexdigit()) {
                return Err(AppError::invalid_config(format!(
                    "Malformed SHA-256 entry for '{}' in checksums.txt",
                    asset_name
                )));
            }
            return Ok(lower);
        }
    }
    Err(AppError::not_found(format!(
        "Checksum entry for '{}' not found in checksums.txt",
        asset_name
    )))
}

/// Computes lowercase hex SHA-256 of a file using streaming reads.
pub fn sha256_file_hex(path: &Path) -> Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buf)?;
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
    }
    Ok(hex::encode(hasher.finalize()))
}

fn user_agent() -> String {
    format!("SkillScene/{}", env!("CARGO_PKG_VERSION"))
}

fn curl_get_text(url: &str, accept: &str, timeout_secs: &str) -> Result<String> {
    let ua = user_agent();
    let output = Command::new("curl")
        .args([
            "--silent",
            "--show-error",
            "--fail",
            "--location",
            "--retry",
            "2",
            "--retry-delay",
            "1",
            "--connect-timeout",
            CURL_CONNECT_TIMEOUT_SECS,
            "--max-time",
            timeout_secs,
            "--header",
            &format!("Accept: {accept}"),
            "--header",
            &format!("User-Agent: {ua}"),
            url,
        ])
        .output()
        .map_err(|e| {
            AppError::with_hint(
                ErrorCode::E_IO,
                format!("Failed to execute curl for '{}': {}", url, e),
                "Ensure `curl` is installed and available on PATH.",
            )
        })?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(AppError::with_hint(
            ErrorCode::E_IO,
            format!("HTTP request to '{}' failed: {}", url, stderr),
            "Check your network connection or pass `--version <tag>` explicitly.",
        ));
    }

    String::from_utf8(output.stdout).map_err(|_| {
        AppError::io_msg(format!(
            "Remote response from '{}' was not valid UTF-8",
            url
        ))
    })
}

fn curl_download_file(url: &str, dest: &Path) -> Result<()> {
    let ua = user_agent();
    let dest_str = dest.to_string_lossy().into_owned();
    let output = Command::new("curl")
        .args([
            "--silent",
            "--show-error",
            "--fail",
            "--location",
            "--retry",
            "2",
            "--retry-delay",
            "1",
            "--connect-timeout",
            CURL_CONNECT_TIMEOUT_SECS,
            "--max-time",
            CURL_DOWNLOAD_TIMEOUT_SECS,
            "--header",
            &format!("User-Agent: {ua}"),
            "--output",
            &dest_str,
            url,
        ])
        .output()
        .map_err(|e| {
            AppError::with_hint(
                ErrorCode::E_IO,
                format!("Failed to execute curl to download '{}': {}", url, e),
                "Ensure `curl` is installed and available on PATH.",
            )
        })?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(AppError::with_hint(
            ErrorCode::E_IO,
            format!("Failed to download '{}': {}", url, stderr),
            "Verify the release tag exists on GitHub Releases and your network can reach github.com.",
        ));
    }
    Ok(())
}

fn curl_download_with_mirror(url: &str, mirror: Option<&str>, dest: &Path) -> Result<()> {
    let candidates = github_url_candidates(url, mirror);
    let mut last_err = None;
    for candidate in candidates {
        let _ = fs::remove_file(dest);
        match curl_download_file(&candidate, dest) {
            Ok(()) => return Ok(()),
            Err(err) => last_err = Some(err),
        }
    }
    Err(last_err.unwrap_or_else(|| AppError::io_msg(format!("Failed to download '{url}'"))))
}

fn curl_resolve_redirect_url(url: &str) -> Result<String> {
    let ua = user_agent();
    let output = Command::new("curl")
        .args([
            "--silent",
            "--fail",
            "--location",
            "--head",
            "--connect-timeout",
            CURL_CONNECT_TIMEOUT_SECS,
            "--max-time",
            CURL_METADATA_TIMEOUT_SECS,
            "--header",
            &format!("User-Agent: {ua}"),
            "--output",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
            "--write-out",
            "%{url_effective}",
            url,
        ])
        .output()
        .map_err(|e| AppError::io_msg(format!("Failed to resolve redirect for '{}': {}", url, e)))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(AppError::io_msg(format!(
            "Failed to resolve redirect for '{}': {}",
            url, stderr
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

pub(crate) fn extract_tag_from_release_url(url: &str) -> Option<String> {
    let (_, tail) = url.split_once("/releases/tag/")?;
    let tag = tail
        .split(['?', '#', '/'])
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    normalize_release_tag(tag).ok()
}

/// Resolves the latest release tag via GitHub Releases API or redirect URL,
/// honoring optional GitHub mirror acceleration with automatic direct fallback.
fn resolve_latest_release(
    endpoints: &UpgradeEndpoints,
    mirror: Option<&str>,
) -> Result<(String, String)> {
    // When a GitHub mirror is configured, try `/releases/latest` redirect via mirror first
    // (mirrors typically proxy github.com without API rate limits).
    if mirror.is_some() {
        for candidate in github_url_candidates(&endpoints.web_latest_url, mirror) {
            if let Ok(final_url) = curl_resolve_redirect_url(&candidate) {
                if let Some(tag) = extract_tag_from_release_url(&final_url) {
                    let release_url = format!("{}/{tag}", endpoints.release_page_base_url);
                    return Ok((tag, release_url));
                }
            }
        }
    }

    let mut api_err = None;
    match curl_get_text(
        &endpoints.api_latest_url,
        "application/vnd.github+json",
        CURL_METADATA_TIMEOUT_SECS,
    ) {
        Ok(text) => {
            if let Ok(parsed) = serde_json::from_str::<GitHubLatestRelease>(&text) {
                if let Ok(tag) = normalize_release_tag(&parsed.tag_name) {
                    let release_url = parsed
                        .html_url
                        .filter(|u| !u.trim().is_empty())
                        .unwrap_or_else(|| format!("{}/{tag}", endpoints.release_page_base_url));
                    return Ok((tag, release_url));
                }
            }
        }
        Err(err) => {
            api_err = Some(err.to_string());
        }
    }

    // Fallback: follow `/releases/latest` redirect -> `/releases/tag/<tag>`
    if let Ok(final_url) = curl_resolve_redirect_url(&endpoints.web_latest_url) {
        if let Some(tag) = extract_tag_from_release_url(&final_url) {
            let release_url = format!("{}/{tag}", endpoints.release_page_base_url);
            return Ok((tag, release_url));
        }
    }

    let detail = api_err.map(|e| format!(" ({e})")).unwrap_or_default();
    Err(AppError::with_hint(
        ErrorCode::E_IO,
        format!(
            "Failed to determine the latest SkillScene release from '{}'{}",
            endpoints.repo, detail
        ),
        "Check network connectivity, configure a mirror via `skillscene settings --github-mirror <url>`, or pass `--version <tag>`.",
    ))
}

/// Reads the cached SkillScene CLI update status from SQLite with zero network I/O.
pub fn get_cached_cli_update_status(db: &StateDb, current_version: &str) -> CliUpdateStatus {
    let current_clean = strip_v_prefix(current_version).to_string();
    let settings = db.get_app_settings().unwrap_or_default();
    let latest_version = settings
        .cli_latest_version
        .as_deref()
        .map(strip_v_prefix)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let update_available = latest_version
        .as_deref()
        .is_some_and(|latest| compare_versions(latest, &current_clean) == Ordering::Greater);
    let latest_tag = latest_version.as_ref().map(|v| format!("v{v}"));

    CliUpdateStatus {
        current_version: current_clean,
        latest_version,
        latest_tag,
        release_url: settings.cli_latest_url,
        update_available,
        checked_at: settings.cli_update_checked_at,
        from_cache: true,
    }
}

/// Checks whether a newer SkillScene CLI version exists on GitHub Releases, respecting the
/// configured `update_interval_hours` cache unless `force == true`.
pub fn check_cli_update_cached(
    db: &StateDb,
    current_version: &str,
    endpoints: &UpgradeEndpoints,
    force: bool,
) -> Result<CliUpdateStatus> {
    let settings = db.get_app_settings()?;
    let cached = get_cached_cli_update_status(db, current_version);
    if !force
        && cached.latest_version.is_some()
        && !is_interval_elapsed(
            cached.checked_at.as_deref(),
            settings.update_interval_hours,
            Utc::now(),
        )
    {
        return Ok(cached);
    }

    let mirror = resolve_github_mirror(settings.github_mirror.as_deref());
    let (latest_tag, release_url) = resolve_latest_release(endpoints, mirror.as_deref())?;
    let latest_version = strip_v_prefix(&latest_tag).to_string();
    let current_clean = strip_v_prefix(current_version).to_string();
    let now = Utc::now().to_rfc3339();
    let _ = db.save_cli_update_cache(&latest_version, &release_url, &now);

    let update_available = compare_versions(&latest_version, &current_clean) == Ordering::Greater;
    Ok(CliUpdateStatus {
        current_version: current_clean,
        latest_version: Some(latest_version),
        latest_tag: Some(latest_tag),
        release_url: Some(release_url),
        update_available,
        checked_at: Some(now),
        from_cache: false,
    })
}

fn extract_archive(archive_path: &Path, extract_dir: &Path) -> Result<()> {
    fs::create_dir_all(extract_dir)?;
    let name = archive_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();

    if name.ends_with(".tar.gz") || name.ends_with(".tgz") {
        let output = Command::new("tar")
            .args([
                "-xzf",
                &archive_path.to_string_lossy(),
                "-C",
                &extract_dir.to_string_lossy(),
            ])
            .output()
            .map_err(|e| AppError::io_msg(format!("Failed to run `tar`: {}", e)))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            return Err(AppError::io_msg(format!(
                "Failed to extract '{}': {}",
                archive_path.display(),
                stderr
            )));
        }
        return Ok(());
    }

    if name.ends_with(".zip") {
        #[cfg(windows)]
        {
            let tar_res = Command::new("tar")
                .args([
                    "-xf",
                    &archive_path.to_string_lossy(),
                    "-C",
                    &extract_dir.to_string_lossy(),
                ])
                .output();
            if tar_res.as_ref().is_ok_and(|o| o.status.success()) {
                return Ok(());
            }
            let ps_script = format!(
                "Expand-Archive -LiteralPath '{}' -DestinationPath '{}' -Force",
                archive_path.to_string_lossy().replace('\'', "''"),
                extract_dir.to_string_lossy().replace('\'', "''")
            );
            let ps_out = Command::new("powershell")
                .args(["-NoProfile", "-Command", &ps_script])
                .output()
                .map_err(|e| AppError::io_msg(format!("Failed to extract zip archive: {}", e)))?;
            if !ps_out.status.success() {
                let stderr = String::from_utf8_lossy(&ps_out.stderr).trim().to_string();
                return Err(AppError::io_msg(format!(
                    "Failed to extract '{}': {}",
                    archive_path.display(),
                    stderr
                )));
            }
            return Ok(());
        }
        #[cfg(not(windows))]
        {
            let output = Command::new("unzip")
                .args([
                    "-q",
                    &archive_path.to_string_lossy(),
                    "-d",
                    &extract_dir.to_string_lossy(),
                ])
                .output()
                .map_err(|e| AppError::io_msg(format!("Failed to run `unzip`: {}", e)))?;
            if !output.status.success() {
                let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
                return Err(AppError::io_msg(format!(
                    "Failed to extract '{}': {}",
                    archive_path.display(),
                    stderr
                )));
            }
            return Ok(());
        }
    }

    Err(AppError::invalid_config(format!(
        "Unsupported release archive format: {}",
        name
    )))
}

/// Core testable implementation of `skillscene upgrade` / `skillscene self-update`.
pub fn execute_upgrade(
    ctx: &CliContext,
    args: &UpgradeArgs,
    current_version: &str,
    target_platform: &str,
    endpoints: &UpgradeEndpoints,
) -> Result<(UpgradeReport, Vec<String>, Vec<String>)> {
    let current_clean = strip_v_prefix(current_version).to_string();
    let explicit_version = args.version.is_some();
    let db_mirror = if ctx.paths.state_db().is_file() {
        StateDb::open(&ctx.paths.state_db())
            .ok()
            .and_then(|db| db.get_app_settings().ok())
            .and_then(|s| s.github_mirror)
    } else {
        None
    };
    let mirror = resolve_github_mirror(db_mirror.as_deref());

    let (target_tag, release_url) = match &args.version {
        Some(raw) => {
            let tag = normalize_release_tag(raw)?;
            let url = format!("{}/{tag}", endpoints.release_page_base_url);
            (tag, url)
        }
        None => resolve_latest_release(endpoints, mirror.as_deref())?,
    };
    let target_version = strip_v_prefix(&target_tag).to_string();
    if !explicit_version && ctx.paths.state_db().is_file() {
        if let Ok(db) = StateDb::open(&ctx.paths.state_db()) {
            let _ = db.save_cli_update_cache(&target_version, &release_url, &Utc::now().to_rfc3339());
        }
    }
    let cmp = compare_versions(&target_version, &current_clean);
    let update_available = cmp == Ordering::Greater;

    let mut warnings = Vec::new();
    let mut next_actions = Vec::new();

    if args.check {
        let status = match cmp {
            Ordering::Greater => "update_available",
            Ordering::Equal => "up_to_date",
            Ordering::Less => {
                if explicit_version {
                    "downgrade_available"
                } else {
                    "up_to_date"
                }
            }
        };
        if update_available {
            next_actions.push("skillscene upgrade".to_string());
        }
        let report = UpgradeReport {
            current_version: current_clean,
            target_version,
            target_tag,
            target_platform: target_platform.to_string(),
            status: status.to_string(),
            update_available,
            upgraded: false,
            check_only: true,
            release_url,
            archive: None,
            sha256: None,
            bridge_path: None,
            meta_skill_updated: false,
        };
        return Ok((report, warnings, next_actions));
    }

    if !args.force {
        if cmp == Ordering::Equal {
            let report = UpgradeReport {
                current_version: current_clean,
                target_version,
                target_tag,
                target_platform: target_platform.to_string(),
                status: "up_to_date".to_string(),
                update_available: false,
                upgraded: false,
                check_only: false,
                release_url,
                archive: None,
                sha256: None,
                bridge_path: Some(ctx.paths.bridge_binary()),
                meta_skill_updated: false,
            };
            return Ok((report, warnings, next_actions));
        }
        if cmp == Ordering::Less && !explicit_version {
            warnings.push(format!(
                "Installed version v{} is newer than latest published release {}; pass `--force` or `--version <tag>` to install anyway.",
                current_clean, target_tag
            ));
            let report = UpgradeReport {
                current_version: current_clean,
                target_version,
                target_tag,
                target_platform: target_platform.to_string(),
                status: "up_to_date".to_string(),
                update_available: false,
                upgraded: false,
                check_only: false,
                release_url,
                archive: None,
                sha256: None,
                bridge_path: Some(ctx.paths.bridge_binary()),
                meta_skill_updated: false,
            };
            return Ok((report, warnings, next_actions));
        }
    }

    // Download archive + checksums.txt into an isolated temp workspace
    let tmp = TempUpgradeDir::create()?;
    let archive_name = archive_filename(&target_tag, target_platform);
    let archive_url = format!(
        "{}/{}/{}",
        endpoints.download_base_url, target_tag, archive_name
    );
    let checksums_url = format!("{}/{}/checksums.txt", endpoints.download_base_url, target_tag);

    let archive_path = tmp.path().join(&archive_name);
    let checksums_path = tmp.path().join("checksums.txt");
    curl_download_with_mirror(&archive_url, mirror.as_deref(), &archive_path)?;
    curl_download_with_mirror(&checksums_url, mirror.as_deref(), &checksums_path)?;

    let checksums_text = fs::read_to_string(&checksums_path)?;
    let expected_sha = parse_checksum_for_asset(&checksums_text, &archive_name)?;
    let actual_sha = sha256_file_hex(&archive_path)?;
    if actual_sha != expected_sha {
        return Err(AppError::with_hint(
            ErrorCode::E_TARGET_CONFLICT,
            format!(
                "SHA-256 verification failed for {} (expected {}, got {})",
                archive_name, expected_sha, actual_sha
            ),
            "Aborting upgrade for safety. Retry or inspect the release checksums on GitHub.",
        ));
    }

    let extract_dir = tmp.path().join("extract");
    extract_archive(&archive_path, &extract_dir)?;

    let bin_name = binary_name_for_target(target_platform);
    let extracted_bin = extract_dir.join(bin_name);
    if !extracted_bin.is_file() {
        return Err(AppError::not_found(format!(
            "Downloaded release archive '{}' did not contain expected '{}' binary",
            archive_name, bin_name
        )));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&extracted_bin, fs::Permissions::from_mode(0o755))?;
    }

    // Determine whether bundled `skillscene` (or legacy `manage-skillscene`) should be refreshed / promoted
    let (should_install_meta, should_promote_meta) = if args.no_meta_skill {
        (false, false)
    } else {
        let meta_exists_in_db = ctx.paths.state_db().is_file()
            && StateDb::open(&ctx.paths.state_db())
                .ok()
                .is_some_and(|db| {
                    db.get_skill("skillscene").ok().flatten().is_some()
                        || db.get_skill("manage-skillscene").ok().flatten().is_some()
                });
        let meta_in_direct = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())
            .ok()
            .is_some_and(|cfg| {
                cfg.direct
                    .iter()
                    .any(|d| d.id == "skillscene" || d.id == "manage-skillscene")
            });
        // Promote only on fresh setup or if already promoted; preserve intentional demotion.
        (true, !meta_exists_in_db || meta_in_direct)
    };

    // Delegate bridge + bundled meta-skill install to the NEWLY downloaded binary.
    // This verifies the new binary runs cleanly on this host and installs its own bundled meta-skill.
    let mut cmd = Command::new(&extracted_bin);
    cmd.args([
        "--home",
        &ctx.paths.home().to_string_lossy(),
        "--user-home",
        &ctx.user_home.to_string_lossy(),
    ]);
    if ctx.no_sync {
        cmd.arg("--no-sync");
    }
    cmd.args(["bridge", "install"]);
    if should_install_meta {
        cmd.args(["--with-meta-skill", "--overwrite"]);
        if should_promote_meta {
            cmd.arg("--promote-meta-skill");
        }
    }

    let output = cmd.output().map_err(|e| {
        AppError::io_msg(format!(
            "Failed to execute downloaded binary '{}': {}",
            extracted_bin.display(),
            e
        ))
    })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        return Err(AppError::io_msg(format!(
            "Downloaded binary failed during `bridge install`: {}",
            detail
        )));
    }

    let bridge_path = ctx.paths.bridge_binary();

    // Warn clearly if the user ran a different copy of `skillscene` outside `~/.skillscene/bin/`
    if let Ok(cur_exe) = std::env::current_exe() {
        let cur_canon = cur_exe.canonicalize().unwrap_or(cur_exe);
        let bridge_canon = bridge_path
            .canonicalize()
            .unwrap_or_else(|_| bridge_path.clone());
        if cur_canon != bridge_canon {
            warnings.push(format!(
                "Updated CLI bridge at '{}', but current invocation came from '{}'. Ensure '{}' is first in your PATH.",
                bridge_path.display(),
                cur_canon.display(),
                ctx.paths.bin_dir().display()
            ));
        }
    }

    if should_install_meta {
        next_actions.push("skillscene compile".to_string());
    }

    let report = UpgradeReport {
        current_version: current_clean,
        target_version,
        target_tag,
        target_platform: target_platform.to_string(),
        status: "upgraded".to_string(),
        update_available,
        upgraded: true,
        check_only: false,
        release_url,
        archive: Some(archive_name),
        sha256: Some(actual_sha),
        bridge_path: Some(bridge_path),
        meta_skill_updated: should_install_meta,
    };

    Ok((report, warnings, next_actions))
}

/// Implements `skillscene upgrade` (alias `skillscene self-update`).
pub fn handle_upgrade(ctx: &CliContext, args: UpgradeArgs) -> Result<CommandOutput> {
    let target = detect_release_target()?;
    let endpoints = UpgradeEndpoints::default();
    let (report, warnings, next_actions) = execute_upgrade(
        ctx,
        &args,
        env!("CARGO_PKG_VERSION"),
        target,
        &endpoints,
    )?;

    let human = match report.status.as_str() {
        "upgraded" => {
            let bridge = report
                .bridge_path
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default();
            format!(
                "Upgraded SkillScene v{} -> v{} ({})\n  Binary: {}\n  SHA-256: {}\n  Meta-Skill updated: {}",
                report.current_version,
                report.target_version,
                report.target_platform,
                bridge,
                report.sha256.as_deref().unwrap_or("-"),
                report.meta_skill_updated
            )
        }
        "update_available" => format!(
            "Update available: SkillScene v{} -> v{} ({})\n  Release: {}",
            report.current_version, report.target_version, report.target_platform, report.release_url
        ),
        "downgrade_available" => format!(
            "Target version v{} is older than current v{} ({})\n  Release: {}",
            report.target_version, report.current_version, report.target_platform, report.release_url
        ),
        _ => format!(
            "SkillScene is already up to date (v{}, latest: v{}).",
            report.current_version, report.target_version
        ),
    };

    Ok(CommandOutput::ok(&report, human)?
        .with_warnings(warnings)
        .with_next_actions(next_actions))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
    use std::sync::Arc;
    use std::thread;
    use tempfile::TempDir;
    use tiny_http::{Header, Response, Server};

    #[test]
    fn normalizes_and_compares_semver_tags() {
        assert_eq!(normalize_release_tag("0.2.0").unwrap(), "v0.2.0");
        assert_eq!(normalize_release_tag("v0.2.0").unwrap(), "v0.2.0");
        assert_eq!(normalize_release_tag(" 0.2.0-rc.1 ").unwrap(), "v0.2.0-rc.1");
        assert!(normalize_release_tag("").is_err());
        assert!(normalize_release_tag("../v0.2.0").is_err());
        assert!(normalize_release_tag("v0.2.0/evil").is_err());

        assert_eq!(compare_versions("0.2.0", "0.1.0"), Ordering::Greater);
        assert_eq!(compare_versions("0.10.0", "0.2.0"), Ordering::Greater);
        assert_eq!(compare_versions("v0.2.0", "0.2.0"), Ordering::Equal);
        assert_eq!(compare_versions("0.2.0", "0.2.0-rc.1"), Ordering::Greater);
        assert_eq!(compare_versions("0.2.0-rc.2", "0.2.0-rc.1"), Ordering::Greater);
        assert_eq!(compare_versions("0.1.0", "0.2.0"), Ordering::Less);
    }

    #[test]
    fn parses_checksums_and_extracts_redirect_tags() {
        let sha_a = "a".repeat(64);
        let sha_b = "B".repeat(64);
        let txt = format!(
            "{sha_a}  skillscene-v0.2.0-aarch64-apple-darwin.tar.gz\n{sha_b} *skillscene-v0.2.0-x86_64-pc-windows-msvc.zip\n"
        );
        assert_eq!(
            parse_checksum_for_asset(&txt, "skillscene-v0.2.0-aarch64-apple-darwin.tar.gz")
                .unwrap(),
            sha_a
        );
        assert_eq!(
            parse_checksum_for_asset(&txt, "skillscene-v0.2.0-x86_64-pc-windows-msvc.zip")
                .unwrap(),
            "b".repeat(64)
        );
        assert!(parse_checksum_for_asset(&txt, "missing.tar.gz").is_err());

        assert_eq!(
            extract_tag_from_release_url(
                "https://github.com/yjrhgvbn/skillscene/releases/tag/v0.2.1"
            )
            .as_deref(),
            Some("v0.2.1")
        );
        assert_eq!(
            extract_tag_from_release_url("https://github.com/yjrhgvbn/skillscene/releases"),
            None
        );
    }

    #[test]
    fn maps_supported_release_targets() {
        assert_eq!(
            target_for_os_arch("macos", "aarch64").unwrap(),
            "aarch64-apple-darwin"
        );
        assert_eq!(
            target_for_os_arch("macos", "x86_64").unwrap(),
            "x86_64-apple-darwin"
        );
        assert_eq!(
            target_for_os_arch("linux", "x86_64").unwrap(),
            "x86_64-unknown-linux-gnu"
        );
        assert_eq!(
            target_for_os_arch("linux", "aarch64").unwrap(),
            "aarch64-unknown-linux-gnu"
        );
        assert_eq!(
            target_for_os_arch("windows", "x86_64").unwrap(),
            "x86_64-pc-windows-msvc"
        );
        assert!(target_for_os_arch("freebsd", "x86_64").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn end_to_end_check_upgrade_and_checksum_mismatch_against_mock_release_server() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = TempDir::new().unwrap();
        let ss_home = tmp.path().join("ss-home");
        let user_home = tmp.path().join("user-home");
        fs::create_dir_all(&user_home).unwrap();

        let ctx = CliContext {
            paths: crate::store::SkillScenePaths::from_home(&ss_home),
            user_home,
            json: true,
            no_sync: false,
        };

        let target = detect_release_target().unwrap();
        let tag = "v0.2.0";
        let archive_name = archive_filename(tag, target);

        // Build a valid mock `skillscene` executable inside a real .tar.gz archive
        let pkg_dir = tmp.path().join("pkg");
        fs::create_dir_all(&pkg_dir).unwrap();
        let mock_bin = pkg_dir.join("skillscene");
        // The mock binary implements `--home <dir> ... bridge install ...` by writing bridge + .version + marker
        let script = r#"#!/usr/bin/env sh
set -eu
HOME_DIR=""
ARGS="$*"
while [ "$#" -gt 0 ]; do
    case "$1" in
        --home) HOME_DIR="$2"; shift 2 ;;
        --user-home|--project) shift 2 ;;
        *) shift ;;
    esac
done
mkdir -p "$HOME_DIR/bin"
cp "$0" "$HOME_DIR/bin/skillscene"
chmod +x "$HOME_DIR/bin/skillscene"
printf '0.2.0\n' > "$HOME_DIR/bin/.version"
printf '%s\n' "$ARGS" > "$HOME_DIR/bin/.upgrade-invoked-args"
"#;
        fs::write(&mock_bin, script).unwrap();
        fs::set_permissions(&mock_bin, fs::Permissions::from_mode(0o755)).unwrap();

        let archive_file = tmp.path().join(&archive_name);
        let tar_status = Command::new("tar")
            .args([
                "-czf",
                &archive_file.to_string_lossy(),
                "-C",
                &pkg_dir.to_string_lossy(),
                "skillscene",
            ])
            .status()
            .unwrap();
        assert!(tar_status.success());

        let archive_bytes = fs::read(&archive_file).unwrap();
        let archive_sha = sha256_file_hex(&archive_file).unwrap();
        let valid_checksums = format!("{archive_sha}  {archive_name}\n");
        let bad_checksums = format!("{}  {archive_name}\n", "0".repeat(64));

        // Spin up local tiny_http mock GitHub Releases server
        let server = Server::http("127.0.0.1:0").unwrap();
        let port = server.server_addr().to_ip().unwrap().port();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop);
        let serve_bad_sha = Arc::new(AtomicBool::new(false));
        let bad_sha_flag = Arc::clone(&serve_bad_sha);

        let archive_path_url = format!("/releases/download/{tag}/{archive_name}");
        let checksums_path_url = format!("/releases/download/{tag}/checksums.txt");

        let handle = thread::spawn(move || {
            while !stop_flag.load(AtomicOrdering::SeqCst) {
                let Ok(Some(req)) = server.recv_timeout(std::time::Duration::from_millis(50)) else {
                    continue;
                };
                let url = req.url().to_string();
                if url == "/api/releases/latest" {
                    let body = format!(
                        r#"{{"tag_name":"{tag}","html_url":"http://127.0.0.1:{port}/releases/tag/{tag}"}}"#
                    );
                    let resp = Response::from_string(body).with_header(
                        Header::from_bytes("Content-Type", "application/json").unwrap(),
                    );
                    let _ = req.respond(resp);
                } else if url == archive_path_url {
                    let resp = Response::from_data(archive_bytes.clone());
                    let _ = req.respond(resp);
                } else if url == checksums_path_url {
                    let body = if bad_sha_flag.load(AtomicOrdering::SeqCst) {
                        bad_checksums.clone()
                    } else {
                        valid_checksums.clone()
                    };
                    let _ = req.respond(Response::from_string(body));
                } else {
                    let _ = req.respond(Response::from_string("not found").with_status_code(404));
                }
            }
        });

        let endpoints = UpgradeEndpoints {
            repo: "test/skillscene".to_string(),
            api_latest_url: format!("http://127.0.0.1:{port}/api/releases/latest"),
            web_latest_url: format!("http://127.0.0.1:{port}/releases/latest"),
            download_base_url: format!("http://127.0.0.1:{port}/releases/download"),
            release_page_base_url: format!("http://127.0.0.1:{port}/releases/tag"),
        };

        // 1. `--check` detects newer version without installing
        let (check_rep, _, check_next) = execute_upgrade(
            &ctx,
            &UpgradeArgs {
                check: true,
                version: None,
                force: false,
                no_meta_skill: false,
            },
            "0.1.0",
            target,
            &endpoints,
        )
        .unwrap();
        assert_eq!(check_rep.status, "update_available");
        assert!(check_rep.update_available);
        assert!(!check_rep.upgraded);
        assert!(check_rep.check_only);
        assert_eq!(check_rep.target_version, "0.2.0");
        assert!(!ctx.paths.bridge_binary().exists());
        assert!(check_next.iter().any(|a| a == "skillscene upgrade"));

        // 2. Already on 0.2.0 without --force -> no-op up_to_date
        let (same_rep, _, _) = execute_upgrade(
            &ctx,
            &UpgradeArgs {
                check: false,
                version: None,
                force: false,
                no_meta_skill: false,
            },
            "0.2.0",
            target,
            &endpoints,
        )
        .unwrap();
        assert_eq!(same_rep.status, "up_to_date");
        assert!(!same_rep.upgraded);

        // 3. Corrupted checksum -> rejected BEFORE installing anything!
        serve_bad_sha.store(true, AtomicOrdering::SeqCst);
        let bad_err = execute_upgrade(
            &ctx,
            &UpgradeArgs {
                check: false,
                version: None,
                force: false,
                no_meta_skill: false,
            },
            "0.1.0",
            target,
            &endpoints,
        )
        .unwrap_err();
        assert_eq!(bad_err.code(), ErrorCode::E_TARGET_CONFLICT);
        assert!(!ctx.paths.bridge_binary().exists());

        // 4. Valid checksum -> downloads, verifies SHA-256, extracts, and runs new binary's bridge install!
        serve_bad_sha.store(false, AtomicOrdering::SeqCst);
        let (upg_rep, _, upg_next) = execute_upgrade(
            &ctx,
            &UpgradeArgs {
                check: false,
                version: None,
                force: false,
                no_meta_skill: false,
            },
            "0.1.0",
            target,
            &endpoints,
        )
        .unwrap();
        assert_eq!(upg_rep.status, "upgraded");
        assert!(upg_rep.upgraded);
        assert!(upg_rep.meta_skill_updated);
        assert_eq!(upg_rep.sha256.as_deref(), Some(archive_sha.as_str()));
        assert!(ctx.paths.bridge_binary().is_file());
        assert_eq!(
            fs::read_to_string(ctx.paths.bridge_version_file())
                .unwrap()
                .trim(),
            "0.2.0"
        );
        let invoked = fs::read_to_string(ctx.paths.bin_dir().join(".upgrade-invoked-args"))
            .unwrap();
        assert!(invoked.contains("bridge install"));
        assert!(invoked.contains("--with-meta-skill"));
        assert!(invoked.contains("--overwrite"));
        assert!(invoked.contains("--promote-meta-skill"));
        assert!(upg_next.iter().any(|a| a == "skillscene compile"));

        stop.store(true, AtomicOrdering::SeqCst);
        let _ = handle.join();
    }

    #[test]
    fn cli_parses_upgrade_and_self_update_alias_and_rejects_removed_trust_commands() {
        use crate::cli::{Cli, Commands};
        use clap::Parser;

        let parsed = Cli::try_parse_from([
            "skillscene",
            "upgrade",
            "--check",
            "--version",
            "0.2.0",
            "--force",
            "--no-meta-skill",
        ])
        .unwrap();
        match parsed.command {
            Some(Commands::Upgrade(args)) => {
                assert!(args.check);
                assert_eq!(args.version.as_deref(), Some("0.2.0"));
                assert!(args.force);
                assert!(args.no_meta_skill);
            }
            other => panic!("expected Upgrade command, got {other:?}"),
        }

        let alias_parsed = Cli::try_parse_from(["skillscene", "self-update", "--check"]).unwrap();
        assert!(matches!(
            alias_parsed.command,
            Some(Commands::Upgrade(UpgradeArgs { check: true, .. }))
        ));

        assert!(Cli::try_parse_from(["skillscene", "lib", "trust", "my-skill"]).is_err());
        assert!(Cli::try_parse_from(["skillscene", "lib", "untrust", "my-skill"]).is_err());

        // Regression guard: `v0.3.x` `skillscene upgrade` invokes the newly downloaded binary
        // with `--project <cwd> bridge install ...`; `--project` must be accepted as a hidden no-op.
        let legacy_upgrade_call = Cli::try_parse_from([
            "skillscene",
            "--home",
            "/tmp/ss",
            "--user-home",
            "/tmp/user",
            "--project",
            "/tmp/legacy-project",
            "bridge",
            "install",
            "--with-meta-skill",
            "--overwrite",
            "--promote-meta-skill",
        ])
        .expect("v0.3.x upgrade handoff passing --project must succeed");
        assert!(matches!(
            legacy_upgrade_call.command,
            Some(Commands::Bridge { .. })
        ));
        let help_text = <Cli as clap::CommandFactory>::command()
            .render_help()
            .to_string();
        assert!(
            !help_text.contains("--project"),
            "Deprecated --project compatibility flag must remain hidden from --help"
        );
        assert!(
            Cli::try_parse_from(["skillscene", "compile", "--scope", "global"]).is_err(),
            "Removed --scope flag must not be accepted on compile"
        );
    }

    #[test]
    fn check_cli_update_cached_uses_ttl_cache_and_force_refreshes_against_mock_server() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering as AtomicOrdering};
        use std::sync::Arc;
        use tiny_http::{Header, Response, Server};

        let tmp = TempDir::new().unwrap();
        let paths = crate::store::SkillScenePaths::from_home(tmp.path().join("ss"));
        paths.ensure_layout().unwrap();
        let db = StateDb::open(&paths.state_db()).unwrap();

        let server = Arc::new(Server::http(("127.0.0.1", 0)).unwrap());
        let port = server.server_addr().to_ip().unwrap().port();
        let base = format!("http://127.0.0.1:{port}");
        let base_srv = base.clone();
        let hits = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let srv_ref = Arc::clone(&server);
        let hits_ref = Arc::clone(&hits);
        let stop_ref = Arc::clone(&stop);

        let handle = std::thread::spawn(move || {
            while !stop_ref.load(AtomicOrdering::Relaxed) {
                match srv_ref.recv_timeout(std::time::Duration::from_millis(50)) {
                    Ok(Some(req)) => {
                        hits_ref.fetch_add(1, AtomicOrdering::SeqCst);
                        let body = format!(
                            r#"{{"tag_name":"v0.9.0","html_url":"{base_srv}/releases/tag/v0.9.0"}}"#
                        );
                        let mut resp = Response::from_string(body);
                        resp.add_header(
                            Header::from_bytes("Content-Type", "application/json").unwrap(),
                        );
                        let _ = req.respond(resp);
                    }
                    Ok(None) => continue,
                    Err(_) => break,
                }
            }
        });

        let endpoints = UpgradeEndpoints {
            repo: "test/skillscene".to_string(),
            api_latest_url: format!("{base}/api/latest"),
            web_latest_url: format!("{base}/releases/latest"),
            download_base_url: format!("{base}/download"),
            release_page_base_url: format!("{base}/releases/tag"),
        };

        // 1. Cold check hits server once and persists cache
        let first = check_cli_update_cached(&db, "0.3.0", &endpoints, false).unwrap();
        assert!(!first.from_cache);
        assert!(first.update_available);
        assert_eq!(first.latest_version.as_deref(), Some("0.9.0"));
        assert_eq!(hits.load(AtomicOrdering::SeqCst), 1);

        // 2. Subsequent check within interval returns cached result with ZERO extra HTTP hits
        let second = check_cli_update_cached(&db, "0.3.0", &endpoints, false).unwrap();
        assert!(second.from_cache);
        assert!(second.update_available);
        assert_eq!(second.latest_version.as_deref(), Some("0.9.0"));
        assert_eq!(hits.load(AtomicOrdering::SeqCst), 1);

        // 3. Forced check refreshes live from server
        let forced = check_cli_update_cached(&db, "0.3.0", &endpoints, true).unwrap();
        assert!(!forced.from_cache);
        assert_eq!(hits.load(AtomicOrdering::SeqCst), 2);

        stop.store(true, AtomicOrdering::SeqCst);
        let _ = handle.join();
    }
}
