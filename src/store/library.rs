use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use chrono::Utc;
use serde::{Deserialize, Serialize};
use walkdir::WalkDir;

use crate::error::{AppError, ErrorCode, Result};
use crate::schema::{
    find_skill_md_file, parse_skill_md_lenient, scan_skill_dir, scan_skill_dir_lenient,
    validate_skill_id, RiskLevel, SkillAnalysis, SkillCapability, TierRestriction,
};
use crate::search::preprocess_search_tokens;
use crate::store::db::{SkillRecord, StateDb};
use crate::store::hash::{hash_directory, list_relative_files, to_posix_rel_path, DEFAULT_HASH_EXCLUDES};
use crate::store::mirror::{
    apply_git_network_config, github_url_candidates, resolve_github_mirror,
};
use crate::store::paths::{resolve_user_home, SkillScenePaths, ToolRoot};

const INSPECT_MAX_DEPTH: usize = 5;
const INSPECT_SKIP_DIRS: &[&str] = &[
    ".git",
    ".hg",
    ".svn",
    "node_modules",
    "target",
    "dist",
    "build",
    "__pycache__",
    ".venv",
    ".DS_Store",
];

static STAGING_COUNTER: AtomicU64 = AtomicU64::new(0);

/// RAII temporary directory inside `<home>/store/` that cleans itself up on drop.
pub(crate) struct StagingDir {
    path: PathBuf,
    keep: bool,
}

impl StagingDir {
    pub(crate) fn create_in(parent: &Path, prefix: &str) -> Result<Self> {
        fs::create_dir_all(parent)?;
        let seq = STAGING_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = parent.join(format!(".{}-{}-{}", prefix, std::process::id(), seq));
        if dir.exists() {
            fs::remove_dir_all(&dir)?;
        }
        fs::create_dir_all(&dir)?;
        Ok(Self {
            path: dir,
            keep: false,
        })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn disarm(&mut self) {
        self.keep = true;
    }
}

impl Drop for StagingDir {
    fn drop(&mut self) {
        if !self.keep && self.path.exists() {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

/// Summary of a skill discovered during `lib scan` across local tool roots.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScannedSkill {
    pub suggested_id: String,
    pub name: String,
    pub description: String,
    pub canonical_path: PathBuf,
    pub discovered_paths: Vec<PathBuf>,
    pub found_in_tools: Vec<String>,
    pub is_shared_dir: bool,
    pub content_sha256: String,
    pub capabilities: Vec<SkillCapability>,
    pub risk_level: RiskLevel,
    pub tier_restriction: TierRestriction,
    pub body_bytes: usize,
    pub already_in_store: bool,
    pub store_sha256_matches: bool,
}

/// A dangling symlink encountered while scanning host tool skill directories.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrokenSymlinkEntry {
    pub tool: String,
    pub name: String,
    pub path: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<PathBuf>,
}

/// Result returned by `lib scan`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanReport {
    pub scanned_roots: Vec<PathBuf>,
    pub discovered: Vec<ScannedSkill>,
    pub skipped_managed: Vec<String>,
    #[serde(default)]
    pub broken_symlinks: Vec<BrokenSymlinkEntry>,
    pub warnings: Vec<String>,
}

/// Options for `lib add` (local directory or Git URL).
#[derive(Debug, Clone, Default)]
pub struct AddSkillOptions {
    pub source: String,
    pub skill_id: Option<String>,
    pub subpath: Option<String>,
    pub git_ref: Option<String>,
    pub overwrite: bool,
    /// Optional explicit user home directory for expanding leading `~/` on local paths.
    pub user_home: Option<PathBuf>,
}

/// Summary of an individual skill discovered by `inspect_source`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InspectedSkill {
    pub suggested_id: String,
    pub rel_path: String,
    pub name: String,
    pub description: String,
    pub capabilities: Vec<SkillCapability>,
    pub risk_level: RiskLevel,
    pub tier_restriction: TierRestriction,
    pub body_bytes: usize,
    pub content_sha256: String,
    pub already_in_store: bool,
    pub store_sha256_matches: bool,
}

/// Report returned by `inspect_source` (`lib inspect` / `POST /api/library/inspect-source`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InspectSourceReport {
    pub source: String,
    pub source_kind: String,
    pub resolved_root: String,
    pub is_single_skill: bool,
    pub total_found: usize,
    pub already_synced_count: usize,
    pub actionable_count: usize,
    pub skills: Vec<InspectedSkill>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

/// Options for `add_skills_batch` (`lib add --batch` / `POST /api/library/add-batch`).
#[derive(Debug, Clone)]
pub struct BatchAddOptions {
    pub source: String,
    /// Selected relative paths (`"."` or safe relative subpaths). Empty means auto-discover all.
    pub subpaths: Vec<String>,
    /// Optional parent subdirectory inside `source` when auto-discovering (`subpaths` empty).
    pub base_subpath: Option<String>,
    pub git_ref: Option<String>,
    pub overwrite: bool,
    pub skip_existing: bool,
}

impl Default for BatchAddOptions {
    fn default() -> Self {
        Self {
            source: String::new(),
            subpaths: Vec::new(),
            base_subpath: None,
            git_ref: None,
            overwrite: false,
            skip_existing: true,
        }
    }
}

/// Record of a skill skipped during batch import (e.g. already stored with identical hash).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchAddSkipped {
    pub rel_path: String,
    pub suggested_id: String,
    pub reason: String,
}

/// Record of a single skill failure during batch import.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchAddFailure {
    pub rel_path: String,
    pub error: String,
}

/// Result returned by `add_skills_batch`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchAddResult {
    pub source: String,
    pub source_kind: String,
    pub added: Vec<InstallSkillResult>,
    pub skipped: Vec<BatchAddSkipped>,
    pub failed: Vec<BatchAddFailure>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

/// Result returned by `lib add` or `lib adopt`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstallSkillResult {
    pub record: SkillRecord,
    pub analysis: SkillAnalysis,
    pub filtered_symlinks: Vec<String>,
    pub warnings: Vec<String>,
}

/// Optional filters for `lib list`.
#[derive(Debug, Clone, Default)]
pub struct ListSkillsFilter {
    pub risk_level: Option<RiskLevel>,
    pub tier_restriction: Option<TierRestriction>,
    pub capability: Option<SkillCapability>,
}

/// Result returned by `set_skill_note`, `clear_skill_note`, and `get_skill_note`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillNoteResult {
    pub skill_id: String,
    pub note: Option<String>,
    pub updated_at: Option<String>,
    pub cleared: bool,
}

/// Result returned by `lib update`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateSkillResult {
    pub skill_id: String,
    pub changed: bool,
    pub previous_sha256: String,
    pub new_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_commit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_commit: Option<String>,
    pub added_files: Vec<String>,
    pub modified_files: Vec<String>,
    pub removed_files: Vec<String>,
    pub filtered_symlinks: Vec<String>,
    pub warnings: Vec<String>,
}

/// Safe copy report returned by `copy_skill_dir_safely`.
#[derive(Debug, Clone, Default)]
pub struct SafeCopyReport {
    pub copied_files: usize,
    pub filtered_symlinks: Vec<String>,
}

/// Copies a skill directory into `dst`, strictly filtering `.git`, `.DS_Store`,
/// path traversal components, dangling symlinks, and any symlink escaping `src`.
pub fn copy_skill_dir_safely(src: &Path, dst: &Path) -> Result<SafeCopyReport> {
    if !src.is_dir() {
        return Err(AppError::not_found(format!(
            "Source skill directory does not exist: {}",
            src.display()
        )));
    }
    let canonical_src = src.canonicalize()?;
    fs::create_dir_all(dst)?;

    let mut report = SafeCopyReport::default();

    for entry in WalkDir::new(src)
        .follow_links(false)
        .into_iter()
        .filter_entry(|e| {
            if e.depth() == 0 {
                return true;
            }
            let name = e.file_name().to_string_lossy();
            name != ".git" && name != ".DS_Store"
        })
    {
        let entry = entry?;
        if entry.depth() == 0 {
            continue;
        }

        let rel = entry
            .path()
            .strip_prefix(src)
            .map_err(|e| AppError::internal(format!("strip_prefix failed: {e}")))?;

        // Zip Slip / traversal defense
        if rel.components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        }) {
            report.filtered_symlinks.push(to_posix_rel_path(rel));
            continue;
        }

        let rel_posix = to_posix_rel_path(rel);
        let dest_path = dst.join(rel);

        if entry.path_is_symlink() {
            match fs::canonicalize(entry.path()) {
                Ok(resolved) if resolved.starts_with(&canonical_src) => {
                    if resolved.is_file() {
                        if let Some(parent) = dest_path.parent() {
                            fs::create_dir_all(parent)?;
                        }
                        fs::copy(&resolved, &dest_path)?;
                        report.copied_files += 1;
                    } else {
                        // Filter directory symlinks to prevent cycles or traversal edge cases
                        report.filtered_symlinks.push(rel_posix);
                    }
                }
                _ => {
                    // Escaping or broken symlink — strictly filtered out
                    report.filtered_symlinks.push(rel_posix);
                }
            }
            continue;
        }

        if entry.file_type().is_dir() {
            fs::create_dir_all(&dest_path)?;
        } else if entry.file_type().is_file() {
            if let Some(parent) = dest_path.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::copy(entry.path(), &dest_path)?;
            report.copied_files += 1;
        }
    }

    Ok(report)
}

pub(crate) fn sanitize_suggested_id(raw: &str) -> String {
    let mut out = String::new();
    for ch in raw.trim().chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' || ch == '.' {
            out.push(ch);
        } else if ch.is_whitespace() || ch == '/' {
            out.push('-');
        }
    }
    let trimmed = out.trim_matches(|c| c == '-' || c == '.');
    if trimmed.is_empty() {
        "unnamed-skill".to_string()
    } else if trimmed.len() > 64 {
        trimmed[..64].to_string()
    } else {
        trimmed.to_string()
    }
}

struct ScanBuffers<'a> {
    out: &'a mut Vec<(String, PathBuf)>,
    skipped_managed: &'a mut Vec<String>,
    broken_symlinks: &'a mut Vec<BrokenSymlinkEntry>,
    warnings: &'a mut Vec<String>,
}

fn collect_candidate_skill_dirs_recursive(
    root_tool: &str,
    dir: &Path,
    depth: usize,
    max_depth: usize,
    bufs: &mut ScanBuffers<'_>,
) {
    if depth > max_depth {
        return;
    }
    let entries = match fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(err) => {
            bufs.warnings.push(format!(
                "Unable to read tool directory {}: {}",
                dir.display(),
                err
            ));
            return;
        }
    };

    for entry_res in entries {
        let entry = match entry_res {
            Ok(e) => e,
            Err(err) => {
                bufs.warnings.push(format!("Directory entry read error: {err}"));
                continue;
            }
        };
        let entry_path = entry.path();
        let file_name = entry.file_name().to_string_lossy().into_owned();
        if file_name.starts_with('.') {
            continue;
        }
        let meta = match fs::metadata(&entry_path) {
            Ok(m) => m,
            Err(_) => {
                if fs::symlink_metadata(&entry_path)
                    .map(|m| m.file_type().is_symlink())
                    .unwrap_or(false)
                {
                    bufs.broken_symlinks.push(BrokenSymlinkEntry {
                        tool: root_tool.to_string(),
                        name: file_name,
                        target: fs::read_link(&entry_path).ok(),
                        path: entry_path,
                    });
                }
                continue;
            }
        };
        if !meta.is_dir() {
            continue;
        }
        if entry_path.join(".skillscene-managed.json").is_file() {
            bufs.skipped_managed.push(format!("{root_tool}:{file_name}"));
            continue;
        }
        if find_skill_md_file(&entry_path).is_some() {
            bufs.out.push((file_name, entry_path));
            continue;
        }
        if depth < max_depth {
            collect_candidate_skill_dirs_recursive(
                root_tool,
                &entry_path,
                depth + 1,
                max_depth,
                bufs,
            );
        }
    }
}

