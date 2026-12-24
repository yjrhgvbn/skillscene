use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::compiler::git_exclude::is_file_git_tracked;
use crate::error::{AppError, Result};
use crate::schema::{AgentsMdMode, GitStrategy, ToolTarget, MANAGED_BLOCK_MAX_BYTES};
use crate::store::hash_bytes;

pub const MANAGED_BLOCK_BEGIN_PREFIX: &str = "<!-- skillscene:begin v1 hash=";
pub const MANAGED_BLOCK_END: &str = "<!-- skillscene:end -->";
pub const FORBIDDEN_CODEX_OVERRIDE_FILE: &str = "AGENTS.override.md";

/// Minimal summary of an active Tier 1 scene rendered into the `AGENTS.md` managed block.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnchorSceneSummary {
    pub scene_id: String,
    pub artifact_name: String,
    pub description: String,
    pub member_count: usize,
}

/// Action outcome for a single anchor file (`AGENTS.md`, `CLAUDE.md`, or `CLAUDE.local.md`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentsMdResult {
    pub file_path: PathBuf,
    pub rel_path: String,
    pub status: String,
    pub changed: bool,
    pub block_bytes: usize,
    pub needs_git_exclude: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

/// Renders the compact `<!-- skillscene:begin v1 hash=... -->` managed block (strictly `<= 1,536` bytes).
pub fn render_managed_block(
    scenes: &[AnchorSceneSummary],
    tier2_pool_count: usize,
) -> Result<String> {
    let mut inner_lines = Vec::new();
    inner_lines.push("## Skill Scenes (Managed by skillscene)".to_string());

    for scene in scenes {
        let one_line = scene
            .description
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let short_desc = truncate_chars(&one_line, 110);
        inner_lines.push(format!(
            "- `{}` (`/{}`): {} ({} sub-skills; read `SKILL.md` then matched `references/<sub-skill>/guide.md`).",
            scene.artifact_name, scene.artifact_name, short_desc, scene.member_count
        ));
    }

    if tier2_pool_count > 0 {
        inner_lines.push(format!(
            "- Long-tail library ({} skills): run `skillscene find \"<intent>\" --limit 5` then `skillscene load <id>`.",
            tier2_pool_count
        ));
    }

    let inner = inner_lines.join("\n");
    let block = wrap_with_markers(&inner);
    if block.len() <= MANAGED_BLOCK_MAX_BYTES {
        return Ok(block);
    }

    // Compact fallback: trim descriptions aggressively to stay within 1,536 bytes
    let mut compact_lines = Vec::new();
    compact_lines.push("## Skill Scenes (Managed by skillscene)".to_string());
    for scene in scenes {
        let one_line = scene
            .description
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let short_desc = truncate_chars(&one_line, 48);
        compact_lines.push(format!(
            "- `{}` ({} skills): {}",
            scene.artifact_name, scene.member_count, short_desc
        ));
    }
    if tier2_pool_count > 0 {
        compact_lines.push(format!(
            "- Tier 2 ({} skills): `skillscene find` / `skillscene load`.",
            tier2_pool_count
        ));
    }
    let compact_block = wrap_with_markers(&compact_lines.join("\n"));
    if compact_block.len() <= MANAGED_BLOCK_MAX_BYTES {
        return Ok(compact_block);
    }

    Err(AppError::budget_exceeded(
        format!(
            "AGENTS.md managed block is {} bytes, exceeding the {}-byte cap",
            compact_block.len(),
            MANAGED_BLOCK_MAX_BYTES
        ),
        "Reduce the number of scenes attached to agents_md anchors or shorten scene descriptions.",
    ))
}

