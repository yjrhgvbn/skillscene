use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Mutex;

use chrono::Utc;
use serde::{Deserialize, Serialize};

use crate::error::{AppError, Result};
use crate::schema::{find_skill_md_file, parse_skill_md_lenient, scan_skill_dir};
use crate::store::db::{SkillRecord, SkillUpdateStatusRecord, StateDb};
use crate::store::hash::{hash_directory, list_relative_files, DEFAULT_HASH_EXCLUDES};
use crate::store::library::{
    build_body_preview, clone_git_source_with_options, copy_skill_dir_safely,
    index_installed_skill, is_non_updatable_source, split_git_source_and_subpath,
    swap_dir_atomically, update_skill, StagingDir, UpdateSkillResult,
};
use crate::store::mirror::{
    apply_git_network_config, github_url_candidates, resolve_github_mirror,
};
use crate::store::paths::SkillScenePaths;

/// Real-time progress events emitted during update checks and batch updates.
#[derive(Debug, Clone)]
pub enum UpdateProgressEvent {
    CheckStarted {
        total_skills: usize,
        total_repos: usize,
    },
    RepoChecked {
        completed: usize,
        total: usize,
        repo_label: String,
        ok: bool,
    },
    CheckFinished {
        total_skills: usize,
        total_repos: usize,
        outdated_repos: usize,
        outdated_skills: usize,
        up_to_date_skills: usize,
    },
    RepoCloning {
        index: usize,
        total: usize,
        repo_label: String,
        skill_count: usize,
    },
    LocalChecking {
        index: usize,
        total: usize,
        skill_id: String,
    },
    SkillUpdated {
        skill_id: String,
        changed: bool,
        added: usize,
        modified: usize,
        removed: usize,
    },
}

/// Canonicalizes a Git repository URL for deduplication (strips trailing `/` and `.git`).
fn canonical_repo_key(repo_url: &str) -> String {
    let trimmed = repo_url.trim().trim_end_matches('/');
    trimmed
        .strip_suffix(".git")
        .unwrap_or(trimmed)
        .to_ascii_lowercase()
}

/// Formats a Git URL into a short human-readable label (e.g. `vercel-labs/skills`).
pub fn short_repo_label(repo_url: &str) -> String {
    let trimmed = repo_url
        .trim()
        .trim_end_matches('/')
        .trim_end_matches(".git");
    if let Some(after_colon) = trimmed.strip_prefix("git@").and_then(|s| s.split_once(':')) {
        return after_colon.1.to_string();
    }
    let without_scheme = trimmed
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(trimmed);
    let parts: Vec<&str> = without_scheme
        .split('/')
        .filter(|p| !p.is_empty())
        .collect();
    if parts.len() >= 2 {
        format!("{}/{}", parts[parts.len() - 2], parts[parts.len() - 1])
    } else if let Some(last) = parts.last() {
        (*last).to_string()
    } else {
        trimmed.to_string()
    }
}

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

/// Queries the remote `HEAD` commit hash of a Git repository using `git ls-remote`
/// (honoring optional GitHub mirror acceleration + anti-hang timeouts + direct fallback).
fn git_ls_remote_head(repo_url: &str, mirror: Option<&str>) -> Result<String> {
    let candidates = github_url_candidates(repo_url, mirror);
    let mut last_err = None;

    for candidate in candidates {
        let mut cmd = Command::new("git");
        apply_git_network_config(&mut cmd);
        let output = match cmd.args(["ls-remote", &candidate, "HEAD"]).output() {
            Ok(out) => out,
            Err(e) => {
                last_err = Some(AppError::io_msg(format!(
                    "Failed to run git ls-remote '{}': {}",
                    candidate, e
                )));
                continue;
            }
        };

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            last_err = Some(AppError::io_msg(format!(
                "git ls-remote '{}' failed: {}",
                candidate, stderr
            )));
            continue;
        }

        let stdout = String::from_utf8_lossy(&output.stdout);
        if let Some(sha) = stdout
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().next())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Ok(sha.to_string());
        }
        last_err = Some(AppError::io_msg(format!(
            "git ls-remote '{}' returned empty HEAD",
            candidate
        )));
    }

    Err(last_err.unwrap_or_else(|| {
        AppError::io_msg(format!("git ls-remote '{}' failed", repo_url))
    }))
}

