use std::process::Command;

use chrono::{DateTime, Duration, Utc};

use crate::error::{AppError, Result};

pub const ENV_GITHUB_MIRROR: &str = "SKILLSCENE_GITHUB_MIRROR";
pub const DEFAULT_UPDATE_INTERVAL_HOURS: u32 = 24;
pub const MIN_UPDATE_INTERVAL_HOURS: u32 = 1;
pub const MAX_UPDATE_INTERVAL_HOURS: u32 = 720;

/// Clamps or validates an update interval in hours (`1..=720`, i.e. 1 hour to 30 days).
pub fn validate_update_interval_hours(hours: u32) -> Result<u32> {
    if !(MIN_UPDATE_INTERVAL_HOURS..=MAX_UPDATE_INTERVAL_HOURS).contains(&hours) {
        return Err(AppError::invalid_config(format!(
            "update_interval_hours must be between {} and {} (got {})",
            MIN_UPDATE_INTERVAL_HOURS, MAX_UPDATE_INTERVAL_HOURS, hours
        )));
    }
    Ok(hours)
}

/// Validates and normalizes a GitHub mirror setting.
///
/// Accepts:
/// - Empty string, `"off"`, `"none"`, or `"direct"` -> `Ok(None)` (disable mirror / direct GitHub)
/// - One or more comma-separated `https://...` or `http://...` mirror prefixes
///   (each normalized to end with `/`, e.g. `https://gh-proxy.com/`).
pub fn validate_github_mirror(raw: &str) -> Result<Option<String>> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("off")
        || trimmed.eq_ignore_ascii_case("none")
        || trimmed.eq_ignore_ascii_case("direct")
    {
        return Ok(None);
    }

    let mut normalized = Vec::new();
    for part in trimmed.split(',') {
        let item = part.trim();
        if item.is_empty() {
            continue;
        }
        if item.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err(AppError::invalid_config(format!(
                "Invalid github_mirror '{}': must not contain whitespace or control characters",
                item
            )));
        }
        if !(item.starts_with("https://") || item.starts_with("http://")) {
            return Err(AppError::invalid_config(format!(
                "Invalid github_mirror '{}': must start with 'https://' or 'http://'",
                item
            )));
        }
        let clean = item.trim_end_matches('/');
        if clean == "https:" || clean == "http:" || clean.len() <= "https://".len() {
            return Err(AppError::invalid_config(format!(
                "Invalid github_mirror '{}': missing host",
                item
            )));
        }
        let with_slash = format!("{clean}/");
        if !normalized.contains(&with_slash) {
            normalized.push(with_slash);
        }
    }

    if normalized.is_empty() {
        Ok(None)
    } else {
        Ok(Some(normalized.join(",")))
    }
}

/// Resolves the active GitHub mirror prefix, prioritizing `SKILLSCENE_GITHUB_MIRROR` over DB config.
pub fn resolve_github_mirror(db_mirror: Option<&str>) -> Option<String> {
    resolve_github_mirror_with_env(db_mirror, std::env::var(ENV_GITHUB_MIRROR).ok().as_deref())
}

pub(crate) fn resolve_github_mirror_with_env(
    db_mirror: Option<&str>,
    env_mirror: Option<&str>,
) -> Option<String> {
    if let Some(raw_env) = env_mirror {
        return validate_github_mirror(raw_env).ok().flatten();
    }
    db_mirror.and_then(|raw| validate_github_mirror(raw).ok().flatten())
}

/// Returns true if `url` targets a GitHub HTTPS host eligible for mirror prefixing.
pub fn is_mirrorable_github_url(url: &str) -> bool {
    url.starts_with("https://github.com/")
        || url.starts_with("https://raw.githubusercontent.com/")
        || url.starts_with("https://codeload.github.com/")
}

/// Expands `original_url` into an ordered list of candidate URLs to attempt:
/// configured GitHub mirror(s) first, always followed by the original direct URL as fallback.
/// Non-GitHub URLs (`file://`, `git@`, GitLab, custom servers) are returned untouched.
pub fn github_url_candidates(original_url: &str, mirror: Option<&str>) -> Vec<String> {
    let mut out = Vec::new();
    if is_mirrorable_github_url(original_url) {
        if let Some(raw_mirror) = mirror {
            if let Ok(Some(norm)) = validate_github_mirror(raw_mirror) {
                for prefix in norm.split(',') {
                    if !original_url.starts_with(prefix) {
                        let candidate = format!("{prefix}{original_url}");
                        if !out.contains(&candidate) {
                            out.push(candidate);
                        }
                    }
                }
            }
        }
    }
    if !out.iter().any(|u| u == original_url) {
        out.push(original_url.to_string());
    }
    out
}

