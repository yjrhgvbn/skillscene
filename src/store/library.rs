use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use chrono::Utc;
use serde::{Deserialize, Serialize};
use walkdir::WalkDir;

use crate::error::{AppError, Result};
use crate::schema::{
    find_skill_md_file, parse_skill_md_lenient, scan_skill_dir, scan_skill_dir_lenient,
    validate_skill_id, RiskLevel, SkillAnalysis, SkillCapability, TierRestriction,
};
use crate::search::preprocess_search_tokens;
use crate::store::db::{SkillRecord, StateDb};
use crate::store::hash::{hash_directory, list_relative_files, to_posix_rel_path, DEFAULT_HASH_EXCLUDES};
use crate::store::paths::{SkillScenePaths, ToolRoot};

static STAGING_COUNTER: AtomicU64 = AtomicU64::new(0);

/// RAII temporary directory inside `<home>/store/` that cleans itself up on drop.
struct StagingDir {
    path: PathBuf,
    keep: bool,
}

impl StagingDir {
    fn create_in(parent: &Path, prefix: &str) -> Result<Self> {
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

    fn path(&self) -> &Path {
        &self.path
    }

    fn disarm(&mut self) {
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

/// Result returned by `lib scan`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanReport {
    pub scanned_roots: Vec<PathBuf>,
    pub discovered: Vec<ScannedSkill>,
    pub skipped_managed: Vec<String>,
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

/// Result returned by `lib trust`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustSkillResult {
    pub skill_id: String,
    pub trusted_sha256: String,
    pub trusted_at: String,
    pub previous_risk_level: RiskLevel,
    pub effective_risk_level: RiskLevel,
}

/// Result returned by `lib untrust`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UntrustSkillResult {
    pub skill_id: String,
    pub was_trusted: bool,
    pub effective_risk_level: RiskLevel,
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

fn sanitize_suggested_id(raw: &str) -> String {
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

fn collect_candidate_skill_dirs_recursive(
    root_tool: &str,
    dir: &Path,
    depth: usize,
    max_depth: usize,
    out: &mut Vec<(String, PathBuf)>,
    skipped_managed: &mut Vec<String>,
    warnings: &mut Vec<String>,
) {
    if depth > max_depth {
        return;
    }
    let entries = match fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(err) => {
            warnings.push(format!(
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
                warnings.push(format!("Directory entry read error: {err}"));
                continue;
            }
        };
        let entry_path = entry.path();
        let file_name = entry.file_name().to_string_lossy().into_owned();
        if file_name.starts_with('.') {
            continue;
        }
        let is_dir = fs::metadata(&entry_path)
            .map(|m| m.is_dir())
            .unwrap_or(false);
        if !is_dir {
            continue;
        }
        if entry_path.join(".skillscene-managed.json").is_file() {
            skipped_managed.push(format!("{root_tool}:{file_name}"));
            continue;
        }
        if find_skill_md_file(&entry_path).is_some() {
            out.push((file_name, entry_path));
            continue;
        }
        if depth < max_depth {
            collect_candidate_skill_dirs_recursive(
                root_tool,
                &entry_path,
                depth + 1,
                max_depth,
                out,
                skipped_managed,
                warnings,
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
            collect_candidate_skill_dirs_recursive(
                &root.tool,
                &root.path,
                1,
                4,
                &mut candidate_dirs,
                &mut skipped_managed,
                &mut warnings,
            );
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

                let is_dir = fs::metadata(&entry_path)
                    .map(|m| m.is_dir())
                    .unwrap_or(false);
                if !is_dir {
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

    Ok(ScanReport {
        scanned_roots,
        discovered,
        skipped_managed,
        warnings,
    })
}

fn determine_skill_id(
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

fn swap_dir_atomically(staging: &mut StagingDir, target: &Path) -> Result<()> {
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

fn build_body_preview(body: &str, max_chars: usize) -> String {
    let trimmed = body.trim();
    if trimmed.chars().count() <= max_chars {
        trimmed.to_string()
    } else {
        trimmed.chars().take(max_chars).collect()
    }
}

fn index_installed_skill(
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

struct LocalInstallSpec<'a> {
    source_dir: &'a Path,
    custom_id: Option<&'a str>,
    source_type: &'a str,
    source_uri: &'a str,
    resolved_commit: Option<String>,
    overwrite: bool,
}

fn install_from_local_dir(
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

    // Supply-chain guard: if overwriting with a different content hash, invalidate stale trust
    if let Some(trust) = db.get_script_trust(&skill_id)? {
        if trust.trusted_sha256 != content_sha256 {
            let _ = db.remove_script_trust(&skill_id)?;
        }
    }

    let body_preview = find_skill_md_file(&target_dir)
        .and_then(|p| fs::read_to_string(p).ok())
        .map(|raw| {
            let (parsed, _) = parse_skill_md_lenient(&raw);
            build_body_preview(&parsed.body, 512)
        })
        .unwrap_or_default();

    let is_trusted = db.is_skill_trusted(&skill_id, &content_sha256)?;
    let trusted_at = if is_trusted {
        db.get_script_trust(&skill_id)?.map(|t| t.trusted_at)
    } else {
        None
    };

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
        trusted: is_trusted,
        trusted_at,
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
fn split_git_source_and_subpath(source: &str, explicit_subpath: Option<&str>) -> Result<(String, Option<String>)> {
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

fn clone_git_source(
    url: &str,
    git_ref: Option<&str>,
    dest: &Path,
) -> Result<String> {
    let mut cmd = Command::new("git");
    cmd.arg("clone");
    if git_ref.is_none() {
        cmd.arg("--depth").arg("1");
    }
    cmd.arg(url).arg(dest);

    let output = cmd.output().map_err(|e| {
        AppError::io_msg(format!("Failed to execute git clone for '{}': {}", url, e))
    })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(AppError::io_msg(format!(
            "git clone '{}' failed: {}",
            url,
            stderr.trim()
        )));
    }

    if let Some(r) = git_ref {
        let co = Command::new("git")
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
        let commit = clone_git_source(&url, opts.git_ref.as_deref(), git_staging.path())?;

        let skill_src = match &subpath {
            Some(sp) => git_staging.path().join(sp),
            None => git_staging.path().to_path_buf(),
        };
        let canonical_uri = match &subpath {
            Some(sp) => format!("{url}#{sp}"),
            None => url,
        };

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
        let src_path = PathBuf::from(&opts.source);
        let canonical = src_path.canonicalize().map_err(|_| {
            AppError::not_found(format!(
                "Local skill source not found: {}",
                src_path.display()
            ))
        })?;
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

/// Marks a skill's current stored `content_sha256` as reviewed/trusted.
/// Effective `risk_level` upgrades from `ScriptsUnreviewed` to `ScriptsReviewed`
/// strictly while the content hash matches `trusted_sha256`.
pub fn trust_skill(db: &StateDb, skill_id: &str) -> Result<TrustSkillResult> {
    validate_skill_id(skill_id)?;
    let existing = db.get_skill(skill_id)?.ok_or_else(|| {
        AppError::not_found(format!("Skill '{}' not found in central library", skill_id))
    })?;
    let previous_risk_level = existing.risk_level;
    let trust = db.set_script_trust(skill_id, &existing.content_sha256)?;
    let refreshed = db.get_skill(skill_id)?.unwrap_or(existing);

    Ok(TrustSkillResult {
        skill_id: skill_id.to_string(),
        trusted_sha256: trust.trusted_sha256,
        trusted_at: trust.trusted_at,
        previous_risk_level,
        effective_risk_level: refreshed.risk_level,
    })
}

/// Re-hashes the skill directory on disk before pinning trust, preventing trusting stale DB hashes
/// if the store directory was modified externally.
pub fn trust_skill_verified(
    paths: &SkillScenePaths,
    db: &StateDb,
    skill_id: &str,
) -> Result<TrustSkillResult> {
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
    let live_sha256 = hash_directory(&skill_dir)?;
    if live_sha256 != existing.content_sha256 {
        return Err(AppError::target_conflict(
            format!(
                "Skill '{}' on-disk content hash ({}) differs from indexed hash ({})",
                skill_id, live_sha256, existing.content_sha256
            ),
            "Re-index or inspect local edits in the central store before trusting this skill.",
        ));
    }
    trust_skill(db, skill_id)
}

/// Revokes script trust for `skill_id`, immediately reverting `ScriptsReviewed` back to `ScriptsUnreviewed`.
pub fn untrust_skill(db: &StateDb, skill_id: &str) -> Result<UntrustSkillResult> {
    validate_skill_id(skill_id)?;
    let existing = db.get_skill(skill_id)?.ok_or_else(|| {
        AppError::not_found(format!("Skill '{}' not found in central library", skill_id))
    })?;
    let was_trusted = db.remove_script_trust(skill_id)?;
    let refreshed = db.get_skill(skill_id)?.unwrap_or(existing);

    Ok(UntrustSkillResult {
        skill_id: skill_id.to_string(),
        was_trusted,
        effective_risk_level: refreshed.risk_level,
    })
}

/// Returns `true` iff `skill_id` has an active trust record matching the exact `current_sha256`.
pub fn is_skill_trusted(db: &StateDb, skill_id: &str, current_sha256: &str) -> Result<bool> {
    validate_skill_id(skill_id)?;
    db.is_skill_trusted(skill_id, current_sha256)
}

/// Sets or clears a local SQLite-only note for `skill_id` without modifying `SKILL.md`,
/// `content_sha256`, or script trust state. Blank/whitespace-only input clears the note.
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

/// Removes a skill from both `<home>/store/<skill-id>` and `state.db` (+ FTS5 index & script trust).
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

    // Fetch upstream into temporary staging
    let mut fetched_staging = StagingDir::create_in(&paths.store_dir(), "update-staging")?;
    let mut _git_clone_guard: Option<StagingDir> = None;

    let (copy_report, new_commit) = if existing.source_type == "git" {
        let (url, subpath) = split_git_source_and_subpath(&existing.source_uri, None)?;
        let clone_dir = StagingDir::create_in(&paths.store_dir(), "update-git")?;
        let commit = clone_git_source(&url, None, clone_dir.path())?;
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

        // Supply-chain tamper guard: any content hash change automatically invalidates prior script trust
        if new_sha256 != existing.content_sha256 {
            let had_trust = db.remove_script_trust(skill_id)?;
            if had_trust || existing.trusted {
                warnings.push(format!(
                    "Content hash changed for '{}'; previous script trust was automatically revoked. Re-review and run `skillscene lib trust {}` to re-approve.",
                    skill_id, skill_id
                ));
            }
        }

        let body_preview = find_skill_md_file(&current_dir)
            .and_then(|p| fs::read_to_string(p).ok())
            .map(|raw| {
                let (parsed, _) = parse_skill_md_lenient(&raw);
                build_body_preview(&parsed.body, 512)
            })
            .unwrap_or_default();

        let still_trusted = db.is_skill_trusted(skill_id, &new_sha256)?;
        let trusted_at = if still_trusted {
            db.get_script_trust(skill_id)?.map(|t| t.trusted_at)
        } else {
            None
        };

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
            trusted: still_trusted,
            trusted_at,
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
    fn trust_and_untrust_upgrade_risk_and_invalidate_on_update_or_tamper() {
        let tmp = TempDir::new().unwrap();
        let ss_home = tmp.path().join("ss-home");
        let paths = SkillScenePaths::from_home(&ss_home);
        let mut db = StateDb::open(&paths.state_db()).unwrap();

        let src = tmp.path().join("scripted-skill");
        write_sample_skill(&src, "scripted-skill", "Has executable script", "# Run");
        fs::create_dir_all(src.join("scripts")).unwrap();
        fs::write(src.join("scripts/deploy.sh"), "#!/bin/sh\necho v1\n").unwrap();

        let added = add_skill(
            &paths,
            &mut db,
            AddSkillOptions {
                source: src.to_string_lossy().into_owned(),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(added.record.risk_level, RiskLevel::ScriptsUnreviewed);
        assert!(!added.record.trusted);

        // Trust upgrades risk_level -> ScriptsReviewed
        let trust_res = trust_skill_verified(&paths, &db, "scripted-skill").unwrap();
        assert_eq!(trust_res.previous_risk_level, RiskLevel::ScriptsUnreviewed);
        assert_eq!(trust_res.effective_risk_level, RiskLevel::ScriptsReviewed);
        assert!(is_skill_trusted(&db, "scripted-skill", &added.record.content_sha256).unwrap());

        let listed = list_skills(
            &db,
            &ListSkillsFilter {
                risk_level: Some(RiskLevel::ScriptsReviewed),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(listed.len(), 1);
        assert!(listed[0].trusted);

        // Explicit untrust reverts risk_level -> ScriptsUnreviewed
        let untrust_res = untrust_skill(&db, "scripted-skill").unwrap();
        assert!(untrust_res.was_trusted);
        assert_eq!(
            untrust_res.effective_risk_level,
            RiskLevel::ScriptsUnreviewed
        );
        assert!(!is_skill_trusted(&db, "scripted-skill", &added.record.content_sha256).unwrap());

        // Re-trust, then upstream script changes -> lib update automatically revokes trust!
        trust_skill(&db, "scripted-skill").unwrap();
        assert!(is_skill_trusted(&db, "scripted-skill", &added.record.content_sha256).unwrap());

        fs::write(src.join("scripts/deploy.sh"), "#!/bin/sh\necho v2-changed\n").unwrap();
        let upd = update_skill(&paths, &mut db, "scripted-skill", false).unwrap();
        assert!(upd.changed);
        assert!(upd
            .warnings
            .iter()
            .any(|w| w.contains("previous script trust was automatically revoked")));
        assert!(!is_skill_trusted(&db, "scripted-skill", &upd.new_sha256).unwrap());
        let after_update = db.get_skill("scripted-skill").unwrap().unwrap();
        assert!(!after_update.trusted);
        assert_eq!(after_update.risk_level, RiskLevel::ScriptsUnreviewed);

        // Re-trust v2, then tamper directly on disk -> live hash check & trust_skill_verified catch it!
        trust_skill(&db, "scripted-skill").unwrap();
        assert!(is_skill_trusted(&db, "scripted-skill", &upd.new_sha256).unwrap());

        fs::write(
            paths.skill_dir("scripted-skill").join("scripts/deploy.sh"),
            "#!/bin/sh\necho tampered\n",
        )
        .unwrap();
        let tampered_hash = hash_directory(&paths.skill_dir("scripted-skill")).unwrap();
        assert_ne!(tampered_hash, upd.new_sha256);
        assert!(!is_skill_trusted(&db, "scripted-skill", &tampered_hash).unwrap());
        let err = trust_skill_verified(&paths, &db, "scripted-skill").unwrap_err();
        assert_eq!(err.code(), ErrorCode::E_TARGET_CONFLICT);
    }

    #[test]
    fn skill_notes_do_not_mutate_disk_or_trust_and_survive_update_until_removed() {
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

        // Install a scripted skill and trust it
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
        trust_skill_verified(&paths, &db, "deploy-helper").unwrap();

        let skill_md_path = paths.skill_dir("deploy-helper").join("SKILL.md");
        let raw_before = fs::read_to_string(&skill_md_path).unwrap();
        let hash_before = hash_directory(&paths.skill_dir("deploy-helper")).unwrap();
        assert_eq!(hash_before, installed.record.content_sha256);

        // Set note: must not touch SKILL.md, hash, or script trust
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
        assert!(is_skill_trusted(&db, "deploy-helper", &hash_before).unwrap());

        let rec = db.get_skill("deploy-helper").unwrap().unwrap();
        assert!(rec.trusted);
        assert_eq!(rec.risk_level, RiskLevel::ScriptsReviewed);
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
}
