use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::adapters::{DetectedToolInfo, ToolRegistry};
use crate::cli::inspect::resolve_member_mount_label;
use crate::cli::{
    parse_tool_targets, BridgeCommand, CleanArgs, CliContext, CommandOutput, CompileArgs,
    DemoteTierArg, FindArgs, ForceSubdirPolicyArg, InitArgs, LibCommand, LoadArgs,
    MemberPlacementArg, PlacementFilterArg, PromoteTierArg, SceneCommand, SettingsArgs,
    SnapshotsArgs, ToolsCommand, UiArgs, UndoArgs, UpdateOnlyFilterArg,
};
use crate::compiler::{
    clean, compile, preview_scene, CleanOptions, CompileOptions, CompileReport, ScenePreview,
    ScenePreviewRequest,
};
use crate::error::{AppError, ErrorCode, ErrorDetail, Result};
use crate::schema::{
    validate_custom_tool, validate_scene_id, validate_skill_id, CustomToolConfig,
    DirectSkillEntry, GlobalConfig, SceneConfig, SceneMountMode, SceneSkillEntry, SceneTrigger,
    SkillCapability, Tier1CapabilityPolicy, ToolCategory, ToolTarget, TriggerMode,
};
use crate::search::{find, load, LoadSkillResult};
use crate::store::{
    add_skill, add_skills_batch, adopt_skill, apply_skill_updates_batch_with_progress,
    check_all_skill_updates_with_progress, clear_skill_note, copy_skill_dir_safely,
    create_manual_skill, create_snapshot, edit_skill_content, fetch_skillssh_popular,
    get_skill_note, get_snapshot, hash_single_file_dir, inspect_source, install_bundled_skill,
    install_from_skillssh, latest_snapshot, list_skills, list_snapshots, remove_skill, scan_tools,
    search_skillssh, set_skill_note, tool_roots_for_home, update_skill, validate_github_mirror,
    validate_update_interval_hours, AddSkillOptions, BatchAddOptions, BridgeStatus,
    CreateManualSkillInput, CreateSnapshotRequest, KeptCopyRef, ListSkillsFilter, ProcessLock,
    SkillRecord, SkillUpdateStatusRecord, SnapshotRecord, StateDb, UpdateProgressEvent,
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

fn take_config_snapshot(ctx: &CliContext, db: &StateDb, reason: &str) -> Result<String> {
    let snap = create_snapshot(
        &ctx.paths,
        db,
        CreateSnapshotRequest {
            reason: reason.to_string(),
            kept_copies: Vec::new(),
        },
    )?;
    Ok(snap.id)
}

// ============================================================================
// Reusable public business logic helpers (shared by CLI & Web UI `src/web/mod.rs`)
// ============================================================================

#[derive(Debug, Clone, Serialize)]
pub struct SceneDeleteResult {
    pub scene_id: String,
    pub snapshot_id: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deleted_skills: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub retained_shared_skills: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SceneDeleteInfo {
    pub scene_id: String,
    pub member_skills: Vec<String>,
    /// Skills belonging ONLY to this scene (not in any other scene and not in Layer 1 direct).
    pub exclusive_skills: Vec<String>,
    /// Skills also referenced by another scene or Layer 1 direct (kept safe on delete).
    pub shared_skills: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SkillPlacementResult {
    pub skill_id: String,
    pub direct: bool,
    pub scenes: Vec<String>,
    pub snapshot_id: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PinSkillResult {
    pub skill_id: String,
    pub direct: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub already_pinned: bool,
    pub scenes: Vec<String>,
    pub snapshot_id: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct UnpinSkillResult {
    pub skill_id: String,
    pub direct: bool,
    pub was_pinned: bool,
    pub remaining_scenes: Vec<String>,
    pub snapshot_id: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PromoteSkillResult {
    pub skill_id: String,
    pub to: String,
    pub removed_from_scenes: Vec<String>,
    pub snapshot_id: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DemoteSkillResult {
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
    pub scene_id: String,
    pub artifact_name: String,
    pub scene: SceneConfig,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preview: Option<ScenePreview>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preview_error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PrunedRefs {
    pub direct: bool,
    pub scenes: Vec<String>,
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
/// `scenes.yaml` (with a pre-prune snapshot).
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
        let snap = take_config_snapshot(ctx, &db, "pre-lib-remove-prune")?;

        let mut direct = false;
        let mut scenes = Vec::new();
        let scenes_yaml_path = ctx.paths.scenes_yaml();
        if scenes_yaml_path.is_file() {
            let mut gcfg = GlobalConfig::load(&scenes_yaml_path)?;
            let before_direct = gcfg.direct.len();
            gcfg.direct.retain(|d| d.id != id);
            direct = gcfg.direct.len() != before_direct;

            for (sid, sc) in &mut gcfg.scenes {
                let before = sc.skills.len();
                sc.skills.retain(|m| m.id != id);
                if sc.skills.len() != before {
                    scenes.push(sid.clone());
                }
            }

            let before_excl = gcfg.tier2.exclude_from_search.len();
            gcfg.tier2.exclude_from_search.retain(|e| e != id);
            let excl_changed = gcfg.tier2.exclude_from_search.len() != before_excl;

            if direct || !scenes.is_empty() || excl_changed {
                warnings.extend(gcfg.validate()?);
                gcfg.save(&scenes_yaml_path)?;
            }
        }

        remove_skill(&ctx.paths, &mut db, id)?;
        next_actions.push("skillscene compile --dry-run".to_string());

        return Ok((
            RemoveSkillOutput {
                removed: id.to_string(),
                snapshot_id: Some(snap),
                pruned_from: Some(PrunedRefs { direct, scenes }),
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
pub fn show_scene_impl(ctx: &CliContext, id: &str) -> Result<SceneShowOutput> {
    validate_scene_id(id)?;
    let db = open_db(ctx)?;

    let global_cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
    let scene = global_cfg
        .scenes
        .get(id)
        .cloned()
        .ok_or_else(|| AppError::not_found(format!("Scene '{}' not found", id)))?;

    let (preview, preview_error) = match preview_scene(
        &ctx.paths,
        &db,
        &ScenePreviewRequest {
            scene_id: id,
            user_home: &ctx.user_home,
            target: None,
            allow_downgrade: true,
        },
    ) {
        Ok(p) => (Some(p), None),
        Err(err) => (None, Some(err.to_string())),
    };

    Ok(SceneShowOutput {
        scene_id: id.to_string(),
        artifact_name: format!("scene-{id}"),
        scene,
        preview,
        preview_error,
    })
}

/// Creates a new scene with pre-mutation snapshot.
pub fn create_scene_impl(
    ctx: &CliContext,
    id: &str,
    trigger: SceneTrigger,
) -> Result<(String, Vec<String>)> {
    let _lock = acquire_write_lock(ctx)?;
    let db = open_db(ctx)?;
    validate_scene_id(id)?;

    let mut cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
    if cfg.scenes.contains_key(id) {
        return Err(AppError::target_conflict(
            format!("Scene '{}' already exists", id),
            format!("Use `skillscene scene edit {}` to update it.", id),
        ));
    }
    let snap = take_config_snapshot(ctx, &db, "pre-scene-create")?;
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

/// Updates global default `force_scene_subdir` (whether scenes force scripted skills into `scene-<id>/references/<skill>/`).
pub fn set_global_force_scene_subdir_impl(
    ctx: &CliContext,
    force_scene_subdir: bool,
) -> Result<(String, Vec<String>)> {
    let _lock = acquire_write_lock(ctx)?;
    let db = open_db(ctx)?;
    let mut cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
    let snap = take_config_snapshot(ctx, &db, "pre-global-force-subdir")?;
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
) -> Result<(String, Vec<String>)> {
    let _lock = acquire_write_lock(ctx)?;
    let db = open_db(ctx)?;
    validate_scene_id(scene_id)?;
    let mut cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
    if !cfg.scenes.contains_key(scene_id) {
        return Err(AppError::not_found(format!(
            "Scene '{}' not found",
            scene_id
        )));
    }
    let snap = take_config_snapshot(ctx, &db, "pre-scene-force-subdir")?;
    cfg.scenes.get_mut(scene_id).expect("checked").force_subdir = force_subdir;
    let warnings = cfg.validate()?;
    cfg.save(&ctx.paths.scenes_yaml())?;
    Ok((snap, warnings))
}

/// Updates an individual scene member's placement mode: `"auto"` | `"force_subdir"` | `"stub"`.
pub fn set_scene_member_placement_impl(
    ctx: &CliContext,
    scene_id: &str,
    skill_id: &str,
    mode: &str,
) -> Result<(String, Vec<String>)> {
    let _lock = acquire_write_lock(ctx)?;
    let db = open_db(ctx)?;
    validate_scene_id(scene_id)?;
    validate_skill_id(skill_id)?;
    let (mount, force_subdir) = match mode.trim().to_ascii_lowercase().as_str() {
        "auto" => (SceneMountMode::Auto, false),
        "force_subdir" | "force-subdir" | "subdir" | "inline" => (SceneMountMode::Auto, true),
        "stub" | "outer" => (SceneMountMode::Stub, false),
        other => {
            return Err(AppError::invalid_config(format!(
                "Unknown member placement '{}'; expected 'auto', 'force_subdir', or 'stub'",
                other
            )));
        }
    };
    let mut cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
    let has_member = cfg
        .scenes
        .get(scene_id)
        .ok_or_else(|| AppError::not_found(format!("Scene '{}' not found", scene_id)))?
        .skills
        .iter()
        .any(|m| m.id == skill_id);
    if !has_member {
        return Err(AppError::not_found(format!(
            "Skill '{}' is not a member of scene '{}'",
            skill_id, scene_id
        )));
    }
    let snap = take_config_snapshot(ctx, &db, "pre-scene-member-placement")?;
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

/// Toggles a scene's `enabled` state without deleting the scene or its skills.
pub fn set_scene_enabled_impl(
    ctx: &CliContext,
    scene_id: &str,
    enabled: bool,
) -> Result<(String, Vec<String>)> {
    let _lock = acquire_write_lock(ctx)?;
    let db = open_db(ctx)?;
    validate_scene_id(scene_id)?;
    let mut cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
    if !cfg.scenes.contains_key(scene_id) {
        return Err(AppError::not_found(format!(
            "Scene '{}' not found",
            scene_id
        )));
    }
    let snap = take_config_snapshot(ctx, &db, "pre-scene-toggle")?;
    cfg.scenes.get_mut(scene_id).expect("checked").enabled = enabled;
    let warnings = cfg.validate()?;
    cfg.save(&ctx.paths.scenes_yaml())?;
    Ok((snap, warnings))
}

/// Toggles an individual member skill's `enabled` state inside a scene without removing it.
pub fn set_scene_member_enabled_impl(
    ctx: &CliContext,
    scene_id: &str,
    skill_id: &str,
    enabled: bool,
) -> Result<(String, Vec<String>)> {
    let _lock = acquire_write_lock(ctx)?;
    let db = open_db(ctx)?;
    validate_scene_id(scene_id)?;
    validate_skill_id(skill_id)?;
    let mut cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
    let has_member = cfg
        .scenes
        .get(scene_id)
        .ok_or_else(|| AppError::not_found(format!("Scene '{}' not found", scene_id)))?
        .skills
        .iter()
        .any(|m| m.id == skill_id);
    if !has_member {
        return Err(AppError::not_found(format!(
            "Skill '{}' is not a member of scene '{}'",
            skill_id, scene_id
        )));
    }
    let snap = take_config_snapshot(ctx, &db, "pre-scene-member-toggle")?;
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

/// Edits an existing scene's trigger fields, enabled state, or force_subdir override.
#[allow(clippy::too_many_arguments)]
pub fn edit_scene_impl(
    ctx: &CliContext,
    id: &str,
    description: Option<String>,
    mode: Option<TriggerMode>,
    not_for: Option<String>,
    clear_not_for: bool,
    enabled: Option<bool>,
    force_subdir: Option<Option<bool>>,
) -> Result<(String, Vec<String>)> {
    let _lock = acquire_write_lock(ctx)?;
    let db = open_db(ctx)?;
    validate_scene_id(id)?;
    if description.is_none()
        && mode.is_none()
        && not_for.is_none()
        && !clear_not_for
        && enabled.is_none()
        && force_subdir.is_none()
    {
        return Err(AppError::invalid_config(
            "Provide at least one of --description, --mode, --not-for, --clear-not-for, --enabled, or --force-subdir",
        ));
    }

    let mut cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
    if !cfg.scenes.contains_key(id) {
        return Err(AppError::not_found(format!("Scene '{}' not found", id)));
    }
    let snap = take_config_snapshot(ctx, &db, "pre-scene-edit")?;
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
    if let Some(en) = enabled {
        sc.enabled = en;
    }
    if let Some(fs_policy) = force_subdir {
        sc.force_subdir = fs_policy;
    }
    let warnings = cfg.validate()?;
    cfg.save(&ctx.paths.scenes_yaml())?;
    Ok((snap, warnings))
}

/// Inspects which member skills belong exclusively to `scene_id` vs shared with other scenes or Layer 1.
pub fn compute_scene_delete_info(ctx: &CliContext, scene_id: &str) -> Result<SceneDeleteInfo> {
    validate_scene_id(scene_id)?;
    let global_cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;

    let sc = global_cfg
        .scenes
        .get(scene_id)
        .ok_or_else(|| AppError::not_found(format!("Scene '{}' not found", scene_id)))?;
    let member_skills: Vec<String> = sc.skills.iter().map(|s| s.id.clone()).collect();

    let mut used_elsewhere: BTreeSet<String> = BTreeSet::new();
    for d in &global_cfg.direct {
        used_elsewhere.insert(d.id.clone());
    }
    for (sid, other_sc) in &global_cfg.scenes {
        if sid != scene_id {
            for m in &other_sc.skills {
                used_elsewhere.insert(m.id.clone());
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
        scene_id: scene_id.to_string(),
        member_skills,
        exclusive_skills,
        shared_skills,
    })
}

/// Deletes a scene declaration (records pre-delete snapshot).
/// When `delete_exclusive_skills` is `true`, also removes skills that belong ONLY to this scene
/// from the central store & SQLite (preserving skills shared with other scenes or Layer 1).
pub fn delete_scene_impl(
    ctx: &CliContext,
    id: &str,
    delete_exclusive_skills: bool,
) -> Result<(SceneDeleteResult, Vec<String>)> {
    let _lock = acquire_write_lock(ctx)?;
    let mut db = open_db(ctx)?;
    validate_scene_id(id)?;

    let delete_info = if delete_exclusive_skills {
        Some(compute_scene_delete_info(ctx, id)?)
    } else {
        None
    };

    let mut cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
    if !cfg.scenes.contains_key(id) {
        return Err(AppError::not_found(format!("Scene '{}' not found", id)));
    }
    let snapshot_id = take_config_snapshot(ctx, &db, "pre-scene-delete")?;
    cfg.scenes.remove(id);
    let mut warnings = cfg.validate()?;
    cfg.save(&ctx.paths.scenes_yaml())?;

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
) -> Result<SkillPlacementResult> {
    let _lock = acquire_write_lock(ctx)?;
    let db = open_db(ctx)?;
    validate_skill_id(skill_id)?;

    let mut cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
    let snap = take_config_snapshot(ctx, &db, "pre-skill-placement")?;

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
                return Err(AppError::not_found(format!("Scene '{}' not found", sid)));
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
        skill_id: skill_id.to_string(),
        direct: now_direct,
        scenes: now_scenes,
        snapshot_id: snap,
        warnings,
    })
}

/// Pins a skill standalone on the Workbench (`direct`) without touching any scene memberships.
pub fn pin_skill_impl(
    ctx: &CliContext,
    skill_id: &str,
    reason: Option<String>,
) -> Result<PinSkillResult> {
    let _lock = acquire_write_lock(ctx)?;
    let db = open_db(ctx)?;
    validate_skill_id(skill_id)?;
    if db.get_skill(skill_id)?.is_none() && !ctx.paths.skill_dir(skill_id).is_dir() {
        return Err(AppError::not_found(format!(
            "Skill '{}' not found in central library",
            skill_id
        )));
    }
    let clean_reason = reason
        .map(|r| r.trim().to_string())
        .filter(|r| !r.is_empty());

    let mut cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
    let snap = take_config_snapshot(ctx, &db, "pre-lib-pin")?;

    let already_pinned = cfg.direct.iter().any(|d| d.id == skill_id);
    if let Some(existing) = cfg.direct.iter_mut().find(|d| d.id == skill_id) {
        if clean_reason.is_some() {
            existing.reason = clean_reason.clone();
        }
    } else {
        cfg.direct.push(DirectSkillEntry {
            id: skill_id.to_string(),
            reason: clean_reason.clone(),
        });
    }
    cfg.tier2.exclude_from_search.retain(|e| e != skill_id);
    let warnings = cfg.validate()?;
    cfg.save(&ctx.paths.scenes_yaml())?;

    let effective_reason = cfg
        .direct
        .iter()
        .find(|d| d.id == skill_id)
        .and_then(|d| d.reason.clone());
    let scenes: Vec<String> = cfg
        .scenes
        .iter()
        .filter(|(_, sc)| sc.skills.iter().any(|m| m.id == skill_id))
        .map(|(sid, _)| sid.clone())
        .collect();

    Ok(PinSkillResult {
        skill_id: skill_id.to_string(),
        direct: true,
        reason: effective_reason,
        already_pinned,
        scenes,
        snapshot_id: snap,
        warnings,
    })
}

/// Unpins a skill from standalone Workbench mount (`direct`) while preserving all scene memberships.
pub fn unpin_skill_impl(ctx: &CliContext, skill_id: &str) -> Result<UnpinSkillResult> {
    let _lock = acquire_write_lock(ctx)?;
    let db = open_db(ctx)?;
    validate_skill_id(skill_id)?;

    let mut cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
    let snap = take_config_snapshot(ctx, &db, "pre-lib-unpin")?;
    let was_pinned = cfg.direct.iter().any(|d| d.id == skill_id);
    cfg.direct.retain(|d| d.id != skill_id);
    let warnings = cfg.validate()?;
    cfg.save(&ctx.paths.scenes_yaml())?;

    let remaining_scenes: Vec<String> = cfg
        .scenes
        .iter()
        .filter(|(_, sc)| sc.skills.iter().any(|m| m.id == skill_id))
        .map(|(sid, _)| sid.clone())
        .collect();

    Ok(UnpinSkillResult {
        skill_id: skill_id.to_string(),
        direct: false,
        was_pinned,
        remaining_scenes,
        snapshot_id: snap,
        warnings,
    })
}

/// Outcome of an automatic post-mutation CLI sync attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutoSyncOutcome {
    pub attempted: bool,
    pub synced: bool,
    pub sync_error: Option<String>,
    pub is_conflict: bool,
}

impl AutoSyncOutcome {
    const fn skipped() -> Self {
        Self {
            attempted: false,
            synced: false,
            sync_error: None,
            is_conflict: false,
        }
    }
}

/// Returns true when CLI automatic sync should run (always enabled unless suppressed via
/// `--no-sync` or `SKILLSCENE_NO_SYNC=1`).
pub fn cli_auto_sync_enabled(ctx: &CliContext) -> bool {
    !ctx.no_sync
}

/// Checks whether any of `skill_ids` is currently mounted in `scenes.yaml` or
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
fn maybe_auto_sync_cli(ctx: &CliContext) -> AutoSyncOutcome {
    if !cli_auto_sync_enabled(ctx) {
        return AutoSyncOutcome::skipped();
    }

    let mut db = match open_db(ctx) {
        Ok(db) => db,
        Err(err) => {
            return AutoSyncOutcome {
                attempted: true,
                synced: false,
                sync_error: Some(err.to_string()),
                is_conflict: false,
            };
        }
    };

    match compile(
        &ctx.paths,
        &mut db,
        &CompileOptions {
            user_home: ctx.user_home.clone(),
            targets: None,
            dry_run: false,
            check: false,
            force: false,
            shared: true,
            allow_downgrade: false,
            takeover: false,
        },
    ) {
        Ok(_) => AutoSyncOutcome {
            attempted: true,
            synced: true,
            sync_error: None,
            is_conflict: false,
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
            }
        }
    }
}

/// Attaches CLI auto-sync execution & reporting onto a mutating `CommandOutput`.
/// Caller MUST release any exclusive `ProcessLock` before invoking this helper.
pub(crate) fn apply_cli_auto_sync(ctx: &CliContext, mut out: CommandOutput) -> CommandOutput {
    let outcome = maybe_auto_sync_cli(ctx);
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
            "skillscene compile --force".to_string()
        } else {
            "skillscene compile".to_string()
        };
        if !out.next_actions.iter().any(|a| a == &recovery_cmd) {
            out.next_actions.push(recovery_cmd);
        }
    }

    out
}

/// Seamless 1-click sync helper for Web UI / auto-sync: safely compiles global config
/// with automatic backup of any conflicts (`force: true, shared: true`) and undo snapshot.
pub fn seamless_sync_impl(ctx: &CliContext) -> Result<CompileReport> {
    let mut db = open_db(ctx)?;
    compile(
        &ctx.paths,
        &mut db,
        &CompileOptions {
            user_home: ctx.user_home.clone(),
            targets: None,
            dry_run: false,
            check: false,
            force: true,
            shared: true,
            allow_downgrade: false,
            takeover: false,
        },
    )
}

/// Returns `(customized, can_reset)` for a skill record using generic reset semantics.
/// Currently detects modifications to the bundled `skillscene` management skill in-memory
/// with zero disk I/O by comparing `content_sha256` against the embedded `SKILL.md` for
/// `meta_skill_lang`.
pub fn skill_customization_status(rec: &SkillRecord, meta_skill_lang: &str) -> (bool, bool) {
    if rec.id != META_SKILL_ID || rec.source_type != "bundled" {
        return (false, false);
    }
    let (_, default_md) = bundled_meta_skill_for_lang(meta_skill_lang);
    let expected = hash_single_file_dir("SKILL.md", default_md.as_bytes());
    let customized = rec.content_sha256 != expected;
    (customized, customized)
}

#[derive(Debug, Clone, Serialize)]
pub struct ResetSkillResult {
    pub skill_id: String,
    pub lang: String,
    pub snapshot_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backup_path: Option<String>,
    pub record: SkillRecord,
    pub synced: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sync_error: Option<String>,
}

/// Resets a skill back to its built-in default (currently supported for bundled `skillscene`).
/// Saves a full directory copy under `<home>/kept-copies/` + a snapshot record before overwriting,
/// then optionally syncs immediately to all enabled AI tools.
pub fn reset_skill_to_default_impl(
    ctx: &CliContext,
    skill_id: &str,
    auto_sync: bool,
) -> Result<ResetSkillResult> {
    validate_skill_id(skill_id)?;

    let (norm_lang, snapshot_id, backup_path, record) = {
        let _lock = acquire_write_lock(ctx)?;
        let mut db = open_db(ctx)?;
        let existing = db.get_skill(skill_id)?.ok_or_else(|| {
            AppError::not_found(format!("Skill '{}' not found in central library", skill_id))
        })?;
        if existing.id != META_SKILL_ID || existing.source_type != "bundled" {
            return Err(AppError::invalid_config(format!(
                "Skill '{}' does not have a built-in default to reset to",
                skill_id
            )));
        }

        let settings = db.get_app_settings()?;
        let (norm_lang, content) = bundled_meta_skill_for_lang(&settings.meta_skill_lang);

        let skill_dir = ctx.paths.skill_dir(skill_id);
        let mut kept_copies = Vec::new();
        let mut backup_path_str = None;
        if skill_dir.is_dir() {
            let ts = chrono::Utc::now().format("%Y%m%dT%H%M%S%.3fZ").to_string();
            let backup_dir = ctx
                .paths
                .kept_copy_target(&format!("reset-{skill_id}"), &ts);
            let _ = copy_skill_dir_safely(&skill_dir, &backup_dir)?;
            let backup_display = backup_dir.to_string_lossy().into_owned();
            kept_copies.push(KeptCopyRef {
                tool: format!("reset-{skill_id}"),
                original_path: skill_dir.to_string_lossy().into_owned(),
                backup_path: backup_display.clone(),
                backed_up_at: chrono::Utc::now().to_rfc3339(),
            });
            backup_path_str = Some(backup_display);
        }

        let snap = create_snapshot(
            &ctx.paths,
            &db,
            CreateSnapshotRequest {
                reason: format!("reset bundled skill '{}' to default ({})", skill_id, norm_lang),
                kept_copies,
            },
        )?;

        let installed =
            install_bundled_skill(&ctx.paths, &mut db, META_SKILL_ID, content, norm_lang, true)?;
        db.set_app_setting("meta_skill_lang", norm_lang)?;
        (norm_lang, snap.id, backup_path_str, installed.record)
    };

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

    Ok(ResetSkillResult {
        skill_id: skill_id.to_string(),
        lang: norm_lang.to_string(),
        snapshot_id,
        backup_path,
        record,
        synced,
        sync_error,
    })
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
) -> Result<(String, Vec<String>)> {
    let _lock = acquire_write_lock(ctx)?;
    let db = open_db(ctx)?;
    validate_scene_id(scene_id)?;
    validate_skill_id(&entry.id)?;

    let mut cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
    let policy = cfg.defaults.budget_guard.effective_tier1_policy();

    let mut warnings = Vec::new();
    if let Some(rec) = db.get_skill(&entry.id)? {
        if !rec.tier_restriction.allows_tier1() {
            let has_scripts = rec.capabilities.contains(&SkillCapability::HasScripts);
            match (entry.mount, policy) {
                (SceneMountMode::Inline, Some(_)) => {
                    warnings.push(format!(
                        "Skill '{}' requires native capabilities ({:?}); explicit --mount inline will trigger E_CAPABILITY_VIOLATION at compile time unless --allow-downgrade is set (use --mount stub or pin standalone)",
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

    if !cfg.scenes.contains_key(scene_id) {
        return Err(AppError::not_found(format!(
            "Scene '{}' not found",
            scene_id
        )));
    }
    let snap = take_config_snapshot(ctx, &db, "pre-scene-add-skill")?;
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

/// Removes a skill from a scene.
pub fn remove_skill_from_scene_impl(
    ctx: &CliContext,
    scene_id: &str,
    skill_id: &str,
) -> Result<(String, Vec<String>)> {
    let _lock = acquire_write_lock(ctx)?;
    let db = open_db(ctx)?;
    validate_scene_id(scene_id)?;
    validate_skill_id(skill_id)?;

    let mut cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
    let exists = cfg
        .scenes
        .get(scene_id)
        .map(|s| s.skills.iter().any(|m| m.id == skill_id))
        .ok_or_else(|| AppError::not_found(format!("Scene '{}' not found", scene_id)))?;
    if !exists {
        return Err(AppError::not_found(format!(
            "Skill '{}' is not a member of scene '{}'",
            skill_id, scene_id
        )));
    }
    let snap = take_config_snapshot(ctx, &db, "pre-scene-remove-skill")?;
    let sc = cfg.scenes.get_mut(scene_id).expect("checked");
    sc.skills.retain(|m| m.id != skill_id);
    let warnings = cfg.validate()?;
    cfg.save(&ctx.paths.scenes_yaml())?;
    Ok((snap, warnings))
}

/// Adds a new member or partially patches an existing member inside a scene without clobbering unspecified fields.
#[allow(clippy::too_many_arguments)]
pub fn upsert_scene_skill_partial_impl(
    ctx: &CliContext,
    scene_id: &str,
    skill_id: &str,
    role: Option<String>,
    use_when: Option<String>,
    note: Option<String>,
    mount: Option<SceneMountMode>,
) -> Result<(&'static str, SceneSkillEntry, String, Vec<String>)> {
    let _lock = acquire_write_lock(ctx)?;
    let db = open_db(ctx)?;
    validate_scene_id(scene_id)?;
    validate_skill_id(skill_id)?;

    let mut cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
    let policy = cfg.defaults.budget_guard.effective_tier1_policy();

    let mut warnings = Vec::new();
    let effective_mount_for_warn = mount.unwrap_or(SceneMountMode::Auto);
    if let Some(rec) = db.get_skill(skill_id)? {
        if !rec.tier_restriction.allows_tier1() {
            match (effective_mount_for_warn, policy) {
                (SceneMountMode::Inline, Some(_)) => {
                    warnings.push(format!(
                        "Skill '{}' requires native capabilities ({:?}); explicit --mount inline will trigger E_CAPABILITY_VIOLATION at compile time unless --allow-downgrade is set (use --mount stub or pin standalone)",
                        skill_id, rec.capabilities
                    ));
                }
                (SceneMountMode::Auto, Some(Tier1CapabilityPolicy::Block)) => {
                    warnings.push(format!(
                        "Skill '{}' requires native capabilities ({:?}); tier1_capability_policy=block will trigger E_CAPABILITY_VIOLATION at compile time",
                        skill_id, rec.capabilities
                    ));
                }
                _ => {}
            }
        }
    } else if !ctx.paths.skill_dir(skill_id).is_dir() {
        warnings.push(format!(
            "Skill '{}' is not yet in central store; install or adopt it before compiling",
            skill_id
        ));
    }

    if !cfg.scenes.contains_key(scene_id) {
        return Err(AppError::not_found(format!(
            "Scene '{}' not found",
            scene_id
        )));
    }
    let snap = take_config_snapshot(ctx, &db, "pre-scene-add-skill")?;
    let sc = cfg.scenes.get_mut(scene_id).expect("checked exists");
    let (action, result_entry) =
        if let Some(existing) = sc.skills.iter_mut().find(|s| s.id == skill_id) {
            if let Some(r) = role {
                existing.role = Some(r);
            }
            if let Some(uw) = use_when {
                existing.use_when = Some(uw);
            }
            if let Some(n) = note {
                existing.note = Some(n);
            }
            if let Some(m) = mount {
                existing.mount = m;
            }
            ("updated", existing.clone())
        } else {
            let entry = SceneSkillEntry {
                id: skill_id.to_string(),
                enabled: true,
                force_subdir: false,
                role,
                use_when,
                note,
                mount: mount.unwrap_or(SceneMountMode::Auto),
            };
            sc.skills.push(entry.clone());
            ("added", entry)
        };
    warnings.extend(cfg.validate()?);
    cfg.save(&ctx.paths.scenes_yaml())?;
    Ok((action, result_entry, snap, warnings))
}

/// Partially edits an existing member inside a scene (fails with E_NOT_FOUND if absent).
#[allow(clippy::too_many_arguments)]
pub fn edit_scene_skill_impl(
    ctx: &CliContext,
    scene_id: &str,
    skill_id: &str,
    role: Option<String>,
    clear_role: bool,
    use_when: Option<String>,
    clear_use_when: bool,
    note: Option<String>,
    clear_note: bool,
    mount: Option<SceneMountMode>,
    placement: Option<MemberPlacementArg>,
    enabled: Option<bool>,
) -> Result<(SceneSkillEntry, String, Vec<String>)> {
    let _lock = acquire_write_lock(ctx)?;
    let db = open_db(ctx)?;
    validate_scene_id(scene_id)?;
    validate_skill_id(skill_id)?;

    if mount.is_some() && placement.is_some() {
        return Err(AppError::invalid_config(
            "Cannot combine --mount and --placement; specify one or the other",
        ));
    }
    if role.is_none()
        && !clear_role
        && use_when.is_none()
        && !clear_use_when
        && note.is_none()
        && !clear_note
        && mount.is_none()
        && placement.is_none()
        && enabled.is_none()
    {
        return Err(AppError::invalid_config(
            "Provide at least one field to update (--role, --clear-role, --use-when, --clear-use-when, --note, --clear-note, --mount, --placement, or --enabled)",
        ));
    }

    let mut cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
    let exists = cfg
        .scenes
        .get(scene_id)
        .ok_or_else(|| AppError::not_found(format!("Scene '{}' not found", scene_id)))?
        .skills
        .iter()
        .any(|m| m.id == skill_id);
    if !exists {
        return Err(AppError::not_found(format!(
            "Skill '{}' is not a member of scene '{}'",
            skill_id, scene_id
        )));
    }
    let snap = take_config_snapshot(ctx, &db, "pre-scene-edit-skill")?;
    let member = cfg
        .scenes
        .get_mut(scene_id)
        .expect("checked")
        .skills
        .iter_mut()
        .find(|m| m.id == skill_id)
        .expect("checked");

    if clear_role {
        member.role = None;
    } else if let Some(ref r) = role {
        member.role = Some(r.trim().to_string());
    }
    if clear_use_when {
        member.use_when = None;
    } else if let Some(ref uw) = use_when {
        member.use_when = Some(uw.trim().to_string());
    }
    if clear_note {
        member.note = None;
    } else if let Some(ref n) = note {
        member.note = Some(n.trim().to_string());
    }
    if let Some(mt) = mount {
        member.mount = mt;
        if mt == SceneMountMode::Stub {
            member.force_subdir = false;
        }
    }
    if let Some(pl) = placement {
        match pl {
            MemberPlacementArg::Auto => {
                member.mount = SceneMountMode::Auto;
                member.force_subdir = false;
            }
            MemberPlacementArg::ForceSubdir => {
                member.mount = SceneMountMode::Auto;
                member.force_subdir = true;
            }
            MemberPlacementArg::Stub => {
                member.mount = SceneMountMode::Stub;
                member.force_subdir = false;
            }
        }
    }
    if let Some(en) = enabled {
        member.enabled = en;
    }

    let updated = member.clone();
    let warnings = cfg.validate()?;
    cfg.save(&ctx.paths.scenes_yaml())?;
    Ok((updated, snap, warnings))
}

/// Atomically moves a member skill from `from_scene` to `to_scene` in a single undo snapshot,
/// preserving existing `role`, `use_when`, `note`, `mount`, `enabled`, and `force_subdir`.
pub fn move_scene_skill_impl(
    ctx: &CliContext,
    from_scene: &str,
    to_scene: &str,
    skill_id: &str,
    role_override: Option<String>,
    use_when_override: Option<String>,
) -> Result<(SceneSkillEntry, String, Vec<String>)> {
    let _lock = acquire_write_lock(ctx)?;
    let db = open_db(ctx)?;
    validate_scene_id(from_scene)?;
    validate_scene_id(to_scene)?;
    validate_skill_id(skill_id)?;
    if from_scene == to_scene {
        return Err(AppError::invalid_config(
            "Source and destination scenes must be different",
        ));
    }

    let mut cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
    if !cfg.scenes.contains_key(from_scene) {
        return Err(AppError::not_found(format!(
            "Scene '{}' not found",
            from_scene
        )));
    }
    if !cfg.scenes.contains_key(to_scene) {
        return Err(AppError::not_found(format!(
            "Scene '{}' not found",
            to_scene
        )));
    }
    let mut member = cfg
        .scenes
        .get(from_scene)
        .and_then(|s| s.skills.iter().find(|m| m.id == skill_id))
        .cloned()
        .ok_or_else(|| {
            AppError::not_found(format!(
                "Skill '{}' is not a member of scene '{}'",
                skill_id, from_scene
            ))
        })?;
    if let Some(r) = role_override {
        member.role = Some(r.trim().to_string());
    }
    if let Some(uw) = use_when_override {
        member.use_when = Some(uw.trim().to_string());
    }

    let snap = take_config_snapshot(ctx, &db, "pre-scene-move-skill")?;
    cfg.scenes
        .get_mut(from_scene)
        .expect("checked")
        .skills
        .retain(|m| m.id != skill_id);
    let dst = cfg.scenes.get_mut(to_scene).expect("checked");
    if let Some(existing) = dst.skills.iter_mut().find(|m| m.id == skill_id) {
        *existing = member.clone();
    } else {
        dst.skills.push(member.clone());
    }
    let warnings = cfg.validate()?;
    cfg.save(&ctx.paths.scenes_yaml())?;
    Ok((member, snap, warnings))
}

/// Promotes a skill to Tier 0 direct mount (or Tier 1 scene) with pre-mutation snapshot.
/// When `keep_scenes` is `true`, preserves existing scene memberships so the skill stays in both Layer 1 and its scenes.
pub fn promote_skill_impl(
    ctx: &CliContext,
    skill_id: &str,
    to: PromoteTierArg,
    reason: Option<String>,
    scene: Option<String>,
    keep_scenes: bool,
) -> Result<PromoteSkillResult> {
    match to {
        PromoteTierArg::Tier0 => {
            let _lock = acquire_write_lock(ctx)?;
            let db = open_db(ctx)?;
            validate_skill_id(skill_id)?;
            let mut cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
            let snap = take_config_snapshot(ctx, &db, "pre-scene-promote")?;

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
                skill_id: skill_id.to_string(),
                to: "tier0".to_string(),
                removed_from_scenes,
                snapshot_id: snap,
                warnings,
            })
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
            )?;
            Ok(PromoteSkillResult {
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
/// When `direct_only` is `true` (with `--to tier2`), only removes the standalone `direct` entry
/// and leaves all scene memberships untouched.
pub fn demote_skill_impl(
    ctx: &CliContext,
    skill_id: &str,
    to: DemoteTierArg,
    scene: Option<String>,
    direct_only: bool,
) -> Result<DemoteSkillResult> {
    let _lock = acquire_write_lock(ctx)?;
    let db = open_db(ctx)?;
    validate_skill_id(skill_id)?;

    match to {
        DemoteTierArg::Tier2 => {
            let mut cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
            let snap = take_config_snapshot(ctx, &db, "pre-scene-demote")?;

            let was_direct = cfg.direct.iter().any(|d| d.id == skill_id);
            cfg.direct.retain(|d| d.id != skill_id);
            let mut removed_from_scenes = Vec::new();
            if !direct_only {
                for (sid, sc) in &mut cfg.scenes {
                    let before = sc.skills.len();
                    sc.skills.retain(|m| m.id != skill_id);
                    if sc.skills.len() != before {
                        removed_from_scenes.push(sid.clone());
                    }
                }
            }
            cfg.tier2.exclude_from_search.retain(|e| e != skill_id);
            let warnings = cfg.validate()?;
            cfg.save(&ctx.paths.scenes_yaml())?;

            Ok(DemoteSkillResult {
                skill_id: skill_id.to_string(),
                to: "tier2".to_string(),
                removed_from_direct: was_direct,
                removed_from_scenes,
                scene_id: None,
                snapshot_id: snap,
                warnings,
            })
        }
        DemoteTierArg::Tier1 => {
            if direct_only {
                return Err(AppError::invalid_config(
                    "`--direct-only` can only be used with `--to tier2`",
                ));
            }
            let target_scene = scene.ok_or_else(|| {
                AppError::invalid_config("Demoting `--to tier1` requires `--scene <scene-id>`")
            })?;
            let mut cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
            let snap = take_config_snapshot(ctx, &db, "pre-scene-demote")?;
            if !cfg.scenes.contains_key(&target_scene) {
                return Err(AppError::not_found(format!(
                    "Scene '{}' not found",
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

fn read_opt(path: &Path) -> Option<String> {
    if path.is_file() {
        fs::read_to_string(path).ok()
    } else {
        None
    }
}

fn snapshot_config_differs(ctx: &CliContext, rec: &SnapshotRecord) -> bool {
    let cur_global = read_opt(&ctx.paths.scenes_yaml());
    rec.global_config_yaml.is_some() && rec.global_config_yaml != cur_global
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

/// Restores declarative `scenes.yaml` from a snapshot and deterministically recompiles host directories.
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

    // Step 1: Restore declarative config file under exclusive lock, then drop lock before calling `compile`.
    {
        let _lock = acquire_write_lock(ctx)?;
        if let Some(ref yaml) = record.global_config_yaml {
            let target = ctx.paths.scenes_yaml();
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&target, yaml)?;
        }
    }

    // Step 2: Deterministically recompile to reconcile host directories back to restored config.
    let compile_report = compile(
        &ctx.paths,
        &mut db,
        &CompileOptions {
            user_home: ctx.user_home.clone(),
            targets: None,
            dry_run: false,
            check: false,
            force,
            shared,
            allow_downgrade,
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
            let broken_suffix = if report.broken_symlinks.is_empty() {
                String::new()
            } else {
                format!(", {} broken symlink(s)", report.broken_symlinks.len())
            };
            lines.push(format!(
                "Scanned {} root(s); discovered {} unique skill(s) (skipped {} managed artifact(s){}).",
                report.scanned_roots.len(),
                report.discovered.len(),
                report.skipped_managed.len(),
                broken_suffix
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
            if !report.broken_symlinks.is_empty() {
                lines.push(format!("Broken symlinks ({}):", report.broken_symlinks.len()));
                for b in &report.broken_symlinks {
                    let target_str = b
                        .target
                        .as_ref()
                        .map(|t| format!(" -> {}", t.display()))
                        .unwrap_or_default();
                    lines.push(format!(
                        "  - [{}] {}{} (missing target)",
                        b.tool,
                        b.path.display(),
                        target_str
                    ));
                }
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
                Ok(apply_cli_auto_sync(ctx, out))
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
                    Ok(apply_cli_auto_sync(ctx, out))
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
                    Ok(apply_cli_auto_sync(ctx, out))
                } else {
                    Ok(out)
                }
            }
        }
        LibCommand::List {
            risk,
            tier,
            compact,
            placement,
            update_status,
        } => {
            let db = open_db(ctx)?;
            let skills = list_skills(
                &db,
                &ListSkillsFilter {
                    risk_level: risk.map(Into::into),
                    tier_restriction: tier.map(Into::into),
                    capability: None,
                },
            )?;

            let needs_enrichment =
                compact || !placement.is_empty() || !update_status.is_empty();
            if !needs_enrichment {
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
                        let compact_note: String =
                            raw_note.split_whitespace().collect::<Vec<_>>().join(" ");
                        if !compact_note.is_empty() {
                            let preview = if compact_note.chars().count() > 80 {
                                let mut truncated: String = compact_note.chars().take(79).collect();
                                truncated.push('…');
                                truncated
                            } else {
                                compact_note
                            };
                            lines.push(format!("      note: {preview}"));
                        }
                    }
                }
                return CommandOutput::ok(&skills, lines.join("\n"));
            }

            #[derive(Debug, Serialize)]
            struct CompactSkillPlacement {
                effective_tier: &'static str,
                direct: bool,
                scenes: Vec<String>,
            }

            #[derive(Debug, Serialize)]
            struct CompactSkillUpdateStatus {
                status: String,
                update_available: bool,
                checked_at: String,
                #[serde(skip_serializing_if = "Option::is_none")]
                message: Option<String>,
            }

            #[derive(Debug, Serialize)]
            struct CompactLibrarySkill {
                id: String,
                description: String,
                source_type: String,
                source_uri: String,
                capabilities: Vec<SkillCapability>,
                risk_level: crate::schema::RiskLevel,
                tier_restriction: crate::schema::TierRestriction,
                body_bytes: usize,
                resource_count: usize,
                has_scripts: bool,
                #[serde(skip_serializing_if = "Option::is_none")]
                note: Option<String>,
                placement: CompactSkillPlacement,
                #[serde(skip_serializing_if = "Option::is_none")]
                update_status: Option<CompactSkillUpdateStatus>,
            }

            let global_cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
            let update_statuses = db.list_skill_update_statuses().unwrap_or_default();
            let direct_set: BTreeSet<&str> =
                global_cfg.direct.iter().map(|d| d.id.as_str()).collect();

            let mut filtered_raw = Vec::new();
            let mut compact_items = Vec::new();
            let mut human_lines = Vec::new();

            for s in skills {
                let is_direct = direct_set.contains(s.id.as_str());
                let scenes: Vec<String> = global_cfg
                    .scenes
                    .iter()
                    .filter(|(_, sc)| sc.skills.iter().any(|m| m.id == s.id))
                    .map(|(sid, _)| sid.clone())
                    .collect();

                let effective_tier = if is_direct {
                    "tier0"
                } else if !scenes.is_empty() {
                    "tier1"
                } else {
                    "tier2"
                };

                if !placement.is_empty() {
                    let matched = placement.iter().any(|pf| match pf {
                        PlacementFilterArg::Direct => is_direct,
                        PlacementFilterArg::Scene => !scenes.is_empty(),
                        PlacementFilterArg::Unassigned => !is_direct && scenes.is_empty(),
                    });
                    if !matched {
                        continue;
                    }
                }

                let upd_rec: Option<&SkillUpdateStatusRecord> = update_statuses.get(&s.id);
                let upd_status_str = upd_rec
                    .map(|u| u.status.as_str())
                    .unwrap_or("unchecked");
                if !update_status.is_empty() {
                    let matched = update_status
                        .iter()
                        .any(|uf| uf.matches_status(upd_status_str));
                    if !matched {
                        continue;
                    }
                }

                if compact {
                    let has_scripts = s.capabilities.contains(&SkillCapability::HasScripts);
                    let tier_label = if is_direct {
                        if scenes.is_empty() {
                            "T0 direct".to_string()
                        } else {
                            format!("T0 direct + {} scene(s)", scenes.len())
                        }
                    } else if scenes.len() == 1 {
                        format!("T1 ({})", scenes[0])
                    } else if scenes.len() > 1 {
                        format!("T1 ({} scenes)", scenes.len())
                    } else {
                        "T2 unassigned".to_string()
                    };
                    let upd_tag = if upd_status_str == "source_missing" || upd_status_str == "error"
                    {
                        format!("{upd_status_str} (!)")
                    } else {
                        upd_status_str.to_string()
                    };
                    human_lines.push(format!(
                        "  - {} | {} | {} | {} | {}",
                        s.id,
                        tier_label,
                        s.risk_level.as_str(),
                        s.tier_restriction.as_str(),
                        upd_tag
                    ));
                    compact_items.push(CompactLibrarySkill {
                        id: s.id,
                        description: s.description,
                        source_type: s.source_type,
                        source_uri: s.source_uri,
                        capabilities: s.capabilities,
                        risk_level: s.risk_level,
                        tier_restriction: s.tier_restriction,
                        body_bytes: s.body_bytes,
                        resource_count: s.resource_files.len(),
                        has_scripts,
                        note: s.note,
                        placement: CompactSkillPlacement {
                            effective_tier,
                            direct: is_direct,
                            scenes,
                        },
                        update_status: upd_rec.map(|u| CompactSkillUpdateStatus {
                            status: u.status.clone(),
                            update_available: u.update_available,
                            checked_at: u.checked_at.clone(),
                            message: u.message.clone(),
                        }),
                    });
                } else {
                    let caps: Vec<&str> = s.capabilities.iter().map(|c| c.as_str()).collect();
                    human_lines.push(format!(
                        "  - {} | risk={} | tier={} | caps=[{}]",
                        s.id,
                        s.risk_level.as_str(),
                        s.tier_restriction.as_str(),
                        caps.join(",")
                    ));
                    filtered_raw.push(s);
                }
            }

            if compact {
                let mut lines = vec![format!("Central library skills ({}):", compact_items.len())];
                lines.extend(human_lines);
                CommandOutput::ok(&compact_items, lines.join("\n"))
            } else {
                let mut lines = vec![format!("Central library skills ({}):", filtered_raw.len())];
                lines.extend(human_lines);
                CommandOutput::ok(&filtered_raw, lines.join("\n"))
            }
        }
        LibCommand::Pin { id, reason } => {
            let res = pin_skill_impl(ctx, &id, reason)?;
            let warnings = res.warnings.clone();
            let scenes_tag = if res.scenes.is_empty() {
                String::new()
            } else {
                format!(" (preserved in scenes: [{}])", res.scenes.join(", "))
            };
            let human = format!(
                "Pinned '{}' as standalone on Workbench{}.",
                res.skill_id, scenes_tag
            );
            let out = CommandOutput::ok(&res, human)?
                .with_warnings(warnings)
                .with_next_actions(["skillscene compile --dry-run"]);
            Ok(apply_cli_auto_sync(ctx, out))
        }
        LibCommand::Unpin { id } => {
            let res = unpin_skill_impl(ctx, &id)?;
            let warnings = res.warnings.clone();
            let scenes_tag = if res.remaining_scenes.is_empty() {
                String::new()
            } else {
                format!(
                    " (preserved in scenes: [{}])",
                    res.remaining_scenes.join(", ")
                )
            };
            let human = if res.was_pinned {
                format!(
                    "Unpinned '{}' from standalone Workbench mount{}.",
                    res.skill_id, scenes_tag
                )
            } else {
                format!(
                    "Skill '{}' was not pinned standalone on Workbench{}.",
                    res.skill_id, scenes_tag
                )
            };
            let out = CommandOutput::ok(&res, human)?
                .with_warnings(warnings)
                .with_next_actions(["skillscene compile --dry-run"]);
            Ok(apply_cli_auto_sync(ctx, out))
        }
        LibCommand::Edit {
            id,
            name,
            description,
            body,
            body_file,
        } => {
            if body.is_some() && body_file.is_some() {
                return Err(AppError::invalid_config(
                    "Cannot combine `--body` and `--body-file`; specify only one",
                ));
            }
            if name.is_none() && description.is_none() && body.is_none() && body_file.is_none() {
                return Err(AppError::invalid_config(
                    "Provide at least one of --name, --description, --body, or --body-file",
                ));
            }
            let resolved_body = match body_file {
                Some(path) => Some(fs::read_to_string(&path)?),
                None => body,
            };
            let res = {
                let _lock = acquire_write_lock(ctx)?;
                let mut db = open_db(ctx)?;
                edit_skill_content(
                    &ctx.paths,
                    &mut db,
                    &id,
                    name.as_deref(),
                    description.as_deref(),
                    resolved_body.as_deref(),
                    None,
                    None,
                )?
            };
            let human = format!(
                "Edited skill '{}' (body: {} bytes, risk: {}).",
                res.record.id,
                res.record.body_bytes,
                res.record.risk_level.as_str()
            );
            let warnings = res.warnings.clone();
            let skill_id = res.record.id.clone();
            let out = CommandOutput::ok(&res, human)?.with_warnings(warnings);
            if is_any_skill_mounted(ctx, &[skill_id]) {
                Ok(apply_cli_auto_sync(ctx, out))
            } else {
                Ok(out)
            }
        }
        LibCommand::DetachSource { id } => {
            let _lock = acquire_write_lock(ctx)?;
            let db = open_db(ctx)?;
            validate_skill_id(&id)?;
            let record = db.detach_skill_source(&id)?;
            let human = format!(
                "Detached '{}' from upstream source (now local-only; files untouched).",
                record.id
            );
            CommandOutput::ok(&record, human)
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
                        vec!["skillscene compile".to_string()]
                    } else {
                        Vec::new()
                    });
                if changed && is_any_skill_mounted(ctx, &[updated_id]) {
                    Ok(apply_cli_auto_sync(ctx, out))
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
                        vec!["skillscene compile".to_string()]
                    } else {
                        Vec::new()
                    });
                if !updated_ids.is_empty() && is_any_skill_mounted(ctx, &updated_ids) {
                    Ok(apply_cli_auto_sync(ctx, out))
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
            let pruned_any = out_data
                .pruned_from
                .as_ref()
                .is_some_and(|p| p.direct || !p.scenes.is_empty());
            let human = if let Some(ref pruned) = out_data.pruned_from {
                format!(
                    "Removed skill '{}' from central library and pruned references (direct={}, scenes=[{}]).",
                    out_data.removed,
                    pruned.direct,
                    pruned.scenes.join(", ")
                )
            } else {
                format!("Removed skill '{}' from central library.", out_data.removed)
            };
            let out = CommandOutput::ok(&out_data, human)?
                .with_warnings(warnings)
                .with_next_actions(next_actions);
            if prune_refs && (pruned_any || had_deployment) {
                Ok(apply_cli_auto_sync(ctx, out))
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
                Ok(apply_cli_auto_sync(ctx, out))
            } else {
                Ok(out)
            }
        }
        LibCommand::CheckUpdates { cached, only } => {
            let db = open_db(ctx)?;
            let matches_only = |status: &str, update_available: bool| -> bool {
                match only {
                    None => true,
                    Some(UpdateOnlyFilterArg::Outdated) => {
                        update_available || status == "update_available"
                    }
                    Some(UpdateOnlyFilterArg::Missing) => status == "source_missing",
                    Some(UpdateOnlyFilterArg::Error) => status == "error",
                    Some(UpdateOnlyFilterArg::Issues) => {
                        update_available
                            || matches!(status, "update_available" | "source_missing" | "error")
                    }
                }
            };

            if cached {
                let settings = db.get_app_settings()?;
                let all_skills = list_skills(&db, &ListSkillsFilter::default())?;
                let cached_map = db.list_skill_update_statuses()?;
                let mut outdated_count = 0usize;
                let mut up_to_date_count = 0usize;
                let mut local_only_count = 0usize;
                let mut source_missing_count = 0usize;
                let mut error_count = 0usize;
                let mut unchecked_count = 0usize;
                let mut items = Vec::new();

                for rec in all_skills {
                    let cached_rec = cached_map.get(&rec.id);
                    let (status, update_available, remote_commit, message, checked_at) =
                        match cached_rec {
                            Some(c) => (
                                c.status.clone(),
                                c.update_available,
                                c.remote_commit.clone(),
                                c.message.clone(),
                                Some(c.checked_at.clone()),
                            ),
                            None => {
                                let is_local = rec.source_type == "manual"
                                    || rec.source_type == "bundled";
                                (
                                    if is_local {
                                        "local_only".to_string()
                                    } else {
                                        "unchecked".to_string()
                                    },
                                    false,
                                    None,
                                    None,
                                    None,
                                )
                            }
                        };
                    match status.as_str() {
                        "update_available" => outdated_count += 1,
                        "up_to_date" => up_to_date_count += 1,
                        "local_only" => local_only_count += 1,
                        "source_missing" => {
                            source_missing_count += 1;
                            error_count += 1;
                        }
                        "error" => error_count += 1,
                        _ => unchecked_count += 1,
                    }
                    if !matches_only(&status, update_available) {
                        continue;
                    }
                    items.push(serde_json::json!({
                        "skill_id": rec.id,
                        "name": rec.name,
                        "source_type": rec.source_type,
                        "source_uri": rec.source_uri,
                        "current_commit": rec.resolved_commit,
                        "remote_commit": remote_commit,
                        "update_available": update_available,
                        "status": status,
                        "message": message,
                        "checked_at": checked_at,
                    }));
                }

                let total = outdated_count
                    + up_to_date_count
                    + local_only_count
                    + error_count
                    + unchecked_count;
                let last_checked = settings
                    .last_update_check_at
                    .clone()
                    .unwrap_or_else(|| "never".to_string());
                let mut lines = vec![format!(
                    "Cached update check (last: {} | {} total: {} outdated, {} up_to_date, {} source_missing, {} error, {} local_only, {} unchecked):",
                    last_checked,
                    total,
                    outdated_count,
                    up_to_date_count,
                    source_missing_count,
                    error_count.saturating_sub(source_missing_count),
                    local_only_count,
                    unchecked_count
                )];
                for it in &items {
                    let sid = it["skill_id"].as_str().unwrap_or("");
                    let st = it["status"].as_str().unwrap_or("");
                    let msg = it["message"]
                        .as_str()
                        .map(|m| format!(" ({m})"))
                        .unwrap_or_default();
                    lines.push(format!("  - {} [{}]{}", sid, st, msg));
                }
                let payload = serde_json::json!({
                    "cached": true,
                    "last_checked_at": settings.last_update_check_at,
                    "total": total,
                    "outdated_count": outdated_count,
                    "up_to_date_count": up_to_date_count,
                    "local_only_count": local_only_count,
                    "source_missing_count": source_missing_count,
                    "error_count": error_count,
                    "unchecked_count": unchecked_count,
                    "skills": items,
                });
                return CommandOutput::ok(&payload, lines.join("\n"));
            }

            let mut progress = CliUpdateProgress::new(!ctx.json);
            let mut report = check_all_skill_updates_with_progress(&ctx.paths, &db, |ev| {
                progress.on_event(ev);
            })?;
            progress.finish();

            let source_missing_count = report
                .skills
                .iter()
                .filter(|s| s.status == "source_missing")
                .count();
            if only.is_some() {
                report
                    .skills
                    .retain(|s| matches_only(&s.status, s.update_available));
            }

            let mut lines = Vec::new();
            let summary_line = if progress.zh {
                format!(
                    "共检查 {} 个技能：{} 个可更新，{} 个已是最新，{} 个仅本地，{} 个上游缺失，{} 个检查失败。",
                    report.total,
                    report.outdated_count,
                    report.up_to_date_count,
                    report.local_only_count,
                    source_missing_count,
                    report.error_count.saturating_sub(source_missing_count)
                )
            } else {
                format!(
                    "Checked {} skill(s): {} update(s) available, {} up to date, {} local-only, {} source_missing, {} error(s).",
                    report.total,
                    report.outdated_count,
                    report.up_to_date_count,
                    report.local_only_count,
                    source_missing_count,
                    report.error_count.saturating_sub(source_missing_count)
                )
            };
            lines.push(summary_line);
            if only.is_some() {
                for s in &report.skills {
                    let msg = s
                        .message
                        .as_deref()
                        .map(|m| format!(" ({m})"))
                        .unwrap_or_default();
                    lines.push(format!("  - {} [{}]{}", s.skill_id, s.status, msg));
                }
            }
            let mut val = serde_json::to_value(&report)?;
            if let Some(obj) = val.as_object_mut() {
                obj.insert("cached".to_string(), serde_json::Value::Bool(false));
                obj.insert(
                    "source_missing_count".to_string(),
                    serde_json::Value::from(source_missing_count),
                );
            }
            CommandOutput::ok(&val, lines.join("\n"))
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
                Ok(apply_cli_auto_sync(ctx, out))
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
    pub direct: Vec<DirectSkillEntry>,
    pub scenes: Vec<SceneListItem>,
}

#[derive(Debug, Serialize)]
pub struct SceneListMemberItem {
    pub id: String,
    pub enabled: bool,
    pub force_subdir: bool,
    pub mount: SceneMountMode,
    pub resolved_mount: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub use_when: Option<String>,
    pub has_role: bool,
    pub has_use_when: bool,
    pub has_note: bool,
    pub capabilities: Vec<SkillCapability>,
}

#[derive(Debug, Serialize)]
pub struct SceneListItem {
    pub id: String,
    pub mode: TriggerMode,
    pub enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub force_subdir: Option<bool>,
    pub skill_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inline_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stub_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub direct_ref_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub missing_metadata_count: Option<usize>,
    pub description_chars: usize,
    pub description_bytes: usize,
    pub description: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub not_for: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skills: Option<Vec<SceneListMemberItem>>,
}

pub fn handle_scene(ctx: &CliContext, cmd: SceneCommand) -> Result<CommandOutput> {
    match cmd {
        SceneCommand::List { with_skills } => {
            let global_cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
            let db = open_db(ctx)?;
            let skill_map: BTreeMap<String, crate::store::SkillRecord> = if with_skills {
                list_skills(&db, &ListSkillsFilter::default())?
                    .into_iter()
                    .map(|r| (r.id.clone(), r))
                    .collect()
            } else {
                BTreeMap::new()
            };
            let policy = global_cfg.defaults.budget_guard.effective_tier1_policy();
            let direct_set: BTreeSet<&str> =
                global_cfg.direct.iter().map(|d| d.id.as_str()).collect();

            let scenes: Vec<SceneListItem> = global_cfg
                .scenes
                .iter()
                .map(|(id, sc)| {
                    let desc = sc.trigger.description.trim().to_string();
                    let (members, ic, sc_cnt, dc, mm) = if with_skills {
                        let mut items = Vec::with_capacity(sc.skills.len());
                        let mut inline_c = 0usize;
                        let mut stub_c = 0usize;
                        let mut direct_c = 0usize;
                        let mut missing_meta = 0usize;
                        for m in &sc.skills {
                            let rec = skill_map.get(&m.id);
                            let caps = rec.map(|r| r.capabilities.clone()).unwrap_or_default();
                            let is_pure = caps.is_empty()
                                || (caps.len() == 1 && caps[0] == SkillCapability::PureKnowledge);
                            let resolved = resolve_member_mount_label(
                                is_pure,
                                direct_set.contains(m.id.as_str()),
                                m.mount,
                                policy,
                            );
                            match resolved {
                                "inline" => inline_c += 1,
                                "stub" => stub_c += 1,
                                "direct_reference" => direct_c += 1,
                                _ => {}
                            }
                            let has_role =
                                !m.role.as_deref().map(str::trim).unwrap_or("").is_empty();
                            let has_use_when =
                                !m.use_when.as_deref().map(str::trim).unwrap_or("").is_empty();
                            let has_note =
                                !m.note.as_deref().map(str::trim).unwrap_or("").is_empty();
                            if !has_role || !has_use_when {
                                missing_meta += 1;
                            }
                            items.push(SceneListMemberItem {
                                id: m.id.clone(),
                                enabled: m.enabled,
                                force_subdir: m.force_subdir,
                                mount: m.mount,
                                resolved_mount: resolved.to_string(),
                                role: m.role.clone(),
                                use_when: m.use_when.clone(),
                                has_role,
                                has_use_when,
                                has_note,
                                capabilities: caps,
                            });
                        }
                        (
                            Some(items),
                            Some(inline_c),
                            Some(stub_c),
                            Some(direct_c),
                            Some(missing_meta),
                        )
                    } else {
                        (None, None, None, None, None)
                    };
                    SceneListItem {
                        id: id.clone(),
                        mode: sc.trigger.mode,
                        enabled: sc.enabled,
                        force_subdir: sc.force_subdir,
                        skill_count: sc.skills.len(),
                        inline_count: ic,
                        stub_count: sc_cnt,
                        direct_ref_count: dc,
                        missing_metadata_count: mm,
                        description_chars: desc.chars().count(),
                        description_bytes: desc.len(),
                        description: desc,
                        not_for: if with_skills {
                            sc.trigger.not_for.clone()
                        } else {
                            None
                        },
                        skills: members,
                    }
                })
                .collect();

            let out = SceneListOutput {
                direct: global_cfg.direct,
                scenes,
            };

            let mut lines = Vec::new();
            lines.push(format!("Tier 0 direct ({}):", out.direct.len()));
            for d in &out.direct {
                let reason = d
                    .reason
                    .as_deref()
                    .map(|r| format!(" ({r})"))
                    .unwrap_or_default();
                lines.push(format!("  - {}{}", d.id, reason));
            }
            lines.push(format!("Tier 1 scenes ({}):", out.scenes.len()));
            for sc in &out.scenes {
                let off_tag = if sc.enabled { "" } else { ", disabled" };
                let subdir_tag = match sc.force_subdir {
                    Some(true) => ", force-subdir",
                    Some(false) => ", auto-subdir",
                    None => "",
                };
                if let (Some(ic), Some(stc), Some(mm), Some(ref members)) = (
                    sc.inline_count,
                    sc.stub_count,
                    sc.missing_metadata_count,
                    &sc.skills,
                ) {
                    let mm_tag = if mm > 0 {
                        format!(", {mm} missing metadata")
                    } else {
                        String::new()
                    };
                    lines.push(format!(
                        "  - {} ({:?}{}{}, {} skills: {} inline / {} stub, {}B{})",
                        sc.id,
                        sc.mode,
                        off_tag,
                        subdir_tag,
                        sc.skill_count,
                        ic,
                        stc,
                        sc.description_bytes,
                        mm_tag
                    ));
                    for m in members {
                        let role_str = m.role.as_deref().unwrap_or("-");
                        let missing = if !m.has_role || !m.has_use_when {
                            " (missing role/use_when)"
                        } else {
                            ""
                        };
                        lines.push(format!(
                            "      · {} [{}] role={}{}",
                            m.id, m.resolved_mount, role_str, missing
                        ));
                    }
                } else {
                    lines.push(format!(
                        "  - {} ({:?}{}{}, {} skills, {}B)",
                        sc.id, sc.mode, off_tag, subdir_tag, sc.skill_count, sc.description_bytes
                    ));
                }
            }
            CommandOutput::ok(&out, lines.join("\n"))
        }
        SceneCommand::Show { id, no_render } => {
            let out = show_scene_impl(ctx, &id)?;
            let mut lines = Vec::new();
            lines.push(format!(
                "Scene: {} (artifact: {})",
                out.scene_id, out.artifact_name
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
            } else {
                lines.push(format!("Description: {}", out.scene.trigger.description.trim()));
                for m in &out.scene.skills {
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
            let mut json_val = serde_json::to_value(&out)?;
            if no_render {
                if let Some(preview_obj) = json_val
                    .get_mut("preview")
                    .and_then(|v| v.as_object_mut())
                {
                    preview_obj.remove("rendered_skill_md");
                }
            }
            Ok(CommandOutput::ok(&json_val, lines.join("\n"))?.with_warnings(warnings))
        }
        SceneCommand::Create {
            id,
            description,
            mode,
            not_for,
        } => {
            let trigger = SceneTrigger {
                mode: mode.into(),
                description: description.trim().to_string(),
                not_for: not_for
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty()),
            };
            let (snap, warnings) = create_scene_impl(ctx, &id, trigger)?;
            let payload = serde_json::json!({
                "scene_id": id,
                "snapshot_id": snap,
            });
            let out = CommandOutput::ok(&payload, format!("Created scene '{id}'."))?
                .with_warnings(warnings)
                .with_next_actions([format!("skillscene scene add-skill {id} <skill-id>")]);
            Ok(apply_cli_auto_sync(ctx, out))
        }
        SceneCommand::Edit {
            id,
            description,
            mode,
            not_for,
            clear_not_for,
            enabled,
            force_subdir,
        } => {
            let (snap, warnings) = edit_scene_impl(
                ctx,
                &id,
                description,
                mode.map(Into::into),
                not_for,
                clear_not_for,
                enabled,
                force_subdir.map(ForceSubdirPolicyArg::to_option_bool),
            )?;
            let payload = serde_json::json!({
                "scene_id": id,
                "enabled": enabled,
                "force_subdir": force_subdir.map(ForceSubdirPolicyArg::to_option_bool),
                "snapshot_id": snap,
            });
            let out = CommandOutput::ok(&payload, format!("Updated scene '{id}'."))?
                .with_warnings(warnings)
                .with_next_actions(["skillscene compile --dry-run"]);
            Ok(apply_cli_auto_sync(ctx, out))
        }
        SceneCommand::Delete { id, with_skills } => {
            let (res, warnings) = delete_scene_impl(ctx, &id, with_skills)?;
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
                "Deleted scene '{}'{} (snapshot: {}).",
                res.scene_id, extra, res.snapshot_id
            );
            let out = CommandOutput::ok(&res, human)?
                .with_warnings(warnings)
                .with_next_actions(["skillscene compile --dry-run"]);
            Ok(apply_cli_auto_sync(ctx, out))
        }
        SceneCommand::AddSkill {
            scene_id,
            skill_id,
            use_when,
            role,
            note,
            mount,
        } => {
            let (action, member, snap, warnings) = upsert_scene_skill_partial_impl(
                ctx,
                &scene_id,
                &skill_id,
                role,
                use_when,
                note,
                mount.map(Into::into),
            )?;
            let payload = serde_json::json!({
                "scene_id": scene_id,
                "skill_id": skill_id,
                "action": action,
                "mount": member.mount.as_str(),
                "member": member,
                "snapshot_id": snap,
            });
            let verb = if action == "updated" { "Updated" } else { "Added" };
            let out = CommandOutput::ok(
                &payload,
                format!(
                    "{} '{}' in scene '{}' (mount={}).",
                    verb,
                    skill_id,
                    scene_id,
                    member.mount.as_str()
                ),
            )?
            .with_warnings(warnings)
            .with_next_actions(["skillscene compile --dry-run"]);
            Ok(apply_cli_auto_sync(ctx, out))
        }
        SceneCommand::EditSkill {
            scene_id,
            skill_id,
            role,
            clear_role,
            use_when,
            clear_use_when,
            note,
            clear_note,
            mount,
            placement,
            enabled,
        } => {
            let (member, snap, warnings) = edit_scene_skill_impl(
                ctx,
                &scene_id,
                &skill_id,
                role,
                clear_role,
                use_when,
                clear_use_when,
                note,
                clear_note,
                mount.map(Into::into),
                placement,
                enabled,
            )?;
            let payload = serde_json::json!({
                "scene_id": scene_id,
                "skill_id": skill_id,
                "member": member,
                "snapshot_id": snap,
            });
            let human = format!(
                "Updated member '{}' in scene '{}' (mount={}, force_subdir={}, role={}, snapshot: {}).",
                skill_id,
                scene_id,
                member.mount.as_str(),
                member.force_subdir,
                member.role.as_deref().unwrap_or("-"),
                snap
            );
            let out = CommandOutput::ok(&payload, human)?
                .with_warnings(warnings)
                .with_next_actions(["skillscene compile --dry-run"]);
            Ok(apply_cli_auto_sync(ctx, out))
        }
        SceneCommand::MoveSkill {
            from_scene,
            to_scene,
            skill_id,
            role,
            use_when,
        } => {
            let (member, snap, warnings) =
                move_scene_skill_impl(ctx, &from_scene, &to_scene, &skill_id, role, use_when)?;
            let payload = serde_json::json!({
                "skill_id": skill_id,
                "from_scene": from_scene,
                "to_scene": to_scene,
                "member": member,
                "snapshot_id": snap,
            });
            let human = format!(
                "Moved '{}' from scene '{}' to '{}' (snapshot: {}).",
                skill_id, from_scene, to_scene, snap
            );
            let out = CommandOutput::ok(&payload, human)?
                .with_warnings(warnings)
                .with_next_actions(["skillscene compile --dry-run"]);
            Ok(apply_cli_auto_sync(ctx, out))
        }
        SceneCommand::RemoveSkill { scene_id, skill_id } => {
            let (snap, warnings) = remove_skill_from_scene_impl(ctx, &scene_id, &skill_id)?;
            let payload = serde_json::json!({
                "scene_id": scene_id,
                "skill_id": skill_id,
                "snapshot_id": snap,
            });
            let out = CommandOutput::ok(
                &payload,
                format!("Removed '{}' from scene '{}'.", skill_id, scene_id),
            )?
            .with_warnings(warnings)
            .with_next_actions(["skillscene compile --dry-run"]);
            Ok(apply_cli_auto_sync(ctx, out))
        }
        SceneCommand::SetNote {
            scene_id,
            skill_id,
            note,
        } => {
            let out = {
                let _lock = acquire_write_lock(ctx)?;
                let db = open_db(ctx)?;
                validate_scene_id(&scene_id)?;
                validate_skill_id(&skill_id)?;

                let mut cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
                let sc = cfg
                    .scenes
                    .get(&scene_id)
                    .ok_or_else(|| AppError::not_found(format!("Scene '{}' not found", scene_id)))?;
                if !sc.skills.iter().any(|m| m.id == skill_id) {
                    return Err(AppError::not_found(format!(
                        "Skill '{}' is not a member of scene '{}'",
                        skill_id, scene_id
                    )));
                }
                let snap = take_config_snapshot(ctx, &db, "pre-scene-set-note")?;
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
                    "scene_id": scene_id,
                    "skill_id": skill_id,
                    "note": note,
                    "snapshot_id": snap,
                });
                CommandOutput::ok(
                    &payload,
                    format!("Updated note on '{skill_id}' in scene '{scene_id}'."),
                )?
                .with_warnings(warnings)
            };
            Ok(apply_cli_auto_sync(ctx, out))
        }
        SceneCommand::Promote {
            skill_id,
            to,
            reason,
            scene,
            keep_scenes,
        } => {
            let res = promote_skill_impl(ctx, &skill_id, to, reason, scene, keep_scenes)?;
            let warnings = res.warnings.clone();
            let human = format!(
                "Promoted '{}' to {} (removed from scenes: [{}]).",
                res.skill_id,
                res.to,
                res.removed_from_scenes.join(", ")
            );
            let out = CommandOutput::ok(&res, human)?
                .with_warnings(warnings)
                .with_next_actions(["skillscene compile --dry-run"]);
            Ok(apply_cli_auto_sync(ctx, out))
        }
        SceneCommand::Demote {
            skill_id,
            to,
            scene,
            direct_only,
        } => {
            let res = demote_skill_impl(ctx, &skill_id, to, scene, direct_only)?;
            let warnings = res.warnings.clone();
            let human = format!(
                "Demoted '{}' to {} (direct removed: {}, scenes: [{}]).",
                res.skill_id,
                res.to,
                res.removed_from_direct,
                res.removed_from_scenes.join(", ")
            );
            let out = CommandOutput::ok(&res, human)?
                .with_warnings(warnings)
                .with_next_actions(["skillscene compile --dry-run"]);
            Ok(apply_cli_auto_sync(ctx, out))
        }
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
        "SkillScene compile [{}] actions={} removed={} takeover_removed={} drift={}",
        mode_label,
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
    let target_filter = if args.targets.is_empty() {
        None
    } else {
        Some(parse_tool_targets(&args.targets)?)
    };

    let report = compile(
        &ctx.paths,
        &mut db,
        &CompileOptions {
            user_home: ctx.user_home.clone(),
            targets: target_filter,
            dry_run: args.dry_run,
            check: args.check,
            force: args.force,
            shared: args.shared,
            allow_downgrade: args.allow_downgrade,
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
    let target_filter = if args.targets.is_empty() {
        None
    } else {
        Some(parse_tool_targets(&args.targets)?)
    };

    let report = clean(
        &ctx.paths,
        &mut db,
        &CleanOptions {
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
    let result = load(&ctx.paths, &db, &args.skill_id, args.resource.as_deref())?;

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
        vec!["skillscene compile --shared".to_string()]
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
                next_actions.push("skillscene compile --dry-run".to_string());
            } else if meta_installed {
                next_actions.push(format!("skillscene lib pin {}", META_SKILL_ID));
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
                Ok(apply_cli_auto_sync(ctx, out))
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
                next_actions.push("skillscene compile".to_string());
            } else if !synced {
                next_actions.push("skillscene compile".to_string());
            }
            Ok(CommandOutput::ok(&payload, human)?
                .with_warnings(warnings)
                .with_next_actions(next_actions))
        }
        BridgeCommand::Reset => {
            let should_sync = cli_auto_sync_enabled(ctx);
            let res = reset_skill_to_default_impl(ctx, META_SKILL_ID, should_sync)?;
            let mut human = format!(
                "Reset {} management skill to built-in default ({}).\nSnapshot: {}",
                res.skill_id, res.lang, res.snapshot_id
            );
            if let Some(ref bp) = res.backup_path {
                human.push_str(&format!("\nPrevious copy saved at: {bp}"));
            }
            if res.synced {
                human.push_str("\nAuto-synced to enabled AI tools.");
            }
            let mut warnings = Vec::new();
            let mut next_actions = Vec::new();
            if let Some(ref err) = res.sync_error {
                warnings.push(format!("Auto-sync failed: {err}"));
                next_actions.push("skillscene compile".to_string());
            } else if !res.synced {
                next_actions.push("skillscene compile".to_string());
            }
            Ok(CommandOutput::ok(&res, human)?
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
    let snapshot_id = take_config_snapshot(ctx, &db, "pre-tools-add-custom")?;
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

    let snapshot_id = take_config_snapshot(ctx, &db, "pre-tools-remove-custom")?;
    global_cfg.custom_tools.remove(&key);
    if was_in_targets {
        global_cfg.defaults.targets.retain(|t| t != &target);
    }
    global_cfg.save(&ctx.paths.scenes_yaml())?;

    Ok((
        RemoveCustomToolOutput {
            removed: key,
            removed_from_global_targets: was_in_targets,
            snapshot_id,
        },
        Vec::new(),
    ))
}

/// Updates active target tools in `scenes.yaml`.
pub fn set_targets_impl(ctx: &CliContext, targets: &[ToolTarget]) -> Result<SetTargetsOutput> {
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

    let previous_targets = global_cfg.defaults.targets.clone();
    let snapshot_id = take_config_snapshot(ctx, &db, "pre-tools-set-targets")?;
    global_cfg.defaults.targets = deduped.clone();
    global_cfg.save(&ctx.paths.scenes_yaml())?;
    Ok(SetTargetsOutput {
        previous_targets,
        targets: deduped,
        snapshot_id,
    })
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
            category,
            no_symlink,
        } => {
            let cfg = CustomToolConfig {
                display_name,
                global_skills_dir: global_dir,
                project_skills_dir: None,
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
            let next = vec![format!("skillscene tools set-targets {}", out.key)];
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
                Ok(apply_cli_auto_sync(ctx, out))
            } else {
                Ok(out)
            }
        }
        ToolsCommand::SetTargets { targets } => {
            let parsed = parse_tool_targets(&targets)?;
            let out_data = set_targets_impl(ctx, &parsed)?;
            let joined: Vec<&str> = out_data.targets.iter().map(ToolTarget::as_str).collect();
            let human = format!(
                "Updated target tools -> [{}] (snapshot: {})",
                joined.join(", "),
                out_data.snapshot_id
            );
            let out = CommandOutput::ok(&out_data, human)?
                .with_next_actions(["skillscene compile --dry-run"]);
            Ok(apply_cli_auto_sync(ctx, out))
        }
    }
}

/// Inspects or updates persistent SkillScene preferences (`app_settings` in local SQLite
/// plus global `force_scene_subdir` default in `scenes.yaml`).
pub fn handle_settings(ctx: &CliContext, args: SettingsArgs) -> Result<CommandOutput> {
    let mutating_db = args.update_mode.is_some()
        || args.update_interval_hours.is_some()
        || args.github_mirror.is_some();
    let mutating_subdir = args.force_scene_subdir.is_some();

    let mut warnings = Vec::new();
    let mut subdir_snapshot: Option<String> = None;
    let settings = {
        let _lock = if mutating_db {
            Some(acquire_write_lock(ctx)?)
        } else {
            None
        };
        let db = open_db(ctx)?;
        let mut settings = db.get_app_settings()?;
        if let Some(mode) = args.update_mode {
            settings.update_mode = mode;
        }
        if let Some(hours) = args.update_interval_hours {
            settings.update_interval_hours = validate_update_interval_hours(hours)?;
        }
        if let Some(ref raw_mirror) = args.github_mirror {
            settings.github_mirror = validate_github_mirror(raw_mirror)?;
        }
        if mutating_db {
            db.save_app_settings(&settings)?;
        }
        settings
    };

    if let Some(force_subdir) = args.force_scene_subdir {
        let (snap, w) = set_global_force_scene_subdir_impl(ctx, force_subdir)?;
        subdir_snapshot = Some(snap);
        warnings.extend(w);
    }

    let force_scene_subdir = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?
        .defaults
        .force_scene_subdir;

    let mut payload = serde_json::to_value(&settings)?;
    if let Some(obj) = payload.as_object_mut() {
        obj.insert(
            "force_scene_subdir".to_string(),
            serde_json::Value::Bool(force_scene_subdir),
        );
        if let Some(snap) = subdir_snapshot {
            obj.insert("snapshot_id".to_string(), serde_json::Value::String(snap));
        }
    }

    let human = format!(
        "SkillScene settings:\n  update_mode:           {}\n  update_interval_hours: {}h\n  github_mirror:         {}\n  force_scene_subdir:    {}\n  ui_lang:               {}\n  meta_skill_lang:       {}\n  theme:                 {}",
        settings.update_mode.as_str(),
        settings.update_interval_hours,
        settings.github_mirror.as_deref().unwrap_or("(direct)"),
        force_scene_subdir,
        settings.ui_lang,
        settings.meta_skill_lang,
        settings.theme
    );
    let out = CommandOutput::ok(&payload, human)?.with_warnings(warnings);
    if mutating_subdir {
        Ok(apply_cli_auto_sync(ctx, out))
    } else {
        Ok(out)
    }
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
        fs::create_dir_all(&user_home).unwrap();
        let ctx = CliContext {
            paths: SkillScenePaths::from_home(&ss_home),
            user_home: user_home.clone(),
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

    #[test]
    fn cli_bridge_reset_backs_up_customizations_and_restores_default() {
        let tmp = TempDir::new().unwrap();
        let (ctx, _) = make_ctx(&tmp);

        // Install bundled skillscene in English
        let (lang, _, _) = set_meta_skill_lang_impl(&ctx, "en", false).unwrap();
        assert_eq!(lang, "en");

        let db = open_db(&ctx).unwrap();
        let rec = db.get_skill(META_SKILL_ID).unwrap().unwrap();
        assert_eq!(skill_customization_status(&rec, "en"), (false, false));
        drop(db);

        // Customize SKILL.md via edit_skill_content
        {
            let mut db = open_db(&ctx).unwrap();
            edit_skill_content(
                &ctx.paths,
                &mut db,
                META_SKILL_ID,
                None,
                None,
                None,
                Some("---\nname: skillscene\ndescription: Custom edit\n---\n# Custom Body\n"),
                None,
            )
            .unwrap();
        }
        let db = open_db(&ctx).unwrap();
        let edited = db.get_skill(META_SKILL_ID).unwrap().unwrap();
        assert_eq!(skill_customization_status(&edited, "en"), (true, true));
        drop(db);

        // `bridge reset` backs up prior copy, snapshots, and restores default
        let out = handle_bridge(&ctx, BridgeCommand::Reset).unwrap();
        assert_eq!(out.json_data["skill_id"], META_SKILL_ID);
        assert_eq!(out.json_data["lang"], "en");
        let backup = out.json_data["backup_path"].as_str().unwrap();
        assert!(fs::read_to_string(Path::new(backup).join("SKILL.md"))
            .unwrap()
            .contains("# Custom Body"));

        let db = open_db(&ctx).unwrap();
        let restored = db.get_skill(META_SKILL_ID).unwrap().unwrap();
        assert_eq!(skill_customization_status(&restored, "en"), (false, false));
    }
}
