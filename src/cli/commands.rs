use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::cli::{
    parse_tool_targets, BridgeCommand, CleanArgs, CliContext, CommandOutput, CompileArgs,
    DemoteTierArg, FindArgs, LibCommand, LoadArgs, ProjectCommand, PromoteTierArg, SceneCommand,
    ScopeArg, SingleScopeArg, SnapshotsArgs, UndoArgs,
};
use crate::compiler::planner::CompileScope;
use crate::compiler::{clean, compile, CleanOptions, CompileOptions, CompileReport};
use crate::error::{AppError, ErrorCode, ErrorDetail, Result};
use crate::schema::{
    validate_extends_entry, validate_project_skill_ref, validate_scene_id, validate_skill_id,
    DirectSkillEntry, GitStrategy, GlobalConfig, Lockfile, ProjectConfig, ProjectDirectEntry,
    ProjectDirectPatch, ProjectScenePatch, SceneConfig, SceneSkillEntry, SceneTrigger,
    TriggerMode, SCHEMA_VERSION,
};
use crate::search::{find, load, sync_index, LoadSkillResult};
use crate::store::{
    add_skill, adopt_skill, create_snapshot, default_tool_roots_for_home, get_snapshot,
    hash_directory, is_git_source, latest_snapshot, list_skills, list_snapshots, remove_skill,
    scan_tools, update_skill, AddSkillOptions, BridgeStatus, CreateSnapshotRequest, KeptCopyRef,
    ListSkillsFilter, ProcessLock, SnapshotRecord, StateDb,
};

const BUNDLED_META_SKILL_MD: &str =
    include_str!("../../meta-skill/manage-skillscene/SKILL.md");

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

// ============================================================================
// `lib` subcommands
// ============================================================================

pub fn handle_lib(ctx: &CliContext, cmd: LibCommand) -> Result<CommandOutput> {
    match cmd {
        LibCommand::Scan => {
            let db = open_db(ctx)?;
            let roots = default_tool_roots_for_home(&ctx.user_home);
            let report = scan_tools(&ctx.paths, &db, &roots)?;

            let mut lines = Vec::new();
            lines.push(format!(
                "Scanned {} root(s); discovered {} unique skill(s) (skipped {} managed scene(s)).",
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
                let roots = default_tool_roots_for_home(&ctx.user_home);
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
                            Some("Re-run `skillscene lib adopt <explicit-path> --id <id>`.".to_string()),
                            serde_json::json!({ "candidates": paths_list }),
                        ));
                    }
                }
            };

            let res = adopt_skill(&ctx.paths, &mut db, &resolved_dir, id.as_deref(), overwrite)?;
            let human = format!(
                "Adopted '{}' into {} (risk: {}, tier_restriction: {})",
                res.record.id,
                ctx.paths.skill_dir(&res.record.id).display(),
                res.record.risk_level.as_str(),
                res.record.tier_restriction.as_str()
            );
            let warnings = res.warnings.clone();
            Ok(CommandOutput::ok(&res, human)?.with_warnings(warnings))
        }
        LibCommand::Add {
            source,
            id,
            subpath,
            git_ref,
            overwrite,
        } => {
            let _lock = acquire_write_lock(ctx)?;
            let mut db = open_db(ctx)?;
            let res = add_skill(
                &ctx.paths,
                &mut db,
                AddSkillOptions {
                    source,
                    skill_id: id,
                    subpath,
                    git_ref,
                    overwrite,
                },
            )?;
            let human = format!(
                "Added '{}' from {} (risk: {}, tier_restriction: {})",
                res.record.id,
                res.record.source_type,
                res.record.risk_level.as_str(),
                res.record.tier_restriction.as_str()
            );
            let warnings = res.warnings.clone();
            Ok(CommandOutput::ok(&res, human)?.with_warnings(warnings))
        }
        LibCommand::List { risk, tier } => {
            let db = open_db(ctx)?;
            let filter = ListSkillsFilter {
                risk_level: risk.map(Into::into),
                tier_restriction: tier.map(Into::into),
                capability: None,
            };
            let skills = list_skills(&db, &filter)?;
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
            }
            CommandOutput::ok(&skills, lines.join("\n"))
        }
        LibCommand::Update { id, allow_removals } => {
            let _lock = acquire_write_lock(ctx)?;
            let mut db = open_db(ctx)?;
            if let Some(skill_id) = id {
                let res = update_skill(&ctx.paths, &mut db, &skill_id, allow_removals)?;
                let human = if res.changed {
                    format!(
                        "Updated '{}': +{} ~{} -{} file(s)",
                        res.skill_id,
                        res.added_files.len(),
                        res.modified_files.len(),
                        res.removed_files.len()
                    )
                } else {
                    format!("Skill '{}' is already up to date.", res.skill_id)
                };
                let warnings = res.warnings.clone();
                Ok(CommandOutput::ok(&res, human)?
                    .with_warnings(warnings)
                    .with_next_actions(if res.changed {
                        vec!["skillscene compile --dry-run".to_string()]
                    } else {
                        Vec::new()
                    }))
            } else {
                let all = list_skills(&db, &ListSkillsFilter::default())?;
                let mut results = Vec::new();
                let mut warnings = Vec::new();
                for s in all {
                    match update_skill(&ctx.paths, &mut db, &s.id, allow_removals) {
                        Ok(r) => {
                            warnings.extend(r.warnings.clone());
                            results.push(r);
                        }
                        Err(err) if err.code() == ErrorCode::E_HELD_BACK_REMOVALS => {
                            return Err(err);
                        }
                        Err(err) => {
                            warnings.push(format!("Skipped '{}': {}", s.id, err));
                        }
                    }
                }
                let changed_count = results.iter().filter(|r| r.changed).count();
                let human = format!(
                    "Checked {} skill(s); {} updated.",
                    results.len(),
                    changed_count
                );
                Ok(CommandOutput::ok(&results, human)?.with_warnings(warnings))
            }
        }
        LibCommand::Remove { id } => {
            let _lock = acquire_write_lock(ctx)?;
            let mut db = open_db(ctx)?;
            remove_skill(&ctx.paths, &mut db, &id)?;

            let mut warnings = Vec::new();
            let mut next_actions = Vec::new();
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

            let payload = serde_json::json!({ "removed": id });
            Ok(CommandOutput::ok(&payload, format!("Removed skill '{}' from central library.", id))?
                .with_warnings(warnings)
                .with_next_actions(next_actions))
        }
    }
}

