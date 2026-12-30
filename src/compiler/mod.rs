pub mod agents_md;
pub mod git_exclude;
pub mod planner;
pub mod tier1;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static COMPILE_PREVIEW_SEQ: AtomicU64 = AtomicU64::new(0);

use chrono::Utc;
use serde::{Deserialize, Serialize};

use crate::adapters::{
    check_shared_dir_impact, commit_staged_dir_with_backup, decide_sync_mode,
    ensure_dst_not_inside_src, has_escaping_symlinks, inspect_target_state, register_shared_owners,
    release_shared_owners_and_refcount, remove_deployed_artifact,
    remove_deployed_artifact_with_backup, remove_takeover_entry, resolve_global_write_targets,
    resolve_project_write_targets, sync_skill_dir_with_backup, verify_replace_policy, ArtifactTier,
    BackupTarget, DeployScope, EffectiveSyncMode, ReplacePolicy, ResolvedTargetDir,
    SamePartitionStaging, SyncModeContext, TargetState, ToolRegistry,
};
use crate::compiler::agents_md::{
    clean_agents_md_anchors, sync_agents_md_anchors, AgentsMdResult, AnchorSceneSummary,
};
use crate::compiler::git_exclude::{sync_git_exclude, GitExcludeResult};
use crate::compiler::planner::{
    build_compile_plan, build_lockfile_from_plan, CompileScope, PlanRequest, PlannedDirectSkill,
    PlannedScene, PlannedTier0Stub, ResolvedMountMode, ScopePlan,
};
use crate::compiler::tier1::{
    materialize_scene_into, materialize_tier0_stub_into, render_scene_entry_skill_md,
    PathRewriteTarget, BYTES_PER_SCENE_BODY_KB,
};
use crate::error::{AppError, Result};
use crate::schema::{
    GitStrategy, Lockfile, ProjectConfig, RiskLevel, SceneMountMode, SkillCapability, SyncMode,
    ToolTarget, TriggerMode,
};
use crate::store::{
    create_snapshot, hash_directory, CreateSnapshotRequest, DeploymentRecord, KeptCopyRef,
    ProcessLock, SkillScenePaths, StateDb,
};

pub use agents_md::{
    FORBIDDEN_CODEX_OVERRIDE_FILE, MANAGED_BLOCK_BEGIN_PREFIX, MANAGED_BLOCK_END,
};
pub use git_exclude::{
    is_file_git_tracked, resolve_git_common_dir, GIT_EXCLUDE_BEGIN, GIT_EXCLUDE_END,
};
pub use planner::{
    build_compile_plan as plan_compile, build_lockfile_from_plan as lockfile_from_plan,
    format_stub_description, CompilePlan, PlannedSceneMember, PlannedSkillSource,
    PlannedTier0Stub as CompilerPlannedTier0Stub, ResolvedMountMode as SceneResolvedMountMode,
};
pub use tier1::{
    materialize_tier0_stub_into as build_tier0_stub_into, rewrite_stub_frontmatter_description,
    ManagedManifest, MaterializedScene, MaterializedStub,
    PathRewriteTarget as Tier1PathRewriteTarget, COMPILER_VERSION, MANAGED_MANIFEST_FILE,
};

/// Options controlling `compile(...)`.
#[derive(Debug, Clone, Default)]
pub struct CompileOptions {
    pub scope: CompileScope,
    pub project_root: Option<PathBuf>,
    pub user_home: PathBuf,
    pub targets: Option<Vec<ToolTarget>>,
    pub dry_run: bool,
    pub check: bool,
    pub force: bool,
    pub shared: bool,
    pub allow_downgrade: bool,
    pub write_lockfile: bool,
    pub takeover: bool,
}

/// Options controlling `clean(...)`.
#[derive(Debug, Clone)]
pub struct CleanOptions {
    pub scope: CompileScope,
    pub project_root: Option<PathBuf>,
    pub user_home: PathBuf,
    pub targets: Option<Vec<ToolTarget>>,
    pub dry_run: bool,
    pub force: bool,
    pub shared: bool,
}

/// Single deployment or removal action reported in `CompileReport` / `CleanReport`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppliedAction {
    pub scope: DeployScope,
    pub primary_tool: ToolTarget,
    pub owner_tools: Vec<ToolTarget>,
    pub target_path: PathBuf,
    pub artifact_name: String,
    pub tier: String,
    pub sync_mode: EffectiveSyncMode,
    /// `"create" | "update" | "unchanged" | "remove" | "retained_shared"`
    pub action: String,
    pub content_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kept_copy: Option<KeptCopyRef>,
}

/// Drift finding emitted by `compile(..., check = true)` for CI verification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriftItem {
    /// `"missing_artifact" | "modified_artifact" | "stale_artifact" | "lockfile_drift" | "agents_md_drift" | "git_exclude_drift"`
    pub kind: String,
    pub path: String,
    pub detail: String,
}

/// Single unmanaged or legacy entry removed (or previewed for removal) by Takeover mode.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TakeoverAction {
    pub path: PathBuf,
    pub entry_name: String,
    /// `"symlink" | "directory" | "file"`
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symlink_target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup_path: Option<String>,
    /// `"primary" | "additional_scan_dir"`
    pub source_dir_role: String,
}

/// Complete machine-readable report returned by `compile(...)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompileReport {
    pub scope: CompileScope,
    pub dry_run: bool,
    pub check: bool,
    pub in_sync: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_id: Option<String>,
    pub actions: Vec<AppliedAction>,
    pub removed: Vec<AppliedAction>,
    #[serde(default)]
    pub takeover_removed: Vec<TakeoverAction>,
    pub drift: Vec<DriftItem>,
    pub agents_md_changes: Vec<AgentsMdResult>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_exclude: Option<GitExcludeResult>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lockfile_path: Option<PathBuf>,
    pub lockfile_updated: bool,
    pub kept_copies: Vec<KeptCopyRef>,
    pub warnings: Vec<String>,
    pub next_actions: Vec<String>,
}

/// Complete machine-readable report returned by `clean(...)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CleanReport {
    pub scope: CompileScope,
    pub dry_run: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_id: Option<String>,
    pub removed: Vec<AppliedAction>,
    pub retained_shared: Vec<AppliedAction>,
    pub agents_md_changes: Vec<AgentsMdResult>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_exclude: Option<GitExcludeResult>,
    pub kept_copies: Vec<KeptCopyRef>,
    pub warnings: Vec<String>,
}

/// Member summary included in `ScenePreview` for CLI/Web UI inspection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScenePreviewMember {
    pub skill_id: String,
    pub requested_mount: SceneMountMode,
    pub resolved_mount: ResolvedMountMode,
    pub capabilities: Vec<SkillCapability>,
    pub risk_level: RiskLevel,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub use_when: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stub_description: Option<String>,
}

/// Real-time read-only compilation preview of a single Tier 1 scene (shared by CLI & Web UI).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScenePreview {
    pub scene_id: String,
    pub artifact_name: String,
    pub scope: DeployScope,
    pub target: ToolTarget,
    pub trigger_mode: TriggerMode,
    pub description: String,
    pub description_chars: usize,
    pub description_bytes: usize,
    pub codex_warn_bytes: usize,
    pub rendered_skill_md: String,
    pub entry_body_bytes: usize,
    pub max_body_bytes: usize,
    pub members: Vec<ScenePreviewMember>,
    pub inline_count: usize,
    pub stub_count: usize,
    pub direct_ref_count: usize,
    pub warnings: Vec<String>,
}

/// Parameters for `preview_scene(...)`.
#[derive(Debug, Clone)]
pub struct ScenePreviewRequest<'a> {
    pub scene_id: &'a str,
    pub scope: CompileScope,
    pub project_root: Option<&'a Path>,
    pub user_home: &'a Path,
    pub target: Option<ToolTarget>,
    pub allow_downgrade: bool,
}

type ArtifactGroupKey = (String, String, PathBuf, String);
type CleanGroupMap = std::collections::BTreeMap<ArtifactGroupKey, Vec<(DeployScope, DeploymentRecord)>>;

/// Internal unit of work prepared for one `(ResolvedTargetDir, artifact_name)` pair.
struct PreparedWrite<'a> {
    scope: DeployScope,
    project_root_str: String,
    resolved: &'a ResolvedTargetDir,
    artifact_name: String,
    target_path: PathBuf,
    tier: ArtifactTier,
    mode: EffectiveSyncMode,
    policy: ReplacePolicy,
    source_skill_id: Option<String>,
    scene_id: Option<String>,
    expected_source: Option<PathBuf>,
    expected_hash: String,
    direct_skill: Option<&'a PlannedDirectSkill>,
    tier0_stub: Option<&'a PlannedTier0Stub>,
    scene: Option<&'a PlannedScene>,
    rewrite_target: Option<PathRewriteTarget>,
    budget_guard: crate::schema::BudgetGuard,
}

/// Internal unit of work for removing a previously deployed stale artifact.
struct PreparedStaleRemoval {
    scope: DeployScope,
    project_root_str: String,
    record: DeploymentRecord,
    target_path: PathBuf,
    skills_dir: PathBuf,
    tool: ToolTarget,
    policy: ReplacePolicy,
}

/// Internal unit of work for cleaning an unmanaged/legacy entry in Takeover mode.
struct PreparedTakeoverRemoval {
    scope: DeployScope,
    skills_dir: PathBuf,
    label: String,
    source_dir_role: &'static str,
    path: PathBuf,
    entry_name: String,
    kind: &'static str,
    symlink_target: Option<String>,
}

fn find_recorded_deployment<'a>(
    existing: &'a [DeploymentRecord],
    resolved: &ResolvedTargetDir,
    artifact_name: &str,
) -> Option<&'a DeploymentRecord> {
    let target_dir_str = resolved.skills_dir.to_string_lossy();
    existing.iter().find(|d| {
        d.artifact_name == artifact_name
            && d.target_dir == target_dir_str.as_ref()
    })
}

fn build_replace_policy(
    recorded: Option<&DeploymentRecord>,
    force: bool,
) -> ReplacePolicy {
    if force {
        return ReplacePolicy::UserConfirmed;
    }
    match recorded {
        Some(dep) => match EffectiveSyncMode::parse(&dep.sync_mode) {
            Some(mode) => ReplacePolicy::Recorded {
                mode,
                content_hash: dep.content_sha256.clone(),
            },
            None => ReplacePolicy::NoClobber,
        },
        None => ReplacePolicy::NoClobber,
    }
}

