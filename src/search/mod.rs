use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

use rusqlite::params;
use serde::{Deserialize, Serialize};

use crate::error::{AppError, Result};
use crate::schema::{
    find_skill_md_file, parse_skill_md_lenient, scan_skill_dir_lenient, validate_skill_id,
    GlobalConfig, RiskLevel, SkillCapability, TierRestriction,
};
use crate::store::db::StateDb;
use crate::store::hash::hash_directory;
use crate::store::paths::SkillScenePaths;

/// Compact search hit returned by `skillscene find` (sized to keep Top-5 well under 600 tokens).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FindHit {
    pub id: String,
    pub name: String,
    pub summary: String,
    pub score: f64,
    pub match_source: String,
    pub capabilities: Vec<SkillCapability>,
    pub risk_level: RiskLevel,
    pub tier_restriction: TierRestriction,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scenes: Vec<String>,
}

/// Summary of an incremental FTS5 index synchronization pass.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexSyncStats {
    pub indexed: usize,
    pub unchanged: usize,
    pub removed: usize,
}

/// Structured Tier 2 main skill load payload with explicit absolute `SKILL_ROOT` and resource inventory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoadedSkill {
    pub id: String,
    pub name: String,
    pub skill_root: PathBuf,
    pub description: String,
    pub instructions: String,
    pub body: String,
    pub resources: Vec<String>,
    pub capabilities: Vec<SkillCapability>,
    pub risk_level: RiskLevel,
    pub tier_restriction: TierRestriction,
}

/// Structured Tier 2 single-resource load payload (safely verified via `canonicalize`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoadedResource {
    pub id: String,
    pub skill_root: PathBuf,
    pub resource_path: String,
    pub canonical_path: PathBuf,
    pub content: String,
    pub size_bytes: usize,
}

/// Result union returned by `load`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LoadSkillResult {
    Skill(LoadedSkill),
    Resource(LoadedResource),
}

/// Splits camelCase, PascalCase, digits, hyphens, underscores, slashes, and punctuation into
/// normalized lowercase search tokens for FTS5 indexing & querying.
pub fn preprocess_search_tokens(input: &str) -> String {
    let mut tokens: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    let mut push_tok = |tok: String| {
        if !tok.is_empty() && seen.insert(tok.clone()) {
            tokens.push(tok);
        }
    };

    for raw_piece in input.split(|c: char| !c.is_alphanumeric()) {
        if raw_piece.is_empty() {
            continue;
        }
        let lower_whole = raw_piece.to_lowercase();
        push_tok(lower_whole);

        // Split camelCase / PascalCase / alpha-digit transitions
        let chars: Vec<char> = raw_piece.chars().collect();
        let mut current = String::new();
        for (i, &ch) in chars.iter().enumerate() {
            let split_here = if i == 0 {
                false
            } else {
                let prev = chars[i - 1];
                let next = chars.get(i + 1).copied();
                (prev.is_lowercase() && ch.is_uppercase())
                    || (prev.is_uppercase()
                        && ch.is_uppercase()
                        && next.is_some_and(|n| n.is_lowercase()))
                    || (prev.is_ascii_alphabetic() && ch.is_ascii_digit())
                    || (prev.is_ascii_digit() && ch.is_ascii_alphabetic())
            };
            if split_here && !current.is_empty() {
                push_tok(current.to_lowercase());
                current.clear();
            }
            current.push(ch);
        }
        if !current.is_empty() {
            push_tok(current.to_lowercase());
        }
    }

    tokens.join(" ")
}

fn contains_cjk(text: &str) -> bool {
    text.chars().any(|c| {
        matches!(
            c as u32,
            0x4E00..=0x9FFF
                | 0x3400..=0x4DBF
                | 0x3040..=0x30FF
                | 0xAC00..=0xD7AF
                | 0xF900..=0xFAFF
        )
    })
}

fn extract_fts_terms(raw_query: &str) -> Vec<String> {
    let preprocessed = preprocess_search_tokens(raw_query);
    let mut terms = Vec::new();
    let mut seen = HashSet::new();
    for tok in preprocessed.split_whitespace() {
        let clean: String = tok.chars().filter(|c| c.is_alphanumeric()).collect();
        if !clean.is_empty() && seen.insert(clean.clone()) {
            terms.push(clean);
        }
    }
    terms
}

