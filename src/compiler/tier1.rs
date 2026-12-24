use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use walkdir::WalkDir;

use crate::adapters::{DeployScope, ResolvedTargetDir};
use crate::compiler::planner::{
    PlannedScene, PlannedSceneMember, PlannedTier0Stub, ResolvedMountMode,
};
use crate::error::{AppError, Result};
use crate::schema::{
    find_skill_md_file, parse_skill_md_lenient, BudgetGuard, TriggerMode,
};
use crate::store::copy_skill_dir_safely;
use crate::store::hash::hash_directory_with_excludes;

pub const COMPILER_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const MANAGED_MANIFEST_FILE: &str = ".skillscene-managed.json";
/// Antigravity preloaded `SKILL.md` truncation boundary is 24,000 bytes (24 KB decimal).
pub const BYTES_PER_SCENE_BODY_KB: usize = 1000;

/// Deterministic `.skillscene-managed.json` written to the root of every compiled Tier 1 scene dir.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManagedManifest {
    pub compiler_version: String,
    pub tier: String,
    pub scene_id: String,
    pub compiled_hash: String,
    pub member_hashes: BTreeMap<String, String>,
}

/// Target-specific prefix strategy for rewriting whitelisted sub-skill resource paths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathRewriteTarget {
    /// Claude Code: `${CLAUDE_SKILL_DIR}/references/<sub-skill>/<rel>`
    ClaudeSkillDir,
    /// Non-Claude project scope: `<rel_skills_dir>/<artifact_name>/references/<sub-skill>/<rel>`
    ProjectRelative {
        rel_skills_dir: String,
        artifact_name: String,
    },
    /// Non-Claude global scope: `references/<sub-skill>/<rel>` (with absolute hint in header)
    GlobalRelative { abs_scene_dir: PathBuf },
}

impl PathRewriteTarget {
    pub fn from_resolved(
        scope: DeployScope,
        resolved: &ResolvedTargetDir,
        artifact_name: &str,
    ) -> Self {
        if resolved.primary_tool.is_claude_code()
            && resolved.owner_tools.len() == 1
            && resolved.owner_tools[0].is_claude_code()
        {
            Self::ClaudeSkillDir
        } else if scope == DeployScope::Project {
            let rel_skills_dir = resolved
                .rel_skills_dir
                .clone()
                .unwrap_or_else(|| ".agents/skills".to_string());
            Self::ProjectRelative {
                rel_skills_dir,
                artifact_name: artifact_name.to_string(),
            }
        } else {
            Self::GlobalRelative {
                abs_scene_dir: resolved.skills_dir.join(artifact_name),
            }
        }
    }

    pub fn sub_skill_prefix(&self, sub_skill_id: &str) -> String {
        match self {
            Self::ClaudeSkillDir => format!("${{CLAUDE_SKILL_DIR}}/references/{sub_skill_id}/"),
            Self::ProjectRelative {
                rel_skills_dir,
                artifact_name,
            } => format!("{rel_skills_dir}/{artifact_name}/references/{sub_skill_id}/"),
            Self::GlobalRelative { .. } => format!("references/{sub_skill_id}/"),
        }
    }

    pub fn guide_path(&self, sub_skill_id: &str) -> String {
        format!("{}guide.md", self.sub_skill_prefix(sub_skill_id))
    }

    /// Resolves the top-level native `SKILL.md` path for a Tier 0-Stub or Tier 0 Direct skill.
    pub fn native_skill_md_path(&self, skill_id: &str) -> String {
        match self {
            Self::ClaudeSkillDir => format!("${{CLAUDE_SKILL_DIR}}/../{skill_id}/SKILL.md"),
            Self::ProjectRelative { rel_skills_dir, .. } => {
                format!("{rel_skills_dir}/{skill_id}/SKILL.md")
            }
            Self::GlobalRelative { abs_scene_dir } => abs_scene_dir
                .parent()
                .map(|p| p.join(skill_id).join("SKILL.md").to_string_lossy().into_owned())
                .unwrap_or_else(|| format!("../{skill_id}/SKILL.md")),
        }
    }

    pub fn sub_skill_root_display(&self, sub_skill_id: &str) -> String {
        match self {
            Self::ClaudeSkillDir => format!("`${{CLAUDE_SKILL_DIR}}/references/{sub_skill_id}/`"),
            Self::ProjectRelative {
                rel_skills_dir,
                artifact_name,
            } => format!(
                "`{rel_skills_dir}/{artifact_name}/references/{sub_skill_id}/` (project-relative)"
            ),
            Self::GlobalRelative { abs_scene_dir } => format!(
                "`{}` (or relative `references/{sub_skill_id}/`)",
                abs_scene_dir
                    .join("references")
                    .join(sub_skill_id)
                    .display()
            ),
        }
    }
}

/// Metadata produced when materializing a Tier 0-Stub copy into a staging directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaterializedStub {
    pub skill_id: String,
    pub artifact_name: String,
    pub stub_description: String,
    pub referenced_by_scenes: Vec<String>,
    pub compiled_hash: String,
    pub full_dir_hash: String,
    pub filtered_symlinks: Vec<String>,
}