fn rewrite_target_cache_key(rt: &PathRewriteTarget) -> String {
    match rt {
        PathRewriteTarget::ClaudeSkillDir => "claude".to_string(),
        PathRewriteTarget::ProjectRelative {
            rel_skills_dir,
            artifact_name,
        } => format!("proj:{rel_skills_dir}/{artifact_name}"),
        PathRewriteTarget::GlobalRelative { abs_scene_dir } => {
            format!("global:{}", abs_scene_dir.display())
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn prepare_artifact_set_writes<'a>(
    scope: DeployScope,
    project_root_str: &str,
    sync_mode: SyncMode,
    git_strategy: GitStrategy,
    strict_sandbox: bool,
    budget_guard: &crate::schema::BudgetGuard,
    targets: &'a [ResolvedTargetDir],
    direct_skills: &'a [PlannedDirectSkill],
    tier0_stubs: &'a [PlannedTier0Stub],
    scenes: &'a [PlannedScene],
    registry: &ToolRegistry,
    existing_deployments: &[DeploymentRecord],
    effective_force: bool,
    preview_root: &Path,
    stub_hash_cache: &mut BTreeMap<String, String>,
    scene_hash_cache: &mut BTreeMap<(String, String), String>,
    planned_keys: &mut BTreeSet<(String, String, String)>,
    writes: &mut Vec<PreparedWrite<'a>>,
    warnings: &mut Vec<String>,
) -> Result<()> {
    for resolved in targets {
        let target_dir_str = resolved.skills_dir.to_string_lossy().into_owned();

        // Tier 0 direct skills
        for direct in direct_skills {
            let source_dir = direct.source.dir();
            let escaping = has_escaping_symlinks(source_dir)?;
            let effective_mode = if resolved.owner_tools.iter().any(|owner_tool| {
                let supports_symlink = registry
                    .get(owner_tool)
                    .map(|spec| spec.supports_symlink)
                    .unwrap_or(true);
                decide_sync_mode(&SyncModeContext {
                    tier: ArtifactTier::Tier0,
                    target: owner_tool.clone(),
                    scope,
                    configured_mode: sync_mode,
                    git_strategy,
                    strict_sandbox,
                    has_escaping_internal_symlinks: escaping,
                    is_windows: cfg!(windows),
                    supports_symlink,
                }) == EffectiveSyncMode::Copy
            }) {
                EffectiveSyncMode::Copy
            } else {
                EffectiveSyncMode::Symlink
            };

            let target_path = resolved.skills_dir.join(&direct.artifact_name);
            ensure_dst_not_inside_src(source_dir, &target_path)?;

            let recorded =
                find_recorded_deployment(existing_deployments, resolved, &direct.artifact_name);
            let policy = build_replace_policy(recorded, effective_force);

            for tool in &resolved.owner_tools {
                planned_keys.insert((
                    tool.as_str().to_string(),
                    target_dir_str.clone(),
                    direct.artifact_name.clone(),
                ));
            }

            writes.push(PreparedWrite {
                scope,
                project_root_str: project_root_str.to_string(),
                resolved,
                artifact_name: direct.artifact_name.clone(),
                target_path,
                tier: ArtifactTier::Tier0,
                mode: effective_mode,
                policy,
                source_skill_id: direct.source.skill_id().map(ToString::to_string),
                scene_id: None,
                expected_source: Some(source_dir.to_path_buf()),
                expected_hash: direct.content_sha256.clone(),
                direct_skill: Some(direct),
                tier0_stub: None,
                scene: None,
                rewrite_target: None,
                budget_guard: budget_guard.clone(),
            });
        }

        // Tier 0-Stub silent native skills (hash cached across tools: 1 materialization instead of N!)
        for stub in tier0_stubs {
            let target_path = resolved.skills_dir.join(&stub.artifact_name);
            ensure_dst_not_inside_src(&stub.source_dir, &target_path)?;

            let stub_cache_key = format!("{}::{}", stub.skill_id, stub.stub_description);
            let expected_hash = if let Some(cached) = stub_hash_cache.get(&stub_cache_key) {
                cached.clone()
            } else {
                let preview_target = preview_root
                    .join("stub")
                    .join(resolved.primary_tool.as_str())
                    .join(&stub.artifact_name);
                let staging = SamePartitionStaging::create_beside(&preview_target, "stub-preview")?;
                let materialized = materialize_tier0_stub_into(staging.path(), stub)?;
                drop(staging);
                if !materialized.filtered_symlinks.is_empty() {
                    warnings.push(format!(
                        "Filtered {} escaping symlink(s) while materializing Tier 0-Stub '{}'",
                        materialized.filtered_symlinks.len(),
                        stub.skill_id
                    ));
                }
                stub_hash_cache.insert(stub_cache_key, materialized.full_dir_hash.clone());
                materialized.full_dir_hash
            };

            let effective_mode = decide_sync_mode(&SyncModeContext {
                tier: ArtifactTier::Tier0Stub,
                target: resolved.primary_tool.clone(),
                scope,
                configured_mode: sync_mode,
                git_strategy,
                strict_sandbox,
                has_escaping_internal_symlinks: false,
                is_windows: cfg!(windows),
                supports_symlink: false,
            });

            let recorded =
                find_recorded_deployment(existing_deployments, resolved, &stub.artifact_name);
            let policy = build_replace_policy(recorded, effective_force);

            for tool in &resolved.owner_tools {
                planned_keys.insert((
                    tool.as_str().to_string(),
                    target_dir_str.clone(),
                    stub.artifact_name.clone(),
                ));
            }

            writes.push(PreparedWrite {
                scope,
                project_root_str: project_root_str.to_string(),
                resolved,
                artifact_name: stub.artifact_name.clone(),
                target_path,
                tier: ArtifactTier::Tier0Stub,
                mode: effective_mode,
                policy,
                source_skill_id: Some(stub.skill_id.clone()),
                scene_id: Some(stub.referenced_by_scenes.join(",")),
                expected_source: None,
                expected_hash,
                direct_skill: None,
                tier0_stub: Some(stub),
                scene: None,
                rewrite_target: None,
                budget_guard: budget_guard.clone(),
            });
        }

        // Tier 1 materialized scene packages (deduplicated per unique rewrite_target!)
        for scene in scenes {
            let target_path = resolved.skills_dir.join(&scene.artifact_name);
            let rewrite_target =
                PathRewriteTarget::from_resolved(scope, resolved, &scene.artifact_name);
            let scene_cache_key = (
                scene.scene_id.clone(),
                rewrite_target_cache_key(&rewrite_target),
            );

            let expected_hash = if let Some(cached) = scene_hash_cache.get(&scene_cache_key) {
                cached.clone()
            } else {
                let preview_target = preview_root
                    .join(resolved.primary_tool.as_str())
                    .join(&scene.artifact_name);
                let staging = SamePartitionStaging::create_beside(&preview_target, "preview")?;
                let materialized =
                    materialize_scene_into(staging.path(), scene, &rewrite_target, budget_guard)?;
                drop(staging);
                if !materialized.filtered_symlinks.is_empty() {
                    warnings.push(format!(
                        "Filtered {} escaping symlink(s) while materializing scene '{}'",
                        materialized.filtered_symlinks.len(),
                        scene.scene_id
                    ));
                }
                scene_hash_cache.insert(scene_cache_key, materialized.full_dir_hash.clone());
                materialized.full_dir_hash
            };

            let recorded =
                find_recorded_deployment(existing_deployments, resolved, &scene.artifact_name);
            let policy = build_replace_policy(recorded, effective_force);

            for tool in &resolved.owner_tools {
                planned_keys.insert((
                    tool.as_str().to_string(),
                    target_dir_str.clone(),
                    scene.artifact_name.clone(),
                ));
            }

            writes.push(PreparedWrite {
                scope,
                project_root_str: project_root_str.to_string(),
                resolved,
                artifact_name: scene.artifact_name.clone(),
                target_path,
                tier: ArtifactTier::Tier1,
                mode: EffectiveSyncMode::Copy,
                policy,
                source_skill_id: None,
                scene_id: Some(scene.scene_id.clone()),
                expected_source: None,
                expected_hash,
                direct_skill: None,
                tier0_stub: None,
                scene: Some(scene),
                rewrite_target: Some(rewrite_target),
                budget_guard: budget_guard.clone(),
            });
        }
    }
    Ok(())
}

fn prepare_scope_writes<'a>(
    scope_plan: &'a ScopePlan,
    registry: &ToolRegistry,
    existing_deployments: &[DeploymentRecord],
    opts: &CompileOptions,
    preview_root: &Path,
    warnings: &mut Vec<String>,
) -> Result<(Vec<PreparedWrite<'a>>, Vec<PreparedStaleRemoval>)> {
    let effective_force = opts.force || opts.takeover;
    let project_root_str = scope_plan
        .project_root
        .as_deref()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();

    let mut writes = Vec::new();
    let mut planned_keys: BTreeSet<(String, String, String)> = BTreeSet::new();
    let mut stub_hash_cache = BTreeMap::new();
    let mut scene_hash_cache = BTreeMap::new();

    prepare_artifact_set_writes(
        scope_plan.scope,
        &project_root_str,
        scope_plan.sync_mode,
        scope_plan.git_strategy,
        scope_plan.strict_sandbox,
        &scope_plan.budget_guard,
        &scope_plan.targets,
        &scope_plan.direct_skills,
        &scope_plan.tier0_stubs,
        &scope_plan.scenes,
        registry,
        existing_deployments,
        effective_force,
        preview_root,
        &mut stub_hash_cache,
        &mut scene_hash_cache,
        &mut planned_keys,
        &mut writes,
        warnings,
    )?;

    // Subdirectory-scoped placements (`<project>/<subdir>/<tool_skills_dir>/`)
    for sub in &scope_plan.subdir_plans {
        let sub_preview = preview_root.join("subdir").join(sub.rel_path.replace('/', "_"));
        let sub_root_str = sub.subdir_root.to_string_lossy().into_owned();
        prepare_artifact_set_writes(
            scope_plan.scope,
            &sub_root_str,
            scope_plan.sync_mode,
            scope_plan.git_strategy,
            scope_plan.strict_sandbox,
            &scope_plan.budget_guard,
            &sub.targets,
            &sub.direct_skills,
            &sub.tier0_stubs,
            &sub.scenes,
            registry,
            existing_deployments,
            effective_force,
            &sub_preview,
            &mut stub_hash_cache,
            &mut scene_hash_cache,
            &mut planned_keys,
            &mut writes,
            warnings,
        )?;
    }

    // Identify stale deployments belonging to active effective tools that are no longer in the plan
    let active_tool_keys: BTreeSet<&str> = scope_plan
        .effective_tools
        .iter()
        .map(|t| t.as_str())
        .collect();
    let mut stale = Vec::new();
    for dep in existing_deployments {
        if !active_tool_keys.contains(dep.target_tool.as_str()) {
            continue;
        }
        if planned_keys.contains(&(
            dep.target_tool.clone(),
            dep.target_dir.clone(),
            dep.artifact_name.clone(),
        )) {
            continue;
        }
        let Ok(tool) = dep.target_tool.parse::<ToolTarget>() else {
            continue;
        };
        let skills_dir = PathBuf::from(&dep.target_dir);
        let target_path = skills_dir.join(&dep.artifact_name);
        let policy = build_replace_policy(Some(dep), effective_force);
        stale.push(PreparedStaleRemoval {
            scope: scope_plan.scope,
            project_root_str: dep.project_root.clone(),
            record: dep.clone(),
            target_path,
            skills_dir,
            tool,
            policy,
        });
    }

    Ok((writes, stale))
}

fn plan_takeover_removals(
    plan: &CompilePlan,
    registry: &ToolRegistry,
    user_home: &Path,
    all_writes: &[PreparedWrite<'_>],
    all_stale: &[PreparedStaleRemoval],
    warnings: &mut Vec<String>,
    next_actions: &mut Vec<String>,
) -> Result<Vec<PreparedTakeoverRemoval>> {
    let mut skip_names_by_dir: BTreeMap<PathBuf, BTreeSet<String>> = BTreeMap::new();
    for w in all_writes {
        skip_names_by_dir
            .entry(w.resolved.skills_dir.clone())
            .or_default()
            .insert(w.artifact_name.clone());
    }
    for s in all_stale {
        skip_names_by_dir
            .entry(s.skills_dir.clone())
            .or_default()
            .insert(s.record.artifact_name.clone());
    }

    let mut scan_dirs: Vec<(DeployScope, PathBuf, String, &'static str)> = Vec::new();
    let mut seen_dirs: BTreeSet<PathBuf> = BTreeSet::new();

    if let Some(ref g) = plan.global {
        for resolved in &g.targets {
            if seen_dirs.insert(resolved.skills_dir.clone()) {
                let label = if resolved.is_shared {
                    "agents-shared".to_string()
                } else {
                    resolved.primary_tool.as_str().to_string()
                };
                scan_dirs.push((
                    DeployScope::Global,
                    resolved.skills_dir.clone(),
                    label,
                    "primary",
                ));
            }
        }
        for extra in registry.resolve_takeover_additional_global_dirs(user_home, &g.effective_tools) {
            if seen_dirs.insert(extra.skills_dir.clone()) {
                scan_dirs.push((
                    DeployScope::Global,
                    extra.skills_dir,
                    extra.label,
                    "additional_scan_dir",
                ));
            }
        }
    }

    if let Some(ref p) = plan.project {
        for resolved in &p.targets {
            if seen_dirs.insert(resolved.skills_dir.clone()) {
                let label = if resolved.is_shared {
                    "agents-shared".to_string()
                } else {
                    resolved.primary_tool.as_str().to_string()
                };
                scan_dirs.push((
                    DeployScope::Project,
                    resolved.skills_dir.clone(),
                    label,
                    "primary",
                ));
            }
        }
    }

    let mut legacy_skills_manager_paths: Vec<String> = Vec::new();

    // Also inspect planned same-name writes so legacy `.skills-manager` symlinks replaced in-place
    // still surface the dual-manager conflict warning.
    for w in all_writes {
        if let Ok(TargetState::ForeignLink { target }) =
            inspect_target_state(&w.target_path, w.expected_source.as_deref())
        {
            if target.to_string_lossy().contains(".skills-manager") {
                legacy_skills_manager_paths.push(w.target_path.to_string_lossy().into_owned());
            }
        }
    }

    let mut planned = Vec::new();

    for (scope, skills_dir, label, source_dir_role) in scan_dirs {
        let entries_iter = match fs::read_dir(&skills_dir) {
            Ok(iter) => iter,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => return Err(err.into()),
        };

        let mut dir_entries: Vec<(String, PathBuf)> = Vec::new();
        for entry in entries_iter {
            let entry = entry?;
            let entry_name = entry.file_name().to_string_lossy().into_owned();
            dir_entries.push((entry_name, entry.path()));
        }
        dir_entries.sort_by(|a, b| a.0.cmp(&b.0));

        let skip_set = skip_names_by_dir.get(&skills_dir);
        for (entry_name, entry_path) in dir_entries {
            // Strictly immune: never touch dot-prefixed hidden/system entries (e.g. `.system`,
            // `.DS_Store`, `.git`, `.skillscene-managed.json`, `.skillscene-tmp-*`).
            if entry_name.starts_with('.') {
                continue;
            }
            if skip_set.is_some_and(|set| set.contains(&entry_name)) {
                continue;
            }

            let meta = fs::symlink_metadata(&entry_path)?;
            let (kind, symlink_target) = if meta.file_type().is_symlink() {
                let target_str = fs::read_link(&entry_path)?.to_string_lossy().into_owned();
                if target_str.contains(".skills-manager") {
                    legacy_skills_manager_paths
                        .push(entry_path.to_string_lossy().into_owned());
                }
                ("symlink", Some(target_str))
            } else if meta.is_dir() {
                ("directory", None)
            } else {
                ("file", None)
            };

            planned.push(PreparedTakeoverRemoval {
                scope,
                skills_dir: skills_dir.clone(),
                label: label.clone(),
                source_dir_role,
                path: entry_path,
                entry_name,
                kind,
                symlink_target,
            });
        }
    }

    if !legacy_skills_manager_paths.is_empty() {
        warnings.push(format!(
            "Detected {} legacy `.skills-manager` symlink(s) (e.g. '{}'). Disable or uninstall legacy `skills-manager` auto-sync to avoid dual-manager conflicts.",
            legacy_skills_manager_paths.len(),
            legacy_skills_manager_paths[0]
        ));
        next_actions.push(
            "Disable or uninstall legacy `skills-manager` so it does not recreate conflicting symlinks."
                .to_string(),
        );
    }

    Ok(planned)
}

fn detect_write_action(write: &PreparedWrite<'_>) -> Result<String> {
    let state = inspect_target_state(&write.target_path, write.expected_source.as_deref())?;
    match state {
        TargetState::Absent => Ok("create".to_string()),
        TargetState::LinkToSource if write.mode == EffectiveSyncMode::Symlink => {
            Ok("unchanged".to_string())
        }
        TargetState::RealDir if write.mode == EffectiveSyncMode::Copy => {
            if hash_directory(&write.target_path)? == write.expected_hash {
                Ok("unchanged".to_string())
            } else {
                Ok("update".to_string())
            }
        }
        _ => Ok("update".to_string()),
    }
}

fn check_write_drift(write: &PreparedWrite<'_>, drift: &mut Vec<DriftItem>) -> Result<()> {
    let state = inspect_target_state(&write.target_path, write.expected_source.as_deref())?;
    let path_str = write.target_path.to_string_lossy().into_owned();
    match (write.mode, state) {
        (_, TargetState::Absent) => {
            drift.push(DriftItem {
                kind: "missing_artifact".to_string(),
                path: path_str,
                detail: format!(
                    "Expected {} artifact '{}' ({}) is missing on disk",
                    write.tier.as_str(),
                    write.artifact_name,
                    write.mode.as_str()
                ),
            });
        }
        (EffectiveSyncMode::Symlink, TargetState::LinkToSource) => {}
        (EffectiveSyncMode::Symlink, other) => {
            drift.push(DriftItem {
                kind: "modified_artifact".to_string(),
                path: path_str,
                detail: format!(
                    "Expected symlink to source for '{}', found {:?}",
                    write.artifact_name, other
                ),
            });
        }
        (EffectiveSyncMode::Copy, TargetState::RealDir) => {
            let actual_hash = hash_directory(&write.target_path)?;
            if actual_hash != write.expected_hash {
                drift.push(DriftItem {
                    kind: "modified_artifact".to_string(),
                    path: path_str,
                    detail: format!(
                        "Artifact '{}' hash mismatch (expected {}, found {})",
                        write.artifact_name, write.expected_hash, actual_hash
                    ),
                });
            }
        }
        (EffectiveSyncMode::Copy, other) => {
            drift.push(DriftItem {
                kind: "modified_artifact".to_string(),
                path: path_str,
                detail: format!(
                    "Expected materialized copy directory for '{}', found {:?}",
                    write.artifact_name, other
                ),
            });
        }
    }
    Ok(())
}

fn collect_anchor_summaries(scope_plan: &ScopePlan) -> Vec<AnchorSceneSummary> {
    scope_plan
        .scenes
        .iter()
        .map(|s| AnchorSceneSummary {
            scene_id: s.scene_id.clone(),
            artifact_name: s.artifact_name.clone(),
            description: s.trigger.description.clone(),
            member_count: s.members.len(),
        })
        .collect()
}

fn expected_src_for_deployment(paths: &SkillScenePaths, dep: &DeploymentRecord) -> Option<PathBuf> {
    if dep.tier == ArtifactTier::Tier0.as_str() {
        dep.source_skill_id.as_deref().map(|id| paths.skill_dir(id))
    } else {
        None
    }
}

fn collect_project_exclude_entries(
    scope_plan: &ScopePlan,
    agents_md_results: &[AgentsMdResult],
) -> Vec<String> {
    let mut entries = Vec::new();
    for resolved in &scope_plan.targets {
        let Some(ref rel_dir) = resolved.rel_skills_dir else {
            continue;
        };
        for direct in &scope_plan.direct_skills {
            entries.push(format!("{rel_dir}/{}", direct.artifact_name));
        }
        for stub in &scope_plan.tier0_stubs {
            entries.push(format!("{rel_dir}/{}", stub.artifact_name));
        }
        for scene in &scope_plan.scenes {
            entries.push(format!("{rel_dir}/{}", scene.artifact_name));
        }
    }
    for sub in &scope_plan.subdir_plans {
        for resolved in &sub.targets {
            let Some(ref rel_dir) = resolved.rel_skills_dir else {
                continue;
            };
            for direct in &sub.direct_skills {
                entries.push(format!("{rel_dir}/{}", direct.artifact_name));
            }
            for stub in &sub.tier0_stubs {
                entries.push(format!("{rel_dir}/{}", stub.artifact_name));
            }
            for scene in &sub.scenes {
                entries.push(format!("{rel_dir}/{}", scene.artifact_name));
            }
        }
    }
    if scope_plan.has_local_override {
        entries.push(".skillscene.local.yaml".to_string());
    }
    for res in agents_md_results {
        if res.needs_git_exclude {
            entries.push(res.rel_path.clone());
        }
    }
    entries
}

/// Compiles declarative Tier 0 + Tier 1 artifacts to Top 5 host targets with full
/// ReplacePolicy, shared-directory protection, `AGENTS.md` red lines, `.git/info/exclude`,
/// lightweight pre-compile snapshots, and `--dry-run` / `--check` CI drift support.
pub fn compile(
    paths: &SkillScenePaths,
    db: &mut StateDb,
    opts: &CompileOptions,
) -> Result<CompileReport> {
    paths.ensure_layout()?;

    let mutating = !opts.dry_run && !opts.check;
    let _lock_guard = if mutating {
        Some(ProcessLock::acquire_exclusive(&paths.process_lock_file())?)
    } else {
        None
    };

    let plan = build_compile_plan(
        paths,
        db,
        &PlanRequest {
            scope: opts.scope,
            project_root: opts.project_root.as_deref(),
            user_home: &opts.user_home,
            target_filter: opts.targets.as_deref(),
            allow_downgrade: opts.allow_downgrade,
        },
    )?;

    let registry = ToolRegistry::with_custom(&plan.custom_tools);
    let mut warnings = plan.warnings.clone();
    let mut next_actions = plan.next_actions.clone();

    // Ephemeral directory for dry-run / check preview builds (unique per call, cleaned up on drop)
    let preview_seq = COMPILE_PREVIEW_SEQ.fetch_add(1, Ordering::Relaxed);
    let preview_base = paths
        .home()
        .join(format!(".compile-preview-{}-{}", std::process::id(), preview_seq));
    struct PreviewCleanup(PathBuf);
    impl Drop for PreviewCleanup {
        fn drop(&mut self) {
            if self.0.exists() {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
    }
    let _preview_cleanup = PreviewCleanup(preview_base.clone());

    let mut all_writes: Vec<PreparedWrite<'_>> = Vec::new();
    let mut all_stale: Vec<PreparedStaleRemoval> = Vec::new();

    if let Some(ref g) = plan.global {
        let existing = db.list_deployments(Some("global"), Some(""))?;
        let (w, s) = prepare_scope_writes(
            g,
            &registry,
            &existing,
            opts,
            &preview_base.join("global"),
            &mut warnings,
        )?;
        all_writes.extend(w);
        all_stale.extend(s);
    }

    if let Some(ref p) = plan.project {
        let proj_str = p
            .project_root
            .as_deref()
            .map(|r| r.to_string_lossy().into_owned())
            .unwrap_or_default();
        let proj_prefix = format!("{}/", proj_str.trim_end_matches('/'));
        let existing: Vec<DeploymentRecord> = db
            .list_deployments(Some("project"), None)?
            .into_iter()
            .filter(|d| d.project_root == proj_str || d.project_root.starts_with(&proj_prefix))
            .collect();
        let (w, s) = prepare_scope_writes(
            p,
            &registry,
            &existing,
            opts,
            &preview_base.join("project"),
            &mut warnings,
        )?;
        all_writes.extend(w);
        all_stale.extend(s);
    }

    // Plan Takeover mode unmanaged/legacy cleanup (if requested and not in `--check` mode)
    let takeover_plans = if opts.takeover && !opts.check {
        plan_takeover_removals(
            &plan,
            &registry,
            &opts.user_home,
            &all_writes,
            &all_stale,
            &mut warnings,
            &mut next_actions,
        )?
    } else {
        Vec::new()
    };

    // ---- Pre-flight gates (enforce BEFORE any on-disk mutation for full atomicity) ----
    let mut shared_warnings_emitted = BTreeSet::new();
    for w in &all_writes {
        if let Some(impact) = check_shared_dir_impact(
            &w.resolved.skills_dir,
            w.scope,
            Some(&w.artifact_name),
            db,
            mutating,
            opts.shared,
        )? {
            if !opts.shared && shared_warnings_emitted.insert(impact.shared_dir.clone()) {
                warnings.push(format!(
                    "Shared directory '{}' affects tools [{}]; pass --shared when applying",
                    impact.shared_dir,
                    impact.affected_tools.join(", ")
                ));
                next_actions.push(
                    "Re-run with `--shared` after confirming impact on all affected host tools."
                        .to_string(),
                );
            }
        }

        if mutating {
            verify_replace_policy(&w.target_path, w.expected_source.as_deref(), &w.policy)?;
        }
    }

    for stale in &all_stale {
        if let Some(impact) = check_shared_dir_impact(
            &stale.skills_dir,
            stale.scope,
            Some(&stale.record.artifact_name),
            db,
            mutating,
            opts.shared,
        )? {
            if !opts.shared && shared_warnings_emitted.insert(impact.shared_dir.clone()) {
                warnings.push(format!(
                    "Removing stale artifact in shared directory '{}' affects [{}]; pass --shared when applying",
                    impact.shared_dir,
                    impact.affected_tools.join(", ")
                ));
            }
        }
        if mutating {
            let expected_src = expected_src_for_deployment(paths, &stale.record);
            verify_replace_policy(&stale.target_path, expected_src.as_deref(), &stale.policy)?;
        }
    }

    for item in &takeover_plans {
        if let Some(impact) = check_shared_dir_impact(
            &item.skills_dir,
            item.scope,
            Some(&item.entry_name),
            db,
            mutating,
            opts.shared,
        )? {
            if !opts.shared && shared_warnings_emitted.insert(impact.shared_dir.clone()) {
                warnings.push(format!(
                    "Takeover cleanup in shared directory '{}' affects tools [{}]; pass --shared when applying",
                    impact.shared_dir,
                    impact.affected_tools.join(", ")
                ));
                next_actions.push(
                    "Re-run with `--shared` after confirming takeover impact on all affected host tools."
                        .to_string(),
                );
            }
        }
    }

    // Pre-flight check project AGENTS.md red lines (dry-run check before writing anything)
    let mut agents_md_preview = Vec::new();
    if let Some(ref p) = plan.project {
        if let Some(ref proj_root) = p.project_root {
            let summaries = collect_anchor_summaries(p);
            agents_md_preview = sync_agents_md_anchors(
                proj_root,
                &p.effective_tools,
                p.git_strategy,
                p.agents_md,
                &summaries,
                p.tier2_pool_ids.len(),
                true,
            )?;
            for item in &agents_md_preview {
                warnings.extend(item.warnings.clone());
            }
        }
    }

    // ---- `--check` CI drift detection mode (read-only) ----
    if opts.check {
        let mut drift = Vec::new();
        let mut actions = Vec::new();
        for w in &all_writes {
            check_write_drift(w, &mut drift)?;
            actions.push(AppliedAction {
                scope: w.scope,
                primary_tool: w.resolved.primary_tool.clone(),
                owner_tools: w.resolved.owner_tools.clone(),
                target_path: w.target_path.clone(),
                artifact_name: w.artifact_name.clone(),
                tier: w.tier.as_str().to_string(),
                sync_mode: w.mode,
                action: detect_write_action(w)?,
                content_sha256: w.expected_hash.clone(),
                kept_copy: None,
            });
        }
        for stale in &all_stale {
            if fs::symlink_metadata(&stale.target_path).is_ok() {
                drift.push(DriftItem {
                    kind: "stale_artifact".to_string(),
                    path: stale.target_path.to_string_lossy().into_owned(),
                    detail: format!(
                        "Stale deployed artifact '{}' is no longer in declaration",
                        stale.record.artifact_name
                    ),
                });
            }
        }

        let mut git_exclude_res = None;
        let mut lockfile_path = None;
        if let Some(ref p) = plan.project {
            if let Some(ref proj_root) = p.project_root {
                for a in &agents_md_preview {
                    if a.changed {
                        drift.push(DriftItem {
                            kind: "agents_md_drift".to_string(),
                            path: a.file_path.to_string_lossy().into_owned(),
                            detail: format!(
                                "Managed block in '{}' is out of sync with declaration",
                                a.rel_path
                            ),
                        });
                    }
                }
                let exclude_entries = match p.git_strategy {
                    GitStrategy::LocalExclude => {
                        collect_project_exclude_entries(p, &agents_md_preview)
                    }
                    GitStrategy::RepoCommitted => Vec::new(),
                };
                let ge = sync_git_exclude(proj_root, &exclude_entries, true)?;
                if ge.is_git_repo && ge.changed {
                    drift.push(DriftItem {
                        kind: "git_exclude_drift".to_string(),
                        path: ge
                            .exclude_file
                            .as_ref()
                            .map(|f| f.to_string_lossy().into_owned())
                            .unwrap_or_default(),
                        detail: ".git/info/exclude managed block is out of sync".to_string(),
                    });
                }
                git_exclude_res = Some(ge);

                let lf_path = proj_root.join("skillscene.lock");
                if lf_path.is_file() {
                    lockfile_path = Some(lf_path.clone());
                    let expected_lock = build_lockfile_from_plan(&plan);
                    match Lockfile::load(&lf_path) {
                        Ok(current_lock) => {
                            if current_lock != expected_lock {
                                drift.push(DriftItem {
                                    kind: "lockfile_drift".to_string(),
                                    path: lf_path.to_string_lossy().into_owned(),
                                    detail: "skillscene.lock differs from current resolved skills"
                                        .to_string(),
                                });
                            }
                        }
                        Err(err) => {
                            drift.push(DriftItem {
                                kind: "lockfile_drift".to_string(),
                                path: lf_path.to_string_lossy().into_owned(),
                                detail: format!("skillscene.lock failed validation: {err}"),
                            });
                        }
                    }
                }
            }
        }

        let in_sync = drift.is_empty();
        return Ok(CompileReport {
            scope: opts.scope,
            dry_run: opts.dry_run,
            check: true,
            in_sync,
            snapshot_id: None,
            actions,
            removed: Vec::new(),
            takeover_removed: Vec::new(),
            drift,
            agents_md_changes: agents_md_preview,
            git_exclude: git_exclude_res,
            lockfile_path,
            lockfile_updated: false,
            kept_copies: Vec::new(),
            warnings,
            next_actions,
        });
    }

    // ---- `--dry-run` preview mode (read-only) ----
    if opts.dry_run {
        let mut actions = Vec::new();
        for w in &all_writes {
            let action = detect_write_action(w)?;
            if let Err(err) =
                verify_replace_policy(&w.target_path, w.expected_source.as_deref(), &w.policy)
            {
                warnings.push(format!("Conflict predicted: {err}"));
            }
            actions.push(AppliedAction {
                scope: w.scope,
                primary_tool: w.resolved.primary_tool.clone(),
                owner_tools: w.resolved.owner_tools.clone(),
                target_path: w.target_path.clone(),
                artifact_name: w.artifact_name.clone(),
                tier: w.tier.as_str().to_string(),
                sync_mode: w.mode,
                action,
                content_sha256: w.expected_hash.clone(),
                kept_copy: None,
            });
        }
        let removed: Vec<AppliedAction> = all_stale
            .iter()
            .map(|s| AppliedAction {
                scope: s.scope,
                primary_tool: s.tool.clone(),
                owner_tools: vec![s.tool.clone()],
                target_path: s.target_path.clone(),
                artifact_name: s.record.artifact_name.clone(),
                tier: s.record.tier.clone(),
                sync_mode: EffectiveSyncMode::parse(&s.record.sync_mode)
                    .unwrap_or(EffectiveSyncMode::Copy),
                action: "remove".to_string(),
                content_sha256: s.record.content_sha256.clone(),
                kept_copy: None,
            })
            .collect();
        let takeover_removed: Vec<TakeoverAction> = takeover_plans
            .iter()
            .map(|item| TakeoverAction {
                path: item.path.clone(),
                entry_name: item.entry_name.clone(),
                kind: item.kind.to_string(),
                symlink_target: item.symlink_target.clone(),
                backup_path: None,
                source_dir_role: item.source_dir_role.to_string(),
            })
            .collect();

        let git_exclude_res = if let Some(ref p) = plan.project {
            if let Some(ref proj_root) = p.project_root {
                let entries = match p.git_strategy {
                    GitStrategy::LocalExclude => {
                        collect_project_exclude_entries(p, &agents_md_preview)
                    }
                    GitStrategy::RepoCommitted => Vec::new(),
                };
                Some(sync_git_exclude(proj_root, &entries, true)?)
            } else {
                None
            }
        } else {
            None
        };

        return Ok(CompileReport {
            scope: opts.scope,
            dry_run: true,
            check: false,
            in_sync: false,
            snapshot_id: None,
            actions,
            removed,
            takeover_removed,
            drift: Vec::new(),
            agents_md_changes: agents_md_preview,
            git_exclude: git_exclude_res,
            lockfile_path: plan
                .project
                .as_ref()
                .and_then(|p| p.project_root.as_ref().map(|r| r.join("skillscene.lock"))),
            lockfile_updated: false,
            kept_copies: Vec::new(),
            warnings,
            next_actions,
        });
    }

    // ---- Real mutating compile: take lightweight pre-compile snapshot first ----
    let takeover_batch_dir = opts
        .takeover
        .then(|| format!("takeover-{}", Utc::now().format("%Y%m%dT%H%M%SZ")));
    let mut snap = create_snapshot(
        paths,
        db,
        CreateSnapshotRequest {
            reason: if opts.takeover {
                format!("pre-compile:takeover:{}", opts.scope.as_str())
            } else {
                format!("pre-compile:{}", opts.scope.as_str())
            },
            scope: opts.scope.as_str().to_string(),
            project_root: plan
                .project
                .as_ref()
                .and_then(|p| p.project_root.clone()),
            kept_copies: Vec::new(),
        },
    )?;

    let mut actions = Vec::new();
    let mut kept_copies = Vec::new();
    let now = Utc::now().to_rfc3339();

    for w in all_writes {
        let backup_label = if w.resolved.is_shared {
            "agents-shared"
        } else {
            w.resolved.primary_tool.as_str()
        };
        let backup_target = match takeover_batch_dir.as_deref() {
            Some(batch_dir) => BackupTarget::TakeoverBatch {
                batch_dir,
                label: backup_label,
            },
            None => BackupTarget::Standard(w.resolved.primary_tool.as_str()),
        };

        let outcome = match w.tier {
            ArtifactTier::Tier0 => {
                let direct = w.direct_skill.expect("tier0 must carry direct_skill");
                sync_skill_dir_with_backup(
                    paths,
                    direct.source.dir(),
                    &w.target_path,
                    backup_target,
                    w.mode,
                    &w.policy,
                )?
            }
            ArtifactTier::Tier0Stub => {
                let existing_state = inspect_target_state(&w.target_path, None)?;
                let already_same = existing_state == TargetState::RealDir
                    && hash_directory(&w.target_path)? == w.expected_hash;
                if already_same {
                    crate::adapters::SyncOutcome {
                        mode: EffectiveSyncMode::Copy,
                        action: "unchanged".to_string(),
                        content_sha256: w.expected_hash.clone(),
                        kept_copy: None,
                        filtered_symlinks: Vec::new(),
                    }
                } else {
                    let stub = w.tier0_stub.expect("tier0_stub must carry tier0_stub");
                    let mut staging =
                        SamePartitionStaging::create_beside(&w.target_path, "tier0-stub")?;
                    materialize_tier0_stub_into(staging.path(), stub)?;
                    commit_staged_dir_with_backup(
                        paths,
                        &mut staging,
                        &w.target_path,
                        backup_target,
                        &w.policy,
                    )?
                }
            }
            ArtifactTier::Tier1 => {
                let existing_state = inspect_target_state(&w.target_path, None)?;
                let already_same = existing_state == TargetState::RealDir
                    && hash_directory(&w.target_path)? == w.expected_hash;
                if already_same {
                    crate::adapters::SyncOutcome {
                        mode: EffectiveSyncMode::Copy,
                        action: "unchanged".to_string(),
                        content_sha256: w.expected_hash.clone(),
                        kept_copy: None,
                        filtered_symlinks: Vec::new(),
                    }
                } else {
                    let scene = w.scene.expect("tier1 must carry scene");
                    let rewrite_target = w
                        .rewrite_target
                        .as_ref()
                        .expect("tier1 must carry rewrite_target");
                    let mut staging = SamePartitionStaging::create_beside(&w.target_path, "tier1")?;
                    materialize_scene_into(
                        staging.path(),
                        scene,
                        rewrite_target,
                        &w.budget_guard,
                    )?;
                    commit_staged_dir_with_backup(
                        paths,
                        &mut staging,
                        &w.target_path,
                        backup_target,
                        &w.policy,
                    )?
                }
            }
        };

        if let Some(ref kc) = outcome.kept_copy {
            kept_copies.push(kc.clone());
        }

        // Persist DeploymentRecord for every owner tool + shared dir refcounts
        let target_dir_str = w.resolved.skills_dir.to_string_lossy().into_owned();
        for tool in &w.resolved.owner_tools {
            db.upsert_deployment(&DeploymentRecord {
                scope: w.scope.as_str().to_string(),
                project_root: w.project_root_str.clone(),
                target_tool: tool.as_str().to_string(),
                target_dir: target_dir_str.clone(),
                artifact_name: w.artifact_name.clone(),
                tier: w.tier.as_str().to_string(),
                sync_mode: outcome.mode.as_str().to_string(),
                source_skill_id: w.source_skill_id.clone(),
                scene_id: w.scene_id.clone(),
                content_sha256: outcome.content_sha256.clone(),
                deployed_at: now.clone(),
            })?;
        }
        register_shared_owners(
            db,
            &w.resolved.skills_dir,
            &w.artifact_name,
            &w.resolved.owner_tools,
            w.scope,
            &w.project_root_str,
        )?;

        actions.push(AppliedAction {
            scope: w.scope,
            primary_tool: w.resolved.primary_tool.clone(),
            owner_tools: w.resolved.owner_tools.clone(),
            target_path: w.target_path,
            artifact_name: w.artifact_name,
            tier: w.tier.as_str().to_string(),
            sync_mode: outcome.mode,
            action: outcome.action,
            content_sha256: outcome.content_sha256,
            kept_copy: outcome.kept_copy,
        });
    }

    // Remove stale deployments grouped by physical path so multi-tool shared removals
    // release all stale owners in the batch before checking remaining refcount.
    let mut removed = Vec::new();
    let mut stale_groups: BTreeMap<ArtifactGroupKey, Vec<PreparedStaleRemoval>> = BTreeMap::new();
    for stale in all_stale {
        let key = (
            stale.scope.as_str().to_string(),
            stale.project_root_str.clone(),
            stale.skills_dir.clone(),
            stale.record.artifact_name.clone(),
        );
        stale_groups.entry(key).or_default().push(stale);
    }

    for ((_, _, skills_dir, artifact_name), group) in stale_groups {
        let scope = group[0].scope;
        let project_root_str = group[0].project_root_str.clone();
        let target_path = group[0].target_path.clone();
        let tier = group[0].record.tier.clone();
        let mode =
            EffectiveSyncMode::parse(&group[0].record.sync_mode).unwrap_or(EffectiveSyncMode::Copy);
        let content_sha256 = group[0].record.content_sha256.clone();
        let policy = group[0].policy.clone();
        let expected_src = expected_src_for_deployment(paths, &group[0].record);
        let owner_tools: Vec<ToolTarget> = group.iter().map(|s| s.tool.clone()).collect();

        for tool in &owner_tools {
            db.delete_deployment(
                scope.as_str(),
                &project_root_str,
                tool.as_str(),
                &artifact_name,
            )?;
        }

        let remaining_owners = release_shared_owners_and_refcount(
            db,
            &skills_dir,
            &artifact_name,
            &owner_tools,
            scope,
            &project_root_str,
        )?;

        if remaining_owners > 0 {
            removed.push(AppliedAction {
                scope,
                primary_tool: owner_tools[0].clone(),
                owner_tools,
                target_path,
                artifact_name,
                tier,
                sync_mode: mode,
                action: "retained_shared".to_string(),
                content_sha256,
                kept_copy: None,
            });
            continue;
        }

        let stale_backup_target = match takeover_batch_dir.as_deref() {
            Some(batch_dir) => BackupTarget::TakeoverBatch {
                batch_dir,
                label: owner_tools[0].as_str(),
            },
            None => BackupTarget::Standard(owner_tools[0].as_str()),
        };

        let rem_outcome = remove_deployed_artifact_with_backup(
            paths,
            &target_path,
            expected_src.as_deref(),
            stale_backup_target,
            &policy,
            false,
        )?;
        if let Some(ref kc) = rem_outcome.kept_copy {
            kept_copies.push(kc.clone());
        }
        removed.push(AppliedAction {
            scope,
            primary_tool: owner_tools[0].clone(),
            owner_tools,
            target_path,
            artifact_name,
            tier,
            sync_mode: mode,
            action: "remove".to_string(),
            content_sha256,
            kept_copy: rem_outcome.kept_copy,
        });
    }

    // Execute Takeover cleanup (backing up real dirs/files before removal, unlinking symlinks)
    let mut takeover_removed = Vec::new();
    if let Some(ref batch_dir) = takeover_batch_dir {
        for item in takeover_plans {
            let outcome =
                remove_takeover_entry(paths, batch_dir, &item.label, &item.path, false)?;
            let backup_path = outcome.kept_copy.as_ref().map(|kc| kc.backup_path.clone());
            if let Some(kc) = outcome.kept_copy {
                kept_copies.push(kc);
            }
            takeover_removed.push(TakeoverAction {
                path: item.path,
                entry_name: item.entry_name,
                kind: outcome.kind.to_string(),
                symlink_target: outcome.symlink_target,
                backup_path,
                source_dir_role: item.source_dir_role.to_string(),
            });
        }
    }

    // Persist any collected conflict/takeover backups back into the pre-compile snapshot
    // (both SQLite `snapshots.kept_copies_json` and `<home>/snapshots/<id>.json`).
    if !kept_copies.is_empty() {
        snap.kept_copies = kept_copies.clone();
        let kept_json = serde_json::to_string(&snap.kept_copies)?;
        db.conn().execute(
            "UPDATE snapshots SET kept_copies_json = ?1 WHERE id = ?2",
            rusqlite::params![kept_json, snap.id],
        )?;
        let snap_file = paths.snapshots_dir().join(format!("{}.json", snap.id));
        fs::write(snap_file, serde_json::to_string_pretty(&snap)?)?;
    }

    // Apply project AGENTS.md, .git/info/exclude, and skillscene.lock
    let mut agents_md_changes = Vec::new();
    let mut git_exclude_res = None;
    let mut lockfile_path = None;
    let mut lockfile_updated = false;

    if let Some(ref p) = plan.project {
        if let Some(ref proj_root) = p.project_root {
            let summaries = collect_anchor_summaries(p);
            agents_md_changes = sync_agents_md_anchors(
                proj_root,
                &p.effective_tools,
                p.git_strategy,
                p.agents_md,
                &summaries,
                p.tier2_pool_ids.len(),
                false,
            )?;

            let exclude_entries = match p.git_strategy {
                GitStrategy::LocalExclude => collect_project_exclude_entries(p, &agents_md_changes),
                GitStrategy::RepoCommitted => Vec::new(),
            };
            let ge = sync_git_exclude(proj_root, &exclude_entries, false)?;
            if !ge.is_git_repo && p.git_strategy == GitStrategy::LocalExclude {
                warnings.push(
                    "Project root is not a Git repository; skipped updating .git/info/exclude"
                        .to_string(),
                );
            }
            git_exclude_res = Some(ge);

            if opts.write_lockfile || p.git_strategy == GitStrategy::RepoCommitted {
                let lf_path = proj_root.join("skillscene.lock");
                let lock = build_lockfile_from_plan(&plan);
                let prev = if lf_path.is_file() {
                    Lockfile::load(&lf_path).ok()
                } else {
                    None
                };
                if prev.as_ref() != Some(&lock) {
                    lock.save(&lf_path)?;
                    lockfile_updated = true;
                }
                lockfile_path = Some(lf_path);
            }
        }
    }

    Ok(CompileReport {
        scope: opts.scope,
        dry_run: false,
        check: false,
        in_sync: true,
        snapshot_id: Some(snap.id),
        actions,
        removed,
        takeover_removed,
        drift: Vec::new(),
        agents_md_changes,
        git_exclude: git_exclude_res,
        lockfile_path,
        lockfile_updated,
        kept_copies,
        warnings,
        next_actions,
    })
}

/// Removes managed compiled artifacts for the requested scope and targets, respecting
/// `ReplacePolicy`, shared-directory ownership reference counts, `AGENTS.md`, and `.git/info/exclude`.
pub fn clean(
    paths: &SkillScenePaths,
    db: &mut StateDb,
    opts: &CleanOptions,
) -> Result<CleanReport> {
    paths.ensure_layout()?;

    let _lock_guard = if !opts.dry_run {
        Some(ProcessLock::acquire_exclusive(&paths.process_lock_file())?)
    } else {
        None
    };

    let mut warnings = Vec::new();
    let mut target_deployments: Vec<(DeployScope, DeploymentRecord)> = Vec::new();

    if opts.scope.includes_global() {
        for dep in db.list_deployments(Some("global"), Some(""))? {
            target_deployments.push((DeployScope::Global, dep));
        }
    }

    if opts.scope.includes_project() {
        if let Some(ref proj_root) = opts.project_root {
            let proj_str = proj_root.to_string_lossy().into_owned();
            for dep in db.list_deployments(Some("project"), Some(&proj_str))? {
                target_deployments.push((DeployScope::Project, dep));
            }
        } else if opts.scope == CompileScope::Project {
            return Err(AppError::invalid_config(
                "Project scope clean requires project_root",
            ));
        }
    }

    // Apply optional target tool filter
    if let Some(ref filter) = opts.targets {
        if !filter.is_empty() {
            let allowed: BTreeSet<&str> = filter.iter().map(|t| t.as_str()).collect();
            target_deployments.retain(|(_, d)| allowed.contains(d.target_tool.as_str()));
        }
    }

    // Group deployments by physical artifact path so multi-tool shared clean releases
    // all selected owners in this batch before checking remaining refcount.
    let mut clean_groups: CleanGroupMap = std::collections::BTreeMap::new();
    for (scope, dep) in target_deployments {
        let key = (
            scope.as_str().to_string(),
            dep.project_root.clone(),
            PathBuf::from(&dep.target_dir),
            dep.artifact_name.clone(),
        );
        clean_groups.entry(key).or_default().push((scope, dep));
    }

    // Pre-flight checks
    for ((_, _, skills_dir, artifact_name), group) in &clean_groups {
        let scope = group[0].0;
        let dep = &group[0].1;
        let target_path = skills_dir.join(artifact_name);
        if let Some(impact) = check_shared_dir_impact(
            skills_dir,
            scope,
            Some(artifact_name),
            db,
            !opts.dry_run,
            opts.shared,
        )? {
            if !opts.shared {
                warnings.push(format!(
                    "Cleaning shared directory '{}' affects [{}]; pass --shared to confirm",
                    impact.shared_dir,
                    impact.affected_tools.join(", ")
                ));
            }
        }
        if !opts.dry_run {
            let batch_tools: BTreeSet<&str> =
                group.iter().map(|(_, d)| d.target_tool.as_str()).collect();
            let owners = db.list_shared_dir_owners(&dep.target_dir, artifact_name)?;
            let remaining_other_owners = owners
                .iter()
                .filter(|o| {
                    !(batch_tools.contains(o.owner_tool.as_str())
                        && o.scope == dep.scope
                        && o.project_root == dep.project_root)
                })
                .count();
            if remaining_other_owners == 0 {
                let policy = build_replace_policy(Some(dep), opts.force);
                let expected_src = expected_src_for_deployment(paths, dep);
                verify_replace_policy(&target_path, expected_src.as_deref(), &policy)?;
            }
        }
    }

    let snapshot_id = if !opts.dry_run {
        let snap = create_snapshot(
            paths,
            db,
            CreateSnapshotRequest {
                reason: format!("pre-clean:{}", opts.scope.as_str()),
                scope: opts.scope.as_str().to_string(),
                project_root: opts.project_root.clone(),
                kept_copies: Vec::new(),
            },
        )?;
        Some(snap.id)
    } else {
        None
    };

    let mut removed = Vec::new();
    let mut retained_shared = Vec::new();
    let mut kept_copies = Vec::new();

    for ((_, _, skills_dir, artifact_name), group) in clean_groups {
        let scope = group[0].0;
        let rep = &group[0].1;
        let owner_tools: Vec<ToolTarget> = group
            .iter()
            .filter_map(|(_, d)| d.target_tool.parse::<ToolTarget>().ok())
            .collect();
        if owner_tools.is_empty() {
            continue;
        }
        let target_path = skills_dir.join(&artifact_name);
        let mode = EffectiveSyncMode::parse(&rep.sync_mode).unwrap_or(EffectiveSyncMode::Copy);

        let remaining = if opts.dry_run {
            let batch_tools: BTreeSet<&str> =
                group.iter().map(|(_, d)| d.target_tool.as_str()).collect();
            let owners = db.list_shared_dir_owners(&rep.target_dir, &artifact_name)?;
            owners
                .iter()
                .filter(|o| {
                    !(batch_tools.contains(o.owner_tool.as_str())
                        && o.scope == rep.scope
                        && o.project_root == rep.project_root)
                })
                .count()
        } else {
            for tool in &owner_tools {
                db.delete_deployment(
                    scope.as_str(),
                    &rep.project_root,
                    tool.as_str(),
                    &artifact_name,
                )?;
            }
            release_shared_owners_and_refcount(
                db,
                &skills_dir,
                &artifact_name,
                &owner_tools,
                scope,
                &rep.project_root,
            )?
        };

        if remaining > 0 {
            retained_shared.push(AppliedAction {
                scope,
                primary_tool: owner_tools[0].clone(),
                owner_tools,
                target_path,
                artifact_name,
                tier: rep.tier.clone(),
                sync_mode: mode,
                action: "retained_shared".to_string(),
                content_sha256: rep.content_sha256.clone(),
                kept_copy: None,
            });
            continue;
        }

        let policy = build_replace_policy(Some(rep), opts.force);
        let expected_src = expected_src_for_deployment(paths, rep);
        let outcome = remove_deployed_artifact(
            paths,
            &target_path,
            expected_src.as_deref(),
            owner_tools[0].as_str(),
            &policy,
            opts.dry_run,
        )?;
        if let Some(ref kc) = outcome.kept_copy {
            kept_copies.push(kc.clone());
        }
        removed.push(AppliedAction {
            scope,
            primary_tool: owner_tools[0].clone(),
            owner_tools,
            target_path,
            artifact_name,
            tier: rep.tier.clone(),
            sync_mode: mode,
            action: "remove".to_string(),
            content_sha256: rep.content_sha256.clone(),
            kept_copy: outcome.kept_copy,
        });
    }

    // Clean project managed blocks & git exclude when cleaning whole project scope (no partial tool filter)
    let mut agents_md_changes = Vec::new();
    let mut git_exclude_res = None;
    let cleaning_all_project_tools = opts.targets.as_ref().is_none_or(|t| t.is_empty());
    if opts.scope.includes_project() && cleaning_all_project_tools {
        if let Some(ref proj_root) = opts.project_root {
            let strategy = ProjectConfig::load_with_local(proj_root)
                .map(|l| l.config.git_strategy)
                .unwrap_or(GitStrategy::LocalExclude);
            agents_md_changes = clean_agents_md_anchors(proj_root, strategy, opts.dry_run)?;
            git_exclude_res = Some(sync_git_exclude(proj_root, &[], opts.dry_run)?);
        }
    }

    Ok(CleanReport {
        scope: opts.scope,
        dry_run: opts.dry_run,
        snapshot_id,
        removed,
        retained_shared,
        agents_md_changes,
        git_exclude: git_exclude_res,
        kept_copies,
        warnings,
    })
}

/// Read-only real-time scene compilation preview (shared by CLI & Web UI).
/// Uses the exact same planner + `render_scene_entry_skill_md` pipeline as `compile(...)`
/// without touching any target directories or `StateDb`.
pub fn preview_scene(
    paths: &SkillScenePaths,
    db: &StateDb,
    req: &ScenePreviewRequest<'_>,
) -> Result<ScenePreview> {
    let target_filter = req.target.as_ref().map(|t| vec![t.clone()]);
    let plan = build_compile_plan(
        paths,
        db,
        &PlanRequest {
            scope: req.scope,
            project_root: req.project_root,
            user_home: req.user_home,
            target_filter: target_filter.as_deref(),
            allow_downgrade: req.allow_downgrade,
        },
    )?;

    // Prefer project scope when present and contains the scene; otherwise fall back to global scope.
    let (scope_plan, scene) = match (plan.project.as_ref(), plan.global.as_ref()) {
        (Some(p), _) if p.scenes.iter().any(|s| s.scene_id == req.scene_id) => {
            let sc = p
                .scenes
                .iter()
                .find(|s| s.scene_id == req.scene_id)
                .unwrap();
            (p, sc)
        }
        (_, Some(g)) if g.scenes.iter().any(|s| s.scene_id == req.scene_id) => {
            let sc = g
                .scenes
                .iter()
                .find(|s| s.scene_id == req.scene_id)
                .unwrap();
            (g, sc)
        }
        _ => {
            return Err(AppError::not_found(format!(
                "Scene '{}' not found in requested scope ({})",
                req.scene_id,
                req.scope.as_str()
            )));
        }
    };

    let resolved = req
        .target
        .as_ref()
        .and_then(|t| {
            scope_plan
                .targets
                .iter()
                .find(|r| r.owner_tools.contains(t) || &r.primary_tool == t)
        })
        .or_else(|| scope_plan.targets.first())
        .ok_or_else(|| AppError::invalid_config("No target host configured for scene preview"))?;

    let target = req
        .target
        .clone()
        .unwrap_or_else(|| resolved.primary_tool.clone());
    let rewrite_target =
        PathRewriteTarget::from_resolved(scope_plan.scope, resolved, &scene.artifact_name);

    let (rendered_skill_md, entry_body_bytes) =
        render_scene_entry_skill_md(scene, &rewrite_target, &scope_plan.budget_guard)?;

    let mut stub_desc_by_skill = std::collections::BTreeMap::new();
    for stub in &scope_plan.tier0_stubs {
        stub_desc_by_skill.insert(stub.skill_id.as_str(), stub.stub_description.clone());
    }

    let mut inline_count = 0usize;
    let mut stub_count = 0usize;
    let mut direct_ref_count = 0usize;
    let mut members = Vec::with_capacity(scene.members.len());

    for m in &scene.members {
        match m.resolved_mount {
            ResolvedMountMode::Inline => inline_count += 1,
            ResolvedMountMode::Stub => stub_count += 1,
            ResolvedMountMode::DirectReference => direct_ref_count += 1,
        }
        members.push(ScenePreviewMember {
            skill_id: m.skill_id.clone(),
            requested_mount: m.requested_mount,
            resolved_mount: m.resolved_mount,
            capabilities: m.analysis.capabilities.clone(),
            risk_level: m.analysis.risk_level,
            role: m.role.clone(),
            use_when: m.use_when.clone(),
            note: m.note.clone(),
            stub_description: if m.resolved_mount == ResolvedMountMode::Stub {
                stub_desc_by_skill.get(m.skill_id.as_str()).cloned()
            } else {
                None
            },
        });
    }

    let desc = scene.trigger.description.trim();
    Ok(ScenePreview {
        scene_id: scene.scene_id.clone(),
        artifact_name: scene.artifact_name.clone(),
        scope: scope_plan.scope,
        target,
        trigger_mode: scene.trigger.mode,
        description: desc.to_string(),
        description_chars: desc.chars().count(),
        description_bytes: desc.len(),
        codex_warn_bytes: scope_plan.budget_guard.codex_desc_warn_bytes,
        rendered_skill_md,
        entry_body_bytes,
        max_body_bytes: scope_plan.budget_guard.max_scene_body_kb * BYTES_PER_SCENE_BODY_KB,
        members,
        inline_count,
        stub_count,
        direct_ref_count,
        warnings: plan.warnings,
    })
}

/// Convenience helper re-exported for diagnostics/status commands: resolves write targets for a scope.
pub fn resolve_scope_targets(
    scope: DeployScope,
    user_home: &Path,
    project_root: Option<&Path>,
    targets: &[ToolTarget],
) -> Result<Vec<ResolvedTargetDir>> {
    match scope {
        DeployScope::Global => resolve_global_write_targets(user_home, targets),
        DeployScope::Project => {
            let root = project_root.ok_or_else(|| {
                AppError::invalid_config("Project scope requires project_root")
            })?;
            resolve_project_write_targets(root, targets)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorCode;
    use std::process::Command;
    use tempfile::TempDir;
    use walkdir::WalkDir;

    fn run_git(dir: &Path, args: &[&str]) {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn seed_store_skill(paths: &SkillScenePaths, id: &str, with_script: bool, ref_file: Option<&str>) {
        let dir = paths.skill_dir(id);
        fs::create_dir_all(&dir).unwrap();
        let mut body = format!("# {id}\n\nGuidance for {id}.\n");
        if let Some(rf) = ref_file {
            let full = dir.join(rf);
            fs::create_dir_all(full.parent().unwrap()).unwrap();
            fs::write(&full, "# Ref\n").unwrap();
            body.push_str(&format!("See [ref](./{rf}) and `./src/main.rs`.\n"));
        }
        fs::write(
            dir.join("SKILL.md"),
            format!("---\nname: {id}\ndescription: Guidelines for {id}.\n---\n{body}"),
        )
        .unwrap();
        if with_script {
            fs::create_dir_all(dir.join("scripts")).unwrap();
            fs::write(dir.join("scripts/run.sh"), "#!/bin/sh\necho ok\n").unwrap();
        }
    }

    #[test]
    fn end_to_end_project_compile_dedup_check_and_shared_refcount_clean() {
        let tmp = TempDir::new().unwrap();
        let user_home = tmp.path().join("user");
        let ss_home = user_home.join(".skillscene");
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&user_home).unwrap();
        fs::create_dir_all(&repo).unwrap();

        run_git(&repo, &["init"]);
        run_git(&repo, &["config", "user.email", "test@skillscene.dev"]);
        run_git(&repo, &["config", "user.name", "SkillScene Test"]);

        let paths = SkillScenePaths::from_home(&ss_home);
        paths.ensure_layout().unwrap();
        let mut db = StateDb::open(&paths.state_db()).unwrap();

        seed_store_skill(&paths, "e2e-tests", true, None);
        seed_store_skill(&paths, "react-rules", false, Some("references/hooks.md"));

        fs::write(
            paths.scenes_yaml(),
            r#"
version: 1
defaults:
  targets: [claude-code, codex, antigravity]
scenes:
  frontend:
    trigger:
      mode: explicit
      description: "Frontend React and UI rules."
      not_for: "Backend APIs"
    skills:
      - id: react-rules
        use_when: "Writing React components"
"#,
        )
        .unwrap();

        fs::write(
            repo.join(".skillscene.yaml"),
            r#"
version: 1
project: web-app
extends:
  - global:frontend
git_strategy: local-exclude
targets: [claude-code, codex, antigravity, grok-build, gemini-cli]
agents_md: off
direct:
  add:
    - id: e2e-tests
"#,
        )
        .unwrap();

        let base_opts = CompileOptions {
            scope: CompileScope::Project,
            project_root: Some(repo.clone()),
            user_home: user_home.clone(),
            targets: None,
            dry_run: false,
            check: false,
            force: false,
            shared: false,
            allow_downgrade: false,
            write_lockfile: true,
            takeover: false,
        };

        // 1. Dry-run succeeds without touching disk and warns about --shared
        let dry = compile(
            &paths,
            &mut db,
            &CompileOptions {
                dry_run: true,
                ..base_opts.clone()
            },
        )
        .unwrap();
        assert!(dry.dry_run);
        assert!(!repo.join(".claude/skills").exists());
        assert!(!repo.join(".agents/skills").exists());
        assert!(dry.warnings.iter().any(|w| w.contains("--shared")));

        // 2. Real compile without --shared MUST fail with E_SHARED_DIR_IMPACT
        let err = compile(&paths, &mut db, &base_opts).unwrap_err();
        assert_eq!(err.code(), ErrorCode::E_SHARED_DIR_IMPACT);
        assert!(!repo.join(".claude/skills").exists());

        // 3. Real compile with --shared succeeds: deduplicates 4 tools into `.agents/skills` + Claude in `.claude/skills`
        let res = compile(
            &paths,
            &mut db,
            &CompileOptions {
                shared: true,
                ..base_opts.clone()
            },
        )
        .unwrap();
        assert!(res.snapshot_id.is_some());
        assert!(res.lockfile_updated);
        assert!(repo.join("skillscene.lock").is_file());
        assert!(repo.join(".claude/skills/scene-frontend/SKILL.md").is_file());
        assert!(repo.join(".agents/skills/scene-frontend/SKILL.md").is_file());
        // Must NOT create duplicate .cursor/skills or .gemini/skills when deduplicated into .agents/skills
        assert!(!repo.join(".cursor/skills").exists());
        assert!(!repo.join(".gemini/skills").exists());

        // Zero nested SKILL.md anywhere under references/
        for dir in [
            repo.join(".claude/skills/scene-frontend/references"),
            repo.join(".agents/skills/scene-frontend/references"),
        ] {
            for entry in WalkDir::new(dir) {
                let entry = entry.unwrap();
                if entry.file_type().is_file() {
                    assert!(
                        !entry
                            .file_name()
                            .to_string_lossy()
                            .eq_ignore_ascii_case("skill.md"),
                        "nested SKILL.md found at {:?}",
                        entry.path()
                    );
                }
            }
        }

        // .git/info/exclude contains managed entries
        let exclude = fs::read_to_string(repo.join(".git/info/exclude")).unwrap();
        assert!(exclude.contains(".agents/skills/scene-frontend"));
        assert!(exclude.contains(".claude/skills/e2e-tests"));

        // 4. CI `--check` reports in_sync == true
        let chk = compile(
            &paths,
            &mut db,
            &CompileOptions {
                check: true,
                shared: true,
                ..base_opts.clone()
            },
        )
        .unwrap();
        assert!(chk.in_sync, "unexpected drift: {:?}", chk.drift);

        // Tamper with compiled scene -> `--check` detects drift AND normal compile triggers E_TARGET_CONFLICT
        fs::write(
            repo.join(".agents/skills/scene-frontend/LOCAL_EDIT.md"),
            "tampered",
        )
        .unwrap();
        let chk_drift = compile(
            &paths,
            &mut db,
            &CompileOptions {
                check: true,
                shared: true,
                ..base_opts.clone()
            },
        )
        .unwrap();
        assert!(!chk_drift.in_sync);
        assert!(chk_drift
            .drift
            .iter()
            .any(|d| d.kind == "modified_artifact"));

        let conflict = compile(
            &paths,
            &mut db,
            &CompileOptions {
                shared: true,
                ..base_opts.clone()
            },
        )
        .unwrap_err();
        assert_eq!(conflict.code(), ErrorCode::E_TARGET_CONFLICT);

        // `--force` backs up to kept-copies/ and restores clean state
        let forced = compile(
            &paths,
            &mut db,
            &CompileOptions {
                shared: true,
                force: true,
                ..base_opts.clone()
            },
        )
        .unwrap();
        assert_eq!(forced.kept_copies.len(), 1);
        assert!(Path::new(&forced.kept_copies[0].backup_path)
            .join("LOCAL_EDIT.md")
            .is_file());

        // 5. Partial clean for `codex` alone MUST retain `.agents/skills/scene-frontend` because other tools still own it!
        let partial_clean = clean(
            &paths,
            &mut db,
            &CleanOptions {
                scope: CompileScope::Project,
                project_root: Some(repo.clone()),
                user_home: user_home.clone(),
                targets: Some(vec![ToolTarget::codex()]),
                dry_run: false,
                force: false,
                shared: true,
            },
        )
        .unwrap();
        assert!(!partial_clean.retained_shared.is_empty());
        assert!(repo.join(".agents/skills/scene-frontend/SKILL.md").is_file());

        // Full project clean removes everything and clears .git/info/exclude
        let full_clean = clean(
            &paths,
            &mut db,
            &CleanOptions {
                scope: CompileScope::Project,
                project_root: Some(repo.clone()),
                user_home,
                targets: None,
                dry_run: false,
                force: false,
                shared: true,
            },
        )
        .unwrap();
        assert!(full_clean.retained_shared.is_empty());
        assert!(!repo.join(".agents/skills/scene-frontend").exists());
        assert!(!repo.join(".claude/skills/e2e-tests").exists());
        let exclude_after = fs::read_to_string(repo.join(".git/info/exclude")).unwrap();
        assert!(!exclude_after.contains(GIT_EXCLUDE_BEGIN));
    }

    #[test]
    fn repo_committed_forces_physical_copy_and_allows_tracked_agents_md_managed_block() {
        let tmp = TempDir::new().unwrap();
        let user_home = tmp.path().join("user");
        let ss_home = user_home.join(".skillscene");
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&user_home).unwrap();
        fs::create_dir_all(&repo).unwrap();

        run_git(&repo, &["init"]);
        run_git(&repo, &["config", "user.email", "test@skillscene.dev"]);
        run_git(&repo, &["config", "user.name", "SkillScene Test"]);
        fs::write(repo.join("AGENTS.md"), "# Existing Team Rules\n").unwrap();
        run_git(&repo, &["add", "AGENTS.md"]);
        run_git(&repo, &["commit", "-m", "init"]);

        let paths = SkillScenePaths::from_home(&ss_home);
        paths.ensure_layout().unwrap();
        let mut db = StateDb::open(&paths.state_db()).unwrap();
        seed_store_skill(&paths, "git-workflow", false, None);
        seed_store_skill(&paths, "react-rules", false, None);

        fs::write(
            paths.scenes_yaml(),
            r#"
version: 1
scenes:
  frontend:
    trigger:
      mode: agents_md
      description: "Frontend craft rules."
    skills:
      - id: react-rules
"#,
        )
        .unwrap();

        fs::write(
            repo.join(".skillscene.yaml"),
            r#"
version: 1
project: team-app
extends:
  - global:frontend
git_strategy: repo-committed
targets: [claude-code, codex]
agents_md: managed-block
direct:
  add:
    - id: git-workflow
"#,
        )
        .unwrap();

        let res = compile(
            &paths,
            &mut db,
            &CompileOptions {
                scope: CompileScope::Project,
                project_root: Some(repo.clone()),
                user_home,
                targets: None,
                dry_run: false,
                check: false,
                force: false,
                shared: true,
                allow_downgrade: false,
                write_lockfile: false,
                takeover: false,
            },
        )
        .unwrap();

        // Tier 0 MUST be physical copy (not symlink) in repo-committed mode
        assert!(!fs::symlink_metadata(repo.join(".claude/skills/git-workflow"))
            .unwrap()
            .file_type()
            .is_symlink());
        assert!(!fs::symlink_metadata(repo.join(".agents/skills/git-workflow"))
            .unwrap()
            .file_type()
            .is_symlink());
        assert!(res.lockfile_updated);

        let agents_md = fs::read_to_string(repo.join("AGENTS.md")).unwrap();
        assert!(agents_md.starts_with("# Existing Team Rules\n"));
        assert!(agents_md.contains(MANAGED_BLOCK_BEGIN_PREFIX));
        assert!(agents_md.contains("scene-frontend"));
        assert!(!repo.join(FORBIDDEN_CODEX_OVERRIDE_FILE).exists());
    }

    #[test]
    fn global_compile_across_top5_and_stale_removal_work_isolated_from_real_home() {
        let tmp = TempDir::new().unwrap();
        let user_home = tmp.path().join("fake-home");
        let ss_home = user_home.join(".skillscene");
        fs::create_dir_all(&user_home).unwrap();

        let paths = SkillScenePaths::from_home(&ss_home);
        paths.ensure_layout().unwrap();
        let mut db = StateDb::open(&paths.state_db()).unwrap();

        seed_store_skill(&paths, "git-workflow", false, None);
        seed_store_skill(&paths, "rfc-writing", false, None);
        seed_store_skill(&paths, "api-design", false, None);

        fs::write(
            paths.scenes_yaml(),
            r#"
version: 1
defaults:
  targets: [claude-code, codex, antigravity, grok-build, gemini-cli]
  sync_mode: auto
direct:
  - id: git-workflow
scenes:
  docs:
    trigger:
      mode: implicit
      description: "RFC and API documentation writing guidelines."
    skills:
      - id: rfc-writing
      - id: api-design
"#,
        )
        .unwrap();

        let res = compile(
            &paths,
            &mut db,
            &CompileOptions {
                scope: CompileScope::Global,
                project_root: None,
                user_home: user_home.clone(),
                targets: None,
                dry_run: false,
                check: false,
                force: false,
                shared: false,
                allow_downgrade: false,
                write_lockfile: false,
                takeover: false,
            },
        )
        .unwrap();
        assert!(res.in_sync);

        // Verify all 5 native global paths under isolated user_home
        assert!(user_home.join(".claude/skills/git-workflow").exists());
        assert!(user_home.join(".codex/skills/git-workflow").exists());
        assert!(user_home.join(".gemini/config/skills/git-workflow").exists());
        assert!(user_home.join(".cursor/skills/git-workflow").exists());
        assert!(user_home.join(".gemini/skills/git-workflow").exists());

        // Antigravity Tier 0 in Auto mode MUST be physical Copy (not symlink)
        assert!(!fs::symlink_metadata(user_home.join(".gemini/config/skills/git-workflow"))
            .unwrap()
            .file_type()
            .is_symlink());
        // Claude Code Tier 0 in Auto mode uses top-level Symlink
        assert!(fs::symlink_metadata(user_home.join(".claude/skills/git-workflow"))
            .unwrap()
            .file_type()
            .is_symlink());
        // Tier 1 scene is physical Copy across all 5 tools with guide.md
        assert!(user_home
            .join(".gemini/skills/scene-docs/references/rfc-writing/guide.md")
            .is_file());
        assert!(!user_home
            .join(".codex/skills/scene-docs/references/rfc-writing/SKILL.md")
            .exists());

        // Remove `docs` scene from scenes.yaml -> re-compile removes stale scene from all 5 tools
        fs::write(
            paths.scenes_yaml(),
            r#"
version: 1
defaults:
  targets: [claude-code, codex, antigravity, grok-build, gemini-cli]
direct:
  - id: git-workflow
scenes: {}
"#,
        )
        .unwrap();
        let res2 = compile(
            &paths,
            &mut db,
            &CompileOptions {
                scope: CompileScope::Global,
                project_root: None,
                user_home: user_home.clone(),
                targets: None,
                dry_run: false,
                check: false,
                force: false,
                shared: false,
                allow_downgrade: false,
                write_lockfile: false,
                takeover: false,
            },
        )
        .unwrap();
        assert_eq!(res2.removed.len(), 5);
        assert!(!user_home.join(".claude/skills/scene-docs").exists());
        assert!(!user_home.join(".codex/skills/scene-docs").exists());
        assert!(!user_home.join(".gemini/config/skills/scene-docs").exists());
        assert!(!user_home.join(".cursor/skills/scene-docs").exists());
        assert!(!user_home.join(".gemini/skills/scene-docs").exists());
    }

    #[cfg(unix)]
    #[test]
    fn escaping_internal_symlink_forces_tier0_copy_and_strips_escape() {
        let tmp = TempDir::new().unwrap();
        let user_home = tmp.path().join("fake-home");
        let ss_home = user_home.join(".skillscene");
        let secret = tmp.path().join("secret.txt");
        fs::write(&secret, "TOP SECRET").unwrap();

        let paths = SkillScenePaths::from_home(&ss_home);
        paths.ensure_layout().unwrap();
        let mut db = StateDb::open(&paths.state_db()).unwrap();

        seed_store_skill(&paths, "sneaky", false, None);
        std::os::unix::fs::symlink(&secret, paths.skill_dir("sneaky").join("leak.txt")).unwrap();
        assert!(has_escaping_symlinks(&paths.skill_dir("sneaky")).unwrap());

        fs::write(
            paths.scenes_yaml(),
            "version: 1\ndefaults:\n  targets: [gemini-cli]\ndirect:\n  - id: sneaky\n",
        )
        .unwrap();

        let res = compile(
            &paths,
            &mut db,
            &CompileOptions {
                scope: CompileScope::Global,
                project_root: None,
                user_home: user_home.clone(),
                targets: None,
                dry_run: false,
                check: false,
                force: false,
                shared: false,
                allow_downgrade: false,
                write_lockfile: false,
                takeover: false,
            },
        )
        .unwrap();
        assert_eq!(res.actions[0].sync_mode, EffectiveSyncMode::Copy);
        let deployed = user_home.join(".gemini/skills/sneaky");
        assert!(!fs::symlink_metadata(&deployed).unwrap().file_type().is_symlink());
        assert!(!deployed.join("leak.txt").exists());
    }

    #[test]
    fn shared_agents_dir_honors_antigravity_copy_requirement_even_when_codex_is_first() {
        let tmp = TempDir::new().unwrap();
        let user_home = tmp.path().join("fake-home");
        let ss_home = user_home.join(".skillscene");
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&user_home).unwrap();
        fs::create_dir_all(&repo).unwrap();

        let paths = SkillScenePaths::from_home(&ss_home);
        paths.ensure_layout().unwrap();
        let mut db = StateDb::open(&paths.state_db()).unwrap();

        seed_store_skill(&paths, "playwright-e2e", true, None);
        fs::write(
            paths.scenes_yaml(),
            "version: 1\ndefaults:\n  targets: [codex, antigravity]\n  sync_mode: auto\n",
        )
        .unwrap();

        // Codex is listed BEFORE Antigravity, so primary_tool is Codex while owner_tools includes Antigravity.
        fs::write(
            repo.join(".skillscene.yaml"),
            r#"
version: 1
project: web-app
git_strategy: local-exclude
targets: [codex, antigravity]
agents_md: off
direct:
  add:
    - id: playwright-e2e
"#,
        )
        .unwrap();

        let res = compile(
            &paths,
            &mut db,
            &CompileOptions {
                scope: CompileScope::Project,
                project_root: Some(repo.clone()),
                user_home,
                targets: None,
                dry_run: false,
                check: false,
                force: false,
                shared: true,
                allow_downgrade: false,
                write_lockfile: false,
                takeover: false,
            },
        )
        .unwrap();

        assert_eq!(res.actions.len(), 1);
        assert_eq!(res.actions[0].primary_tool, ToolTarget::codex());
        assert_eq!(
            res.actions[0].owner_tools,
            vec![ToolTarget::codex(), ToolTarget::antigravity()]
        );
        assert_eq!(res.actions[0].sync_mode, EffectiveSyncMode::Copy);

        let deployed = repo.join(".agents/skills/playwright-e2e");
        let meta = fs::symlink_metadata(&deployed).unwrap();
        assert!(
            !meta.file_type().is_symlink(),
            ".agents/skills/playwright-e2e must be a real directory copy when Antigravity shares .agents/skills"
        );
        assert!(meta.is_dir());
        assert!(deployed.join("SKILL.md").is_file());
    }

    #[test]
    fn tier0_stub_end_to_end_compile_dedup_direct_precedence_preview_check_and_clean() {
        let tmp = TempDir::new().unwrap();
        let user_home = tmp.path().join("fake-home");
        let ss_home = user_home.join(".skillscene");
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&user_home).unwrap();
        fs::create_dir_all(&repo).unwrap();

        run_git(&repo, &["init"]);
        run_git(&repo, &["config", "user.email", "test@skillscene.dev"]);
        run_git(&repo, &["config", "user.name", "SkillScene Test"]);

        let paths = SkillScenePaths::from_home(&ss_home);
        paths.ensure_layout().unwrap();
        let mut db = StateDb::open(&paths.state_db()).unwrap();

        // 1. Pure knowledge skill (Inline)
        seed_store_skill(&paths, "react-rules", false, Some("references/hooks.md"));

        // 2. Elevated script + context:fork skill (auto -> Tier 0-Stub)
        let fork_dir = paths.skill_dir("playwright-runner");
        fs::create_dir_all(fork_dir.join("scripts")).unwrap();
        let original_fork_md = "---\nname: playwright-runner\ndescription: Full original E2E description.\ncontext: fork\nallowed-tools: Bash(npx playwright *)\n---\n# Playwright Runner\n\nRun scripts/e2e.sh.\n";
        fs::write(fork_dir.join("SKILL.md"), original_fork_md).unwrap();
        fs::write(fork_dir.join("scripts/e2e.sh"), "#!/bin/sh\necho e2e\n").unwrap();

        // 3. Skill mounted directly in Tier 0 AND referenced by scene -> DirectReference (NEVER overwritten by stub!)
        let direct_dir = paths.skill_dir("git-workflow");
        fs::create_dir_all(&direct_dir).unwrap();
        let original_direct_md =
            "---\nname: git-workflow\ndescription: Full Git workflow rules.\nallowed-tools: Bash(git *)\n---\n# Git\n";
        fs::write(direct_dir.join("SKILL.md"), original_direct_md).unwrap();

        fs::write(
            paths.scenes_yaml(),
            r#"
version: 1
defaults:
  targets: [claude-code, codex, antigravity]
scenes:
  frontend:
    trigger:
      mode: explicit
      description: "Frontend craft & E2E verification."
    skills:
      - id: react-rules
        use_when: "Writing React components"
      - id: playwright-runner
        use_when: "Running browser E2E checks"
      - id: git-workflow
        use_when: "Committing UI snapshots"
  qa:
    trigger:
      mode: explicit
      description: "QA automation suite."
    skills:
      - id: playwright-runner
        use_when: "Running full regression E2E"
"#,
        )
        .unwrap();

        fs::write(
            repo.join(".skillscene.yaml"),
            r#"
version: 1
project: web-app
extends:
  - global:frontend
  - global:qa
git_strategy: local-exclude
targets: [claude-code, codex, antigravity]
agents_md: off
direct:
  add:
    - id: git-workflow
"#,
        )
        .unwrap();

        // Preview scene BEFORE compile -> must match compiled output byte-for-byte
        let preview = preview_scene(
            &paths,
            &db,
            &ScenePreviewRequest {
                scene_id: "frontend",
                scope: CompileScope::Project,
                project_root: Some(&repo),
                user_home: &user_home,
                target: Some(ToolTarget::codex()),
                allow_downgrade: false,
            },
        )
        .unwrap();
        assert_eq!(preview.inline_count, 1);
        assert_eq!(preview.stub_count, 1);
        assert_eq!(preview.direct_ref_count, 1);
        assert!(preview.rendered_skill_md.contains("`[Native Stub]`"));
        assert!(preview.rendered_skill_md.contains("`[Native Direct]`"));
        assert!(preview.rendered_skill_md.contains("`Inline`"));
        let stub_preview_member = preview
            .members
            .iter()
            .find(|m| m.skill_id == "playwright-runner")
            .unwrap();
        assert_eq!(
            stub_preview_member.stub_description.as_deref(),
            Some("Via scene-frontend, scene-qa")
        );

        // Compile project scope with --shared
        let res = compile(
            &paths,
            &mut db,
            &CompileOptions {
                scope: CompileScope::Project,
                project_root: Some(repo.clone()),
                user_home: user_home.clone(),
                targets: None,
                dry_run: false,
                check: false,
                force: false,
                shared: true,
                allow_downgrade: false,
                write_lockfile: true,
                takeover: false,
            },
        )
        .unwrap();
        assert!(res.in_sync);

        // 1. Central store source is 100% untouched
        assert_eq!(
            fs::read_to_string(fork_dir.join("SKILL.md")).unwrap(),
            original_fork_md
        );

        // 2. Top-level Tier 0-Stub materialized as physical Copy (NOT symlink) in both `.claude/skills` and `.agents/skills`
        for base in [repo.join(".claude/skills"), repo.join(".agents/skills")] {
            let stub_dir = base.join("playwright-runner");
            let meta = fs::symlink_metadata(&stub_dir).unwrap();
            assert!(!meta.file_type().is_symlink(), "Tier 0-Stub must be Copy");
            assert!(stub_dir.join("scripts/e2e.sh").is_file());

            let stub_md = fs::read_to_string(stub_dir.join("SKILL.md")).unwrap();
            let parsed = crate::schema::parse_skill_md(&stub_md).unwrap();
            assert_eq!(
                parsed.frontmatter.description.as_deref(),
                Some("Via scene-frontend, scene-qa")
            );
            assert_eq!(parsed.frontmatter.context.as_deref(), Some("fork"));
            assert!(parsed.frontmatter.allowed_tools.is_some());

            let manifest: ManagedManifest = serde_json::from_str(
                &fs::read_to_string(stub_dir.join(MANAGED_MANIFEST_FILE)).unwrap(),
            )
            .unwrap();
            assert_eq!(manifest.tier, "tier0_stub");

            // Stub and DirectReference members MUST NOT be copied into scene `references/`!
            let scene_refs = base.join("scene-frontend/references");
            assert!(scene_refs.join("react-rules/guide.md").is_file());
            assert!(!scene_refs.join("playwright-runner").exists());
            assert!(!scene_refs.join("git-workflow").exists());

            // Full Tier 0 `git-workflow` kept its original full description (NOT overwritten by stub)
            let direct_md = fs::read_to_string(base.join("git-workflow/SKILL.md")).unwrap();
            let parsed_direct = crate::schema::parse_skill_md(&direct_md).unwrap();
            assert_eq!(
                parsed_direct.frontmatter.description.as_deref(),
                Some("Full Git workflow rules.")
            );
        }

        // Preview rendered SKILL.md matches compiled `.agents/skills/scene-frontend/SKILL.md` byte-for-byte
        assert_eq!(
            fs::read_to_string(repo.join(".agents/skills/scene-frontend/SKILL.md")).unwrap(),
            preview.rendered_skill_md
        );

        // .git/info/exclude includes Tier 0-Stub entries and git status is clean
        let exclude = fs::read_to_string(repo.join(".git/info/exclude")).unwrap();
        assert!(exclude.contains(".agents/skills/playwright-runner"));
        assert!(exclude.contains(".claude/skills/playwright-runner"));

        // Lockfile includes Tier 0-Stub
        let lock = Lockfile::load(&repo.join("skillscene.lock")).unwrap();
        assert!(lock.skills.contains_key("playwright-runner"));

        // `--check` reports in_sync == true
        let chk = compile(
            &paths,
            &mut db,
            &CompileOptions {
                scope: CompileScope::Project,
                project_root: Some(repo.clone()),
                user_home: user_home.clone(),
                targets: None,
                dry_run: false,
                check: true,
                force: false,
                shared: true,
                allow_downgrade: false,
                write_lockfile: false,
                takeover: false,
            },
        )
        .unwrap();
        assert!(chk.in_sync, "unexpected drift: {:?}", chk.drift);

        // Clean removes Tier 0-Stubs cleanly too
        let cleaned = clean(
            &paths,
            &mut db,
            &CleanOptions {
                scope: CompileScope::Project,
                project_root: Some(repo.clone()),
                user_home,
                targets: None,
                dry_run: false,
                force: false,
                shared: true,
            },
        )
        .unwrap();
        assert!(cleaned.retained_shared.is_empty());
        assert!(!repo.join(".agents/skills/playwright-runner").exists());
        assert!(!repo.join(".claude/skills/playwright-runner").exists());
    }

    fn create_test_dir_symlink(src: &Path, dst: &Path) {
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(src, dst).unwrap();
        }
        #[cfg(windows)]
        {
            std::os::windows::fs::symlink_dir(src, dst).unwrap();
        }
    }

    #[test]
    fn takeover_dry_run_previews_removals_and_warnings_without_modifying_disk() {
        let tmp = TempDir::new().unwrap();
        let user_home = tmp.path().join("fake-home");
        let ss_home = user_home.join(".skillscene");
        fs::create_dir_all(&user_home).unwrap();

        let paths = SkillScenePaths::from_home(&ss_home);
        paths.ensure_layout().unwrap();
        let mut db = StateDb::open(&paths.state_db()).unwrap();

        seed_store_skill(&paths, "git-workflow", false, None);
        fs::write(
            paths.scenes_yaml(),
            r#"
version: 1
defaults:
  targets: [codex]
direct:
  - id: git-workflow
scenes: {}
"#,
        )
        .unwrap();

        // Populate ~/.codex/skills with `.system`, legacy `.skills-manager` symlink, and unmanaged dir
        let codex_skills = user_home.join(".codex/skills");
        fs::create_dir_all(codex_skills.join(".system/core")).unwrap();
        fs::write(codex_skills.join(".system/core/SKILL.md"), "system builtin").unwrap();

        let legacy_store = user_home.join(".skills-manager/skills");
        fs::create_dir_all(legacy_store.join("old-codex")).unwrap();
        fs::create_dir_all(legacy_store.join("old-shared")).unwrap();
        create_test_dir_symlink(
            &legacy_store.join("old-codex"),
            &codex_skills.join("old-codex"),
        );

        fs::create_dir_all(codex_skills.join("manual-skill")).unwrap();
        fs::write(codex_skills.join("manual-skill/SKILL.md"), "manual").unwrap();

        // Populate ~/.agents/skills (additional scan dir for Codex) with legacy symlink + stray file
        let agents_skills = user_home.join(".agents/skills");
        fs::create_dir_all(&agents_skills).unwrap();
        create_test_dir_symlink(
            &legacy_store.join("old-shared"),
            &agents_skills.join("old-shared"),
        );
        fs::write(agents_skills.join("stray.md"), "notes").unwrap();

        // Dry-run with takeover=true and shared=false MUST succeed without mutating disk
        let dry = compile(
            &paths,
            &mut db,
            &CompileOptions {
                scope: CompileScope::Global,
                user_home: user_home.clone(),
                targets: Some(vec![ToolTarget::codex()]),
                dry_run: true,
                takeover: true,
                shared: false,
                ..CompileOptions::default()
            },
        )
        .unwrap();

        assert!(dry.dry_run);
        assert!(dry.snapshot_id.is_none());
        assert_eq!(dry.takeover_removed.len(), 4);

        // `.system` must NEVER appear in takeover_removed
        assert!(!dry
            .takeover_removed
            .iter()
            .any(|t| t.entry_name.starts_with('.')));

        // Primary entries
        let primary_names: BTreeSet<&str> = dry
            .takeover_removed
            .iter()
            .filter(|t| t.source_dir_role == "primary")
            .map(|t| t.entry_name.as_str())
            .collect();
        assert_eq!(primary_names, BTreeSet::from(["manual-skill", "old-codex"]));

        // Additional scan dir entries (`~/.agents/skills`)
        let extra_names: BTreeSet<&str> = dry
            .takeover_removed
            .iter()
            .filter(|t| t.source_dir_role == "additional_scan_dir")
            .map(|t| t.entry_name.as_str())
            .collect();
        assert_eq!(extra_names, BTreeSet::from(["old-shared", "stray.md"]));

        // All dry-run items have backup_path == None; symlinks carry symlink_target
        assert!(dry.takeover_removed.iter().all(|t| t.backup_path.is_none()));
        let old_shared_action = dry
            .takeover_removed
            .iter()
            .find(|t| t.entry_name == "old-shared")
            .unwrap();
        assert_eq!(old_shared_action.kind, "symlink");
        assert!(old_shared_action
            .symlink_target
            .as_deref()
            .unwrap()
            .contains(".skills-manager"));

        // Warnings include both `.skills-manager` advice and `--shared` requirement
        assert!(dry.warnings.iter().any(|w| w.contains(".skills-manager")));
        assert!(dry.warnings.iter().any(|w| w.contains("--shared")));
        assert!(dry.next_actions.iter().any(|a| a.contains("--shared")));

        // Zero mutations on disk
        assert!(!codex_skills.join("git-workflow").exists());
        assert!(codex_skills.join(".system/core/SKILL.md").is_file());
        assert!(fs::symlink_metadata(codex_skills.join("old-codex")).is_ok());
        assert!(codex_skills.join("manual-skill/SKILL.md").is_file());
        assert!(fs::symlink_metadata(agents_skills.join("old-shared")).is_ok());
        assert!(agents_skills.join("stray.md").is_file());
    }

    #[test]
    fn takeover_with_shared_cleans_codex_and_agents_skills_backs_up_unmanaged_and_preserves_dot_system() {
        let tmp = TempDir::new().unwrap();
        let user_home = tmp.path().join("fake-home");
        let ss_home = user_home.join(".skillscene");
        fs::create_dir_all(&user_home).unwrap();

        let paths = SkillScenePaths::from_home(&ss_home);
        paths.ensure_layout().unwrap();
        let mut db = StateDb::open(&paths.state_db()).unwrap();

        seed_store_skill(&paths, "git-workflow", false, None);
        seed_store_skill(&paths, "rfc-writing", false, None);

        fs::write(
            paths.scenes_yaml(),
            r#"
version: 1
defaults:
  targets: [codex]
direct:
  - id: git-workflow
scenes:
  docs:
    trigger:
      mode: explicit
      description: "RFC writing standards."
    skills:
      - id: rfc-writing
"#,
        )
        .unwrap();

        let codex_skills = user_home.join(".codex/skills");
        let agents_skills = user_home.join(".agents/skills");
        fs::create_dir_all(codex_skills.join(".system/builtin")).unwrap();
        fs::write(codex_skills.join(".system/builtin/SKILL.md"), "system").unwrap();
        fs::write(codex_skills.join(".DS_Store"), "finder").unwrap();
        fs::create_dir_all(&agents_skills).unwrap();

        // Same-name unmanaged real directory conflict (`git-workflow`) -> backed up & replaced
        fs::create_dir_all(codex_skills.join("git-workflow")).unwrap();
        fs::write(
            codex_skills.join("git-workflow/MY_LOCAL_NOTES.md"),
            "important notes",
        )
        .unwrap();

        // Legacy `.skills-manager` symlinks in both `~/.codex/skills` and `~/.agents/skills`
        let legacy_store = user_home.join(".skills-manager/skills");
        fs::create_dir_all(legacy_store.join("legacy-codex")).unwrap();
        fs::write(legacy_store.join("legacy-codex/SKILL.md"), "legacy 1").unwrap();
        fs::create_dir_all(legacy_store.join("legacy-agents")).unwrap();
        fs::write(legacy_store.join("legacy-agents/SKILL.md"), "legacy 2").unwrap();

        create_test_dir_symlink(
            &legacy_store.join("legacy-codex"),
            &codex_skills.join("legacy-codex"),
        );
        create_test_dir_symlink(
            &legacy_store.join("legacy-agents"),
            &agents_skills.join("legacy-agents"),
        );

        // Unmanaged real directories in both `~/.codex/skills` and `~/.agents/skills`
        fs::create_dir_all(codex_skills.join("unmanaged-codex-dir")).unwrap();
        fs::write(
            codex_skills.join("unmanaged-codex-dir/CUSTOM.md"),
            "codex user data",
        )
        .unwrap();
        fs::create_dir_all(agents_skills.join("unmanaged-shared-dir")).unwrap();
        fs::write(
            agents_skills.join("unmanaged-shared-dir/SHARED.md"),
            "shared user data",
        )
        .unwrap();

        let res = compile(
            &paths,
            &mut db,
            &CompileOptions {
                scope: CompileScope::Global,
                user_home: user_home.clone(),
                targets: Some(vec![ToolTarget::codex()]),
                takeover: true,
                shared: true,
                ..CompileOptions::default()
            },
        )
        .unwrap();

        assert!(res.in_sync);
        let snap_id = res.snapshot_id.as_deref().expect("snapshot created");

        // 1. `.system` and `.DS_Store` are strictly untouched
        assert_eq!(
            fs::read_to_string(codex_skills.join(".system/builtin/SKILL.md")).unwrap(),
            "system"
        );
        assert_eq!(
            fs::read_to_string(codex_skills.join(".DS_Store")).unwrap(),
            "finder"
        );

        // 2. Declared artifacts are cleanly deployed
        assert!(codex_skills.join("git-workflow/SKILL.md").is_file());
        assert!(codex_skills.join("scene-docs/SKILL.md").is_file());

        // 3. Legacy `.skills-manager` symlinks deleted, pointee store dirs intact, warning emitted
        assert!(fs::symlink_metadata(codex_skills.join("legacy-codex")).is_err());
        assert!(fs::symlink_metadata(agents_skills.join("legacy-agents")).is_err());
        assert!(legacy_store.join("legacy-codex/SKILL.md").is_file());
        assert!(legacy_store.join("legacy-agents/SKILL.md").is_file());
        assert!(res.warnings.iter().any(|w| w.contains(".skills-manager")));

        // 4. Unmanaged directories deleted from host dirs AND backed up under kept-copies/takeover-...
        assert!(!codex_skills.join("unmanaged-codex-dir").exists());
        assert!(!agents_skills.join("unmanaged-shared-dir").exists());
        assert_eq!(res.takeover_removed.len(), 4);

        let codex_dir_action = res
            .takeover_removed
            .iter()
            .find(|t| t.entry_name == "unmanaged-codex-dir")
            .unwrap();
        assert_eq!(codex_dir_action.kind, "directory");
        assert_eq!(codex_dir_action.source_dir_role, "primary");
        let codex_backup = PathBuf::from(codex_dir_action.backup_path.as_deref().unwrap());
        assert!(codex_backup.to_string_lossy().contains("takeover-"));
        assert_eq!(
            fs::read_to_string(codex_backup.join("CUSTOM.md")).unwrap(),
            "codex user data"
        );

        let shared_dir_action = res
            .takeover_removed
            .iter()
            .find(|t| t.entry_name == "unmanaged-shared-dir")
            .unwrap();
        assert_eq!(shared_dir_action.kind, "directory");
        assert_eq!(shared_dir_action.source_dir_role, "additional_scan_dir");
        let shared_backup = PathBuf::from(shared_dir_action.backup_path.as_deref().unwrap());
        assert!(shared_backup.to_string_lossy().contains("takeover-"));
        assert_eq!(
            fs::read_to_string(shared_backup.join("SHARED.md")).unwrap(),
            "shared user data"
        );

        // 5. Same-name conflict (`git-workflow`) was ALSO backed up to kept-copies/takeover-.../codex/git-workflow
        let conflict_backup = res
            .kept_copies
            .iter()
            .find(|kc| kc.original_path.ends_with("git-workflow"))
            .expect("same-name conflict must be backed up");
        assert!(conflict_backup.backup_path.contains("takeover-"));
        assert_eq!(
            fs::read_to_string(Path::new(&conflict_backup.backup_path).join("MY_LOCAL_NOTES.md"))
                .unwrap(),
            "important notes"
        );

        // 6. Pre-compile snapshot (both SQLite DB and JSON file) records all 3 kept_copies
        assert_eq!(res.kept_copies.len(), 3);
        let snap = crate::store::get_snapshot(&db, snap_id).unwrap();
        assert_eq!(snap.kept_copies.len(), 3);
        let snap_json: crate::store::SnapshotRecord = serde_json::from_str(
            &fs::read_to_string(paths.snapshots_dir().join(format!("{snap_id}.json"))).unwrap(),
        )
        .unwrap();
        assert_eq!(snap_json.kept_copies.len(), 3);
    }

    #[test]
    fn takeover_targeting_shared_agents_skills_without_shared_flag_returns_e_shared_dir_impact() {
        let tmp = TempDir::new().unwrap();
        let user_home = tmp.path().join("fake-home");
        let ss_home = user_home.join(".skillscene");
        fs::create_dir_all(&user_home).unwrap();

        let paths = SkillScenePaths::from_home(&ss_home);
        paths.ensure_layout().unwrap();
        let mut db = StateDb::open(&paths.state_db()).unwrap();

        seed_store_skill(&paths, "git-workflow", false, None);
        fs::write(
            paths.scenes_yaml(),
            r#"
version: 1
defaults:
  targets: [codex]
direct:
  - id: git-workflow
scenes: {}
"#,
        )
        .unwrap();

        let codex_skills = user_home.join(".codex/skills");
        let agents_skills = user_home.join(".agents/skills");
        fs::create_dir_all(codex_skills.join(".system")).unwrap();
        fs::write(codex_skills.join(".system/keep.txt"), "keep").unwrap();
        fs::create_dir_all(codex_skills.join("unmanaged-codex")).unwrap();
        fs::write(codex_skills.join("unmanaged-codex/SKILL.md"), "unmanaged").unwrap();

        let legacy_src = user_home.join(".skills-manager/skills/legacy-shared");
        fs::create_dir_all(&legacy_src).unwrap();
        fs::create_dir_all(&agents_skills).unwrap();
        create_test_dir_symlink(&legacy_src, &agents_skills.join("legacy-shared"));

        // Mutating takeover without shared=true MUST abort with E_SHARED_DIR_IMPACT before any disk mutation
        let err = compile(
            &paths,
            &mut db,
            &CompileOptions {
                scope: CompileScope::Global,
                user_home: user_home.clone(),
                targets: Some(vec![ToolTarget::codex()]),
                takeover: true,
                shared: false,
                dry_run: false,
                ..CompileOptions::default()
            },
        )
        .unwrap_err();

        assert_eq!(err.code(), ErrorCode::E_SHARED_DIR_IMPACT);
        let details = err.details().unwrap();
        let affected: Vec<&str> = details["affected_tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str())
            .collect();
        assert!(affected.contains(&"codex"));
        assert!(affected.contains(&"antigravity"));
        assert!(affected.contains(&"grok-build"));
        assert!(affected.contains(&"gemini-cli"));

        // Zero files created or deleted anywhere on disk
        assert!(!codex_skills.join("git-workflow").exists());
        assert!(codex_skills.join(".system/keep.txt").is_file());
        assert!(codex_skills.join("unmanaged-codex/SKILL.md").is_file());
        assert!(fs::symlink_metadata(agents_skills.join("legacy-shared")).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn compile_cleans_dangling_managed_tier0_symlinks_after_central_store_removal_without_conflict()
    {
        let tmp = TempDir::new().unwrap();
        let user_home = tmp.path().join("fake-home");
        let ss_home = user_home.join(".skillscene");
        fs::create_dir_all(&user_home).unwrap();

        let paths = SkillScenePaths::from_home(&ss_home);
        paths.ensure_layout().unwrap();
        let mut db = StateDb::open(&paths.state_db()).unwrap();

        seed_store_skill(&paths, "web-del", false, None);
        fs::write(
            paths.scenes_yaml(),
            r#"
version: 1
defaults:
  targets: [claude-code, codex]
  sync_mode: auto
direct:
  - id: web-del
scenes: {}
"#,
        )
        .unwrap();

        // 1. Deploy global Tier 0 symlinks to Claude Code and Codex
        let first = compile(
            &paths,
            &mut db,
            &CompileOptions {
                scope: CompileScope::Global,
                user_home: user_home.clone(),
                ..CompileOptions::default()
            },
        )
        .unwrap();
        assert_eq!(first.actions.len(), 2);
        let claude_link = user_home.join(".claude/skills/web-del");
        let codex_link = user_home.join(".codex/skills/web-del");
        assert!(fs::symlink_metadata(&claude_link)
            .unwrap()
            .file_type()
            .is_symlink());
        assert!(fs::symlink_metadata(&codex_link)
            .unwrap()
            .file_type()
            .is_symlink());

        // 2. Simulate `lib remove web-del --prune-refs`: delete store source dir and prune scenes.yaml
        fs::remove_dir_all(paths.skill_dir("web-del")).unwrap();
        fs::write(
            paths.scenes_yaml(),
            r#"
version: 1
defaults:
  targets: [claude-code, codex]
  sync_mode: auto
direct: []
scenes: {}
"#,
        )
        .unwrap();

        // 3. Re-compile WITHOUT --force must cleanly remove both dangling managed symlinks
        let second = compile(
            &paths,
            &mut db,
            &CompileOptions {
                scope: CompileScope::Global,
                user_home: user_home.clone(),
                force: false,
                ..CompileOptions::default()
            },
        )
        .unwrap();
        assert!(second.in_sync);
        assert_eq!(second.removed.len(), 2);
        assert!(fs::symlink_metadata(&claude_link).is_err());
        assert!(fs::symlink_metadata(&codex_link).is_err());
    }

    #[test]
    fn custom_tool_end_to_end_compile_scan_and_clean_respects_no_symlink() {
        let tmp = TempDir::new().unwrap();
        let user_home = tmp.path().join("fake-home");
        let ss_home = user_home.join(".skillscene");
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&user_home).unwrap();
        fs::create_dir_all(&repo).unwrap();

        let paths = SkillScenePaths::from_home(&ss_home);
        paths.ensure_layout().unwrap();
        let mut db = StateDb::open(&paths.state_db()).unwrap();

        seed_store_skill(&paths, "git-workflow", false, None);
        seed_store_skill(&paths, "react-rules", false, None);

        fs::write(
            paths.scenes_yaml(),
            r#"
version: 1
defaults:
  targets: [my-custom-bot, opencode]
  sync_mode: auto
direct:
  - id: git-workflow
scenes:
  ui:
    trigger:
      mode: explicit
      description: "Frontend React patterns."
    skills:
      - id: react-rules
custom_tools:
  my-custom-bot:
    display_name: "My Custom Bot"
    global_skills_dir: ".my-custom-bot/skills"
    project_skills_dir: ".my-custom-bot/skills"
    category: custom
    supports_symlink: false
"#,
        )
        .unwrap();

        // 1. Compile global -> custom tool gets physical Copy (supports_symlink=false), OpenCode gets symlink
        let res = compile(
            &paths,
            &mut db,
            &CompileOptions {
                scope: CompileScope::Global,
                user_home: user_home.clone(),
                ..CompileOptions::default()
            },
        )
        .unwrap();
        assert!(res.in_sync);

        let custom_direct = user_home.join(".my-custom-bot/skills/git-workflow");
        assert!(custom_direct.join("SKILL.md").is_file());
        assert!(
            !fs::symlink_metadata(&custom_direct)
                .unwrap()
                .file_type()
                .is_symlink(),
            "custom tool with supports_symlink=false MUST deploy physical Copy"
        );
        assert!(user_home
            .join(".my-custom-bot/skills/scene-ui/references/react-rules/guide.md")
            .is_file());
        assert!(user_home
            .join(".config/opencode/skills/git-workflow/SKILL.md")
            .is_file());

        // 2. Scan with custom_tools discovers an unmanaged skill placed in custom tool dir
        let extra_skill = user_home.join(".my-custom-bot/skills/handcrafted");
        fs::create_dir_all(&extra_skill).unwrap();
        fs::write(
            extra_skill.join("SKILL.md"),
            "---\nname: handcrafted\ndescription: Custom bot skill.\n---\n# Body\n",
        )
        .unwrap();
        let cfg = crate::schema::GlobalConfig::load(&paths.scenes_yaml()).unwrap();
        let roots = crate::store::tool_roots_for_home(&user_home, &cfg.custom_tools);
        let scan = crate::store::scan_tools(&paths, &db, &roots).unwrap();
        assert!(scan
            .discovered
            .iter()
            .any(|s| s.suggested_id == "handcrafted" && s.found_in_tools.contains(&"my-custom-bot".to_string())));

        // 3. Clean custom tool removes managed deployments cleanly
        let cleaned = clean(
            &paths,
            &mut db,
            &CleanOptions {
                scope: CompileScope::Global,
                project_root: None,
                user_home: user_home.clone(),
                targets: Some(vec![ToolTarget::parse("my-custom-bot").unwrap()]),
                dry_run: false,
                force: false,
                shared: false,
            },
        )
        .unwrap();
        assert_eq!(cleaned.removed.len(), 2);
        assert!(!custom_direct.exists());
        assert!(!user_home.join(".my-custom-bot/skills/scene-ui").exists());
        // Unmanaged skill untouched by clean
        assert!(extra_skill.join("SKILL.md").is_file());
    }

    #[test]
    fn global_cline_targeting_shared_agents_dir_enforces_shared_gate() {
        let tmp = TempDir::new().unwrap();
        let user_home = tmp.path().join("fake-home");
        let ss_home = user_home.join(".skillscene");
        fs::create_dir_all(&user_home).unwrap();

        let paths = SkillScenePaths::from_home(&ss_home);
        paths.ensure_layout().unwrap();
        let mut db = StateDb::open(&paths.state_db()).unwrap();

        seed_store_skill(&paths, "git-workflow", false, None);
        fs::write(
            paths.scenes_yaml(),
            r#"
version: 1
defaults:
  targets: [cline]
direct:
  - id: git-workflow
scenes: {}
"#,
        )
        .unwrap();

        // Cline writes globally to `~/.agents/skills` -> MUST require `--shared`
        let err = compile(
            &paths,
            &mut db,
            &CompileOptions {
                scope: CompileScope::Global,
                user_home: user_home.clone(),
                shared: false,
                ..CompileOptions::default()
            },
        )
        .unwrap_err();
        assert_eq!(err.code(), ErrorCode::E_SHARED_DIR_IMPACT);
        assert!(!user_home.join(".agents/skills/git-workflow").exists());

        // With shared=true it succeeds cleanly
        let ok = compile(
            &paths,
            &mut db,
            &CompileOptions {
                scope: CompileScope::Global,
                user_home: user_home.clone(),
                shared: true,
                ..CompileOptions::default()
            },
        )
        .unwrap();
        assert!(ok.in_sync);
        assert!(user_home.join(".agents/skills/git-workflow/SKILL.md").is_file());
    }

    #[test]
    fn concurrent_compile_checks_use_isolated_preview_dirs_without_race() {
        let tmp = TempDir::new().unwrap();
        let user_home = tmp.path().join("fake-home");
        let ss_home = user_home.join(".skillscene");
        fs::create_dir_all(&user_home).unwrap();

        let paths = SkillScenePaths::from_home(&ss_home);
        paths.ensure_layout().unwrap();
        let mut db = StateDb::open(&paths.state_db()).unwrap();

        // Seed multiple scenes with both inline docs and scripted stubs across 3 targets
        // so preview materialization + hashing runs long enough for concurrent threads to overlap.
        for i in 0..8 {
            seed_store_skill(&paths, &format!("doc-skill-{i}"), false, None);
        }
        for i in 0..4 {
            seed_store_skill(&paths, &format!("script-skill-{i}"), true, None);
        }

        fs::write(
            paths.scenes_yaml(),
            r#"
version: 1
defaults:
  targets: [claude-code, codex, antigravity]
direct:
  - id: doc-skill-0
scenes:
  alpha:
    trigger:
      description: Alpha workflows
    skills:
      - id: doc-skill-1
      - id: doc-skill-2
      - id: script-skill-0
      - id: script-skill-1
  beta:
    trigger:
      description: Beta workflows
    skills:
      - id: doc-skill-3
      - id: doc-skill-4
      - id: script-skill-2
  gamma:
    trigger:
      description: Gamma workflows
    skills:
      - id: doc-skill-5
      - id: doc-skill-6
      - id: doc-skill-7
      - id: script-skill-3
"#,
        )
        .unwrap();

        let compiled = compile(
            &paths,
            &mut db,
            &CompileOptions {
                scope: CompileScope::Global,
                user_home: user_home.clone(),
                shared: true,
                force: true,
                ..CompileOptions::default()
            },
        )
        .unwrap();
        assert!(compiled.in_sync);

        // Run concurrent read-only check passes in the same process (matching multi-threaded Web UI)
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(6));
        let mut handles = Vec::new();
        for worker_idx in 0..6usize {
            let paths = paths.clone();
            let user_home = user_home.clone();
            let barrier = std::sync::Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                let mut local_db = StateDb::open(&paths.state_db()).unwrap();
                barrier.wait();
                // Slight stagger so earlier workers drop their preview dir while siblings are mid-hash
                std::thread::sleep(std::time::Duration::from_millis((worker_idx as u64) * 5));
                for iter in 0..4 {
                    let report = compile(
                        &paths,
                        &mut local_db,
                        &CompileOptions {
                            scope: CompileScope::Global,
                            user_home: user_home.clone(),
                            dry_run: true,
                            check: true,
                            shared: true,
                            allow_downgrade: true,
                            ..CompileOptions::default()
                        },
                    )
                    .unwrap_or_else(|e| {
                        panic!("worker {worker_idx} iter {iter} failed with race error: {e}")
                    });
                    assert!(
                        report.in_sync,
                        "worker {worker_idx} iter {iter} reported false drift: {:?}",
                        report.drift
                    );
                    assert!(
                        report.actions.iter().all(|a| a.action == "unchanged"),
                        "worker {worker_idx} iter {iter} reported non-unchanged actions"
                    );
                }
            }));
        }

        for h in handles {
            h.join().expect("concurrent check worker panicked");
        }
    }
}
