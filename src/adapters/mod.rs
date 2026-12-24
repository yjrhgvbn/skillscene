pub mod registry;
pub mod sync_engine;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use chrono::Utc;
use serde::{Deserialize, Serialize};

use crate::error::{AppError, Result};
use crate::schema::ToolTarget;
use crate::store::{SharedDirOwner, StateDb};

pub use registry::{DetectedToolInfo, ToolRegistry, ToolSpec};
pub use sync_engine::{
    backup_to_kept_copies, backup_to_kept_copies_in_batch, commit_staged_dir,
    commit_staged_dir_with_backup, decide_sync_mode, ensure_dst_not_inside_src,
    has_escaping_symlinks, inspect_target_state, remove_deployed_artifact,
    remove_deployed_artifact_with_backup, remove_takeover_entry, sync_skill_dir,
    sync_skill_dir_with_backup, verify_replace_policy, ArtifactTier, BackupTarget, DeployScope,
    EffectiveSyncMode, RemoveOutcome, ReplacePolicy, SamePartitionStaging, SyncModeContext,
    SyncOutcome, TakeoverRemoveOutcome, TargetState,
};

/// Convenience alias returning the default built-in registry (all 57 built-in AI tools).
pub fn builtin_registry() -> ToolRegistry {
    ToolRegistry::builtins()
}

/// Returns the built-in `ToolSpec` descriptor for `target`, if built-in.
pub fn adapter_for(target: &ToolTarget) -> Option<ToolSpec> {
    ToolRegistry::builtins().get(target).cloned()
}

/// Returns all built-in tool descriptors (57 tools: 50 Coding + 7 Assistant).
pub fn all_adapters() -> Vec<ToolSpec> {
    ToolRegistry::builtins().all().to_vec()
}

/// Detects which built-in tools are installed under an explicit `user_home`.
pub fn detect_installed_tools(user_home: &Path) -> Vec<DetectedToolInfo> {
    ToolRegistry::builtins().detect_installed_tools(user_home)
}

/// Returns `<root>/.agents/skills` (cross-agent shared directory).
pub fn shared_agents_skills_dir(root: &Path) -> PathBuf {
    root.join(".agents").join("skills")
}

/// Returns all built-in tools that scan `<project>/.agents/skills`.
pub fn project_shared_agents_consumers() -> Vec<ToolTarget> {
    ToolRegistry::builtins().project_shared_agents_consumers()
}

/// Returns all built-in tools that scan `~/.agents/skills` globally.
pub fn global_shared_agents_consumers() -> Vec<ToolTarget> {
    ToolRegistry::builtins().global_shared_agents_consumers()
}

/// Additional global scan directory discovered during Takeover mode (e.g. `~/.agents/skills`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TakeoverAdditionalDir {
    pub label: String,
    pub skills_dir: PathBuf,
    pub is_shared: bool,
    pub owner_tools: Vec<ToolTarget>,
}