fn build_fts_query(terms: &[String], use_or: bool) -> Option<String> {
    if terms.is_empty() {
        return None;
    }
    let joiner = if use_or { " OR " } else { " AND " };
    let parts: Vec<String> = terms
        .iter()
        .map(|t| format!("\"{}\"*", t.replace('"', "")))
        .collect();
    Some(parts.join(joiner))
}

fn escape_like_pattern(term: &str) -> String {
    let mut out = String::with_capacity(term.len() + 2);
    out.push('%');
    for ch in term.chars() {
        match ch {
            '%' | '_' | '\\' => {
                out.push('\\');
                out.push(ch);
            }
            _ => out.push(ch),
        }
    }
    out.push('%');
    out
}

fn truncate_summary(text: &str, max_chars: usize) -> String {
    let compact: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if compact.chars().count() <= max_chars {
        compact
    } else {
        let mut s: String = compact.chars().take(max_chars.saturating_sub(1)).collect();
        s.push('…');
        s
    }
}

/// Incrementally indexes a single skill into `skills` + `skills_fts`, skipping work if its
/// directory hash is unchanged and already present in `skills_fts`.
pub fn index_skill(db: &StateDb, skill_id: &str, skill_dir: &Path) -> Result<bool> {
    validate_skill_id(skill_id)?;
    if !skill_dir.is_dir() {
        return Err(AppError::not_found(format!(
            "Skill directory not found: {}",
            skill_dir.display()
        )));
    }

    let current_hash = hash_directory(skill_dir)?;
    let existing = db.get_skill(skill_id)?;
    if let Some(ref rec) = existing {
        if rec.content_sha256 == current_hash && db.has_skill_fts(skill_id)? {
            return Ok(false);
        }
    }

    let (analysis, _) = scan_skill_dir_lenient(skill_dir)?;
    let body_text = find_skill_md_file(skill_dir)
        .and_then(|p| fs::read_to_string(p).ok())
        .map(|raw| parse_skill_md_lenient(&raw).0.body)
        .unwrap_or_default();

    let now = chrono::Utc::now().to_rfc3339();
    let body_preview: String = body_text.trim().chars().take(512).collect();
    let record = crate::store::db::SkillRecord {
        id: skill_id.to_string(),
        name: analysis.name.clone(),
        description: analysis.description.clone(),
        source_type: existing
            .as_ref()
            .map(|r| r.source_type.clone())
            .unwrap_or_else(|| "local".to_string()),
        source_uri: existing
            .as_ref()
            .map(|r| r.source_uri.clone())
            .unwrap_or_else(|| skill_dir.to_string_lossy().into_owned()),
        resolved_commit: existing.as_ref().and_then(|r| r.resolved_commit.clone()),
        content_sha256: current_hash,
        capabilities: analysis.capabilities,
        risk_level: analysis.risk_level,
        tier_restriction: analysis.tier_restriction,
        body_bytes: analysis.body_bytes,
        body_preview,
        resource_files: analysis.resource_files,
        installed_at: existing
            .as_ref()
            .map(|r| r.installed_at.clone())
            .unwrap_or_else(|| now.clone()),
        updated_at: now,
        note: existing.as_ref().and_then(|r| r.note.clone()),
        note_updated_at: existing.as_ref().and_then(|r| r.note_updated_at.clone()),
    };
    db.upsert_skill(&record)?;

    let token_source = format!(
        "{} {} {} {}",
        skill_id, record.name, record.description, body_text
    );
    let tokens = preprocess_search_tokens(&token_source);

    db.upsert_skill_fts(
        skill_id,
        &record.name,
        &record.description,
        &body_text,
        &tokens,
    )?;

    Ok(true)
}

