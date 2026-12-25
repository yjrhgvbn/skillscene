use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::adapters::{DeployScope, ResolvedTargetDir, ToolRegistry};
use crate::error::{AppError, ErrorCode, Result};
use crate::schema::{
    is_claude_reserved_name, scan_skill_dir, validate_extends_entry, validate_skill_id,
    validate_subdir_path, AgentsMdMode, BudgetGuard, CustomToolConfig, GitStrategy, GlobalConfig,
    LockedSkill, Lockfile, ProjectConfig, SceneConfig, SceneMountMode, SceneTrigger, SkillAnalysis,
    SkillCapability, SubdirMode, SyncMode, Tier1CapabilityPolicy, ToolTarget, TriggerMode,
    CLAUDE_COMBINED_DESC_LIMIT_CHARS,
};
use crate::store::{hash_directory, SkillRecord, SkillScenePaths, StateDb};

/// Scope selector for `compile` and `clean`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CompileScope {
    Global,
    Project,
    #[default]
    All,
}

impl CompileScope {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::Project => "project",
            Self::All => "all",
        }
    }

    pub const fn includes_global(self) -> bool {
        matches!(self, Self::Global | Self::All)
    }

    pub const fn includes_project(self) -> bool {
        matches!(self, Self::Project | Self::All)
    }
}

impl FromStr for CompileScope {
    type Err = AppError;

    fn from_str(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "global" => Ok(Self::Global),
            "project" => Ok(Self::Project),
            "all" => Ok(Self::All),
            other => Err(AppError::invalid_config(format!(
                "Unknown compile scope '{}'. Valid values: global, project, all",
                other
            ))),
        }
    }
}

/// Origin of a resolved skill directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PlannedSkillSource {
    CentralStore {
        skill_id: String,
        dir: PathBuf,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source_uri: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resolved_commit: Option<String>,
    },
    ProjectLocal {
        ref_id: String,
        dir: PathBuf,
    },
}

impl PlannedSkillSource {
    pub fn dir(&self) -> &Path {
        match self {
            Self::CentralStore { dir, .. } | Self::ProjectLocal { dir, .. } => dir,
        }
    }

    pub fn skill_id(&self) -> Option<&str> {
        match self {
            Self::CentralStore { skill_id, .. } => Some(skill_id.as_str()),
            Self::ProjectLocal { .. } => None,
        }
    }
}

/// Resolved Tier 0 direct skill ready for deployment.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlannedDirectSkill {
    pub artifact_name: String,
    pub source: PlannedSkillSource,
    pub analysis: SkillAnalysis,
    pub content_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Effective mounting strategy resolved for a member skill inside a Tier 1 scene.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResolvedMountMode {
    /// Physically inlined into `scene-<id>/references/<skill-id>/guide.md`.
    Inline,
    /// Mounted silently at top-level `<skills_dir>/<skill-id>/` as a Tier 0-Stub.
    Stub,
    /// Already mounted as full Tier 0 (`direct`) in the same scope; scene routes to it without overwriting.
    DirectReference,
}

impl ResolvedMountMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Inline => "inline",
            Self::Stub => "stub",
            Self::DirectReference => "direct_reference",
        }
    }
}

/// Resolved Tier 0-Stub skill compiled at top-level `<skills_dir>/<skill-id>/` with a silent
/// `"Via scene-..."` description while preserving 100% of native capabilities (`scripts/`, `context: fork`, etc.).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlannedTier0Stub {
    pub artifact_name: String,
    pub skill_id: String,
    pub source_dir: PathBuf,
    pub analysis: SkillAnalysis,
    pub content_sha256: String,
    /// Sorted, deduplicated scene IDs referencing this stub.
    pub referenced_by_scenes: Vec<String>,
    /// Deterministic placeholder description written into the stub copy's frontmatter.
    pub stub_description: String,
}

/// Resolved Tier 1 scene member ready for materialization or native stub routing.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlannedSceneMember {
    pub skill_id: String,
    pub source_dir: PathBuf,
    pub analysis: SkillAnalysis,
    pub content_sha256: String,
    #[serde(default)]
    pub requested_mount: SceneMountMode,
    pub resolved_mount: ResolvedMountMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub use_when: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub downgraded_capabilities: Vec<SkillCapability>,
}

/// Resolved Tier 1 materialized scene package ready for compilation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlannedScene {
    pub scene_id: String,
    pub artifact_name: String,
    pub trigger: SceneTrigger,
    pub members: Vec<PlannedSceneMember>,
}

/// Resolved subdirectory-scoped deployment plan (`<project>/<rel_path>/<tool_skills_dir>/`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlannedSubdirScope {
    pub rel_path: String,
    pub mode: SubdirMode,
    pub subdir_root: PathBuf,
    pub targets: Vec<ResolvedTargetDir>,
    pub direct_skills: Vec<PlannedDirectSkill>,
    #[serde(default)]
    pub tier0_stubs: Vec<PlannedTier0Stub>,
    pub scenes: Vec<PlannedScene>,
}

/// Complete compilation plan for one scope (global or project).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScopePlan {
    pub scope: DeployScope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_root: Option<PathBuf>,
    pub git_strategy: GitStrategy,
    pub agents_md: AgentsMdMode,
    pub has_local_override: bool,
    pub sync_mode: SyncMode,
    pub strict_sandbox: bool,
    pub budget_guard: BudgetGuard,
    pub effective_tools: Vec<ToolTarget>,
    pub targets: Vec<ResolvedTargetDir>,
    pub direct_skills: Vec<PlannedDirectSkill>,
    #[serde(default)]
    pub tier0_stubs: Vec<PlannedTier0Stub>,
    pub scenes: Vec<PlannedScene>,
    pub tier2_pool_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subdir_plans: Vec<PlannedSubdirScope>,
}

/// Combined compilation plan spanning global and/or project scopes.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompilePlan {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub global: Option<ScopePlan>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<ScopePlan>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub custom_tools: BTreeMap<String, CustomToolConfig>,
    pub warnings: Vec<String>,
    pub next_actions: Vec<String>,
    pub lockfile_entries: BTreeMap<String, LockedSkill>,
}

/// Parameters controlling how `build_compile_plan` resolves configs and enforces gates.
#[derive(Debug, Clone)]
pub struct PlanRequest<'a> {
    pub scope: CompileScope,
    pub project_root: Option<&'a Path>,
    pub user_home: &'a Path,
    pub target_filter: Option<&'a [ToolTarget]>,
    pub allow_downgrade: bool,
}