/// Rewrites ONLY the YAML frontmatter `description` field of a `SKILL.md` document to `stub_description`,
/// preserving 100% of all other frontmatter fields (`name`, `allowed-tools`, `disallowed-tools`,
/// `context`, `hooks`, `paths`, `globs`, `extra`, comments) and the exact Markdown body byte-for-byte.
pub fn rewrite_stub_frontmatter_description(
    raw_skill_md: &str,
    skill_id: &str,
    stub_description: &str,
) -> String {
    let had_bom = raw_skill_md.starts_with('\u{feff}');
    let stripped = raw_skill_md.strip_prefix('\u{feff}').unwrap_or(raw_skill_md);
    let normalized = stripped.replace("\r\n", "\n");
    let desc_line = format!("description: {}", render_yaml_scalar(stub_description));

    let lines: Vec<&str> = normalized.split('\n').collect();
    if lines.first().map(|l| l.trim()) == Some("---") {
        if let Some(close_idx) = lines
            .iter()
            .enumerate()
            .skip(1)
            .find(|(_, l)| matches!(l.trim(), "---" | "..."))
            .map(|(idx, _)| idx)
        {
            let fm_lines = &lines[1..close_idx];
            let mut new_fm: Vec<String> = Vec::with_capacity(fm_lines.len() + 1);
            let mut replaced = false;
            let mut i = 0usize;

            while i < fm_lines.len() {
                let line = fm_lines[i];
                let is_top_level_desc = !line.starts_with(' ')
                    && !line.starts_with('\t')
                    && line
                        .strip_prefix("description")
                        .is_some_and(|rest| rest.trim_start().starts_with(':'));
                if is_top_level_desc {
                    if !replaced {
                        new_fm.push(desc_line.clone());
                        replaced = true;
                    }
                    i += 1;
                    // Skip any indented continuation lines (or blank lines inside a block scalar)
                    while i < fm_lines.len() {
                        let next = fm_lines[i];
                        if next.starts_with(' ') || next.starts_with('\t') {
                            i += 1;
                        } else if next.trim().is_empty() {
                            // Only consume blank lines if followed by another indented continuation line
                            let lookahead_indented = fm_lines[i + 1..]
                                .iter()
                                .find(|l| !l.trim().is_empty())
                                .is_some_and(|l| l.starts_with(' ') || l.starts_with('\t'));
                            if lookahead_indented {
                                i += 1;
                            } else {
                                break;
                            }
                        } else {
                            break;
                        }
                    }
                    continue;
                }
                new_fm.push(line.to_string());
                i += 1;
            }

            if !replaced {
                new_fm.push(desc_line);
            }

            let mut out = String::with_capacity(raw_skill_md.len() + 64);
            if had_bom {
                out.push('\u{feff}');
            }
            out.push_str(lines[0]);
            out.push('\n');
            for l in &new_fm {
                out.push_str(l);
                out.push('\n');
            }
            out.push_str(lines[close_idx]);
            if close_idx + 1 < lines.len() {
                out.push('\n');
                out.push_str(&lines[close_idx + 1..].join("\n"));
            } else if normalized.ends_with('\n') {
                out.push('\n');
            }
            return out;
        }
    }

    // No frontmatter existed originally: synthesize minimal valid frontmatter
    let mut out = String::with_capacity(raw_skill_md.len() + 128);
    if had_bom {
        out.push('\u{feff}');
    }
    out.push_str("---\n");
    out.push_str(&format!("name: {}\n", render_yaml_scalar(skill_id)));
    out.push_str(&desc_line);
    out.push_str("\n---\n\n");
    out.push_str(&normalized);
    out
}

/// Physically materializes a Tier 0-Stub copy into `staging_dir`:
/// - Copies all source files safely (filtering `.git` & escaping symlinks, preserving script `+x` bits).
/// - Rewrites ONLY the copy's `SKILL.md` frontmatter `description` to `"Via scene-..."`.
/// - Preserves 100% of `name`, `allowed-tools`, `disallowed-tools`, `context: fork`, `hooks`,
///   `paths`, `globs`, `extra`, Markdown body, `scripts/`, and `agents/openai.yaml`.
/// - Stamps `.skillscene-managed.json` with `tier: "tier0_stub"`.
pub fn materialize_tier0_stub_into(
    staging_dir: &Path,
    stub: &PlannedTier0Stub,
) -> Result<MaterializedStub> {
    fs::create_dir_all(staging_dir)?;
    let copy_report = copy_skill_dir_safely(&stub.source_dir, staging_dir)?;

    let skill_md_path = find_skill_md_file(staging_dir).ok_or_else(|| {
        AppError::not_found(format!(
            "Tier 0-Stub source '{}' missing SKILL.md",
            stub.source_dir.display()
        ))
    })?;
    let raw_md = fs::read_to_string(&skill_md_path)?;
    let rewritten =
        rewrite_stub_frontmatter_description(&raw_md, &stub.skill_id, &stub.stub_description);
    fs::write(&skill_md_path, rewritten)?;

    let compiled_hash =
        hash_directory_with_excludes(staging_dir, &[".git", ".DS_Store", MANAGED_MANIFEST_FILE])?;

    let mut member_hashes = BTreeMap::new();
    member_hashes.insert(stub.skill_id.clone(), stub.content_sha256.clone());

    let manifest = ManagedManifest {
        compiler_version: COMPILER_VERSION.to_string(),
        tier: "tier0_stub".to_string(),
        scene_id: stub.referenced_by_scenes.join(","),
        compiled_hash: compiled_hash.clone(),
        member_hashes,
    };
    let manifest_json = format!("{}\n", serde_json::to_string_pretty(&manifest)?);
    fs::write(staging_dir.join(MANAGED_MANIFEST_FILE), manifest_json)?;

    let full_dir_hash = hash_directory_with_excludes(staging_dir, &[".git", ".DS_Store"])?;

    Ok(MaterializedStub {
        skill_id: stub.skill_id.clone(),
        artifact_name: stub.artifact_name.clone(),
        stub_description: stub.stub_description.clone(),
        referenced_by_scenes: stub.referenced_by_scenes.clone(),
        compiled_hash,
        full_dir_hash,
        filtered_symlinks: copy_report.filtered_symlinks,
    })
}

/// Metadata produced when materializing a Tier 1 scene package into a staging directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaterializedScene {
    pub scene_id: String,
    pub artifact_name: String,
    pub compiled_hash: String,
    pub full_dir_hash: String,
    pub entry_body_bytes: usize,
    pub member_hashes: BTreeMap<String, String>,
    pub rewritten_refs: usize,
    pub filtered_symlinks: Vec<String>,
}