/// Checks every installed skill for upstream updates (silent wrapper).
pub fn check_all_skill_updates(
    paths: &SkillScenePaths,
    db: &StateDb,
) -> Result<UpdateCheckReport> {
    check_all_skill_updates_with_progress(paths, db, |_| {})
}

/// Checks every installed skill for upstream updates while emitting real-time progress events:
/// - Deduplicates Git skills by repository URL and runs `git ls-remote <repo> HEAD` in parallel!
/// - Compares local/adopted source directories by live directory SHA-256.
/// - Marks manual/bundled skills as `local_only`.
/// - Persists results into SQLite `skill_update_status` + `app_settings.last_update_check_at`.
pub fn check_all_skill_updates_with_progress<F>(
    paths: &SkillScenePaths,
    db: &StateDb,
    on_progress: F,
) -> Result<UpdateCheckReport>
where
    F: FnMut(UpdateProgressEvent) + Send,
{
    let now = Utc::now().to_rfc3339();
    let mirror = resolve_github_mirror(
        db.get_app_settings()
            .ok()
            .and_then(|s| s.github_mirror)
            .as_deref(),
    );
    let skills = db.list_skills()?;

    // 1. Collect unique Git repo URLs for parallel ls-remote (deduplicating `.git` / trailing `/`)
    let mut unique_repos: BTreeMap<String, String> = BTreeMap::new();
    let mut skill_repo_map: BTreeMap<String, String> = BTreeMap::new();
    for s in &skills {
        if s.source_type == "git" && !s.source_uri.trim().is_empty() {
            if let Ok((url, _)) = split_git_source_and_subpath(&s.source_uri, None) {
                let key = canonical_repo_key(&url);
                unique_repos.entry(key.clone()).or_insert(url);
                skill_repo_map.insert(s.id.clone(), key);
            }
        }
    }

    // 2. Run `git ls-remote` concurrently across unique repos with strictly monotonic live progress
    let repo_entries: Vec<(String, String)> = unique_repos.into_iter().collect();
    let total_repos = repo_entries.len();
    let cb = Mutex::new((on_progress, 0usize));
    if let Ok(mut guard) = cb.lock() {
        (guard.0)(UpdateProgressEvent::CheckStarted {
            total_skills: skills.len(),
            total_repos,
        });
    }

    let mut remote_heads: BTreeMap<String, std::result::Result<String, String>> = BTreeMap::new();
    let mirror_ref = mirror.as_deref();
    std::thread::scope(|scope| {
        let cb_ref = &cb;
        let handles: Vec<_> = repo_entries
            .iter()
            .map(|(key, url)| {
                let key_ref = key.as_str();
                let url_ref = url.as_str();
                scope.spawn(move || {
                    let res = git_ls_remote_head(url_ref, mirror_ref).map_err(|e| e.to_string());
                    if let Ok(mut guard) = cb_ref.lock() {
                        guard.1 += 1;
                        let done = guard.1;
                        (guard.0)(UpdateProgressEvent::RepoChecked {
                            completed: done,
                            total: total_repos,
                            repo_label: short_repo_label(url_ref),
                            ok: res.is_ok(),
                        });
                    }
                    (key_ref.to_string(), res)
                })
            })
            .collect();
        for h in handles {
            if let Ok((key, res)) = h.join() {
                remote_heads.insert(key, res);
            }
        }
    });

    // 3. Evaluate each skill & persist cached update status
    let prev_statuses = db.list_skill_update_statuses().unwrap_or_default();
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
                    // If a previous update attempt at this exact remote commit already failed
                    // (e.g. upstream deleted or renamed the skill's subpath), preserve that status
                    // instead of endlessly re-flagging it as update_available.
                    let prev_same_commit_error = outdated
                        .then(|| prev_statuses.get(&s.id))
                        .flatten()
                        .filter(|prev| {
                            (prev.status == "source_missing" || prev.status == "error")
                                && prev.remote_commit.as_deref() == Some(remote_sha.as_str())
                        });
                    if let Some(prev) = prev_same_commit_error {
                        error_count += 1;
                        SkillUpdateInfo {
                            skill_id: s.id,
                            name: s.name,
                            source_type: s.source_type,
                            source_uri: s.source_uri,
                            current_commit: current,
                            remote_commit: Some(remote_sha.clone()),
                            update_available: false,
                            status: prev.status.clone(),
                            message: prev.message.clone(),
                            checked_at: now.clone(),
                        }
                    } else {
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

/// Applies updates to a chosen list of skills (or all skills when `skill_ids` is `None`).
pub fn apply_skill_updates_batch(
    paths: &SkillScenePaths,
    db: &mut StateDb,
    skill_ids: Option<&[String]>,
    allow_removals: bool,
) -> Result<BatchUpdateReport> {
    apply_skill_updates_batch_with_progress(paths, db, skill_ids, allow_removals, |_| {})
}

/// Applies updates to a chosen list of skills (or all skills when `skill_ids` is `None`) with
/// real-time progress events:
/// 1. Runs parallel `git ls-remote` across unique repositories and skips cloning repos whose HEAD
///    already matches every installed member skill's `resolved_commit`.
/// 2. Clones each outdated Git repository ONCE to update all skills from that repository,
///    enforcing `allow_removals` held-back removals protection (`E_HELD_BACK_REMOVALS`).
/// 3. Refreshes updatable local/adopted skills while skipping bundled/manual entries cleanly.
pub fn apply_skill_updates_batch_with_progress<F>(
    paths: &SkillScenePaths,
    db: &mut StateDb,
    skill_ids: Option<&[String]>,
    allow_removals: bool,
    on_progress: F,
) -> Result<BatchUpdateReport>
where
    F: FnMut(UpdateProgressEvent) + Send,
{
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

    // Group git skills by canonical repo key (deduplicating `.git` / trailing `/`)
    type RepoSkillGroup = Vec<(SkillRecord, Option<String>)>;
    let mut git_by_repo: BTreeMap<String, (String, RepoSkillGroup)> = BTreeMap::new();
    let mut non_git = Vec::new();
    let mut checkable_total = 0usize;

    for rec in targets {
        if is_non_updatable_source(&rec.source_type, &rec.source_uri) {
            skipped.push(rec.id);
            continue;
        }
        checkable_total += 1;
        if rec.source_type == "git" && !rec.source_uri.trim().is_empty() {
            match split_git_source_and_subpath(&rec.source_uri, None) {
                Ok((url, subpath)) => {
                    let key = canonical_repo_key(&url);
                    git_by_repo
                        .entry(key)
                        .or_insert_with(|| (url, Vec::new()))
                        .1
                        .push((rec, subpath));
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
    let mirror = resolve_github_mirror(
        db.get_app_settings()
            .ok()
            .and_then(|s| s.github_mirror)
            .as_deref(),
    );
    let mirror_ref = mirror.as_deref();
    let cb = Mutex::new((on_progress, 0usize));

    // 1. Parallel `git ls-remote` pre-check so up-to-date repositories are never cloned!
    let repo_entries: Vec<(String, String)> = git_by_repo
        .iter()
        .map(|(k, (url, _))| (k.clone(), url.clone()))
        .collect();
    let total_repos = repo_entries.len();
    if let Ok(mut guard) = cb.lock() {
        (guard.0)(UpdateProgressEvent::CheckStarted {
            total_skills: checkable_total,
            total_repos,
        });
    }

    let mut remote_heads: BTreeMap<String, std::result::Result<String, String>> = BTreeMap::new();
    if !repo_entries.is_empty() {
        std::thread::scope(|scope| {
            let cb_ref = &cb;
            let handles: Vec<_> = repo_entries
                .iter()
                .map(|(key, url)| {
                    let key_ref = key.as_str();
                    let url_ref = url.as_str();
                    scope.spawn(move || {
                        let res = git_ls_remote_head(url_ref, mirror_ref).map_err(|e| e.to_string());
                        if let Ok(mut guard) = cb_ref.lock() {
                            guard.1 += 1;
                            let done = guard.1;
                            (guard.0)(UpdateProgressEvent::RepoChecked {
                                completed: done,
                                total: total_repos,
                                repo_label: short_repo_label(url_ref),
                                ok: res.is_ok(),
                            });
                        }
                        (key_ref.to_string(), res)
                    })
                })
                .collect();
            for h in handles {
                if let Ok((key, res)) = h.join() {
                    remote_heads.insert(key, res);
                }
            }
        });
    }

    let mut repos_to_clone: Vec<(String, RepoSkillGroup)> = Vec::new();
    let mut outdated_skill_est = 0usize;
    for (repo_key, (repo_url, group)) in git_by_repo {
        if let Some(Ok(remote_sha)) = remote_heads.get(&repo_key) {
            let all_match_head = group
                .iter()
                .all(|(rec, _)| rec.resolved_commit.as_deref() == Some(remote_sha.as_str()));
            if all_match_head {
                for (rec, _) in group {
                    up_to_date.push(rec.id.clone());
                    let _ = db.upsert_skill_update_status(&SkillUpdateStatusRecord {
                        skill_id: rec.id,
                        remote_commit: Some(remote_sha.clone()),
                        update_available: false,
                        status: "up_to_date".to_string(),
                        message: None,
                        checked_at: now.clone(),
                    });
                }
                continue;
            }
        }
        outdated_skill_est += group.len();
        repos_to_clone.push((repo_url, group));
    }

    if let Ok(mut guard) = cb.lock() {
        (guard.0)(UpdateProgressEvent::CheckFinished {
            total_skills: checkable_total,
            total_repos,
            outdated_repos: repos_to_clone.len(),
            outdated_skills: outdated_skill_est,
            up_to_date_skills: up_to_date.len(),
        });
    }

    // 2. Clone ONLY outdated Git repos (1 clone per repo!)
    let total_clones = repos_to_clone.len();
    for (idx, (repo_url, group)) in repos_to_clone.into_iter().enumerate() {
        if let Ok(mut guard) = cb.lock() {
            (guard.0)(UpdateProgressEvent::RepoCloning {
                index: idx + 1,
                total: total_clones,
                repo_label: short_repo_label(&repo_url),
                skill_count: group.len(),
            });
        }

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

        let new_commit = {
            let all_have_subpath = group.iter().all(|(_, sp)| sp.is_some());
            let sparse: Vec<&str> = if all_have_subpath {
                group.iter().filter_map(|(_, sp)| sp.as_deref()).collect()
            } else {
                Vec::new()
            };
            match clone_git_source_with_options(
                &repo_url,
                None,
                &sparse,
                mirror_ref,
                clone_dir.path(),
            ) {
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
            }
        };

        for (existing, subpath) in group {
            let src_dir = match &subpath {
                Some(sp) => clone_dir.path().join(sp),
                None => clone_dir.path().to_path_buf(),
            };
            if !src_dir.is_dir() || find_skill_md_file(&src_dir).is_none() {
                let err_msg = format!(
                    "Upstream path '{}' missing SKILL.md (may have been renamed or removed upstream)",
                    existing.source_uri
                );
                let _ = db.upsert_skill_update_status(&SkillUpdateStatusRecord {
                    skill_id: existing.id.clone(),
                    remote_commit: Some(new_commit.clone()),
                    update_available: false,
                    status: "source_missing".to_string(),
                    message: Some(err_msg.clone()),
                    checked_at: now.clone(),
                });
                failed.push(UpdateFailure {
                    skill_id: existing.id,
                    error: err_msg,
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

            let current_dir = paths.skill_dir(&existing.id);
            let old_files: BTreeSet<String> = if current_dir.is_dir() {
                list_relative_files(&current_dir, DEFAULT_HASH_EXCLUDES)
                    .unwrap_or_default()
                    .into_iter()
                    .collect()
            } else {
                BTreeSet::new()
            };
            let new_files: BTreeSet<String> =
                list_relative_files(fetched.path(), DEFAULT_HASH_EXCLUDES)
                    .unwrap_or_default()
                    .into_iter()
                    .collect();
            let removed_files: Vec<String> = old_files.difference(&new_files).cloned().collect();
            let added_files: Vec<String> = new_files.difference(&old_files).cloned().collect();
            let mut modified_files = Vec::new();
            for common in old_files.intersection(&new_files) {
                if let (Ok(old_b), Ok(new_b)) = (
                    fs::read(current_dir.join(common)),
                    fs::read(fetched.path().join(common)),
                ) {
                    if old_b != new_b {
                        modified_files.push(common.clone());
                    }
                }
            }

            if !removed_files.is_empty() && !allow_removals {
                return Err(AppError::held_back_removals(&existing.id, &removed_files));
            }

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
                let analysis = match scan_skill_dir(fetched.path()) {
                    Ok(a) => a,
                    Err(err) => {
                        let err_msg = err.to_string();
                        let _ = db.upsert_skill_update_status(&SkillUpdateStatusRecord {
                            skill_id: existing.id.clone(),
                            remote_commit: Some(new_commit.clone()),
                            update_available: false,
                            status: "error".to_string(),
                            message: Some(err_msg.clone()),
                            checked_at: now.clone(),
                        });
                        failed.push(UpdateFailure {
                            skill_id: existing.id,
                            error: err_msg,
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

                let added_cnt = added_files.len();
                let mod_cnt = modified_files.len();
                let rem_cnt = removed_files.len();
                updated.push(UpdateSkillResult {
                    skill_id: existing.id.clone(),
                    changed: true,
                    previous_sha256: existing.content_sha256,
                    new_sha256,
                    previous_commit: existing.resolved_commit,
                    new_commit: Some(new_commit.clone()),
                    added_files,
                    modified_files,
                    removed_files,
                    filtered_symlinks: copy_report.filtered_symlinks,
                    warnings: Vec::new(),
                });
                if let Ok(mut guard) = cb.lock() {
                    (guard.0)(UpdateProgressEvent::SkillUpdated {
                        skill_id: existing.id.clone(),
                        changed: true,
                        added: added_cnt,
                        modified: mod_cnt,
                        removed: rem_cnt,
                    });
                }
            } else {
                up_to_date.push(existing.id.clone());
                if let Ok(mut guard) = cb.lock() {
                    (guard.0)(UpdateProgressEvent::SkillUpdated {
                        skill_id: existing.id.clone(),
                        changed: false,
                        added: 0,
                        modified: 0,
                        removed: 0,
                    });
                }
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

    // 3. Update local / adopted skills if their upstream dir exists
    let total_local = non_git.len();
    for (idx, rec) in non_git.into_iter().enumerate() {
        if is_non_updatable_source(&rec.source_type, &rec.source_uri) {
            skipped.push(rec.id);
            continue;
        }
        let src_path = PathBuf::from(&rec.source_uri);
        if !src_path.is_dir() {
            skipped.push(rec.id);
            continue;
        }
        if let Ok(mut guard) = cb.lock() {
            (guard.0)(UpdateProgressEvent::LocalChecking {
                index: idx + 1,
                total: total_local,
                skill_id: rec.id.clone(),
            });
        }
        match update_skill(paths, db, &rec.id, allow_removals) {
            Ok(res) => {
                warnings.extend(res.warnings.clone());
                let changed = res.changed;
                let added = res.added_files.len();
                let modified = res.modified_files.len();
                let removed = res.removed_files.len();
                if changed {
                    updated.push(res);
                } else {
                    up_to_date.push(rec.id.clone());
                }
                if let Ok(mut guard) = cb.lock() {
                    (guard.0)(UpdateProgressEvent::SkillUpdated {
                        skill_id: rec.id.clone(),
                        changed,
                        added,
                        modified,
                        removed,
                    });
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
            Err(err) if err.code() == crate::error::ErrorCode::E_HELD_BACK_REMOVALS => {
                return Err(err);
            }
            Err(err) => {
                failed.push(UpdateFailure {
                    skill_id: rec.id,
                    error: err.to_string(),
                });
            }
        }
    }

    let _ = db.set_app_setting("last_update_check_at", &now);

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

        // Batch update when already up to date -> skips cloning completely (0 RepoCloning events!)
        let mut events = Vec::new();
        let batch_noop = apply_skill_updates_batch_with_progress(
            &paths,
            &mut db,
            None,
            true,
            |ev| events.push(ev),
        )
        .unwrap();
        assert!(batch_noop.updated.is_empty());
        assert_eq!(batch_noop.up_to_date.len(), 2);
        assert!(
            events
                .iter()
                .any(|e| matches!(e, UpdateProgressEvent::RepoChecked { completed: 1, total: 1, .. })),
            "expected RepoChecked progress event"
        );
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, UpdateProgressEvent::RepoCloning { .. })),
            "up-to-date repo must not be cloned again"
        );
    }

    #[test]
    fn missing_upstream_subpath_persists_error_and_does_not_retrigger_on_same_commit() {
        let tmp = TempDir::new().unwrap();
        let ss_home = tmp.path().join("ss-home");
        let paths = SkillScenePaths::from_home(&ss_home);
        let mut db = StateDb::open(&paths.state_db()).unwrap();

        let repo = tmp.path().join("skills-repo");
        let kept = repo.join("skills/kept");
        let removed = repo.join("skills/removed");
        fs::create_dir_all(&kept).unwrap();
        fs::create_dir_all(&removed).unwrap();
        fs::write(
            kept.join("SKILL.md"),
            "---\nname: kept\ndescription: Kept v1\n---\n# Kept v1\n",
        )
        .unwrap();
        fs::write(
            removed.join("SKILL.md"),
            "---\nname: removed\ndescription: Removed v1\n---\n# Removed v1\n",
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
            assert!(out.status.success(), "git {:?} failed", args);
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        run_git(&["init"]);
        run_git(&["add", "."]);
        run_git(&["commit", "-m", "v1"]);

        let base_url = format!("file://{}", repo.display());
        add_skill(
            &paths,
            &mut db,
            AddSkillOptions {
                source: format!("{base_url}#skills/kept"),
                ..Default::default()
            },
        )
        .unwrap();
        add_skill(
            &paths,
            &mut db,
            AddSkillOptions {
                source: format!("{base_url}#skills/removed"),
                ..Default::default()
            },
        )
        .unwrap();

        // Upstream commit v2 updates `kept` and deletes `skills/removed`
        fs::write(
            kept.join("SKILL.md"),
            "---\nname: kept\ndescription: Kept v2\n---\n# Kept v2\n",
        )
        .unwrap();
        fs::remove_dir_all(&removed).unwrap();
        run_git(&["add", "-A"]);
        run_git(&["commit", "-m", "v2 remove skill"]);
        let head_v2 = run_git(&["rev-parse", "HEAD"]);

        let check_before = check_all_skill_updates(&paths, &db).unwrap();
        assert_eq!(check_before.outdated_count, 2);

        // Apply batch update: `kept` succeeds, `removed` fails AND persists status="source_missing"
        let batch = apply_skill_updates_batch(&paths, &mut db, None, true).unwrap();
        assert_eq!(batch.updated.len(), 1);
        assert_eq!(batch.updated[0].skill_id, "kept");
        assert_eq!(batch.failed.len(), 1);
        assert_eq!(batch.failed[0].skill_id, "removed");

        let statuses = db.list_skill_update_statuses().unwrap();
        let rem_st = statuses.get("removed").expect("removed status persisted");
        assert_eq!(rem_st.status, "source_missing");
        assert!(!rem_st.update_available);
        assert_eq!(rem_st.remote_commit.as_deref(), Some(head_v2.as_str()));
        assert!(rem_st.message.as_deref().unwrap_or("").contains("SKILL.md"));

        // Re-running check_all_skill_updates on the SAME remote commit must NOT flip back to outdated!
        let check_after = check_all_skill_updates(&paths, &db).unwrap();
        assert_eq!(check_after.outdated_count, 0);
        assert_eq!(check_after.error_count, 1);
        let rem_after = check_after
            .skills
            .iter()
            .find(|s| s.skill_id == "removed")
            .unwrap();
        assert_eq!(rem_after.status, "source_missing");
        assert!(!rem_after.update_available);
        assert!(rem_after.message.as_deref().unwrap_or("").contains("SKILL.md"));

        // If upstream pushes a NEW commit v3 restoring the path, check detects it again!
        fs::create_dir_all(&removed).unwrap();
        fs::write(
            removed.join("SKILL.md"),
            "---\nname: removed\ndescription: Restored v3\n---\n# Restored v3\n",
        )
        .unwrap();
        run_git(&["add", "-A"]);
        run_git(&["commit", "-m", "v3 restore skill"]);
        let head_v3 = run_git(&["rev-parse", "HEAD"]);

        let check_v3 = check_all_skill_updates(&paths, &db).unwrap();
        let rem_v3 = check_v3
            .skills
            .iter()
            .find(|s| s.skill_id == "removed")
            .unwrap();
        assert_eq!(rem_v3.status, "update_available");
        assert!(rem_v3.update_available);
        assert_eq!(rem_v3.remote_commit.as_deref(), Some(head_v3.as_str()));
    }
}