fn resolve_central_skill(
    paths: &SkillScenePaths,
    db: &StateDb,
    skill_id: &str,
) -> Result<(PathBuf, Option<SkillRecord>, SkillAnalysis, String)> {
    let dir = paths.skill_dir(skill_id);
    if !dir.is_dir() {
        return Err(AppError::with_hint(
            ErrorCode::E_NOT_FOUND,
            format!(
                "Skill '{}' is declared in config but missing from central store '{}'",
                skill_id,
                dir.display()
            ),
            format!(
                "Install it via `skillscene lib add <source> --id {}` or adopt it with `skillscene lib adopt`.",
                skill_id
            ),
        ));
    }
    let record = db.get_skill(skill_id)?;
    let analysis = scan_skill_dir(&dir)?;
    let content_sha256 = hash_directory(&dir)?;
    Ok((dir, record, analysis, content_sha256))
}

fn resolve_project_local_skill(
    project_root: &Path,
    ref_id: &str,
) -> Result<(String, PathBuf, SkillAnalysis, String)> {
    let rel = ref_id.strip_prefix("./").ok_or_else(|| {
        AppError::invalid_config(format!(
            "Expected relative project skill reference starting with './', got '{}'",
            ref_id
        ))
    })?;
    let dir = project_root.join(rel);
    if !dir.is_dir() {
        return Err(AppError::not_found(format!(
            "Project-local skill directory '{}' does not exist",
            dir.display()
        )));
    }
    let analysis = scan_skill_dir(&dir)?;
    let artifact_name = dir
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| {
            AppError::invalid_config(format!(
                "Project-local skill path '{}' has no valid directory name",
                ref_id
            ))
        })?
        .to_string();
    validate_skill_id(&artifact_name)?;
    let content_sha256 = hash_directory(&dir)?;
    Ok((artifact_name, dir, analysis, content_sha256))
}

fn claude_when_to_use_len(analysis: &SkillAnalysis) -> usize {
    analysis
        .frontmatter
        .extra
        .get("when_to_use")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().chars().count())
        .unwrap_or(0)
}

fn check_claude_reserved_direct(name: &str, targets: &[ToolTarget]) -> Result<()> {
    if targets.iter().any(ToolTarget::is_claude_code) && is_claude_reserved_name(name) {
        return Err(AppError::with_hint(
            ErrorCode::E_INVALID_CONFIG,
            format!(
                "Skill name '{}' collides with a Claude Code reserved name ('synced' or 'anthropic-skills*')",
                name
            ),
            "Rename the skill ID before deploying to claude-code.",
        ));
    }
    Ok(())
}

fn check_direct_budgets(
    skill: &PlannedDirectSkill,
    targets: &[ToolTarget],
    budget_guard: &BudgetGuard,
    warnings: &mut Vec<String>,
) -> Result<()> {
    check_claude_reserved_direct(&skill.artifact_name, targets)?;

    if targets.iter().any(ToolTarget::is_claude_code) {
        let combined = skill.analysis.description_chars + claude_when_to_use_len(&skill.analysis);
        if combined > CLAUDE_COMBINED_DESC_LIMIT_CHARS {
            return Err(AppError::budget_exceeded(
                format!(
                    "Tier 0 skill '{}' has combined description + when_to_use length of {} chars, exceeding Claude Code limit ({})",
                    skill.artifact_name, combined, CLAUDE_COMBINED_DESC_LIMIT_CHARS
                ),
                "Shorten the skill's frontmatter description / when_to_use to <= 1,536 characters.",
            ));
        }
    }

    if skill.analysis.description_chars > budget_guard.max_desc_chars {
        warnings.push(format!(
            "Tier 0 skill '{}' description is {} chars (> {} standard limit; Roo Code/Copilot may reject or truncate)",
            skill.artifact_name, skill.analysis.description_chars, budget_guard.max_desc_chars
        ));
    }

    if targets.iter().any(ToolTarget::is_codex)
        && skill.analysis.description_bytes > budget_guard.codex_desc_warn_bytes
    {
        warnings.push(format!(
            "Tier 0 skill '{}' description is {} bytes (> {}B Codex guideline)",
            skill.artifact_name, skill.analysis.description_bytes, budget_guard.codex_desc_warn_bytes
        ));
    }

    Ok(())
}

fn check_scene_budgets(
    scene_id: &str,
    trigger: &SceneTrigger,
    member_count: usize,
    targets: &[ToolTarget],
    budget_guard: &BudgetGuard,
    warnings: &mut Vec<String>,
) -> Result<()> {
    let desc = trigger.description.trim();
    if desc.is_empty() {
        return Err(AppError::invalid_config(format!(
            "Scene '{}' trigger.description must not be empty",
            scene_id
        )));
    }

    let desc_chars = desc.chars().count();
    if desc_chars > budget_guard.max_desc_chars {
        return Err(AppError::budget_exceeded(
            format!(
                "Scene '{}' description is {} chars, exceeding max_desc_chars ({})",
                scene_id, desc_chars, budget_guard.max_desc_chars
            ),
            "Tighten trigger.description so core keywords fit within <= 1,024 characters.",
        ));
    }

    if targets.iter().any(ToolTarget::is_claude_code) && desc_chars > CLAUDE_COMBINED_DESC_LIMIT_CHARS {
        return Err(AppError::budget_exceeded(
            format!(
                "Scene '{}' description is {} chars, exceeding Claude Code combined cap ({})",
                scene_id, desc_chars, CLAUDE_COMBINED_DESC_LIMIT_CHARS
            ),
            "Shorten trigger.description to <= 1,536 characters.",
        ));
    }

    if desc.len() > budget_guard.codex_desc_warn_bytes {
        warnings.push(format!(
            "Scene '{}' description is {} bytes (> {}B Codex guideline); ensure core routing keywords appear in the first 220 bytes",
            scene_id,
            desc.len(),
            budget_guard.codex_desc_warn_bytes
        ));
    }

    match trigger.mode {
        TriggerMode::Implicit if member_count > 8 => {
            warnings.push(format!(
                "Implicit scene '{}' has {} skills (recommended <= 8 to avoid Hop 1 trigger dilution)",
                scene_id, member_count
            ));
        }
        TriggerMode::Explicit | TriggerMode::AgentsMd if member_count > 20 => {
            warnings.push(format!(
                "Scene '{}' has {} skills (recommended <= 20; consider splitting or demoting long-tail skills to Tier 2)",
                scene_id, member_count
            ));
        }
        _ => {}
    }

    Ok(())
}

struct SceneResolveCtx<'a> {
    paths: &'a SkillScenePaths,
    db: &'a StateDb,
    budget_guard: &'a BudgetGuard,
    effective_tools: &'a [ToolTarget],
    direct_ids: &'a BTreeSet<String>,
    allow_downgrade: bool,
    global_force_scene_subdir: bool,
}

struct StubAccumulator {
    source_dir: PathBuf,
    analysis: SkillAnalysis,
    content_sha256: String,
    referenced_by_scenes: BTreeSet<String>,
}

/// Builds deterministic silent stub description: `"Via scene-a"` or `"Via scene-a, scene-b"`.
pub fn format_stub_description(scene_ids: &[String]) -> String {
    let unique: BTreeSet<&str> = scene_ids.iter().map(String::as_str).collect();
    let refs: Vec<String> = unique.into_iter().map(|id| format!("scene-{id}")).collect();
    format!("Via {}", refs.join(", "))
}