/// Scans the supplied tool roots (all 57 built-in tools + custom tools + `~/.agents/skills`),
/// deduplicating shared directories and symlink aliases by canonical path while skipping
/// nonexistent directories with zero overhead.
pub fn scan_tools(
    paths: &SkillScenePaths,
    db: &StateDb,
    tool_roots: &[ToolRoot],
) -> Result<ScanReport> {
    let mut scanned_roots = Vec::new();
    let mut seen_canonical_roots: BTreeSet<PathBuf> = BTreeSet::new();
    let mut skipped_managed = Vec::new();
    let mut broken_symlinks = Vec::new();
    let mut warnings = Vec::new();
    let mut by_canonical: BTreeMap<PathBuf, ScannedSkill> = BTreeMap::new();

    for root in tool_roots {
        if !root.path.is_dir() {
            continue;
        }
        let canonical_root = fs::canonicalize(&root.path).unwrap_or_else(|_| root.path.clone());
        if !seen_canonical_roots.insert(canonical_root) {
            continue;
        }
        scanned_roots.push(root.path.clone());

        let mut candidate_dirs: Vec<(String, PathBuf)> = Vec::new();
        if root.recursive_scan {
            let mut bufs = ScanBuffers {
                out: &mut candidate_dirs,
                skipped_managed: &mut skipped_managed,
                broken_symlinks: &mut broken_symlinks,
                warnings: &mut warnings,
            };
            collect_candidate_skill_dirs_recursive(&root.tool, &root.path, 1, 4, &mut bufs);
        } else {
            let entries = match fs::read_dir(&root.path) {
                Ok(rd) => rd,
                Err(err) => {
                    warnings.push(format!(
                        "Unable to read tool directory {}: {}",
                        root.path.display(),
                        err
                    ));
                    continue;
                }
            };

            for entry_res in entries {
                let entry = match entry_res {
                    Ok(e) => e,
                    Err(err) => {
                        warnings.push(format!("Directory entry read error: {err}"));
                        continue;
                    }
                };
                let entry_path = entry.path();
                let file_name = entry.file_name().to_string_lossy().into_owned();
                if file_name.starts_with('.') {
                    continue;
                }

                let meta = match fs::metadata(&entry_path) {
                    Ok(m) => m,
                    Err(_) => {
                        if fs::symlink_metadata(&entry_path)
                            .map(|m| m.file_type().is_symlink())
                            .unwrap_or(false)
                        {
                            broken_symlinks.push(BrokenSymlinkEntry {
                                tool: root.tool.clone(),
                                name: file_name,
                                target: fs::read_link(&entry_path).ok(),
                                path: entry_path,
                            });
                        }
                        continue;
                    }
                };
                if !meta.is_dir() {
                    continue;
                }

                if entry_path.join(".skillscene-managed.json").is_file() {
                    skipped_managed.push(format!("{}:{}", root.tool, file_name));
                    continue;
                }

                if find_skill_md_file(&entry_path).is_none() {
                    continue;
                }
                candidate_dirs.push((file_name, entry_path));
            }
        }

        for (file_name, entry_path) in candidate_dirs {
            let canonical = fs::canonicalize(&entry_path).unwrap_or_else(|_| entry_path.clone());

            if let Some(existing) = by_canonical.get_mut(&canonical) {
                if !existing.found_in_tools.contains(&root.tool) {
                    existing.found_in_tools.push(root.tool.clone());
                }
                if !existing.discovered_paths.contains(&entry_path) {
                    existing.discovered_paths.push(entry_path);
                }
                existing.is_shared_dir |= root.is_shared;
                continue;
            }

            let (analysis, scan_warns) = match scan_skill_dir_lenient(&canonical) {
                Ok(res) => res,
                Err(err) => {
                    warnings.push(format!(
                        "Failed to analyze skill at {}: {}",
                        canonical.display(),
                        err
                    ));
                    continue;
                }
            };
            warnings.extend(scan_warns);

            let content_sha256 = match hash_directory(&canonical) {
                Ok(h) => h,
                Err(err) => {
                    warnings.push(format!(
                        "Failed to hash skill at {}: {}",
                        canonical.display(),
                        err
                    ));
                    continue;
                }
            };

            let suggested_id = if validate_skill_id(&file_name).is_ok() {
                file_name.clone()
            } else {
                sanitize_suggested_id(&analysis.name)
            };

            let store_record = db.get_skill(&suggested_id)?;
            let already_in_store =
                store_record.is_some() || paths.skill_dir(&suggested_id).is_dir();
            let store_sha256_matches = store_record
                .as_ref()
                .is_some_and(|r| r.content_sha256 == content_sha256);

            by_canonical.insert(
                canonical.clone(),
                ScannedSkill {
                    suggested_id,
                    name: analysis.name,
                    description: analysis.description,
                    canonical_path: canonical,
                    discovered_paths: vec![entry_path],
                    found_in_tools: vec![root.tool.clone()],
                    is_shared_dir: root.is_shared,
                    content_sha256,
                    capabilities: analysis.capabilities,
                    risk_level: analysis.risk_level,
                    tier_restriction: analysis.tier_restriction,
                    body_bytes: analysis.body_bytes,
                    already_in_store,
                    store_sha256_matches,
                },
            );
        }
    }

    // Warn if two distinct physical directories propose the same ID with divergent contents
    let mut seen_ids: BTreeMap<String, String> = BTreeMap::new();
    let mut discovered: Vec<ScannedSkill> = by_canonical.into_values().collect();
    discovered.sort_by(|a, b| a.suggested_id.cmp(&b.suggested_id));
    for item in &discovered {
        if let Some(prev_hash) = seen_ids.get(&item.suggested_id) {
            if prev_hash != &item.content_sha256 {
                warnings.push(format!(
                    "Multiple divergent copies of '{}' discovered across tools; pass explicit --id or choose source when adopting",
                    item.suggested_id
                ));
            }
        } else {
            seen_ids.insert(item.suggested_id.clone(), item.content_sha256.clone());
        }
    }

    skipped_managed.sort();
    broken_symlinks.sort_by(|a, b| a.path.cmp(&b.path));

    Ok(ScanReport {
        scanned_roots,
        discovered,
        skipped_managed,
        broken_symlinks,
        warnings,
    })
}

pub(crate) fn determine_skill_id(
    source_dir: &Path,
    analysis: &SkillAnalysis,
    custom_id: Option<&str>,
) -> Result<String> {
    if let Some(id) = custom_id {
        validate_skill_id(id)?;
        return Ok(id.to_string());
    }
    if validate_skill_id(&analysis.name).is_ok() {
        return Ok(analysis.name.clone());
    }
    if let Some(dir_name) = source_dir.file_name().and_then(|n| n.to_str()) {
        if validate_skill_id(dir_name).is_ok() {
            return Ok(dir_name.to_string());
        }
        let sanitized = sanitize_suggested_id(dir_name);
        validate_skill_id(&sanitized)?;
        return Ok(sanitized);
    }
    let sanitized = sanitize_suggested_id(&analysis.name);
    validate_skill_id(&sanitized)?;
    Ok(sanitized)
}

pub(crate) fn swap_dir_atomically(staging: &mut StagingDir, target: &Path) -> Result<()> {
    if target.exists() {
        let backup = target.with_file_name(format!(
            ".replace-backup-{}-{}",
            target
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("skill"),
            std::process::id()
        ));
        if backup.exists() {
            fs::remove_dir_all(&backup)?;
        }
        fs::rename(target, &backup)?;
        if let Err(err) = fs::rename(staging.path(), target) {
            let _ = fs::rename(&backup, target);
            return Err(err.into());
        }
        staging.disarm();
        let _ = fs::remove_dir_all(&backup);
    } else {
        fs::rename(staging.path(), target)?;
        staging.disarm();
    }
    Ok(())
}

pub(crate) fn build_body_preview(body: &str, max_chars: usize) -> String {
    let trimmed = body.trim();
    if trimmed.chars().count() <= max_chars {
        trimmed.to_string()
    } else {
        trimmed.chars().take(max_chars).collect()
    }
}

pub(crate) fn index_installed_skill(
    db: &StateDb,
    skill_dir: &Path,
    record: &SkillRecord,
) -> Result<()> {
    db.upsert_skill(record)?;
    let skill_md = find_skill_md_file(skill_dir);
    let body_text = if let Some(path) = skill_md {
        let raw = fs::read_to_string(path)?;
        let (parsed, _) = parse_skill_md_lenient(&raw);
        parsed.body
    } else {
        String::new()
    };

    let token_source = format!(
        "{} {} {} {}",
        record.id, record.name, record.description, body_text
    );
    let tokens = preprocess_search_tokens(&token_source);
    db.upsert_skill_fts(
        &record.id,
        &record.name,
        &record.description,
        &body_text,
        &tokens,
    )?;
    Ok(())
}

pub(crate) struct LocalInstallSpec<'a> {
    pub(crate) source_dir: &'a Path,
    pub(crate) custom_id: Option<&'a str>,
    pub(crate) source_type: &'a str,
    pub(crate) source_uri: &'a str,
    pub(crate) resolved_commit: Option<String>,
    pub(crate) overwrite: bool,
}

pub(crate) fn install_from_local_dir(
    paths: &SkillScenePaths,
    db: &mut StateDb,
    spec: LocalInstallSpec<'_>,
) -> Result<InstallSkillResult> {
    let LocalInstallSpec {
        source_dir,
        custom_id,
        source_type,
        source_uri,
        resolved_commit,
        overwrite,
    } = spec;
    if !source_dir.is_dir() {
        return Err(AppError::not_found(format!(
            "Skill source directory not found: {}",
            source_dir.display()
        )));
    }
    if find_skill_md_file(source_dir).is_none() {
        return Err(AppError::invalid_config(format!(
            "Directory '{}' does not contain SKILL.md or skill.md",
            source_dir.display()
        )));
    }

    paths.ensure_layout()?;

    let mut staging = StagingDir::create_in(&paths.store_dir(), "staging")?;
    let copy_report = copy_skill_dir_safely(source_dir, staging.path())?;
    let analysis = scan_skill_dir(staging.path())?;
    let skill_id = determine_skill_id(source_dir, &analysis, custom_id)?;

    let target_dir = paths.skill_dir(&skill_id);
    if target_dir.exists() && !overwrite {
        return Err(AppError::target_conflict(
            format!("Skill '{}' already exists in central store", skill_id),
            "Pass --overwrite (or remove the existing skill first) to replace it.",
        ));
    }

    let content_sha256 = hash_directory(staging.path())?;
    swap_dir_atomically(&mut staging, &target_dir)?;

    let now = Utc::now().to_rfc3339();
    let prev_record = db.get_skill(&skill_id)?;
    let installed_at = prev_record
        .as_ref()
        .map(|r| r.installed_at.clone())
        .unwrap_or_else(|| now.clone());

    let body_preview = find_skill_md_file(&target_dir)
        .and_then(|p| fs::read_to_string(p).ok())
        .map(|raw| {
            let (parsed, _) = parse_skill_md_lenient(&raw);
            build_body_preview(&parsed.body, 512)
        })
        .unwrap_or_default();

    let record = SkillRecord {
        id: skill_id,
        name: analysis.name.clone(),
        description: analysis.description.clone(),
        source_type: source_type.to_string(),
        source_uri: source_uri.to_string(),
        resolved_commit,
        content_sha256,
        capabilities: analysis.capabilities.clone(),
        risk_level: analysis.risk_level,
        tier_restriction: analysis.tier_restriction,
        body_bytes: analysis.body_bytes,
        body_preview,
        resource_files: analysis.resource_files.clone(),
        installed_at,
        updated_at: now,
        note: None,
        note_updated_at: None,
    };

    index_installed_skill(db, &target_dir, &record)?;
    let record = db.get_skill(&record.id)?.unwrap_or(record);

    let mut warnings = Vec::new();
    if !copy_report.filtered_symlinks.is_empty() {
        warnings.push(format!(
            "Filtered {} escaping/unsupported symlink(s): {}",
            copy_report.filtered_symlinks.len(),
            copy_report.filtered_symlinks.join(", ")
        ));
    }
    if analysis.risk_level.requires_human_confirmation() {
        warnings.push(format!(
            "Skill '{}' contains scripts or dynamic commands (risk_level: {}); review before deploying",
            record.id,
            analysis.risk_level.as_str()
        ));
    }

    Ok(InstallSkillResult {
        record,
        analysis,
        filtered_symlinks: copy_report.filtered_symlinks,
        warnings,
    })
}

