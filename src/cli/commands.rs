use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::adapters::{DetectedToolInfo, ToolRegistry};
use crate::cli::{
    parse_tool_targets, BridgeCommand, CleanArgs, CliContext, CommandOutput, CompileArgs,
    DemoteTierArg, FindArgs, InitArgs, LibCommand, LoadArgs, ProjectCommand, ProjectSubdirCommand,
    PromoteTierArg, SceneCommand, ScopeArg, SettingsArgs, SingleScopeArg, SnapshotsArgs,
    ToolsCommand, UiArgs, UndoArgs,
};
use crate::compiler::planner::CompileScope;
use crate::compiler::{
    clean, compile, preview_scene, CleanOptions, CompileOptions, CompileReport, ScenePreview,
    ScenePreviewRequest,
};
use crate::error::{AppError, ErrorCode, ErrorDetail, Result};
use crate::schema::{
    validate_custom_tool, validate_extends_entry, validate_project_skill_ref, validate_scene_id,
    validate_skill_id, validate_subdir_path, AgentsMdMode, CustomToolConfig, DirectSkillEntry,
    GitStrategy, GlobalConfig, Lockfile, ProjectConfig, ProjectDirectEntry, ProjectDirectPatch,
    ProjectScenePatch, SceneConfig, SceneMountMode, SceneSkillEntry, SceneTrigger,
    SkillCapability, SubdirMode, SubdirPlacementRule, Tier1CapabilityPolicy,
    ToolCategory, ToolTarget, TriggerMode, SCHEMA_VERSION,
};
use crate::search::{find, load, sync_index, LoadSkillResult};
use crate::store::{
    add_skill, add_skills_batch, adopt_skill, apply_skill_updates_batch_with_progress,
    check_all_skill_updates_with_progress, clear_skill_note, create_manual_skill, create_snapshot,
    fetch_skillssh_popular, get_skill_note, get_snapshot, hash_directory, inspect_source,
    install_bundled_skill, install_from_skillssh, is_git_source, latest_snapshot, list_skills,
    list_snapshots, remove_skill, scan_tools, search_skillssh, set_skill_note,
    tool_roots_for_home, update_skill, validate_github_mirror, validate_update_interval_hours,
    AddSkillOptions, BatchAddOptions, BridgeStatus, CreateManualSkillInput, CreateSnapshotRequest,
    KeptCopyRef, ListSkillsFilter, ProcessLock, SnapshotRecord, StateDb, UpdateProgressEvent,
};

/// Canonical ID of the bundled management skill deployed by `skillscene init` / `bridge install`.
pub const META_SKILL_ID: &str = "skillscene";
/// Legacy ID used in v0.1.0–v0.2.0, automatically migrated to `skillscene` on init/upgrade.
pub const LEGACY_META_SKILL_ID: &str = "manage-skillscene";

const BUNDLED_META_SKILL_EN: &str = include_str!("../../meta-skill/skillscene/SKILL.en.md");
const BUNDLED_META_SKILL_ZH_CN: &str = include_str!("../../meta-skill/skillscene/SKILL.zh-CN.md");

/// Renders crisp, zero-dependency real-time progress on `stderr` for `lib check-updates` & `lib update`.
/// Strictly suppressed in `--json` mode; degrades cleanly to plain newline logs when `stderr` is not a TTY.
struct CliUpdateProgress {
    enabled: bool,
    is_tty: bool,
    zh: bool,
    has_transient: bool,
}

impl CliUpdateProgress {
    fn new(enabled: bool) -> Self {
        Self {
            enabled,
            is_tty: io::stderr().is_terminal(),
            zh: detect_system_meta_lang() == "zh-CN",
            has_transient: false,
        }
    }

    fn render_bar(done: usize, total: usize) -> String {
        let width = 12usize;
        let filled = ((done.min(total) * width) + total / 2)
            .checked_div(total)
            .unwrap_or(width);
        let mut s = String::with_capacity(width * 3 + 2);
        s.push('[');
        for i in 0..width {
            s.push(if i < filled { '█' } else { '░' });
        }
        s.push(']');
        s
    }

    fn clear_transient(&mut self) {
        if self.enabled && self.is_tty && self.has_transient {
            let mut err = io::stderr().lock();
            let _ = write!(err, "\r\x1b[2K");
            let _ = err.flush();
            self.has_transient = false;
        }
    }

    fn write_transient(&mut self, msg: &str) {
        if !self.enabled {
            return;
        }
        let mut err = io::stderr().lock();
        if self.is_tty {
            let _ = write!(err, "\r\x1b[2K{msg}");
            let _ = err.flush();
            self.has_transient = true;
        } else {
            let _ = writeln!(err, "{msg}");
            let _ = err.flush();
        }
    }

    fn write_permanent(&mut self, msg: &str) {
        if !self.enabled {
            return;
        }
        self.clear_transient();
        let mut err = io::stderr().lock();
        let _ = writeln!(err, "{msg}");
        let _ = err.flush();
    }

    fn show_single_updating(&mut self, skill_id: &str) {
        let msg = if self.zh {
            format!("正在更新 '{skill_id}'…")
        } else {
            format!("Updating '{skill_id}'...")
        };
        self.write_transient(&msg);
    }

    fn on_event(&mut self, event: UpdateProgressEvent) {
        if !self.enabled {
            return;
        }
        match event {
            UpdateProgressEvent::CheckStarted {
                total_skills,
                total_repos,
            } => {
                if total_repos > 0 {
                    let msg = if self.zh {
                        format!(
                            "正在检查 {total_skills} 个技能（{total_repos} 个仓库）…"
                        )
                    } else {
                        format!(
                            "Checking {total_skills} skill(s) across {total_repos} repo(s)..."
                        )
                    };
                    self.write_transient(&msg);
                }
            }
            UpdateProgressEvent::RepoChecked {
                completed,
                total,
                repo_label,
                ..
            } => {
                if self.is_tty {
                    let bar = Self::render_bar(completed, total);
                    let msg = if self.zh {
                        format!("检查更新 {bar} {completed}/{total}  {repo_label}")
                    } else {
                        format!("Checking {bar} {completed}/{total}  {repo_label}")
                    };
                    self.write_transient(&msg);
                }
            }
            UpdateProgressEvent::CheckFinished {
                total_skills,
                total_repos,
                outdated_repos,
                outdated_skills,
                up_to_date_skills,
            } => {
                if total_repos > 0 && outdated_repos > 0 {
                    let msg = if self.zh {
                        format!(
                            "检查完成：{total_skills} 个技能（{total_repos} 个仓库），待拉取 {outdated_repos} 个仓库（约 {outdated_skills} 个技能），{up_to_date_skills} 个已是最新"
                        )
                    } else {
                        format!(
                            "Checked {total_skills} skill(s) ({total_repos} repos): {outdated_repos} repo(s) to pull (~{outdated_skills} skills), {up_to_date_skills} already up to date"
                        )
                    };
                    self.write_permanent(&msg);
                } else {
                    self.clear_transient();
                }
            }
            UpdateProgressEvent::RepoCloning {
                index,
                total,
                repo_label,
                skill_count,
            } => {
                let msg = if self.zh {
                    format!(
                        "更新中 [{index}/{total}] 正在拉取 {repo_label}（{skill_count} 个技能）…"
                    )
                } else {
                    format!(
                        "Updating [{index}/{total}] cloning {repo_label} ({skill_count} skill(s))..."
                    )
                };
                self.write_transient(&msg);
            }
            UpdateProgressEvent::LocalChecking {
                index,
                total,
                skill_id,
            } => {
                if self.is_tty {
                    let msg = if self.zh {
                        format!("检查本地技能 [{index}/{total}] {skill_id}…")
                    } else {
                        format!("Checking local [{index}/{total}] {skill_id}...")
                    };
                    self.write_transient(&msg);
                }
            }
            UpdateProgressEvent::SkillUpdated {
                skill_id,
                changed,
                added,
                modified,
                removed,
            } => {
                if changed {
                    let msg = if self.zh {
                        format!("  ✓ {skill_id}（已更新：+{added} ~{modified} -{removed}）")
                    } else {
                        format!("  ✓ {skill_id} (updated: +{added} ~{modified} -{removed})")
                    };
                    self.write_permanent(&msg);
                }
            }
        }
    }

    fn finish(&mut self) {
        self.clear_transient();
    }
}

/// Detects preferred default language (`zh-CN` or `en`) from system locale environment variables.
pub fn detect_system_meta_lang() -> &'static str {
    for key in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Ok(val) = std::env::var(key) {
            let trimmed = val.trim();
            if !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("C") && !trimmed.eq_ignore_ascii_case("POSIX") {
                if trimmed.to_ascii_lowercase().starts_with("zh") {
                    return "zh-CN";
                }
                return "en";
            }
        }
    }
    "en"
}

/// Normalizes a language tag to one of the supported meta-skill language codes (`zh-CN` or `en`).
pub fn normalize_meta_skill_lang(raw: &str) -> &'static str {
    let lower = raw.trim().to_ascii_lowercase();
    match lower.as_str() {
        "zh-cn" | "zh_cn" | "zh-hans" | "zh-tw" | "zh_tw" | "zh-hant" | "zh-hk" | "zh" | "cn" => {
            "zh-CN"
        }
        _ => "en",
    }
}

/// Returns the bundled `manage-skillscene` `SKILL.md` content for the given language code.
pub fn bundled_meta_skill_for_lang(lang: &str) -> (&'static str, &'static str) {
    let code = normalize_meta_skill_lang(lang);
    let content = match code {
        "zh-CN" => BUNDLED_META_SKILL_ZH_CN,
        _ => BUNDLED_META_SKILL_EN,
    };
    (code, content)
}

/// Lists all supported `manage-skillscene` language variants.
pub fn supported_meta_skill_langs() -> &'static [(&'static str, &'static str)] {
    &[("zh-CN", "简体中文"), ("en", "English")]
}

fn open_db(ctx: &CliContext) -> Result<StateDb> {
    ctx.paths.ensure_layout()?;
    StateDb::open(&ctx.paths.state_db())
}

fn acquire_write_lock(ctx: &CliContext) -> Result<ProcessLock> {
    ctx.paths.ensure_layout()?;
    ProcessLock::acquire_exclusive(&ctx.paths.process_lock_file())
}

fn take_config_snapshot(
    ctx: &CliContext,
    db: &StateDb,
    reason: &str,
    scope: &str,
    include_project: bool,
) -> Result<String> {
    let proj = if include_project && ctx.project_root.join(".skillscene.yaml").is_file() {
        Some(ctx.project_root.clone())
    } else {
        None
    };
    let snap = create_snapshot(
        &ctx.paths,
        db,
        CreateSnapshotRequest {
            reason: reason.to_string(),
            scope: scope.to_string(),
            project_root: proj,
            kept_copies: Vec::new(),
        },
    )?;
    Ok(snap.id)
}

fn load_project_base(ctx: &CliContext) -> Result<(PathBuf, ProjectConfig)> {
    let path = ctx.project_root.join(".skillscene.yaml");
    if !path.is_file() {
        return Err(AppError::with_hint(
            ErrorCode::E_NOT_FOUND,
            format!("Project config not found: {}", path.display()),
            "Run `skillscene project init` first.",
        ));
    }
    let cfg = ProjectConfig::load(&path)?;
    Ok((path, cfg))
}

// ============================================================================
// Reusable public business logic helpers (shared by CLI & Web UI `src/web/mod.rs`)
// ============================================================================