fn wrap_with_markers(inner: &str) -> String {
    let digest = hash_bytes(inner.as_bytes());
    let short_hash = digest
        .strip_prefix("sha256:")
        .map(|h| &h[..8.min(h.len())])
        .unwrap_or("00000000");
    format!(
        "{}{} -->\n{}\n{}",
        MANAGED_BLOCK_BEGIN_PREFIX, short_hash, inner, MANAGED_BLOCK_END
    )
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        let prefix: String = s.chars().take(max_chars.saturating_sub(3)).collect();
        format!("{prefix}...")
    }
}

/// Locates the exact byte span of `<!-- skillscene:begin v1 hash=... --> ... <!-- skillscene:end -->`.
fn find_managed_span(content: &str) -> Result<Option<(usize, usize)>> {
    let Some(start) = content.find(MANAGED_BLOCK_BEGIN_PREFIX) else {
        return Ok(None);
    };
    let Some(begin_close_rel) = content[start..].find("-->") else {
        return Err(AppError::invalid_config(
            "Malformed skillscene managed block: unclosed begin comment",
        ));
    };
    let after_begin = start + begin_close_rel + 3;
    let Some(end_rel) = content[after_begin..].find(MANAGED_BLOCK_END) else {
        return Err(AppError::invalid_config(
            "Malformed skillscene managed block: missing <!-- skillscene:end --> marker",
        ));
    };
    let end = after_begin + end_rel + MANAGED_BLOCK_END.len();
    Ok(Some((start, end)))
}

/// Replaces only the `skillscene:begin .. skillscene:end` span while preserving every byte outside it.
pub fn splice_managed_block(existing: &str, block: &str) -> Result<String> {
    if let Some((start, end)) = find_managed_span(existing)? {
        let mut out = String::with_capacity(existing.len() + block.len());
        out.push_str(&existing[..start]);
        out.push_str(block);
        out.push_str(&existing[end..]);
        return Ok(out);
    }

    if existing.is_empty() {
        return Ok(format!("{block}\n"));
    }

    let mut out = String::with_capacity(existing.len() + block.len() + 3);
    out.push_str(existing);
    if !out.ends_with('\n') {
        out.push('\n');
    }
    if !out.ends_with("\n\n") {
        out.push('\n');
    }
    out.push_str(block);
    out.push('\n');
    Ok(out)
}

/// Removes the managed block while preserving all surrounding text byte-for-byte.
pub fn strip_managed_block(existing: &str) -> Result<(String, bool)> {
    let Some((start, end)) = find_managed_span(existing)? else {
        return Ok((existing.to_string(), false));
    };

    let before = &existing[..start];
    let after = &existing[end..];
    let mut out = String::new();
    let trimmed_before = before.trim_end_matches('\n');
    let trimmed_after = after.trim_start_matches('\n');
    if !trimmed_before.is_empty() {
        out.push_str(trimmed_before);
        out.push('\n');
    }
    if !trimmed_after.is_empty() {
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(trimmed_after);
    }
    Ok((out, true))
}

/// Checks whether the repository or existing `AGENTS.md` appears managed by `ruler`.
pub fn is_ruler_managed(project_root: &Path, existing_content: &str) -> bool {
    project_root.join(".ruler").is_dir() || existing_content.contains("<!-- Source:")
}

