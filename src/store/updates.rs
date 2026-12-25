use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;
use std::process::Command;

use chrono::Utc;
use serde::{Deserialize, Serialize};

use crate::error::{AppError, Result};
use crate::schema::{find_skill_md_file, parse_skill_md_lenient, scan_skill_dir};
use crate::store::db::{SkillRecord, SkillUpdateStatusRecord, StateDb};
use crate::store::hash::hash_directory;
use crate::store::library::{
    build_body_preview, clone_git_source, copy_skill_dir_safely, index_installed_skill,
    split_git_source_and_subpath, swap_dir_atomically, update_skill, StagingDir,
    UpdateSkillResult,
};
use crate::store::paths::SkillScenePaths;

/// Update check result for a single installed skill.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillUpdateInfo {
    pub skill_id: String,
    pub name: String,
    pub source_type: String,
    pub source_uri: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_commit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_commit: Option<String>,
    pub update_available: bool,
    /// `"up_to_date" | "update_available" | "local_only" | "error"`
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    pub checked_at: String,
}

/// Summary report returned by `check_all_skill_updates`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateCheckReport {
    pub checked_at: String,
    pub total: usize,
    pub outdated_count: usize,
    pub up_to_date_count: usize,
    pub local_only_count: usize,
    pub error_count: usize,
    pub skills: Vec<SkillUpdateInfo>,
}

/// Failure record for one skill during a batch update run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateFailure {
    pub skill_id: String,
    pub error: String,
}

/// Summary report returned by `apply_skill_updates_batch`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchUpdateReport {
    pub updated: Vec<UpdateSkillResult>,
    pub up_to_date: Vec<String>,
    pub skipped: Vec<String>,
    pub failed: Vec<UpdateFailure>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

/// Queries the remote `HEAD` commit hash of a Git repository using `git ls-remote` (fast, zero clone).
fn git_ls_remote_head(repo_url: &str) -> Result<String> {
    let output = Command::new("git")
        .env("GIT_TERMINAL_PROMPT", "0")
        .args(["ls-remote", repo_url, "HEAD"])
        .output()
        .map_err(|e| AppError::io_msg(format!("Failed to run git ls-remote '{}': {}", repo_url, e)))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(AppError::io_msg(format!(
            "git ls-remote '{}' failed: {}",
            repo_url, stderr
        )));
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let sha = stdout
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().next())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            AppError::io_msg(format!(
                "git ls-remote '{}' returned empty HEAD",
                repo_url
            ))
        })?;
    Ok(sha.to_string())
}