/// Rewrites ONLY file references present in `whitelist` (exact POSIX relative paths inside a sub-skill),
/// leaving all user repository paths (e.g. `src/App.tsx`, `./package.json`) completely untouched.
pub fn rewrite_whitelisted_paths(
    body: &str,
    whitelist: &BTreeSet<String>,
    target_prefix: &str,
) -> (String, usize) {
    if whitelist.is_empty() {
        return (body.to_string(), 0);
    }

    let mut total_rewrites = 0usize;

    // Pass 1: `${CLAUDE_SKILL_DIR}/<rel>` or `${CLAUDE_SKILL_DIR}/./<rel>`
    let (after_claude_var, c1) = rewrite_claude_skill_dir_vars(body, whitelist, target_prefix);
    total_rewrites += c1;

    // Pass 2: Markdown link targets `](<path>)` (preserving `#anchor` and optional title)
    let (after_md_links, c2) = rewrite_markdown_links(&after_claude_var, whitelist, target_prefix);
    total_rewrites += c2;

    // Pass 3: VS Code / Copilot `#file:<path>` references
    let (after_hash_file, c3) = rewrite_hash_file_refs(&after_md_links, whitelist, target_prefix);
    total_rewrites += c3;

    // Pass 4: Inline backtick code spans `` `...` `` (matching whitelisted tokens only)
    let (after_backticks, c4) =
        rewrite_backtick_tokens(&after_hash_file, whitelist, target_prefix);
    total_rewrites += c4;

    (after_backticks, total_rewrites)
}

fn normalize_candidate_rel(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('/')
        || trimmed.starts_with("http://")
        || trimmed.starts_with("https://")
        || trimmed.starts_with("mailto:")
        || trimmed.starts_with('#')
    {
        return None;
    }
    let mut s = trimmed;
    while let Some(rest) = s.strip_prefix("./") {
        s = rest;
    }
    if s.is_empty() || s.contains("..") {
        return None;
    }
    Some(s)
}

fn rewrite_claude_skill_dir_vars(
    input: &str,
    whitelist: &BTreeSet<String>,
    target_prefix: &str,
) -> (String, usize) {
    const MARKER: &str = "${CLAUDE_SKILL_DIR}/";
    let mut out = String::with_capacity(input.len());
    let mut count = 0usize;
    let mut cursor = 0usize;

    while let Some(rel_idx) = input[cursor..].find(MARKER) {
        let abs_idx = cursor + rel_idx;
        out.push_str(&input[cursor..abs_idx]);

        let after_marker = abs_idx + MARKER.len();
        // Do not double-rewrite if already pointing to `target_prefix`
        if input[abs_idx..].starts_with(target_prefix) {
            out.push_str(MARKER);
            cursor = after_marker;
            continue;
        }

        let end = find_path_token_end(&input[after_marker..]) + after_marker;
        let raw_tail = &input[after_marker..end];
        let (path_part, anchor) = split_anchor(raw_tail);

        if let Some(norm) = normalize_candidate_rel(path_part) {
            if whitelist.contains(norm) {
                out.push_str(target_prefix);
                out.push_str(norm);
                out.push_str(anchor);
                count += 1;
                cursor = end;
                continue;
            }
        }

        out.push_str(MARKER);
        cursor = after_marker;
    }
    out.push_str(&input[cursor..]);
    (out, count)
}

fn rewrite_markdown_links(
    input: &str,
    whitelist: &BTreeSet<String>,
    target_prefix: &str,
) -> (String, usize) {
    let mut out = String::with_capacity(input.len());
    let mut count = 0usize;
    let mut cursor = 0usize;

    while let Some(rel_idx) = input[cursor..].find("](") {
        let abs_idx = cursor + rel_idx;
        out.push_str(&input[cursor..abs_idx + 2]);
        let content_start = abs_idx + 2;

        let Some(close_rel) = input[content_start..].find(')') else {
            cursor = content_start;
            break;
        };
        let content_end = content_start + close_rel;
        let inner = &input[content_start..content_end];

        // Do not cross newlines inside a broken link
        if inner.contains('\n') {
            cursor = content_start;
            continue;
        }

        let trimmed_inner = inner.trim();
        let (raw_target, rest_title) = match trimmed_inner.find(char::is_whitespace) {
            Some(ws) => (&trimmed_inner[..ws], &trimmed_inner[ws..]),
            None => (trimmed_inner, ""),
        };

        if !raw_target.starts_with(target_prefix) {
            let (path_part, anchor) = split_anchor(raw_target);
            if let Some(norm) = normalize_candidate_rel(path_part) {
                if whitelist.contains(norm) {
                    out.push_str(target_prefix);
                    out.push_str(norm);
                    out.push_str(anchor);
                    out.push_str(rest_title);
                    out.push(')');
                    count += 1;
                    cursor = content_end + 1;
                    continue;
                }
            }
        }

        out.push_str(inner);
        out.push(')');
        cursor = content_end + 1;
    }

    out.push_str(&input[cursor..]);
    (out, count)
}

fn rewrite_hash_file_refs(
    input: &str,
    whitelist: &BTreeSet<String>,
    target_prefix: &str,
) -> (String, usize) {
    const MARKER: &str = "#file:";
    let mut out = String::with_capacity(input.len());
    let mut count = 0usize;
    let mut cursor = 0usize;

    while let Some(rel_idx) = input[cursor..].find(MARKER) {
        let abs_idx = cursor + rel_idx;
        out.push_str(&input[cursor..abs_idx + MARKER.len()]);
        let after_marker = abs_idx + MARKER.len();

        let end = find_path_token_end(&input[after_marker..]) + after_marker;
        let raw_tail = &input[after_marker..end];

        if !raw_tail.starts_with(target_prefix) {
            let (path_part, anchor) = split_anchor(raw_tail);
            if let Some(norm) = normalize_candidate_rel(path_part) {
                if whitelist.contains(norm) {
                    out.push_str(target_prefix);
                    out.push_str(norm);
                    out.push_str(anchor);
                    count += 1;
                    cursor = end;
                    continue;
                }
            }
        }

        out.push_str(raw_tail);
        cursor = end;
    }

    out.push_str(&input[cursor..]);
    (out, count)
}