fn finalize_tier0_stubs(
    acc: BTreeMap<String, StubAccumulator>,
    scope_label: &str,
    direct_count: usize,
    budget_guard: &BudgetGuard,
    warnings: &mut Vec<String>,
) -> Vec<PlannedTier0Stub> {
    let stubs: Vec<PlannedTier0Stub> = acc
        .into_iter()
        .map(|(skill_id, item)| {
            let referenced_by_scenes: Vec<String> = item.referenced_by_scenes.into_iter().collect();
            let stub_description = format_stub_description(&referenced_by_scenes);
            PlannedTier0Stub {
                artifact_name: skill_id.clone(),
                skill_id,
                source_dir: item.source_dir,
                analysis: item.analysis,
                content_sha256: item.content_sha256,
                referenced_by_scenes,
                stub_description,
            }
        })
        .collect();

    let total_top_level = direct_count + stubs.len();
    if total_top_level > budget_guard.max_stub_entries_warn {
        warnings.push(format!(
            "{} scope mounts {} top-level native entries ({} Tier 0 direct + {} Tier 0-Stub), exceeding max_stub_entries_warn ({}); Codex reserves ~100 tokens baseline per top-level entry (ENTRY_TOKENS = 100)",
            scope_label,
            total_top_level,
            direct_count,
            stubs.len(),
            budget_guard.max_stub_entries_warn
        ));
    }

    stubs
}

fn resolve_scene_members(
    ctx: &SceneResolveCtx<'_>,
    scene_id: &str,
    scene: &SceneConfig,
    stub_acc: &mut BTreeMap<String, StubAccumulator>,
    warnings: &mut Vec<String>,
    lock_entries: &mut BTreeMap<String, LockedSkill>,
) -> Result<Vec<PlannedSceneMember>> {
    let mut members = Vec::with_capacity(scene.skills.len());
    let scene_force_subdir = scene.force_subdir.unwrap_or(ctx.global_force_scene_subdir);

    for entry in &scene.skills {
        if !entry.enabled {
            continue;
        }
        let member_force_subdir = entry.force_subdir || scene_force_subdir;
        let (dir, record, analysis, content_sha256) =
            resolve_central_skill(ctx.paths, ctx.db, &entry.id)?;

        let blocking_caps: Vec<SkillCapability> = analysis
            .capabilities
            .iter()
            .copied()
            .filter(|c| c.blocks_tier1())
            .collect();

        let mut downgraded_capabilities = Vec::new();
        let resolved_mount = if ctx.direct_ids.contains(&entry.id) {
            // Same-scope full Tier 0 always takes precedence: never overwrite full Tier 0 with a stub.
            ResolvedMountMode::DirectReference
        } else {
            match entry.mount {
                SceneMountMode::Stub => {
                    check_claude_reserved_direct(&entry.id, ctx.effective_tools)?;
                    let item = stub_acc
                        .entry(entry.id.clone())
                        .or_insert_with(|| StubAccumulator {
                            source_dir: dir.clone(),
                            analysis: analysis.clone(),
                            content_sha256: content_sha256.clone(),
                            referenced_by_scenes: BTreeSet::new(),
                        });
                    item.referenced_by_scenes.insert(scene_id.to_string());
                    ResolvedMountMode::Stub
                }
                SceneMountMode::Inline => {
                    if !blocking_caps.is_empty()
                        && !member_force_subdir
                        && ctx.budget_guard.effective_tier1_policy().is_some()
                    {
                        let cap_names: Vec<&str> =
                            blocking_caps.iter().map(|c| c.as_str()).collect();
                        if !ctx.allow_downgrade {
                            return Err(AppError::with_details(
                                ErrorCode::E_CAPABILITY_VIOLATION,
                                format!(
                                    "Skill '{}' with explicit `mount: inline` cannot be inlined into Tier 1 scene '{}' because it requires native host capabilities: {}",
                                    entry.id,
                                    scene_id,
                                    cap_names.join(", ")
                                ),
                                Some(format!(
                                    "Switch to `mount: stub` (or `auto`) to preserve native capabilities via Tier 0-Stub, promote with `skillscene scene promote {} --to tier0`, or pass `--allow-downgrade`.",
                                    entry.id
                                )),
                                serde_json::json!({
                                    "scene_id": scene_id,
                                    "skill_id": entry.id,
                                    "requested_mount": "inline",
                                    "blocking_capabilities": cap_names,
                                    "script_files": analysis.script_files,
                                    "dynamic_commands": analysis.dynamic_commands,
                                }),
                            ));
                        }
                        warnings.push(format!(
                            "Downgrading skill '{}' into Tier 1 scene '{}' (--allow-downgrade): native capabilities stripped: {}",
                            entry.id,
                            scene_id,
                            cap_names.join(", ")
                        ));
                        downgraded_capabilities = blocking_caps;
                    }
                    ResolvedMountMode::Inline
                }
                SceneMountMode::Auto => {
                    if blocking_caps.is_empty() || member_force_subdir {
                        ResolvedMountMode::Inline
                    } else {
                        match ctx.budget_guard.effective_tier1_policy() {
                            Some(Tier1CapabilityPolicy::Stub) => {
                                check_claude_reserved_direct(&entry.id, ctx.effective_tools)?;
                                let item = stub_acc.entry(entry.id.clone()).or_insert_with(|| {
                                    StubAccumulator {
                                        source_dir: dir.clone(),
                                        analysis: analysis.clone(),
                                        content_sha256: content_sha256.clone(),
                                        referenced_by_scenes: BTreeSet::new(),
                                    }
                                });
                                item.referenced_by_scenes.insert(scene_id.to_string());
                                ResolvedMountMode::Stub
                            }
                            Some(Tier1CapabilityPolicy::Block) => {
                                let cap_names: Vec<&str> =
                                    blocking_caps.iter().map(|c| c.as_str()).collect();
                                if !ctx.allow_downgrade {
                                    return Err(AppError::with_details(
                                        ErrorCode::E_CAPABILITY_VIOLATION,
                                        format!(
                                            "Skill '{}' cannot be compiled into Tier 1 scene '{}' under tier1_capability_policy=block because it requires native host capabilities: {}",
                                            entry.id,
                                            scene_id,
                                            cap_names.join(", ")
                                        ),
                                        Some(format!(
                                            "Promote to Tier 0 with `skillscene scene promote {} --to tier0`, set `mount: stub`, or re-run with `--allow-downgrade`.",
                                            entry.id
                                        )),
                                        serde_json::json!({
                                            "scene_id": scene_id,
                                            "skill_id": entry.id,
                                            "blocking_capabilities": cap_names,
                                            "script_files": analysis.script_files,
                                            "dynamic_commands": analysis.dynamic_commands,
                                        }),
                                    ));
                                }
                                warnings.push(format!(
                                    "Downgrading skill '{}' into Tier 1 scene '{}' (--allow-downgrade): native capabilities stripped: {}",
                                    entry.id,
                                    scene_id,
                                    cap_names.join(", ")
                                ));
                                downgraded_capabilities = blocking_caps;
                                ResolvedMountMode::Inline
                            }
                            None => {
                                let cap_names: Vec<&str> =
                                    blocking_caps.iter().map(|c| c.as_str()).collect();
                                warnings.push(format!(
                                    "Inlining elevated skill '{}' into Tier 1 scene '{}' (enforce_tier1_capability_gate=false): native capabilities stripped: {}",
                                    entry.id,
                                    scene_id,
                                    cap_names.join(", ")
                                ));
                                downgraded_capabilities = blocking_caps;
                                ResolvedMountMode::Inline
                            }
                        }
                    }
                }
            }
        };

        lock_entries.entry(entry.id.clone()).or_insert_with(|| {
            build_locked_skill(&record, &dir, &content_sha256, &analysis)
        });

        members.push(PlannedSceneMember {
            skill_id: entry.id.clone(),
            source_dir: dir,
            analysis,
            content_sha256,
            requested_mount: entry.mount,
            resolved_mount,
            role: entry.role.clone(),
            use_when: entry.use_when.clone(),
            note: entry.note.clone(),
            downgraded_capabilities,
        });
    }

    Ok(members)
}