/// Adopts an existing local skill directory into the central `~/.skillscene/store/`.
pub fn adopt_skill(
    paths: &SkillScenePaths,
    db: &mut StateDb,
    source_dir: &Path,
    custom_id: Option<&str>,
    overwrite: bool,
) -> Result<InstallSkillResult> {
    let canonical = source_dir.canonicalize().map_err(|_| {
        AppError::not_found(format!(
            "Skill directory not found: {}",
            source_dir.display()
        ))
    })?;
    let uri = canonical.to_string_lossy().into_owned();
    install_from_local_dir(
        paths,
        db,
        LocalInstallSpec {
            source_dir: &canonical,
            custom_id,
            source_type: "adopted",
            source_uri: &uri,
            resolved_commit: None,
            overwrite,
        },
    )
}

/// Returns true if `source` looks like a Git URL rather than a local filesystem path.
pub fn is_git_source(source: &str) -> bool {
    let s = source.trim();
    s.starts_with("https://")
        || s.starts_with("http://")
        || s.starts_with("ssh://")
        || s.starts_with("git://")
        || s.starts_with("git@")
        || s.starts_with("file://")
        || s.starts_with("git+https://")
        || s.starts_with("git+ssh://")
        || s.starts_with("git+file://")
}

/// Splits `<git-url>#<subpath>` into `(clean_url, Option<subpath>)`.
pub(crate) fn split_git_source_and_subpath(source: &str, explicit_subpath: Option<&str>) -> Result<(String, Option<String>)> {
    let stripped = source.trim().strip_prefix("git+").unwrap_or(source.trim());
    let (url, fragment_subpath) = match stripped.split_once('#') {
        Some((u, frag)) if !frag.trim().is_empty() => (u.to_string(), Some(frag.trim().to_string())),
        Some((u, _)) => (u.to_string(), None),
        None => (stripped.to_string(), None),
    };
    let subpath = explicit_subpath
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or(fragment_subpath);

    if let Some(ref sp) = subpath {
        let p = Path::new(sp);
        if p.is_absolute()
            || p.components()
                .any(|c| matches!(c, Component::ParentDir | Component::RootDir | Component::Prefix(_)))
        {
            return Err(AppError::invalid_config(format!(
                "Invalid subpath '{}': must be a safe relative path without '..'",
                sp
            )));
        }
    }

    Ok((url, subpath))
}

fn read_configured_mirror(db: &StateDb) -> Option<String> {
    let db_mirror = db.get_app_settings().ok().and_then(|s| s.github_mirror);
    resolve_github_mirror(db_mirror.as_deref())
}

fn clone_single_candidate(
    candidate_url: &str,
    git_ref: Option<&str>,
    sparse_subpaths: &[&str],
    dest: &Path,
) -> Result<String> {
    let is_local_file = candidate_url.starts_with("file://");
    let clean_subpaths: Vec<&str> = sparse_subpaths
        .iter()
        .map(|s| s.trim().trim_matches('/'))
        .filter(|s| !s.is_empty() && *s != ".")
        .collect();

    // Fast path: partial clone + sparse checkout when cloning specific subdirectories from remote repos.
    let mut cloned = false;
    if git_ref.is_none() && !clean_subpaths.is_empty() && !is_local_file {
        let mut sparse_cmd = Command::new("git");
        apply_git_network_config(&mut sparse_cmd);
        sparse_cmd
            .args([
                "clone",
                "--depth",
                "1",
                "--single-branch",
                "--filter=blob:none",
                "--sparse",
                candidate_url,
            ])
            .arg(dest);
        if let Ok(out) = sparse_cmd.output() {
            if out.status.success() {
                let mut set_cmd = Command::new("git");
                apply_git_network_config(&mut set_cmd);
                set_cmd
                    .arg("-C")
                    .arg(dest)
                    .args(["sparse-checkout", "set", "--cone"])
                    .args(&clean_subpaths);
                if let Ok(set_out) = set_cmd.output() {
                    if set_out.status.success() {
                        cloned = true;
                    }
                }
            }
        }
        if !cloned && dest.exists() {
            let _ = fs::remove_dir_all(dest);
            let _ = fs::create_dir_all(dest);
        }
    }

    if !cloned {
        let mut cmd = Command::new("git");
        apply_git_network_config(&mut cmd);
        cmd.arg("clone");
        if git_ref.is_none() {
            cmd.args(["--depth", "1", "--single-branch"]);
        }
        cmd.arg(candidate_url).arg(dest);

        let output = cmd.output().map_err(|e| {
            AppError::io_msg(format!(
                "Failed to execute git clone for '{}': {}",
                candidate_url, e
            ))
        })?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(AppError::io_msg(format!(
                "git clone '{}' failed: {}",
                candidate_url,
                stderr.trim()
            )));
        }
    }

    if let Some(r) = git_ref {
        let mut co_cmd = Command::new("git");
        apply_git_network_config(&mut co_cmd);
        let co = co_cmd
            .arg("-C")
            .arg(dest)
            .arg("checkout")
            .arg(r)
            .output()
            .map_err(|e| AppError::io_msg(format!("Failed to execute git checkout: {e}")))?;
        if !co.status.success() {
            let stderr = String::from_utf8_lossy(&co.stderr);
            return Err(AppError::io_msg(format!(
                "git checkout '{}' failed: {}",
                r,
                stderr.trim()
            )));
        }
    }

    let rev = Command::new("git")
        .arg("-C")
        .arg(dest)
        .arg("rev-parse")
        .arg("HEAD")
        .output()
        .map_err(|e| AppError::io_msg(format!("Failed to resolve git HEAD: {e}")))?;
    if !rev.status.success() {
        let stderr = String::from_utf8_lossy(&rev.stderr);
        return Err(AppError::io_msg(format!(
            "git rev-parse HEAD failed: {}",
            stderr.trim()
        )));
    }
    Ok(String::from_utf8_lossy(&rev.stdout).trim().to_string())
}

/// Clones a Git source using optional GitHub mirror acceleration (with automatic direct fallback),
/// anti-hang network timeouts, and partial sparse checkout when `sparse_subpaths` are supplied.
pub(crate) fn clone_git_source_with_options(
    url: &str,
    git_ref: Option<&str>,
    sparse_subpaths: &[&str],
    mirror: Option<&str>,
    dest: &Path,
) -> Result<String> {
    let candidates = github_url_candidates(url, mirror);
    let mut last_err = None;

    for (idx, candidate) in candidates.iter().enumerate() {
        if idx > 0 && dest.exists() {
            let _ = fs::remove_dir_all(dest);
            let _ = fs::create_dir_all(dest);
        }
        match clone_single_candidate(candidate, git_ref, sparse_subpaths, dest) {
            Ok(commit) => return Ok(commit),
            Err(err) => last_err = Some(err),
        }
    }

    Err(last_err.unwrap_or_else(|| AppError::io_msg(format!("git clone '{}' failed", url))))
}

