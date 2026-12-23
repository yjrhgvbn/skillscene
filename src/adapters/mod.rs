pub mod sync_engine;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use chrono::Utc;
use serde::{Deserialize, Serialize};

use crate::error::{AppError, Result};
use crate::schema::{
    ToolTarget, CLAUDE_COMBINED_DESC_LIMIT_CHARS, DEFAULT_CODEX_DESC_WARN_BYTES,
    DEFAULT_MAX_DESC_CHARS, DEFAULT_MAX_SCENE_BODY_KB,
};
use crate::store::{SharedDirOwner, StateDb};

pub use sync_engine::{
    backup_to_kept_copies, backup_to_kept_copies_in_batch, commit_staged_dir,
    commit_staged_dir_with_backup, decide_sync_mode, ensure_dst_not_inside_src,
    has_escaping_symlinks, inspect_target_state, remove_deployed_artifact,
    remove_deployed_artifact_with_backup, remove_takeover_entry, sync_skill_dir,
    sync_skill_dir_with_backup, verify_replace_policy, ArtifactTier, BackupTarget, DeployScope,
    EffectiveSyncMode, RemoveOutcome, ReplacePolicy, SamePartitionStaging, SyncModeContext,
    SyncOutcome, TakeoverRemoveOutcome, TargetState,
};

/// Static capability and path descriptor for a supported host AI coding tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolAdapter {
    pub target: ToolTarget,
    pub key: &'static str,
    pub display_name: &'static str,
    /// Relative to user home (e.g. `.claude/skills`, `.gemini/config/skills`).
    pub global_rel_dir: &'static str,
    /// Native single-tool project-relative path (e.g. `.claude/skills`, `.cursor/skills`, `.agents/skills`).
    pub project_native_rel_dir: &'static str,
    /// Whether this tool discovers skills from `.agents/skills/` (project) and `~/.agents/skills/` (global, except Antigravity).
    pub supports_shared_agents_dir: bool,
    /// Additional global directories scanned by the host (for conflict / shared-dir awareness).
    pub additional_global_scan_dirs: &'static [&'static str],
    /// Whether the host expands `${CLAUDE_SKILL_DIR}` inside `SKILL.md`.
    pub supports_claude_skill_dir_var: bool,
    /// Whether the host recursively scans nested subdirectories without pruning on `SKILL.md` (Codex CLI).
    pub recursive_scan_without_pruning: bool,
    /// Hard per-skill description char limit.
    pub max_desc_chars: usize,
    /// Combined `description + when_to_use` hard limit (Claude Code = 1,536).
    pub claude_combined_desc_chars: Option<usize>,
    /// Advisory description byte warning threshold (Codex grouped view ~= 256B).
    pub codex_desc_warn_bytes: Option<usize>,
    /// Hard preloaded `SKILL.md` body ceiling in bytes (Antigravity = 24,000B).
    pub max_scene_body_bytes: Option<usize>,
}