fn rewrite_backtick_tokens(
    input: &str,
    whitelist: &BTreeSet<String>,
    target_prefix: &str,
) -> (String, usize) {
    let mut out = String::with_capacity(input.len());
    let mut count = 0usize;
    let bytes = input.as_bytes();
    let mut i = 0usize;

    while i < bytes.len() {
        if bytes[i] == b'`' {
            // Skip fenced code blocks (```...```) untouched in Pass 4 so we don't mangle code examples,
            // except note Pass 1/2/3 already handled explicit `${CLAUDE_SKILL_DIR}/` and `#file:` links.
            if i + 2 < bytes.len() && bytes[i + 1] == b'`' && bytes[i + 2] == b'`' {
                if let Some(close_rel) = input[i + 3..].find("```") {
                    let close_end = i + 3 + close_rel + 3;
                    out.push_str(&input[i..close_end]);
                    i = close_end;
                    continue;
                } else {
                    out.push_str(&input[i..]);
                    break;
                }
            }

            // Inline backtick span
            if let Some(close_rel) = input[i + 1..].find('`') {
                let span_end = i + 1 + close_rel;
                let span = &input[i + 1..span_end];
                if !span.contains('\n') {
                    let (rewritten, span_hits) =
                        rewrite_whitespace_tokens(span, whitelist, target_prefix);
                    out.push('`');
                    out.push_str(&rewritten);
                    out.push('`');
                    count += span_hits;
                    i = span_end + 1;
                    continue;
                }
            }
        }
        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }

    (out, count)
}

fn rewrite_whitespace_tokens(
    span: &str,
    whitelist: &BTreeSet<String>,
    target_prefix: &str,
) -> (String, usize) {
    let mut out = String::with_capacity(span.len());
    let mut hits = 0usize;
    let mut idx = 0usize;

    while idx < span.len() {
        let rest = &span[idx..];
        let ch = rest.chars().next().unwrap();
        if ch.is_whitespace() {
            out.push(ch);
            idx += ch.len_utf8();
            continue;
        }
        let token_len = rest
            .find(char::is_whitespace)
            .unwrap_or(rest.len());
        let token = &rest[..token_len];
        idx += token_len;

        let (lead, core, trail) = trim_token_quotes(token);
        if !core.starts_with(target_prefix) {
            let (path_part, anchor) = split_anchor(core);
            if let Some(norm) = normalize_candidate_rel(path_part) {
                if whitelist.contains(norm) {
                    out.push_str(lead);
                    out.push_str(target_prefix);
                    out.push_str(norm);
                    out.push_str(anchor);
                    out.push_str(trail);
                    hits += 1;
                    continue;
                }
            }
        }
        out.push_str(token);
    }

    (out, hits)
}

fn trim_token_quotes(token: &str) -> (&str, &str, &str) {
    let bytes = token.as_bytes();
    let mut start = 0;
    let mut end = bytes.len();
    while start < end && matches!(bytes[start], b'"' | b'\'' | b'(' | b'[') {
        start += 1;
    }
    while end > start && matches!(bytes[end - 1], b'"' | b'\'' | b')' | b']' | b',' | b';') {
        end -= 1;
    }
    (&token[..start], &token[start..end], &token[end..])
}

fn find_path_token_end(s: &str) -> usize {
    for (idx, ch) in s.char_indices() {
        if ch.is_whitespace()
            || matches!(ch, ')' | ']' | '>' | '"' | '\'' | '`' | ',' | ';')
        {
            return idx;
        }
    }
    s.len()
}

fn split_anchor(raw: &str) -> (&str, &str) {
    match raw.find('#') {
        Some(idx) => (&raw[..idx], &raw[idx..]),
        None => (raw, ""),
    }
}