/// Configures anti-hang network timeouts and non-interactive prompts on a `git` command.
pub fn apply_git_network_config(cmd: &mut Command) {
    cmd.env("GIT_TERMINAL_PROMPT", "0")
        .args([
            "-c",
            "http.lowSpeedLimit=1000",
            "-c",
            "http.lowSpeedTime=20",
            "-c",
            "core.askPass=true",
        ]);
}

/// Returns true when `checked_at` is missing, unparseable, or older than `interval_hours`.
pub fn is_interval_elapsed(
    checked_at: Option<&str>,
    interval_hours: u32,
    now: DateTime<Utc>,
) -> bool {
    let Some(raw) = checked_at.map(str::trim).filter(|s| !s.is_empty()) else {
        return true;
    };
    let Ok(parsed) = DateTime::parse_from_rfc3339(raw) else {
        return true;
    };
    let hours = i64::from(interval_hours.max(MIN_UPDATE_INTERVAL_HOURS));
    now.signed_duration_since(parsed.with_timezone(&Utc)) >= Duration::hours(hours)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_and_normalizes_single_multi_and_disabled_mirrors() {
        assert_eq!(validate_github_mirror("").unwrap(), None);
        assert_eq!(validate_github_mirror("off").unwrap(), None);
        assert_eq!(validate_github_mirror("DIRECT").unwrap(), None);
        assert_eq!(
            validate_github_mirror("https://gh-proxy.com").unwrap(),
            Some("https://gh-proxy.com/".to_string())
        );
        assert_eq!(
            validate_github_mirror("https://m1.example.com/, https://m2.example.com").unwrap(),
            Some("https://m1.example.com/,https://m2.example.com/".to_string())
        );
        assert!(validate_github_mirror("ftp://bad.example.com").is_err());
        assert!(validate_github_mirror("https://bad host.com").is_err());
    }

    #[test]
    fn env_mirror_overrides_or_disables_db_mirror() {
        assert_eq!(
            resolve_github_mirror_with_env(Some("https://db.example/"), None),
            Some("https://db.example/".to_string())
        );
        assert_eq!(
            resolve_github_mirror_with_env(
                Some("https://db.example/"),
                Some("https://env.example")
            ),
            Some("https://env.example/".to_string())
        );
        assert_eq!(
            resolve_github_mirror_with_env(Some("https://db.example/"), Some("off")),
            None
        );
    }

    #[test]
    fn builds_mirror_candidates_with_direct_fallback_and_ignores_non_github() {
        let gh = "https://github.com/vercel-labs/agent-skills";
        assert_eq!(
            github_url_candidates(gh, Some("https://m1.example,https://m2.example/")),
            vec![
                "https://m1.example/https://github.com/vercel-labs/agent-skills".to_string(),
                "https://m2.example/https://github.com/vercel-labs/agent-skills".to_string(),
                gh.to_string(),
            ]
        );

        let raw = "https://raw.githubusercontent.com/org/repo/HEAD/SKILL.md";
        assert_eq!(
            github_url_candidates(raw, Some("https://m1.example")),
            vec![
                "https://m1.example/https://raw.githubusercontent.com/org/repo/HEAD/SKILL.md"
                    .to_string(),
                raw.to_string(),
            ]
        );

        let local = "file:///tmp/repo";
        assert_eq!(
            github_url_candidates(local, Some("https://m1.example")),
            vec![local.to_string()]
        );
        let ssh = "git@github.com:org/repo.git";
        assert_eq!(
            github_url_candidates(ssh, Some("https://m1.example")),
            vec![ssh.to_string()]
        );
    }

    #[test]
    fn checks_update_interval_elapsed_accurately() {
        let now = Utc::now();
        assert!(is_interval_elapsed(None, 24, now));
        assert!(is_interval_elapsed(Some("not-a-date"), 24, now));

        let recent = (now - Duration::hours(2)).to_rfc3339();
        assert!(!is_interval_elapsed(Some(&recent), 24, now));
        assert!(is_interval_elapsed(Some(&recent), 1, now));

        let old = (now - Duration::hours(25)).to_rfc3339();
        assert!(is_interval_elapsed(Some(&old), 24, now));
    }
}