fn build_locked_skill(
    record: &Option<SkillRecord>,
    dir: &Path,
    content_sha256: &str,
    analysis: &SkillAnalysis,
) -> LockedSkill {
    let (source, resolved_commit) = match record {
        Some(r) => (
            if r.source_uri.is_empty() {
                format!("{}:{}", r.source_type, r.id)
            } else {
                r.source_uri.clone()
            },
            r.resolved_commit.clone(),
        ),
        None => (format!("local:{}", dir.display()), None),
    };
    LockedSkill {
        source,
        resolved_commit,
        content_sha256: content_sha256.to_string(),
        capabilities: analysis.capabilities.clone(),
        risk_level: analysis.risk_level,
        tier_restriction: analysis.tier_restriction,
    }
}

fn compute_tier2_pool(
    db: &StateDb,
    global_cfg: &GlobalConfig,
    direct_skills: &[PlannedDirectSkill],
    scenes: &[PlannedScene],
) -> Result<Vec<String>> {
    if !global_cfg.tier2.index_all_library {
        return Ok(Vec::new());
    }
    let mut mounted = BTreeSet::new();
    for d in direct_skills {
        if let Some(id) = d.source.skill_id() {
            mounted.insert(id.to_string());
        }
    }
    for s in scenes {
        for m in &s.members {
            mounted.insert(m.skill_id.clone());
        }
    }
    let excluded: BTreeSet<&str> = global_cfg
        .tier2
        .exclude_from_search
        .iter()
        .map(String::as_str)
        .collect();

    let all_skills = db.list_skills()?;
    Ok(all_skills
        .into_iter()
        .map(|r| r.id)
        .filter(|id| !mounted.contains(id) && !excluded.contains(id.as_str()))
        .collect())
}

fn filter_targets(configured: &[ToolTarget], filter: Option<&[ToolTarget]>) -> Result<Vec<ToolTarget>> {
    match filter {
        None | Some([]) => Ok(configured.to_vec()),
        Some(f) => {
            let mut out = Vec::new();
            for t in f {
                if !out.contains(t) {
                    out.push(t.clone());
                }
            }
            Ok(out)
        }
    }
}