#[derive(Debug, Clone, Serialize)]
pub struct SceneDeleteResult {
    pub scope: String,
    pub scene_id: String,
    pub snapshot_id: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deleted_skills: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub retained_shared_skills: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SceneDeleteInfo {
    pub scope: String,
    pub scene_id: String,
    pub member_skills: Vec<String>,
    /// Skills belonging ONLY to this scene (not in any other scene and not in Layer 1 direct).
    pub exclusive_skills: Vec<String>,
    /// Skills also referenced by another scene or Layer 1 direct (kept safe on delete).
    pub shared_skills: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SkillPlacementResult {
    pub scope: String,
    pub skill_id: String,
    pub direct: bool,
    pub scenes: Vec<String>,
    pub snapshot_id: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DetectedSubdirInfo {
    pub path: String,
    pub hints: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProjectSubdirsInfo {
    pub project_root: String,
    pub has_project: bool,
    pub subdir_mode: SubdirMode,
    pub rules: Vec<SubdirPlacementRule>,
    pub detected_subdirs: Vec<DetectedSubdirInfo>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PromoteSkillResult {
    pub scope: String,
    pub skill_id: String,
    pub to: String,
    pub removed_from_scenes: Vec<String>,
    pub snapshot_id: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DemoteSkillResult {
    pub scope: String,
    pub skill_id: String,
    pub to: String,
    pub removed_from_direct: bool,
    pub removed_from_scenes: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scene_id: Option<String>,
    pub snapshot_id: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SceneShowOutput {
    pub scope: String,
    pub scene_id: String,
    pub artifact_name: String,
    pub extends_global: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scene: Option<SceneConfig>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub patch: Option<ProjectScenePatch>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preview: Option<ScenePreview>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preview_error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProjectStrategyResult {
    pub project: String,
    pub git_strategy: GitStrategy,
    pub agents_md: AgentsMdMode,
    pub snapshot_id: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct PrunedRefs {
    pub global_direct: bool,
    pub global_scenes: Vec<String>,
    pub project_direct: bool,
    pub project_scenes: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RemoveSkillOutput {
    pub removed: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snapshot_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pruned_from: Option<PrunedRefs>,
}

#[derive(Debug, Clone, Serialize)]
pub struct UndoReport {
    pub snapshot_id: String,
    pub reason: String,
    pub scope: String,
    pub dry_run: bool,
    pub restored_files: Vec<String>,
    pub kept_copies_available: Vec<KeptCopyRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compile_report: Option<CompileReport>,
}

/// Removes a skill from the central library, optionally pruning all references from
/// global `scenes.yaml` and current project `.skillscene.yaml` (with a pre-prune snapshot).
pub fn remove_skill_impl(
    ctx: &CliContext,
    id: &str,
    prune_refs: bool,
) -> Result<(RemoveSkillOutput, Vec<String>, Vec<String>)> {
    let _lock = acquire_write_lock(ctx)?;
    let mut db = open_db(ctx)?;
    validate_skill_id(id)?;

    // Ensure the skill exists before mutating configs or taking a snapshot
    let exists_in_db = db.get_skill(id)?.is_some();
    let exists_on_disk = ctx.paths.skill_dir(id).exists();
    if !exists_in_db && !exists_on_disk {
        return Err(AppError::not_found(format!(
            "Skill '{}' not found in central library",
            id
        )));
    }

    let mut warnings = Vec::new();
    let mut next_actions = Vec::new();

    if prune_refs {
        let snap = take_config_snapshot(ctx, &db, "pre-lib-remove-prune", "all", true)?;

        // 1. Prune global `scenes.yaml`
        let mut global_direct = false;
        let mut global_scenes = Vec::new();
        let scenes_yaml_path = ctx.paths.scenes_yaml();
        if scenes_yaml_path.is_file() {
            let mut gcfg = GlobalConfig::load(&scenes_yaml_path)?;
            let before_direct = gcfg.direct.len();
            gcfg.direct.retain(|d| d.id != id);
            global_direct = gcfg.direct.len() != before_direct;

            for (sid, sc) in &mut gcfg.scenes {
                let before = sc.skills.len();
                sc.skills.retain(|m| m.id != id);
                if sc.skills.len() != before {
                    global_scenes.push(sid.clone());
                }
            }

            let before_excl = gcfg.tier2.exclude_from_search.len();
            gcfg.tier2.exclude_from_search.retain(|e| e != id);
            let excl_changed = gcfg.tier2.exclude_from_search.len() != before_excl;

            if global_direct || !global_scenes.is_empty() || excl_changed {
                warnings.extend(gcfg.validate()?);
                gcfg.save(&scenes_yaml_path)?;
            }
        }

        // 2. Prune current project `.skillscene.yaml` if present
        let mut project_direct = false;
        let mut project_scenes = Vec::new();
        let proj_path = ctx.project_root.join(".skillscene.yaml");
        if proj_path.is_file() {
            let mut pcfg = ProjectConfig::load(&proj_path)?;
            let before_add = pcfg.direct.add.len();
            pcfg.direct.add.retain(|d| d.id != id);
            let before_excl = pcfg.direct.exclude.len();
            pcfg.direct.exclude.retain(|e| e != id);
            project_direct =
                pcfg.direct.add.len() != before_add || pcfg.direct.exclude.len() != before_excl;

            for (sid, patch) in &mut pcfg.scenes {
                let before_s_add = patch.add.len();
                patch.add.retain(|m| m.id != id);
                let before_s_rem = patch.remove.len();
                patch.remove.retain(|r| r != id);
                if patch.add.len() != before_s_add || patch.remove.len() != before_s_rem {
                    project_scenes.push(sid.clone());
                }
            }

            if project_direct || !project_scenes.is_empty() {
                warnings.extend(pcfg.validate()?);
                pcfg.save(&proj_path)?;
            }
        }

        // 3. Remove the skill from central store & SQLite
        remove_skill(&ctx.paths, &mut db, id)?;
        next_actions.push("skillscene compile --scope all --dry-run".to_string());

        return Ok((
            RemoveSkillOutput {
                removed: id.to_string(),
                snapshot_id: Some(snap),
                pruned_from: Some(PrunedRefs {
                    global_direct,
                    global_scenes,
                    project_direct,
                    project_scenes,
                }),
            },
            warnings,
            next_actions,
        ));
    }

    // Default behavior (`prune_refs == false`): remove from store and warn on remaining declarations
    remove_skill(&ctx.paths, &mut db, id)?;

    if let Ok(global_cfg) = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml()) {
        let in_direct = global_cfg.direct.iter().any(|d| d.id == id);
        let in_scenes: Vec<&str> = global_cfg
            .scenes
            .iter()
            .filter(|(_, s)| s.skills.iter().any(|m| m.id == id))
            .map(|(sid, _)| sid.as_str())
            .collect();
        if in_direct || !in_scenes.is_empty() {
            warnings.push(format!(
                "Skill '{}' is still referenced in scenes.yaml (direct: {}, scenes: [{}])",
                id,
                in_direct,
                in_scenes.join(", ")
            ));
            next_actions.push(format!(
                "Run `skillscene scene demote {} --to tier2` to clean declarations before compiling.",
                id
            ));
        }
    }

    Ok((
        RemoveSkillOutput {
            removed: id.to_string(),
            snapshot_id: None,
            pruned_from: None,
        },
        warnings,
        next_actions,
    ))
}

/// Loads scene declaration and live `compiler::preview_scene` resolution for CLI/Web inspection.
pub fn show_scene_impl(
    ctx: &CliContext,
    id: &str,
    scope: SingleScopeArg,
) -> Result<SceneShowOutput> {
    validate_scene_id(id)?;
    let db = open_db(ctx)?;

    let (extends_global, scene_opt, patch_opt, compile_scope, project_root_opt) = match scope {
        SingleScopeArg::Global => {
            let global_cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
            let scene = global_cfg
                .scenes
                .get(id)
                .cloned()
                .ok_or_else(|| AppError::not_found(format!("Global scene '{}' not found", id)))?;
            (false, Some(scene), None, CompileScope::Global, None)
        }
        SingleScopeArg::Project => {
            let loaded = ProjectConfig::load_with_local(&ctx.project_root)?;
            let patch = loaded.config.scenes.get(id).cloned();
            let extended = loaded
                .config
                .extends
                .iter()
                .any(|e| e == &format!("global:{id}"));
            if patch.is_none() && !extended {
                return Err(AppError::not_found(format!(
                    "Project scene '{}' not found",
                    id
                )));
            }
            (
                extended,
                None,
                patch,
                CompileScope::Project,
                Some(ctx.project_root.as_path()),
            )
        }
    };

    let (preview, preview_error) = match preview_scene(
        &ctx.paths,
        &db,
        &ScenePreviewRequest {
            scene_id: id,
            scope: compile_scope,
            project_root: project_root_opt,
            user_home: &ctx.user_home,
            target: None,
            allow_downgrade: true,
        },
    ) {
        Ok(p) => (Some(p), None),
        Err(err) => (None, Some(err.to_string())),
    };

    Ok(SceneShowOutput {
        scope: scope.as_str().to_string(),
        scene_id: id.to_string(),
        artifact_name: format!("scene-{id}"),
        extends_global,
        scene: scene_opt,
        patch: patch_opt,
        preview,
        preview_error,
    })
}

/// Creates a new scene in global or project scope with pre-mutation snapshot.
pub fn create_scene_impl(
    ctx: &CliContext,
    id: &str,
    trigger: SceneTrigger,
    scope: SingleScopeArg,
) -> Result<(String, Vec<String>)> {
    let _lock = acquire_write_lock(ctx)?;
    let db = open_db(ctx)?;
    validate_scene_id(id)?;

    match scope {
        SingleScopeArg::Global => {
            let mut cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
            if cfg.scenes.contains_key(id) {
                return Err(AppError::target_conflict(
                    format!("Global scene '{}' already exists", id),
                    format!("Use `skillscene scene edit {}` to update it.", id),
                ));
            }
            let snap = take_config_snapshot(ctx, &db, "pre-scene-create", "global", false)?;
            cfg.scenes.insert(
                id.to_string(),
                SceneConfig {
                    enabled: true,
                    force_subdir: None,
                    trigger,
                    skills: Vec::new(),
                },
            );
            let warnings = cfg.validate()?;
            cfg.save(&ctx.paths.scenes_yaml())?;
            Ok((snap, warnings))
        }
        SingleScopeArg::Project => {
            let (path, mut proj) = load_project_base(ctx)?;
            if proj.scenes.contains_key(id) {
                return Err(AppError::target_conflict(
                    format!("Project scene '{}' already exists", id),
                    format!(
                        "Use `skillscene scene edit {} --scope project` to update it.",
                        id
                    ),
                ));
            }
            let snap = take_config_snapshot(ctx, &db, "pre-scene-create", "project", true)?;
            proj.scenes.insert(
                id.to_string(),
                ProjectScenePatch {
                    trigger: Some(trigger),
                    add: Vec::new(),
                    remove: Vec::new(),
                },
            );
            let warnings = proj.validate()?;
            proj.save(&path)?;
            Ok((snap, warnings))
        }
    }
}

/// Updates global default `force_scene_subdir` (whether scenes force scripted skills into `scene-<id>/references/<skill>/`).
pub fn set_global_force_scene_subdir_impl(
    ctx: &CliContext,
    force_scene_subdir: bool,
) -> Result<(String, Vec<String>)> {
    let _lock = acquire_write_lock(ctx)?;
    let db = open_db(ctx)?;
    let mut cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
    let snap = take_config_snapshot(ctx, &db, "pre-global-force-subdir", "global", false)?;
    cfg.defaults.force_scene_subdir = force_scene_subdir;
    let warnings = cfg.validate()?;
    cfg.save(&ctx.paths.scenes_yaml())?;
    Ok((snap, warnings))
}

/// Updates per-scene `force_subdir` override (`None` = inherit global, `Some(true)` = force into scene subdir, `Some(false)` = auto).
pub fn set_scene_force_subdir_impl(
    ctx: &CliContext,
    scene_id: &str,
    force_subdir: Option<bool>,
    scope: SingleScopeArg,
) -> Result<(String, Vec<String>)> {
    let _lock = acquire_write_lock(ctx)?;
    let db = open_db(ctx)?;
    validate_scene_id(scene_id)?;
    match scope {
        SingleScopeArg::Global => {
            let mut cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
            if !cfg.scenes.contains_key(scene_id) {
                return Err(AppError::not_found(format!(
                    "Global scene '{}' not found",
                    scene_id
                )));
            }
            let snap = take_config_snapshot(ctx, &db, "pre-scene-force-subdir", "global", false)?;
            cfg.scenes.get_mut(scene_id).expect("checked").force_subdir = force_subdir;
            let warnings = cfg.validate()?;
            cfg.save(&ctx.paths.scenes_yaml())?;
            Ok((snap, warnings))
        }
        SingleScopeArg::Project => Err(AppError::invalid_config(
            "Scene force_subdir policy is supported for global scenes",
        )),
    }
}

/// Updates an individual scene member's placement mode: `"auto"` | `"force_subdir"` | `"stub"`.
pub fn set_scene_member_placement_impl(
    ctx: &CliContext,
    scene_id: &str,
    skill_id: &str,
    mode: &str,
    scope: SingleScopeArg,
) -> Result<(String, Vec<String>)> {
    let _lock = acquire_write_lock(ctx)?;
    let db = open_db(ctx)?;
    validate_scene_id(scene_id)?;
    validate_skill_id(skill_id)?;
    let (mount, force_subdir) = match mode.trim().to_ascii_lowercase().as_str() {
        "auto" => (SceneMountMode::Auto, false),
        "force_subdir" | "subdir" | "inline" => (SceneMountMode::Auto, true),
        "stub" | "outer" => (SceneMountMode::Stub, false),
        other => {
            return Err(AppError::invalid_config(format!(
                "Unknown member placement '{}'; expected 'auto', 'force_subdir', or 'stub'",
                other
            )));
        }
    };
    match scope {
        SingleScopeArg::Global => {
            let mut cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
            let has_member = cfg
                .scenes
                .get(scene_id)
                .ok_or_else(|| AppError::not_found(format!("Global scene '{}' not found", scene_id)))?
                .skills
                .iter()
                .any(|m| m.id == skill_id);
            if !has_member {
                return Err(AppError::not_found(format!(
                    "Skill '{}' is not a member of global scene '{}'",
                    skill_id, scene_id
                )));
            }
            let snap = take_config_snapshot(ctx, &db, "pre-scene-member-placement", "global", false)?;
            if let Some(m) = cfg
                .scenes
                .get_mut(scene_id)
                .expect("checked")
                .skills
                .iter_mut()
                .find(|m| m.id == skill_id)
            {
                m.mount = mount;
                m.force_subdir = force_subdir;
            }
            let warnings = cfg.validate()?;
            cfg.save(&ctx.paths.scenes_yaml())?;
            Ok((snap, warnings))
        }
        SingleScopeArg::Project => Err(AppError::invalid_config(
            "Scene member placement is supported for global scenes",
        )),
    }
}

/// Toggles a global scene's `enabled` state without deleting the scene or its skills.
pub fn set_scene_enabled_impl(
    ctx: &CliContext,
    scene_id: &str,
    enabled: bool,
    scope: SingleScopeArg,
) -> Result<(String, Vec<String>)> {
    let _lock = acquire_write_lock(ctx)?;
    let db = open_db(ctx)?;
    validate_scene_id(scene_id)?;
    match scope {
        SingleScopeArg::Global => {
            let mut cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
            if !cfg.scenes.contains_key(scene_id) {
                return Err(AppError::not_found(format!(
                    "Global scene '{}' not found",
                    scene_id
                )));
            }
            let snap = take_config_snapshot(ctx, &db, "pre-scene-toggle", "global", false)?;
            cfg.scenes.get_mut(scene_id).expect("checked").enabled = enabled;
            let warnings = cfg.validate()?;
            cfg.save(&ctx.paths.scenes_yaml())?;
            Ok((snap, warnings))
        }
        SingleScopeArg::Project => Err(AppError::invalid_config(
            "Scene enable/disable toggle is supported for global scenes",
        )),
    }
}

/// Toggles an individual member skill's `enabled` state inside a scene without removing it.
pub fn set_scene_member_enabled_impl(
    ctx: &CliContext,
    scene_id: &str,
    skill_id: &str,
    enabled: bool,
    scope: SingleScopeArg,
) -> Result<(String, Vec<String>)> {
    let _lock = acquire_write_lock(ctx)?;
    let db = open_db(ctx)?;
    validate_scene_id(scene_id)?;
    validate_skill_id(skill_id)?;
    match scope {
        SingleScopeArg::Global => {
            let mut cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
            let has_member = cfg
                .scenes
                .get(scene_id)
                .ok_or_else(|| AppError::not_found(format!("Global scene '{}' not found", scene_id)))?
                .skills
                .iter()
                .any(|m| m.id == skill_id);
            if !has_member {
                return Err(AppError::not_found(format!(
                    "Skill '{}' is not a member of global scene '{}'",
                    skill_id, scene_id
                )));
            }
            let snap = take_config_snapshot(ctx, &db, "pre-scene-member-toggle", "global", false)?;
            if let Some(m) = cfg
                .scenes
                .get_mut(scene_id)
                .expect("checked")
                .skills
                .iter_mut()
                .find(|m| m.id == skill_id)
            {
                m.enabled = enabled;
            }
            let warnings = cfg.validate()?;
            cfg.save(&ctx.paths.scenes_yaml())?;
            Ok((snap, warnings))
        }
        SingleScopeArg::Project => Err(AppError::invalid_config(
            "Scene member enable/disable toggle is supported for global scenes",
        )),
    }
}

/// Edits an existing scene's trigger fields in global or project scope.
pub fn edit_scene_impl(
    ctx: &CliContext,
    id: &str,
    description: Option<String>,
    mode: Option<TriggerMode>,
    not_for: Option<String>,
    clear_not_for: bool,
    scope: SingleScopeArg,
) -> Result<(String, Vec<String>)> {
    let _lock = acquire_write_lock(ctx)?;
    let db = open_db(ctx)?;
    validate_scene_id(id)?;
    if description.is_none() && mode.is_none() && not_for.is_none() && !clear_not_for {
        return Err(AppError::invalid_config(
            "Provide at least one of --description, --mode, --not-for, or --clear-not-for",
        ));
    }

    match scope {
        SingleScopeArg::Global => {
            let mut cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
            if !cfg.scenes.contains_key(id) {
                return Err(AppError::not_found(format!(
                    "Global scene '{}' not found",
                    id
                )));
            }
            let snap = take_config_snapshot(ctx, &db, "pre-scene-edit", "global", false)?;
            let sc = cfg.scenes.get_mut(id).expect("checked exists");
            if let Some(d) = description {
                sc.trigger.description = d.trim().to_string();
            }
            if let Some(m) = mode {
                sc.trigger.mode = m;
            }
            if clear_not_for {
                sc.trigger.not_for = None;
            } else if let Some(nf) = not_for {
                sc.trigger.not_for = Some(nf.trim().to_string());
            }
            let warnings = cfg.validate()?;
            cfg.save(&ctx.paths.scenes_yaml())?;
            Ok((snap, warnings))
        }
        SingleScopeArg::Project => {
            let (path, mut proj) = load_project_base(ctx)?;
            let global_cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
            let base_trigger = proj
                .scenes
                .get(id)
                .and_then(|p| p.trigger.clone())
                .or_else(|| global_cfg.scenes.get(id).map(|s| s.trigger.clone()))
                .ok_or_else(|| {
                    AppError::not_found(format!("Project scene '{}' not found", id))
                })?;

            let snap = take_config_snapshot(ctx, &db, "pre-scene-edit", "project", true)?;
            let mut trigger = base_trigger;
            if let Some(d) = description {
                trigger.description = d.trim().to_string();
            }
            if let Some(m) = mode {
                trigger.mode = m;
            }
            if clear_not_for {
                trigger.not_for = None;
            } else if let Some(nf) = not_for {
                trigger.not_for = Some(nf.trim().to_string());
            }
            proj.scenes.entry(id.to_string()).or_default().trigger = Some(trigger);
            let warnings = proj.validate()?;
            proj.save(&path)?;
            Ok((snap, warnings))
        }
    }
}

/// Inspects which member skills belong exclusively to `scene_id` vs shared with other scenes or Layer 1.
pub fn compute_scene_delete_info(
    ctx: &CliContext,
    scene_id: &str,
    scope: SingleScopeArg,
) -> Result<SceneDeleteInfo> {
    validate_scene_id(scene_id)?;
    let global_cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
    let project_cfg = if ctx.project_root.join(".skillscene.yaml").is_file() {
        ProjectConfig::load(&ctx.project_root.join(".skillscene.yaml")).ok()
    } else {
        None
    };

    let member_skills: Vec<String> = match scope {
        SingleScopeArg::Global => {
            let sc = global_cfg.scenes.get(scene_id).ok_or_else(|| {
                AppError::not_found(format!("Global scene '{}' not found", scene_id))
            })?;
            sc.skills.iter().map(|s| s.id.clone()).collect()
        }
        SingleScopeArg::Project => {
            let proj = project_cfg.as_ref().ok_or_else(|| {
                AppError::not_found(format!("Project scene '{}' not found", scene_id))
            })?;
            let mut ids = BTreeSet::new();
            if proj.extends.iter().any(|e| e == &format!("global:{scene_id}")) {
                if let Some(gsc) = global_cfg.scenes.get(scene_id) {
                    for s in &gsc.skills {
                        ids.insert(s.id.clone());
                    }
                }
            }
            if let Some(patch) = proj.scenes.get(scene_id) {
                for r in &patch.remove {
                    ids.remove(r);
                }
                for a in &patch.add {
                    ids.insert(a.id.clone());
                }
            }
            ids.into_iter().collect()
        }
    };

    let mut used_elsewhere: BTreeSet<String> = BTreeSet::new();
    for d in &global_cfg.direct {
        used_elsewhere.insert(d.id.clone());
    }
    for (sid, sc) in &global_cfg.scenes {
        if !(scope == SingleScopeArg::Global && sid == scene_id) {
            for m in &sc.skills {
                used_elsewhere.insert(m.id.clone());
            }
        }
    }
    if let Some(ref proj) = project_cfg {
        for d in &proj.direct.add {
            used_elsewhere.insert(d.id.clone());
        }
        for (sid, patch) in &proj.scenes {
            if !(scope == SingleScopeArg::Project && sid == scene_id) {
                for m in &patch.add {
                    used_elsewhere.insert(m.id.clone());
                }
            }
        }
    }

    let mut exclusive_skills = Vec::new();
    let mut shared_skills = Vec::new();
    for id in &member_skills {
        if used_elsewhere.contains(id) {
            shared_skills.push(id.clone());
        } else {
            exclusive_skills.push(id.clone());
        }
    }

    Ok(SceneDeleteInfo {
        scope: scope.as_str().to_string(),
        scene_id: scene_id.to_string(),
        member_skills,
        exclusive_skills,
        shared_skills,
    })
}

/// Deletes a scene declaration in global or project scope (records pre-delete snapshot).
/// When `delete_exclusive_skills` is `true`, also removes skills that belong ONLY to this scene
/// from the central store & SQLite (preserving skills shared with other scenes or Layer 1).
pub fn delete_scene_impl(
    ctx: &CliContext,
    id: &str,
    scope: SingleScopeArg,
    delete_exclusive_skills: bool,
) -> Result<(SceneDeleteResult, Vec<String>)> {
    let _lock = acquire_write_lock(ctx)?;
    let mut db = open_db(ctx)?;
    validate_scene_id(id)?;

    let delete_info = if delete_exclusive_skills {
        Some(compute_scene_delete_info(ctx, id, scope)?)
    } else {
        None
    };

    let (snapshot_id, mut warnings) = match scope {
        SingleScopeArg::Global => {
            let mut cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
            if !cfg.scenes.contains_key(id) {
                return Err(AppError::not_found(format!(
                    "Global scene '{}' not found",
                    id
                )));
            }
            let snap = take_config_snapshot(ctx, &db, "pre-scene-delete", "global", false)?;
            cfg.scenes.remove(id);
            let w = cfg.validate()?;
            cfg.save(&ctx.paths.scenes_yaml())?;
            (snap, w)
        }
        SingleScopeArg::Project => {
            let (path, mut proj) = load_project_base(ctx)?;
            let ext_entry = format!("global:{id}");
            let had_patch = proj.scenes.contains_key(id);
            let had_ext = proj.extends.iter().any(|e| e == &ext_entry);
            if !had_patch && !had_ext {
                return Err(AppError::not_found(format!(
                    "Project scene '{}' not found",
                    id
                )));
            }
            let snap = take_config_snapshot(ctx, &db, "pre-scene-delete", "project", true)?;
            proj.scenes.remove(id);
            proj.extends.retain(|e| e != &ext_entry);
            let w = proj.validate()?;
            proj.save(&path)?;
            (snap, w)
        }
    };

    let mut deleted_skills = Vec::new();
    let mut retained_shared_skills = Vec::new();
    if let Some(info) = delete_info {
        retained_shared_skills = info.shared_skills;
        for skill_id in info.exclusive_skills {
            match remove_skill(&ctx.paths, &mut db, &skill_id) {
                Ok(()) => deleted_skills.push(skill_id),
                Err(err) => warnings.push(format!(
                    "Could not remove exclusive skill '{}': {}",
                    skill_id, err
                )),
            }
        }
    }

    Ok((
        SceneDeleteResult {
            scope: scope.as_str().to_string(),
            scene_id: id.to_string(),
            snapshot_id,
            deleted_skills,
            retained_shared_skills,
        },
        warnings,
    ))
}

/// Independently updates a skill's Layer 1 (`direct`) toggle AND its many-to-many scene memberships.
/// Enabling Layer 1 never removes the skill from scenes; adding to scenes never disables Layer 1.
pub fn set_skill_placement_impl(
    ctx: &CliContext,
    skill_id: &str,
    direct: Option<bool>,
    scenes: Option<Vec<String>>,
    scope: SingleScopeArg,
) -> Result<SkillPlacementResult> {
    let _lock = acquire_write_lock(ctx)?;
    let db = open_db(ctx)?;
    validate_skill_id(skill_id)?;

    match scope {
        SingleScopeArg::Global => {
            let mut cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
            let snap = take_config_snapshot(ctx, &db, "pre-skill-placement", "global", false)?;

            if let Some(enable_direct) = direct {
                if enable_direct {
                    if !cfg.direct.iter().any(|d| d.id == skill_id) {
                        cfg.direct.push(DirectSkillEntry {
                            id: skill_id.to_string(),
                            reason: None,
                        });
                    }
                    cfg.tier2.exclude_from_search.retain(|e| e != skill_id);
                } else {
                    cfg.direct.retain(|d| d.id != skill_id);
                }
            }

            if let Some(target_scenes) = scenes {
                let desired: BTreeSet<String> = target_scenes
                    .into_iter()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
                for sid in &desired {
                    if !cfg.scenes.contains_key(sid) {
                        return Err(AppError::not_found(format!(
                            "Global scene '{}' not found",
                            sid
                        )));
                    }
                }
                for (sid, sc) in &mut cfg.scenes {
                    let should_contain = desired.contains(sid);
                    let currently_contains = sc.skills.iter().any(|m| m.id == skill_id);
                    if should_contain && !currently_contains {
                        sc.skills.push(SceneSkillEntry {
                            id: skill_id.to_string(),
                            enabled: true,
                            force_subdir: false,
                            role: None,
                            use_when: None,
                            note: None,
                            mount: SceneMountMode::Auto,
                        });
                    } else if !should_contain && currently_contains {
                        sc.skills.retain(|m| m.id != skill_id);
                    }
                }
            }

            let warnings = cfg.validate()?;
            cfg.save(&ctx.paths.scenes_yaml())?;

            let now_direct = cfg.direct.iter().any(|d| d.id == skill_id);
            let now_scenes: Vec<String> = cfg
                .scenes
                .iter()
                .filter(|(_, sc)| sc.skills.iter().any(|m| m.id == skill_id))
                .map(|(sid, _)| sid.clone())
                .collect();

            Ok(SkillPlacementResult {
                scope: "global".to_string(),
                skill_id: skill_id.to_string(),
                direct: now_direct,
                scenes: now_scenes,
                snapshot_id: snap,
                warnings,
            })
        }
        SingleScopeArg::Project => {
            let (path, mut proj) = load_project_base(ctx)?;
            let snap = take_config_snapshot(ctx, &db, "pre-skill-placement", "project", true)?;

            if let Some(enable_direct) = direct {
                if enable_direct {
                    proj.direct.exclude.retain(|e| e != skill_id);
                    if !proj.direct.add.iter().any(|d| d.id == skill_id) {
                        proj.direct.add.push(ProjectDirectEntry {
                            id: skill_id.to_string(),
                            reason: None,
                        });
                    }
                } else {
                    proj.direct.add.retain(|d| d.id != skill_id);
                }
            }

            if let Some(target_scenes) = scenes {
                let desired: BTreeSet<String> = target_scenes
                    .into_iter()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
                for sid in &desired {
                    let patch = proj.scenes.entry(sid.clone()).or_default();
                    patch.remove.retain(|r| r != skill_id);
                    if !patch.add.iter().any(|m| m.id == skill_id) {
                        patch.add.push(SceneSkillEntry {
                            id: skill_id.to_string(),
                            enabled: true,
                            force_subdir: false,
                            role: None,
                            use_when: None,
                            note: None,
                            mount: SceneMountMode::Auto,
                        });
                    }
                }
                for (sid, patch) in &mut proj.scenes {
                    if !desired.contains(sid) {
                        patch.add.retain(|m| m.id != skill_id);
                    }
                }
            }

            let warnings = proj.validate()?;
            proj.save(&path)?;

            let now_direct = proj.direct.add.iter().any(|d| d.id == skill_id);
            let now_scenes: Vec<String> = proj
                .scenes
                .iter()
                .filter(|(_, p)| p.add.iter().any(|m| m.id == skill_id))
                .map(|(sid, _)| sid.clone())
                .collect();

            Ok(SkillPlacementResult {
                scope: "project".to_string(),
                skill_id: skill_id.to_string(),
                direct: now_direct,
                scenes: now_scenes,
                snapshot_id: snap,
                warnings,
            })
        }
    }
}

/// Scans the workspace up to depth 2 for meaningful subdirectories and loads current subdir rules.
pub fn discover_project_subdirs_impl(ctx: &CliContext) -> Result<ProjectSubdirsInfo> {
    let proj_path = ctx.project_root.join(".skillscene.yaml");
    let has_project = proj_path.is_file();
    let (subdir_mode, rules) = if has_project {
        match ProjectConfig::load_with_local(&ctx.project_root) {
            Ok(loaded) => (loaded.config.subdir_mode, loaded.config.subdirectories),
            Err(_) => (SubdirMode::Auto, Vec::new()),
        }
    } else {
        (SubdirMode::Auto, Vec::new())
    };

    const SKIP: &[&str] = &[
        ".git",
        ".hg",
        ".svn",
        "node_modules",
        "target",
        "dist",
        "build",
        ".next",
        ".nuxt",
        "__pycache__",
        ".venv",
        "venv",
        "vendor",
    ];
    let mut detected = Vec::new();
    if ctx.project_root.is_dir() {
        let mut iter = walkdir::WalkDir::new(&ctx.project_root)
            .min_depth(1)
            .max_depth(2)
            .follow_links(false)
            .into_iter();
        while let Some(entry_res) = iter.next() {
            let Ok(entry) = entry_res else { continue };
            if !entry.file_type().is_dir() {
                continue;
            }
            let name = entry.file_name().to_string_lossy();
            if name.starts_with('.') || SKIP.contains(&name.as_ref()) {
                iter.skip_current_dir();
                continue;
            }
            let dir = entry.path();
            let Ok(rel) = dir.strip_prefix(&ctx.project_root) else {
                continue;
            };
            let rel_posix = rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            let mut hints = Vec::new();
            if dir.join("package.json").is_file() {
                hints.push("Node / Web".to_string());
            }
            if dir.join("Cargo.toml").is_file() {
                hints.push("Rust".to_string());
            }
            if dir.join("pyproject.toml").is_file() || dir.join("requirements.txt").is_file() {
                hints.push("Python".to_string());
            }
            if dir.join("go.mod").is_file() {
                hints.push("Go".to_string());
            }
            if dir.join("pom.xml").is_file() || dir.join("build.gradle").is_file() {
                hints.push("Java".to_string());
            }
            detected.push(DetectedSubdirInfo {
                path: rel_posix,
                hints,
            });
        }
    }
    detected.sort_by(|a, b| a.path.cmp(&b.path));

    Ok(ProjectSubdirsInfo {
        project_root: ctx.project_root.to_string_lossy().into_owned(),
        has_project,
        subdir_mode,
        rules,
        detected_subdirs: detected,
    })
}

/// Updates project subdirectory mode (`auto` vs `force`) and placement rules.
/// Automatically initializes `.skillscene.yaml` if it does not exist yet (zero friction).
pub fn set_project_subdirs_impl(
    ctx: &CliContext,
    subdir_mode: SubdirMode,
    rules: Vec<SubdirPlacementRule>,
) -> Result<(ProjectSubdirsInfo, Vec<String>)> {
    let _lock = acquire_write_lock(ctx)?;
    let db = open_db(ctx)?;
    let proj_path = ctx.project_root.join(".skillscene.yaml");

    let mut normalized_rules = Vec::with_capacity(rules.len());
    for r in rules {
        let norm_path = validate_subdir_path(&r.path)?;
        normalized_rules.push(SubdirPlacementRule {
            path: norm_path,
            mode: r.mode,
            skills: r.skills,
            scenes: r.scenes,
        });
    }

    let mut proj = if proj_path.is_file() {
        let _ = take_config_snapshot(ctx, &db, "pre-project-subdirs", "project", true)?;
        ProjectConfig::load(&proj_path)?
    } else {
        let global_cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
        let project_name = ctx
            .project_root
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("project")
            .to_string();
        ProjectConfig {
            version: SCHEMA_VERSION,
            project: project_name,
            extends: Vec::new(),
            git_strategy: GitStrategy::LocalExclude,
            targets: global_cfg.defaults.targets,
            agents_md: AgentsMdMode::Off,
            direct: ProjectDirectPatch::default(),
            scenes: BTreeMap::new(),
            subdir_mode,
            subdirectories: Vec::new(),
        }
    };

    proj.subdir_mode = subdir_mode;
    proj.subdirectories = normalized_rules;
    let warnings = proj.validate()?;
    proj.save(&proj_path)?;

    let info = discover_project_subdirs_impl(ctx)?;
    Ok((info, warnings))
}

/// Outcome of an automatic post-mutation CLI sync attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutoSyncOutcome {
    pub attempted: bool,
    pub synced: bool,
    pub sync_error: Option<String>,
    pub is_conflict: bool,
    pub effective_scope: CompileScope,
}

impl AutoSyncOutcome {
    const fn skipped(scope: CompileScope) -> Self {
        Self {
            attempted: false,
            synced: false,
            sync_error: None,
            is_conflict: false,
            effective_scope: scope,
        }
    }
}

/// Returns true when CLI automatic sync should run (not suppressed via `--no-sync` /
/// `SKILLSCENE_NO_SYNC=1`, and persistent `app_settings.auto_sync` is enabled).
pub fn cli_auto_sync_enabled(ctx: &CliContext) -> bool {
    if ctx.no_sync {
        return false;
    }
    open_db(ctx)
        .ok()
        .and_then(|db| db.get_app_settings().ok())
        .map(|s| s.auto_sync)
        .unwrap_or(true)
}

/// Checks whether any of `skill_ids` is currently mounted in global/project configs or
/// has an existing deployment record (avoids pointless recompiles for pure Tier 2 store entries).
fn is_any_skill_mounted(ctx: &CliContext, skill_ids: &[String]) -> bool {
    if skill_ids.is_empty() {
        return false;
    }
    let id_set: BTreeSet<&str> = skill_ids.iter().map(String::as_str).collect();

    if let Ok(global_cfg) = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml()) {
        if global_cfg
            .direct
            .iter()
            .any(|d| id_set.contains(d.id.as_str()))
        {
            return true;
        }
        if global_cfg.scenes.values().any(|sc| {
            sc.enabled
                && sc
                    .skills
                    .iter()
                    .any(|m| m.enabled && id_set.contains(m.id.as_str()))
        }) {
            return true;
        }
    }

    if ctx.project_root.join(".skillscene.yaml").is_file() {
        if let Ok(loaded) = ProjectConfig::load_with_local(&ctx.project_root) {
            if loaded
                .config
                .direct
                .add
                .iter()
                .any(|d| id_set.contains(d.id.as_str()))
            {
                return true;
            }
            if loaded.config.scenes.values().any(|patch| {
                patch
                    .add
                    .iter()
                    .any(|m| m.enabled && id_set.contains(m.id.as_str()))
            }) {
                return true;
            }
            if loaded.config.subdirectories.iter().any(|rule| {
                rule.skills
                    .iter()
                    .any(|s| id_set.contains(s.as_str()))
            }) {
                return true;
            }
        }
    }

    if let Ok(db) = open_db(ctx) {
        if let Ok(deps) = db.list_deployments(None, None) {
            if deps.iter().any(|d| {
                d.source_skill_id
                    .as_deref()
                    .is_some_and(|sid| id_set.contains(sid))
            }) {
                return true;
            }
        }
    }

    false
}

/// Runs post-mutation automatic CLI compilation safely (respecting `ReplacePolicy` anti-clobber
/// with `force: false`, while confirming shared `.agents/skills` via `shared: true`).
fn maybe_auto_sync_cli(ctx: &CliContext, requested_scope: CompileScope) -> AutoSyncOutcome {
    if !cli_auto_sync_enabled(ctx) {
        return AutoSyncOutcome::skipped(requested_scope);
    }
    let has_project = ctx.project_root.join(".skillscene.yaml").is_file();
    let effective_scope = match requested_scope {
        CompileScope::Global => CompileScope::Global,
        CompileScope::Project => {
            if has_project {
                CompileScope::Project
            } else {
                return AutoSyncOutcome::skipped(requested_scope);
            }
        }
        CompileScope::All => {
            if has_project {
                CompileScope::All
            } else {
                CompileScope::Global
            }
        }
    };

    let mut db = match open_db(ctx) {
        Ok(db) => db,
        Err(err) => {
            return AutoSyncOutcome {
                attempted: true,
                synced: false,
                sync_error: Some(err.to_string()),
                is_conflict: false,
                effective_scope,
            };
        }
    };

    match compile(
        &ctx.paths,
        &mut db,
        &CompileOptions {
            scope: effective_scope,
            project_root: effective_scope
                .includes_project()
                .then(|| ctx.project_root.clone()),
            user_home: ctx.user_home.clone(),
            targets: None,
            dry_run: false,
            check: false,
            force: false,
            shared: true,
            allow_downgrade: false,
            write_lockfile: false,
            takeover: false,
        },
    ) {
        Ok(_) => AutoSyncOutcome {
            attempted: true,
            synced: true,
            sync_error: None,
            is_conflict: false,
            effective_scope,
        },
        Err(err) => {
            let is_conflict = err.code() == ErrorCode::E_TARGET_CONFLICT;
            let msg = match err.hint() {
                Some(hint) => format!("{err} ({hint})"),
                None => err.to_string(),
            };
            AutoSyncOutcome {
                attempted: true,
                synced: false,
                sync_error: Some(msg),
                is_conflict,
                effective_scope,
            }
        }
    }
}

/// Attaches CLI auto-sync execution & reporting onto a mutating `CommandOutput`.
/// Caller MUST release any exclusive `ProcessLock` before invoking this helper.
pub(crate) fn apply_cli_auto_sync(
    ctx: &CliContext,
    scope: CompileScope,
    mut out: CommandOutput,
) -> CommandOutput {
    let outcome = maybe_auto_sync_cli(ctx, scope);
    if !outcome.attempted {
        return out;
    }

    if let Some(obj) = out.json_data.as_object_mut() {
        obj.insert(
            "auto_synced".to_string(),
            serde_json::Value::Bool(outcome.synced),
        );
        if let Some(ref err) = outcome.sync_error {
            obj.insert(
                "sync_error".to_string(),
                serde_json::Value::String(err.clone()),
            );
        }
    }

    if outcome.synced {
        out.next_actions
            .retain(|a| !a.trim_start().starts_with("skillscene compile"));
        if !out.human_text.is_empty() {
            out.human_text.push_str("\nAuto-synced to enabled AI tools.");
        }
    } else {
        let err_msg = outcome
            .sync_error
            .as_deref()
            .unwrap_or("Unknown compilation error");
        out.warnings.push(format!("Auto-sync failed: {err_msg}"));
        let recovery_cmd = if outcome.is_conflict {
            format!(
                "skillscene compile --scope {} --force",
                outcome.effective_scope.as_str()
            )
        } else {
            format!(
                "skillscene compile --scope {}",
                outcome.effective_scope.as_str()
            )
        };
        if !out.next_actions.iter().any(|a| a == &recovery_cmd) {
            out.next_actions.push(recovery_cmd);
        }
    }

    out
}

/// Seamless 1-click sync helper for Web UI / auto-sync: safely compiles all active scopes
/// with automatic backup of any conflicts (`force: true, shared: true`) and undo snapshot.
pub fn seamless_sync_impl(ctx: &CliContext) -> Result<CompileReport> {
    let mut db = open_db(ctx)?;
    let has_project = ctx.project_root.join(".skillscene.yaml").is_file();
    let scope = if has_project {
        CompileScope::All
    } else {
        CompileScope::Global
    };
    compile(
        &ctx.paths,
        &mut db,
        &CompileOptions {
            scope,
            project_root: has_project.then(|| ctx.project_root.clone()),
            user_home: ctx.user_home.clone(),
            targets: None,
            dry_run: false,
            check: false,
            force: true,
            shared: true,
            allow_downgrade: false,
            write_lockfile: false,
            takeover: false,
        },
    )
}

/// Switches the installed `skillscene` management skill to the chosen language (`zh-CN` or `en`),
/// migrates any legacy `manage-skillscene` entry, persists `meta_skill_lang` in SQLite `app_settings`,
/// and optionally syncs immediately (returning any sync error rather than swallowing it).
pub fn set_meta_skill_lang_impl(
    ctx: &CliContext,
    lang: &str,
    auto_sync: bool,
) -> Result<(String, bool, Option<String>)> {
    let (norm_lang, content) = bundled_meta_skill_for_lang(lang);
    {
        let _lock = acquire_write_lock(ctx)?;
        let mut db = open_db(ctx)?;
        install_bundled_skill(&ctx.paths, &mut db, META_SKILL_ID, content, norm_lang, true)?;
        let mut cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
        if migrate_legacy_meta_skill(ctx, &db, &mut cfg) {
            let _ = cfg.save(&ctx.paths.scenes_yaml());
        }
        db.set_app_setting("meta_skill_lang", norm_lang)?;
    }

    let (synced, sync_error) = if auto_sync {
        match seamless_sync_impl(ctx) {
            Ok(_) => (true, None),
            Err(err) => {
                let msg = match err.hint() {
                    Some(hint) => format!("{err} ({hint})"),
                    None => err.to_string(),
                };
                (false, Some(msg))
            }
        }
    } else {
        (false, None)
    };
    Ok((norm_lang.to_string(), synced, sync_error))
}

/// Adds or updates a skill entry inside a scene, emitting policy-aware mount advisories.
pub fn add_skill_to_scene_impl(
    ctx: &CliContext,
    scene_id: &str,
    entry: SceneSkillEntry,
    scope: SingleScopeArg,
) -> Result<(String, Vec<String>)> {
    let _lock = acquire_write_lock(ctx)?;
    let db = open_db(ctx)?;
    validate_scene_id(scene_id)?;
    validate_skill_id(&entry.id)?;

    let global_cfg_for_policy = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
    let policy = global_cfg_for_policy
        .defaults
        .budget_guard
        .effective_tier1_policy();

    let mut warnings = Vec::new();
    if let Some(rec) = db.get_skill(&entry.id)? {
        if !rec.tier_restriction.allows_tier1() {
            let has_scripts = rec.capabilities.contains(&SkillCapability::HasScripts);
            match (entry.mount, policy) {
                (SceneMountMode::Inline, Some(_)) => {
                    warnings.push(format!(
                        "Skill '{}' requires native capabilities ({:?}); explicit --mount inline will trigger E_CAPABILITY_VIOLATION at compile time unless --allow-downgrade is set (use --mount stub or promote --to tier0)",
                        entry.id, rec.capabilities
                    ));
                }
                (SceneMountMode::Auto, Some(Tier1CapabilityPolicy::Block)) => {
                    warnings.push(format!(
                        "Skill '{}' requires native capabilities ({:?}); tier1_capability_policy=block will trigger E_CAPABILITY_VIOLATION at compile time",
                        entry.id, rec.capabilities
                    ));
                }
                (SceneMountMode::Stub, _)
                | (SceneMountMode::Auto, Some(Tier1CapabilityPolicy::Stub)) => {
                    let _ = has_scripts;
                }
                (_, None) => {}
            }
        }
    } else if !ctx.paths.skill_dir(&entry.id).is_dir() {
        warnings.push(format!(
            "Skill '{}' is not yet in central store; install or adopt it before compiling",
            entry.id
        ));
    }

    match scope {
        SingleScopeArg::Global => {
            let mut cfg = global_cfg_for_policy;
            if !cfg.scenes.contains_key(scene_id) {
                return Err(AppError::not_found(format!(
                    "Global scene '{}' not found",
                    scene_id
                )));
            }
            let snap = take_config_snapshot(ctx, &db, "pre-scene-add-skill", "global", false)?;
            let sc = cfg.scenes.get_mut(scene_id).expect("checked exists");
            if let Some(existing) = sc.skills.iter_mut().find(|s| s.id == entry.id) {
                *existing = entry;
            } else {
                sc.skills.push(entry);
            }
            warnings.extend(cfg.validate()?);
            cfg.save(&ctx.paths.scenes_yaml())?;
            Ok((snap, warnings))
        }
        SingleScopeArg::Project => {
            let (path, mut proj) = load_project_base(ctx)?;
            let snap = take_config_snapshot(ctx, &db, "pre-scene-add-skill", "project", true)?;
            let patch = proj.scenes.entry(scene_id.to_string()).or_default();
            patch.remove.retain(|r| r != &entry.id);
            if let Some(existing) = patch.add.iter_mut().find(|s| s.id == entry.id) {
                *existing = entry;
            } else {
                patch.add.push(entry);
            }
            warnings.extend(proj.validate()?);
            proj.save(&path)?;
            Ok((snap, warnings))
        }
    }
}

/// Removes a skill from a scene in global or project scope.
pub fn remove_skill_from_scene_impl(
    ctx: &CliContext,
    scene_id: &str,
    skill_id: &str,
    scope: SingleScopeArg,
) -> Result<(String, Vec<String>)> {
    let _lock = acquire_write_lock(ctx)?;
    let db = open_db(ctx)?;
    validate_scene_id(scene_id)?;
    validate_skill_id(skill_id)?;

    match scope {
        SingleScopeArg::Global => {
            let mut cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
            let exists = cfg
                .scenes
                .get(scene_id)
                .map(|s| s.skills.iter().any(|m| m.id == skill_id))
                .ok_or_else(|| {
                    AppError::not_found(format!("Global scene '{}' not found", scene_id))
                })?;
            if !exists {
                return Err(AppError::not_found(format!(
                    "Skill '{}' is not a member of global scene '{}'",
                    skill_id, scene_id
                )));
            }
            let snap = take_config_snapshot(ctx, &db, "pre-scene-remove-skill", "global", false)?;
            let sc = cfg.scenes.get_mut(scene_id).expect("checked");
            sc.skills.retain(|m| m.id != skill_id);
            let warnings = cfg.validate()?;
            cfg.save(&ctx.paths.scenes_yaml())?;
            Ok((snap, warnings))
        }
        SingleScopeArg::Project => {
            let (path, mut proj) = load_project_base(ctx)?;
            let snap = take_config_snapshot(ctx, &db, "pre-scene-remove-skill", "project", true)?;
            let patch = proj.scenes.entry(scene_id.to_string()).or_default();
            let removed_from_add = patch.add.iter().any(|s| s.id == skill_id);
            patch.add.retain(|s| s.id != skill_id);
            let is_extended = proj
                .extends
                .iter()
                .any(|e| e == &format!("global:{scene_id}"));
            if is_extended && !patch.remove.iter().any(|r| r == skill_id) {
                patch.remove.push(skill_id.to_string());
            } else if !removed_from_add && !is_extended {
                return Err(AppError::not_found(format!(
                    "Skill '{}' is not present in project scene '{}'",
                    skill_id, scene_id
                )));
            }
            let warnings = proj.validate()?;
            proj.save(&path)?;
            Ok((snap, warnings))
        }
    }
}

/// Promotes a skill to Tier 0 direct mount (or Tier 1 scene) with pre-mutation snapshot.
/// When `keep_scenes` is `true`, preserves existing scene memberships so the skill stays in both Layer 1 and its scenes.
pub fn promote_skill_impl(
    ctx: &CliContext,
    skill_id: &str,
    to: PromoteTierArg,
    scope: SingleScopeArg,
    reason: Option<String>,
    scene: Option<String>,
    keep_scenes: bool,
) -> Result<PromoteSkillResult> {
    match to {
        PromoteTierArg::Tier0 => {
            let _lock = acquire_write_lock(ctx)?;
            let db = open_db(ctx)?;
            match scope {
                SingleScopeArg::Global => {
                    validate_skill_id(skill_id)?;
                    let mut cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
                    let snap =
                        take_config_snapshot(ctx, &db, "pre-scene-promote", "global", false)?;

                    let mut removed_from_scenes = Vec::new();
                    if !keep_scenes {
                        for (sid, sc) in &mut cfg.scenes {
                            let before = sc.skills.len();
                            sc.skills.retain(|m| m.id != skill_id);
                            if sc.skills.len() != before {
                                removed_from_scenes.push(sid.clone());
                            }
                        }
                    }
                    if let Some(existing) = cfg.direct.iter_mut().find(|d| d.id == skill_id) {
                        if reason.is_some() {
                            existing.reason = reason.clone();
                        }
                    } else {
                        cfg.direct.push(DirectSkillEntry {
                            id: skill_id.to_string(),
                            reason,
                        });
                    }
                    cfg.tier2.exclude_from_search.retain(|e| e != skill_id);
                    let warnings = cfg.validate()?;
                    cfg.save(&ctx.paths.scenes_yaml())?;

                    Ok(PromoteSkillResult {
                        scope: "global".to_string(),
                        skill_id: skill_id.to_string(),
                        to: "tier0".to_string(),
                        removed_from_scenes,
                        snapshot_id: snap,
                        warnings,
                    })
                }
                SingleScopeArg::Project => {
                    validate_project_skill_ref(skill_id)?;
                    let (path, mut proj) = load_project_base(ctx)?;
                    let global_cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
                    let snap =
                        take_config_snapshot(ctx, &db, "pre-scene-promote", "project", true)?;

                    proj.direct.exclude.retain(|e| e != skill_id);
                    if let Some(existing) = proj.direct.add.iter_mut().find(|d| d.id == skill_id) {
                        if reason.is_some() {
                            existing.reason = reason.clone();
                        }
                    } else {
                        proj.direct.add.push(ProjectDirectEntry {
                            id: skill_id.to_string(),
                            reason,
                        });
                    }

                    let mut removed_from_scenes = Vec::new();
                    if !keep_scenes && !skill_id.starts_with("./") {
                        for (sid, patch) in &mut proj.scenes {
                            let before = patch.add.len();
                            patch.add.retain(|s| s.id != skill_id);
                            if patch.add.len() != before {
                                removed_from_scenes.push(sid.clone());
                            }
                        }
                        for ext in &proj.extends {
                            if let Ok(sid) = validate_extends_entry(ext) {
                                if global_cfg
                                    .scenes
                                    .get(&sid)
                                    .is_some_and(|s| s.skills.iter().any(|m| m.id == skill_id))
                                {
                                    let patch = proj.scenes.entry(sid.clone()).or_default();
                                    if !patch.remove.iter().any(|r| r == skill_id) {
                                        patch.remove.push(skill_id.to_string());
                                    }
                                    if !removed_from_scenes.contains(&sid) {
                                        removed_from_scenes.push(sid);
                                    }
                                }
                            }
                        }
                    }

                    let warnings = proj.validate()?;
                    proj.save(&path)?;

                    Ok(PromoteSkillResult {
                        scope: "project".to_string(),
                        skill_id: skill_id.to_string(),
                        to: "tier0".to_string(),
                        removed_from_scenes,
                        snapshot_id: snap,
                        warnings,
                    })
                }
            }
        }
        PromoteTierArg::Tier1 => {
            let target_scene = scene.ok_or_else(|| {
                AppError::invalid_config("Promoting `--to tier1` requires `--scene <scene-id>`")
            })?;
            let (snap, warnings) = add_skill_to_scene_impl(
                ctx,
                &target_scene,
                SceneSkillEntry {
                    id: skill_id.to_string(),
                    enabled: true,
                    force_subdir: false,
                    role: None,
                    use_when: None,
                    note: reason,
                    mount: SceneMountMode::Auto,
                },
                scope,
            )?;
            Ok(PromoteSkillResult {
                scope: scope.as_str().to_string(),
                skill_id: skill_id.to_string(),
                to: "tier1".to_string(),
                removed_from_scenes: Vec::new(),
                snapshot_id: snap,
                warnings,
            })
        }
    }
}

/// Demotes a skill to Tier 2 library pool (or Tier 1 scene) with pre-mutation snapshot.
pub fn demote_skill_impl(
    ctx: &CliContext,
    skill_id: &str,
    to: DemoteTierArg,
    scope: SingleScopeArg,
    scene: Option<String>,
) -> Result<DemoteSkillResult> {
    let _lock = acquire_write_lock(ctx)?;
    let db = open_db(ctx)?;
    validate_skill_id(skill_id)?;

    match to {
        DemoteTierArg::Tier2 => match scope {
            SingleScopeArg::Global => {
                let mut cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
                let snap = take_config_snapshot(ctx, &db, "pre-scene-demote", "global", false)?;

                let was_direct = cfg.direct.iter().any(|d| d.id == skill_id);
                cfg.direct.retain(|d| d.id != skill_id);
                let mut removed_from_scenes = Vec::new();
                for (sid, sc) in &mut cfg.scenes {
                    let before = sc.skills.len();
                    sc.skills.retain(|m| m.id != skill_id);
                    if sc.skills.len() != before {
                        removed_from_scenes.push(sid.clone());
                    }
                }
                cfg.tier2.exclude_from_search.retain(|e| e != skill_id);
                let warnings = cfg.validate()?;
                cfg.save(&ctx.paths.scenes_yaml())?;

                Ok(DemoteSkillResult {
                    scope: "global".to_string(),
                    skill_id: skill_id.to_string(),
                    to: "tier2".to_string(),
                    removed_from_direct: was_direct,
                    removed_from_scenes,
                    scene_id: None,
                    snapshot_id: snap,
                    warnings,
                })
            }
            SingleScopeArg::Project => {
                let (path, mut proj) = load_project_base(ctx)?;
                let global_cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
                let snap = take_config_snapshot(ctx, &db, "pre-scene-demote", "project", true)?;

                let was_direct = proj.direct.add.iter().any(|d| d.id == skill_id);
                proj.direct.add.retain(|d| d.id != skill_id);
                let mut removed_from_scenes = Vec::new();
                for (sid, patch) in &mut proj.scenes {
                    let before = patch.add.len();
                    patch.add.retain(|s| s.id != skill_id);
                    if patch.add.len() != before {
                        removed_from_scenes.push(sid.clone());
                    }
                }
                for ext in &proj.extends {
                    if let Ok(sid) = validate_extends_entry(ext) {
                        if global_cfg
                            .scenes
                            .get(&sid)
                            .is_some_and(|s| s.skills.iter().any(|m| m.id == skill_id))
                        {
                            let patch = proj.scenes.entry(sid.clone()).or_default();
                            if !patch.remove.iter().any(|r| r == skill_id) {
                                patch.remove.push(skill_id.to_string());
                            }
                            if !removed_from_scenes.contains(&sid) {
                                removed_from_scenes.push(sid);
                            }
                        }
                    }
                }
                let warnings = proj.validate()?;
                proj.save(&path)?;

                Ok(DemoteSkillResult {
                    scope: "project".to_string(),
                    skill_id: skill_id.to_string(),
                    to: "tier2".to_string(),
                    removed_from_direct: was_direct,
                    removed_from_scenes,
                    scene_id: None,
                    snapshot_id: snap,
                    warnings,
                })
            }
        },
        DemoteTierArg::Tier1 => {
            let target_scene = scene.ok_or_else(|| {
                AppError::invalid_config("Demoting `--to tier1` requires `--scene <scene-id>`")
            })?;
            match scope {
                SingleScopeArg::Global => {
                    let mut cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
                    let snap =
                        take_config_snapshot(ctx, &db, "pre-scene-demote", "global", false)?;
                    if !cfg.scenes.contains_key(&target_scene) {
                        return Err(AppError::not_found(format!(
                            "Global scene '{}' not found",
                            target_scene
                        )));
                    }
                    let was_direct = cfg.direct.iter().any(|d| d.id == skill_id);
                    cfg.direct.retain(|d| d.id != skill_id);
                    let sc = cfg.scenes.get_mut(&target_scene).expect("checked");
                    if !sc.skills.iter().any(|m| m.id == skill_id) {
                        sc.skills.push(SceneSkillEntry {
                            id: skill_id.to_string(),
                            enabled: true,
                            force_subdir: false,
                            role: None,
                            use_when: None,
                            note: None,
                            mount: SceneMountMode::Auto,
                        });
                    }
                    let warnings = cfg.validate()?;
                    cfg.save(&ctx.paths.scenes_yaml())?;
                    Ok(DemoteSkillResult {
                        scope: "global".to_string(),
                        skill_id: skill_id.to_string(),
                        to: "tier1".to_string(),
                        removed_from_direct: was_direct,
                        removed_from_scenes: Vec::new(),
                        scene_id: Some(target_scene),
                        snapshot_id: snap,
                        warnings,
                    })
                }
                SingleScopeArg::Project => {
                    let (path, mut proj) = load_project_base(ctx)?;
                    let snap =
                        take_config_snapshot(ctx, &db, "pre-scene-demote", "project", true)?;
                    let was_direct = proj.direct.add.iter().any(|d| d.id == skill_id);
                    proj.direct.add.retain(|d| d.id != skill_id);
                    let patch = proj.scenes.entry(target_scene.clone()).or_default();
                    patch.remove.retain(|r| r != skill_id);
                    if !patch.add.iter().any(|s| s.id == skill_id) {
                        patch.add.push(SceneSkillEntry {
                            id: skill_id.to_string(),
                            enabled: true,
                            force_subdir: false,
                            role: None,
                            use_when: None,
                            note: None,
                            mount: SceneMountMode::Auto,
                        });
                    }
                    let warnings = proj.validate()?;
                    proj.save(&path)?;
                    Ok(DemoteSkillResult {
                        scope: "project".to_string(),
                        skill_id: skill_id.to_string(),
                        to: "tier1".to_string(),
                        removed_from_direct: was_direct,
                        removed_from_scenes: Vec::new(),
                        scene_id: Some(target_scene),
                        snapshot_id: snap,
                        warnings,
                    })
                }
            }
        }
    }
}

/// Updates project `git_strategy` (and optional `agents_md` mode) with pre-mutation snapshot.
pub fn set_project_strategy_impl(
    ctx: &CliContext,
    strategy: GitStrategy,
    agents_md: Option<AgentsMdMode>,
) -> Result<(ProjectStrategyResult, Vec<String>)> {
    let _lock = acquire_write_lock(ctx)?;
    let db = open_db(ctx)?;
    let (path, mut proj) = load_project_base(ctx)?;
    let snap = take_config_snapshot(ctx, &db, "pre-project-set-strategy", "project", true)?;
    proj.git_strategy = strategy;
    if let Some(mode) = agents_md {
        proj.agents_md = mode;
    }
    let mut warnings = proj.validate()?;
    proj.save(&path)?;

    if strategy == GitStrategy::RepoCommitted {
        warnings.push(
            "git_strategy is now repo-committed: compiled artifacts will be tracked in Git."
                .to_string(),
        );
    }
    Ok((
        ProjectStrategyResult {
            project: proj.project,
            git_strategy: proj.git_strategy,
            agents_md: proj.agents_md,
            snapshot_id: snap,
        },
        warnings,
    ))
}

fn read_opt(path: &Path) -> Option<String> {
    if path.is_file() {
        fs::read_to_string(path).ok()
    } else {
        None
    }
}

fn snapshot_config_differs(ctx: &CliContext, rec: &SnapshotRecord) -> bool {
    let cur_global = read_opt(&ctx.paths.scenes_yaml());
    if rec.global_config_yaml.is_some() && rec.global_config_yaml != cur_global {
        return true;
    }
    if let Some(ref pr_str) = rec.project_root {
        let pr = Path::new(pr_str);
        if rec.project_config_yaml.is_some()
            && rec.project_config_yaml != read_opt(&pr.join(".skillscene.yaml"))
        {
            return true;
        }
        if rec.local_config_yaml.is_some()
            && rec.local_config_yaml != read_opt(&pr.join(".skillscene.local.yaml"))
        {
            return true;
        }
        if rec.lockfile_json.is_some()
            && rec.lockfile_json != read_opt(&pr.join("skillscene.lock"))
        {
            return true;
        }
    }
    false
}

fn select_undo_snapshot(
    ctx: &CliContext,
    db: &StateDb,
    explicit_id: Option<&str>,
) -> Result<SnapshotRecord> {
    if let Some(id) = explicit_id {
        return get_snapshot(db, id);
    }
    let summaries = list_snapshots(db, Some(25))?;
    for summary in &summaries {
        let rec = get_snapshot(db, &summary.id)?;
        if snapshot_config_differs(ctx, &rec) {
            return Ok(rec);
        }
    }
    latest_snapshot(db)
}

/// Restores declarative configs from a snapshot and deterministically recompiles host directories.
pub fn run_undo_impl(
    ctx: &CliContext,
    snap_id: Option<&str>,
    dry_run: bool,
    force: bool,
    shared: bool,
    allow_downgrade: bool,
) -> Result<(UndoReport, Vec<String>)> {
    let mut db = open_db(ctx)?;
    let record = select_undo_snapshot(ctx, &db, snap_id)?;

    let mut restored_files = Vec::new();
    if record.global_config_yaml.is_some() {
        restored_files.push(ctx.paths.scenes_yaml().to_string_lossy().into_owned());
    }
    if let Some(ref pr_str) = record.project_root {
        let pr = Path::new(pr_str);
        if record.project_config_yaml.is_some() {
            restored_files.push(pr.join(".skillscene.yaml").to_string_lossy().into_owned());
        }
        if record.local_config_yaml.is_some() {
            restored_files.push(
                pr.join(".skillscene.local.yaml")
                    .to_string_lossy()
                    .into_owned(),
            );
        }
        if record.lockfile_json.is_some() {
            restored_files.push(pr.join("skillscene.lock").to_string_lossy().into_owned());
        }
    }

    if dry_run {
        return Ok((
            UndoReport {
                snapshot_id: record.id,
                reason: record.reason,
                scope: record.scope,
                dry_run: true,
                restored_files,
                kept_copies_available: record.kept_copies,
                compile_report: None,
            },
            Vec::new(),
        ));
    }

    // Step 1: Restore declarative config files under exclusive lock, then drop lock before calling `compile`.
    {
        let _lock = acquire_write_lock(ctx)?;
        if let Some(ref yaml) = record.global_config_yaml {
            let target = ctx.paths.scenes_yaml();
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&target, yaml)?;
        }
        if let Some(ref pr_str) = record.project_root {
            let pr = Path::new(pr_str);
            fs::create_dir_all(pr)?;
            if let Some(ref yaml) = record.project_config_yaml {
                fs::write(pr.join(".skillscene.yaml"), yaml)?;
            }
            if let Some(ref yaml) = record.local_config_yaml {
                fs::write(pr.join(".skillscene.local.yaml"), yaml)?;
            }
            if let Some(ref lock_json) = record.lockfile_json {
                fs::write(pr.join("skillscene.lock"), lock_json)?;
            }
        }
    }

    // Step 2: Deterministically recompile to reconcile host directories back to restored config.
    let scope: CompileScope = record.scope.parse().unwrap_or(CompileScope::All);
    let project_root = record
        .project_root
        .as_deref()
        .map(PathBuf::from)
        .or_else(|| {
            if ctx.project_root.join(".skillscene.yaml").is_file() {
                Some(ctx.project_root.clone())
            } else {
                None
            }
        });

    let compile_report = compile(
        &ctx.paths,
        &mut db,
        &CompileOptions {
            scope,
            project_root,
            user_home: ctx.user_home.clone(),
            targets: None,
            dry_run: false,
            check: false,
            force,
            shared,
            allow_downgrade,
            write_lockfile: record.lockfile_json.is_some(),
            takeover: false,
        },
    )?;

    let warnings = compile_report.warnings.clone();
    Ok((
        UndoReport {
            snapshot_id: record.id,
            reason: record.reason,
            scope: record.scope,
            dry_run: false,
            restored_files,
            kept_copies_available: record.kept_copies,
            compile_report: Some(compile_report),
        },
        warnings,
    ))
}

// ============================================================================
// `lib` subcommands
// ============================================================================

pub fn handle_lib(ctx: &CliContext, cmd: LibCommand) -> Result<CommandOutput> {
    match cmd {
        LibCommand::Scan => {
            let db = open_db(ctx)?;
            let global_cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
            let roots = tool_roots_for_home(&ctx.user_home, &global_cfg.custom_tools);
            let report = scan_tools(&ctx.paths, &db, &roots)?;

            let mut lines = Vec::new();
            lines.push(format!(
                "Scanned {} root(s); discovered {} unique skill(s) (skipped {} managed artifact(s)).",
                report.scanned_roots.len(),
                report.discovered.len(),
                report.skipped_managed.len()
            ));
            for item in &report.discovered {
                let status = if item.already_in_store {
                    if item.store_sha256_matches {
                        "in-store"
                    } else {
                        "in-store (diverged)"
                    }
                } else {
                    "unadopted"
                };
                lines.push(format!(
                    "  - {} [{}] tools=[{}] risk={} tier={}",
                    item.suggested_id,
                    status,
                    item.found_in_tools.join(","),
                    item.risk_level.as_str(),
                    item.tier_restriction.as_str()
                ));
            }
            let warnings = report.warnings.clone();
            Ok(CommandOutput::ok(&report, lines.join("\n"))?.with_warnings(warnings))
        }
        LibCommand::Adopt {
            target,
            id,
            overwrite,
        } => {
            let _lock = acquire_write_lock(ctx)?;
            let mut db = open_db(ctx)?;

            let candidate_path = PathBuf::from(&target);
            let resolved_dir = if candidate_path.is_dir() {
                candidate_path
            } else {
                let global_cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
                let roots = tool_roots_for_home(&ctx.user_home, &global_cfg.custom_tools);
                let scan = scan_tools(&ctx.paths, &db, &roots)?;
                let matches: Vec<_> = scan
                    .discovered
                    .into_iter()
                    .filter(|s| s.suggested_id == target || s.name == target)
                    .collect();
                match matches.len() {
                    0 => {
                        return Err(AppError::with_hint(
                            ErrorCode::E_NOT_FOUND,
                            format!(
                                "No local skill directory or scanned skill matching '{}' was found",
                                target
                            ),
                            "Run `skillscene lib scan` to inspect discovered skills or pass an explicit directory path.",
                        ));
                    }
                    1 => matches[0].canonical_path.clone(),
                    _ => {
                        let paths_list: Vec<String> = matches
                            .iter()
                            .map(|m| m.canonical_path.to_string_lossy().into_owned())
                            .collect();
                        return Err(AppError::with_details(
                            ErrorCode::E_TARGET_CONFLICT,
                            format!(
                                "Multiple discovered skills match '{}'; pass an explicit path to adopt",
                                target
                            ),
                            Some(
                                "Re-run `skillscene lib adopt <explicit-path> --id <id>`."
                                    .to_string(),
                            ),
                            serde_json::json!({ "candidates": paths_list }),
                        ));
                    }
                }
            };

            let res = adopt_skill(&ctx.paths, &mut db, &resolved_dir, id.as_deref(), overwrite)?;
            drop(db);
            drop(_lock);
            let human = format!(
                "Adopted '{}' into {} (risk: {}, tier_restriction: {})",
                res.record.id,
                ctx.paths.skill_dir(&res.record.id).display(),
                res.record.risk_level.as_str(),
                res.record.tier_restriction.as_str()
            );
            let warnings = res.warnings.clone();
            let skill_id = res.record.id.clone();
            let out = CommandOutput::ok(&res, human)?.with_warnings(warnings);
            if overwrite && is_any_skill_mounted(ctx, &[skill_id]) {
                Ok(apply_cli_auto_sync(ctx, CompileScope::All, out))
            } else {
                Ok(out)
            }
        }
        LibCommand::Inspect {
            source,
            subpath,
            git_ref,
        } => {
            let db = open_db(ctx)?;
            let report = inspect_source(
                &ctx.paths,
                &ctx.user_home,
                &db,
                &source,
                subpath.as_deref(),
                git_ref.as_deref(),
            )?;
            let mut lines = Vec::new();
            lines.push(format!(
                "Inspected {} source '{}' ({}): {} skill(s) found ({} actionable, {} already in store).",
                report.source_kind,
                report.resolved_root,
                if report.is_single_skill {
                    "single skill"
                } else {
                    "multi-skill folder"
                },
                report.total_found,
                report.actionable_count,
                report.already_synced_count
            ));
            for item in &report.skills {
                let status = if item.already_in_store {
                    if item.store_sha256_matches {
                        "in-store"
                    } else {
                        "updated"
                    }
                } else {
                    "new"
                };
                lines.push(format!(
                    "  - {} [{}] path={} risk={} tier={}",
                    item.suggested_id,
                    status,
                    item.rel_path,
                    item.risk_level.as_str(),
                    item.tier_restriction.as_str()
                ));
            }
            let warnings = report.warnings.clone();
            Ok(CommandOutput::ok(&report, lines.join("\n"))?.with_warnings(warnings))
        }
        LibCommand::Add {
            source,
            id,
            subpath,
            git_ref,
            overwrite,
            batch,
        } => {
            let _lock = acquire_write_lock(ctx)?;
            let mut db = open_db(ctx)?;
            if batch {
                if id.is_some() {
                    return Err(AppError::invalid_config(
                        "--id cannot be combined with --batch; batch import derives canonical IDs per skill",
                    ));
                }
                let res = add_skills_batch(
                    &ctx.paths,
                    &ctx.user_home,
                    &mut db,
                    BatchAddOptions {
                        source,
                        subpaths: Vec::new(),
                        base_subpath: subpath,
                        git_ref,
                        overwrite,
                        skip_existing: true,
                    },
                )?;
                drop(db);
                drop(_lock);
                let mut lines = Vec::new();
                lines.push(format!(
                    "Batch import from {} source '{}': {} added, {} skipped, {} failed.",
                    res.source_kind,
                    res.source,
                    res.added.len(),
                    res.skipped.len(),
                    res.failed.len()
                ));
                for item in &res.added {
                    lines.push(format!(
                        "  + {} (risk: {}, tier: {})",
                        item.record.id,
                        item.record.risk_level.as_str(),
                        item.record.tier_restriction.as_str()
                    ));
                }
                for item in &res.skipped {
                    lines.push(format!(
                        "  = {} [skipped: {}] ({})",
                        item.suggested_id, item.reason, item.rel_path
                    ));
                }
                for item in &res.failed {
                    lines.push(format!("  ! {} [failed: {}]", item.rel_path, item.error));
                }
                let warnings = res.warnings.clone();
                let added_ids: Vec<String> =
                    res.added.iter().map(|i| i.record.id.clone()).collect();
                let out = CommandOutput::ok(&res, lines.join("\n"))?.with_warnings(warnings);
                if overwrite && is_any_skill_mounted(ctx, &added_ids) {
                    Ok(apply_cli_auto_sync(ctx, CompileScope::All, out))
                } else {
                    Ok(out)
                }
            } else {
                let res = add_skill(
                    &ctx.paths,
                    &mut db,
                    AddSkillOptions {
                        source,
                        skill_id: id,
                        subpath,
                        git_ref,
                        overwrite,
                        user_home: Some(ctx.user_home.clone()),
                    },
                )?;
                drop(db);
                drop(_lock);
                let human = format!(
                    "Added '{}' from {} (risk: {}, tier_restriction: {})",
                    res.record.id,
                    res.record.source_type,
                    res.record.risk_level.as_str(),
                    res.record.tier_restriction.as_str()
                );
                let warnings = res.warnings.clone();
                let skill_id = res.record.id.clone();
                let out = CommandOutput::ok(&res, human)?.with_warnings(warnings);
                if overwrite && is_any_skill_mounted(ctx, &[skill_id]) {
                    Ok(apply_cli_auto_sync(ctx, CompileScope::All, out))
                } else {
                    Ok(out)
                }
            }
        }
        LibCommand::List { risk, tier } => {
            let db = open_db(ctx)?;
            let skills = list_skills(
                &db,
                &ListSkillsFilter {
                    risk_level: risk.map(Into::into),
                    tier_restriction: tier.map(Into::into),
                    capability: None,
                },
            )?;
            let mut lines = Vec::new();
            lines.push(format!("Central library skills ({}):", skills.len()));
            for s in &skills {
                let caps: Vec<&str> = s.capabilities.iter().map(|c| c.as_str()).collect();
                lines.push(format!(
                    "  - {} | risk={} | tier={} | caps=[{}]",
                    s.id,
                    s.risk_level.as_str(),
                    s.tier_restriction.as_str(),
                    caps.join(",")
                ));
                if let Some(ref raw_note) = s.note {
                    let compact: String = raw_note.split_whitespace().collect::<Vec<_>>().join(" ");
                    if !compact.is_empty() {
                        let preview = if compact.chars().count() > 80 {
                            let mut truncated: String = compact.chars().take(79).collect();
                            truncated.push('…');
                            truncated
                        } else {
                            compact
                        };
                        lines.push(format!("      note: {preview}"));
                    }
                }
            }
            CommandOutput::ok(&skills, lines.join("\n"))
        }
        LibCommand::Note { id, note, clear } => {
            if clear {
                let _lock = acquire_write_lock(ctx)?;
                let db = open_db(ctx)?;
                let res = clear_skill_note(&db, &id)?;
                let human = if res.cleared {
                    format!("Cleared local note for '{}'.", res.skill_id)
                } else {
                    format!("No local note was set for '{}'.", res.skill_id)
                };
                CommandOutput::ok(&res, human)
            } else if let Some(text) = note {
                let _lock = acquire_write_lock(ctx)?;
                let db = open_db(ctx)?;
                let res = set_skill_note(&db, &id, &text)?;
                let human = if res.cleared {
                    format!("Cleared local note for '{}'.", res.skill_id)
                } else {
                    format!(
                        "Saved local note for '{}' (stored in local SQLite only; SKILL.md untouched).",
                        res.skill_id
                    )
                };
                CommandOutput::ok(&res, human)
            } else {
                let db = open_db(ctx)?;
                let res = get_skill_note(&db, &id)?;
                let human = match &res.note {
                    Some(text) => {
                        let ts = res.updated_at.as_deref().unwrap_or("unknown");
                        format!("Note for '{}' (updated {}):\n{}", res.skill_id, ts, text)
                    }
                    None => format!("No local note set for '{}'.", res.skill_id),
                };
                CommandOutput::ok(&res, human)
            }
        }
        LibCommand::Update { id, allow_removals } => {
            let _lock = acquire_write_lock(ctx)?;
            let mut db = open_db(ctx)?;
            let mut progress = CliUpdateProgress::new(!ctx.json);
            if let Some(skill_id) = id {
                progress.show_single_updating(&skill_id);
                let res = update_skill(&ctx.paths, &mut db, &skill_id, allow_removals);
                progress.finish();
                let res = res?;
                drop(db);
                drop(_lock);
                let human = if res.changed {
                    if progress.zh {
                        format!(
                            "已更新 '{}'：+{} ~{} -{} 个文件",
                            res.skill_id,
                            res.added_files.len(),
                            res.modified_files.len(),
                            res.removed_files.len()
                        )
                    } else {
                        format!(
                            "Updated '{}': +{} ~{} -{} file(s)",
                            res.skill_id,
                            res.added_files.len(),
                            res.modified_files.len(),
                            res.removed_files.len()
                        )
                    }
                } else if progress.zh {
                    format!("技能 '{}' 已是最新版本。", res.skill_id)
                } else {
                    format!("Skill '{}' is already up to date.", res.skill_id)
                };
                let warnings = res.warnings.clone();
                let changed = res.changed;
                let updated_id = res.skill_id.clone();
                let out = CommandOutput::ok(&res, human)?
                    .with_warnings(warnings)
                    .with_next_actions(if changed {
                        vec!["skillscene compile --scope all".to_string()]
                    } else {
                        Vec::new()
                    });
                if changed && is_any_skill_mounted(ctx, &[updated_id]) {
                    Ok(apply_cli_auto_sync(ctx, CompileScope::All, out))
                } else {
                    Ok(out)
                }
            } else {
                let report = apply_skill_updates_batch_with_progress(
                    &ctx.paths,
                    &mut db,
                    None,
                    allow_removals,
                    |ev| progress.on_event(ev),
                );
                progress.finish();
                let report = report?;
                drop(db);
                drop(_lock);
                let mut warnings = report.warnings.clone();
                for fail in &report.failed {
                    warnings.push(format!("Skipped '{}': {}", fail.skill_id, fail.error));
                }
                let checked_count =
                    report.updated.len() + report.up_to_date.len() + report.failed.len();
                let updated_count = report.updated.len();
                let updated_ids: Vec<String> =
                    report.updated.iter().map(|u| u.skill_id.clone()).collect();
                let human = if progress.zh {
                    format!(
                        "共检查 {} 个技能：{} 个已更新，{} 个已是最新。",
                        checked_count,
                        updated_count,
                        report.up_to_date.len()
                    )
                } else {
                    format!(
                        "Checked {} skill(s): {} updated, {} already up to date.",
                        checked_count,
                        updated_count,
                        report.up_to_date.len()
                    )
                };
                let out = CommandOutput::ok(&report, human)?
                    .with_warnings(warnings)
                    .with_next_actions(if updated_count > 0 {
                        vec!["skillscene compile --scope all".to_string()]
                    } else {
                        Vec::new()
                    });
                if !updated_ids.is_empty() && is_any_skill_mounted(ctx, &updated_ids) {
                    Ok(apply_cli_auto_sync(ctx, CompileScope::All, out))
                } else {
                    Ok(out)
                }
            }
        }
        LibCommand::Remove { id, prune_refs } => {
            let had_deployment = open_db(ctx)
                .ok()
                .and_then(|db| db.list_deployments(None, None).ok())
                .is_some_and(|deps| {
                    deps.iter()
                        .any(|d| d.source_skill_id.as_deref() == Some(id.as_str()))
                });
            let (out_data, warnings, next_actions) = remove_skill_impl(ctx, &id, prune_refs)?;
            let pruned_any = out_data.pruned_from.as_ref().is_some_and(|p| {
                p.global_direct
                    || !p.global_scenes.is_empty()
                    || p.project_direct
                    || !p.project_scenes.is_empty()
            });
            let human = if let Some(ref pruned) = out_data.pruned_from {
                format!(
                    "Removed skill '{}' from central library and pruned references (global_direct={}, global_scenes=[{}], project_direct={}, project_scenes=[{}]).",
                    out_data.removed,
                    pruned.global_direct,
                    pruned.global_scenes.join(", "),
                    pruned.project_direct,
                    pruned.project_scenes.join(", ")
                )
            } else {
                format!("Removed skill '{}' from central library.", out_data.removed)
            };
            let out = CommandOutput::ok(&out_data, human)?
                .with_warnings(warnings)
                .with_next_actions(next_actions);
            if prune_refs && (pruned_any || had_deployment) {
                Ok(apply_cli_auto_sync(ctx, CompileScope::All, out))
            } else {
                Ok(out)
            }
        }
        LibCommand::Create {
            id,
            name,
            description,
            body,
            body_file,
            overwrite,
        } => {
            let _lock = acquire_write_lock(ctx)?;
            let mut db = open_db(ctx)?;
            let resolved_body = if let Some(path) = body_file {
                fs::read_to_string(&path)?
            } else {
                body.unwrap_or_default()
            };
            let res = create_manual_skill(
                &ctx.paths,
                &mut db,
                CreateManualSkillInput {
                    id: Some(id.clone()),
                    name: name.unwrap_or(id),
                    description,
                    body: resolved_body,
                    raw_skill_md: None,
                    overwrite,
                },
            )?;
            drop(db);
            drop(_lock);
            let human = format!("Created skill '{}'.", res.record.id);
            let skill_id = res.record.id.clone();
            let out = CommandOutput::ok(&res, human)?;
            if overwrite && is_any_skill_mounted(ctx, &[skill_id]) {
                Ok(apply_cli_auto_sync(ctx, CompileScope::All, out))
            } else {
                Ok(out)
            }
        }
        LibCommand::CheckUpdates => {
            let db = open_db(ctx)?;
            let mut progress = CliUpdateProgress::new(!ctx.json);
            let report = check_all_skill_updates_with_progress(&ctx.paths, &db, |ev| {
                progress.on_event(ev);
            });
            progress.finish();
            let report = report?;
            let human = if progress.zh {
                format!(
                    "共检查 {} 个技能：{} 个可更新，{} 个已是最新，{} 个仅本地，{} 个检查失败。",
                    report.total,
                    report.outdated_count,
                    report.up_to_date_count,
                    report.local_only_count,
                    report.error_count
                )
            } else {
                format!(
                    "Checked {} skill(s): {} update(s) available, {} up to date, {} local-only, {} error(s).",
                    report.total,
                    report.outdated_count,
                    report.up_to_date_count,
                    report.local_only_count,
                    report.error_count
                )
            };
            CommandOutput::ok(&report, human)
        }
        LibCommand::Discover { query, limit } => {
            let db = open_db(ctx)?;
            let installed: BTreeSet<String> = list_skills(&db, &ListSkillsFilter::default())?
                .into_iter()
                .map(|s| s.id)
                .collect();
            let page = if query.trim().is_empty() {
                fetch_skillssh_popular(0, &installed)?
            } else {
                search_skillssh(&query, limit, &installed)?
            };
            let mut lines = vec![format!(
                "skills.sh ({} result(s)):",
                page.skills.len()
            )];
            for item in page.skills.iter().take(limit) {
                let tag = if item.installed { " [installed]" } else { "" };
                lines.push(format!(
                    "  - {} ({}) | {} installs{}",
                    item.skill_id, item.source, item.installs, tag
                ));
            }
            CommandOutput::ok(&page, lines.join("\n"))
        }
        LibCommand::InstallRemote {
            source,
            skill_id,
            overwrite,
        } => {
            let _lock = acquire_write_lock(ctx)?;
            let mut db = open_db(ctx)?;
            let res = install_from_skillssh(&ctx.paths, &mut db, &source, &skill_id, overwrite)?;
            drop(db);
            drop(_lock);
            let human = format!(
                "Installed '{}' from skills.sh ({}).",
                res.record.id, res.record.source_uri
            );
            let installed_id = res.record.id.clone();
            let out = CommandOutput::ok(&res, human)?;
            if overwrite && is_any_skill_mounted(ctx, &[installed_id]) {
                Ok(apply_cli_auto_sync(ctx, CompileScope::All, out))
            } else {
                Ok(out)
            }
        }
    }
}

// ============================================================================
// `scene` subcommands
// ============================================================================

#[derive(Debug, Serialize)]
pub struct SceneListOutput {
    pub global_direct: Vec<DirectSkillEntry>,
    pub global_scenes: Vec<SceneListItem>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_direct_add: Option<Vec<ProjectDirectEntry>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_scenes: Option<Vec<String>>,
}

#[derive(Debug, Serialize)]
pub struct SceneListItem {
    pub id: String,
    pub mode: TriggerMode,
    pub skill_count: usize,
    pub description_chars: usize,
    pub description_bytes: usize,
    pub description: String,
}

pub fn handle_scene(ctx: &CliContext, cmd: SceneCommand) -> Result<CommandOutput> {
    match cmd {
        SceneCommand::List { scope } => {
            let global_cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
            let global_scenes: Vec<SceneListItem> =
                if matches!(scope, ScopeArg::Global | ScopeArg::All) {
                    global_cfg
                        .scenes
                        .iter()
                        .map(|(id, sc)| SceneListItem {
                            id: id.clone(),
                            mode: sc.trigger.mode,
                            skill_count: sc.skills.len(),
                            description_chars: sc.trigger.description.trim().chars().count(),
                            description_bytes: sc.trigger.description.trim().len(),
                            description: sc.trigger.description.trim().to_string(),
                        })
                        .collect()
                } else {
                    Vec::new()
                };
            let global_direct = if matches!(scope, ScopeArg::Global | ScopeArg::All) {
                global_cfg.direct.clone()
            } else {
                Vec::new()
            };

            let (project_direct_add, project_scenes) =
                if matches!(scope, ScopeArg::Project | ScopeArg::All)
                    && ctx.project_root.join(".skillscene.yaml").is_file()
                {
                    let loaded = ProjectConfig::load_with_local(&ctx.project_root)?;
                    let mut names: BTreeSet<String> = loaded.config.scenes.keys().cloned().collect();
                    for ext in &loaded.config.extends {
                        if let Ok(sid) = validate_extends_entry(ext) {
                            names.insert(sid);
                        }
                    }
                    (
                        Some(loaded.config.direct.add),
                        Some(names.into_iter().collect()),
                    )
                } else {
                    (None, None)
                };

            let out = SceneListOutput {
                global_direct,
                global_scenes,
                project_direct_add,
                project_scenes,
            };

            let mut lines = Vec::new();
            lines.push(format!("Global Tier 0 direct ({}):", out.global_direct.len()));
            for d in &out.global_direct {
                lines.push(format!("  - {}", d.id));
            }
            lines.push(format!("Global Tier 1 scenes ({}):", out.global_scenes.len()));
            for sc in &out.global_scenes {
                lines.push(format!(
                    "  - {} ({:?}, {} skills, {}B)",
                    sc.id, sc.mode, sc.skill_count, sc.description_bytes
                ));
            }
            if let Some(ref ps) = out.project_scenes {
                lines.push(format!("Project scenes ({}): {}", ps.len(), ps.join(", ")));
            }
            CommandOutput::ok(&out, lines.join("\n"))
        }
        SceneCommand::Show { id, scope } => {
            let out = show_scene_impl(ctx, &id, scope)?;
            let mut lines = Vec::new();
            lines.push(format!(
                "Scene: {} ({}, artifact: {})",
                out.scene_id, out.scope, out.artifact_name
            ));
            if let Some(ref preview) = out.preview {
                lines.push(format!(
                    "Trigger: {:?} | {} chars / {}B | entry body: {} / {}B",
                    preview.trigger_mode,
                    preview.description_chars,
                    preview.description_bytes,
                    preview.entry_body_bytes,
                    preview.max_body_bytes
                ));
                lines.push(format!("Description: {}", preview.description));
                lines.push(format!(
                    "Members ({}: inline={}, stub={}, direct_ref={}):",
                    preview.members.len(),
                    preview.inline_count,
                    preview.stub_count,
                    preview.direct_ref_count
                ));
                for m in &preview.members {
                    let stub_tag = m
                        .stub_description
                        .as_deref()
                        .map(|s| format!(", desc=\"{s}\""))
                        .unwrap_or_default();
                    lines.push(format!(
                        "  - {} [mount={} -> resolved={}{}]",
                        m.skill_id,
                        m.requested_mount.as_str(),
                        m.resolved_mount.as_str(),
                        stub_tag
                    ));
                }
            } else if let Some(ref sc) = out.scene {
                lines.push(format!("Description: {}", sc.trigger.description.trim()));
                for m in &sc.skills {
                    lines.push(format!("  - {} [mount={}]", m.id, m.mount.as_str()));
                }
            }
            if let Some(ref err) = out.preview_error {
                lines.push(format!("Preview unavailable: {err}"));
            }
            let warnings = out
                .preview
                .as_ref()
                .map(|p| p.warnings.clone())
                .unwrap_or_default();
            Ok(CommandOutput::ok(&out, lines.join("\n"))?.with_warnings(warnings))
        }
        SceneCommand::Create {
            id,
            description,
            mode,
            not_for,
            scope,
        } => {
            let trigger = SceneTrigger {
                mode: mode.into(),
                description: description.trim().to_string(),
                not_for: not_for
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty()),
            };
            let (snap, warnings) = create_scene_impl(ctx, &id, trigger, scope)?;
            let payload = serde_json::json!({
                "scope": scope.as_str(),
                "scene_id": id,
                "snapshot_id": snap,
            });
            let next_cmd = match scope {
                SingleScopeArg::Global => format!("skillscene scene add-skill {id} <skill-id>"),
                SingleScopeArg::Project => {
                    format!("skillscene scene add-skill {id} <skill-id> --scope project")
                }
            };
            let out = CommandOutput::ok(
                &payload,
                format!("Created {} scene '{id}'.", scope.as_str()),
            )?
            .with_warnings(warnings)
            .with_next_actions([next_cmd]);
            Ok(apply_cli_auto_sync(ctx, scope.into(), out))
        }
        SceneCommand::Edit {
            id,
            description,
            mode,
            not_for,
            clear_not_for,
            scope,
        } => {
            let (snap, warnings) = edit_scene_impl(
                ctx,
                &id,
                description,
                mode.map(Into::into),
                not_for,
                clear_not_for,
                scope,
            )?;
            let payload = serde_json::json!({
                "scope": scope.as_str(),
                "scene_id": id,
                "snapshot_id": snap,
            });
            let out = CommandOutput::ok(
                &payload,
                format!("Updated {} scene '{id}'.", scope.as_str()),
            )?
            .with_warnings(warnings)
            .with_next_actions([format!("skillscene compile --scope {} --dry-run", scope.as_str())]);
            Ok(apply_cli_auto_sync(ctx, scope.into(), out))
        }
        SceneCommand::Delete {
            id,
            scope,
            with_skills,
        } => {
            let (res, warnings) = delete_scene_impl(ctx, &id, scope, with_skills)?;
            let extra = if res.deleted_skills.is_empty() {
                String::new()
            } else {
                format!(
                    "; also deleted {} exclusive skill(s): {}",
                    res.deleted_skills.len(),
                    res.deleted_skills.join(", ")
                )
            };
            let human = format!(
                "Deleted {} scene '{}'{} (snapshot: {}).",
                res.scope, res.scene_id, extra, res.snapshot_id
            );
            let sync_scope = if with_skills {
                CompileScope::All
            } else {
                scope.into()
            };
            let out = CommandOutput::ok(&res, human)?
                .with_warnings(warnings)
                .with_next_actions([format!("skillscene compile --scope {} --dry-run", res.scope)]);
            Ok(apply_cli_auto_sync(ctx, sync_scope, out))
        }
        SceneCommand::AddSkill {
            scene_id,
            skill_id,
            use_when,
            role,
            note,
            mount,
            scope,
        } => {
            let mount_mode: SceneMountMode = mount.into();
            let entry = SceneSkillEntry {
                id: skill_id.clone(),
                enabled: true,
                force_subdir: false,
                role,
                use_when,
                note,
                mount: mount_mode,
            };
            let (snap, warnings) = add_skill_to_scene_impl(ctx, &scene_id, entry, scope)?;
            let payload = serde_json::json!({
                "scope": scope.as_str(),
                "scene_id": scene_id,
                "skill_id": skill_id,
                "mount": mount_mode.as_str(),
                "snapshot_id": snap,
            });
            let out = CommandOutput::ok(
                &payload,
                format!(
                    "Added '{}' to {} scene '{}' (mount={}).",
                    skill_id,
                    scope.as_str(),
                    scene_id,
                    mount_mode.as_str()
                ),
            )?
            .with_warnings(warnings)
            .with_next_actions([format!("skillscene compile --scope {} --dry-run", scope.as_str())]);
            Ok(apply_cli_auto_sync(ctx, scope.into(), out))
        }
        SceneCommand::RemoveSkill {
            scene_id,
            skill_id,
            scope,
        } => {
            let (snap, warnings) = remove_skill_from_scene_impl(ctx, &scene_id, &skill_id, scope)?;
            let payload = serde_json::json!({
                "scope": scope.as_str(),
                "scene_id": scene_id,
                "skill_id": skill_id,
                "snapshot_id": snap,
            });
            let out = CommandOutput::ok(
                &payload,
                format!(
                    "Removed '{}' from {} scene '{}'.",
                    skill_id,
                    scope.as_str(),
                    scene_id
                ),
            )?
            .with_warnings(warnings)
            .with_next_actions([format!("skillscene compile --scope {} --dry-run", scope.as_str())]);
            Ok(apply_cli_auto_sync(ctx, scope.into(), out))
        }
        SceneCommand::SetNote {
            scene_id,
            skill_id,
            note,
            scope,
        } => {
            let out = {
                let _lock = acquire_write_lock(ctx)?;
                let db = open_db(ctx)?;
                validate_scene_id(&scene_id)?;
                validate_skill_id(&skill_id)?;

                match scope {
                    SingleScopeArg::Global => {
                        let mut cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
                        let sc = cfg.scenes.get(&scene_id).ok_or_else(|| {
                            AppError::not_found(format!("Global scene '{}' not found", scene_id))
                        })?;
                        if !sc.skills.iter().any(|m| m.id == skill_id) {
                            return Err(AppError::not_found(format!(
                                "Skill '{}' is not a member of global scene '{}'",
                                skill_id, scene_id
                            )));
                        }
                        let snap =
                            take_config_snapshot(ctx, &db, "pre-scene-set-note", "global", false)?;
                        let member = cfg
                            .scenes
                            .get_mut(&scene_id)
                            .expect("checked")
                            .skills
                            .iter_mut()
                            .find(|m| m.id == skill_id)
                            .expect("checked");
                        member.note = Some(note.clone());
                        let warnings = cfg.validate()?;
                        cfg.save(&ctx.paths.scenes_yaml())?;

                        let payload = serde_json::json!({
                            "scope": "global",
                            "scene_id": scene_id,
                            "skill_id": skill_id,
                            "note": note,
                            "snapshot_id": snap,
                        });
                        CommandOutput::ok(
                            &payload,
                            format!("Updated note on '{skill_id}' in global scene '{scene_id}'."),
                        )?
                        .with_warnings(warnings)
                    }
                    SingleScopeArg::Project => {
                        let (path, mut proj) = load_project_base(ctx)?;
                        let snap =
                            take_config_snapshot(ctx, &db, "pre-scene-set-note", "project", true)?;
                        let patch = proj.scenes.entry(scene_id.clone()).or_default();
                        if let Some(existing) = patch.add.iter_mut().find(|m| m.id == skill_id) {
                            existing.note = Some(note.clone());
                        } else {
                            patch.add.push(SceneSkillEntry {
                                id: skill_id.clone(),
                                enabled: true,
                                force_subdir: false,
                                role: None,
                                use_when: None,
                                note: Some(note.clone()),
                                mount: SceneMountMode::Auto,
                            });
                        }
                        let warnings = proj.validate()?;
                        proj.save(&path)?;

                        let payload = serde_json::json!({
                            "scope": "project",
                            "scene_id": scene_id,
                            "skill_id": skill_id,
                            "note": note,
                            "snapshot_id": snap,
                        });
                        CommandOutput::ok(
                            &payload,
                            format!("Updated note on '{skill_id}' in project scene '{scene_id}'."),
                        )?
                        .with_warnings(warnings)
                    }
                }
            };
            Ok(apply_cli_auto_sync(ctx, scope.into(), out))
        }
        SceneCommand::Promote {
            skill_id,
            to,
            scope,
            reason,
            scene,
            keep_scenes,
        } => {
            let res = promote_skill_impl(ctx, &skill_id, to, scope, reason, scene, keep_scenes)?;
            let warnings = res.warnings.clone();
            let human = format!(
                "Promoted '{}' to {} {} (removed from scenes: [{}]).",
                res.skill_id,
                res.scope,
                res.to,
                res.removed_from_scenes.join(", ")
            );
            let out = CommandOutput::ok(&res, human)?
                .with_warnings(warnings)
                .with_next_actions([format!("skillscene compile --scope {} --dry-run", res.scope)]);
            Ok(apply_cli_auto_sync(ctx, scope.into(), out))
        }
        SceneCommand::Demote {
            skill_id,
            to,
            scope,
            scene,
        } => {
            let res = demote_skill_impl(ctx, &skill_id, to, scope, scene)?;
            let warnings = res.warnings.clone();
            let human = format!(
                "Demoted '{}' to {} in {} scope (direct removed: {}, scenes: [{}]).",
                res.skill_id,
                res.to,
                res.scope,
                res.removed_from_direct,
                res.removed_from_scenes.join(", ")
            );
            let out = CommandOutput::ok(&res, human)?
                .with_warnings(warnings)
                .with_next_actions([format!("skillscene compile --scope {} --dry-run", res.scope)]);
            Ok(apply_cli_auto_sync(ctx, scope.into(), out))
        }
    }
}

// ============================================================================
// `project` subcommands
// ============================================================================

#[derive(Debug, Serialize)]
pub struct ProjectSyncReport {
    pub dry_run: bool,
    pub project: String,
    pub installed: Vec<String>,
    pub already_synced: Vec<String>,
    pub hash_mismatches: Vec<String>,
    pub missing_unresolved: Vec<String>,
}

pub fn handle_project(ctx: &CliContext, cmd: ProjectCommand) -> Result<CommandOutput> {
    match cmd {
        ProjectCommand::Init {
            name,
            targets,
            git_strategy,
            extends,
            agents_md,
            force,
        } => {
            let _lock = acquire_write_lock(ctx)?;
            let db = open_db(ctx)?;
            let cfg_path = ctx.project_root.join(".skillscene.yaml");
            if cfg_path.exists() && !force {
                return Err(AppError::target_conflict(
                    format!("Project config already exists at {}", cfg_path.display()),
                    "Pass `--force` to overwrite `.skillscene.yaml`.",
                ));
            }
            let global_cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
            let registry = ToolRegistry::with_custom(&global_cfg.custom_tools);
            let resolved_targets = if targets.is_empty() {
                global_cfg.defaults.targets.clone()
            } else {
                let parsed = parse_tool_targets(&targets)?;
                registry.validate_targets(&parsed)?;
                parsed
            };
            let project_name = name.unwrap_or_else(|| {
                ctx.project_root
                    .file_name()
                    .and_then(|n| n.to_str())
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or("project")
                    .to_string()
            });

            let mut clean_extends = Vec::new();
            for ext in extends {
                let trimmed = ext.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let normalized = if trimmed.starts_with("global:") {
                    trimmed.to_string()
                } else {
                    format!("global:{trimmed}")
                };
                validate_extends_entry(&normalized)?;
                if !clean_extends.contains(&normalized) {
                    clean_extends.push(normalized);
                }
            }

            let snap = if cfg_path.exists() {
                Some(take_config_snapshot(
                    ctx,
                    &db,
                    "pre-project-init",
                    "project",
                    true,
                )?)
            } else {
                None
            };

            let proj = ProjectConfig {
                version: SCHEMA_VERSION,
                project: project_name.clone(),
                extends: clean_extends,
                git_strategy: git_strategy.into(),
                targets: resolved_targets,
                agents_md: agents_md.into(),
                direct: ProjectDirectPatch::default(),
                scenes: BTreeMap::new(),
                subdir_mode: crate::schema::SubdirMode::Auto,
                subdirectories: Vec::new(),
            };
            let warnings = proj.validate()?;
            proj.save(&cfg_path)?;

            let payload = serde_json::json!({
                "project": project_name,
                "config_path": cfg_path,
                "git_strategy": proj.git_strategy,
                "targets": proj.targets,
                "snapshot_id": snap,
            });
            Ok(CommandOutput::ok(
                &payload,
                format!("Initialized {}", cfg_path.display()),
            )?
            .with_warnings(warnings)
            .with_next_actions(["skillscene compile --scope project --dry-run"]))
        }
        ProjectCommand::Sync { dry_run } => {
            let _lock = if !dry_run {
                Some(acquire_write_lock(ctx)?)
            } else {
                None
            };
            let mut db = open_db(ctx)?;
            let loaded = ProjectConfig::load_with_local(&ctx.project_root)?;
            let global_cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
            let lock_path = ctx.project_root.join("skillscene.lock");
            let lockfile = if lock_path.is_file() {
                Some(Lockfile::load(&lock_path)?)
            } else {
                None
            };

            let mut required_ids: BTreeSet<String> = BTreeSet::new();
            for d in &loaded.config.direct.add {
                if !d.id.starts_with("./") {
                    required_ids.insert(d.id.clone());
                }
            }
            for ext in &loaded.config.extends {
                if let Ok(sid) = validate_extends_entry(ext) {
                    if let Some(gsc) = global_cfg.scenes.get(&sid) {
                        for m in &gsc.skills {
                            required_ids.insert(m.id.clone());
                        }
                    }
                }
            }
            for patch in loaded.config.scenes.values() {
                for m in &patch.add {
                    required_ids.insert(m.id.clone());
                }
                for rem in &patch.remove {
                    required_ids.remove(rem);
                }
            }
            if let Some(ref lf) = lockfile {
                for id in lf.skills.keys() {
                    if !lf.skills[id].source.starts_with("project:") {
                        required_ids.insert(id.clone());
                    }
                }
            }

            let mut installed = Vec::new();
            let mut already_synced = Vec::new();
            let mut hash_mismatches = Vec::new();
            let mut missing_unresolved = Vec::new();
            let mut warnings = Vec::new();

            for skill_id in required_ids {
                let dir = ctx.paths.skill_dir(&skill_id);
                if dir.is_dir() {
                    if let Some(locked) = lockfile.as_ref().and_then(|lf| lf.skills.get(&skill_id)) {
                        let actual = hash_directory(&dir)?;
                        if actual != locked.content_sha256 {
                            hash_mismatches.push(skill_id.clone());
                            warnings.push(format!(
                                "Skill '{}' store hash ({}) differs from skillscene.lock ({})",
                                skill_id, actual, locked.content_sha256
                            ));
                            continue;
                        }
                    }
                    already_synced.push(skill_id);
                    continue;
                }

                if let Some(locked) = lockfile.as_ref().and_then(|lf| lf.skills.get(&skill_id)) {
                    let src_clean = locked
                        .source
                        .strip_prefix("local:")
                        .unwrap_or(&locked.source);
                    let can_install =
                        is_git_source(src_clean) || Path::new(src_clean).is_dir();
                    if can_install {
                        if dry_run {
                            installed.push(skill_id);
                        } else {
                            let res = add_skill(
                                &ctx.paths,
                                &mut db,
                                AddSkillOptions {
                                    source: src_clean.to_string(),
                                    skill_id: Some(skill_id.clone()),
                                    subpath: None,
                                    git_ref: locked.resolved_commit.clone(),
                                    overwrite: false,
                                    user_home: Some(ctx.user_home.clone()),
                                },
                            )?;
                            if res.record.content_sha256 != locked.content_sha256 {
                                hash_mismatches.push(skill_id.clone());
                                warnings.push(format!(
                                    "Installed '{}' from lockfile source, but SHA-256 differs from lockfile",
                                    skill_id
                                ));
                            } else {
                                installed.push(skill_id);
                            }
                        }
                        continue;
                    }
                }

                missing_unresolved.push(skill_id);
            }

            if !dry_run {
                let _ = sync_index(&ctx.paths, &db)?;
            }
            drop(db);
            drop(_lock);

            let should_sync = !dry_run && !installed.is_empty() && missing_unresolved.is_empty();
            let report = ProjectSyncReport {
                dry_run,
                project: loaded.config.project,
                installed,
                already_synced,
                hash_mismatches,
                missing_unresolved,
            };
            let human = format!(
                "Project '{}' sync (dry_run={}): synced={}, installed={}, mismatches={}, missing={}",
                report.project,
                report.dry_run,
                report.already_synced.len(),
                report.installed.len(),
                report.hash_mismatches.len(),
                report.missing_unresolved.len()
            );
            let next = if report.missing_unresolved.is_empty() {
                vec!["skillscene compile --scope project --dry-run".to_string()]
            } else {
                vec![format!(
                    "Install missing skills first: {}",
                    report.missing_unresolved.join(", ")
                )]
            };
            let out = CommandOutput::ok(&report, human)?
                .with_warnings(warnings)
                .with_next_actions(next);
            if should_sync {
                Ok(apply_cli_auto_sync(ctx, CompileScope::Project, out))
            } else {
                Ok(out)
            }
        }
        ProjectCommand::Diff => {
            let mut db = open_db(ctx)?;
            let report = compile(
                &ctx.paths,
                &mut db,
                &CompileOptions {
                    scope: CompileScope::Project,
                    project_root: Some(ctx.project_root.clone()),
                    user_home: ctx.user_home.clone(),
                    targets: None,
                    dry_run: true,
                    check: true,
                    force: false,
                    shared: true,
                    allow_downgrade: true,
                    write_lockfile: false,
                    takeover: false,
                },
            )?;
            let mut lines = Vec::new();
            lines.push(format!(
                "Project diff: {} (drift items: {})",
                if report.in_sync { "IN SYNC" } else { "DRIFT DETECTED" },
                report.drift.len()
            ));
            for d in &report.drift {
                lines.push(format!("  - [{}] {}: {}", d.kind, d.path, d.detail));
            }
            let warnings = report.warnings.clone();
            Ok(CommandOutput::ok(&report, lines.join("\n"))?.with_warnings(warnings))
        }
        ProjectCommand::SetStrategy { strategy } => {
            let (res, warnings) = set_project_strategy_impl(ctx, strategy.into(), None)?;
            let out = CommandOutput::ok(
                &res,
                format!("Updated project git_strategy to {:?}.", res.git_strategy),
            )?
            .with_warnings(warnings)
            .with_next_actions(["skillscene compile --scope project --dry-run"]);
            Ok(apply_cli_auto_sync(ctx, CompileScope::Project, out))
        }
        ProjectCommand::Subdir { command } => match command {
            ProjectSubdirCommand::List => {
                let info = discover_project_subdirs_impl(ctx)?;
                let mut lines = vec![format!(
                    "Subdirectory placement mode: {} ({} rule(s), {} detected subdir(s))",
                    info.subdir_mode,
                    info.rules.len(),
                    info.detected_subdirs.len()
                )];
                for r in &info.rules {
                    lines.push(format!(
                        "  - {} [{}] skills=[{}] scenes=[{}]",
                        r.path,
                        r.mode,
                        r.skills.join(","),
                        r.scenes.join(",")
                    ));
                }
                CommandOutput::ok(&info, lines.join("\n"))
            }
            ProjectSubdirCommand::SetMode { mode } => {
                let cur = discover_project_subdirs_impl(ctx)?;
                let (info, warnings) = set_project_subdirs_impl(ctx, mode.into(), cur.rules)?;
                let human = format!("Updated project subdir_mode to {}.", info.subdir_mode);
                let out = CommandOutput::ok(&info, human)?.with_warnings(warnings);
                Ok(apply_cli_auto_sync(ctx, CompileScope::Project, out))
            }
            ProjectSubdirCommand::Add {
                path,
                mode,
                skills,
                scenes,
            } => {
                let cur = discover_project_subdirs_impl(ctx)?;
                let norm = validate_subdir_path(&path)?;
                let mut rules = cur.rules;
                let rule = SubdirPlacementRule {
                    path: norm.clone(),
                    mode: mode.into(),
                    skills,
                    scenes,
                };
                if let Some(existing) = rules.iter_mut().find(|r| r.path == norm) {
                    *existing = rule;
                } else {
                    rules.push(rule);
                }
                let (info, warnings) = set_project_subdirs_impl(ctx, cur.subdir_mode, rules)?;
                let human = format!("Saved subdirectory placement rule for '{norm}'.");
                let out = CommandOutput::ok(&info, human)?.with_warnings(warnings);
                Ok(apply_cli_auto_sync(ctx, CompileScope::Project, out))
            }
            ProjectSubdirCommand::Remove { path } => {
                let cur = discover_project_subdirs_impl(ctx)?;
                let norm = validate_subdir_path(&path)?;
                let rules: Vec<_> = cur.rules.into_iter().filter(|r| r.path != norm).collect();
                let (info, warnings) = set_project_subdirs_impl(ctx, cur.subdir_mode, rules)?;
                let human = format!("Removed subdirectory placement rule for '{norm}'.");
                let out = CommandOutput::ok(&info, human)?.with_warnings(warnings);
                Ok(apply_cli_auto_sync(ctx, CompileScope::Project, out))
            }
        },
    }
}

// ============================================================================
// `compile` & `clean`
// ============================================================================

fn format_compile_human(report: &CompileReport) -> String {
    let mut lines = Vec::new();
    let mode_label = if report.check {
        if report.in_sync {
            "CHECK OK"
        } else {
            "CHECK DRIFT"
        }
    } else if report.dry_run {
        "DRY-RUN"
    } else {
        "COMPILED"
    };
    lines.push(format!(
        "SkillScene compile [{}] scope={} actions={} removed={} takeover_removed={} drift={}",
        mode_label,
        report.scope.as_str(),
        report.actions.len(),
        report.removed.len(),
        report.takeover_removed.len(),
        report.drift.len()
    ));
    if let Some(ref snap) = report.snapshot_id {
        lines.push(format!("  snapshot: {snap}"));
    }
    for a in &report.actions {
        lines.push(format!(
            "  - [{}] {} ({}, {}) -> {}",
            a.action,
            a.artifact_name,
            a.tier,
            a.sync_mode.as_str(),
            a.target_path.display()
        ));
    }
    for r in &report.removed {
        lines.push(format!(
            "  - [{}] {} -> {}",
            r.action,
            r.artifact_name,
            r.target_path.display()
        ));
    }
    if !report.takeover_removed.is_empty() {
        let verb = if report.dry_run {
            "takeover-plan"
        } else {
            "takeover-removed"
        };
        lines.push(format!(
            "  Takeover cleanup ({} item(s)):",
            report.takeover_removed.len()
        ));
        for t in &report.takeover_removed {
            let mut detail = format!(
                "  - [{}] {} ({}, {}) -> {}",
                verb,
                t.entry_name,
                t.kind,
                t.source_dir_role,
                t.path.display()
            );
            if let Some(ref target) = t.symlink_target {
                detail.push_str(&format!(" (symlink -> {target})"));
                if target.contains(".skills-manager") {
                    detail.push_str(" [legacy skills-manager link — disable old manager]");
                }
            }
            if let Some(ref backup) = t.backup_path {
                detail.push_str(&format!(" [backup: {backup}]"));
            }
            lines.push(detail);
        }
    }
    for d in &report.drift {
        lines.push(format!("  ! [{}] {}: {}", d.kind, d.path, d.detail));
    }
    if !report.kept_copies.is_empty() {
        lines.push(format!(
            "  kept-copies backups: {}",
            report.kept_copies.len()
        ));
    }
    lines.join("\n")
}

pub fn handle_compile(ctx: &CliContext, args: CompileArgs) -> Result<CommandOutput> {
    // Note: `compiler::compile` acquires ProcessLock internally when mutating (`!dry_run && !check`).
    let mut db = open_db(ctx)?;
    let scope: CompileScope = args.scope.into();
    let target_filter = if args.targets.is_empty() {
        None
    } else {
        Some(parse_tool_targets(&args.targets)?)
    };
    let project_root = if scope.includes_project()
        && (scope == CompileScope::Project || ctx.project_root.join(".skillscene.yaml").is_file())
    {
        Some(ctx.project_root.clone())
    } else {
        None
    };

    let report = compile(
        &ctx.paths,
        &mut db,
        &CompileOptions {
            scope,
            project_root,
            user_home: ctx.user_home.clone(),
            targets: target_filter,
            dry_run: args.dry_run,
            check: args.check,
            force: args.force,
            shared: args.shared,
            allow_downgrade: args.allow_downgrade,
            write_lockfile: args.write_lockfile,
            takeover: args.takeover,
        },
    )?;

    let human = format_compile_human(&report);
    let warnings = report.warnings.clone();
    let next_actions = report.next_actions.clone();
    let mut out = CommandOutput::ok(&report, human)?
        .with_warnings(warnings)
        .with_next_actions(next_actions);

    if report.check && !report.in_sync {
        let err_detail = ErrorDetail::new(
            ErrorCode::E_TARGET_CONFLICT,
            format!(
                "Compile drift check failed with {} drift item(s)",
                report.drift.len()
            ),
        )
        .with_hint("Run `skillscene compile --dry-run` and `skillscene compile` to reconcile.");
        out = out.with_failure(ErrorCode::E_TARGET_CONFLICT.exit_code(), vec![err_detail]);
    }

    Ok(out)
}

pub fn handle_clean(ctx: &CliContext, args: CleanArgs) -> Result<CommandOutput> {
    // Note: `compiler::clean` acquires ProcessLock internally when `!dry_run`.
    let mut db = open_db(ctx)?;
    let scope: CompileScope = args.scope.into();
    let target_filter = if args.targets.is_empty() {
        None
    } else {
        Some(parse_tool_targets(&args.targets)?)
    };
    let project_root = if scope.includes_project() {
        Some(ctx.project_root.clone())
    } else {
        None
    };

    let report = clean(
        &ctx.paths,
        &mut db,
        &CleanOptions {
            scope,
            project_root,
            user_home: ctx.user_home.clone(),
            targets: target_filter,
            dry_run: args.dry_run,
            force: args.force,
            shared: args.shared,
        },
    )?;

    let mut lines = Vec::new();
    lines.push(format!(
        "SkillScene clean [{}] removed={} retained_shared={}",
        if report.dry_run { "DRY-RUN" } else { "CLEANED" },
        report.removed.len(),
        report.retained_shared.len()
    ));
    for r in &report.removed {
        lines.push(format!("  - [remove] {}", r.target_path.display()));
    }
    for s in &report.retained_shared {
        lines.push(format!("  - [retained_shared] {}", s.target_path.display()));
    }

    let warnings = report.warnings.clone();
    Ok(CommandOutput::ok(&report, lines.join("\n"))?.with_warnings(warnings))
}

// ============================================================================
// Tier 2 Runtime: `find` & `load`
// ============================================================================

pub fn handle_find(ctx: &CliContext, args: FindArgs) -> Result<CommandOutput> {
    let db = open_db(ctx)?;
    let global_cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
    let hits = find(
        &db,
        Some(&global_cfg),
        &args.query,
        args.scene.as_deref(),
        args.limit,
    )?;

    let mut lines = Vec::new();
    lines.push(format!("Found {} skill(s) for '{}':", hits.len(), args.query));
    for h in &hits {
        let scenes_tag = if h.scenes.is_empty() {
            String::new()
        } else {
            format!(" scenes=[{}]", h.scenes.join(","))
        };
        lines.push(format!(
            "  - {} ({}, score={:.2}{}) — {}",
            h.id, h.match_source, h.score, scenes_tag, h.summary
        ));
    }

    CommandOutput::ok(&hits, lines.join("\n"))
}

pub fn handle_load(ctx: &CliContext, args: LoadArgs) -> Result<CommandOutput> {
    let db = open_db(ctx)?;
    let proj_opt = if ctx.project_root.join(".skillscene.yaml").is_file() {
        Some(ctx.project_root.as_path())
    } else {
        None
    };
    let result = load(
        &ctx.paths,
        &db,
        &args.skill_id,
        args.resource.as_deref(),
        proj_opt,
    )?;

    let human = match &result {
        LoadSkillResult::Skill(skill) => skill.instructions.clone(),
        LoadSkillResult::Resource(res) => res.content.clone(),
    };

    CommandOutput::ok(&result, human)
}

// ============================================================================
// `snapshots` & `undo`
// ============================================================================

pub fn handle_snapshots(ctx: &CliContext, args: SnapshotsArgs) -> Result<CommandOutput> {
    let db = open_db(ctx)?;
    let list = list_snapshots(&db, Some(args.limit))?;
    let mut lines = Vec::new();
    lines.push(format!("Snapshots ({}):", list.len()));
    for s in &list {
        lines.push(format!(
            "  - {} | {} | scope={} | reason={} | deps={} | kept={}",
            s.id, s.created_at, s.scope, s.reason, s.deployment_count, s.kept_copy_count
        ));
    }
    CommandOutput::ok(&list, lines.join("\n"))
}

pub fn handle_undo(ctx: &CliContext, args: UndoArgs) -> Result<CommandOutput> {
    let (report, warnings) = run_undo_impl(
        ctx,
        args.snap_id.as_deref(),
        args.dry_run,
        args.force,
        args.shared,
        args.allow_downgrade,
    )?;

    let human = if report.dry_run {
        format!(
            "Undo [DRY-RUN] would restore snapshot '{}' (reason: {}, scope: {}) across {} config file(s) and recompile.",
            report.snapshot_id,
            report.reason,
            report.scope,
            report.restored_files.len()
        )
    } else {
        format!(
            "Restored snapshot '{}' (reason: {}) and deterministically recompiled scope '{}'.",
            report.snapshot_id, report.reason, report.scope
        )
    };
    Ok(CommandOutput::ok(&report, human)?.with_warnings(warnings))
}

// ============================================================================
// `bridge` subcommands
// ============================================================================

#[derive(Debug, Serialize)]
pub struct BridgeStatusOutput {
    pub bridge_path: PathBuf,
    pub version_file: PathBuf,
    pub current_version: String,
    pub bridge: BridgeStatus,
    pub meta_skill_installed: bool,
    pub meta_skill_in_global_direct: bool,
}

#[derive(Debug, Serialize)]
pub struct BridgeInstallOutput {
    pub bridge_path: PathBuf,
    pub version: String,
    pub meta_skill_installed: bool,
    pub meta_skill_promoted: bool,
}

/// Migrates legacy `manage-skillscene` references & store entry cleanly to `skillscene`.
/// Returns `true` if any legacy reference or store entry was cleaned up.
fn migrate_legacy_meta_skill(
    ctx: &CliContext,
    db: &StateDb,
    cfg: &mut GlobalConfig,
) -> bool {
    let mut changed = false;

    let had_legacy_direct = cfg.direct.iter().any(|d| d.id == LEGACY_META_SKILL_ID);
    if had_legacy_direct {
        cfg.direct.retain(|d| d.id != LEGACY_META_SKILL_ID);
        if !cfg.direct.iter().any(|d| d.id == META_SKILL_ID) {
            cfg.direct.push(DirectSkillEntry {
                id: META_SKILL_ID.to_string(),
                reason: Some("control-plane".to_string()),
            });
        }
        changed = true;
    }

    for sc in cfg.scenes.values_mut() {
        let had_legacy = sc.skills.iter().any(|m| m.id == LEGACY_META_SKILL_ID);
        if had_legacy {
            let already_has_new = sc.skills.iter().any(|m| m.id == META_SKILL_ID);
            if already_has_new {
                sc.skills.retain(|m| m.id != LEGACY_META_SKILL_ID);
            } else {
                for m in &mut sc.skills {
                    if m.id == LEGACY_META_SKILL_ID {
                        m.id = META_SKILL_ID.to_string();
                    }
                }
            }
            changed = true;
        }
    }

    if db.get_skill(LEGACY_META_SKILL_ID).ok().flatten().is_some() {
        let _ = db.delete_skill(LEGACY_META_SKILL_ID);
        changed = true;
    }
    let legacy_dir = ctx.paths.skill_dir(LEGACY_META_SKILL_ID);
    if legacy_dir.exists() {
        let _ = fs::remove_dir_all(&legacy_dir);
        changed = true;
    }

    changed
}

fn install_bundled_meta_skill(
    ctx: &CliContext,
    db: &mut StateDb,
    explicit_path: Option<&Path>,
    lang: Option<&str>,
    overwrite: bool,
) -> Result<&'static str> {
    if let Some(p) = explicit_path {
        add_skill(
            &ctx.paths,
            db,
            AddSkillOptions {
                source: p.to_string_lossy().into_owned(),
                skill_id: Some(META_SKILL_ID.to_string()),
                subpath: None,
                git_ref: None,
                overwrite,
                user_home: Some(ctx.user_home.clone()),
            },
        )?;
        let chosen = lang.map(normalize_meta_skill_lang).unwrap_or("en");
        return Ok(chosen);
    }

    let chosen_lang = lang
        .map(normalize_meta_skill_lang)
        .unwrap_or_else(|| {
            db.get_app_setting("meta_skill_lang")
                .ok()
                .flatten()
                .map(|s| normalize_meta_skill_lang(&s))
                .unwrap_or_else(detect_system_meta_lang)
        });
    let (norm_lang, content) = bundled_meta_skill_for_lang(chosen_lang);
    install_bundled_skill(&ctx.paths, db, META_SKILL_ID, content, norm_lang, overwrite)?;
    let _ = db.set_app_setting("meta_skill_lang", norm_lang);
    Ok(norm_lang)
}

#[derive(Debug, Serialize)]
pub struct InitOutput {
    pub bridge_path: PathBuf,
    pub version: String,
    pub fresh_config: bool,
    pub detected_tools: Vec<String>,
    pub targets: Vec<String>,
    pub skill_id: String,
    pub skill_lang: Option<String>,
    pub skill_installed: bool,
    pub migrated_legacy_skill: bool,
    pub synced: bool,
    pub deployed_paths: Vec<String>,
}

/// One-step `skillscene init`: installs CLI binary to `~/.skillscene/bin/skillscene`,
/// auto-detects installed AI tools on fresh setup, installs & promotes the bundled `skillscene` skill
/// (migrating any legacy `manage-skillscene`), and immediately syncs it into active AI tool directories.
pub fn handle_init(ctx: &CliContext, args: InitArgs) -> Result<CommandOutput> {
    let mut warnings = Vec::new();
    let scenes_yaml_path = ctx.paths.scenes_yaml();
    let fresh_config = !scenes_yaml_path.is_file();

    let (
        bridge_path,
        detected_tools,
        targets,
        skill_lang,
        skill_installed,
        migrated_legacy_skill,
    ) = {
        let _lock = acquire_write_lock(ctx)?;
        let mut db = open_db(ctx)?;
        let current_exe = std::env::current_exe()?;
        let bridge_path = ctx
            .paths
            .install_bridge(&current_exe, env!("CARGO_PKG_VERSION"))?;

        let mut cfg = GlobalConfig::load_or_default(&scenes_yaml_path)?;
        let registry = ToolRegistry::with_custom(&cfg.custom_tools);
        let detected_infos = registry.list_with_detection(&ctx.user_home, None, true);
        let detected_keys: Vec<String> = detected_infos.iter().map(|t| t.key.clone()).collect();

        let mut cfg_dirty = fresh_config;
        if !args.targets.is_empty() {
            let parsed = parse_tool_targets(&args.targets)?;
            registry.validate_targets(&parsed)?;
            cfg.defaults.targets = parsed;
            cfg_dirty = true;
        } else if fresh_config && !detected_keys.is_empty() {
            // Auto-select top detected tools (registry is ordered by popularity) without
            // accidentally flooding dozens of stale directories on machines with many prior installs.
            let detected_targets: Vec<ToolTarget> = detected_keys
                .iter()
                .take(6)
                .filter_map(|k| ToolTarget::parse(k).ok())
                .collect();
            if !detected_targets.is_empty() {
                cfg.defaults.targets = detected_targets;
                cfg_dirty = true;
            }
        }

        let mut skill_lang: Option<String> = None;
        let mut skill_installed = false;
        let mut migrated = false;

        if !args.no_skill {
            let explicit_lang = args.lang.as_deref();
            let chosen = if explicit_lang.is_some() {
                explicit_lang
            } else if fresh_config {
                Some(detect_system_meta_lang())
            } else {
                None
            };
            let norm_lang = install_bundled_meta_skill(ctx, &mut db, None, chosen, true)?;
            skill_lang = Some(norm_lang.to_string());
            skill_installed = true;

            if fresh_config {
                let _ = db.set_app_setting("ui_lang", norm_lang);
            }

            migrated = migrate_legacy_meta_skill(ctx, &db, &mut cfg);
            if !cfg.direct.iter().any(|d| d.id == META_SKILL_ID) {
                cfg.direct.push(DirectSkillEntry {
                    id: META_SKILL_ID.to_string(),
                    reason: Some("control-plane".to_string()),
                });
                cfg_dirty = true;
            } else if migrated {
                cfg_dirty = true;
            }
        }

        if cfg_dirty {
            cfg.save(&scenes_yaml_path)?;
        }

        let target_keys: Vec<String> = cfg
            .defaults
            .targets
            .iter()
            .map(|t| t.as_str().to_string())
            .collect();

        (
            bridge_path,
            detected_keys,
            target_keys,
            skill_lang,
            skill_installed,
            migrated,
        )
    };

    let mut synced = false;
    let mut deployed_paths = Vec::new();
    if !ctx.no_sync && !args.no_skill {
        match seamless_sync_impl(ctx) {
            Ok(report) => {
                synced = true;
                for act in &report.actions {
                    if act.artifact_name == META_SKILL_ID
                        && act.action != "remove"
                        && act.action != "retained_shared"
                    {
                        let p = act.target_path.to_string_lossy().into_owned();
                        if !deployed_paths.contains(&p) {
                            deployed_paths.push(p);
                        }
                    }
                }
            }
            Err(err) => {
                warnings.push(format!(
                    "Initialized CLI and skill, but automatic sync skipped: {}",
                    err
                ));
            }
        }
    }

    let out = InitOutput {
        bridge_path: bridge_path.clone(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        fresh_config,
        detected_tools: detected_tools.clone(),
        targets: targets.clone(),
        skill_id: META_SKILL_ID.to_string(),
        skill_lang: skill_lang.clone(),
        skill_installed,
        migrated_legacy_skill,
        synced,
        deployed_paths: deployed_paths.clone(),
    };

    let mut lines = vec![
        format!("SkillScene v{} initialized!", out.version),
        format!("  Binary:  {}", out.bridge_path.display()),
        format!(
            "  Targets: {} ({} detected)",
            if out.targets.is_empty() {
                "(none)".to_string()
            } else {
                out.targets.join(", ")
            },
            out.detected_tools.len()
        ),
    ];
    if out.skill_installed {
        let lang_str = out.skill_lang.as_deref().unwrap_or("en");
        if out.synced {
            lines.push(format!(
                "  Skill:   {} ({}) deployed to {} path(s)",
                META_SKILL_ID,
                lang_str,
                out.deployed_paths.len()
            ));
            for p in &out.deployed_paths {
                lines.push(format!("    - {p}"));
            }
        } else {
            lines.push(format!(
                "  Skill:   {} ({}) staged in central store (sync skipped)",
                META_SKILL_ID, lang_str
            ));
        }
    }
    if out.migrated_legacy_skill {
        lines.push(format!(
            "  Migrated legacy '{}' -> '{}'",
            LEGACY_META_SKILL_ID, META_SKILL_ID
        ));
    }

    let next_actions = if out.synced || args.no_skill {
        vec!["skillscene ui".to_string()]
    } else {
        vec!["skillscene compile --scope global --shared".to_string()]
    };

    Ok(CommandOutput::ok(&out, lines.join("\n"))?
        .with_warnings(warnings)
        .with_next_actions(next_actions))
}

pub fn handle_bridge(ctx: &CliContext, cmd: BridgeCommand) -> Result<CommandOutput> {
    match cmd {
        BridgeCommand::Status => {
            let db = open_db(ctx)?;
            let bridge = ctx.paths.check_bridge_status(env!("CARGO_PKG_VERSION"))?;
            let meta_skill_installed = db.get_skill(META_SKILL_ID)?.is_some()
                || db.get_skill(LEGACY_META_SKILL_ID)?.is_some();
            let global_cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
            let meta_skill_in_global_direct = global_cfg
                .direct
                .iter()
                .any(|d| d.id == META_SKILL_ID || d.id == LEGACY_META_SKILL_ID);

            let out = BridgeStatusOutput {
                bridge_path: ctx.paths.bridge_binary(),
                version_file: ctx.paths.bridge_version_file(),
                current_version: env!("CARGO_PKG_VERSION").to_string(),
                bridge,
                meta_skill_installed,
                meta_skill_in_global_direct,
            };
            let human = format!(
                "CLI bridge: {:?} ({}) | skillscene skill installed: {}, global Tier 0: {}",
                out.bridge,
                out.bridge_path.display(),
                out.meta_skill_installed,
                out.meta_skill_in_global_direct
            );
            CommandOutput::ok(&out, human)
        }
        BridgeCommand::Install {
            with_meta_skill,
            promote_meta_skill,
            meta_skill_path,
            overwrite,
            lang,
        } => {
            let _lock = acquire_write_lock(ctx)?;
            let mut db = open_db(ctx)?;
            let current_exe = std::env::current_exe()?;
            let bridge_path = ctx
                .paths
                .install_bridge(&current_exe, env!("CARGO_PKG_VERSION"))?;

            let install_meta = with_meta_skill || promote_meta_skill || meta_skill_path.is_some();
            let mut meta_installed = false;
            let mut meta_promoted = false;

            if install_meta {
                let should_overwrite =
                    overwrite || ctx.paths.skill_dir(META_SKILL_ID).exists();
                let _ = install_bundled_meta_skill(
                    ctx,
                    &mut db,
                    meta_skill_path.as_deref(),
                    lang.as_deref(),
                    should_overwrite,
                )?;
                meta_installed = true;
            }

            if promote_meta_skill || install_meta {
                let mut cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
                let migrated = migrate_legacy_meta_skill(ctx, &db, &mut cfg);
                let mut dirty = migrated;
                if promote_meta_skill {
                    if !cfg.direct.iter().any(|d| d.id == META_SKILL_ID) {
                        cfg.direct.push(DirectSkillEntry {
                            id: META_SKILL_ID.to_string(),
                            reason: Some("control-plane".to_string()),
                        });
                        dirty = true;
                    }
                    meta_promoted = true;
                }
                if dirty {
                    cfg.save(&ctx.paths.scenes_yaml())?;
                }
            }

            let out_data = BridgeInstallOutput {
                bridge_path: bridge_path.clone(),
                version: env!("CARGO_PKG_VERSION").to_string(),
                meta_skill_installed: meta_installed,
                meta_skill_promoted: meta_promoted,
            };
            drop(db);
            drop(_lock);

            let mut next_actions = Vec::new();
            if meta_promoted {
                next_actions.push("skillscene compile --scope global --dry-run".to_string());
            } else if meta_installed {
                next_actions.push(format!(
                    "skillscene scene promote {} --to tier0 --scope global",
                    META_SKILL_ID
                ));
            }

            let human = format!(
                "Installed CLI bridge v{} to {} (meta-skill installed: {}, promoted: {})",
                out_data.version,
                out_data.bridge_path.display(),
                out_data.meta_skill_installed,
                out_data.meta_skill_promoted
            );
            let out = CommandOutput::ok(&out_data, human)?.with_next_actions(next_actions);
            if meta_installed || meta_promoted {
                Ok(apply_cli_auto_sync(ctx, CompileScope::Global, out))
            } else {
                Ok(out)
            }
        }
        BridgeCommand::SetLang { lang } => {
            let should_sync = cli_auto_sync_enabled(ctx);
            let (norm_lang, synced, sync_error) = set_meta_skill_lang_impl(ctx, &lang, should_sync)?;
            let mut payload = serde_json::json!({
                "lang": norm_lang,
                "synced": synced,
            });
            if let Some(ref err) = sync_error {
                payload["sync_error"] = serde_json::Value::String(err.clone());
            }
            let mut human = format!(
                "Switched {} management skill language to '{}'.",
                META_SKILL_ID, norm_lang
            );
            if synced {
                human.push_str("\nAuto-synced to enabled AI tools.");
            }
            let mut warnings = Vec::new();
            let mut next_actions = Vec::new();
            if let Some(ref err) = sync_error {
                warnings.push(format!("Auto-sync failed: {err}"));
                next_actions.push("skillscene compile --scope global".to_string());
            } else if !synced {
                next_actions.push("skillscene compile --scope global".to_string());
            }
            Ok(CommandOutput::ok(&payload, human)?
                .with_warnings(warnings)
                .with_next_actions(next_actions))
        }
    }
}

// ============================================================================
// `tools` subcommands (57 built-in + custom tools, auto-detection, targets)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolsListOutput {
    pub total: usize,
    pub builtin_total: usize,
    pub custom_total: usize,
    pub detected_count: usize,
    pub global_targets: Vec<ToolTarget>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_targets: Option<Vec<ToolTarget>>,
    pub tools: Vec<DetectedToolInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AddCustomToolOutput {
    pub key: String,
    pub tool: CustomToolConfig,
    pub snapshot_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoveCustomToolOutput {
    pub removed: String,
    pub removed_from_global_targets: bool,
    pub snapshot_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SetTargetsOutput {
    pub scope: String,
    pub previous_targets: Vec<ToolTarget>,
    pub targets: Vec<ToolTarget>,
    pub snapshot_id: String,
}

/// Lists built-in and custom AI tools with local detection metadata (shared by CLI & Web UI).
pub fn list_tools_impl(
    ctx: &CliContext,
    category: Option<ToolCategory>,
    detected_only: bool,
) -> Result<ToolsListOutput> {
    let global_cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
    let project_targets = if ctx.project_root.join(".skillscene.yaml").is_file() {
        ProjectConfig::load_with_local(&ctx.project_root)
            .ok()
            .map(|loaded| loaded.config.targets)
    } else {
        None
    };

    let registry = ToolRegistry::with_custom(&global_cfg.custom_tools);
    let all_with_detection = registry.list_with_detection(&ctx.user_home, None, false);
    let detected_count = all_with_detection.iter().filter(|t| t.detected).count();
    let tools = registry.list_with_detection(&ctx.user_home, category, detected_only);

    Ok(ToolsListOutput {
        total: tools.len(),
        builtin_total: ToolRegistry::builtin_count(),
        custom_total: global_cfg.custom_tools.len(),
        detected_count,
        global_targets: global_cfg.defaults.targets,
        project_targets,
        tools,
    })
}

/// Registers (or updates) a user-defined custom AI tool in `scenes.yaml` with pre-change snapshot.
pub fn add_custom_tool_impl(
    ctx: &CliContext,
    raw_key: &str,
    cfg: CustomToolConfig,
) -> Result<AddCustomToolOutput> {
    let _lock = acquire_write_lock(ctx)?;
    let db = open_db(ctx)?;

    let target = ToolTarget::parse(raw_key)?;
    let key = target.as_str().to_string();
    if ToolRegistry::is_builtin_key(&key) {
        return Err(AppError::with_hint(
            ErrorCode::E_INVALID_CONFIG,
            format!(
                "Cannot register custom tool '{}': key collides with a built-in AI tool",
                key
            ),
            "Choose a distinct custom key (e.g. `my-agent`).",
        ));
    }
    validate_custom_tool(&key, &cfg)?;

    let mut global_cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
    let snapshot_id = take_config_snapshot(ctx, &db, "pre-tools-add-custom", "global", false)?;
    global_cfg.custom_tools.insert(key.clone(), cfg.clone());
    global_cfg.save(&ctx.paths.scenes_yaml())?;

    Ok(AddCustomToolOutput {
        key,
        tool: cfg,
        snapshot_id,
    })
}

/// Removes a user-defined custom AI tool from `scenes.yaml` with pre-change snapshot.
pub fn remove_custom_tool_impl(
    ctx: &CliContext,
    raw_key: &str,
) -> Result<(RemoveCustomToolOutput, Vec<String>)> {
    let _lock = acquire_write_lock(ctx)?;
    let db = open_db(ctx)?;

    let target = ToolTarget::parse(raw_key)?;
    let key = target.as_str().to_string();
    let mut global_cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
    if !global_cfg.custom_tools.contains_key(&key) {
        return Err(AppError::not_found(format!(
            "Custom tool '{}' is not registered in {}",
            key,
            ctx.paths.scenes_yaml().display()
        )));
    }

    let was_in_targets = global_cfg.defaults.targets.contains(&target);
    if was_in_targets && global_cfg.defaults.targets.len() == 1 {
        return Err(AppError::with_hint(
            ErrorCode::E_INVALID_CONFIG,
            format!(
                "Cannot remove custom tool '{}' because it is the only active target in defaults.targets",
                key
            ),
            "Run `skillscene tools set-targets <other-tool>` first before removing this custom tool.",
        ));
    }

    let snapshot_id = take_config_snapshot(ctx, &db, "pre-tools-remove-custom", "global", false)?;
    global_cfg.custom_tools.remove(&key);
    if was_in_targets {
        global_cfg.defaults.targets.retain(|t| t != &target);
    }
    global_cfg.save(&ctx.paths.scenes_yaml())?;

    let mut warnings = Vec::new();
    let proj_yaml = ctx.project_root.join(".skillscene.yaml");
    if proj_yaml.is_file() {
        if let Ok(proj_cfg) = ProjectConfig::load(&proj_yaml) {
            if proj_cfg.targets.contains(&target) {
                warnings.push(format!(
                    "Project '{}' still lists '{}' in .skillscene.yaml targets; update it with `skillscene tools set-targets ... --scope project`.",
                    proj_cfg.project, key
                ));
            }
        }
    }

    Ok((
        RemoveCustomToolOutput {
            removed: key,
            removed_from_global_targets: was_in_targets,
            snapshot_id,
        },
        warnings,
    ))
}

/// Updates active target tools in global `scenes.yaml` or project `.skillscene.yaml`.
pub fn set_targets_impl(
    ctx: &CliContext,
    targets: &[ToolTarget],
    scope: SingleScopeArg,
) -> Result<SetTargetsOutput> {
    if targets.is_empty() {
        return Err(AppError::invalid_config(
            "At least one target tool must be specified",
        ));
    }

    let _lock = acquire_write_lock(ctx)?;
    let db = open_db(ctx)?;

    let mut global_cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
    let registry = ToolRegistry::with_custom(&global_cfg.custom_tools);

    let mut deduped = Vec::new();
    for t in targets {
        registry.require(t)?;
        if !deduped.contains(t) {
            deduped.push(t.clone());
        }
    }

    match scope {
        SingleScopeArg::Global => {
            let previous_targets = global_cfg.defaults.targets.clone();
            let snapshot_id = take_config_snapshot(
                ctx,
                &db,
                "pre-tools-set-targets:global",
                "global",
                false,
            )?;
            global_cfg.defaults.targets = deduped.clone();
            global_cfg.save(&ctx.paths.scenes_yaml())?;
            Ok(SetTargetsOutput {
                scope: "global".to_string(),
                previous_targets,
                targets: deduped,
                snapshot_id,
            })
        }
        SingleScopeArg::Project => {
            let proj_path = ctx.project_root.join(".skillscene.yaml");
            let mut proj_cfg = ProjectConfig::load(&proj_path)?;
            let previous_targets = proj_cfg.targets.clone();
            let snapshot_id = take_config_snapshot(
                ctx,
                &db,
                "pre-tools-set-targets:project",
                "project",
                true,
            )?;
            proj_cfg.targets = deduped.clone();
            proj_cfg.save(&proj_path)?;
            Ok(SetTargetsOutput {
                scope: "project".to_string(),
                previous_targets,
                targets: deduped,
                snapshot_id,
            })
        }
    }
}

pub fn handle_tools(ctx: &CliContext, cmd: ToolsCommand) -> Result<CommandOutput> {
    match cmd {
        ToolsCommand::List { detected, category } => {
            let out = list_tools_impl(ctx, category.map(Into::into), detected)?;
            let active_global: BTreeSet<&str> =
                out.global_targets.iter().map(ToolTarget::as_str).collect();
            let mut lines = vec![format!(
                "AI tools: {} shown ({} built-in, {} custom, {} detected on this machine)",
                out.total, out.builtin_total, out.custom_total, out.detected_count
            )];
            for item in &out.tools {
                let mut flags = Vec::new();
                if item.detected {
                    flags.push("detected");
                }
                if active_global.contains(item.key.as_str()) {
                    flags.push("active");
                }
                if !item.supports_symlink {
                    flags.push("copy-only");
                }
                if item.is_custom {
                    flags.push("custom");
                }
                let tag = if flags.is_empty() {
                    String::new()
                } else {
                    format!(" [{}]", flags.join(", "))
                };
                lines.push(format!(
                    "  - {:20} {:18} ({:9}) global={}{}",
                    item.key,
                    item.display_name,
                    item.category.as_str(),
                    item.global_skills_dir,
                    tag
                ));
            }
            CommandOutput::ok(&out, lines.join("\n"))
        }
        ToolsCommand::Detect => {
            let out = list_tools_impl(ctx, None, true)?;
            let mut lines = vec![format!(
                "Detected {} AI tool(s) under {} ({} built-in + {} custom registered):",
                out.total,
                ctx.user_home.display(),
                out.builtin_total,
                out.custom_total
            )];
            for item in &out.tools {
                let det = item
                    .detected_path
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default();
                lines.push(format!(
                    "  - {:20} {:18} ({}) via {} -> {}",
                    item.key,
                    item.display_name,
                    item.category.as_str(),
                    det,
                    item.resolved_global_skills_dir.display()
                ));
            }
            let mut next_actions = Vec::new();
            if !out.tools.is_empty() {
                let keys: Vec<&str> = out.tools.iter().map(|t| t.key.as_str()).collect();
                next_actions.push(format!("skillscene tools set-targets {}", keys.join(" ")));
            }
            Ok(CommandOutput::ok(&out, lines.join("\n"))?.with_next_actions(next_actions))
        }
        ToolsCommand::AddCustom {
            key,
            display_name,
            global_dir,
            project_dir,
            category,
            no_symlink,
        } => {
            let cfg = CustomToolConfig {
                display_name,
                global_skills_dir: global_dir,
                project_skills_dir: project_dir,
                category: category.into(),
                supports_symlink: !no_symlink,
            };
            let out = add_custom_tool_impl(ctx, &key, cfg)?;
            let human = format!(
                "Registered custom tool '{}' ({}) -> global={} (symlink: {}, snapshot: {})",
                out.key,
                out.tool.display_name,
                out.tool.global_skills_dir,
                out.tool.supports_symlink,
                out.snapshot_id
            );
            let next = vec![format!(
                "skillscene tools set-targets {} --scope global",
                out.key
            )];
            Ok(CommandOutput::ok(&out, human)?.with_next_actions(next))
        }
        ToolsCommand::RemoveCustom { key } => {
            let (out_data, warnings) = remove_custom_tool_impl(ctx, &key)?;
            let removed_active = out_data.removed_from_global_targets;
            let human = format!(
                "Removed custom tool '{}' (removed_from_global_targets: {}, snapshot: {})",
                out_data.removed, out_data.removed_from_global_targets, out_data.snapshot_id
            );
            let out = CommandOutput::ok(&out_data, human)?.with_warnings(warnings);
            if removed_active {
                Ok(apply_cli_auto_sync(ctx, CompileScope::Global, out))
            } else {
                Ok(out)
            }
        }
        ToolsCommand::SetTargets { targets, scope } => {
            let parsed = parse_tool_targets(&targets)?;
            let out_data = set_targets_impl(ctx, &parsed, scope)?;
            let joined: Vec<&str> = out_data.targets.iter().map(ToolTarget::as_str).collect();
            let human = format!(
                "Updated {} target tools -> [{}] (snapshot: {})",
                out_data.scope,
                joined.join(", "),
                out_data.snapshot_id
            );
            let next = vec![format!(
                "skillscene compile --scope {} --dry-run",
                out_data.scope
            )];
            let out = CommandOutput::ok(&out_data, human)?.with_next_actions(next);
            Ok(apply_cli_auto_sync(ctx, scope.into(), out))
        }
    }
}

/// Inspects or updates persistent SkillScene preferences (`app_settings` in local SQLite).
pub fn handle_settings(ctx: &CliContext, args: SettingsArgs) -> Result<CommandOutput> {
    let mutating = args.auto_sync.is_some()
        || args.auto_check_updates.is_some()
        || args.auto_update.is_some()
        || args.update_interval_hours.is_some()
        || args.github_mirror.is_some();
    let _lock = if mutating {
        Some(acquire_write_lock(ctx)?)
    } else {
        None
    };
    let db = open_db(ctx)?;
    let mut settings = db.get_app_settings()?;
    if let Some(v) = args.auto_sync {
        settings.auto_sync = v;
    }
    if let Some(v) = args.auto_check_updates {
        settings.auto_check_updates = v;
    }
    if let Some(v) = args.auto_update {
        settings.auto_update = v;
    }
    if let Some(hours) = args.update_interval_hours {
        settings.update_interval_hours = validate_update_interval_hours(hours)?;
    }
    if let Some(ref raw_mirror) = args.github_mirror {
        settings.github_mirror = validate_github_mirror(raw_mirror)?;
    }
    if mutating {
        db.save_app_settings(&settings)?;
    }

    let human = format!(
        "SkillScene settings:\n  auto_sync:             {}\n  auto_check_updates:    {}\n  auto_update:           {}\n  update_interval_hours: {}h\n  github_mirror:         {}\n  ui_lang:               {}\n  meta_skill_lang:       {}\n  theme:                 {}",
        settings.auto_sync,
        settings.auto_check_updates,
        settings.auto_update,
        settings.update_interval_hours,
        settings.github_mirror.as_deref().unwrap_or("(direct)"),
        settings.ui_lang,
        settings.meta_skill_lang,
        settings.theme
    );
    CommandOutput::ok(&settings, human)
}

// ============================================================================
// Embedded Local Web UI: `skillscene ui`
// ============================================================================

pub fn handle_ui(ctx: &CliContext, args: UiArgs) -> Result<CommandOutput> {
    let port = crate::web::serve(
        ctx,
        crate::web::ServeOptions {
            port: args.port,
            open_browser: !args.no_open,
        },
    )?;
    let payload = serde_json::json!({
        "stopped": true,
        "port": port,
    });
    CommandOutput::ok(&payload, "")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::SkillScenePaths;
    use tempfile::TempDir;

    fn make_ctx(tmp: &TempDir) -> (CliContext, PathBuf) {
        let ss_home = tmp.path().join("ss-home");
        let user_home = tmp.path().join("user-home");
        let project_root = tmp.path().join("project");
        fs::create_dir_all(&user_home).unwrap();
        fs::create_dir_all(&project_root).unwrap();
        let ctx = CliContext {
            paths: SkillScenePaths::from_home(&ss_home),
            user_home: user_home.clone(),
            project_root,
            json: true,
            no_sync: false,
        };
        (ctx, user_home)
    }

    fn write_skill_fixture(dir: &Path, name: &str, desc: &str) {
        fs::create_dir_all(dir).unwrap();
        fs::write(
            dir.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: {desc}\n---\n# {name}\n"),
        )
        .unwrap();
    }

    #[test]
    fn cli_lib_inspect_and_add_batch_work_with_tilde_paths() {
        let tmp = TempDir::new().unwrap();
        let (ctx, user_home) = make_ctx(&tmp);

        let pack = user_home.join("my-pack");
        write_skill_fixture(&pack.join("a/skill-one"), "skill-one", "First skill");
        write_skill_fixture(&pack.join("b/skill-two"), "skill-two", "Second skill");

        // 1. `lib inspect ~/my-pack`
        let inspect_out = handle_lib(
            &ctx,
            LibCommand::Inspect {
                source: "~/my-pack".to_string(),
                subpath: None,
                git_ref: None,
            },
        )
        .unwrap();
        assert_eq!(inspect_out.json_data["total_found"], 2);
        assert_eq!(inspect_out.json_data["actionable_count"], 2);
        assert_eq!(inspect_out.json_data["already_synced_count"], 0);
        assert!(inspect_out.human_text.contains("skill-one"));
        assert!(inspect_out.human_text.contains("skill-two"));

        // 2. `lib add --batch --id foo` rejected cleanly
        let bad_combo = handle_lib(
            &ctx,
            LibCommand::Add {
                source: "~/my-pack".to_string(),
                id: Some("custom".to_string()),
                subpath: None,
                git_ref: None,
                overwrite: false,
                batch: true,
            },
        )
        .unwrap_err();
        assert_eq!(bad_combo.code(), ErrorCode::E_INVALID_CONFIG);

        // 3. `lib add ~/my-pack --batch` installs both skills
        let batch_out = handle_lib(
            &ctx,
            LibCommand::Add {
                source: "~/my-pack".to_string(),
                id: None,
                subpath: None,
                git_ref: None,
                overwrite: false,
                batch: true,
            },
        )
        .unwrap();
        assert_eq!(batch_out.json_data["added"].as_array().unwrap().len(), 2);
        assert!(batch_out.json_data["skipped"].as_array().unwrap().is_empty());
        assert!(batch_out.json_data["failed"].as_array().unwrap().is_empty());

        // 4. Re-running `lib add ~/my-pack --batch` skips both already-synced skills
        let repeat_out = handle_lib(
            &ctx,
            LibCommand::Add {
                source: "~/my-pack".to_string(),
                id: None,
                subpath: None,
                git_ref: None,
                overwrite: false,
                batch: true,
            },
        )
        .unwrap();
        assert!(repeat_out.json_data["added"].as_array().unwrap().is_empty());
        assert_eq!(repeat_out.json_data["skipped"].as_array().unwrap().len(), 2);
    }
}