const TOP5_ADAPTERS: [ToolAdapter; 5] = [
    ToolAdapter {
        target: ToolTarget::ClaudeCode,
        key: "claude-code",
        display_name: "Claude Code",
        global_rel_dir: ".claude/skills",
        project_native_rel_dir: ".claude/skills",
        supports_shared_agents_dir: false,
        additional_global_scan_dirs: &[],
        supports_claude_skill_dir_var: true,
        recursive_scan_without_pruning: false,
        max_desc_chars: DEFAULT_MAX_DESC_CHARS,
        claude_combined_desc_chars: Some(CLAUDE_COMBINED_DESC_LIMIT_CHARS),
        codex_desc_warn_bytes: None,
        max_scene_body_bytes: None,
    },
    ToolAdapter {
        target: ToolTarget::Codex,
        key: "codex",
        display_name: "Codex CLI",
        global_rel_dir: ".codex/skills",
        project_native_rel_dir: ".agents/skills",
        supports_shared_agents_dir: true,
        additional_global_scan_dirs: &[".agents/skills"],
        supports_claude_skill_dir_var: false,
        recursive_scan_without_pruning: true,
        max_desc_chars: DEFAULT_MAX_DESC_CHARS,
        claude_combined_desc_chars: None,
        codex_desc_warn_bytes: Some(DEFAULT_CODEX_DESC_WARN_BYTES),
        max_scene_body_bytes: None,
    },
    ToolAdapter {
        target: ToolTarget::Antigravity,
        key: "antigravity",
        display_name: "Antigravity",
        global_rel_dir: ".gemini/config/skills",
        project_native_rel_dir: ".agents/skills",
        supports_shared_agents_dir: true,
        additional_global_scan_dirs: &[".agents/skills"],
        supports_claude_skill_dir_var: false,
        recursive_scan_without_pruning: false,
        max_desc_chars: DEFAULT_MAX_DESC_CHARS,
        claude_combined_desc_chars: None,
        codex_desc_warn_bytes: None,
        max_scene_body_bytes: Some(DEFAULT_MAX_SCENE_BODY_KB * 1000),
    },
    ToolAdapter {
        target: ToolTarget::GrokBuild,
        key: "grok-build",
        display_name: "Grok Build (Cursor)",
        global_rel_dir: ".cursor/skills",
        project_native_rel_dir: ".cursor/skills",
        supports_shared_agents_dir: true,
        additional_global_scan_dirs: &[".agents/skills", ".grok/skills"],
        supports_claude_skill_dir_var: false,
        recursive_scan_without_pruning: false,
        max_desc_chars: DEFAULT_MAX_DESC_CHARS,
        claude_combined_desc_chars: None,
        codex_desc_warn_bytes: None,
        max_scene_body_bytes: None,
    },
    ToolAdapter {
        target: ToolTarget::GeminiCli,
        key: "gemini-cli",
        display_name: "Gemini CLI",
        global_rel_dir: ".gemini/skills",
        project_native_rel_dir: ".gemini/skills",
        supports_shared_agents_dir: true,
        additional_global_scan_dirs: &[".agents/skills"],
        supports_claude_skill_dir_var: false,
        recursive_scan_without_pruning: false,
        max_desc_chars: DEFAULT_MAX_DESC_CHARS,
        claude_combined_desc_chars: None,
        codex_desc_warn_bytes: None,
        max_scene_body_bytes: None,
    },
];

impl ToolAdapter {
    /// Resolves this tool's global skills directory under an explicit `user_home`
    /// (never reads real `$HOME` directly so tests stay 100% isolated).
    pub fn global_skills_dir(&self, user_home: &Path) -> PathBuf {
        join_posix(user_home, self.global_rel_dir)
    }

    /// Resolves this tool's single-tool native project skills directory under `project_root`.
    pub fn project_native_skills_dir(&self, project_root: &Path) -> PathBuf {
        join_posix(project_root, self.project_native_rel_dir)
    }

    /// Resolves any additional global scan directories under an explicit `user_home`.
    pub fn additional_global_dirs(&self, user_home: &Path) -> Vec<PathBuf> {
        self.additional_global_scan_dirs
            .iter()
            .map(|rel| join_posix(user_home, rel))
            .collect()
    }
}

fn join_posix(root: &Path, rel: &str) -> PathBuf {
    let mut path = root.to_path_buf();
    for seg in rel.split('/') {
        if !seg.is_empty() {
            path.push(seg);
        }
    }
    path
}

/// Returns the static `ToolAdapter` descriptor for a Top 5 `ToolTarget`.
pub fn adapter_for(target: ToolTarget) -> &'static ToolAdapter {
    match target {
        ToolTarget::ClaudeCode => &TOP5_ADAPTERS[0],
        ToolTarget::Codex => &TOP5_ADAPTERS[1],
        ToolTarget::Antigravity => &TOP5_ADAPTERS[2],
        ToolTarget::GrokBuild => &TOP5_ADAPTERS[3],
        ToolTarget::GeminiCli => &TOP5_ADAPTERS[4],
    }
}

/// Returns all Top 5 tool adapters.
pub fn all_adapters() -> &'static [ToolAdapter] {
    &TOP5_ADAPTERS
}

/// Returns `<root>/.agents/skills` (cross-agent shared directory).
pub fn shared_agents_skills_dir(root: &Path) -> PathBuf {
    root.join(".agents").join("skills")
}

/// Returns all Top 5 tools that scan `<project>/.agents/skills`.
pub fn project_shared_agents_consumers() -> Vec<ToolTarget> {
    TOP5_ADAPTERS
        .iter()
        .filter(|a| a.supports_shared_agents_dir)
        .map(|a| a.target)
        .collect()
}