/// Checks every installed skill for upstream updates:
/// - Deduplicates Git skills by repository URL and runs `git ls-remote <repo> HEAD` in parallel!
/// - Compares local/adopted source directories by live directory SHA-256.
/// - Marks manual skills as `local_only`.
/// - Persists results into SQLite `skill_update_status` + `app_settings.last_update_check_at`.
pub fn check_all_skill_updates(
    paths: &SkillScenePaths,
    db: &StateDb,
) -> Result<UpdateCheckReport> {
    let now = Utc::now().to_rfc3339();
    let skills = db.list_skills()?;

    // 1. Collect unique Git repo URLs for parallel ls-remote
    let mut repo_urls: BTreeSet<String> = BTreeSet::new();
    let mut skill_repo_map: BTreeMap<String, String> = BTreeMap::new();
    for s in &skills {
        if s.source_type == "git" && !s.source_uri.trim().is_empty() {
            if let Ok((url, _)) = split_git_source_and_subpath(&s.source_uri, None) {
                repo_urls.insert(url.clone());
                skill_repo_map.insert(s.id.clone(), url);
            }
        }
    }

    // 2. Run `git ls-remote` concurrently across unique repos
    let repo_vec: Vec<String> = repo_urls.into_iter().collect();
    let mut remote_heads: BTreeMap<String, std::result::Result<String, String>> = BTreeMap::new();
    std::thread::scope(|scope| {
        let handles: Vec<_> = repo_vec
            .iter()
            .map(|url| {
                let url_ref = url.as_str();
                scope.spawn(move || {
                    let res = git_ls_remote_head(url_ref).map_err(|e| e.to_string());
                    (url_ref.to_string(), res)
                })
            })
            .collect();
        for h in handles {
            if let Ok((url, res)) = h.join() {
                remote_heads.insert(url, res);
            }
        }
    });

    // 3. Evaluate each skill & persist cached update status
    let mut results = Vec::with_capacity(skills.len());
    let mut outdated_count = 0usize;
    let mut up_to_date_count = 0usize;
    let mut local_only_count = 0usize;
    let mut error_count = 0usize;

    for s in skills {
        let info = if s.source_type == "git" {
            match skill_repo_map.get(&s.id).and_then(|u| remote_heads.get(u)) {
                Some(Ok(remote_sha)) => {
                    let current = s.resolved_commit.clone();
                    let outdated = current.as_deref() != Some(remote_sha.as_str());
                    if outdated {
                        outdated_count += 1;
                    } else {
                        up_to_date_count += 1;
                    }
                    SkillUpdateInfo {
                        skill_id: s.id,
                        name: s.name,
                        source_type: s.source_type,
                        source_uri: s.source_uri,
                        current_commit: current,
                        remote_commit: Some(remote_sha.clone()),
                        update_available: outdated,
                        status: if outdated {
                            "update_available".to_string()
                        } else {
                            "up_to_date".to_string()
                        },
                        message: None,
                        checked_at: now.clone(),
                    }
                }
                Some(Err(err_msg)) => {
                    error_count += 1;
                    SkillUpdateInfo {
                        skill_id: s.id,
                        name: s.name,
                        source_type: s.source_type,
                        source_uri: s.source_uri,
                        current_commit: s.resolved_commit,
                        remote_commit: None,
                        update_available: false,
                        status: "error".to_string(),
                        message: Some(err_msg.clone()),
                        checked_at: now.clone(),
                    }
                }
                None => {
                    local_only_count += 1;
                    SkillUpdateInfo {
                        skill_id: s.id,
                        name: s.name,
                        source_type: s.source_type,
                        source_uri: s.source_uri,
                        current_commit: s.resolved_commit,
                        remote_commit: None,
                        update_available: false,
                        status: "local_only".to_string(),
                        message: None,
                        checked_at: now.clone(),
                    }
                }
            }
        } else if (s.source_type == "local" || s.source_type == "adopted")
            && !s.source_uri.trim().is_empty()
        {
            let src_path = PathBuf::from(&s.source_uri);
            let store_dir = paths.skill_dir(&s.id);
            let same_dir = src_path.canonicalize().ok() == store_dir.canonicalize().ok();
            if src_path.is_dir() && !same_dir {
                match hash_directory(&src_path) {
                    Ok(src_hash) => {
                        let outdated = src_hash != s.content_sha256;
                        if outdated {
                            outdated_count += 1;
                        } else {
                            up_to_date_count += 1;
                        }
                        SkillUpdateInfo {
                            skill_id: s.id,
                            name: s.name,
                            source_type: s.source_type,
                            source_uri: s.source_uri,
                            current_commit: None,
                            remote_commit: None,
                            update_available: outdated,
                            status: if outdated {
                                "update_available".to_string()
                            } else {
                                "up_to_date".to_string()
                            },
                            message: None,
                            checked_at: now.clone(),
                        }
                    }
                    Err(_) => {
                        local_only_count += 1;
                        SkillUpdateInfo {
                            skill_id: s.id,
                            name: s.name,
                            source_type: s.source_type,
                            source_uri: s.source_uri,
                            current_commit: None,
                            remote_commit: None,
                            update_available: false,
                            status: "local_only".to_string(),
                            message: None,
                            checked_at: now.clone(),
                        }
                    }
                }
            } else {
                local_only_count += 1;
                SkillUpdateInfo {
                    skill_id: s.id,
                    name: s.name,
                    source_type: s.source_type,
                    source_uri: s.source_uri,
                    current_commit: None,
                    remote_commit: None,
                    update_available: false,
                    status: "local_only".to_string(),
                    message: None,
                    checked_at: now.clone(),
                }
            }
        } else {
            local_only_count += 1;
            SkillUpdateInfo {
                skill_id: s.id,
                name: s.name,
                source_type: s.source_type,
                source_uri: s.source_uri,
                current_commit: None,
                remote_commit: None,
                update_available: false,
                status: "local_only".to_string(),
                message: None,
                checked_at: now.clone(),
            }
        };

        let _ = db.upsert_skill_update_status(&SkillUpdateStatusRecord {
            skill_id: info.skill_id.clone(),
            remote_commit: info.remote_commit.clone(),
            update_available: info.update_available,
            status: info.status.clone(),
            message: info.message.clone(),
            checked_at: info.checked_at.clone(),
        });
        results.push(info);
    }

    let _ = db.set_app_setting("last_update_check_at", &now);

    Ok(UpdateCheckReport {
        checked_at: now,
        total: results.len(),
        outdated_count,
        up_to_date_count,
        local_only_count,
        error_count,
        skills: results,
    })
}

