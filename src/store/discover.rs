use std::collections::BTreeSet;
use std::process::Command;

use serde::{Deserialize, Serialize};

use crate::error::{AppError, Result};
use crate::schema::{parse_skill_md_lenient, scan_skill_dir_lenient};
use crate::store::db::StateDb;
use crate::store::library::{
    clone_git_for_skill_id, determine_skill_id, discover_skills_in_dir, install_from_local_dir,
    InstallSkillResult, LocalInstallSpec, StagingDir,
};
use crate::store::mirror::{github_url_candidates, resolve_github_mirror};
use crate::store::paths::SkillScenePaths;

const SKILLS_SH_BASE: &str = "https://skills.sh";
const CURL_TIMEOUT_SECS: &str = "15";

/// Single skill entry returned from `skills.sh` leaderboard or search API.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteSkillItem {
    pub id: String,
    pub source: String,
    pub skill_id: String,
    pub name: String,
    pub installs: u64,
    #[serde(default)]
    pub weekly_installs: Vec<u64>,
    #[serde(default)]
    pub is_official: bool,
    #[serde(default)]
    pub installed: bool,
}

/// Paginated response from `skills.sh` popular directory or keyword search.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteSkillsPage {
    pub skills: Vec<RemoteSkillItem>,
    pub total: usize,
    pub has_more: bool,
    pub page: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
}

/// Live preview of a remote `skills.sh` skill's `SKILL.md` before installing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteSkillPreview {
    pub source: String,
    pub skill_id: String,
    pub repo_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subpath: Option<String>,
    pub name: String,
    pub description: String,
    pub body: String,
    pub raw_skill_md: String,
}

#[derive(Debug, Deserialize)]
struct RawSkillsShSkill {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    source: String,
    #[serde(rename = "skillId", default)]
    skill_id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    installs: u64,
    #[serde(rename = "weeklyInstalls", default)]
    weekly_installs: Vec<u64>,
    #[serde(rename = "isOfficial", default)]
    is_official: bool,
}

#[derive(Debug, Deserialize)]
struct RawPopularResponse {
    #[serde(default)]
    skills: Vec<RawSkillsShSkill>,
    #[serde(default)]
    total: Option<usize>,
    #[serde(rename = "hasMore", default)]
    has_more: bool,
    #[serde(default)]
    page: usize,
}

#[derive(Debug, Deserialize)]
struct RawSearchResponse {
    #[serde(default)]
    skills: Vec<RawSkillsShSkill>,
    #[serde(default)]
    count: Option<usize>,
}

fn percent_encode_query(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() * 2);
    for b in raw.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            b' ' => out.push_str("%20"),
            other => {
                out.push('%');
                out.push_str(&format!("{other:02X}"));
            }
        }
    }
    out
}

fn http_get_text(url: &str, timeout_secs: &str) -> Result<String> {
    let output = Command::new("curl")
        .args([
            "--silent",
            "--show-error",
            "--fail",
            "--location",
            "--retry",
            "1",
            "--retry-delay",
            "1",
            "--connect-timeout",
            "6",
            "--max-time",
            timeout_secs,
            "--header",
            "Accept: application/json, text/plain, */*",
            "--header",
            "User-Agent: SkillScene/0.2",
            url,
        ])
        .output()
        .map_err(|e| {
            AppError::with_hint(
                crate::error::ErrorCode::E_IO,
                format!("Failed to execute curl for '{}': {}", url, e),
                "Ensure `curl` is installed and you have network connectivity.",
            )
        })?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(AppError::with_hint(
            crate::error::ErrorCode::E_IO,
            format!("HTTP request to '{}' failed: {}", url, stderr),
            "Check your network connection or try again in a moment.",
        ));
    }

    String::from_utf8(output.stdout).map_err(|_| {
        AppError::io_msg(format!("Remote response from '{}' was not valid UTF-8", url))
    })
}