fn to_posix(rel: &Path) -> String {
    rel.components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

/// Copies a single sub-skill into `<staging>/references/<sub-skill>/`, renames EVERY `SKILL.md`/`skill.md`
/// to `guide.md` (eliminating Codex depth-6 non-pruning recursion hazards), builds the exact file
/// whitelist, and rewrites only whitelisted resource references in `guide.md`.
fn materialize_member(
    staging_root: &Path,
    member: &PlannedSceneMember,
    rewrite_target: &PathRewriteTarget,
) -> Result<(usize, Vec<String>)> {
    let member_dst = staging_root.join("references").join(&member.skill_id);
    fs::create_dir_all(&member_dst)?;

    let src = &member.source_dir;
    let canonical_src = src.canonicalize()?;
    let root_skill_md = find_skill_md_file(src).ok_or_else(|| {
        AppError::not_found(format!(
            "Member skill '{}' missing SKILL.md in '{}'",
            member.skill_id,
            src.display()
        ))
    })?;
    let root_skill_md_name = root_skill_md
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("SKILL.md")
        .to_string();

    let mut whitelist = BTreeSet::new();
    let mut filtered_symlinks = Vec::new();
    let mut nested_renames: BTreeMap<String, String> = BTreeMap::new();

    for entry in WalkDir::new(src)
        .follow_links(false)
        .into_iter()
        .filter_entry(|e| {
            if e.depth() == 0 {
                return true;
            }
            let name = e.file_name().to_string_lossy();
            name != ".git" && name != ".DS_Store" && name != MANAGED_MANIFEST_FILE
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

        if rel.components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        }) {
            filtered_symlinks.push(to_posix(rel));
            continue;
        }

        let orig_rel_posix = to_posix(rel);
        if orig_rel_posix == root_skill_md_name {
            continue;
        }

        // Rename any nested SKILL.md / skill.md to guide.md so ZERO nested SKILL.md files ever exist
        let mut target_rel = rel.to_path_buf();
        let file_name_lower = entry
            .file_name()
            .to_string_lossy()
            .to_ascii_lowercase();
        if file_name_lower == "skill.md" {
            target_rel.set_file_name("guide.md");
            let new_posix = to_posix(&target_rel);
            nested_renames.insert(orig_rel_posix.clone(), new_posix);
        }

        let final_rel_posix = to_posix(&target_rel);
        let dst_path = member_dst.join(&target_rel);

        if entry.path_is_symlink() {
            // Strictly forbid symlinks escaping or pointing outside the member root
            match fs::canonicalize(entry.path()) {
                Ok(resolved) if resolved.starts_with(&canonical_src) && resolved.is_file() => {
                    if let Some(parent) = dst_path.parent() {
                        fs::create_dir_all(parent)?;
                    }
                    fs::copy(&resolved, &dst_path)?;
                    whitelist.insert(final_rel_posix);
                }
                _ => {
                    filtered_symlinks.push(orig_rel_posix);
                }
            }
            continue;
        }

        if entry.file_type().is_dir() {
            fs::create_dir_all(&dst_path)?;
        } else if entry.file_type().is_file() {
            if let Some(parent) = dst_path.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::copy(entry.path(), &dst_path)?;
            whitelist.insert(final_rel_posix);
        }
    }

    // Parse root SKILL.md, strip host-specific YAML frontmatter, rewrite whitelisted paths, write guide.md
    let raw_md = fs::read_to_string(&root_skill_md)?;
    let (parsed, _) = parse_skill_md_lenient(&raw_md);
    let mut body = parsed.body.trim_start_matches('\n').to_string();

    // Update references to any nested renamed SKILL.md -> guide.md before whitelisted prefixing
    for (old_rel, new_rel) in &nested_renames {
        body = body.replace(old_rel, new_rel);
    }

    let target_prefix = rewrite_target.sub_skill_prefix(&member.skill_id);
    let (rewritten_body, rewrites) = rewrite_whitelisted_paths(&body, &whitelist, &target_prefix);

    let mut guide = String::new();
    guide.push_str(&format!(
        "> **Sub-skill Root**: {}  \n> Resolve all bundled references and assets relative to this root.\n",
        rewrite_target.sub_skill_root_display(&member.skill_id)
    ));
    if let Some(ref note) = member.note {
        let clean_note = note.trim();
        if !clean_note.is_empty() {
            guide.push_str(&format!("> **Scene Override Note**: {clean_note}\n"));
        }
    }
    guide.push('\n');
    guide.push_str(&rewritten_body);
    if !guide.ends_with('\n') {
        guide.push('\n');
    }

    fs::write(member_dst.join("guide.md"), guide)?;
    Ok((rewrites, filtered_symlinks))
}

fn escape_md_cell(raw: &str) -> String {
    raw.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .replace('|', "\\|")
}

fn render_yaml_scalar(value: &str) -> String {
    let single_line = value.split_whitespace().collect::<Vec<_>>().join(" ");
    serde_json::to_string(&single_line).unwrap_or_else(|_| format!("\"{single_line}\""))
}

/// Synthesizes the scene entry `SKILL.md` (with frontmatter + Anti-Satisficing two-hop protocol
/// + `not_for` negative boundary + sub-skill routing table) and enforces the `<= 24,000B` body limit.
pub fn render_scene_entry_skill_md(
    scene: &PlannedScene,
    rewrite_target: &PathRewriteTarget,
    budget_guard: &BudgetGuard,
) -> Result<(String, usize)> {
    let mut body = String::new();
    body.push_str(&format!("# Scene: {}\n\n", scene.scene_id));
    body.push_str("> **Mandatory Two-Hop Protocol (Anti-Satisficing Rule)**\n");
    body.push_str("> The routing table below is an index ONLY. NEVER answer, edit code, or apply rules from the one-line summary alone.\n");
    body.push_str("> When a sub-skill matches the task, you MUST read its full `guide.md` file before acting.\n\n");

    let mode_label = match scene.trigger.mode {
        TriggerMode::Explicit => "explicit",
        TriggerMode::Implicit => "implicit",
        TriggerMode::AgentsMd => "agents_md",
    };
    body.push_str(&format!("- **Trigger Mode**: `{mode_label}`\n"));
    if let Some(ref not_for) = scene.trigger.not_for {
        let trimmed = not_for.trim();
        if !trimmed.is_empty() {
            body.push_str(&format!(
                "- **Not For (Negative Boundary)**: {}\n",
                trimmed.split_whitespace().collect::<Vec<_>>().join(" ")
            ));
        }
    }
    body.push('\n');

    body.push_str("## Sub-Skill Routing Table\n\n");
    if scene.members.is_empty() {
        body.push_str("_No sub-skills declared in this scene._\n");
    } else {
        body.push_str("| Sub-Skill | Mount | Role | When to Read | Invocation / Path | Notes |\n");
        body.push_str("| :--- | :--- | :--- | :--- | :--- | :--- |\n");
        for m in &scene.members {
            let role = m
                .role
                .as_deref()
                .map(escape_md_cell)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "-".to_string());
            let when = m
                .use_when
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .map(escape_md_cell)
                .unwrap_or_else(|| {
                    if m.analysis.description.trim().is_empty() {
                        format!("Tasks involving {}", m.skill_id)
                    } else {
                        escape_md_cell(&m.analysis.description)
                    }
                });
            let (mount_label, invocation_cell) = match m.resolved_mount {
                ResolvedMountMode::Inline => (
                    "`Inline`",
                    format!("`{}`", rewrite_target.guide_path(&m.skill_id)),
                ),
                ResolvedMountMode::Stub => (
                    "`[Native Stub]`",
                    format!(
                        "Activate native skill `{}` (fallback: read `{}`)",
                        m.skill_id,
                        rewrite_target.native_skill_md_path(&m.skill_id)
                    ),
                ),
                ResolvedMountMode::DirectReference => (
                    "`[Native Direct]`",
                    format!(
                        "Activate native skill `{}` (fallback: read `{}`)",
                        m.skill_id,
                        rewrite_target.native_skill_md_path(&m.skill_id)
                    ),
                ),
            };
            let note = m
                .note
                .as_deref()
                .map(escape_md_cell)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "-".to_string());
            body.push_str(&format!(
                "| `{}` | {} | {} | {} | {} | {} |\n",
                m.skill_id, mount_label, role, when, invocation_cell, note
            ));
        }
    }

    body.push_str("\n## Execution Steps\n");
    body.push_str("1. Confirm the request matches this scene and is NOT excluded by **Not For**.\n");
    body.push_str("2. Select the relevant sub-skill row(s) from the routing table.\n");
    body.push_str("3. For `Inline` rows, read each selected `guide.md` in full before taking action.\n");
    body.push_str("4. For `[Native Stub]` / `[Native Direct]` rows, activate the host's native skill by name (preserves scripts, permissions, and forked execution); fall back to reading its listed `SKILL.md` only if native activation is unavailable.\n");
    body.push_str("5. Load deeper references listed under each `Sub-skill Root` only on demand.\n");

    let body_bytes = body.len();
    let max_body_bytes = budget_guard.max_scene_body_kb * BYTES_PER_SCENE_BODY_KB;
    if body_bytes > max_body_bytes {
        return Err(AppError::budget_exceeded(
            format!(
                "Compiled scene '{}' SKILL.md body is {} bytes, exceeding max_scene_body_kb limit ({} bytes; prevents Antigravity 24 KB truncation)",
                scene.scene_id, body_bytes, max_body_bytes
            ),
            "Split the scene into smaller scenes, trim verbose use_when/notes, or demote long-tail skills to Tier 2.",
        ));
    }

    let frontmatter = format!(
        "---\nname: {}\ndescription: {}\n---\n\n",
        scene.artifact_name,
        render_yaml_scalar(&scene.trigger.description)
    );
    let full = format!("{frontmatter}{body}");
    Ok((full, body_bytes))
}