/// Returns all Top 5 tools that scan `~/.agents/skills` globally.
pub fn global_shared_agents_consumers() -> Vec<ToolTarget> {
    TOP5_ADAPTERS
        .iter()
        .filter(|a| a.additional_global_scan_dirs.contains(&".agents/skills"))
        .map(|a| a.target)
        .collect()
}

/// Additional global scan directory discovered during Takeover mode (e.g. `~/.agents/skills`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TakeoverAdditionalDir {
    pub label: String,
    pub skills_dir: PathBuf,
    pub is_shared: bool,
    pub owner_tools: Vec<ToolTarget>,
}

/// Resolves deduplicated global `additional_scan_dirs` (such as `<user_home>/.agents/skills/`
/// for Codex / Antigravity / Grok Build / Gemini CLI) for Takeover scanning.
pub fn resolve_takeover_additional_global_dirs(
    user_home: &Path,
    targets: &[ToolTarget],
) -> Vec<TakeoverAdditionalDir> {
    let unique = dedup_targets(targets);
    let mut by_dir: std::collections::BTreeMap<PathBuf, (String, bool, Vec<ToolTarget>)> =
        std::collections::BTreeMap::new();

    for target in unique {
        let adapter = adapter_for(target);
        for rel in adapter.additional_global_scan_dirs {
            let dir = join_posix(user_home, rel);
            let is_shared = is_shared_agents_dir_path(&dir);
            let label = if is_shared {
                "agents-shared".to_string()
            } else {
                format!("{}-extra", adapter.key)
            };
            let entry = by_dir
                .entry(dir)
                .or_insert_with(|| (label, is_shared, Vec::new()));
            if !entry.2.contains(&target) {
                entry.2.push(target);
            }
        }
    }

    by_dir
        .into_iter()
        .map(|(skills_dir, (label, is_shared, owner_tools))| TakeoverAdditionalDir {
            label,
            skills_dir,
            is_shared,
            owner_tools,
        })
        .collect()
}

/// Concrete deduplicated write destination resolved by the adapter layer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedTargetDir {
    pub primary_tool: ToolTarget,
    pub owner_tools: Vec<ToolTarget>,
    pub skills_dir: PathBuf,
    /// POSIX relative path inside `project_root` (present for project scope, `None` for global).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rel_skills_dir: Option<String>,
    /// True when this target directory is a cross-tool shared directory (e.g. `.agents/skills`).
    pub is_shared: bool,
    /// All known host tools affected by writes/deletes in this directory.
    pub affected_tools: Vec<ToolTarget>,
}

/// Structured shared-directory impact descriptor surfaced in warnings or `E_SHARED_DIR_IMPACT`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedDirImpact {
    pub shared_dir: String,
    pub affected_tools: Vec<String>,
    pub existing_owners: Vec<String>,
}

fn dedup_targets(targets: &[ToolTarget]) -> Vec<ToolTarget> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for &t in targets {
        if seen.insert(t) {
            out.push(t);
        }
    }
    out
}

/// Resolves global write destinations under an explicit `user_home`.
/// Each Top 5 tool writes to its native global skills directory (`~/.claude/skills`,
/// `~/.codex/skills`, `~/.gemini/config/skills`, `~/.cursor/skills`, `~/.gemini/skills`).
pub fn resolve_global_write_targets(
    user_home: &Path,
    targets: &[ToolTarget],
) -> Vec<ResolvedTargetDir> {
    let unique = dedup_targets(targets);
    unique
        .into_iter()
        .map(|target| {
            let adapter = adapter_for(target);
            ResolvedTargetDir {
                primary_tool: target,
                owner_tools: vec![target],
                skills_dir: adapter.global_skills_dir(user_home),
                rel_skills_dir: None,
                is_shared: false,
                affected_tools: vec![target],
            }
        })
        .collect()
}