fn map_raw_item(raw: RawSkillsShSkill, installed_ids: &BTreeSet<String>) -> RemoteSkillItem {
    let skill_id = if raw.skill_id.is_empty() {
        raw.name.clone()
    } else {
        raw.skill_id
    };
    let name = if raw.name.is_empty() {
        skill_id.clone()
    } else {
        raw.name
    };
    let id = raw
        .id
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("{}/{}", raw.source, skill_id));
    let installed = installed_ids.contains(&skill_id) || installed_ids.contains(&name);
    RemoteSkillItem {
        id,
        source: raw.source,
        skill_id,
        name,
        installs: raw.installs,
        weekly_installs: raw.weekly_installs,
        is_official: raw.is_official,
        installed,
    }
}

/// Fetches a page of popular skills from the public `skills.sh` leaderboard.
pub fn fetch_skillssh_popular(
    page: usize,
    installed_ids: &BTreeSet<String>,
) -> Result<RemoteSkillsPage> {
    let url = format!("{SKILLS_SH_BASE}/api/skills/all-time/{page}");
    let text = http_get_text(&url, CURL_TIMEOUT_SECS)?;
    parse_popular_response(&text, page, installed_ids)
}

pub(crate) fn parse_popular_response(
    text: &str,
    fallback_page: usize,
    installed_ids: &BTreeSet<String>,
) -> Result<RemoteSkillsPage> {
    let parsed: RawPopularResponse = serde_json::from_str(text)?;
    let skills: Vec<RemoteSkillItem> = parsed
        .skills
        .into_iter()
        .filter(|s| !s.source.is_empty())
        .map(|s| map_raw_item(s, installed_ids))
        .collect();
    let total = parsed.total.unwrap_or(skills.len());
    Ok(RemoteSkillsPage {
        skills,
        total,
        has_more: parsed.has_more,
        page: if parsed.page == 0 { fallback_page } else { parsed.page },
        query: None,
    })
}

/// Searches `skills.sh` by keyword using its public search API.
pub fn search_skillssh(
    query: &str,
    limit: usize,
    installed_ids: &BTreeSet<String>,
) -> Result<RemoteSkillsPage> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return fetch_skillssh_popular(0, installed_ids);
    }
    let lim = limit.clamp(1, 60);
    let url = format!(
        "{SKILLS_SH_BASE}/api/search?q={}&limit={lim}",
        percent_encode_query(trimmed)
    );
    let text = http_get_text(&url, CURL_TIMEOUT_SECS)?;
    parse_search_response(&text, trimmed, installed_ids)
}

pub(crate) fn parse_search_response(
    text: &str,
    query: &str,
    installed_ids: &BTreeSet<String>,
) -> Result<RemoteSkillsPage> {
    let parsed: RawSearchResponse = serde_json::from_str(text)?;
    let skills: Vec<RemoteSkillItem> = parsed
        .skills
        .into_iter()
        .filter(|s| !s.source.is_empty())
        .map(|s| map_raw_item(s, installed_ids))
        .collect();
    let total = parsed.count.unwrap_or(skills.len());
    Ok(RemoteSkillsPage {
        skills,
        total,
        has_more: false,
        page: 0,
        query: Some(query.to_string()),
    })
}

/// Converts a `skills.sh` `source` slug (e.g. `vercel-labs/agent-skills`) into a GitHub repo URL.
pub fn resolve_skillssh_repo_url(source: &str) -> Result<String> {
    let trimmed = source.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err(AppError::invalid_config("Remote skill source must not be empty"));
    }
    if trimmed.starts_with("https://")
        || trimmed.starts_with("http://")
        || trimmed.starts_with("ssh://")
        || trimmed.starts_with("git@")
        || trimmed.starts_with("file://")
    {
        return Ok(trimmed.to_string());
    }
    if let Some((owner, repo)) = trimmed.split_once('/') {
        if !owner.is_empty() && !repo.is_empty() && !owner.contains('.') {
            return Ok(format!("https://github.com/{owner}/{repo}"));
        }
    }
    Err(AppError::invalid_config(format!(
        "Source '{}' is not a standard GitHub owner/repo slug or Git URL",
        source
    )))
}

/// Attempts to fetch a fast `SKILL.md` preview for a remote `skills.sh` skill
/// using the active environment GitHub mirror (if configured).
pub fn fetch_skillssh_preview(source: &str, skill_id: &str) -> Result<RemoteSkillPreview> {
    let mirror = resolve_github_mirror(None);
    fetch_skillssh_preview_with_mirror(source, skill_id, mirror.as_deref())
}