/// Builds a deterministic compilation plan from `scenes.yaml`, optional `.skillscene.yaml` (+ `.skillscene.local.yaml`),
/// central store contents, and `StateDb`, validating capability gates, budgets, and inheritance rules.
pub fn build_compile_plan(
    paths: &SkillScenePaths,
    db: &StateDb,
    req: &PlanRequest<'_>,
) -> Result<CompilePlan> {
    let global_cfg = GlobalConfig::load_or_default(&paths.scenes_yaml())?;
    let registry = ToolRegistry::with_custom(&global_cfg.custom_tools);
    let mut warnings = global_cfg.validate()?;
    let mut next_actions = Vec::new();
    let mut lockfile_entries = BTreeMap::new();

    // ---- Global scope plan ----
    let global_plan = if req.scope.includes_global() {
        let effective_tools = filter_targets(&global_cfg.defaults.targets, req.target_filter)?;
        registry.validate_targets(&effective_tools)?;
        let targets = registry.resolve_global_write_targets(req.user_home, &effective_tools)?;
        let budget_guard = global_cfg.defaults.budget_guard.clone();

        let mut direct_skills = Vec::new();
        for entry in &global_cfg.direct {
            let (dir, record, analysis, content_sha256) =
                resolve_central_skill(paths, db, &entry.id)?;
            let planned = PlannedDirectSkill {
                artifact_name: entry.id.clone(),
                source: PlannedSkillSource::CentralStore {
                    skill_id: entry.id.clone(),
                    dir,
                    source_uri: record.as_ref().map(|r| r.source_uri.clone()),
                    resolved_commit: record.as_ref().and_then(|r| r.resolved_commit.clone()),
                },
                analysis,
                content_sha256,
                reason: entry.reason.clone(),
            };
            check_direct_budgets(&planned, &effective_tools, &budget_guard, &mut warnings)?;
            direct_skills.push(planned);
        }

        let direct_ids: BTreeSet<String> = direct_skills
            .iter()
            .map(|d| d.artifact_name.clone())
            .collect();

        let mut scenes = Vec::new();
        let mut global_locks = BTreeMap::new();
        let mut global_stubs = BTreeMap::new();
        let resolve_ctx = SceneResolveCtx {
            paths,
            db,
            budget_guard: &budget_guard,
            effective_tools: &effective_tools,
            direct_ids: &direct_ids,
            allow_downgrade: req.allow_downgrade,
            global_force_scene_subdir: global_cfg.defaults.force_scene_subdir,
        };
        for (scene_id, scene_cfg) in &global_cfg.scenes {
            if !scene_cfg.enabled {
                continue;
            }
            check_scene_budgets(
                scene_id,
                &scene_cfg.trigger,
                scene_cfg.skills.len(),
                &effective_tools,
                &budget_guard,
                &mut warnings,
            )?;
            let members = resolve_scene_members(
                &resolve_ctx,
                scene_id,
                scene_cfg,
                &mut global_stubs,
                &mut warnings,
                &mut global_locks,
            )?;
            scenes.push(PlannedScene {
                scene_id: scene_id.clone(),
                artifact_name: format!("scene-{scene_id}"),
                trigger: scene_cfg.trigger.clone(),
                members,
            });
        }

        let tier0_stubs = finalize_tier0_stubs(
            global_stubs,
            "Global",
            direct_skills.len(),
            &budget_guard,
            &mut warnings,
        );
        let tier2_pool_ids = compute_tier2_pool(db, &global_cfg, &direct_skills, &scenes)?;

        Some(ScopePlan {
            scope: DeployScope::Global,
            project_root: None,
            git_strategy: GitStrategy::LocalExclude,
            agents_md: AgentsMdMode::Off,
            has_local_override: false,
            sync_mode: global_cfg.defaults.sync_mode,
            strict_sandbox: global_cfg.defaults.strict_sandbox,
            budget_guard,
            effective_tools,
            targets,
            direct_skills,
            tier0_stubs,
            scenes,
            tier2_pool_ids,
            subdir_plans: Vec::new(),
        })
    } else {
        None
    };

    // ---- Project scope plan ----
    let project_plan = if req.scope.includes_project() {
        let project_root = match req.project_root {
            Some(p) => p.to_path_buf(),
            None if req.scope == CompileScope::Project => {
                return Err(AppError::invalid_config(
                    "Project scope compile requires a project_root directory containing .skillscene.yaml",
                ));
            }
            None => PathBuf::new(),
        };

        let should_load_project = !project_root.as_os_str().is_empty()
            && (req.scope == CompileScope::Project
                || project_root.join(".skillscene.yaml").is_file());

        if should_load_project {
            let loaded = ProjectConfig::load_with_local(&project_root)?;
            warnings.extend(loaded.warnings);
            let proj_cfg = loaded.config;
            let effective_tools = filter_targets(&proj_cfg.targets, req.target_filter)?;
            registry.validate_targets(&effective_tools)?;
            for tool in &effective_tools {
                if registry
                    .get(tool)
                    .is_some_and(|spec| spec.project_skills_dir.is_none())
                {
                    warnings.push(format!(
                        "Custom tool '{}' has no project_skills_dir configured; skipped for project scope",
                        tool.as_str()
                    ));
                }
            }
            let targets = registry.resolve_project_write_targets(&project_root, &effective_tools)?;
            let budget_guard = global_cfg.defaults.budget_guard.clone();

            // 1. Resolve `extends: [global:<scene-id>]`
            let mut effective_scenes: BTreeMap<String, SceneConfig> = BTreeMap::new();
            let mut inherited_skill_ids: BTreeSet<String> = BTreeSet::new();
            for ext in &proj_cfg.extends {
                let scene_id = validate_extends_entry(ext)?;
                let Some(global_scene) = global_cfg.scenes.get(&scene_id) else {
                    return Err(AppError::with_hint(
                        ErrorCode::E_NOT_FOUND,
                        format!(
                            "Project extends 'global:{}', but scene '{}' does not exist in global scenes.yaml",
                            scene_id, scene_id
                        ),
                        format!("Create the scene globally with `skillscene scene create {}` or remove it from extends.", scene_id),
                    ));
                };
                for s in &global_scene.skills {
                    inherited_skill_ids.insert(s.id.clone());
                }
                effective_scenes.insert(scene_id, global_scene.clone());
            }

            // 2. Apply project scene patches (override trigger, remove, add/update skills)
            for (scene_id, patch) in &proj_cfg.scenes {
                let entry = match effective_scenes.get_mut(scene_id) {
                    Some(existing) => existing,
                    None => {
                        let Some(trigger) = patch.trigger.clone() else {
                            return Err(AppError::with_hint(
                                ErrorCode::E_INVALID_CONFIG,
                                format!(
                                    "Project scene '{}' is not in `extends` and does not define a `trigger`",
                                    scene_id
                                ),
                                format!(
                                    "Add `global:{}` to `extends` or provide a `trigger` block under `scenes.{}`.",
                                    scene_id, scene_id
                                ),
                            ));
                        };
                        effective_scenes.insert(
                            scene_id.clone(),
                            SceneConfig {
                                enabled: true,
                                force_subdir: None,
                                trigger,
                                skills: Vec::new(),
                            },
                        );
                        effective_scenes.get_mut(scene_id).expect("just inserted")
                    }
                };

                if let Some(ref trigger) = patch.trigger {
                    entry.trigger = trigger.clone();
                }

                let remove_set: BTreeSet<&str> = patch.remove.iter().map(String::as_str).collect();
                entry
                    .skills
                    .retain(|s| !remove_set.contains(s.id.as_str()));

                for add_skill in &patch.add {
                    if let Some(existing) = entry.skills.iter_mut().find(|s| s.id == add_skill.id) {
                        *existing = add_skill.clone();
                    } else {
                        entry.skills.push(add_skill.clone());
                    }
                }
            }

            // 3. Enforce `direct.exclude` semantic boundary (ONLY filters extends-inherited items; cannot mask global direct)
            let global_direct_ids: BTreeSet<&str> =
                global_cfg.direct.iter().map(|d| d.id.as_str()).collect();
            let direct_exclude_set: BTreeSet<&str> =
                proj_cfg.direct.exclude.iter().map(String::as_str).collect();
            for ex in &proj_cfg.direct.exclude {
                if global_direct_ids.contains(ex.as_str()) && !inherited_skill_ids.contains(ex) {
                    warnings.push(format!(
                        "Project direct.exclude '{}' cannot mask a globally deployed Tier 0 skill; direct.exclude only filters extends-inherited items",
                        ex
                    ));
                }
            }

            // 4. Resolve project Tier 0 `direct.add` (supporting both central IDs and `./local-skills/...`)
            let mut direct_skills = Vec::new();
            let mut seen_artifacts = BTreeSet::new();
            for entry in &proj_cfg.direct.add {
                if direct_exclude_set.contains(entry.id.as_str()) {
                    continue;
                }
                let planned = if entry.id.starts_with("./") {
                    let (artifact_name, dir, analysis, content_sha256) =
                        resolve_project_local_skill(&project_root, &entry.id)?;
                    lockfile_entries.insert(
                        artifact_name.clone(),
                        LockedSkill {
                            source: format!("project:{}", entry.id),
                            resolved_commit: None,
                            content_sha256: content_sha256.clone(),
                            capabilities: analysis.capabilities.clone(),
                            risk_level: analysis.risk_level,
                            tier_restriction: analysis.tier_restriction,
                        },
                    );
                    PlannedDirectSkill {
                        artifact_name,
                        source: PlannedSkillSource::ProjectLocal {
                            ref_id: entry.id.clone(),
                            dir,
                        },
                        analysis,
                        content_sha256,
                        reason: entry.reason.clone(),
                    }
                } else {
                    let (dir, record, analysis, content_sha256) =
                        resolve_central_skill(paths, db, &entry.id)?;
                    lockfile_entries.insert(
                        entry.id.clone(),
                        build_locked_skill(&record, &dir, &content_sha256, &analysis),
                    );
                    PlannedDirectSkill {
                        artifact_name: entry.id.clone(),
                        source: PlannedSkillSource::CentralStore {
                            skill_id: entry.id.clone(),
                            dir,
                            source_uri: record.as_ref().map(|r| r.source_uri.clone()),
                            resolved_commit: record
                                .as_ref()
                                .and_then(|r| r.resolved_commit.clone()),
                        },
                        analysis,
                        content_sha256,
                        reason: entry.reason.clone(),
                    }
                };

                if !seen_artifacts.insert(planned.artifact_name.clone()) {
                    return Err(AppError::invalid_config(format!(
                        "Duplicate project Tier 0 artifact name '{}'",
                        planned.artifact_name
                    )));
                }
                check_direct_budgets(&planned, &effective_tools, &budget_guard, &mut warnings)?;
                direct_skills.push(planned);
            }

            if direct_skills.len() > 15 {
                warnings.push(format!(
                    "Project Tier 0 direct list has {} skills (recommended <= 15)",
                    direct_skills.len()
                ));
            }

            // 5. Resolve project Tier 1 scenes (with Tier 0-Stub / capability gate & budgets)
            let direct_ids: BTreeSet<String> = direct_skills
                .iter()
                .map(|d| d.artifact_name.clone())
                .collect();
            let mut scenes = Vec::new();
            let mut project_stubs = BTreeMap::new();
            let resolve_ctx = SceneResolveCtx {
                paths,
                db,
                budget_guard: &budget_guard,
                effective_tools: &effective_tools,
                direct_ids: &direct_ids,
                allow_downgrade: req.allow_downgrade,
                global_force_scene_subdir: global_cfg.defaults.force_scene_subdir,
            };
            for (scene_id, scene_cfg) in &effective_scenes {
                if !scene_cfg.enabled {
                    continue;
                }
                check_scene_budgets(
                    scene_id,
                    &scene_cfg.trigger,
                    scene_cfg.skills.len(),
                    &effective_tools,
                    &budget_guard,
                    &mut warnings,
                )?;
                let members = resolve_scene_members(
                    &resolve_ctx,
                    scene_id,
                    scene_cfg,
                    &mut project_stubs,
                    &mut warnings,
                    &mut lockfile_entries,
                )?;
                scenes.push(PlannedScene {
                    scene_id: scene_id.clone(),
                    artifact_name: format!("scene-{scene_id}"),
                    trigger: scene_cfg.trigger.clone(),
                    members,
                });
            }

            let tier0_stubs = finalize_tier0_stubs(
                project_stubs,
                "Project",
                direct_skills.len(),
                &budget_guard,
                &mut warnings,
            );
            // Ensure every project Tier 0-Stub is captured in skillscene.lock
            for stub in &tier0_stubs {
                lockfile_entries.entry(stub.skill_id.clone()).or_insert_with(|| {
                    let record = db.get_skill(&stub.skill_id).ok().flatten();
                    build_locked_skill(
                        &record,
                        &stub.source_dir,
                        &stub.content_sha256,
                        &stub.analysis,
                    )
                });
            }

            let tier2_pool_ids = compute_tier2_pool(db, &global_cfg, &direct_skills, &scenes)?;

            // 6. Resolve subdirectory-scoped placement rules (`<project>/<subdir>/<tool_skills_dir>/`)
            let mut subdir_plans = Vec::new();
            for rule in &proj_cfg.subdirectories {
                if rule.skills.is_empty() && rule.scenes.is_empty() {
                    continue;
                }
                let norm_rel = validate_subdir_path(&rule.path)?;
                let subdir_root = project_root.join(&norm_rel);
                let mut sub_targets =
                    registry.resolve_project_write_targets(&subdir_root, &effective_tools)?;
                for t in &mut sub_targets {
                    if let Some(ref rel) = t.rel_skills_dir {
                        t.rel_skills_dir = Some(format!("{norm_rel}/{rel}"));
                    }
                }

                let mut sub_direct = Vec::new();
                let mut sub_seen = BTreeSet::new();
                for skill_ref in &rule.skills {
                    let planned = if skill_ref.starts_with("./") {
                        let (artifact_name, dir, analysis, content_sha256) =
                            resolve_project_local_skill(&project_root, skill_ref)?;
                        PlannedDirectSkill {
                            artifact_name,
                            source: PlannedSkillSource::ProjectLocal {
                                ref_id: skill_ref.clone(),
                                dir,
                            },
                            analysis,
                            content_sha256,
                            reason: Some(format!("subdir:{norm_rel}")),
                        }
                    } else {
                        let (dir, record, analysis, content_sha256) =
                            resolve_central_skill(paths, db, skill_ref)?;
                        lockfile_entries.entry(skill_ref.clone()).or_insert_with(|| {
                            build_locked_skill(&record, &dir, &content_sha256, &analysis)
                        });
                        PlannedDirectSkill {
                            artifact_name: skill_ref.clone(),
                            source: PlannedSkillSource::CentralStore {
                                skill_id: skill_ref.clone(),
                                dir,
                                source_uri: record.as_ref().map(|r| r.source_uri.clone()),
                                resolved_commit: record
                                    .as_ref()
                                    .and_then(|r| r.resolved_commit.clone()),
                            },
                            analysis,
                            content_sha256,
                            reason: Some(format!("subdir:{norm_rel}")),
                        }
                    };
                    if sub_seen.insert(planned.artifact_name.clone()) {
                        check_direct_budgets(&planned, &effective_tools, &budget_guard, &mut warnings)?;
                        sub_direct.push(planned);
                    }
                }

                let sub_direct_ids: BTreeSet<String> = sub_direct
                    .iter()
                    .map(|d| d.artifact_name.clone())
                    .collect();
                let mut sub_scenes = Vec::new();
                let mut sub_stubs_acc = BTreeMap::new();
                let sub_resolve_ctx = SceneResolveCtx {
                    paths,
                    db,
                    budget_guard: &budget_guard,
                    effective_tools: &effective_tools,
                    direct_ids: &sub_direct_ids,
                    allow_downgrade: req.allow_downgrade,
                    global_force_scene_subdir: global_cfg.defaults.force_scene_subdir,
                };
                for scene_id in &rule.scenes {
                    let Some(scene_cfg) = effective_scenes
                        .get(scene_id)
                        .or_else(|| global_cfg.scenes.get(scene_id))
                    else {
                        warnings.push(format!(
                            "Subdirectory rule '{}' references unknown scene '{}'",
                            norm_rel, scene_id
                        ));
                        continue;
                    };
                    check_scene_budgets(
                        scene_id,
                        &scene_cfg.trigger,
                        scene_cfg.skills.len(),
                        &effective_tools,
                        &budget_guard,
                        &mut warnings,
                    )?;
                    let members = resolve_scene_members(
                        &sub_resolve_ctx,
                        scene_id,
                        scene_cfg,
                        &mut sub_stubs_acc,
                        &mut warnings,
                        &mut lockfile_entries,
                    )?;
                    sub_scenes.push(PlannedScene {
                        scene_id: scene_id.clone(),
                        artifact_name: format!("scene-{scene_id}"),
                        trigger: scene_cfg.trigger.clone(),
                        members,
                    });
                }
                let sub_stubs = finalize_tier0_stubs(
                    sub_stubs_acc,
                    &format!("Subdir({norm_rel})"),
                    sub_direct.len(),
                    &budget_guard,
                    &mut warnings,
                );

                subdir_plans.push(PlannedSubdirScope {
                    rel_path: norm_rel,
                    mode: rule.mode,
                    subdir_root,
                    targets: sub_targets,
                    direct_skills: sub_direct,
                    tier0_stubs: sub_stubs,
                    scenes: sub_scenes,
                });
            }

            if proj_cfg.git_strategy == GitStrategy::LocalExclude
                && proj_cfg.agents_md == AgentsMdMode::ManagedBlock
                && effective_tools.iter().any(|t| !t.is_claude_code())
            {
                next_actions.push(
                    "Note: under git_strategy=local-exclude, tracked AGENTS.md files will not be mutated."
                        .to_string(),
                );
            }

            Some(ScopePlan {
                scope: DeployScope::Project,
                project_root: Some(project_root),
                git_strategy: proj_cfg.git_strategy,
                agents_md: proj_cfg.agents_md,
                has_local_override: loaded.has_local_override,
                sync_mode: global_cfg.defaults.sync_mode,
                strict_sandbox: global_cfg.defaults.strict_sandbox,
                budget_guard,
                effective_tools,
                targets,
                direct_skills,
                tier0_stubs,
                scenes,
                tier2_pool_ids,
                subdir_plans,
            })
        } else {
            None
        }
    } else {
        None
    };

    Ok(CompilePlan {
        global: global_plan,
        project: project_plan,
        custom_tools: global_cfg.custom_tools,
        warnings,
        next_actions,
        lockfile_entries,
    })
}