/// Fast partial-clone path for `skills.sh` installs where the exact subdirectory is unknown upfront:
/// fetches only tree metadata (`--filter=blob:none --no-checkout`), locates candidate `SKILL.md`
/// directories matching `target_id`, and checks out only those directories before falling back to
/// a standard shallow clone if needed.
pub(crate) fn clone_git_for_skill_id(
    url: &str,
    target_id: &str,
    mirror: Option<&str>,
    dest: &Path,
) -> Result<String> {
    if !url.starts_with("file://") {
        let target_lower = target_id.trim().to_ascii_lowercase();
        for candidate in github_url_candidates(url, mirror) {
            if dest.exists() {
                let _ = fs::remove_dir_all(dest);
                let _ = fs::create_dir_all(dest);
            }
            let mut probe = Command::new("git");
            apply_git_network_config(&mut probe);
            probe
                .args([
                    "clone",
                    "--depth",
                    "1",
                    "--single-branch",
                    "--filter=blob:none",
                    "--no-checkout",
                    &candidate,
                ])
                .arg(dest);
            let ok = probe.output().map(|o| o.status.success()).unwrap_or(false);
            if !ok {
                continue;
            }
            let tree = Command::new("git")
                .arg("-C")
                .arg(dest)
                .args(["ls-tree", "-r", "--name-only", "HEAD"])
                .output();
            let Ok(tree_out) = tree else { continue };
            if !tree_out.status.success() {
                continue;
            }

            let mut skill_dirs = Vec::new();
            for line in String::from_utf8_lossy(&tree_out.stdout).lines() {
                let trimmed = line.trim();
                let lower = trimmed.to_ascii_lowercase();
                if lower == "skill.md" {
                    skill_dirs.push(".".to_string());
                } else if lower.ends_with("/skill.md") {
                    if let Some((parent, _)) = trimmed.rsplit_once('/') {
                        if !parent.is_empty() {
                            skill_dirs.push(parent.to_string());
                        }
                    }
                }
            }

            let mut matched: Vec<String> = skill_dirs
                .iter()
                .filter(|dir| {
                    let dl = dir.to_ascii_lowercase();
                    let leaf = dl.rsplit('/').next().unwrap_or(&dl);
                    leaf == target_lower
                        || dl.ends_with(&format!("/{target_lower}"))
                        || target_lower.ends_with(&format!("-{leaf}"))
                })
                .cloned()
                .collect();
            if matched.is_empty() && skill_dirs.len() == 1 {
                matched.push(skill_dirs[0].clone());
            }

            // If a root-level SKILL.md matched or we have <= 5 concrete subdirectories, check out selectively.
            let has_root = matched.iter().any(|d| d == ".");
            let subdirs: Vec<&str> = matched
                .iter()
                .filter(|d| d.as_str() != ".")
                .map(String::as_str)
                .collect();

            if !has_root && !subdirs.is_empty() && subdirs.len() <= 5 {
                let mut init_cmd = Command::new("git");
                apply_git_network_config(&mut init_cmd);
                let init_ok = init_cmd
                    .arg("-C")
                    .arg(dest)
                    .args(["sparse-checkout", "init", "--cone"])
                    .output()
                    .map(|o| o.status.success())
                    .unwrap_or(false);
                if init_ok {
                    let mut set_cmd = Command::new("git");
                    apply_git_network_config(&mut set_cmd);
                    let set_ok = set_cmd
                        .arg("-C")
                        .arg(dest)
                        .args(["sparse-checkout", "set"])
                        .args(&subdirs)
                        .output()
                        .map(|o| o.status.success())
                        .unwrap_or(false);
                    if set_ok {
                        let mut co_cmd = Command::new("git");
                        apply_git_network_config(&mut co_cmd);
                        let co_ok = co_cmd
                            .arg("-C")
                            .arg(dest)
                            .args(["checkout", "HEAD"])
                            .output()
                            .map(|o| o.status.success())
                            .unwrap_or(false);
                        if co_ok {
                            if let Ok(rev) = Command::new("git")
                                .arg("-C")
                                .arg(dest)
                                .args(["rev-parse", "HEAD"])
                                .output()
                            {
                                if rev.status.success() {
                                    return Ok(
                                        String::from_utf8_lossy(&rev.stdout).trim().to_string()
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
        if dest.exists() {
            let _ = fs::remove_dir_all(dest);
            let _ = fs::create_dir_all(dest);
        }
    }

    clone_git_source_with_options(url, None, &[], mirror, dest)
}

#[allow(dead_code)]
pub(crate) fn clone_git_source(
    url: &str,
    git_ref: Option<&str>,
    dest: &Path,
) -> Result<String> {
    let mirror = resolve_github_mirror(None);
    clone_git_source_with_options(url, git_ref, &[], mirror.as_deref(), dest)
}

/// Expands a leading `~` or `~/` (or `~\` on Windows) against `user_home`.
pub fn expand_local_path(raw: &str, user_home: &Path) -> PathBuf {
    let trimmed = raw.trim();
    if trimmed == "~" {
        return user_home.to_path_buf();
    }
    if let Some(rest) = trimmed
        .strip_prefix("~/")
        .or_else(|| trimmed.strip_prefix("~\\"))
    {
        return user_home.join(rest);
    }
    PathBuf::from(trimmed)
}

/// Validates and resolves a relative subpath strictly inside `canonical_root`,
/// rejecting absolute paths, `..` traversal, and escaping/dangling symlinks.
fn resolve_safe_subpath(canonical_root: &Path, raw_subpath: &str) -> Result<(String, PathBuf)> {
    let trimmed = raw_subpath.trim();
    if trimmed.is_empty() {
        return Err(AppError::invalid_config(
            "Subpath must not be empty (use '.' for root)",
        ));
    }

    let rel = Path::new(trimmed);
    if rel.is_absolute() {
        return Err(AppError::capability_violation(
            format!("Subpath '{}' must be relative to the source root", trimmed),
            "Pass '.' or a safe relative subdirectory inside the source folder.",
        ));
    }

    let mut normalized_parts = Vec::new();
    for comp in rel.components() {
        match comp {
            Component::Normal(seg) => {
                normalized_parts.push(seg.to_string_lossy().into_owned());
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(AppError::capability_violation(
                    format!(
                        "Subpath '{}' attempts path traversal outside the source root",
                        trimmed
                    ),
                    "Subpaths must not contain '..' or escape the source root.",
                ));
            }
        }
    }

    if normalized_parts.is_empty() {
        return Ok((".".to_string(), canonical_root.to_path_buf()));
    }

    let normalized_rel = normalized_parts.join("/");
    let candidate = canonical_root.join(&normalized_rel);

    // Check symlink_metadata first so dangling symlinks pointing outside are rejected as security errors
    let meta = match fs::symlink_metadata(&candidate) {
        Ok(m) => m,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(AppError::not_found(format!(
                "Subpath '{}' does not exist inside source root",
                normalized_rel
            )));
        }
        Err(err) => return Err(err.into()),
    };

    let canonical_target = match candidate.canonicalize() {
        Ok(p) => p,
        Err(err) if meta.file_type().is_symlink() => {
            return Err(AppError::capability_violation(
                format!(
                    "Subpath '{}' is a broken or escaping symlink ({})",
                    normalized_rel, err
                ),
                "Symlinks pointing outside the source root are strictly rejected.",
            ));
        }
        Err(err) => return Err(err.into()),
    };

    if !canonical_target.starts_with(canonical_root) {
        return Err(AppError::capability_violation(
            format!(
                "Subpath '{}' resolves outside the source root boundary",
                normalized_rel
            ),
            "Symlinks or paths escaping the source root are strictly rejected.",
        ));
    }

    Ok((normalized_rel, canonical_target))
}

/// Discovers skill directories inside `canonical_root`:
/// - If `canonical_root` itself contains `SKILL.md`/`skill.md`, returns `(true, [(".", canonical_root)])`.
/// - Otherwise walks up to `max_depth`, skipping VCS/build/hidden/managed directories and pruning
///   immediately once a skill directory is matched (preventing false hits inside `references/`).
pub(crate) fn discover_skills_in_dir(
    canonical_root: &Path,
    max_depth: usize,
) -> Result<(bool, Vec<(String, PathBuf)>)> {
    if find_skill_md_file(canonical_root).is_some() {
        return Ok((true, vec![(".".to_string(), canonical_root.to_path_buf())]));
    }

    let mut by_canonical: BTreeMap<PathBuf, String> = BTreeMap::new();
    let mut iter = WalkDir::new(canonical_root)
        .max_depth(max_depth)
        .follow_links(false)
        .into_iter();

    while let Some(entry_res) = iter.next() {
        let entry = match entry_res {
            Ok(e) => e,
            Err(_) => continue,
        };
        if entry.depth() == 0 {
            continue;
        }
        if !entry.file_type().is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy();
        if INSPECT_SKIP_DIRS.contains(&name.as_ref()) || name.starts_with('.') {
            iter.skip_current_dir();
            continue;
        }

        let dir_path = entry.path();
        if dir_path.join(".skillscene-managed.json").is_file() {
            iter.skip_current_dir();
            continue;
        }

        if find_skill_md_file(dir_path).is_some() {
            let rel = dir_path
                .strip_prefix(canonical_root)
                .map_err(|e| AppError::internal(format!("strip_prefix failed: {e}")))?;
            let rel_posix = to_posix_rel_path(rel);
            let canonical = fs::canonicalize(dir_path).unwrap_or_else(|_| dir_path.to_path_buf());
            by_canonical.entry(canonical).or_insert(rel_posix);
            // Prune immediately so nested `references/` or bundled examples are not misclassified
            iter.skip_current_dir();
        }
    }

    let mut discovered: Vec<(String, PathBuf)> = by_canonical
        .into_iter()
        .map(|(canon, rel)| (rel, canon))
        .collect();
    discovered.sort_by(|a, b| a.0.cmp(&b.0));

    Ok((false, discovered))
}

fn check_store_status(
    paths: &SkillScenePaths,
    db: &StateDb,
    skill_id: &str,
    content_sha256: &str,
) -> Result<(bool, bool)> {
    let store_record = db.get_skill(skill_id)?;
    let store_dir = paths.skill_dir(skill_id);
    let already_in_store = store_record.is_some() || store_dir.is_dir();
    let store_sha256_matches = if store_dir.is_dir() {
        hash_directory(&store_dir)
            .ok()
            .as_deref()
            .is_some_and(|h| h == content_sha256)
    } else {
        store_record
            .as_ref()
            .is_some_and(|r| r.content_sha256 == content_sha256)
    };
    Ok((already_in_store, store_sha256_matches))
}

/// Inspects a local directory (expanding leading `~/`) or a Git repository (single shallow clone
/// into an auto-cleaned staging directory) to discover single or multiple installable skills.
pub fn inspect_source(
    paths: &SkillScenePaths,
    user_home: &Path,
    db: &StateDb,
    source: &str,
    subpath: Option<&str>,
    git_ref: Option<&str>,
) -> Result<InspectSourceReport> {
    let trimmed_source = source.trim();
    if trimmed_source.is_empty() {
        return Err(AppError::invalid_config(
            "Source path or Git URL must not be empty",
        ));
    }

    let mut _git_staging_guard: Option<StagingDir> = None;
    let (source_kind, resolved_root_display, scan_root) = if is_git_source(trimmed_source) {
        paths.ensure_layout()?;
        let (url, eff_subpath) = split_git_source_and_subpath(trimmed_source, subpath)?;
        let staging = StagingDir::create_in(&paths.store_dir(), "inspect-git")?;
        let mirror = read_configured_mirror(db);
        let sparse: Vec<&str> = eff_subpath.as_deref().into_iter().collect();
        let _commit = clone_git_source_with_options(
            &url,
            git_ref,
            &sparse,
            mirror.as_deref(),
            staging.path(),
        )?;
        let canonical_clone = staging.path().canonicalize()?;
        let target_dir = if let Some(ref sp) = eff_subpath {
            let (_, resolved) = resolve_safe_subpath(&canonical_clone, sp)?;
            resolved
        } else {
            canonical_clone
        };
        if !target_dir.is_dir() {
            return Err(AppError::not_found(format!(
                "Subdirectory '{}' not found in Git repository '{}'",
                eff_subpath.as_deref().unwrap_or("."),
                url
            )));
        }
        let display_root = match &eff_subpath {
            Some(sp) => format!("{url}#{sp}"),
            None => url,
        };
        _git_staging_guard = Some(staging);
        ("git".to_string(), display_root, target_dir)
    } else {
        let expanded = expand_local_path(trimmed_source, user_home);
        let canonical_base = expanded.canonicalize().map_err(|_| {
            AppError::not_found(format!(
                "Local source directory not found: {}",
                expanded.display()
            ))
        })?;
        if !canonical_base.is_dir() {
            return Err(AppError::invalid_config(format!(
                "Local source '{}' is not a directory",
                canonical_base.display()
            )));
        }
        let target_dir = if let Some(sp) = subpath.map(str::trim).filter(|s| !s.is_empty()) {
            let (_, resolved) = resolve_safe_subpath(&canonical_base, sp)?;
            if !resolved.is_dir() {
                return Err(AppError::invalid_config(format!(
                    "Subpath '{}' is not a directory",
                    sp
                )));
            }
            resolved
        } else {
            canonical_base
        };
        let display_root = target_dir.to_string_lossy().into_owned();
        ("local".to_string(), display_root, target_dir)
    };

    let (is_single_skill, discovered_dirs) =
        discover_skills_in_dir(&scan_root, INSPECT_MAX_DEPTH)?;
    let mut skills = Vec::with_capacity(discovered_dirs.len());
    let mut warnings = Vec::new();

    for (rel_path, skill_dir) in discovered_dirs {
        let (analysis, scan_warns) = match scan_skill_dir_lenient(&skill_dir) {
            Ok(res) => res,
            Err(err) => {
                warnings.push(format!(
                    "Failed to analyze skill at '{}': {}",
                    rel_path, err
                ));
                continue;
            }
        };
        warnings.extend(scan_warns);

        let content_sha256 = match hash_directory(&skill_dir) {
            Ok(h) => h,
            Err(err) => {
                warnings.push(format!("Failed to hash skill at '{}': {}", rel_path, err));
                continue;
            }
        };

        let suggested_id = determine_skill_id(&skill_dir, &analysis, None)
            .unwrap_or_else(|_| sanitize_suggested_id(&analysis.name));
        let (already_in_store, store_sha256_matches) =
            check_store_status(paths, db, &suggested_id, &content_sha256)?;

        skills.push(InspectedSkill {
            suggested_id,
            rel_path,
            name: analysis.name,
            description: analysis.description,
            capabilities: analysis.capabilities,
            risk_level: analysis.risk_level,
            tier_restriction: analysis.tier_restriction,
            body_bytes: analysis.body_bytes,
            content_sha256,
            already_in_store,
            store_sha256_matches,
        });
    }

    let total_found = skills.len();
    let already_synced_count = skills
        .iter()
        .filter(|s| s.already_in_store && s.store_sha256_matches)
        .count();
    let actionable_count = total_found.saturating_sub(already_synced_count);

    Ok(InspectSourceReport {
        source: trimmed_source.to_string(),
        source_kind,
        resolved_root: resolved_root_display,
        is_single_skill,
        total_found,
        already_synced_count,
        actionable_count,
        skills,
        warnings,
    })
}

/// Batch-installs multiple skills from a local folder (expanding `~/`) or a Git repository
/// (via a single shallow clone), enforcing strict relative-path boundary checks.
pub fn add_skills_batch(
    paths: &SkillScenePaths,
    user_home: &Path,
    db: &mut StateDb,
    opts: BatchAddOptions,
) -> Result<BatchAddResult> {
    let trimmed_source = opts.source.trim().to_string();
    if trimmed_source.is_empty() {
        return Err(AppError::invalid_config(
            "Source path or Git URL must not be empty",
        ));
    }

    paths.ensure_layout()?;

    let mut _git_staging_guard: Option<StagingDir> = None;
    let (source_kind, canonical_base, git_url_and_base_subpath, resolved_commit) =
        if is_git_source(&trimmed_source) {
            let (url, eff_base_subpath) =
                split_git_source_and_subpath(&trimmed_source, opts.base_subpath.as_deref())?;
            let staging = StagingDir::create_in(&paths.store_dir(), "batch-git")?;
            let mirror = read_configured_mirror(db);
            let sparse_owned: Vec<String> = if !opts.subpaths.is_empty() {
                opts.subpaths
                    .iter()
                    .filter(|s| s.trim() != "." && !s.trim().is_empty())
                    .map(|s| match &eff_base_subpath {
                        Some(base) => format!("{}/{}", base.trim_matches('/'), s.trim_matches('/')),
                        None => s.trim_matches('/').to_string(),
                    })
                    .collect()
            } else {
                eff_base_subpath.iter().cloned().collect()
            };
            let sparse_refs: Vec<&str> = if opts.subpaths.iter().any(|s| s.trim() == ".") {
                eff_base_subpath.as_deref().into_iter().collect()
            } else {
                sparse_owned.iter().map(String::as_str).collect()
            };
            let commit = clone_git_source_with_options(
                &url,
                opts.git_ref.as_deref(),
                &sparse_refs,
                mirror.as_deref(),
                staging.path(),
            )?;
            let canonical_clone = staging.path().canonicalize()?;
            let base_dir = if let Some(ref sp) = eff_base_subpath {
                let (_, resolved) = resolve_safe_subpath(&canonical_clone, sp)?;
                if !resolved.is_dir() {
                    return Err(AppError::not_found(format!(
                        "Subdirectory '{}' not found in Git repository '{}'",
                        sp, url
                    )));
                }
                resolved
            } else {
                canonical_clone
            };
            _git_staging_guard = Some(staging);
            (
                "git".to_string(),
                base_dir,
                Some((url, eff_base_subpath)),
                Some(commit),
            )
        } else {
            let expanded = expand_local_path(&trimmed_source, user_home);
            let canonical = expanded.canonicalize().map_err(|_| {
                AppError::not_found(format!(
                    "Local source directory not found: {}",
                    expanded.display()
                ))
            })?;
            if !canonical.is_dir() {
                return Err(AppError::invalid_config(format!(
                    "Local source '{}' is not a directory",
                    canonical.display()
                )));
            }
            let base_dir = if let Some(sp) = opts
                .base_subpath
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let (_, resolved) = resolve_safe_subpath(&canonical, sp)?;
                if !resolved.is_dir() {
                    return Err(AppError::invalid_config(format!(
                        "Subpath '{}' is not a directory",
                        sp
                    )));
                }
                resolved
            } else {
                canonical
            };
            ("local".to_string(), base_dir, None, None)
        };

    let mut added = Vec::new();
    let mut skipped = Vec::new();
    let mut failed = Vec::new();
    let mut warnings = Vec::new();

    // Build target skill list: explicit subpaths (validated upfront) or auto-discovered skills
    let targets: Vec<(String, PathBuf)> = if opts.subpaths.is_empty() {
        let (_, discovered) = discover_skills_in_dir(&canonical_base, INSPECT_MAX_DEPTH)?;
        if discovered.is_empty() {
            warnings.push(format!(
                "No skills containing SKILL.md were found under '{}'",
                trimmed_source
            ));
        }
        discovered
    } else {
        // Security gate: validate ALL requested subpaths before installing any skill so
        // path traversal / escaping symlink payloads fail atomically with zero side effects.
        let mut validated = Vec::new();
        let mut seen_rel = BTreeSet::new();
        for raw_sp in &opts.subpaths {
            match resolve_safe_subpath(&canonical_base, raw_sp) {
                Ok((norm_rel, resolved_dir)) => {
                    if seen_rel.insert(norm_rel.clone()) {
                        validated.push((norm_rel, resolved_dir));
                    }
                }
                Err(err) if err.code() == ErrorCode::E_CAPABILITY_VIOLATION => {
                    return Err(err);
                }
                Err(err) if err.code() == ErrorCode::E_INVALID_CONFIG => {
                    return Err(err);
                }
                Err(err) => {
                    failed.push(BatchAddFailure {
                        rel_path: raw_sp.trim().to_string(),
                        error: err.to_string(),
                    });
                }
            }
        }
        validated
    };

    for (rel_path, skill_dir) in targets {
        if !skill_dir.is_dir() || find_skill_md_file(&skill_dir).is_none() {
            failed.push(BatchAddFailure {
                rel_path,
                error: format!(
                    "Directory '{}' does not contain SKILL.md or skill.md",
                    skill_dir.display()
                ),
            });
            continue;
        }

        let analysis = match scan_skill_dir(&skill_dir) {
            Ok(a) => a,
            Err(err) => {
                failed.push(BatchAddFailure {
                    rel_path,
                    error: err.to_string(),
                });
                continue;
            }
        };

        let suggested_id = match determine_skill_id(&skill_dir, &analysis, None) {
            Ok(id) => id,
            Err(err) => {
                failed.push(BatchAddFailure {
                    rel_path,
                    error: err.to_string(),
                });
                continue;
            }
        };

        let content_sha256 = match hash_directory(&skill_dir) {
            Ok(h) => h,
            Err(err) => {
                failed.push(BatchAddFailure {
                    rel_path,
                    error: err.to_string(),
                });
                continue;
            }
        };

        let (already_in_store, store_sha256_matches) =
            check_store_status(paths, db, &suggested_id, &content_sha256)?;

        if already_in_store && store_sha256_matches && opts.skip_existing {
            skipped.push(BatchAddSkipped {
                rel_path,
                suggested_id,
                reason: "already_in_store".to_string(),
            });
            continue;
        }

        let item_uri = if let Some((ref url, ref base_sp)) = git_url_and_base_subpath {
            let combined_sp = match (base_sp.as_deref(), rel_path.as_str()) {
                (None, ".") => None,
                (Some(b), ".") => Some(b.to_string()),
                (None, r) => Some(r.to_string()),
                (Some(b), r) => Some(format!("{}/{}", b.trim_end_matches('/'), r)),
            };
            match combined_sp {
                Some(sp) => format!("{url}#{sp}"),
                None => url.clone(),
            }
        } else {
            skill_dir.to_string_lossy().into_owned()
        };

        let allow_overwrite =
            opts.overwrite || (already_in_store && store_sha256_matches && !opts.skip_existing);

        match install_from_local_dir(
            paths,
            db,
            LocalInstallSpec {
                source_dir: &skill_dir,
                custom_id: Some(&suggested_id),
                source_type: &source_kind,
                source_uri: &item_uri,
                resolved_commit: resolved_commit.clone(),
                overwrite: allow_overwrite,
            },
        ) {
            Ok(res) => {
                warnings.extend(res.warnings.clone());
                added.push(res);
            }
            Err(err) => {
                failed.push(BatchAddFailure {
                    rel_path,
                    error: err.to_string(),
                });
            }
        }
    }

    Ok(BatchAddResult {
        source: trimmed_source,
        source_kind,
        added,
        skipped,
        failed,
        warnings,
    })
}

fn check_batch_hint_if_missing_skill_md(source_dir: &Path, display_source: &str) -> Result<()> {
    if !source_dir.is_dir() || find_skill_md_file(source_dir).is_some() {
        return Ok(());
    }
    let canonical = source_dir
        .canonicalize()
        .unwrap_or_else(|_| source_dir.to_path_buf());
    if let Ok((false, nested)) = discover_skills_in_dir(&canonical, INSPECT_MAX_DEPTH) {
        if !nested.is_empty() {
            return Err(AppError::with_hint(
                ErrorCode::E_INVALID_CONFIG,
                format!(
                    "Directory '{}' does not contain a top-level SKILL.md, but contains {} skill(s) in subdirectories",
                    source_dir.display(),
                    nested.len()
                ),
                format!(
                    "Run `skillscene lib add {} --batch` (or `skillscene lib inspect {}`) to batch-import skills from this directory.",
                    display_source, display_source
                ),
            ));
        }
    }
    Ok(())
}

/// Installs a skill into the central store from a local directory path or Git URL,
/// filtering `.git` and escaping symlinks and running static capability scanning.
pub fn add_skill(
    paths: &SkillScenePaths,
    db: &mut StateDb,
    opts: AddSkillOptions,
) -> Result<InstallSkillResult> {
    paths.ensure_layout()?;

    if is_git_source(&opts.source) {
        let (url, subpath) = split_git_source_and_subpath(&opts.source, opts.subpath.as_deref())?;
        let git_staging = StagingDir::create_in(&paths.store_dir(), "git-clone")?;
        let mirror = read_configured_mirror(db);
        let sparse: Vec<&str> = subpath.as_deref().into_iter().collect();
        let commit = clone_git_source_with_options(
            &url,
            opts.git_ref.as_deref(),
            &sparse,
            mirror.as_deref(),
            git_staging.path(),
        )?;

        let skill_src = match &subpath {
            Some(sp) => git_staging.path().join(sp),
            None => git_staging.path().to_path_buf(),
        };
        let canonical_uri = match &subpath {
            Some(sp) => format!("{url}#{sp}"),
            None => url,
        };
        check_batch_hint_if_missing_skill_md(&skill_src, &canonical_uri)?;

        install_from_local_dir(
            paths,
            db,
            LocalInstallSpec {
                source_dir: &skill_src,
                custom_id: opts.skill_id.as_deref(),
                source_type: "git",
                source_uri: &canonical_uri,
                resolved_commit: Some(commit),
                overwrite: opts.overwrite,
            },
        )
    } else {
        let src_path = if let Some(ref home) = opts.user_home {
            expand_local_path(&opts.source, home)
        } else if opts.source.trim() == "~"
            || opts.source.trim().starts_with("~/")
            || opts.source.trim().starts_with("~\\")
        {
            match resolve_user_home() {
                Ok(home) => expand_local_path(&opts.source, &home),
                Err(_) => PathBuf::from(opts.source.trim()),
            }
        } else {
            PathBuf::from(opts.source.trim())
        };
        let canonical = src_path.canonicalize().map_err(|_| {
            AppError::not_found(format!(
                "Local skill source not found: {}",
                src_path.display()
            ))
        })?;
        check_batch_hint_if_missing_skill_md(&canonical, opts.source.trim())?;

        let uri = canonical.to_string_lossy().into_owned();
        install_from_local_dir(
            paths,
            db,
            LocalInstallSpec {
                source_dir: &canonical,
                custom_id: opts.skill_id.as_deref(),
                source_type: "local",
                source_uri: &uri,
                resolved_commit: None,
                overwrite: opts.overwrite,
            },
        )
    }
}

/// Lists skills in the central library, optionally filtered by risk, tier restriction, or capability.
pub fn list_skills(db: &StateDb, filter: &ListSkillsFilter) -> Result<Vec<SkillRecord>> {
    let mut skills = db.list_skills()?;
    if let Some(risk) = filter.risk_level {
        skills.retain(|s| s.risk_level == risk);
    }
    if let Some(tier) = filter.tier_restriction {
        skills.retain(|s| s.tier_restriction == tier);
    }
    if let Some(cap) = filter.capability {
        skills.retain(|s| s.capabilities.contains(&cap));
    }
    Ok(skills)
}

/// Sets or clears a local SQLite-only note for `skill_id` without modifying `SKILL.md`
/// or `content_sha256`. Blank/whitespace-only input clears the note.
pub fn set_skill_note(db: &StateDb, skill_id: &str, note: &str) -> Result<SkillNoteResult> {
    validate_skill_id(skill_id)?;
    if db.get_skill(skill_id)?.is_none() {
        return Err(AppError::not_found(format!(
            "Skill '{}' not found in central library",
            skill_id
        )));
    }
    match db.set_skill_note(skill_id, note)? {
        Some(updated_at) => Ok(SkillNoteResult {
            skill_id: skill_id.to_string(),
            note: Some(note.trim().to_string()),
            updated_at: Some(updated_at),
            cleared: false,
        }),
        None => Ok(SkillNoteResult {
            skill_id: skill_id.to_string(),
            note: None,
            updated_at: None,
            cleared: true,
        }),
    }
}

/// Clears any local SQLite-only note for `skill_id`.
pub fn clear_skill_note(db: &StateDb, skill_id: &str) -> Result<SkillNoteResult> {
    validate_skill_id(skill_id)?;
    if db.get_skill(skill_id)?.is_none() {
        return Err(AppError::not_found(format!(
            "Skill '{}' not found in central library",
            skill_id
        )));
    }
    let _ = db.delete_skill_note(skill_id)?;
    Ok(SkillNoteResult {
        skill_id: skill_id.to_string(),
        note: None,
        updated_at: None,
        cleared: true,
    })
}

/// Fetches the current local SQLite-only note for `skill_id`.
pub fn get_skill_note(db: &StateDb, skill_id: &str) -> Result<SkillNoteResult> {
    validate_skill_id(skill_id)?;
    if db.get_skill(skill_id)?.is_none() {
        return Err(AppError::not_found(format!(
            "Skill '{}' not found in central library",
            skill_id
        )));
    }
    match db.get_skill_note(skill_id)? {
        Some((note, updated_at)) => Ok(SkillNoteResult {
            skill_id: skill_id.to_string(),
            note: Some(note),
            updated_at: Some(updated_at),
            cleared: false,
        }),
        None => Ok(SkillNoteResult {
            skill_id: skill_id.to_string(),
            note: None,
            updated_at: None,
            cleared: false,
        }),
    }
}

/// Options for creating a custom skill manually without import/export.
#[derive(Debug, Clone, Default)]
pub struct CreateManualSkillInput {
    pub id: Option<String>,
    pub name: String,
    pub description: String,
    pub body: String,
    pub raw_skill_md: Option<String>,
    pub overwrite: bool,
}

fn render_frontmatter_skill_md(id: &str, name: &str, description: &str, body: &str) -> String {
    let clean_name = if name.trim().is_empty() { id } else { name.trim() };
    let clean_desc = description.split_whitespace().collect::<Vec<_>>().join(" ");
    let name_yaml = serde_json::to_string(clean_name).unwrap_or_else(|_| format!("\"{clean_name}\""));
    let desc_yaml = serde_json::to_string(&clean_desc).unwrap_or_else(|_| format!("\"{clean_desc}\""));
    let trimmed_body = body.trim();
    if trimmed_body.is_empty() {
        format!("---\nname: {name_yaml}\ndescription: {desc_yaml}\n---\n\n# {clean_name}\n")
    } else {
        format!("---\nname: {name_yaml}\ndescription: {desc_yaml}\n---\n\n{trimmed_body}\n")
    }
}

/// Returns `true` for skills that do not pull updates from an external upstream path/repo
/// (built-in bundled skills, user-authored manual skills, or legacy temp-staged meta-skill records).
pub fn is_non_updatable_source(source_type: &str, source_uri: &str) -> bool {
    matches!(source_type, "bundled" | "manual")
        || source_uri.trim().is_empty()
        || source_uri.contains(".meta-skill-stage-")
        || source_uri.contains(".meta-skill-lang-")
}

/// Installs or refreshes an embedded bundled skill (e.g., `skillscene`) into the central store
/// with `source_type = "bundled"` so `lib update` never mistakes a deleted temp dir for a local upstream.
pub fn install_bundled_skill(
    paths: &SkillScenePaths,
    db: &mut StateDb,
    skill_id: &str,
    content: &str,
    lang: &str,
    overwrite: bool,
) -> Result<InstallSkillResult> {
    paths.ensure_layout()?;
    validate_skill_id(skill_id)?;

    let staging_src = StagingDir::create_in(&paths.store_dir(), "bundled-skill")?;
    fs::write(staging_src.path().join("SKILL.md"), content)?;

    let uri = format!("bundled:{skill_id}:{lang}");
    install_from_local_dir(
        paths,
        db,
        LocalInstallSpec {
            source_dir: staging_src.path(),
            custom_id: Some(skill_id),
            source_type: "bundled",
            source_uri: &uri,
            resolved_commit: None,
            overwrite,
        },
    )
}

/// Creates a new skill directly from user-authored fields or raw `SKILL.md` markdown.
pub fn create_manual_skill(
    paths: &SkillScenePaths,
    db: &mut StateDb,
    input: CreateManualSkillInput,
) -> Result<InstallSkillResult> {
    paths.ensure_layout()?;

    let raw_id = input
        .id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| {
            let slug = sanitize_suggested_id(&input.name.to_ascii_lowercase());
            if slug.is_empty() || slug == "unnamed-skill" {
                format!("skill-{}", Utc::now().format("%Y%m%d%H%M%S"))
            } else {
                slug
            }
        });
    validate_skill_id(&raw_id)?;

    let content = match input.raw_skill_md {
        Some(raw) if !raw.trim().is_empty() => raw,
        _ => render_frontmatter_skill_md(&raw_id, &input.name, &input.description, &input.body),
    };

    let staging_src = StagingDir::create_in(&paths.store_dir(), "manual-create")?;
    fs::write(staging_src.path().join("SKILL.md"), content)?;

    let uri = format!("manual:{raw_id}");
    install_from_local_dir(
        paths,
        db,
        LocalInstallSpec {
            source_dir: staging_src.path(),
            custom_id: Some(&raw_id),
            source_type: "manual",
            source_uri: &uri,
            resolved_commit: None,
            overwrite: input.overwrite,
        },
    )
}

/// Edits an existing skill's `SKILL.md` (either from raw markdown or structured name/description/body)
/// and optionally creates/updates a safe relative resource file inside the skill directory,
/// re-hashing and re-indexing FTS5 while preserving install history, source metadata, and local notes.
#[allow(clippy::too_many_arguments)]
pub fn edit_skill_content(
    paths: &SkillScenePaths,
    db: &mut StateDb,
    skill_id: &str,
    name: Option<&str>,
    description: Option<&str>,
    body: Option<&str>,
    raw_skill_md: Option<&str>,
    resource_edit: Option<(&str, &str)>,
) -> Result<InstallSkillResult> {
    validate_skill_id(skill_id)?;
    let existing = db.get_skill(skill_id)?.ok_or_else(|| {
        AppError::not_found(format!("Skill '{}' not found in central library", skill_id))
    })?;
    let skill_dir = paths.skill_dir(skill_id);
    if !skill_dir.is_dir() {
        return Err(AppError::not_found(format!(
            "Skill directory missing from store: {}",
            skill_dir.display()
        )));
    }

    if let Some((rel_path, res_content)) = resource_edit {
        let rel = Path::new(rel_path.trim());
        if rel_path.trim().is_empty()
            || rel.is_absolute()
            || rel.components().any(|c| {
                matches!(
                    c,
                    Component::ParentDir | Component::RootDir | Component::Prefix(_)
                )
            })
        {
            return Err(AppError::invalid_config(format!(
                "Invalid resource path '{}': must be a safe relative path inside the skill",
                rel_path
            )));
        }
        let target_file = skill_dir.join(rel);
        if let Some(parent) = target_file.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&target_file, res_content)?;
    }

    let skill_md_path = find_skill_md_file(&skill_dir).unwrap_or_else(|| skill_dir.join("SKILL.md"));
    if let Some(raw) = raw_skill_md {
        fs::write(&skill_md_path, raw)?;
    } else if name.is_some() || description.is_some() || body.is_some() {
        let current_raw = fs::read_to_string(&skill_md_path).unwrap_or_default();
        let (parsed, _) = parse_skill_md_lenient(&current_raw);
        let next_name = name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .or(parsed.frontmatter.name)
            .unwrap_or_else(|| existing.name.clone());
        let next_desc = description
            .map(ToString::to_string)
            .or(parsed.frontmatter.description)
            .unwrap_or_else(|| existing.description.clone());
        let next_body = body
            .map(ToString::to_string)
            .unwrap_or(parsed.body);
        let rendered = render_frontmatter_skill_md(skill_id, &next_name, &next_desc, &next_body);
        fs::write(&skill_md_path, rendered)?;
    }

    let analysis = scan_skill_dir(&skill_dir)?;
    let content_sha256 = hash_directory(&skill_dir)?;
    let body_preview = fs::read_to_string(&skill_md_path)
        .ok()
        .map(|raw| {
            let (parsed, _) = parse_skill_md_lenient(&raw);
            build_body_preview(&parsed.body, 512)
        })
        .unwrap_or_default();

    let updated = SkillRecord {
        id: existing.id.clone(),
        name: analysis.name.clone(),
        description: analysis.description.clone(),
        source_type: existing.source_type,
        source_uri: existing.source_uri,
        resolved_commit: existing.resolved_commit,
        content_sha256,
        capabilities: analysis.capabilities.clone(),
        risk_level: analysis.risk_level,
        tier_restriction: analysis.tier_restriction,
        body_bytes: analysis.body_bytes,
        body_preview,
        resource_files: analysis.resource_files.clone(),
        installed_at: existing.installed_at,
        updated_at: Utc::now().to_rfc3339(),
        note: existing.note,
        note_updated_at: existing.note_updated_at,
    };
    index_installed_skill(db, &skill_dir, &updated)?;
    let record = db.get_skill(skill_id)?.unwrap_or(updated);

    Ok(InstallSkillResult {
        record,
        analysis,
        filtered_symlinks: Vec::new(),
        warnings: Vec::new(),
    })
}

/// Removes a skill from both `<home>/store/<skill-id>` and `state.db` (+ FTS5 index).
pub fn remove_skill(paths: &SkillScenePaths, db: &mut StateDb, skill_id: &str) -> Result<()> {
    validate_skill_id(skill_id)?;
    let skill_dir = paths.skill_dir(skill_id);
    let existed_in_db = db.delete_skill(skill_id)?;
    let existed_on_disk = if skill_dir.exists() {
        fs::remove_dir_all(&skill_dir)?;
        true
    } else {
        false
    };
    if !existed_in_db && !existed_on_disk {
        return Err(AppError::not_found(format!(
            "Skill '{}' not found in central library",
            skill_id
        )));
    }
    Ok(())
}

/// Updates an existing skill from its recorded upstream source (local or Git).
/// If upstream removed files that exist in the current store copy and `allow_removals` is `false`,
/// aborts without mutating the store and returns `E_HELD_BACK_REMOVALS` with the removed file list.
pub fn update_skill(
    paths: &SkillScenePaths,
    db: &mut StateDb,
    skill_id: &str,
    allow_removals: bool,
) -> Result<UpdateSkillResult> {
    validate_skill_id(skill_id)?;
    let existing = db.get_skill(skill_id)?.ok_or_else(|| {
        AppError::not_found(format!("Skill '{}' not found in central library", skill_id))
    })?;
    let current_dir = paths.skill_dir(skill_id);
    if !current_dir.is_dir() {
        return Err(AppError::not_found(format!(
            "Skill directory missing from store: {}",
            current_dir.display()
        )));
    }

    if is_non_updatable_source(&existing.source_type, &existing.source_uri) {
        let mut warnings = Vec::new();
        if existing.source_type == "bundled"
            || existing.source_uri.contains(".meta-skill-stage-")
            || existing.source_uri.contains(".meta-skill-lang-")
        {
            warnings.push(format!(
                "Skill '{}' is bundled with SkillScene; run `skillscene upgrade` or `skillscene init` to refresh it.",
                skill_id
            ));
        }
        return Ok(UpdateSkillResult {
            skill_id: skill_id.to_string(),
            changed: false,
            previous_sha256: existing.content_sha256.clone(),
            new_sha256: existing.content_sha256,
            previous_commit: existing.resolved_commit.clone(),
            new_commit: existing.resolved_commit,
            added_files: Vec::new(),
            modified_files: Vec::new(),
            removed_files: Vec::new(),
            filtered_symlinks: Vec::new(),
            warnings,
        });
    }

    // Fetch upstream into temporary staging
    let mut fetched_staging = StagingDir::create_in(&paths.store_dir(), "update-staging")?;
    let mut _git_clone_guard: Option<StagingDir> = None;

    let (copy_report, new_commit) = if existing.source_type == "git" {
        let (url, subpath) = split_git_source_and_subpath(&existing.source_uri, None)?;
        let clone_dir = StagingDir::create_in(&paths.store_dir(), "update-git")?;
        let mirror = read_configured_mirror(db);
        let sparse: Vec<&str> = subpath.as_deref().into_iter().collect();
        let commit = clone_git_source_with_options(
            &url,
            None,
            &sparse,
            mirror.as_deref(),
            clone_dir.path(),
        )?;
        let src_dir = match &subpath {
            Some(sp) => clone_dir.path().join(sp),
            None => clone_dir.path().to_path_buf(),
        };
        let report = copy_skill_dir_safely(&src_dir, fetched_staging.path())?;
        _git_clone_guard = Some(clone_dir);
        (report, Some(commit))
    } else {
        let src_dir = PathBuf::from(&existing.source_uri);
        if !src_dir.is_dir() {
            return Err(AppError::not_found(format!(
                "Upstream local source '{}' for skill '{}' no longer exists",
                existing.source_uri, skill_id
            )));
        }
        let report = copy_skill_dir_safely(&src_dir, fetched_staging.path())?;
        (report, None)
    };

    if find_skill_md_file(fetched_staging.path()).is_none() {
        return Err(AppError::invalid_config(format!(
            "Updated upstream source for '{}' no longer contains SKILL.md",
            skill_id
        )));
    }

    // Diff file lists for held-back removals protection
    let old_files: BTreeSet<String> =
        list_relative_files(&current_dir, DEFAULT_HASH_EXCLUDES)?
            .into_iter()
            .collect();
    let new_files: BTreeSet<String> =
        list_relative_files(fetched_staging.path(), DEFAULT_HASH_EXCLUDES)?
            .into_iter()
            .collect();

    let removed_files: Vec<String> = old_files.difference(&new_files).cloned().collect();
    let added_files: Vec<String> = new_files.difference(&old_files).cloned().collect();

    let mut modified_files = Vec::new();
    for common in old_files.intersection(&new_files) {
        let old_bytes = fs::read(current_dir.join(common))?;
        let new_bytes = fs::read(fetched_staging.path().join(common))?;
        if old_bytes != new_bytes {
            modified_files.push(common.clone());
        }
    }

    if !removed_files.is_empty() && !allow_removals {
        return Err(AppError::held_back_removals(skill_id, &removed_files));
    }

    let new_sha256 = hash_directory(fetched_staging.path())?;
    let changed = new_sha256 != existing.content_sha256
        || new_commit != existing.resolved_commit;

    let mut warnings = Vec::new();
    if !copy_report.filtered_symlinks.is_empty() {
        warnings.push(format!(
            "Filtered {} escaping/unsupported symlink(s): {}",
            copy_report.filtered_symlinks.len(),
            copy_report.filtered_symlinks.join(", ")
        ));
    }

    if changed {
        let analysis = scan_skill_dir(fetched_staging.path())?;
        swap_dir_atomically(&mut fetched_staging, &current_dir)?;

        let body_preview = find_skill_md_file(&current_dir)
            .and_then(|p| fs::read_to_string(p).ok())
            .map(|raw| {
                let (parsed, _) = parse_skill_md_lenient(&raw);
                build_body_preview(&parsed.body, 512)
            })
            .unwrap_or_default();

        let updated = SkillRecord {
            id: existing.id.clone(),
            name: analysis.name,
            description: analysis.description,
            source_type: existing.source_type.clone(),
            source_uri: existing.source_uri.clone(),
            resolved_commit: new_commit.clone(),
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
        index_installed_skill(db, &current_dir, &updated)?;
    }

    Ok(UpdateSkillResult {
        skill_id: skill_id.to_string(),
        changed,
        previous_sha256: existing.content_sha256,
        new_sha256,
        previous_commit: existing.resolved_commit,
        new_commit,
        added_files,
        modified_files,
        removed_files,
        filtered_symlinks: copy_report.filtered_symlinks,
        warnings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorCode;
    use crate::store::paths::default_tool_roots_for_home;
    use tempfile::TempDir;

    fn write_sample_skill(dir: &Path, name: &str, desc: &str, body: &str) {
        fs::create_dir_all(dir).unwrap();
        fs::write(
            dir.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: {desc}\n---\n{body}\n"),
        )
        .unwrap();
    }

    #[test]
    fn scan_deduplicates_shared_agents_dir_and_skips_managed_scenes() {
        let tmp = TempDir::new().unwrap();
        let fake_home = tmp.path().join("fake-user-home");
        let ss_home = tmp.path().join("skillscene-home");
        let paths = SkillScenePaths::from_home(&ss_home);
        paths.ensure_layout().unwrap();
        let db = StateDb::open(&paths.state_db()).unwrap();

        // Put a shared skill in ~/.agents/skills/shared-a11y
        let shared_skill = fake_home.join(".agents/skills/shared-a11y");
        write_sample_skill(&shared_skill, "shared-a11y", "A11y checklist", "# A11y");

        // Symlink it into ~/.codex/skills/shared-a11y (should deduplicate cleanly!)
        let codex_skills = fake_home.join(".codex/skills");
        fs::create_dir_all(&codex_skills).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&shared_skill, codex_skills.join("shared-a11y")).unwrap();

        // Put a Claude-only skill in ~/.claude/skills/claude-review
        write_sample_skill(
            &fake_home.join(".claude/skills/claude-review"),
            "claude-review",
            "PR review checklist",
            "# Review",
        );

        // Put a compiled SkillScene managed scene (must be skipped!)
        let managed_scene = fake_home.join(".claude/skills/scene-frontend");
        write_sample_skill(&managed_scene, "scene-frontend", "Compiled", "# Scene");
        fs::write(managed_scene.join(".skillscene-managed.json"), "{}").unwrap();

        let roots = default_tool_roots_for_home(&fake_home);
        let report = scan_tools(&paths, &db, &roots).unwrap();

        assert_eq!(report.discovered.len(), 2);
        assert_eq!(report.skipped_managed, vec!["claude-code:scene-frontend"]);

        let shared_entry = report
            .discovered
            .iter()
            .find(|s| s.suggested_id == "shared-a11y")
            .unwrap();
        assert!(shared_entry.is_shared_dir);
        assert!(shared_entry
            .found_in_tools
            .contains(&"agents-shared".to_string()));
        #[cfg(unix)]
        assert!(shared_entry.found_in_tools.contains(&"codex".to_string()));
    }

    #[test]
    fn add_local_filters_git_and_escaping_symlinks_and_supports_list_remove() {
        let tmp = TempDir::new().unwrap();
        let ss_home = tmp.path().join("ss-home");
        let paths = SkillScenePaths::from_home(&ss_home);
        let mut db = StateDb::open(&paths.state_db()).unwrap();

        let secret = tmp.path().join("outside-secret.txt");
        fs::write(&secret, "TOP_SECRET").unwrap();

        let src = tmp.path().join("my-skill");
        write_sample_skill(&src, "my-skill", "Clean skill", "# Instructions");
        fs::create_dir_all(src.join(".git")).unwrap();
        fs::write(src.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        fs::create_dir_all(src.join("references")).unwrap();
        fs::write(src.join("references/good.md"), "safe doc").unwrap();

        #[cfg(unix)]
        std::os::unix::fs::symlink(&secret, src.join("references/escape.txt")).unwrap();

        let installed = add_skill(
            &paths,
            &mut db,
            AddSkillOptions {
                source: src.to_string_lossy().into_owned(),
                ..Default::default()
            },
        )
        .unwrap();

        assert_eq!(installed.record.id, "my-skill");
        assert!(!paths.skill_dir("my-skill").join(".git").exists());
        assert!(paths
            .skill_dir("my-skill")
            .join("references/good.md")
            .is_file());
        #[cfg(unix)]
        {
            assert!(!paths
                .skill_dir("my-skill")
                .join("references/escape.txt")
                .exists());
            assert_eq!(installed.filtered_symlinks, vec!["references/escape.txt"]);
        }

        let listed = list_skills(&db, &ListSkillsFilter::default()).unwrap();
        assert_eq!(listed.len(), 1);

        remove_skill(&paths, &mut db, "my-skill").unwrap();
        assert!(!paths.skill_dir("my-skill").exists());
        assert!(list_skills(&db, &ListSkillsFilter::default())
            .unwrap()
            .is_empty());
    }

    #[test]
    fn add_git_and_update_holds_back_upstream_removals() {
        let tmp = TempDir::new().unwrap();
        let ss_home = tmp.path().join("ss-home");
        let paths = SkillScenePaths::from_home(&ss_home);
        let mut db = StateDb::open(&paths.state_db()).unwrap();

        // Create a local Git repo inside TempDir (100% isolated, offline)
        let repo = tmp.path().join("upstream-repo");
        write_sample_skill(&repo, "git-skill", "From git", "# v1");
        fs::create_dir_all(repo.join("references")).unwrap();
        fs::write(repo.join("references/keep.md"), "keep v1").unwrap();
        fs::write(repo.join("references/legacy.md"), "will be deleted").unwrap();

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
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        };
        run_git(&["init"]);
        run_git(&["add", "."]);
        run_git(&["commit", "-m", "v1"]);

        let git_url = format!("file://{}", repo.display());
        let added = add_skill(
            &paths,
            &mut db,
            AddSkillOptions {
                source: git_url,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(added.record.source_type, "git");
        assert!(added.record.resolved_commit.is_some());

        // Upstream deletes references/legacy.md and modifies references/keep.md
        fs::remove_file(repo.join("references/legacy.md")).unwrap();
        fs::write(repo.join("references/keep.md"), "keep v2").unwrap();
        run_git(&["add", "-A"]);
        run_git(&["commit", "-m", "v2 deletes legacy"]);

        // Without allow_removals, must fail with E_HELD_BACK_REMOVALS and preserve store
        let err = update_skill(&paths, &mut db, "git-skill", false).unwrap_err();
        assert_eq!(err.code(), ErrorCode::E_HELD_BACK_REMOVALS);
        assert!(paths
            .skill_dir("git-skill")
            .join("references/legacy.md")
            .is_file());

        // With allow_removals=true, update succeeds
        let updated = update_skill(&paths, &mut db, "git-skill", true).unwrap();
        assert!(updated.changed);
        assert_eq!(updated.removed_files, vec!["references/legacy.md"]);
        assert_eq!(updated.modified_files, vec!["references/keep.md"]);
        assert!(!paths
            .skill_dir("git-skill")
            .join("references/legacy.md")
            .exists());
    }

    #[test]
    fn adopt_skill_imports_into_store_and_detects_conflict_without_overwrite() {
        let tmp = TempDir::new().unwrap();
        let ss_home = tmp.path().join("ss-home");
        let paths = SkillScenePaths::from_home(&ss_home);
        let mut db = StateDb::open(&paths.state_db()).unwrap();

        let existing_tool_skill = tmp.path().join("fake-claude/skills/code-review");
        write_sample_skill(
            &existing_tool_skill,
            "code-review",
            "Structured PR review checklist",
            "# Review steps",
        );

        let adopted = adopt_skill(&paths, &mut db, &existing_tool_skill, None, false).unwrap();
        assert_eq!(adopted.record.id, "code-review");
        assert_eq!(adopted.record.source_type, "adopted");
        assert!(paths.skill_dir("code-review").join("SKILL.md").is_file());

        // Adopting again without overwrite returns E_TARGET_CONFLICT
        let err = adopt_skill(&paths, &mut db, &existing_tool_skill, None, false).unwrap_err();
        assert_eq!(err.code(), ErrorCode::E_TARGET_CONFLICT);

        // Overwrite succeeds
        let overwritten = adopt_skill(&paths, &mut db, &existing_tool_skill, None, true).unwrap();
        assert_eq!(overwritten.record.id, "code-review");
    }

    #[test]
    fn skill_notes_do_not_mutate_disk_and_survive_update_until_removed() {
        let tmp = TempDir::new().unwrap();
        let ss_home = tmp.path().join("ss-home");
        let paths = SkillScenePaths::from_home(&ss_home);
        let mut db = StateDb::open(&paths.state_db()).unwrap();

        // Missing skill -> E_NOT_FOUND
        assert_eq!(
            set_skill_note(&db, "nonexistent", "hello")
                .unwrap_err()
                .code(),
            ErrorCode::E_NOT_FOUND
        );
        assert_eq!(
            get_skill_note(&db, "nonexistent").unwrap_err().code(),
            ErrorCode::E_NOT_FOUND
        );
        assert_eq!(
            clear_skill_note(&db, "nonexistent").unwrap_err().code(),
            ErrorCode::E_NOT_FOUND
        );

        // Install a scripted skill
        let src = tmp.path().join("deploy-helper");
        write_sample_skill(&src, "deploy-helper", "Deploy automation", "# v1");
        fs::create_dir_all(src.join("scripts")).unwrap();
        fs::write(src.join("scripts/run.sh"), "#!/bin/sh\necho v1\n").unwrap();

        let installed = add_skill(
            &paths,
            &mut db,
            AddSkillOptions {
                source: src.to_string_lossy().into_owned(),
                ..Default::default()
            },
        )
        .unwrap();

        let skill_md_path = paths.skill_dir("deploy-helper").join("SKILL.md");
        let raw_before = fs::read_to_string(&skill_md_path).unwrap();
        let hash_before = hash_directory(&paths.skill_dir("deploy-helper")).unwrap();
        assert_eq!(hash_before, installed.record.content_sha256);

        // Set note: must not touch SKILL.md or content hash
        let set_res =
            set_skill_note(&db, "deploy-helper", "  Always run against staging first  ").unwrap();
        assert!(!set_res.cleared);
        assert_eq!(
            set_res.note.as_deref(),
            Some("Always run against staging first")
        );
        assert!(set_res.updated_at.is_some());

        assert_eq!(fs::read_to_string(&skill_md_path).unwrap(), raw_before);
        assert_eq!(
            hash_directory(&paths.skill_dir("deploy-helper")).unwrap(),
            hash_before
        );

        let rec = db.get_skill("deploy-helper").unwrap().unwrap();
        assert_eq!(
            rec.note.as_deref(),
            Some("Always run against staging first")
        );
        assert_eq!(rec.note_updated_at, set_res.updated_at);

        let fetched = get_skill_note(&db, "deploy-helper").unwrap();
        assert_eq!(fetched.note, set_res.note);
        assert_eq!(fetched.updated_at, set_res.updated_at);
        assert!(!fetched.cleared);

        // Upstream update changes SKILL.md content, yet local skill_note MUST survive!
        write_sample_skill(&src, "deploy-helper", "Deploy automation v2", "# v2");
        let upd = update_skill(&paths, &mut db, "deploy-helper", false).unwrap();
        assert!(upd.changed);
        let after_upd = db.get_skill("deploy-helper").unwrap().unwrap();
        assert_eq!(
            after_upd.note.as_deref(),
            Some("Always run against staging first")
        );
        assert_eq!(after_upd.note_updated_at, set_res.updated_at);

        // Clear via blank string
        let blank_clear = set_skill_note(&db, "deploy-helper", "   ").unwrap();
        assert!(blank_clear.cleared);
        assert!(blank_clear.note.is_none());
        assert!(blank_clear.updated_at.is_none());
        assert!(db.get_skill("deploy-helper").unwrap().unwrap().note.is_none());

        // Set again, clear explicitly via clear_skill_note
        set_skill_note(&db, "deploy-helper", "Note v2").unwrap();
        let explicit_clear = clear_skill_note(&db, "deploy-helper").unwrap();
        assert!(explicit_clear.cleared);
        assert!(explicit_clear.note.is_none());

        // Set again, then remove_skill must cascade-clean skill_notes
        set_skill_note(&db, "deploy-helper", "Will be pruned on remove").unwrap();
        remove_skill(&paths, &mut db, "deploy-helper").unwrap();
        assert!(db.get_skill_note("deploy-helper").unwrap().is_none());
    }

    #[test]
    fn expand_local_path_handles_tilde_and_regular_paths() {
        let home = Path::new("/tmp/fake-user-home");
        assert_eq!(expand_local_path("~", home), PathBuf::from("/tmp/fake-user-home"));
        assert_eq!(
            expand_local_path("~/my-skills/pack", home),
            PathBuf::from("/tmp/fake-user-home/my-skills/pack")
        );
        assert_eq!(
            expand_local_path("/abs/path", home),
            PathBuf::from("/abs/path")
        );
    }

    #[test]
    fn inspect_source_and_batch_add_local_folder_and_reject_traversal() {
        let tmp = TempDir::new().unwrap();
        let fake_home = tmp.path().join("user-home");
        let ss_home = tmp.path().join("ss-home");
        let paths = SkillScenePaths::from_home(&ss_home);
        let mut db = StateDb::open(&paths.state_db()).unwrap();

        // Build a multi-skill folder under ~/skill-pack:
        // - new-skill (brand new) + nested references/nested-doc/SKILL.md (must be pruned!)
        // - synced-skill (already installed with identical content)
        // - updated-skill (already installed, but local folder has newer content)
        // - .git/hidden-skill, .hidden-dir/ghost, node_modules/pkg, managed-out/.skillscene-managed.json (all skipped!)
        let pack = fake_home.join("skill-pack");
        write_sample_skill(&pack.join("skills/new-skill"), "new-skill", "Brand new skill", "# New");
        write_sample_skill(
            &pack.join("skills/new-skill/references/nested-doc"),
            "nested-doc",
            "Must be pruned",
            "# Ignored nested",
        );
        write_sample_skill(
            &pack.join("skills/synced-skill"),
            "synced-skill",
            "Already synced",
            "# Synced v1",
        );
        write_sample_skill(
            &pack.join("skills/updated-skill"),
            "updated-skill",
            "Updated local version",
            "# Updated v2",
        );
        write_sample_skill(&pack.join(".git/git-skill"), "git-skill", "Skip .git", "# Skip");
        write_sample_skill(&pack.join(".hidden/ghost"), "ghost", "Skip hidden", "# Skip");
        write_sample_skill(&pack.join("node_modules/pkg"), "pkg", "Skip node_modules", "# Skip");
        write_sample_skill(
            &pack.join("managed-out"),
            "managed-out",
            "Skip managed",
            "# Managed",
        );
        fs::write(pack.join("managed-out/.skillscene-managed.json"), "{}").unwrap();

        // Pre-install synced-skill (exact same) and updated-skill (older v1)
        add_skill(
            &paths,
            &mut db,
            AddSkillOptions {
                source: "~/skill-pack/skills/synced-skill".to_string(),
                user_home: Some(fake_home.clone()),
                ..Default::default()
            },
        )
        .unwrap();
        let old_upd_src = tmp.path().join("old-updated");
        write_sample_skill(&old_upd_src, "updated-skill", "Old v1", "# Updated v1");
        add_skill(
            &paths,
            &mut db,
            AddSkillOptions {
                source: old_upd_src.to_string_lossy().into_owned(),
                ..Default::default()
            },
        )
        .unwrap();

        // 1. Single-skill add on parent folder gives clear --batch hint
        let hint_err = add_skill(
            &paths,
            &mut db,
            AddSkillOptions {
                source: "~/skill-pack".to_string(),
                user_home: Some(fake_home.clone()),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert_eq!(hint_err.code(), ErrorCode::E_INVALID_CONFIG);
        assert!(hint_err.hint().unwrap_or("").contains("--batch"));

        // 2. inspect_source with ~/ expansion finds exactly 3 skills (pruned nested & ignored dirs)
        let report = inspect_source(&paths, &fake_home, &db, "~/skill-pack", None, None).unwrap();
        assert_eq!(report.source_kind, "local");
        assert!(!report.is_single_skill);
        assert_eq!(report.total_found, 3);
        assert_eq!(report.already_synced_count, 1);
        assert_eq!(report.actionable_count, 2);

        let by_id: BTreeMap<&str, &InspectedSkill> = report
            .skills
            .iter()
            .map(|s| (s.suggested_id.as_str(), s))
            .collect();
        assert!(!by_id["new-skill"].already_in_store);
        assert!(by_id["synced-skill"].already_in_store && by_id["synced-skill"].store_sha256_matches);
        assert!(
            by_id["updated-skill"].already_in_store && !by_id["updated-skill"].store_sha256_matches
        );

        // 3. Path traversal in subpaths must be rejected atomically with E_CAPABILITY_VIOLATION
        let trav_err = add_skills_batch(
            &paths,
            &fake_home,
            &mut db,
            BatchAddOptions {
                source: "~/skill-pack".to_string(),
                subpaths: vec!["../outside".to_string()],
                overwrite: true,
                skip_existing: true,
                ..Default::default()
            },
        )
        .unwrap_err();
        assert_eq!(trav_err.code(), ErrorCode::E_CAPABILITY_VIOLATION);

        // Escaping symlink subpath is also rejected
        let outside = tmp.path().join("outside-skill");
        write_sample_skill(&outside, "outside-skill", "Outside", "# Outside");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, pack.join("escape-link")).unwrap();
            let esc_err = add_skills_batch(
                &paths,
                &fake_home,
                &mut db,
                BatchAddOptions {
                    source: "~/skill-pack".to_string(),
                    subpaths: vec!["escape-link".to_string()],
                    overwrite: true,
                    skip_existing: true,
                    ..Default::default()
                },
            )
            .unwrap_err();
            assert_eq!(esc_err.code(), ErrorCode::E_CAPABILITY_VIOLATION);
        }

        // 4. Batch add auto-discovers all 3: adds new-skill, overwrites updated-skill, skips synced-skill
        let batch = add_skills_batch(
            &paths,
            &fake_home,
            &mut db,
            BatchAddOptions {
                source: "~/skill-pack".to_string(),
                subpaths: vec![],
                overwrite: true,
                skip_existing: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(batch.source_kind, "local");
        assert_eq!(batch.added.len(), 2);
        assert_eq!(batch.skipped.len(), 1);
        assert_eq!(batch.skipped[0].suggested_id, "synced-skill");
        assert_eq!(batch.skipped[0].reason, "already_in_store");
        assert!(batch.failed.is_empty());

        // Re-inspect now shows all 3 synced, 0 actionable
        let after = inspect_source(&paths, &fake_home, &db, "~/skill-pack", None, None).unwrap();
        assert_eq!(after.total_found, 3);
        assert_eq!(after.already_synced_count, 3);
        assert_eq!(after.actionable_count, 0);
    }

    #[test]
    fn inspect_and_batch_add_multi_skill_git_repo_in_single_clone() {
        let tmp = TempDir::new().unwrap();
        let fake_home = tmp.path().join("home");
        let ss_home = tmp.path().join("ss-home");
        let paths = SkillScenePaths::from_home(&ss_home);
        let mut db = StateDb::open(&paths.state_db()).unwrap();

        let repo = tmp.path().join("multi-skill-repo");
        write_sample_skill(&repo.join("skills/alpha"), "alpha", "Alpha rules", "# Alpha");
        write_sample_skill(&repo.join("skills/beta"), "beta", "Beta rules", "# Beta");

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
        run_git(&["commit", "-m", "initial multi-skill repo"]);

        let git_url = format!("file://{}", repo.display());
        let inspected = inspect_source(&paths, &fake_home, &db, &git_url, None, None).unwrap();
        assert_eq!(inspected.source_kind, "git");
        assert!(!inspected.is_single_skill);
        assert_eq!(inspected.total_found, 2);
        assert_eq!(inspected.actionable_count, 2);

        let batch = add_skills_batch(
            &paths,
            &fake_home,
            &mut db,
            BatchAddOptions {
                source: git_url.clone(),
                subpaths: vec!["skills/alpha".to_string(), "skills/beta".to_string()],
                overwrite: false,
                skip_existing: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(batch.source_kind, "git");
        assert_eq!(batch.added.len(), 2);
        assert!(batch.skipped.is_empty());
        assert!(batch.failed.is_empty());

        // Each installed skill keeps its exact `#subpath` source_uri so `lib update` works later
        let alpha_rec = db.get_skill("alpha").unwrap().unwrap();
        assert_eq!(alpha_rec.source_type, "git");
        assert_eq!(alpha_rec.source_uri, format!("{git_url}#skills/alpha"));
        assert!(alpha_rec.resolved_commit.is_some());
    }
}