/// Plans or applies project-level `AGENTS.md` / `CLAUDE.local.md` managed blocks while enforcing:
/// 1. `local-exclude` MUST NEVER mutate a Git-tracked `AGENTS.md` or `CLAUDE.md` (`E_TRACKED_FILE_MUTATION`).
/// 2. NEVER creates Codex `AGENTS.override.md` (which replaces rather than appends to `AGENTS.md`).
/// 3. Claude Code in `local-exclude` writes append-only `CLAUDE.local.md` (and marks for `info/exclude`).
/// 4. Refuses to overwrite `AGENTS.md` when `.ruler/` or `<!-- Source:` is detected.
pub fn sync_agents_md_anchors(
    project_root: &Path,
    targets: &[ToolTarget],
    git_strategy: GitStrategy,
    mode: AgentsMdMode,
    scenes: &[AnchorSceneSummary],
    tier2_pool_count: usize,
    dry_run: bool,
) -> Result<Vec<AgentsMdResult>> {
    if mode == AgentsMdMode::Off {
        return Ok(Vec::new());
    }

    if scenes.is_empty() && tier2_pool_count == 0 {
        return Ok(Vec::new());
    }

    let block = render_managed_block(scenes, tier2_pool_count)?;
    let block_bytes = block.len();
    let has_claude = targets.iter().any(ToolTarget::is_claude_code);
    let has_non_claude = targets.iter().any(|t| !t.is_claude_code());

    // Determine target anchor files per strategy; NEVER emit AGENTS.override.md.
    let mut planned_rel_paths: Vec<(&'static str, bool)> = Vec::new(); // (rel_path, needs_git_exclude)
    match git_strategy {
        GitStrategy::LocalExclude => {
            if has_claude {
                planned_rel_paths.push(("CLAUDE.local.md", true));
            }
            if has_non_claude {
                planned_rel_paths.push(("AGENTS.md", true));
            }
        }
        GitStrategy::RepoCommitted => {
            if has_non_claude {
                planned_rel_paths.push(("AGENTS.md", false));
            } else if has_claude {
                planned_rel_paths.push(("CLAUDE.md", false));
            }
        }
    }

    // Phase 1: Validate all anchor targets and prepare staged writes in memory before touching disk.
    let mut results = Vec::new();
    let mut pending_writes: Vec<(PathBuf, String)> = Vec::new();

    for (rel_path, needs_exclude) in planned_rel_paths {
        debug_assert_ne!(rel_path, FORBIDDEN_CODEX_OVERRIDE_FILE);

        let full_path = project_root.join(rel_path);
        let existing = if full_path.is_file() {
            fs::read_to_string(&full_path)?
        } else {
            String::new()
        };

        // Hard red line: detect `.ruler/` or `<!-- Source:` before mutating AGENTS.md
        if rel_path == "AGENTS.md" && is_ruler_managed(project_root, &existing) {
            results.push(AgentsMdResult {
                file_path: full_path,
                rel_path: rel_path.to_string(),
                status: "skipped_ruler_conflict".to_string(),
                changed: false,
                block_bytes,
                needs_git_exclude: false,
                warnings: vec![
                    "Detected .ruler/ or `<!-- Source:` marker; refusing to overwrite ruler-managed AGENTS.md".to_string(),
                ],
            });
            continue;
        }

        // Hard red line: `local-exclude` MUST NOT mutate any Git-tracked file
        if git_strategy == GitStrategy::LocalExclude && is_file_git_tracked(project_root, rel_path)?
        {
            return Err(AppError::tracked_file_mutation(
                format!(
                    "Cannot write managed block to Git-tracked '{}' under git_strategy=local-exclude (Codex AGENTS.override.md is also forbidden because it replaces AGENTS.md)",
                    rel_path
                ),
                "Set `agents_md: off` in .skillscene.yaml, or switch to `git_strategy: repo-committed` (Claude-only local mode may use untracked CLAUDE.local.md).",
            ));
        }

        let updated = splice_managed_block(&existing, &block)?;
        let changed = updated != existing;

        if changed {
            pending_writes.push((full_path.clone(), updated));
        }

        results.push(AgentsMdResult {
            file_path: full_path,
            rel_path: rel_path.to_string(),
            status: if changed {
                if existing.is_empty() {
                    "create".to_string()
                } else {
                    "update".to_string()
                }
            } else {
                "unchanged".to_string()
            },
            changed,
            block_bytes,
            needs_git_exclude: needs_exclude,
            warnings: Vec::new(),
        });
    }

    // Phase 2: All validations passed; apply disk mutations atomically as a batch.
    if !dry_run {
        for (full_path, updated) in pending_writes {
            fs::write(&full_path, updated)?;
        }
    }

    Ok(results)
}

/// Removes any skillscene managed block from project anchor files (used by `clean`),
/// still obeying `local-exclude` tracked-file protection (two-phase: validate all before writing).
pub fn clean_agents_md_anchors(
    project_root: &Path,
    git_strategy: GitStrategy,
    dry_run: bool,
) -> Result<Vec<AgentsMdResult>> {
    let mut results = Vec::new();
    let mut pending_ops: Vec<(PathBuf, Option<String>)> = Vec::new();

    for rel_path in ["CLAUDE.local.md", "AGENTS.md", "CLAUDE.md"] {
        let full_path = project_root.join(rel_path);
        if !full_path.is_file() {
            continue;
        }
        let existing = fs::read_to_string(&full_path)?;
        let (stripped, had_block) = strip_managed_block(&existing)?;
        if !had_block {
            continue;
        }
        if git_strategy == GitStrategy::LocalExclude && is_file_git_tracked(project_root, rel_path)?
        {
            return Err(AppError::tracked_file_mutation(
                format!(
                    "Refusing to mutate Git-tracked '{}' during clean under git_strategy=local-exclude",
                    rel_path
                ),
                "Remove the skillscene managed block manually or switch git_strategy.",
            ));
        }
        let next_content = if stripped.trim().is_empty() && rel_path == "CLAUDE.local.md" {
            None
        } else {
            Some(stripped)
        };
        pending_ops.push((full_path.clone(), next_content));
        results.push(AgentsMdResult {
            file_path: full_path,
            rel_path: rel_path.to_string(),
            status: "removed".to_string(),
            changed: true,
            block_bytes: 0,
            needs_git_exclude: false,
            warnings: Vec::new(),
        });
    }

    if !dry_run {
        for (full_path, next_content) in pending_ops {
            match next_content {
                None => fs::remove_file(&full_path)?,
                Some(content) => fs::write(&full_path, content)?,
            }
        }
    }

    Ok(results)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorCode;
    use std::process::Command;
    use tempfile::TempDir;

    fn run_git(dir: &Path, args: &[&str]) {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success());
    }

    fn init_repo_with_tracked_agents(dir: &Path) {
        run_git(dir, &["init"]);
        run_git(dir, &["config", "user.email", "test@skillscene.dev"]);
        run_git(dir, &["config", "user.name", "SkillScene Test"]);
        fs::write(
            dir.join("AGENTS.md"),
            "# Team Rules\n\n<skills_system priority=\"1\">\n<!-- SKILLS_TABLE_START -->\nexisting openskills\n<!-- SKILLS_TABLE_END -->\n</skills_system>\n",
        )
        .unwrap();
        run_git(dir, &["add", "AGENTS.md"]);
        run_git(dir, &["commit", "-m", "track AGENTS.md"]);
    }

    fn sample_scenes() -> Vec<AnchorSceneSummary> {
        vec![AnchorSceneSummary {
            scene_id: "frontend-craft".to_string(),
            artifact_name: "scene-frontend-craft".to_string(),
            description: "Frontend UI, CSS, React and accessibility guidelines.".to_string(),
            member_count: 4,
        }]
    }

    #[test]
    fn local_exclude_rejects_mutating_tracked_agents_md_and_never_creates_override() {
        let tmp = TempDir::new().unwrap();
        init_repo_with_tracked_agents(tmp.path());

        let err = sync_agents_md_anchors(
            tmp.path(),
            &[ToolTarget::claude_code(), ToolTarget::codex()],
            GitStrategy::LocalExclude,
            AgentsMdMode::ManagedBlock,
            &sample_scenes(),
            12,
            false,
        )
        .unwrap_err();
        assert_eq!(err.code(), ErrorCode::E_TRACKED_FILE_MUTATION);
        assert!(!tmp.path().join("CLAUDE.local.md").exists());
        assert!(!tmp.path().join(FORBIDDEN_CODEX_OVERRIDE_FILE).exists());
    }

    #[test]
    fn local_exclude_allows_claude_local_md_without_touching_tracked_agents_md() {
        let tmp = TempDir::new().unwrap();
        init_repo_with_tracked_agents(tmp.path());

        let res = sync_agents_md_anchors(
            tmp.path(),
            &[ToolTarget::claude_code()],
            GitStrategy::LocalExclude,
            AgentsMdMode::ManagedBlock,
            &sample_scenes(),
            10,
            false,
        )
        .unwrap();
        assert_eq!(res.len(), 1);
        assert_eq!(res[0].rel_path, "CLAUDE.local.md");
        assert!(res[0].needs_git_exclude);
        assert!(res[0].block_bytes <= MANAGED_BLOCK_MAX_BYTES);
        assert!(tmp.path().join("CLAUDE.local.md").is_file());
        assert!(!tmp.path().join(FORBIDDEN_CODEX_OVERRIDE_FILE).exists());
    }

    #[test]
    fn repo_committed_preserves_existing_openskills_content_byte_for_byte() {
        let tmp = TempDir::new().unwrap();
        init_repo_with_tracked_agents(tmp.path());
        let original = fs::read_to_string(tmp.path().join("AGENTS.md")).unwrap();

        let res = sync_agents_md_anchors(
            tmp.path(),
            &[ToolTarget::claude_code(), ToolTarget::codex()],
            GitStrategy::RepoCommitted,
            AgentsMdMode::ManagedBlock,
            &sample_scenes(),
            15,
            false,
        )
        .unwrap();
        assert_eq!(res.len(), 1);
        assert_eq!(res[0].rel_path, "AGENTS.md");
        assert!(res[0].changed);

        let updated = fs::read_to_string(tmp.path().join("AGENTS.md")).unwrap();
        assert!(updated.starts_with(&original));
        assert!(updated.contains("<!-- SKILLS_TABLE_START -->"));
        assert!(updated.contains(MANAGED_BLOCK_BEGIN_PREFIX));
        assert!(updated.contains(MANAGED_BLOCK_END));

        // Second run is idempotent
        let second = sync_agents_md_anchors(
            tmp.path(),
            &[ToolTarget::claude_code(), ToolTarget::codex()],
            GitStrategy::RepoCommitted,
            AgentsMdMode::ManagedBlock,
            &sample_scenes(),
            15,
            false,
        )
        .unwrap();
        assert!(!second[0].changed);
    }

    #[test]
    fn detects_ruler_directory_and_source_comment_and_refuses_overwrite() {
        let tmp = TempDir::new().unwrap();
        fs::create_dir_all(tmp.path().join(".ruler")).unwrap();
        fs::write(tmp.path().join("AGENTS.md"), "# Generated\n").unwrap();

        let res = sync_agents_md_anchors(
            tmp.path(),
            &[ToolTarget::codex()],
            GitStrategy::RepoCommitted,
            AgentsMdMode::ManagedBlock,
            &sample_scenes(),
            0,
            false,
        )
        .unwrap();
        assert_eq!(res[0].status, "skipped_ruler_conflict");
        assert!(!res[0].changed);
        assert_eq!(
            fs::read_to_string(tmp.path().join("AGENTS.md")).unwrap(),
            "# Generated\n"
        );

        // Also catches <!-- Source: without .ruler/ directory
        let tmp2 = TempDir::new().unwrap();
        fs::write(
            tmp2.path().join("AGENTS.md"),
            "<!-- Source: .ruler/base.md -->\n# Rules\n",
        )
        .unwrap();
        let res2 = sync_agents_md_anchors(
            tmp2.path(),
            &[ToolTarget::codex()],
            GitStrategy::RepoCommitted,
            AgentsMdMode::ManagedBlock,
            &sample_scenes(),
            0,
            false,
        )
        .unwrap();
        assert_eq!(res2[0].status, "skipped_ruler_conflict");
        assert!(!res2[0].changed);
    }
}