/// Incrementally reconciles the FTS5 index with all skills stored in `<home>/store/`.
pub fn sync_index(paths: &SkillScenePaths, db: &StateDb) -> Result<IndexSyncStats> {
    let mut stats = IndexSyncStats::default();
    let store_dir = paths.store_dir();
    let mut present_ids = BTreeSet::new();

    if store_dir.is_dir() {
        for entry in fs::read_dir(&store_dir)? {
            let entry = entry?;
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || !path.is_dir() || find_skill_md_file(&path).is_none() {
                continue;
            }
            if validate_skill_id(&name).is_err() {
                continue;
            }
            present_ids.insert(name.clone());
            if index_skill(db, &name, &path)? {
                stats.indexed += 1;
            } else {
                stats.unchanged += 1;
            }
        }
    }

    // Remove stale FTS entries whose directories were deleted
    let mut stmt = db.conn().prepare("SELECT skill_id FROM skills_fts")?;
    let fts_ids: Vec<String> = stmt
        .query_map([], |row| row.get(0))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    for fts_id in fts_ids {
        if !present_ids.contains(&fts_id) {
            db.delete_skill_fts(&fts_id)?;
            stats.removed += 1;
        }
    }

    Ok(stats)
}

/// Searches the central skill library using SQLite FTS5/BM25 (with camelCase/hyphen token
/// preprocessing) plus automatic CJK / substring `LIKE` fallback.
pub fn find(
    db: &StateDb,
    config: Option<&GlobalConfig>,
    query: &str,
    scene_filter: Option<&str>,
    limit: usize,
) -> Result<Vec<FindHit>> {
    let limit = limit.clamp(1, 50);

    // Build reverse map skill_id -> scenes and optional allowed skill ID filter
    let mut skill_to_scenes: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut excluded_ids: HashSet<String> = HashSet::new();
    let mut allowed_ids: Option<HashSet<String>> = None;

    if let Some(cfg) = config {
        for (scene_id, scene) in &cfg.scenes {
            for skill in &scene.skills {
                skill_to_scenes
                    .entry(skill.id.clone())
                    .or_default()
                    .push(scene_id.clone());
            }
        }
        if scene_filter.is_none() {
            excluded_ids.extend(cfg.tier2.exclude_from_search.iter().cloned());
        }
    }

    if let Some(scene_id) = scene_filter {
        let cfg = config.ok_or_else(|| {
            AppError::not_found(format!(
                "Scene '{}' cannot be filtered without a loaded GlobalConfig",
                scene_id
            ))
        })?;
        let scene = cfg
            .scenes
            .get(scene_id)
            .ok_or_else(|| AppError::not_found(format!("Scene '{}' not found", scene_id)))?;
        let set: HashSet<String> = scene.skills.iter().map(|s| s.id.clone()).collect();
        allowed_ids = Some(set);
    }

    let is_permitted = |id: &str| -> bool {
        if let Some(ref allowed) = allowed_ids {
            allowed.contains(id)
        } else {
            !excluded_ids.contains(id)
        }
    };

    let all_skills = db.list_skills()?;
    let skill_map: BTreeMap<String, _> = all_skills
        .into_iter()
        .map(|s| (s.id.clone(), s))
        .collect();

    let trimmed = query.trim();
    if trimmed.is_empty() {
        let mut hits = Vec::new();
        for (id, rec) in &skill_map {
            if !is_permitted(id) {
                continue;
            }
            hits.push(FindHit {
                id: rec.id.clone(),
                name: rec.name.clone(),
                summary: truncate_summary(&rec.description, 200),
                score: 0.0,
                match_source: "browse".to_string(),
                capabilities: rec.capabilities.clone(),
                risk_level: rec.risk_level,
                tier_restriction: rec.tier_restriction,
                scenes: skill_to_scenes.get(id).cloned().unwrap_or_default(),
            });
            if hits.len() >= limit {
                break;
            }
        }
        return Ok(hits);
    }

    let mut hits: Vec<FindHit> = Vec::new();
    let mut seen_ids: HashSet<String> = HashSet::new();

    // 1. Primary FTS5 BM25 pass (AND first, then OR fallback if under limit)
    let fts_terms = extract_fts_terms(trimmed);
    let run_fts = |fts_expr: &str,
                   hits: &mut Vec<FindHit>,
                   seen_ids: &mut HashSet<String>|
     -> Result<()> {
        let mut stmt = db.conn().prepare(
            "SELECT skill_id, bm25(skills_fts, 0.0, 10.0, 5.0, 1.0, 6.0) AS rank
             FROM skills_fts
             WHERE skills_fts MATCH ?1
             ORDER BY rank ASC
             LIMIT ?2",
        )?;
        let fetch_limit = (limit * 4).max(20) as i64;
        let rows = stmt.query_map(params![fts_expr, fetch_limit], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, f64>(1)?))
        })?;
        for row in rows {
            let (skill_id, raw_rank) = row?;
            if hits.len() >= limit {
                break;
            }
            if !is_permitted(&skill_id) || !seen_ids.insert(skill_id.clone()) {
                continue;
            }
            if let Some(rec) = skill_map.get(&skill_id) {
                let score = (-raw_rank).max(0.0);
                hits.push(FindHit {
                    id: rec.id.clone(),
                    name: rec.name.clone(),
                    summary: truncate_summary(&rec.description, 200),
                    score,
                    match_source: "fts5".to_string(),
                    capabilities: rec.capabilities.clone(),
                    risk_level: rec.risk_level,
                    tier_restriction: rec.tier_restriction,
                    scenes: skill_to_scenes.get(&skill_id).cloned().unwrap_or_default(),
                });
            }
        }
        Ok(())
    };

    if let Some(and_expr) = build_fts_query(&fts_terms, false) {
        let _ = run_fts(&and_expr, &mut hits, &mut seen_ids);
    }
    if hits.len() < limit && fts_terms.len() > 1 {
        if let Some(or_expr) = build_fts_query(&fts_terms, true) {
            let _ = run_fts(&or_expr, &mut hits, &mut seen_ids);
        }
    }

    // 2. Chinese / CJK or substring LIKE fallback when FTS5 cannot segment or returns fewer than `limit`
    if hits.len() < limit && (contains_cjk(trimmed) || hits.is_empty()) {
        let like_terms: Vec<String> = trimmed
            .split_whitespace()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();

        // Try matching the full query first, then individual whitespace segments
        let mut patterns = vec![escape_like_pattern(trimmed)];
        if like_terms.len() > 1 {
            for t in &like_terms {
                patterns.push(escape_like_pattern(t));
            }
        }

        let mut stmt = db.conn().prepare(
            "SELECT id FROM skills
             WHERE id LIKE ?1 ESCAPE '\\'
                OR name LIKE ?1 ESCAPE '\\'
                OR description LIKE ?1 ESCAPE '\\'
                OR body_preview LIKE ?1 ESCAPE '\\'
             ORDER BY id ASC",
        )?;

        for (idx, pat) in patterns.iter().enumerate() {
            if hits.len() >= limit {
                break;
            }
            let rows = stmt.query_map(params![pat], |row| row.get::<_, String>(0))?;
            for row in rows {
                let skill_id = row?;
                if hits.len() >= limit {
                    break;
                }
                if !is_permitted(&skill_id) || !seen_ids.insert(skill_id.clone()) {
                    continue;
                }
                if let Some(rec) = skill_map.get(&skill_id) {
                    let bonus = if idx == 0 { 1.0 } else { 0.5 };
                    hits.push(FindHit {
                        id: rec.id.clone(),
                        name: rec.name.clone(),
                        summary: truncate_summary(&rec.description, 200),
                        score: bonus,
                        match_source: "like".to_string(),
                        capabilities: rec.capabilities.clone(),
                        risk_level: rec.risk_level,
                        tier_restriction: rec.tier_restriction,
                        scenes: skill_to_scenes.get(&skill_id).cloned().unwrap_or_default(),
                    });
                }
            }
        }
    }

    Ok(hits)
}