/// Constructs a deterministic `skillscene.lock` from a computed `CompilePlan`.
pub fn build_lockfile_from_plan(plan: &CompilePlan) -> Lockfile {
    let mut lock = Lockfile::new(env!("CARGO_PKG_VERSION"));
    lock.skills = plan.lockfile_entries.clone();
    lock
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    fn write_store_skill(paths: &SkillScenePaths, id: &str, frontmatter_extra: &str, with_script: bool) {
        let dir = paths.skill_dir(id);
        fs::create_dir_all(&dir).unwrap();
        let fm = if frontmatter_extra.is_empty() {
            format!("---\nname: {id}\ndescription: Guidelines for {id}.\n---\n# {id}\nBody.\n")
        } else {
            format!(
                "---\nname: {id}\ndescription: Guidelines for {id}.\n{frontmatter_extra}\n---\n# {id}\nBody.\n"
            )
        };
        fs::write(dir.join("SKILL.md"), fm).unwrap();
        if with_script {
            fs::create_dir_all(dir.join("scripts")).unwrap();
            fs::write(dir.join("scripts/run.sh"), "#!/bin/sh\necho hi\n").unwrap();
        }
    }

    #[test]
    fn capability_gate_defaults_to_tier0_stub_and_blocks_explicit_inline_or_block_policy() {
        let tmp = TempDir::new().unwrap();
        let paths = SkillScenePaths::from_home(tmp.path().join("home"));
        paths.ensure_layout().unwrap();
        let db = StateDb::open_in_memory().unwrap();

        write_store_skill(&paths, "e2e-runner", "allowed-tools: Bash(npm *)", true);

        // 1. Default policy (tier1_capability_policy = stub) + mount: auto -> auto-resolves to Tier 0-Stub
        let default_yaml = r#"
version: 1
defaults:
  targets: [claude-code, codex]
scenes:
  qa:
    trigger:
      mode: explicit
      description: "QA and testing guidelines."
    skills:
      - id: e2e-runner
"#;
        fs::write(paths.scenes_yaml(), default_yaml).unwrap();

        let stub_plan = build_compile_plan(
            &paths,
            &db,
            &PlanRequest {
                scope: CompileScope::Global,
                project_root: None,
                user_home: tmp.path(),
                target_filter: None,
                allow_downgrade: false,
            },
        )
        .unwrap();
        let global = stub_plan.global.as_ref().unwrap();
        assert_eq!(global.scenes[0].members[0].resolved_mount, ResolvedMountMode::Stub);
        assert_eq!(global.tier0_stubs.len(), 1);
        assert_eq!(global.tier0_stubs[0].skill_id, "e2e-runner");
        assert_eq!(global.tier0_stubs[0].stub_description, "Via scene-qa");
        assert!(stub_plan.warnings.is_empty());

        // 2. Explicit `mount: inline` on Tier0Only -> MUST hard-block with E_CAPABILITY_VIOLATION
        let inline_yaml = r#"
version: 1
defaults:
  targets: [claude-code, codex]
scenes:
  qa:
    trigger:
      mode: explicit
      description: "QA and testing guidelines."
    skills:
      - id: e2e-runner
        mount: inline
"#;
        fs::write(paths.scenes_yaml(), inline_yaml).unwrap();
        let inline_err = build_compile_plan(
            &paths,
            &db,
            &PlanRequest {
                scope: CompileScope::Global,
                project_root: None,
                user_home: tmp.path(),
                target_filter: None,
                allow_downgrade: false,
            },
        )
        .unwrap_err();
        assert_eq!(inline_err.code(), ErrorCode::E_CAPABILITY_VIOLATION);
        assert!(inline_err.hint().unwrap().contains("mount: stub"));

        // 3. Explicit `tier1_capability_policy: block` -> hard-blocks unless allow_downgrade=true
        let block_yaml = r#"
version: 1
defaults:
  targets: [claude-code, codex]
  budget_guard:
    tier1_capability_policy: block
scenes:
  qa:
    trigger:
      mode: explicit
      description: "QA and testing guidelines."
    skills:
      - id: e2e-runner
"#;
        fs::write(paths.scenes_yaml(), block_yaml).unwrap();
        let err = build_compile_plan(
            &paths,
            &db,
            &PlanRequest {
                scope: CompileScope::Global,
                project_root: None,
                user_home: tmp.path(),
                target_filter: None,
                allow_downgrade: false,
            },
        )
        .unwrap_err();
        assert_eq!(err.code(), ErrorCode::E_CAPABILITY_VIOLATION);
        assert!(err
            .hint()
            .unwrap()
            .contains("skillscene scene promote e2e-runner --to tier0"));

        // With allow_downgrade -> succeeds as Inline with recorded downgraded capabilities
        let plan = build_compile_plan(
            &paths,
            &db,
            &PlanRequest {
                scope: CompileScope::Global,
                project_root: None,
                user_home: tmp.path(),
                target_filter: None,
                allow_downgrade: true,
            },
        )
        .unwrap();
        let member = &plan.global.unwrap().scenes[0].members[0];
        assert_eq!(member.resolved_mount, ResolvedMountMode::Inline);
        assert!(member
            .downgraded_capabilities
            .contains(&SkillCapability::HasScripts));
        assert!(member
            .downgraded_capabilities
            .contains(&SkillCapability::AllowedTools));
        assert!(!plan.warnings.is_empty());
    }

    #[test]
    fn deduplicates_shared_stubs_across_scenes_respects_direct_precedence_and_warns_on_stub_floor() {
        let tmp = TempDir::new().unwrap();
        let paths = SkillScenePaths::from_home(tmp.path().join("home"));
        paths.ensure_layout().unwrap();
        let db = StateDb::open_in_memory().unwrap();

        write_store_skill(&paths, "shared-script", "context: fork", true);
        write_store_skill(&paths, "direct-skill", "context: fork", true);
        write_store_skill(&paths, "extra-stub", "allowed-tools: Read", false);

        let yaml = r#"
version: 1
defaults:
  targets: [claude-code, codex]
  budget_guard:
    max_stub_entries_warn: 2
direct:
  - id: direct-skill
scenes:
  beta:
    trigger:
      mode: explicit
      description: "Beta scene."
    skills:
      - id: shared-script
      - id: direct-skill
  alpha:
    trigger:
      mode: explicit
      description: "Alpha scene."
    skills:
      - id: shared-script
      - id: extra-stub
"#;
        fs::write(paths.scenes_yaml(), yaml).unwrap();

        let plan = build_compile_plan(
            &paths,
            &db,
            &PlanRequest {
                scope: CompileScope::Global,
                project_root: None,
                user_home: tmp.path(),
                target_filter: None,
                allow_downgrade: false,
            },
        )
        .unwrap();

        let global = plan.global.as_ref().unwrap();
        // direct-skill is DirectReference (NOT turned into a stub!)
        let beta = global.scenes.iter().find(|s| s.scene_id == "beta").unwrap();
        let direct_member = beta
            .members
            .iter()
            .find(|m| m.skill_id == "direct-skill")
            .unwrap();
        assert_eq!(
            direct_member.resolved_mount,
            ResolvedMountMode::DirectReference
        );

        // shared-script deduplicated across alpha + beta -> deterministic lexicographical description
        assert_eq!(global.tier0_stubs.len(), 2);
        let shared_stub = global
            .tier0_stubs
            .iter()
            .find(|s| s.skill_id == "shared-script")
            .unwrap();
        assert_eq!(shared_stub.referenced_by_scenes, vec!["alpha", "beta"]);
        assert_eq!(shared_stub.stub_description, "Via scene-alpha, scene-beta");

        // 1 direct + 2 stubs = 3 > max_stub_entries_warn (2) -> floor budget warning emitted
        assert!(plan
            .warnings
            .iter()
            .any(|w| w.contains("ENTRY_TOKENS = 100")));
    }

    #[test]
    fn resolves_project_extends_local_skills_and_warns_on_global_direct_exclude() {
        let tmp = TempDir::new().unwrap();
        let paths = SkillScenePaths::from_home(tmp.path().join("home"));
        paths.ensure_layout().unwrap();
        let db = StateDb::open_in_memory().unwrap();

        write_store_skill(&paths, "git-workflow", "", false);
        write_store_skill(&paths, "react-rules", "", false);
        write_store_skill(&paths, "css-rules", "", false);
        write_store_skill(&paths, "tailwind-v4", "", false);

        fs::write(
            paths.scenes_yaml(),
            r#"
version: 1
direct:
  - id: git-workflow
scenes:
  frontend:
    trigger:
      mode: explicit
      description: "Frontend craft rules."
    skills:
      - id: react-rules
      - id: css-rules
"#,
        )
        .unwrap();

        let repo = tmp.path().join("repo");
        let local_skill = repo.join("local-skills/checkout-domain");
        fs::create_dir_all(&local_skill).unwrap();
        fs::write(
            local_skill.join("SKILL.md"),
            "---\nname: checkout-domain\ndescription: Checkout rules.\n---\nBody\n",
        )
        .unwrap();

        fs::write(
            repo.join(".skillscene.yaml"),
            r#"
version: 1
project: checkout
extends:
  - global:frontend
targets: [claude-code, codex, antigravity]
direct:
  add:
    - id: ./local-skills/checkout-domain
  exclude: [git-workflow]
scenes:
  frontend:
    add:
      - id: tailwind-v4
    remove: [css-rules]
"#,
        )
        .unwrap();

        let plan = build_compile_plan(
            &paths,
            &db,
            &PlanRequest {
                scope: CompileScope::Project,
                project_root: Some(&repo),
                user_home: tmp.path(),
                target_filter: None,
                allow_downgrade: false,
            },
        )
        .unwrap();

        let proj = plan.project.as_ref().unwrap();
        assert_eq!(proj.direct_skills.len(), 1);
        assert_eq!(proj.direct_skills[0].artifact_name, "checkout-domain");
        assert_eq!(proj.scenes.len(), 1);
        let member_ids: Vec<&str> = proj.scenes[0]
            .members
            .iter()
            .map(|m| m.skill_id.as_str())
            .collect();
        assert_eq!(member_ids, vec!["react-rules", "tailwind-v4"]);
        assert!(plan
            .warnings
            .iter()
            .any(|w| w.contains("cannot mask a globally deployed Tier 0 skill")));
        assert!(plan.lockfile_entries.contains_key("checkout-domain"));
        assert!(plan.lockfile_entries.contains_key("react-rules"));
    }

    #[test]
    fn enforces_claude_reserved_name_and_combined_desc_limit() {
        let tmp = TempDir::new().unwrap();
        let paths = SkillScenePaths::from_home(tmp.path().join("home"));
        paths.ensure_layout().unwrap();
        let db = StateDb::open_in_memory().unwrap();

        write_store_skill(&paths, "synced", "", false);
        fs::write(
            paths.scenes_yaml(),
            "version: 1\ndefaults:\n  targets: [claude-code]\ndirect:\n  - id: synced\n",
        )
        .unwrap();

        let err = build_compile_plan(
            &paths,
            &db,
            &PlanRequest {
                scope: CompileScope::Global,
                project_root: None,
                user_home: tmp.path(),
                target_filter: None,
                allow_downgrade: false,
            },
        )
        .unwrap_err();
        assert_eq!(err.code(), ErrorCode::E_INVALID_CONFIG);

        // Combined description + when_to_use > 1536 chars for Claude Code -> E_BUDGET_EXCEEDED
        let long_when = "x".repeat(1520);
        write_store_skill(
            &paths,
            "verbose-skill",
            &format!("when_to_use: \"{long_when}\""),
            false,
        );
        fs::write(
            paths.scenes_yaml(),
            "version: 1\ndefaults:\n  targets: [claude-code]\ndirect:\n  - id: verbose-skill\n",
        )
        .unwrap();
        let err2 = build_compile_plan(
            &paths,
            &db,
            &PlanRequest {
                scope: CompileScope::Global,
                project_root: None,
                user_home: tmp.path(),
                target_filter: None,
                allow_downgrade: false,
            },
        )
        .unwrap_err();
        assert_eq!(err2.code(), ErrorCode::E_BUDGET_EXCEEDED);
    }
}