/// Defensive invariant check: guarantees ZERO nested `SKILL.md` / `skill.md` files exist
/// anywhere under `references/` (protecting Codex CLI's depth-6 non-pruning scanner).
fn assert_no_nested_skill_md(staging_root: &Path) -> Result<()> {
    let refs_dir = staging_root.join("references");
    if !refs_dir.is_dir() {
        return Ok(());
    }
    for entry in WalkDir::new(&refs_dir).follow_links(false) {
        let entry = entry?;
        if entry.file_type().is_file()
            && entry
                .file_name()
                .to_string_lossy()
                .eq_ignore_ascii_case("skill.md")
        {
            return Err(AppError::internal(format!(
                "Compiler invariant violated: nested SKILL.md found at '{}'",
                entry.path().display()
            )));
        }
    }
    Ok(())
}

/// Physically materializes a Tier 1 scene package into `staging_dir`.
/// Output is 100% deterministic (identical inputs produce identical files and SHA-256 hashes).
pub fn materialize_scene_into(
    staging_dir: &Path,
    scene: &PlannedScene,
    rewrite_target: &PathRewriteTarget,
    budget_guard: &BudgetGuard,
) -> Result<MaterializedScene> {
    fs::create_dir_all(staging_dir)?;

    let mut member_hashes = BTreeMap::new();
    let mut total_rewrites = 0usize;
    let mut all_filtered_symlinks = Vec::new();

    for member in &scene.members {
        // NEVER copy Stub or DirectReference members into scene `references/`!
        if member.resolved_mount == ResolvedMountMode::Inline {
            let (rewrites, filtered) = materialize_member(staging_dir, member, rewrite_target)?;
            total_rewrites += rewrites;
            all_filtered_symlinks.extend(filtered);
        }
        member_hashes.insert(member.skill_id.clone(), member.content_sha256.clone());
    }

    let (entry_md, entry_body_bytes) =
        render_scene_entry_skill_md(scene, rewrite_target, budget_guard)?;
    fs::write(staging_dir.join("SKILL.md"), entry_md)?;

    assert_no_nested_skill_md(staging_dir)?;

    let compiled_hash =
        hash_directory_with_excludes(staging_dir, &[".git", ".DS_Store", MANAGED_MANIFEST_FILE])?;

    let manifest = ManagedManifest {
        compiler_version: COMPILER_VERSION.to_string(),
        tier: "tier1".to_string(),
        scene_id: scene.scene_id.clone(),
        compiled_hash: compiled_hash.clone(),
        member_hashes: member_hashes.clone(),
    };
    let manifest_json = format!("{}\n", serde_json::to_string_pretty(&manifest)?);
    fs::write(staging_dir.join(MANAGED_MANIFEST_FILE), manifest_json)?;

    let full_dir_hash = hash_directory_with_excludes(staging_dir, &[".git", ".DS_Store"])?;

    Ok(MaterializedScene {
        scene_id: scene.scene_id.clone(),
        artifact_name: scene.artifact_name.clone(),
        compiled_hash,
        full_dir_hash,
        entry_body_bytes,
        member_hashes,
        rewritten_refs: total_rewrites,
        filtered_symlinks: all_filtered_symlinks,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorCode;
    use crate::schema::{scan_skill_dir, SceneTrigger};
    use crate::store::hash_directory;
    use tempfile::TempDir;

    #[test]
    fn whitelist_path_rewriter_rewrites_bundled_files_without_touching_user_repo_paths() {
        let mut whitelist = BTreeSet::new();
        whitelist.insert("references/hooks.md".to_string());
        whitelist.insert("assets/template.json".to_string());

        let body = r#"
Read [Hooks Guide](./references/hooks.md#effects) and [App Code](./src/App.tsx).
Claude path: `${CLAUDE_SKILL_DIR}/references/hooks.md`.
VS Code ref: #file:./assets/template.json and #file:./package.json.
Inline ref: `references/hooks.md` vs user file `src/index.ts`.
"#;

        let claude_prefix = "${CLAUDE_SKILL_DIR}/references/react-rules/";
        let (rewritten, count) = rewrite_whitelisted_paths(body, &whitelist, claude_prefix);
        assert!(count >= 4);
        assert!(rewritten.contains(
            "[Hooks Guide](${CLAUDE_SKILL_DIR}/references/react-rules/references/hooks.md#effects)"
        ));
        assert!(rewritten.contains("${CLAUDE_SKILL_DIR}/references/react-rules/references/hooks.md"));
        assert!(rewritten.contains("#file:${CLAUDE_SKILL_DIR}/references/react-rules/assets/template.json"));
        assert!(rewritten.contains("`${CLAUDE_SKILL_DIR}/references/react-rules/references/hooks.md`"));

        // User repo paths MUST remain 100% untouched
        assert!(rewritten.contains("[App Code](./src/App.tsx)"));
        assert!(rewritten.contains("#file:./package.json"));
        assert!(rewritten.contains("`src/index.ts`"));
    }

    #[test]
    fn materializes_scene_renames_all_nested_skill_md_and_injects_target_paths() {
        let tmp = TempDir::new().unwrap();
        let src = tmp.path().join("store/react-rules");
        fs::create_dir_all(src.join("references/sub")).unwrap();
        fs::write(
            src.join("SKILL.md"),
            r#"---
name: react-rules
description: React rules
---
# React Rules

See [Hooks](./references/hooks.md) and edit `./src/App.tsx`.
"#,
        )
        .unwrap();
        fs::write(src.join("references/hooks.md"), "# Hooks\n").unwrap();
        // Deliberately plant a nested SKILL.md inside references/sub to verify Codex safety
        fs::write(src.join("references/sub/SKILL.md"), "# Nested example\n").unwrap();

        let analysis = scan_skill_dir(&src).unwrap();
        let member = PlannedSceneMember {
            skill_id: "react-rules".to_string(),
            source_dir: src.clone(),
            analysis,
            content_sha256: hash_directory(&src).unwrap(),
            requested_mount: crate::schema::SceneMountMode::Auto,
            resolved_mount: ResolvedMountMode::Inline,
            trusted: false,
            role: Some("core".to_string()),
            use_when: Some("Writing React components".to_string()),
            note: Some("Use React 19 patterns".to_string()),
            downgraded_capabilities: Vec::new(),
        };

        let scene = PlannedScene {
            scene_id: "frontend-craft".to_string(),
            artifact_name: "scene-frontend-craft".to_string(),
            trigger: SceneTrigger {
                mode: TriggerMode::Explicit,
                description: "Frontend craft rules.".to_string(),
                not_for: Some("Backend APIs".to_string()),
            },
            members: vec![member],
        };

        // 1. Non-Claude project target (.agents/skills)
        let staging_agents = tmp.path().join("out-agents/scene-frontend-craft");
        let res = materialize_scene_into(
            &staging_agents,
            &scene,
            &PathRewriteTarget::ProjectRelative {
                rel_skills_dir: ".agents/skills".to_string(),
                artifact_name: "scene-frontend-craft".to_string(),
            },
            &BudgetGuard::default(),
        )
        .unwrap();

        // Only top-level SKILL.md exists; ZERO nested SKILL.md under references/
        assert!(staging_agents.join("SKILL.md").is_file());
        assert!(staging_agents.join(MANAGED_MANIFEST_FILE).is_file());
        assert!(staging_agents.join("references/react-rules/guide.md").is_file());
        assert!(!staging_agents.join("references/react-rules/SKILL.md").exists());
        assert!(staging_agents
            .join("references/react-rules/references/sub/guide.md")
            .is_file());
        assert!(!staging_agents
            .join("references/react-rules/references/sub/SKILL.md")
            .exists());

        let guide = fs::read_to_string(staging_agents.join("references/react-rules/guide.md")).unwrap();
        assert!(guide.contains("Sub-skill Root"));
        assert!(guide.contains("Scene Override Note"));
        assert!(guide.contains(
            ".agents/skills/scene-frontend-craft/references/react-rules/references/hooks.md"
        ));
        assert!(guide.contains("`./src/App.tsx`"));

        let entry = fs::read_to_string(staging_agents.join("SKILL.md")).unwrap();
        assert!(entry.contains("Mandatory Two-Hop Protocol"));
        assert!(entry.contains("Backend APIs"));
        assert!(entry.contains(".agents/skills/scene-frontend-craft/references/react-rules/guide.md"));

        // Manifest is deterministic
        let manifest: ManagedManifest =
            serde_json::from_str(&fs::read_to_string(staging_agents.join(MANAGED_MANIFEST_FILE)).unwrap())
                .unwrap();
        assert_eq!(manifest.scene_id, "frontend-craft");
        assert_eq!(manifest.compiled_hash, res.compiled_hash);

        // 2. Claude Code target uses ${CLAUDE_SKILL_DIR}
        let staging_claude = tmp.path().join("out-claude/scene-frontend-craft");
        materialize_scene_into(
            &staging_claude,
            &scene,
            &PathRewriteTarget::ClaudeSkillDir,
            &BudgetGuard::default(),
        )
        .unwrap();
        let claude_guide =
            fs::read_to_string(staging_claude.join("references/react-rules/guide.md")).unwrap();
        assert!(claude_guide.contains(
            "${CLAUDE_SKILL_DIR}/references/react-rules/references/hooks.md"
        ));
    }

    #[test]
    fn enforces_24000_byte_scene_entry_body_limit() {
        let tmp = TempDir::new().unwrap();
        let src = tmp.path().join("store/big-note");
        fs::create_dir_all(&src).unwrap();
        fs::write(
            src.join("SKILL.md"),
            "---\nname: big-note\ndescription: Big\n---\nBody\n",
        )
        .unwrap();
        let analysis = scan_skill_dir(&src).unwrap();
        let hash = hash_directory(&src).unwrap();

        let members: Vec<PlannedSceneMember> = (0..15)
            .map(|i| PlannedSceneMember {
                skill_id: format!("skill-{i}"),
                source_dir: src.clone(),
                analysis: analysis.clone(),
                content_sha256: hash.clone(),
                requested_mount: crate::schema::SceneMountMode::Auto,
                resolved_mount: ResolvedMountMode::Inline,
                trusted: false,
                role: Some("core".to_string()),
                use_when: Some("A".repeat(2000)),
                note: None,
                downgraded_capabilities: Vec::new(),
            })
            .collect();

        let scene = PlannedScene {
            scene_id: "oversized".to_string(),
            artifact_name: "scene-oversized".to_string(),
            trigger: SceneTrigger {
                mode: TriggerMode::Explicit,
                description: "Oversized scene.".to_string(),
                not_for: None,
            },
            members,
        };

        let err = render_scene_entry_skill_md(
            &scene,
            &PathRewriteTarget::ClaudeSkillDir,
            &BudgetGuard::default(),
        )
        .unwrap_err();
        assert_eq!(err.code(), ErrorCode::E_BUDGET_EXCEEDED);
    }

    #[test]
    fn materialize_tier0_stub_rewrites_only_description_preserves_native_fields_and_leaves_source_untouched() {
        let tmp = TempDir::new().unwrap();
        let src = tmp.path().join("store/deploy-helper");
        fs::create_dir_all(src.join("scripts")).unwrap();
        fs::create_dir_all(src.join("agents")).unwrap();

        let original_skill_md = r#"---
name: deploy-helper
description: >-
  Full multi-line deployment helper description.
  Triggers on production releases and staging rollouts.
allowed-tools: Bash(npm *) Read
disallowed-tools:
  - Write
context: fork
hooks:
  PreToolUse:
    - matcher: Bash
paths:
  - "deploy/**/*.yaml"
globs: "*.yaml"
disable-model-invocation: true
argument-hint: "[env]"
---
# Deploy Helper

Run `scripts/deploy.sh` carefully!
"#;
        fs::write(src.join("SKILL.md"), original_skill_md).unwrap();
        fs::write(src.join("scripts/deploy.sh"), "#!/bin/sh\necho deploy\n").unwrap();
        fs::write(
            src.join("agents/openai.yaml"),
            "policy:\n  allow_implicit_invocation: false\n",
        )
        .unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(
                src.join("scripts/deploy.sh"),
                fs::Permissions::from_mode(0o755),
            )
            .unwrap();
        }

        let analysis = scan_skill_dir(&src).unwrap();
        let src_hash = hash_directory(&src).unwrap();
        let stub = PlannedTier0Stub {
            artifact_name: "deploy-helper".to_string(),
            skill_id: "deploy-helper".to_string(),
            source_dir: src.clone(),
            analysis,
            content_sha256: src_hash,
            trusted: false,
            referenced_by_scenes: vec!["ops".to_string(), "release".to_string()],
            stub_description: "Via scene-ops, scene-release".to_string(),
        };

        let staging = tmp.path().join("out/deploy-helper");
        let mat = materialize_tier0_stub_into(&staging, &stub).unwrap();

        // Central store source MUST remain 100% untouched
        assert_eq!(fs::read_to_string(src.join("SKILL.md")).unwrap(), original_skill_md);

        // Copy SKILL.md has rewritten description while preserving EVERY other field & body
        let copy_md = fs::read_to_string(staging.join("SKILL.md")).unwrap();
        let parsed = crate::schema::parse_skill_md(&copy_md).unwrap();
        assert_eq!(parsed.frontmatter.name.as_deref(), Some("deploy-helper"));
        assert_eq!(
            parsed.frontmatter.description.as_deref(),
            Some("Via scene-ops, scene-release")
        );
        assert_eq!(
            parsed.frontmatter.allowed_tools,
            Some(vec!["Bash(npm".to_string(), "*)".to_string(), "Read".to_string()])
        );
        assert_eq!(
            parsed.frontmatter.disallowed_tools,
            Some(vec!["Write".to_string()])
        );
        assert_eq!(parsed.frontmatter.context.as_deref(), Some("fork"));
        assert!(parsed.frontmatter.hooks.is_some());
        assert_eq!(
            parsed.frontmatter.paths,
            Some(vec!["deploy/**/*.yaml".to_string()])
        );
        assert_eq!(parsed.frontmatter.globs, Some(vec!["*.yaml".to_string()]));
        assert!(parsed.frontmatter.disable_model_invocation);
        assert_eq!(
            parsed
                .frontmatter
                .extra
                .get("argument-hint")
                .and_then(|v| v.as_str()),
            Some("[env]")
        );
        assert!(parsed.body.contains("Run `scripts/deploy.sh` carefully!"));

        // Supporting files + script executable permission + managed manifest preserved
        assert!(staging.join("scripts/deploy.sh").is_file());
        assert!(staging.join("agents/openai.yaml").is_file());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(staging.join("scripts/deploy.sh"))
                .unwrap()
                .permissions()
                .mode();
            assert_ne!(mode & 0o111, 0, "script +x permission bit must be preserved");
        }

        let manifest: ManagedManifest = serde_json::from_str(
            &fs::read_to_string(staging.join(MANAGED_MANIFEST_FILE)).unwrap(),
        )
        .unwrap();
        assert_eq!(manifest.tier, "tier0_stub");
        assert_eq!(manifest.scene_id, "ops,release");
        assert_eq!(manifest.compiled_hash, mat.compiled_hash);
    }
}