/// Resolves project-level write destinations with multi-tool `.agents/skills/` deduplication:
/// - When 2+ `.agents/skills`-capable tools coexist (Codex, Antigravity, Grok Build, Gemini CLI),
///   writes a SINGLE deduplicated copy into `<project>/.agents/skills`.
/// - When Codex or Antigravity is selected alone, writes to `<project>/.agents/skills`.
/// - When Grok Build or Gemini CLI is selected alone (no other shared-capable tool), writes to
///   its native project path (`.cursor/skills` or `.gemini/skills`).
/// - Claude Code ALWAYS writes separately to `<project>/.claude/skills`.
pub fn resolve_project_write_targets(
    project_root: &Path,
    targets: &[ToolTarget],
) -> Vec<ResolvedTargetDir> {
    let unique = dedup_targets(targets);
    let mut out = Vec::new();
    let mut shared_capable = Vec::new();

    for target in unique {
        let adapter = adapter_for(target);
        if adapter.supports_shared_agents_dir {
            shared_capable.push(target);
        } else {
            out.push(ResolvedTargetDir {
                primary_tool: target,
                owner_tools: vec![target],
                skills_dir: adapter.project_native_skills_dir(project_root),
                rel_skills_dir: Some(adapter.project_native_rel_dir.to_string()),
                is_shared: false,
                affected_tools: vec![target],
            });
        }
    }

    if shared_capable.len() == 1 {
        let only = shared_capable[0];
        let adapter = adapter_for(only);
        if adapter.project_native_rel_dir == ".agents/skills" {
            out.push(ResolvedTargetDir {
                primary_tool: only,
                owner_tools: vec![only],
                skills_dir: shared_agents_skills_dir(project_root),
                rel_skills_dir: Some(".agents/skills".to_string()),
                is_shared: true,
                affected_tools: project_shared_agents_consumers(),
            });
        } else {
            out.push(ResolvedTargetDir {
                primary_tool: only,
                owner_tools: vec![only],
                skills_dir: adapter.project_native_skills_dir(project_root),
                rel_skills_dir: Some(adapter.project_native_rel_dir.to_string()),
                is_shared: false,
                affected_tools: vec![only],
            });
        }
    } else if shared_capable.len() >= 2 {
        out.push(ResolvedTargetDir {
            primary_tool: shared_capable[0],
            owner_tools: shared_capable,
            skills_dir: shared_agents_skills_dir(project_root),
            rel_skills_dir: Some(".agents/skills".to_string()),
            is_shared: true,
            affected_tools: project_shared_agents_consumers(),
        });
    }

    out
}

/// Checks whether a directory path represents a cross-tool shared `.agents/skills` directory.
pub fn is_shared_agents_dir_path(dir: &Path) -> bool {
    let mut comps = dir.components().rev();
    let last = comps.next().and_then(|c| c.as_os_str().to_str());
    let prev = comps.next().and_then(|c| c.as_os_str().to_str());
    matches!((prev, last), (Some(".agents"), Some("skills")))
}

/// Evaluates whether mutating `skills_dir` triggers `E_SHARED_DIR_IMPACT`.
/// Returns `Ok(Some(impact))` when the directory is shared and `shared_confirmed == true` (or for dry-run reporting),
/// `Err(E_SHARED_DIR_IMPACT)` when `shared_confirmed == false` and enforcement is requested,
/// or `Ok(None)` when the directory is single-tool private.
pub fn check_shared_dir_impact(
    skills_dir: &Path,
    scope: DeployScope,
    artifact_name: Option<&str>,
    db: &StateDb,
    enforce: bool,
    shared_confirmed: bool,
) -> Result<Option<SharedDirImpact>> {
    let shared_dir_str = skills_dir.to_string_lossy().into_owned();
    let existing_owners: Vec<String> = if let Some(name) = artifact_name {
        db.list_shared_dir_owners(&shared_dir_str, name)?
            .into_iter()
            .map(|o| o.owner_tool)
            .collect()
    } else {
        Vec::new()
    };

    let is_shared = is_shared_agents_dir_path(skills_dir) || existing_owners.len() > 1;
    if !is_shared {
        return Ok(None);
    }

    let mut affected: BTreeSet<String> = match scope {
        DeployScope::Project => project_shared_agents_consumers()
            .into_iter()
            .map(|t| t.as_str().to_string())
            .collect(),
        DeployScope::Global => global_shared_agents_consumers()
            .into_iter()
            .map(|t| t.as_str().to_string())
            .collect(),
    };
    for owner in &existing_owners {
        affected.insert(owner.clone());
    }
    let affected_vec: Vec<String> = affected.into_iter().collect();

    if enforce && !shared_confirmed {
        return Err(AppError::shared_dir_impact(
            format!(
                "Mutating shared directory '{}' affects multiple tools: {}",
                shared_dir_str,
                affected_vec.join(", ")
            ),
            &affected_vec,
            &shared_dir_str,
        ));
    }

    Ok(Some(SharedDirImpact {
        shared_dir: shared_dir_str,
        affected_tools: affected_vec,
        existing_owners,
    }))
}