// ============================================================================
// `scene` subcommands
// ============================================================================

#[derive(Debug, Serialize)]
struct SceneListOutput {
    global_direct: Vec<DirectSkillEntry>,
    global_scenes: Vec<SceneListItem>,
    #[serde(skip_serializing_if = "Option::is_none")]
    project_direct_add: Option<Vec<ProjectDirectEntry>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    project_scenes: Option<Vec<String>>,
}

#[derive(Debug, Serialize)]
struct SceneListItem {
    id: String,
    mode: TriggerMode,
    skill_count: usize,
    description_chars: usize,
    description_bytes: usize,
    description: String,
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

pub fn handle_scene(ctx: &CliContext, cmd: SceneCommand) -> Result<CommandOutput> {
    match cmd {
        SceneCommand::List { scope } => {
            let global_cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
            let global_scenes: Vec<SceneListItem> = if matches!(scope, ScopeArg::Global | ScopeArg::All) {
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
            validate_scene_id(&id)?;
            match scope {
                SingleScopeArg::Global => {
                    let global_cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
                    let scene = global_cfg.scenes.get(&id).ok_or_else(|| {
                        AppError::not_found(format!("Global scene '{}' not found", id))
                    })?;
                    let payload = serde_json::json!({
                        "scope": "global",
                        "scene_id": id,
                        "artifact_name": format!("scene-{id}"),
                        "scene": scene,
                    });
                    let mut lines = vec![
                        format!("Scene: {} (global, mode: {:?})", id, scene.trigger.mode),
                        format!("Description: {}", scene.trigger.description.trim()),
                    ];
                    if let Some(ref nf) = scene.trigger.not_for {
                        lines.push(format!("Not for: {nf}"));
                    }
                    lines.push(format!("Skills ({}):", scene.skills.len()));
                    for m in &scene.skills {
                        lines.push(format!("  - {}", m.id));
                    }
                    CommandOutput::ok(&payload, lines.join("\n"))
                }
                SingleScopeArg::Project => {
                    let loaded = ProjectConfig::load_with_local(&ctx.project_root)?;
                    let patch = loaded.config.scenes.get(&id);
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
                    let payload = serde_json::json!({
                        "scope": "project",
                        "scene_id": id,
                        "extends_global": extended,
                        "patch": patch,
                    });
                    CommandOutput::ok(
                        &payload,
                        format!("Project scene '{}' (extends_global: {})", id, extended),
                    )
                }
            }
        }
        SceneCommand::Create {
            id,
            description,
            mode,
            not_for,
            scope,
        } => {
            let _lock = acquire_write_lock(ctx)?;
            let db = open_db(ctx)?;
            validate_scene_id(&id)?;
            let trigger = SceneTrigger {
                mode: mode.into(),
                description: description.trim().to_string(),
                not_for: not_for.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()),
            };

            match scope {
                SingleScopeArg::Global => {
                    let mut cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
                    if cfg.scenes.contains_key(&id) {
                        return Err(AppError::target_conflict(
                            format!("Global scene '{}' already exists", id),
                            format!("Use `skillscene scene edit {}` to update it.", id),
                        ));
                    }
                    let snap = take_config_snapshot(ctx, &db, "pre-scene-create", "global", false)?;
                    cfg.scenes.insert(
                        id.clone(),
                        SceneConfig {
                            trigger,
                            skills: Vec::new(),
                        },
                    );
                    let warnings = cfg.validate()?;
                    cfg.save(&ctx.paths.scenes_yaml())?;

                    let payload = serde_json::json!({
                        "scope": "global",
                        "scene_id": id,
                        "snapshot_id": snap,
                    });
                    Ok(CommandOutput::ok(&payload, format!("Created global scene '{id}'."))?
                        .with_warnings(warnings)
                        .with_next_actions([format!(
                            "skillscene scene add-skill {id} <skill-id>"
                        )]))
                }
                SingleScopeArg::Project => {
                    let (path, mut proj) = load_project_base(ctx)?;
                    if proj.scenes.contains_key(&id) {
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
                        id.clone(),
                        ProjectScenePatch {
                            trigger: Some(trigger),
                            add: Vec::new(),
                            remove: Vec::new(),
                        },
                    );
                    let warnings = proj.validate()?;
                    proj.save(&path)?;

                    let payload = serde_json::json!({
                        "scope": "project",
                        "scene_id": id,
                        "snapshot_id": snap,
                    });
                    Ok(CommandOutput::ok(&payload, format!("Created project scene '{id}'."))?
                        .with_warnings(warnings)
                        .with_next_actions([format!(
                            "skillscene scene add-skill {id} <skill-id> --scope project"
                        )]))
                }
            }
        }
        SceneCommand::Edit {
            id,
            description,
            mode,
            not_for,
            clear_not_for,
            scope,
        } => {
            let _lock = acquire_write_lock(ctx)?;
            let db = open_db(ctx)?;
            validate_scene_id(&id)?;
            if description.is_none() && mode.is_none() && not_for.is_none() && !clear_not_for {
                return Err(AppError::invalid_config(
                    "Provide at least one of --description, --mode, --not-for, or --clear-not-for",
                ));
            }

            match scope {
                SingleScopeArg::Global => {
                    let mut cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
                    if !cfg.scenes.contains_key(&id) {
                        return Err(AppError::not_found(format!(
                            "Global scene '{}' not found",
                            id
                        )));
                    }
                    let snap = take_config_snapshot(ctx, &db, "pre-scene-edit", "global", false)?;
                    let sc = cfg.scenes.get_mut(&id).expect("checked exists");
                    if let Some(d) = description {
                        sc.trigger.description = d.trim().to_string();
                    }
                    if let Some(m) = mode {
                        sc.trigger.mode = m.into();
                    }
                    if clear_not_for {
                        sc.trigger.not_for = None;
                    } else if let Some(nf) = not_for {
                        sc.trigger.not_for = Some(nf.trim().to_string());
                    }
                    let warnings = cfg.validate()?;
                    cfg.save(&ctx.paths.scenes_yaml())?;

                    let payload = serde_json::json!({
                        "scope": "global",
                        "scene_id": id,
                        "snapshot_id": snap,
                    });
                    Ok(CommandOutput::ok(&payload, format!("Updated global scene '{id}'."))?
                        .with_warnings(warnings)
                        .with_next_actions(["skillscene compile --scope global --dry-run"]))
                }
                SingleScopeArg::Project => {
                    let (path, mut proj) = load_project_base(ctx)?;
                    let global_cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
                    let base_trigger = proj
                        .scenes
                        .get(&id)
                        .and_then(|p| p.trigger.clone())
                        .or_else(|| global_cfg.scenes.get(&id).map(|s| s.trigger.clone()))
                        .ok_or_else(|| {
                            AppError::not_found(format!("Project scene '{}' not found", id))
                        })?;

                    let snap = take_config_snapshot(ctx, &db, "pre-scene-edit", "project", true)?;
                    let mut trigger = base_trigger;
                    if let Some(d) = description {
                        trigger.description = d.trim().to_string();
                    }
                    if let Some(m) = mode {
                        trigger.mode = m.into();
                    }
                    if clear_not_for {
                        trigger.not_for = None;
                    } else if let Some(nf) = not_for {
                        trigger.not_for = Some(nf.trim().to_string());
                    }
                    proj.scenes.entry(id.clone()).or_default().trigger = Some(trigger);
                    let warnings = proj.validate()?;
                    proj.save(&path)?;

                    let payload = serde_json::json!({
                        "scope": "project",
                        "scene_id": id,
                        "snapshot_id": snap,
                    });
                    Ok(CommandOutput::ok(&payload, format!("Updated project scene '{id}'."))?
                        .with_warnings(warnings)
                        .with_next_actions(["skillscene compile --scope project --dry-run"]))
                }
            }
        }
        SceneCommand::AddSkill {
            scene_id,
            skill_id,
            use_when,
            role,
            note,
            scope,
        } => {
            let _lock = acquire_write_lock(ctx)?;
            let db = open_db(ctx)?;
            validate_scene_id(&scene_id)?;
            validate_skill_id(&skill_id)?;

            let mut warnings = Vec::new();
            if let Some(rec) = db.get_skill(&skill_id)? {
                if !rec.tier_restriction.allows_tier1() {
                    warnings.push(format!(
                        "Skill '{}' is flagged tier0_only ({:?}); compile will enforce E_CAPABILITY_VIOLATION unless promoted to Tier 0",
                        skill_id, rec.capabilities
                    ));
                }
            } else if !ctx.paths.skill_dir(&skill_id).is_dir() {
                warnings.push(format!(
                    "Skill '{}' is not yet in central store; install or adopt it before compiling",
                    skill_id
                ));
            }

            let entry = SceneSkillEntry {
                id: skill_id.clone(),
                role,
                use_when,
                note,
            };

            match scope {
                SingleScopeArg::Global => {
                    let mut cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
                    if !cfg.scenes.contains_key(&scene_id) {
                        return Err(AppError::not_found(format!(
                            "Global scene '{}' not found",
                            scene_id
                        )));
                    }
                    let snap =
                        take_config_snapshot(ctx, &db, "pre-scene-add-skill", "global", false)?;
                    let sc = cfg.scenes.get_mut(&scene_id).expect("checked exists");
                    if let Some(existing) = sc.skills.iter_mut().find(|s| s.id == skill_id) {
                        *existing = entry;
                    } else {
                        sc.skills.push(entry);
                    }
                    warnings.extend(cfg.validate()?);
                    cfg.save(&ctx.paths.scenes_yaml())?;

                    let payload = serde_json::json!({
                        "scope": "global",
                        "scene_id": scene_id,
                        "skill_id": skill_id,
                        "snapshot_id": snap,
                    });
                    Ok(CommandOutput::ok(
                        &payload,
                        format!("Added '{}' to global scene '{}'.", skill_id, scene_id),
                    )?
                    .with_warnings(warnings)
                    .with_next_actions(["skillscene compile --scope global --dry-run"]))
                }
                SingleScopeArg::Project => {
                    let (path, mut proj) = load_project_base(ctx)?;
                    let snap =
                        take_config_snapshot(ctx, &db, "pre-scene-add-skill", "project", true)?;
                    let patch = proj.scenes.entry(scene_id.clone()).or_default();
                    patch.remove.retain(|r| r != &skill_id);
                    if let Some(existing) = patch.add.iter_mut().find(|s| s.id == skill_id) {
                        *existing = entry;
                    } else {
                        patch.add.push(entry);
                    }
                    warnings.extend(proj.validate()?);
                    proj.save(&path)?;

                    let payload = serde_json::json!({
                        "scope": "project",
                        "scene_id": scene_id,
                        "skill_id": skill_id,
                        "snapshot_id": snap,
                    });
                    Ok(CommandOutput::ok(
                        &payload,
                        format!("Added '{}' to project scene '{}'.", skill_id, scene_id),
                    )?
                    .with_warnings(warnings)
                    .with_next_actions(["skillscene compile --scope project --dry-run"]))
                }
            }
        }
        SceneCommand::RemoveSkill {
            scene_id,
            skill_id,
            scope,
        } => {
            let _lock = acquire_write_lock(ctx)?;
            let db = open_db(ctx)?;
            validate_scene_id(&scene_id)?;
            validate_skill_id(&skill_id)?;

            match scope {
                SingleScopeArg::Global => {
                    let mut cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
                    let exists = cfg
                        .scenes
                        .get(&scene_id)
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
                    let snap =
                        take_config_snapshot(ctx, &db, "pre-scene-remove-skill", "global", false)?;
                    let sc = cfg.scenes.get_mut(&scene_id).expect("checked");
                    sc.skills.retain(|m| m.id != skill_id);
                    let warnings = cfg.validate()?;
                    cfg.save(&ctx.paths.scenes_yaml())?;

                    let payload = serde_json::json!({
                        "scope": "global",
                        "scene_id": scene_id,
                        "skill_id": skill_id,
                        "snapshot_id": snap,
                    });
                    Ok(CommandOutput::ok(
                        &payload,
                        format!("Removed '{}' from global scene '{}'.", skill_id, scene_id),
                    )?
                    .with_warnings(warnings)
                    .with_next_actions(["skillscene compile --scope global --dry-run"]))
                }
                SingleScopeArg::Project => {
                    let (path, mut proj) = load_project_base(ctx)?;
                    let snap =
                        take_config_snapshot(ctx, &db, "pre-scene-remove-skill", "project", true)?;
                    let patch = proj.scenes.entry(scene_id.clone()).or_default();
                    let removed_from_add = patch.add.iter().any(|s| s.id == skill_id);
                    patch.add.retain(|s| s.id != skill_id);
                    let is_extended = proj
                        .extends
                        .iter()
                        .any(|e| e == &format!("global:{scene_id}"));
                    if is_extended && !patch.remove.contains(&skill_id) {
                        patch.remove.push(skill_id.clone());
                    } else if !removed_from_add && !is_extended {
                        return Err(AppError::not_found(format!(
                            "Skill '{}' is not present in project scene '{}'",
                            skill_id, scene_id
                        )));
                    }
                    let warnings = proj.validate()?;
                    proj.save(&path)?;

                    let payload = serde_json::json!({
                        "scope": "project",
                        "scene_id": scene_id,
                        "skill_id": skill_id,
                        "snapshot_id": snap,
                    });
                    Ok(CommandOutput::ok(
                        &payload,
                        format!("Removed '{}' from project scene '{}'.", skill_id, scene_id),
                    )?
                    .with_warnings(warnings)
                    .with_next_actions(["skillscene compile --scope project --dry-run"]))
                }
            }
        }
        SceneCommand::SetNote {
            scene_id,
            skill_id,
            note,
            scope,
        } => {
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
                    Ok(CommandOutput::ok(
                        &payload,
                        format!("Updated note on '{skill_id}' in global scene '{scene_id}'."),
                    )?
                    .with_warnings(warnings))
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
                            role: None,
                            use_when: None,
                            note: Some(note.clone()),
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
                    Ok(CommandOutput::ok(
                        &payload,
                        format!("Updated note on '{skill_id}' in project scene '{scene_id}'."),
                    )?
                    .with_warnings(warnings))
                }
            }
        }
        SceneCommand::Promote {
            skill_id,
            to,
            scope,
            reason,
            scene,
        } => {
            let _lock = acquire_write_lock(ctx)?;
            let db = open_db(ctx)?;

            match to {
                PromoteTierArg::Tier0 => match scope {
                    SingleScopeArg::Global => {
                        validate_skill_id(&skill_id)?;
                        let mut cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
                        let snap =
                            take_config_snapshot(ctx, &db, "pre-scene-promote", "global", false)?;

                        let mut removed_from_scenes = Vec::new();
                        for (sid, sc) in &mut cfg.scenes {
                            let before = sc.skills.len();
                            sc.skills.retain(|m| m.id != skill_id);
                            if sc.skills.len() != before {
                                removed_from_scenes.push(sid.clone());
                            }
                        }
                        if let Some(existing) = cfg.direct.iter_mut().find(|d| d.id == skill_id) {
                            if reason.is_some() {
                                existing.reason = reason.clone();
                            }
                        } else {
                            cfg.direct.push(DirectSkillEntry {
                                id: skill_id.clone(),
                                reason: reason.clone(),
                            });
                        }
                        cfg.tier2.exclude_from_search.retain(|e| e != &skill_id);
                        let warnings = cfg.validate()?;
                        cfg.save(&ctx.paths.scenes_yaml())?;

                        let payload = serde_json::json!({
                            "scope": "global",
                            "skill_id": skill_id,
                            "to": "tier0",
                            "removed_from_scenes": removed_from_scenes,
                            "snapshot_id": snap,
                        });
                        Ok(CommandOutput::ok(
                            &payload,
                            format!(
                                "Promoted '{}' to global Tier 0 direct (removed from scenes: [{}]).",
                                skill_id,
                                removed_from_scenes.join(", ")
                            ),
                        )?
                        .with_warnings(warnings)
                        .with_next_actions(["skillscene compile --scope global --dry-run"]))
                    }
                    SingleScopeArg::Project => {
                        validate_project_skill_ref(&skill_id)?;
                        let (path, mut proj) = load_project_base(ctx)?;
                        let global_cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
                        let snap =
                            take_config_snapshot(ctx, &db, "pre-scene-promote", "project", true)?;

                        proj.direct.exclude.retain(|e| e != &skill_id);
                        if let Some(existing) = proj.direct.add.iter_mut().find(|d| d.id == skill_id)
                        {
                            if reason.is_some() {
                                existing.reason = reason.clone();
                            }
                        } else {
                            proj.direct.add.push(ProjectDirectEntry {
                                id: skill_id.clone(),
                                reason: reason.clone(),
                            });
                        }

                        // Remove from project scenes (and mask out of extended global scenes)
                        let mut removed_from_scenes = Vec::new();
                        if !skill_id.starts_with("./") {
                            for (sid, patch) in &mut proj.scenes {
                                let before = patch.add.len();
                                patch.add.retain(|s| s.id != skill_id);
                                if patch.add.len() != before {
                                    removed_from_scenes.push(sid.clone());
                                }
                            }
                            for ext in &proj.extends {
                                if let Ok(sid) = validate_extends_entry(ext) {
                                    if global_cfg.scenes.get(&sid).is_some_and(|s| {
                                        s.skills.iter().any(|m| m.id == skill_id)
                                    }) {
                                        let patch = proj.scenes.entry(sid.clone()).or_default();
                                        if !patch.remove.contains(&skill_id) {
                                            patch.remove.push(skill_id.clone());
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

                        let payload = serde_json::json!({
                            "scope": "project",
                            "skill_id": skill_id,
                            "to": "tier0",
                            "removed_from_scenes": removed_from_scenes,
                            "snapshot_id": snap,
                        });
                        Ok(CommandOutput::ok(
                            &payload,
                            format!(
                                "Promoted '{}' to project Tier 0 direct (removed from scenes: [{}]).",
                                skill_id,
                                removed_from_scenes.join(", ")
                            ),
                        )?
                        .with_warnings(warnings)
                        .with_next_actions(["skillscene compile --scope project --dry-run"]))
                    }
                },
                PromoteTierArg::Tier1 => {
                    let target_scene = scene.ok_or_else(|| {
                        AppError::invalid_config(
                            "Promoting `--to tier1` requires `--scene <scene-id>`",
                        )
                    })?;
                    drop(_lock);
                    handle_scene(
                        ctx,
                        SceneCommand::AddSkill {
                            scene_id: target_scene,
                            skill_id,
                            use_when: None,
                            role: None,
                            note: reason,
                            scope,
                        },
                    )
                }
            }
        }
        SceneCommand::Demote {
            skill_id,
            to,
            scope,
            scene,
        } => {
            let _lock = acquire_write_lock(ctx)?;
            let db = open_db(ctx)?;
            validate_skill_id(&skill_id)?;

            match to {
                DemoteTierArg::Tier2 => match scope {
                    SingleScopeArg::Global => {
                        let mut cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
                        let snap =
                            take_config_snapshot(ctx, &db, "pre-scene-demote", "global", false)?;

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
                        cfg.tier2.exclude_from_search.retain(|e| e != &skill_id);
                        let warnings = cfg.validate()?;
                        cfg.save(&ctx.paths.scenes_yaml())?;

                        let payload = serde_json::json!({
                            "scope": "global",
                            "skill_id": skill_id,
                            "to": "tier2",
                            "removed_from_direct": was_direct,
                            "removed_from_scenes": removed_from_scenes,
                            "snapshot_id": snap,
                        });
                        Ok(CommandOutput::ok(
                            &payload,
                            format!(
                                "Demoted '{}' to Tier 2 library pool (global direct removed: {}, scenes: [{}]).",
                                skill_id,
                                was_direct,
                                removed_from_scenes.join(", ")
                            ),
                        )?
                        .with_warnings(warnings)
                        .with_next_actions(["skillscene compile --scope global --dry-run"]))
                    }
                    SingleScopeArg::Project => {
                        let (path, mut proj) = load_project_base(ctx)?;
                        let global_cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
                        let snap =
                            take_config_snapshot(ctx, &db, "pre-scene-demote", "project", true)?;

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
                                if global_cfg.scenes.get(&sid).is_some_and(|s| {
                                    s.skills.iter().any(|m| m.id == skill_id)
                                }) {
                                    let patch = proj.scenes.entry(sid.clone()).or_default();
                                    if !patch.remove.contains(&skill_id) {
                                        patch.remove.push(skill_id.clone());
                                    }
                                    if !removed_from_scenes.contains(&sid) {
                                        removed_from_scenes.push(sid);
                                    }
                                }
                            }
                        }
                        let warnings = proj.validate()?;
                        proj.save(&path)?;

                        let payload = serde_json::json!({
                            "scope": "project",
                            "skill_id": skill_id,
                            "to": "tier2",
                            "removed_from_direct": was_direct,
                            "removed_from_scenes": removed_from_scenes,
                            "snapshot_id": snap,
                        });
                        Ok(CommandOutput::ok(
                            &payload,
                            format!(
                                "Demoted '{}' to Tier 2 library pool in project scope.",
                                skill_id
                            ),
                        )?
                        .with_warnings(warnings)
                        .with_next_actions(["skillscene compile --scope project --dry-run"]))
                    }
                },
                DemoteTierArg::Tier1 => {
                    let target_scene = scene.ok_or_else(|| {
                        AppError::invalid_config(
                            "Demoting `--to tier1` requires `--scene <scene-id>`",
                        )
                    })?;
                    // Remove from direct, then add to target scene
                    match scope {
                        SingleScopeArg::Global => {
                            let mut cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
                            let snap = take_config_snapshot(
                                ctx,
                                &db,
                                "pre-scene-demote",
                                "global",
                                false,
                            )?;
                            if !cfg.scenes.contains_key(&target_scene) {
                                return Err(AppError::not_found(format!(
                                    "Global scene '{}' not found",
                                    target_scene
                                )));
                            }
                            cfg.direct.retain(|d| d.id != skill_id);
                            let sc = cfg.scenes.get_mut(&target_scene).expect("checked");
                            if !sc.skills.iter().any(|m| m.id == skill_id) {
                                sc.skills.push(SceneSkillEntry {
                                    id: skill_id.clone(),
                                    role: None,
                                    use_when: None,
                                    note: None,
                                });
                            }
                            let warnings = cfg.validate()?;
                            cfg.save(&ctx.paths.scenes_yaml())?;
                            let payload = serde_json::json!({
                                "scope": "global",
                                "skill_id": skill_id,
                                "to": "tier1",
                                "scene_id": target_scene,
                                "snapshot_id": snap,
                            });
                            Ok(CommandOutput::ok(
                                &payload,
                                format!(
                                    "Moved '{}' from global Tier 0 to scene '{}'.",
                                    skill_id, target_scene
                                ),
                            )?
                            .with_warnings(warnings)
                            .with_next_actions(["skillscene compile --scope global --dry-run"]))
                        }
                        SingleScopeArg::Project => {
                            let (path, mut proj) = load_project_base(ctx)?;
                            let snap = take_config_snapshot(
                                ctx,
                                &db,
                                "pre-scene-demote",
                                "project",
                                true,
                            )?;
                            proj.direct.add.retain(|d| d.id != skill_id);
                            let patch = proj.scenes.entry(target_scene.clone()).or_default();
                            patch.remove.retain(|r| r != &skill_id);
                            if !patch.add.iter().any(|s| s.id == skill_id) {
                                patch.add.push(SceneSkillEntry {
                                    id: skill_id.clone(),
                                    role: None,
                                    use_when: None,
                                    note: None,
                                });
                            }
                            let warnings = proj.validate()?;
                            proj.save(&path)?;
                            let payload = serde_json::json!({
                                "scope": "project",
                                "skill_id": skill_id,
                                "to": "tier1",
                                "scene_id": target_scene,
                                "snapshot_id": snap,
                            });
                            Ok(CommandOutput::ok(
                                &payload,
                                format!(
                                    "Moved '{}' from project Tier 0 to scene '{}'.",
                                    skill_id, target_scene
                                ),
                            )?
                            .with_warnings(warnings)
                            .with_next_actions(["skillscene compile --scope project --dry-run"]))
                        }
                    }
                }
            }
        }
    }
}

// ============================================================================
// `project` subcommands
// ============================================================================

#[derive(Debug, Serialize)]
struct ProjectSyncReport {
    dry_run: bool,
    project: String,
    installed: Vec<String>,
    already_synced: Vec<String>,
    hash_mismatches: Vec<String>,
    missing_unresolved: Vec<String>,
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
            let resolved_targets = if targets.is_empty() {
                global_cfg.defaults.targets.clone()
            } else {
                parse_tool_targets(&targets)?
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

                // Missing from store: try restoring from lockfile source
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
            Ok(CommandOutput::ok(&report, human)?
                .with_warnings(warnings)
                .with_next_actions(next))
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
            let _lock = acquire_write_lock(ctx)?;
            let db = open_db(ctx)?;
            let (path, mut proj) = load_project_base(ctx)?;
            let new_strategy: GitStrategy = strategy.into();
            let snap =
                take_config_snapshot(ctx, &db, "pre-project-set-strategy", "project", true)?;
            proj.git_strategy = new_strategy;
            let mut warnings = proj.validate()?;
            proj.save(&path)?;

            if new_strategy == GitStrategy::RepoCommitted {
                warnings.push(
                    "git_strategy is now repo-committed: compiled artifacts will be tracked in Git."
                        .to_string(),
                );
            }
            let payload = serde_json::json!({
                "project": proj.project,
                "git_strategy": proj.git_strategy,
                "snapshot_id": snap,
            });
            Ok(CommandOutput::ok(
                &payload,
                format!("Updated project git_strategy to {:?}.", proj.git_strategy),
            )?
            .with_warnings(warnings)
            .with_next_actions(["skillscene compile --scope project --dry-run"]))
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
        "SkillScene compile [{}] scope={} actions={} removed={} drift={}",
        mode_label,
        report.scope.as_str(),
        report.actions.len(),
        report.removed.len(),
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

#[derive(Debug, Serialize)]
struct UndoReport {
    snapshot_id: String,
    reason: String,
    scope: String,
    dry_run: bool,
    restored_files: Vec<String>,
    kept_copies_available: Vec<KeptCopyRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    compile_report: Option<CompileReport>,
}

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

pub fn handle_undo(ctx: &CliContext, args: UndoArgs) -> Result<CommandOutput> {
    let mut db = open_db(ctx)?;
    let record = select_undo_snapshot(ctx, &db, args.snap_id.as_deref())?;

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

    if args.dry_run {
        let report = UndoReport {
            snapshot_id: record.id.clone(),
            reason: record.reason.clone(),
            scope: record.scope.clone(),
            dry_run: true,
            restored_files,
            kept_copies_available: record.kept_copies.clone(),
            compile_report: None,
        };
        let human = format!(
            "Undo [DRY-RUN] would restore snapshot '{}' (reason: {}, scope: {}) across {} config file(s) and recompile.",
            report.snapshot_id,
            report.reason,
            report.scope,
            report.restored_files.len()
        );
        return CommandOutput::ok(&report, human);
    }

    // Step 1: Restore declarative config files under exclusive lock, then drop lock before calling `compile`!
    // NOTE: We intentionally preserve current `state.db` deployment records so `compile` accurately sees
    // what is on disk right now, cleanly removes stale artifacts, and avoids false `E_TARGET_CONFLICT`.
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

    // Step 2: Deterministically recompile to reconcile host directories back to restored config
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
            force: args.force,
            shared: args.shared,
            allow_downgrade: args.allow_downgrade,
            write_lockfile: record.lockfile_json.is_some(),
        },
    )?;

    let warnings = compile_report.warnings.clone();
    let report = UndoReport {
        snapshot_id: record.id.clone(),
        reason: record.reason.clone(),
        scope: record.scope.clone(),
        dry_run: false,
        restored_files,
        kept_copies_available: record.kept_copies.clone(),
        compile_report: Some(compile_report),
    };

    let human = format!(
        "Restored snapshot '{}' (reason: {}) and deterministically recompiled scope '{}'.",
        report.snapshot_id, report.reason, report.scope
    );
    Ok(CommandOutput::ok(&report, human)?.with_warnings(warnings))
}

// ============================================================================
// `bridge` subcommands
// ============================================================================

#[derive(Debug, Serialize)]
struct BridgeStatusOutput {
    bridge_path: PathBuf,
    version_file: PathBuf,
    current_version: String,
    bridge: BridgeStatus,
    meta_skill_installed: bool,
    meta_skill_in_global_direct: bool,
}

#[derive(Debug, Serialize)]
struct BridgeInstallOutput {
    bridge_path: PathBuf,
    version: String,
    meta_skill_installed: bool,
    meta_skill_promoted: bool,
}

fn install_bundled_meta_skill(
    ctx: &CliContext,
    db: &mut StateDb,
    explicit_path: Option<&Path>,
    overwrite: bool,
) -> Result<()> {
    if let Some(p) = explicit_path {
        add_skill(
            &ctx.paths,
            db,
            AddSkillOptions {
                source: p.to_string_lossy().into_owned(),
                skill_id: Some("manage-skillscene".to_string()),
                subpath: None,
                git_ref: None,
                overwrite,
            },
        )?;
        return Ok(());
    }

    // Prefer repository local meta-skill if present in cwd, else materialize embedded SKILL.md
    let cwd_candidate = ctx.project_root.join("meta-skill/manage-skillscene");
    if cwd_candidate.join("SKILL.md").is_file() {
        add_skill(
            &ctx.paths,
            db,
            AddSkillOptions {
                source: cwd_candidate.to_string_lossy().into_owned(),
                skill_id: Some("manage-skillscene".to_string()),
                subpath: None,
                git_ref: None,
                overwrite,
            },
        )?;
        return Ok(());
    }

    let tmp_dir = ctx
        .paths
        .home()
        .join(format!(".meta-skill-stage-{}", std::process::id()));
    if tmp_dir.exists() {
        let _ = fs::remove_dir_all(&tmp_dir);
    }
    fs::create_dir_all(&tmp_dir)?;
    fs::write(tmp_dir.join("SKILL.md"), BUNDLED_META_SKILL_MD)?;

    let res = add_skill(
        &ctx.paths,
        db,
        AddSkillOptions {
            source: tmp_dir.to_string_lossy().into_owned(),
            skill_id: Some("manage-skillscene".to_string()),
            subpath: None,
            git_ref: None,
            overwrite,
        },
    );
    let _ = fs::remove_dir_all(&tmp_dir);
    res?;
    Ok(())
}

pub fn handle_bridge(ctx: &CliContext, cmd: BridgeCommand) -> Result<CommandOutput> {
    match cmd {
        BridgeCommand::Status => {
            let db = open_db(ctx)?;
            let bridge = ctx.paths.check_bridge_status(env!("CARGO_PKG_VERSION"))?;
            let meta_skill_installed = db.get_skill("manage-skillscene")?.is_some();
            let global_cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
            let meta_skill_in_global_direct = global_cfg
                .direct
                .iter()
                .any(|d| d.id == "manage-skillscene");

            let out = BridgeStatusOutput {
                bridge_path: ctx.paths.bridge_binary(),
                version_file: ctx.paths.bridge_version_file(),
                current_version: env!("CARGO_PKG_VERSION").to_string(),
                bridge,
                meta_skill_installed,
                meta_skill_in_global_direct,
            };
            let human = format!(
                "CLI bridge: {:?} ({}) | manage-skillscene installed: {}, global Tier 0: {}",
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
                // Default overwrite=true when refreshing bundled manage-skillscene if already installed
                let should_overwrite =
                    overwrite || ctx.paths.skill_dir("manage-skillscene").exists();
                install_bundled_meta_skill(
                    ctx,
                    &mut db,
                    meta_skill_path.as_deref(),
                    should_overwrite,
                )?;
                meta_installed = true;
            }

            if promote_meta_skill {
                let mut cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
                if !cfg.direct.iter().any(|d| d.id == "manage-skillscene") {
                    cfg.direct.push(DirectSkillEntry {
                        id: "manage-skillscene".to_string(),
                        reason: Some("control-plane".to_string()),
                    });
                    cfg.save(&ctx.paths.scenes_yaml())?;
                }
                meta_promoted = true;
            }

            let out = BridgeInstallOutput {
                bridge_path: bridge_path.clone(),
                version: env!("CARGO_PKG_VERSION").to_string(),
                meta_skill_installed: meta_installed,
                meta_skill_promoted: meta_promoted,
            };

            let mut next_actions = Vec::new();
            if meta_promoted {
                next_actions.push("skillscene compile --scope global --dry-run".to_string());
            } else if meta_installed {
                next_actions.push(
                    "skillscene scene promote manage-skillscene --to tier0 --scope global"
                        .to_string(),
                );
            }

            let human = format!(
                "Installed CLI bridge v{} to {} (meta-skill installed: {}, promoted: {})",
                out.version,
                out.bridge_path.display(),
                out.meta_skill_installed,
                out.meta_skill_promoted
            );
            Ok(CommandOutput::ok(&out, human)?.with_next_actions(next_actions))
        }
    }
}