/// Resolves deduplicated global `additional_scan_dirs` (such as `<user_home>/.agents/skills/`)
/// for Takeover scanning using the built-in registry.
pub fn resolve_takeover_additional_global_dirs(
    user_home: &Path,
    targets: &[ToolTarget],
) -> Vec<TakeoverAdditionalDir> {
    ToolRegistry::builtins().resolve_takeover_additional_global_dirs(user_home, targets)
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

/// Resolves global write destinations under an explicit `user_home` using the built-in registry.
pub fn resolve_global_write_targets(
    user_home: &Path,
    targets: &[ToolTarget],
) -> Result<Vec<ResolvedTargetDir>> {
    ToolRegistry::builtins().resolve_global_write_targets(user_home, targets)
}

/// Resolves project-level write destinations with multi-tool `.agents/skills/` deduplication
/// using the built-in registry.
pub fn resolve_project_write_targets(
    project_root: &Path,
    targets: &[ToolTarget],
) -> Result<Vec<ResolvedTargetDir>> {
    ToolRegistry::builtins().resolve_project_write_targets(project_root, targets)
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
            adapter_for(&ToolTarget::claude_code())
                .unwrap()
                .global_skills_dir(home),
            home.join(".claude/skills")
        );
        assert_eq!(
            adapter_for(&ToolTarget::codex())
                .unwrap()
                .global_skills_dir(home),
            home.join(".codex/skills")
        );
        assert_eq!(
            adapter_for(&ToolTarget::antigravity())
                .unwrap()
                .global_skills_dir(home),
            home.join(".gemini/config/skills")
        );
        assert_eq!(
            adapter_for(&ToolTarget::grok_build())
                .unwrap()
                .global_skills_dir(home),
            home.join(".cursor/skills")
        );
        assert_eq!(
            adapter_for(&ToolTarget::gemini_cli())
                .unwrap()
                .global_skills_dir(home),
            home.join(".gemini/skills")
        );
    }

    #[test]
    fn project_targets_deduplicate_shared_agents_skills_dir() {
        let tmp = TempDir::new().unwrap();
        let repo = tmp.path();

        // All Top 5 tools -> 2 physical directories: .claude/skills + 1 deduplicated .agents/skills
        let resolved = resolve_project_write_targets(repo, &ToolTarget::all()).unwrap();
        assert_eq!(resolved.len(), 2);

        let claude = resolved
            .iter()
            .find(|r| r.primary_tool == ToolTarget::claude_code())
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
                ToolTarget::codex(),
                ToolTarget::antigravity(),
                ToolTarget::grok_build(),
                ToolTarget::gemini_cli()
            ]
        );

        // Single Grok Build -> native .cursor/skills (not shared)
        let grok_only =
            resolve_project_write_targets(repo, &[ToolTarget::grok_build()]).unwrap();
        assert_eq!(grok_only.len(), 1);
        assert_eq!(grok_only[0].skills_dir, repo.join(".cursor/skills"));
        assert!(!grok_only[0].is_shared);

        // Single Gemini CLI -> native .gemini/skills (not shared)
        let gemini_only =
            resolve_project_write_targets(repo, &[ToolTarget::gemini_cli()]).unwrap();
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
        assert!(affected.len() >= 10);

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
        assert!(impact.affected_tools.contains(&"opencode".to_string()));

        // Refcount protects shared artifact while another tool still owns it
        register_shared_owners(
            &db,
            &shared_dir,
            "scene-frontend",
            &[ToolTarget::codex(), ToolTarget::antigravity()],
            DeployScope::Project,
            "/repo",
        )
        .unwrap();

        let rem1 = release_shared_owners_and_refcount(
            &db,
            &shared_dir,
            "scene-frontend",
            &[ToolTarget::codex()],
            DeployScope::Project,
            "/repo",
        )
        .unwrap();
        assert_eq!(rem1, 1);

        let rem2 = release_shared_owners_and_refcount(
            &db,
            &shared_dir,
            "scene-frontend",
            &[ToolTarget::antigravity()],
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
        assert!(
            resolve_takeover_additional_global_dirs(home, &[ToolTarget::claude_code()]).is_empty()
        );

        // Codex + Antigravity + Gemini CLI + OpenCode deduplicate to a single shared `~/.agents/skills`
        let extra = resolve_takeover_additional_global_dirs(
            home,
            &[
                ToolTarget::claude_code(),
                ToolTarget::codex(),
                ToolTarget::antigravity(),
                ToolTarget::gemini_cli(),
                ToolTarget::parse("opencode").unwrap(),
            ],
        );
        assert_eq!(extra.len(), 1);
        assert_eq!(extra[0].skills_dir, home.join(".agents/skills"));
        assert_eq!(extra[0].label, "agents-shared");
        assert!(extra[0].is_shared);
        assert_eq!(
            extra[0].owner_tools,
            vec![
                ToolTarget::codex(),
                ToolTarget::antigravity(),
                ToolTarget::gemini_cli(),
                ToolTarget::parse("opencode").unwrap(),
            ]
        );

        // global_shared_agents_consumers includes all shared readers and excludes Claude Code
        let consumers = global_shared_agents_consumers();
        assert!(consumers.contains(&ToolTarget::codex()));
        assert!(consumers.contains(&ToolTarget::antigravity()));
        assert!(consumers.contains(&ToolTarget::grok_build()));
        assert!(consumers.contains(&ToolTarget::gemini_cli()));
        assert!(consumers.contains(&ToolTarget::parse("cline").unwrap()));
        assert!(consumers.contains(&ToolTarget::parse("warp").unwrap()));
        assert!(consumers.contains(&ToolTarget::parse("opencode").unwrap()));
        assert!(consumers.contains(&ToolTarget::parse("github-copilot").unwrap()));
        assert!(!consumers.contains(&ToolTarget::claude_code()));
    }
}