/// Registers ownership claims in `StateDb::shared_dir_owners` for all `owner_tools` of a shared directory.
pub fn register_shared_owners(
    db: &StateDb,
    skills_dir: &Path,
    artifact_name: &str,
    owner_tools: &[ToolTarget],
    scope: DeployScope,
    project_root: &str,
) -> Result<()> {
    if !is_shared_agents_dir_path(skills_dir) && owner_tools.len() <= 1 {
        return Ok(());
    }
    let shared_dir = skills_dir.to_string_lossy().into_owned();
    let now = Utc::now().to_rfc3339();
    for tool in owner_tools {
        db.add_shared_dir_owner(&SharedDirOwner {
            shared_dir: shared_dir.clone(),
            artifact_name: artifact_name.to_string(),
            owner_tool: tool.as_str().to_string(),
            scope: scope.as_str().to_string(),
            project_root: project_root.to_string(),
            registered_at: now.clone(),
        })?;
    }
    Ok(())
}

/// Releases ownership claims for `owner_tools` in `StateDb::shared_dir_owners` and returns
/// the remaining reference count. Callers MUST NOT delete the artifact on disk if `remaining > 0`.
pub fn release_shared_owners_and_refcount(
    db: &StateDb,
    skills_dir: &Path,
    artifact_name: &str,
    owner_tools: &[ToolTarget],
    scope: DeployScope,
    project_root: &str,
) -> Result<usize> {
    let shared_dir = skills_dir.to_string_lossy().into_owned();
    for tool in owner_tools {
        db.remove_shared_dir_owner(
            &shared_dir,
            artifact_name,
            tool.as_str(),
            scope.as_str(),
            project_root,
        )?;
    }
    db.shared_dir_refcount(&shared_dir, artifact_name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorCode;
    use tempfile::TempDir;

    #[test]
    fn top5_global_paths_respect_explicit_user_home() {
        let tmp = TempDir::new().unwrap();
        let home = tmp.path();

        assert_eq!(
            adapter_for(ToolTarget::ClaudeCode).global_skills_dir(home),
            home.join(".claude/skills")
        );
        assert_eq!(
            adapter_for(ToolTarget::Codex).global_skills_dir(home),
            home.join(".codex/skills")
        );
        assert_eq!(
            adapter_for(ToolTarget::Antigravity).global_skills_dir(home),
            home.join(".gemini/config/skills")
        );
        assert_eq!(
            adapter_for(ToolTarget::GrokBuild).global_skills_dir(home),
            home.join(".cursor/skills")
        );
        assert_eq!(
            adapter_for(ToolTarget::GeminiCli).global_skills_dir(home),
            home.join(".gemini/skills")
        );
    }

    #[test]
    fn project_targets_deduplicate_shared_agents_skills_dir() {
        let tmp = TempDir::new().unwrap();
        let repo = tmp.path();

        // All 5 tools -> 2 physical directories: .claude/skills + 1 deduplicated .agents/skills
        let resolved = resolve_project_write_targets(repo, &ToolTarget::all());
        assert_eq!(resolved.len(), 2);

        let claude = resolved
            .iter()
            .find(|r| r.primary_tool == ToolTarget::ClaudeCode)
            .unwrap();
        assert_eq!(claude.skills_dir, repo.join(".claude/skills"));
        assert!(!claude.is_shared);

        let shared = resolved
            .iter()
            .find(|r| r.skills_dir == repo.join(".agents/skills"))
            .unwrap();
        assert!(shared.is_shared);
        assert_eq!(
            shared.owner_tools,
            vec![
                ToolTarget::Codex,
                ToolTarget::Antigravity,
                ToolTarget::GrokBuild,
                ToolTarget::GeminiCli
            ]
        );

        // Single Grok Build -> native .cursor/skills (not shared)
        let grok_only = resolve_project_write_targets(repo, &[ToolTarget::GrokBuild]);
        assert_eq!(grok_only.len(), 1);
        assert_eq!(grok_only[0].skills_dir, repo.join(".cursor/skills"));
        assert!(!grok_only[0].is_shared);

        // Single Gemini CLI -> native .gemini/skills (not shared)
        let gemini_only = resolve_project_write_targets(repo, &[ToolTarget::GeminiCli]);
        assert_eq!(gemini_only.len(), 1);
        assert_eq!(gemini_only[0].skills_dir, repo.join(".gemini/skills"));
        assert!(!gemini_only[0].is_shared);
    }

    #[test]
    fn shared_dir_impact_gate_and_refcount_protection() {
        let tmp = TempDir::new().unwrap();
        let db = StateDb::open_in_memory().unwrap();
        let shared_dir = tmp.path().join(".agents/skills");

        // Enforced without shared=true -> E_SHARED_DIR_IMPACT with affected_tools payload
        let err = check_shared_dir_impact(
            &shared_dir,
            DeployScope::Project,
            Some("scene-frontend"),
            &db,
            true,
            false,
        )
        .unwrap_err();
        assert_eq!(err.code(), ErrorCode::E_SHARED_DIR_IMPACT);
        let details = err.details().unwrap();
        let affected = details["affected_tools"].as_array().unwrap();
        assert!(affected.len() >= 4);

        // With shared=true -> allowed and returns impact descriptor
        let impact = check_shared_dir_impact(
            &shared_dir,
            DeployScope::Project,
            Some("scene-frontend"),
            &db,
            true,
            true,
        )
        .unwrap()
        .unwrap();
        assert!(impact.affected_tools.contains(&"codex".to_string()));
        assert!(impact.affected_tools.contains(&"antigravity".to_string()));

        // Refcount protects shared artifact while another tool still owns it
        register_shared_owners(
            &db,
            &shared_dir,
            "scene-frontend",
            &[ToolTarget::Codex, ToolTarget::Antigravity],
            DeployScope::Project,
            "/repo",
        )
        .unwrap();

        let rem1 = release_shared_owners_and_refcount(
            &db,
            &shared_dir,
            "scene-frontend",
            &[ToolTarget::Codex],
            DeployScope::Project,
            "/repo",
        )
        .unwrap();
        assert_eq!(rem1, 1);

        let rem2 = release_shared_owners_and_refcount(
            &db,
            &shared_dir,
            "scene-frontend",
            &[ToolTarget::Antigravity],
            DeployScope::Project,
            "/repo",
        )
        .unwrap();
        assert_eq!(rem2, 0);
    }

    #[test]
    fn takeover_additional_global_dirs_covers_shared_agents_and_skips_claude() {
        let tmp = TempDir::new().unwrap();
        let home = tmp.path();

        // Claude Code has no additional global scan dirs
        assert!(resolve_takeover_additional_global_dirs(home, &[ToolTarget::ClaudeCode]).is_empty());

        // Codex + Antigravity + Gemini CLI deduplicate to a single shared `~/.agents/skills`
        let extra = resolve_takeover_additional_global_dirs(
            home,
            &[
                ToolTarget::ClaudeCode,
                ToolTarget::Codex,
                ToolTarget::Antigravity,
                ToolTarget::GeminiCli,
            ],
        );
        assert_eq!(extra.len(), 1);
        assert_eq!(extra[0].skills_dir, home.join(".agents/skills"));
        assert_eq!(extra[0].label, "agents-shared");
        assert!(extra[0].is_shared);
        assert_eq!(
            extra[0].owner_tools,
            vec![
                ToolTarget::Codex,
                ToolTarget::Antigravity,
                ToolTarget::GeminiCli
            ]
        );

        // global_shared_agents_consumers includes all 4 tools
        let consumers = global_shared_agents_consumers();
        assert!(consumers.contains(&ToolTarget::Codex));
        assert!(consumers.contains(&ToolTarget::Antigravity));
        assert!(consumers.contains(&ToolTarget::GrokBuild));
        assert!(consumers.contains(&ToolTarget::GeminiCli));
        assert!(!consumers.contains(&ToolTarget::ClaudeCode));
    }
}