/// Applies updates to a chosen list of skills (or all skills when `skill_ids` is `None`),
/// deduplicating Git clones so monorepo skills clone their repo ONLY ONCE.
pub fn apply_skill_updates_batch(
    paths: &SkillScenePaths,
    db: &mut StateDb,
    skill_ids: Option<&[String]>,
    allow_removals: bool,
) -> Result<BatchUpdateReport> {
    let all_skills = db.list_skills()?;
    let target_set: Option<BTreeSet<&str>> = skill_ids.map(|ids| {
        ids.iter().map(String::as_str).collect()
    });

    let targets: Vec<SkillRecord> = all_skills
        .into_iter()
        .filter(|s| {
            target_set
                .as_ref()
                .is_none_or(|set| set.contains(s.id.as_str()))
        })
        .collect();

    let mut updated = Vec::new();
    let mut up_to_date = Vec::new();
    let mut skipped = Vec::new();
    let mut failed = Vec::new();
    let mut warnings = Vec::new();

    // Group git skills by unique repo URL for single-clone batch update
    let mut git_by_repo: BTreeMap<String, Vec<(SkillRecord, Option<String>)>> = BTreeMap::new();
    let mut non_git = Vec::new();

    for rec in targets {
        if rec.source_type == "git" && !rec.source_uri.trim().is_empty() {
            match split_git_source_and_subpath(&rec.source_uri, None) {
                Ok((url, subpath)) => {
                    git_by_repo.entry(url).or_default().push((rec, subpath));
                }
                Err(err) => {
                    failed.push(UpdateFailure {
                        skill_id: rec.id,
                        error: err.to_string(),
                    });
                }
            }
        } else {
            non_git.push(rec);
        }
    }

    let now = Utc::now().to_rfc3339();

    // 1. Update Git skills grouped by repo (1 clone per repo!)
    for (repo_url, group) in git_by_repo {
        let clone_dir = match StagingDir::create_in(&paths.store_dir(), "batch-upd-git") {
            Ok(d) => d,
            Err(err) => {
                for (rec, _) in group {
                    failed.push(UpdateFailure {
                        skill_id: rec.id,
                        error: err.to_string(),
                    });
                }
                continue;
            }
        };

        let new_commit = match clone_git_source(&repo_url, None, clone_dir.path()) {
            Ok(c) => c,
            Err(err) => {
                for (rec, _) in group {
                    failed.push(UpdateFailure {
                        skill_id: rec.id,
                        error: err.to_string(),
                    });
                }
                continue;
            }
        };

        for (existing, subpath) in group {
            let src_dir = match &subpath {
                Some(sp) => clone_dir.path().join(sp),
                None => clone_dir.path().to_path_buf(),
            };
            if !src_dir.is_dir() || find_skill_md_file(&src_dir).is_none() {
                failed.push(UpdateFailure {
                    skill_id: existing.id,
                    error: format!("Upstream path '{}' missing SKILL.md", existing.source_uri),
                });
                continue;
            }

            let mut fetched = match StagingDir::create_in(&paths.store_dir(), "batch-upd-skill") {
                Ok(d) => d,
                Err(err) => {
                    failed.push(UpdateFailure {
                        skill_id: existing.id,
                        error: err.to_string(),
                    });
                    continue;
                }
            };

            let copy_report = match copy_skill_dir_safely(&src_dir, fetched.path()) {
                Ok(r) => r,
                Err(err) => {
                    failed.push(UpdateFailure {
                        skill_id: existing.id,
                        error: err.to_string(),
                    });
                    continue;
                }
            };

            let new_sha256 = match hash_directory(fetched.path()) {
                Ok(h) => h,
                Err(err) => {
                    failed.push(UpdateFailure {
                        skill_id: existing.id,
                        error: err.to_string(),
                    });
                    continue;
                }
            };

            let changed = new_sha256 != existing.content_sha256
                || Some(new_commit.as_str()) != existing.resolved_commit.as_deref();

            if changed {
                let current_dir = paths.skill_dir(&existing.id);
                let analysis = match scan_skill_dir(fetched.path()) {
                    Ok(a) => a,
                    Err(err) => {
                        failed.push(UpdateFailure {
                            skill_id: existing.id,
                            error: err.to_string(),
                        });
                        continue;
                    }
                };
                if let Err(err) = swap_dir_atomically(&mut fetched, &current_dir) {
                    failed.push(UpdateFailure {
                        skill_id: existing.id,
                        error: err.to_string(),
                    });
                    continue;
                }

                let body_preview = find_skill_md_file(&current_dir)
                    .and_then(|p| fs::read_to_string(p).ok())
                    .map(|raw| {
                        let (parsed, _) = parse_skill_md_lenient(&raw);
                        build_body_preview(&parsed.body, 512)
                    })
                    .unwrap_or_default();

                let updated_rec = SkillRecord {
                    id: existing.id.clone(),
                    name: analysis.name,
                    description: analysis.description,
                    source_type: existing.source_type.clone(),
                    source_uri: existing.source_uri.clone(),
                    resolved_commit: Some(new_commit.clone()),
                    content_sha256: new_sha256.clone(),
                    capabilities: analysis.capabilities,
                    risk_level: analysis.risk_level,
                    tier_restriction: analysis.tier_restriction,
                    body_bytes: analysis.body_bytes,
                    body_preview,
                    resource_files: analysis.resource_files,
                    installed_at: existing.installed_at.clone(),
                    updated_at: Utc::now().to_rfc3339(),
                    note: existing.note.clone(),
                    note_updated_at: existing.note_updated_at.clone(),
                };
                if let Err(err) = index_installed_skill(db, &current_dir, &updated_rec) {
                    failed.push(UpdateFailure {
                        skill_id: existing.id,
                        error: err.to_string(),
                    });
                    continue;
                }

                updated.push(UpdateSkillResult {
                    skill_id: existing.id.clone(),
                    changed: true,
                    previous_sha256: existing.content_sha256,
                    new_sha256,
                    previous_commit: existing.resolved_commit,
                    new_commit: Some(new_commit.clone()),
                    added_files: Vec::new(),
                    modified_files: Vec::new(),
                    removed_files: Vec::new(),
                    filtered_symlinks: copy_report.filtered_symlinks,
                    warnings: Vec::new(),
                });
            } else {
                up_to_date.push(existing.id.clone());
            }

            let _ = db.upsert_skill_update_status(&SkillUpdateStatusRecord {
                skill_id: existing.id,
                remote_commit: Some(new_commit.clone()),
                update_available: false,
                status: "up_to_date".to_string(),
                message: None,
                checked_at: now.clone(),
            });
        }
    }

    // 2. Update local / adopted skills if their upstream dir exists
    for rec in non_git {
        if rec.source_type == "manual" || rec.source_uri.trim().is_empty() {
            skipped.push(rec.id);
            continue;
        }
        let src_path = PathBuf::from(&rec.source_uri);
        if !src_path.is_dir() {
            skipped.push(rec.id);
            continue;
        }
        match update_skill(paths, db, &rec.id, allow_removals) {
            Ok(res) => {
                warnings.extend(res.warnings.clone());
                if res.changed {
                    updated.push(res);
                } else {
                    up_to_date.push(rec.id.clone());
                }
                let _ = db.upsert_skill_update_status(&SkillUpdateStatusRecord {
                    skill_id: rec.id,
                    remote_commit: None,
                    update_available: false,
                    status: "up_to_date".to_string(),
                    message: None,
                    checked_at: now.clone(),
                });
            }
            Err(err) => {
                failed.push(UpdateFailure {
                    skill_id: rec.id,
                    error: err.to_string(),
                });
            }
        }
    }

    Ok(BatchUpdateReport {
        updated,
        up_to_date,
        skipped,
        failed,
        warnings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::library::{add_skill, AddSkillOptions};
    use tempfile::TempDir;

    #[test]
    fn checks_and_batch_updates_git_skills_in_single_clone() {
        let tmp = TempDir::new().unwrap();
        let ss_home = tmp.path().join("ss-home");
        let paths = SkillScenePaths::from_home(&ss_home);
        let mut db = StateDb::open(&paths.state_db()).unwrap();

        let repo = tmp.path().join("skills-repo");
        let s1 = repo.join("skills/one");
        let s2 = repo.join("skills/two");
        fs::create_dir_all(&s1).unwrap();
        fs::create_dir_all(&s2).unwrap();
        fs::write(
            s1.join("SKILL.md"),
            "---\nname: one\ndescription: Skill one v1\n---\n# One v1\n",
        )
        .unwrap();
        fs::write(
            s2.join("SKILL.md"),
            "---\nname: two\ndescription: Skill two v1\n---\n# Two v1\n",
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
        run_git(&["commit", "-m", "v1"]);

        let base_url = format!("file://{}", repo.display());
        add_skill(
            &paths,
            &mut db,
            AddSkillOptions {
                source: format!("{base_url}#skills/one"),
                ..Default::default()
            },
        )
        .unwrap();
        add_skill(
            &paths,
            &mut db,
            AddSkillOptions {
                source: format!("{base_url}#skills/two"),
                ..Default::default()
            },
        )
        .unwrap();

        // Initially up to date
        let check1 = check_all_skill_updates(&paths, &db).unwrap();
        assert_eq!(check1.outdated_count, 0);
        assert_eq!(check1.up_to_date_count, 2);

        // Commit v2 upstream
        fs::write(
            s1.join("SKILL.md"),
            "---\nname: one\ndescription: Skill one v2\n---\n# One v2\n",
        )
        .unwrap();
        run_git(&["add", "."]);
        run_git(&["commit", "-m", "v2"]);

        let check2 = check_all_skill_updates(&paths, &db).unwrap();
        assert_eq!(check2.outdated_count, 2);

        // Batch update both
        let batch = apply_skill_updates_batch(&paths, &mut db, None, true).unwrap();
        assert_eq!(batch.updated.len(), 2);
        assert!(batch.failed.is_empty());

        let after = db.get_skill("one").unwrap().unwrap();
        assert_eq!(after.description, "Skill one v2");

        // Re-check -> 0 outdated
        let check3 = check_all_skill_updates(&paths, &db).unwrap();
        assert_eq!(check3.outdated_count, 0);
    }
}