/// Attempts to fetch a fast `SKILL.md` preview for a remote `skills.sh` skill:
/// 1. Probes standard GitHub raw paths in parallel (honoring configured GitHub mirror with direct fallback).
/// 2. Falls back to a sparse shallow `git clone` into a temp directory.
pub fn fetch_skillssh_preview_with_mirror(
    source: &str,
    skill_id: &str,
    mirror: Option<&str>,
) -> Result<RemoteSkillPreview> {
    let repo_url = resolve_skillssh_repo_url(source)?;
    let owner_repo = repo_url
        .trim_start_matches("https://github.com/")
        .trim_end_matches(".git")
        .trim_end_matches('/');

    let clean_skill = skill_id.trim();
    let short_suffix = clean_skill
        .split_once('-')
        .map(|(_, rest)| rest)
        .unwrap_or(clean_skill);

    let mut candidate_paths = vec![
        format!("skills/{clean_skill}/SKILL.md"),
        format!("{clean_skill}/SKILL.md"),
        "SKILL.md".to_string(),
        format!(".claude/skills/{clean_skill}/SKILL.md"),
        format!(".agents/skills/{clean_skill}/SKILL.md"),
    ];
    if short_suffix != clean_skill {
        candidate_paths.push(format!("skills/{short_suffix}/SKILL.md"));
        candidate_paths.push(format!("{short_suffix}/SKILL.md"));
    }

    // 1. Parallel raw GitHub probe (trying mirror first if configured, then direct)
    let raw_hit: Option<(String, String)> = std::thread::scope(|s| {
        let handles: Vec<_> = candidate_paths
            .iter()
            .map(|rel| {
                let raw_url =
                    format!("https://raw.githubusercontent.com/{owner_repo}/HEAD/{rel}");
                let url_candidates = github_url_candidates(&raw_url, mirror);
                let rel_owned = rel.clone();
                s.spawn(move || {
                    for candidate_url in url_candidates {
                        if let Some(md) = http_get_text(&candidate_url, "6")
                            .ok()
                            .filter(|md| !md.trim().is_empty())
                        {
                            return Some((rel_owned, md));
                        }
                    }
                    None
                })
            })
            .collect();
        for h in handles {
            if let Ok(Some(found)) = h.join() {
                return Some(found);
            }
        }
        None
    });

    if let Some((rel, raw_md)) = raw_hit {
        let (parsed, _) = parse_skill_md_lenient(&raw_md);
        let subpath = rel.strip_suffix("/SKILL.md").map(ToString::to_string);
        return Ok(RemoteSkillPreview {
            source: source.to_string(),
            skill_id: clean_skill.to_string(),
            repo_url,
            subpath,
            name: parsed
                .frontmatter
                .name
                .unwrap_or_else(|| clean_skill.to_string()),
            description: parsed.frontmatter.description.unwrap_or_default(),
            body: parsed.body,
            raw_skill_md: raw_md,
        });
    }

    // 2. Fallback: fast sparse shallow clone via `git` (respects mirror + user's git proxy)
    if let Ok(tmp_dir) = StagingDir::create_in(&std::env::temp_dir(), "skillscene-preview") {
        if clone_git_for_skill_id(&repo_url, clean_skill, mirror, tmp_dir.path()).is_ok() {
            if let Ok(canonical) = tmp_dir.path().canonicalize() {
                if let Ok((_, discovered)) = discover_skills_in_dir(&canonical, 6) {
                    let target_lower = clean_skill.to_ascii_lowercase();
                    let mut best: Option<(u8, String, std::path::PathBuf)> = None;
                    for (rel_path, dir_path) in &discovered {
                        let dir_name = dir_path
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("")
                            .to_ascii_lowercase();
                        let fm_name = scan_skill_dir_lenient(dir_path)
                            .map(|(a, _)| a.name.to_ascii_lowercase())
                            .unwrap_or_else(|_| dir_name.clone());
                        let score = if fm_name == target_lower || dir_name == target_lower {
                            100
                        } else if rel_path
                            .to_ascii_lowercase()
                            .ends_with(&format!("/{target_lower}"))
                        {
                            80
                        } else if target_lower.ends_with(&format!("-{dir_name}")) {
                            70
                        } else if discovered.len() == 1 {
                            50
                        } else {
                            0
                        };
                        if score > 0 && best.as_ref().is_none_or(|(bs, _, _)| score > *bs) {
                            best = Some((score, rel_path.clone(), dir_path.clone()));
                        }
                    }
                    if let Some((_, matched_rel, matched_dir)) = best {
                        if let Some(skill_md_path) =
                            crate::schema::find_skill_md_file(&matched_dir)
                        {
                            if let Ok(raw_md) = std::fs::read_to_string(skill_md_path) {
                                let (parsed, _) = parse_skill_md_lenient(&raw_md);
                                return Ok(RemoteSkillPreview {
                                    source: source.to_string(),
                                    skill_id: clean_skill.to_string(),
                                    repo_url,
                                    subpath: (matched_rel != ".").then_some(matched_rel),
                                    name: parsed
                                        .frontmatter
                                        .name
                                        .unwrap_or_else(|| clean_skill.to_string()),
                                    description: parsed.frontmatter.description.unwrap_or_default(),
                                    body: parsed.body,
                                    raw_skill_md: raw_md,
                                });
                            }
                        }
                    }
                }
            }
        }
    }

    Err(AppError::not_found(format!(
        "Could not fetch SKILL.md preview directly for '{}/{}'; you can still install it directly.",
        source, clean_skill
    )))
}