/// Validates and resolves `resource_rel_path` strictly inside `canonical_skill_root`,
/// rejecting `..`, absolute paths, and escaping/broken symlinks.
fn resolve_safe_resource_path(
    canonical_skill_root: &Path,
    resource_rel_path: &str,
) -> Result<(String, PathBuf)> {
    let trimmed = resource_rel_path.trim();
    if trimmed.is_empty() {
        return Err(AppError::invalid_config(
            "Resource path must not be empty",
        ));
    }

    let rel = Path::new(trimmed);
    if rel.is_absolute() {
        return Err(AppError::capability_violation(
            format!("Resource path '{}' must be relative to SKILL_ROOT", trimmed),
            "Pass a relative path listed in the skill's resources list.",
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
                        "Resource path '{}' attempts directory traversal outside SKILL_ROOT",
                        trimmed
                    ),
                    "Only relative paths inside SKILL_ROOT are permitted.",
                ));
            }
        }
    }

    if normalized_parts.is_empty() {
        return Err(AppError::invalid_config(
            "Resource path must reference a file inside SKILL_ROOT",
        ));
    }

    let normalized_rel = normalized_parts.join("/");
    let candidate = canonical_skill_root.join(&normalized_rel);

    // Inspect symlink_metadata before canonicalize so dangling external symlinks are flagged as boundary violations
    let meta = match fs::symlink_metadata(&candidate) {
        Ok(m) => m,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(AppError::not_found(format!(
                "Resource '{}' not found inside skill root",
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
                    "Resource '{}' is a broken or unresolvable symlink ({})",
                    normalized_rel, err
                ),
                "Escaping and dangling symlinks are blocked from Tier 2 resource loading.",
            ));
        }
        Err(err) => return Err(err.into()),
    };

    if !canonical_target.starts_with(canonical_skill_root) {
        return Err(AppError::capability_violation(
            format!(
                "Resource '{}' resolves outside SKILL_ROOT boundary",
                normalized_rel
            ),
            "Symlinks pointing outside the skill directory are strictly blocked.",
        ));
    }

    if !canonical_target.is_file() {
        return Err(AppError::invalid_config(format!(
            "Resource '{}' is not a regular file",
            normalized_rel
        )));
    }

    Ok((normalized_rel, canonical_target))
}