/// Installs a specific skill from `skills.sh` (`source = "owner/repo"`, `skill_id = "..."`)
/// by shallow-cloning the repository once, locating the exact matching `SKILL.md` directory,
/// and recording the real Git URL + subpath + HEAD commit for future auto/manual updates.
pub fn install_from_skillssh(
    paths: &SkillScenePaths,
    db: &mut StateDb,
    source: &str,
    skill_id: &str,
    overwrite: bool,
) -> Result<InstallSkillResult> {
    let repo_url = resolve_skillssh_repo_url(source)?;
    let target_id = skill_id.trim();
    if target_id.is_empty() {
        return Err(AppError::invalid_config("skill_id must not be empty"));
    }

    paths.ensure_layout()?;
    let db_mirror = db.get_app_settings().ok().and_then(|s| s.github_mirror);
    let mirror = resolve_github_mirror(db_mirror.as_deref());
    let clone_staging = StagingDir::create_in(&paths.store_dir(), "skillssh-clone")?;
    let commit =
        clone_git_for_skill_id(&repo_url, target_id, mirror.as_deref(), clone_staging.path())?;
    let canonical_clone = clone_staging.path().canonicalize()?;

    let (_, discovered) = discover_skills_in_dir(&canonical_clone, 6)?;
    if discovered.is_empty() {
        return Err(AppError::not_found(format!(
            "No SKILL.md found in repository '{}'",
            repo_url
        )));
    }

    // Rank candidates to locate the exact skill requested from skills.sh
    let target_lower = target_id.to_ascii_lowercase();
    let mut best_match: Option<(u8, String, std::path::PathBuf)> = None;

    for (rel_path, dir_path) in &discovered {
        let dir_name = dir_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let (fm_name, suggested) = match scan_skill_dir_lenient(dir_path) {
            Ok((analysis, _)) => {
                let sug = determine_skill_id(dir_path, &analysis, None)
                    .unwrap_or_else(|_| analysis.name.clone());
                (analysis.name.to_ascii_lowercase(), sug.to_ascii_lowercase())
            }
            Err(_) => (dir_name.clone(), dir_name.clone()),
        };

        let score = if fm_name == target_lower || suggested == target_lower {
            100u8
        } else if dir_name == target_lower {
            90u8
        } else if rel_path.to_ascii_lowercase().ends_with(&format!("/{target_lower}")) {
            80u8
        } else if target_lower.ends_with(&format!("-{dir_name}"))
            || target_lower.ends_with(&format!("-{fm_name}"))
        {
            70u8
        } else if discovered.len() == 1 {
            50u8
        } else {
            0u8
        };

        if score > 0 && best_match.as_ref().is_none_or(|(best_s, _, _)| score > *best_s) {
            best_match = Some((score, rel_path.clone(), dir_path.clone()));
        }
    }

    let (_, matched_rel, matched_dir) = best_match.ok_or_else(|| {
        let available: Vec<&str> = discovered.iter().map(|(r, _)| r.as_str()).collect();
        AppError::not_found(format!(
            "Could not find skill '{}' inside '{}' (found: {})",
            target_id,
            repo_url,
            available.join(", ")
        ))
    })?;

    let source_uri = if matched_rel == "." {
        repo_url
    } else {
        format!("{repo_url}#{matched_rel}")
    };

    install_from_local_dir(
        paths,
        db,
        LocalInstallSpec {
            source_dir: &matched_dir,
            custom_id: Some(target_id),
            source_type: "git",
            source_uri: &source_uri,
            resolved_commit: Some(commit),
            overwrite,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    #[test]
    fn parses_skillssh_popular_and_search_responses() {
        let installed: BTreeSet<String> = ["find-skills".to_string()].into_iter().collect();
        let popular_json = r#"{
            "skills": [
                {"source":"vercel-labs/skills","skillId":"find-skills","name":"find-skills","installs":4919509,"weeklyInstalls":[100,120],"isOfficial":true},
                {"source":"vercel-labs/agent-skills","skillId":"vercel-react-best-practices","name":"vercel-react-best-practices","installs":1017968}
            ],
            "total": 200,
            "hasMore": true,
            "page": 0
        }"#;
        let page = parse_popular_response(popular_json, 0, &installed).unwrap();
        assert_eq!(page.skills.len(), 2);
        assert!(page.has_more);
        assert!(page.skills[0].installed);
        assert!(page.skills[0].is_official);
        assert!(!page.skills[1].installed);

        let search_json = r#"{
            "skills": [
                {"id":"apollographql/skills/rust-best-practices","source":"apollographql/skills","skillId":"rust-best-practices","name":"rust-best-practices","installs":27757}
            ],
            "count": 1
        }"#;
        let res = parse_search_response(search_json, "rust", &installed).unwrap();
        assert_eq!(res.skills.len(), 1);
        assert_eq!(res.skills[0].skill_id, "rust-best-practices");
        assert_eq!(res.query.as_deref(), Some("rust"));
    }

    #[test]
    fn installs_skill_from_local_git_repo_matching_skill_id() {
        let tmp = TempDir::new().unwrap();
        let ss_home = tmp.path().join("ss-home");
        let paths = SkillScenePaths::from_home(&ss_home);
        let mut db = StateDb::open(&paths.state_db()).unwrap();

        let repo = tmp.path().join("monorepo");
        let s1 = repo.join("skills/alpha-skill");
        let s2 = repo.join("skills/beta-skill");
        fs::create_dir_all(&s1).unwrap();
        fs::create_dir_all(&s2).unwrap();
        fs::write(
            s1.join("SKILL.md"),
            "---\nname: alpha-skill\ndescription: Alpha skill\n---\n# Alpha\n",
        )
        .unwrap();
        fs::write(
            s2.join("SKILL.md"),
            "---\nname: beta-skill\ndescription: Beta skill\n---\n# Beta\n",
        )
        .unwrap();

        let run_git = |args: &[&str]| {
            let out = Command::new("git")
                .current_dir(&repo)
                .env("GIT_AUTHOR_NAME", "Tester")
                .env("GIT_AUTHOR_EMAIL", "tester@example.com")
                .env("GIT_COMMITTER_NAME", "Tester")
                .env("GIT_COMMITTER_EMAIL", "tester@example.com")
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success());
        };
        run_git(&["init"]);
        run_git(&["add", "."]);
        run_git(&["commit", "-m", "init"]);

        let file_url = format!("file://{}", repo.display());
        let installed =
            install_from_skillssh(&paths, &mut db, &file_url, "beta-skill", true).unwrap();
        assert_eq!(installed.record.id, "beta-skill");
        assert_eq!(installed.record.source_type, "git");
        assert!(installed.record.source_uri.ends_with("#skills/beta-skill"));
        assert!(installed.record.resolved_commit.is_some());
    }
}