/// Loads a skill's structured instructions (with absolute `SKILL_ROOT` + resource inventory)
/// or reads a single verified resource file via `--resource`, recording telemetry in `tier2_loads`.
pub fn load(
    paths: &SkillScenePaths,
    db: &StateDb,
    skill_id: &str,
    resource_rel_path: Option<&str>,
    project_root: Option<&Path>,
) -> Result<LoadSkillResult> {
    validate_skill_id(skill_id)?;
    let skill_dir = paths.skill_dir(skill_id);
    if !skill_dir.is_dir() {
        return Err(AppError::not_found(format!(
            "Skill '{}' not found in central store",
            skill_id
        )));
    }

    let canonical_root = skill_dir.canonicalize()?;
    let project_root_str = project_root.map(|p| p.to_string_lossy().into_owned());

    if let Some(rel_path) = resource_rel_path {
        let (normalized_rel, canonical_target) =
            resolve_safe_resource_path(&canonical_root, rel_path)?;
        let bytes = fs::read(&canonical_target)?;
        let size_bytes = bytes.len();
        let content = String::from_utf8(bytes).map_err(|_| {
            AppError::invalid_config(format!(
                "Resource '{}' ({} bytes) is binary and cannot be returned as UTF-8 text",
                normalized_rel, size_bytes
            ))
        })?;

        db.record_tier2_load(skill_id, Some(&normalized_rel), project_root_str.as_deref())?;

        return Ok(LoadSkillResult::Resource(LoadedResource {
            id: skill_id.to_string(),
            skill_root: canonical_root,
            resource_path: normalized_rel,
            canonical_path: canonical_target,
            content,
            size_bytes,
        }));
    }

    let skill_md_path = find_skill_md_file(&canonical_root).ok_or_else(|| {
        AppError::not_found(format!(
            "SKILL.md missing inside skill '{}'",
            skill_id
        ))
    })?;
    let raw = fs::read_to_string(&skill_md_path)?;
    let (parsed, _) = parse_skill_md_lenient(&raw);
    let (analysis, _) = scan_skill_dir_lenient(&canonical_root)?;

    let resources_list = if analysis.resource_files.is_empty() {
        "(none)".to_string()
    } else {
        analysis.resource_files.join(", ")
    };

    let instructions = format!(
        "<!-- skillscene:tier2-load -->\nSKILL_ID: {}\nSKILL_ROOT: {}\nRESOURCES: {}\nNOTE: Resolve all relative paths against SKILL_ROOT, or read individual files via `skillscene load {} --resource <rel-path>`.\n\n{}",
        skill_id,
        canonical_root.display(),
        resources_list,
        skill_id,
        parsed.body.trim_start()
    );

    db.record_tier2_load(skill_id, None, project_root_str.as_deref())?;

    Ok(LoadSkillResult::Skill(LoadedSkill {
        id: skill_id.to_string(),
        name: analysis.name,
        skill_root: canonical_root,
        description: analysis.description,
        instructions,
        body: parsed.body,
        resources: analysis.resource_files,
        capabilities: analysis.capabilities,
        risk_level: analysis.risk_level,
        tier_restriction: analysis.tier_restriction,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorCode;
    use crate::schema::{SceneConfig, SceneSkillEntry, SceneTrigger, TriggerMode};
    use crate::store::library::{add_skill, AddSkillOptions};
    use tempfile::TempDir;

    fn install_fixture(
        paths: &SkillScenePaths,
        db: &mut StateDb,
        src_root: &Path,
        id: &str,
        desc: &str,
        body: &str,
        extra_files: &[(&str, &str)],
    ) {
        let dir = src_root.join(id);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("SKILL.md"),
            format!("---\nname: {id}\ndescription: {desc}\n---\n{body}\n"),
        )
        .unwrap();
        for (rel, content) in extra_files {
            let p = dir.join(rel);
            if let Some(parent) = p.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(p, content).unwrap();
        }
        add_skill(
            paths,
            db,
            AddSkillOptions {
                source: dir.to_string_lossy().into_owned(),
                skill_id: Some(id.to_string()),
                ..Default::default()
            },
        )
        .unwrap();
    }

    #[test]
    fn preprocess_splits_camel_case_and_hyphens() {
        let tokens = preprocess_search_tokens("NextJsAppRouter react-best-practices HTMLParser");
        assert!(tokens.contains("next"));
        assert!(tokens.contains("js"));
        assert!(tokens.contains("app"));
        assert!(tokens.contains("router"));
        assert!(tokens.contains("react"));
        assert!(tokens.contains("best"));
        assert!(tokens.contains("practices"));
        assert!(tokens.contains("html"));
        assert!(tokens.contains("parser"));
    }

    #[test]
    fn find_supports_fts5_camel_hyphen_scene_filter_and_chinese_like_fallback() {
        let tmp = TempDir::new().unwrap();
        let paths = SkillScenePaths::from_home(tmp.path().join("ss-home"));
        let mut db = StateDb::open(&paths.state_db()).unwrap();
        let src_root = tmp.path().join("src-skills");

        install_fixture(
            &paths,
            &mut db,
            &src_root,
            "nextjs-app-router",
            "NextJsAppRouter layout, server components, and streaming patterns.",
            "Use AppRouter conventions for metadata.",
            &[],
        );
        install_fixture(
            &paths,
            &mut db,
            &src_root,
            "cn-architecture-rfc",
            "撰写技术架构评审文档与分布式系统设计规范。",
            "包含容灾与可观测性检查清单。",
            &[],
        );

        let mut cfg = GlobalConfig::default();
        cfg.scenes.insert(
            "frontend-craft".to_string(),
            SceneConfig {
                enabled: true,
                force_subdir: None,
                trigger: SceneTrigger {
                    mode: TriggerMode::Explicit,
                    description: "Frontend craft".to_string(),
                    not_for: None,
                },
                skills: vec![SceneSkillEntry {
                    id: "nextjs-app-router".to_string(),
                    enabled: true,
                    force_subdir: false,
                    role: None,
                    use_when: None,
                    note: None,
                    mount: crate::schema::SceneMountMode::Auto,
                }],
            },
        );

        // CamelCase & hyphen query via FTS5
        let hits = find(&db, Some(&cfg), "app router", None, 5).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, "nextjs-app-router");
        assert_eq!(hits[0].match_source, "fts5");
        assert_eq!(hits[0].scenes, vec!["frontend-craft"]);

        // Scene filter restricts results strictly to the scene
        let filtered = find(&db, Some(&cfg), "架构评审", Some("frontend-craft"), 5).unwrap();
        assert!(filtered.is_empty());

        // Chinese LIKE fallback across full library
        let cn_hits = find(&db, Some(&cfg), "架构评审", None, 5).unwrap();
        assert_eq!(cn_hits.len(), 1);
        assert_eq!(cn_hits[0].id, "cn-architecture-rfc");
        assert_eq!(cn_hits[0].match_source, "like");

        // Incremental sync reports unchanged when nothing changed
        let stats = sync_index(&paths, &db).unwrap();
        assert_eq!(stats.indexed, 0);
        assert_eq!(stats.unchanged, 2);

        // Modifying a skill on disk triggers incremental re-indexing of only that skill
        fs::write(
            paths.skill_dir("nextjs-app-router").join("SKILL.md"),
            "---\nname: nextjs-app-router\ndescription: Updated streaming server actions.\n---\nBody\n",
        )
        .unwrap();
        let stats2 = sync_index(&paths, &db).unwrap();
        assert_eq!(stats2.indexed, 1);
        assert_eq!(stats2.unchanged, 1);
        let updated_hits = find(&db, Some(&cfg), "streaming actions", None, 5).unwrap();
        assert_eq!(updated_hits.len(), 1);
        assert_eq!(updated_hits[0].id, "nextjs-app-router");
    }

    #[test]
    fn load_returns_skill_root_logs_telemetry_and_blocks_traversal_and_escaping_symlinks() {
        let tmp = TempDir::new().unwrap();
        let paths = SkillScenePaths::from_home(tmp.path().join("ss-home"));
        let mut db = StateDb::open(&paths.state_db()).unwrap();
        let src_root = tmp.path().join("src-skills");

        install_fixture(
            &paths,
            &mut db,
            &src_root,
            "a11y-audit",
            "Accessibility checklist",
            "# Audit Steps\nCheck focus trap.",
            &[("references/wcag.md", "WCAG 2.1 AA rules")],
        );

        // 1. Main load outputs SKILL_ROOT, resources, and logs tier2_loads
        let loaded = load(&paths, &db, "a11y-audit", None, None).unwrap();
        let LoadSkillResult::Skill(skill) = loaded else {
            panic!("expected Skill variant");
        };
        assert!(skill.skill_root.is_absolute());
        assert!(skill.instructions.contains("SKILL_ROOT:"));
        assert_eq!(skill.resources, vec!["references/wcag.md"]);

        // 2. Valid resource load succeeds and logs resource telemetry
        let res = load(&paths, &db, "a11y-audit", Some("references/wcag.md"), None).unwrap();
        let LoadSkillResult::Resource(r) = res else {
            panic!("expected Resource variant");
        };
        assert_eq!(r.content, "WCAG 2.1 AA rules");
        assert_eq!(r.resource_path, "references/wcag.md");

        let stats = db.tier2_load_stats(None).unwrap();
        assert_eq!(stats.len(), 1);
        assert_eq!(stats[0].load_count, 1);
        assert_eq!(stats[0].resource_load_count, 1);

        // 3. Path traversal `..` is strictly blocked
        let err = load(&paths, &db, "a11y-audit", Some("../state.db"), None).unwrap_err();
        assert_eq!(err.code(), ErrorCode::E_CAPABILITY_VIOLATION);

        // 4. Escaping symlink placed inside store is strictly blocked via canonicalize
        let outside = tmp.path().join("secret.txt");
        fs::write(&outside, "SECRET").unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(
                &outside,
                paths.skill_dir("a11y-audit").join("references/leak.txt"),
            )
            .unwrap();
            let err = load(
                &paths,
                &db,
                "a11y-audit",
                Some("references/leak.txt"),
                None,
            )
            .unwrap_err();
            assert_eq!(err.code(), ErrorCode::E_CAPABILITY_VIOLATION);
        }
    }
}
