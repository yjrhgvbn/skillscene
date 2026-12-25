use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use chrono::{Duration, Utc};
use serde::{Deserialize, Serialize};

use crate::adapters::ToolRegistry;
use crate::cli::{AuditArgs, CliContext, CommandOutput, StatusArgs};
use crate::compiler::planner::{build_compile_plan, CompileScope, PlanRequest, ResolvedMountMode};
use crate::compiler::tier1::{render_scene_entry_skill_md, PathRewriteTarget};
use crate::compiler::{compile, CompileOptions};
use crate::error::Result;
use crate::schema::{
    is_claude_reserved_name, scan_skill_dir_lenient, validate_extends_entry, GlobalConfig,
    ProjectConfig, SceneMountMode, Tier1CapabilityPolicy, TriggerMode,
    CLAUDE_COMBINED_DESC_LIMIT_CHARS,
};
use crate::search::preprocess_search_tokens;
use crate::store::{BridgeStatus, DeploymentRecord, StateDb, Tier2LoadStat};

const DEFAULT_CLAUDE_BUDGET_CHARS: usize = 16_000;
const DEFAULT_CODEX_BUDGET_BYTES: usize = 8_000;
const STOP_WORDS: &[&str] = &[
    "the", "and", "for", "with", "when", "use", "only", "from", "into", "that", "this", "your",
    "any", "all", "are", "not", "can", "via", "code", "skill", "skills", "rules", "guide",
    "guidelines", "patterns", "tools", "tasks",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostBudgetSummary {
    pub tool: String,
    pub display_name: String,
    pub tier0_count: usize,
    pub tier0_stub_count: usize,
    pub tier1_scene_count: usize,
    pub deployed_count: usize,
    pub description_chars: usize,
    pub description_bytes: usize,
    pub stub_description_bytes: usize,
    pub reference_budget: usize,
    pub reference_unit: String,
    pub utilization_pct: f64,
    pub codex_over_256b_count: usize,
    pub max_stub_entries_warn: usize,
    pub stub_noise_exceeded: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StubStatusEntry {
    pub skill_id: String,
    pub artifact_name: String,
    pub stub_description: String,
    pub description_bytes: usize,
    pub referenced_by_scenes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScopeStatusSummary {
    pub scope: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_root: Option<String>,
    pub declared_direct: Vec<String>,
    pub declared_stubs: Vec<StubStatusEntry>,
    pub tier0_stub_count: usize,
    pub declared_scenes: Vec<SceneStatusEntry>,
    pub deployed: Vec<DeploymentRecord>,
    pub host_budgets: Vec<HostBudgetSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SceneStatusEntry {
    pub scene_id: String,
    pub artifact_name: String,
    pub mode: TriggerMode,
    pub member_count: usize,
    pub inline_count: usize,
    pub stub_count: usize,
    pub direct_ref_count: usize,
    pub description_chars: usize,
    pub description_bytes: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatusReport {
    pub version: String,
    pub home: String,
    pub bridge_status: BridgeStatus,
    pub library_total: usize,
    pub tier2_pool_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub global: Option<ScopeStatusSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<ScopeStatusSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DoctorFinding {
    /// `"error" | "warning" | "info"`
    pub severity: String,
    pub category: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    pub subject: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DoctorSummary {
    pub errors: usize,
    pub warnings: usize,
    pub info: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DoctorReport {
    pub healthy: bool,
    pub bridge_status: BridgeStatus,
    pub summary: DoctorSummary,
    pub findings: Vec<DoctorFinding>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Tier2AuditSection {
    pub observability: String,
    pub window_days: i64,
    pub since: String,
    pub pool_total: usize,
    pub active_count: usize,
    pub zero_load_count: usize,
    pub loads: Vec<Tier2LoadStat>,
    pub zero_load_skills: Vec<String>,
    pub promotion_candidates: Vec<Tier2LoadStat>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StaticTierItem {
    pub scope: String,
    pub tier: String,
    pub id: String,
    pub description_bytes: usize,
    pub capabilities: Vec<String>,
    pub deployed_tools: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub referenced_by_scenes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Tier0Tier1StaticSection {
    pub observability: String,
    pub disclaimer: String,
    pub tier0_count: usize,
    pub tier0_stub_count: usize,
    pub tier1_scene_count: usize,
    pub drift_count: usize,
    pub items: Vec<StaticTierItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditReport {
    pub library_total: usize,
    pub tier2_observed: Tier2AuditSection,
    pub tier0_tier1_static: Tier0Tier1StaticSection,
}

fn open_readonly_db(ctx: &CliContext) -> Result<StateDb> {
    ctx.paths.ensure_layout()?;
    StateDb::open(&ctx.paths.state_db())
}

fn render_bar(used: usize, total: usize, width: usize) -> String {
    if total == 0 {
        return format!("[{}]", "░".repeat(width));
    }
    let ratio = (used as f64 / total as f64).clamp(0.0, 1.0);
    let filled = (ratio * width as f64).round() as usize;
    let empty = width.saturating_sub(filled);
    format!("[{}{}]", "█".repeat(filled), "░".repeat(empty))
}

fn build_host_budgets(
    scope_plan: &crate::compiler::planner::ScopePlan,
    registry: &ToolRegistry,
    deployed: &[DeploymentRecord],
) -> Vec<HostBudgetSummary> {
    let mut out = Vec::new();
    let max_stub_entries_warn = scope_plan.budget_guard.max_stub_entries_warn;
    let tier0_count = scope_plan.direct_skills.len();
    let tier0_stub_count = scope_plan.tier0_stubs.len();
    let stub_noise_exceeded = tier0_count + tier0_stub_count > max_stub_entries_warn;

    for tool in &scope_plan.effective_tools {
        let display_name = registry
            .get(tool)
            .map(|a| a.display_name.clone())
            .unwrap_or_else(|| tool.as_str().to_string());
        let mut desc_chars = 0usize;
        let mut desc_bytes = 0usize;
        let mut stub_desc_bytes = 0usize;
        let mut over_256 = 0usize;

        for direct in &scope_plan.direct_skills {
            desc_chars += direct.analysis.description_chars;
            desc_bytes += direct.analysis.description_bytes;
            if direct.analysis.description_bytes > scope_plan.budget_guard.codex_desc_warn_bytes {
                over_256 += 1;
            }
        }
        for stub in &scope_plan.tier0_stubs {
            let sd = stub.stub_description.trim();
            desc_chars += sd.chars().count();
            desc_bytes += sd.len();
            stub_desc_bytes += sd.len();
            if sd.len() > scope_plan.budget_guard.codex_desc_warn_bytes {
                over_256 += 1;
            }
        }
        for scene in &scope_plan.scenes {
            let d = scene.trigger.description.trim();
            desc_chars += d.chars().count();
            desc_bytes += d.len();
            if d.len() > scope_plan.budget_guard.codex_desc_warn_bytes {
                over_256 += 1;
            }
        }

        let (reference_budget, reference_unit, used_metric) = if tool.is_codex() {
            (DEFAULT_CODEX_BUDGET_BYTES, "B".to_string(), desc_bytes)
        } else {
            (DEFAULT_CLAUDE_BUDGET_CHARS, "chars".to_string(), desc_chars)
        };
        let utilization_pct = if reference_budget == 0 {
            0.0
        } else {
            ((used_metric as f64 / reference_budget as f64) * 1000.0).round() / 10.0
        };
        let deployed_count = deployed
            .iter()
            .filter(|d| d.target_tool == tool.as_str())
            .count();

        out.push(HostBudgetSummary {
            tool: tool.as_str().to_string(),
            display_name,
            tier0_count,
            tier0_stub_count,
            tier1_scene_count: scope_plan.scenes.len(),
            deployed_count,
            description_chars: desc_chars,
            description_bytes: desc_bytes,
            stub_description_bytes: stub_desc_bytes,
            reference_budget,
            reference_unit,
            utilization_pct,
            codex_over_256b_count: over_256,
            max_stub_entries_warn,
            stub_noise_exceeded,
        });
    }
    out
}

fn summarize_scope_from_plan(
    scope_plan: &crate::compiler::planner::ScopePlan,
    registry: &ToolRegistry,
    deployed: Vec<DeploymentRecord>,
) -> ScopeStatusSummary {
    let host_budgets = build_host_budgets(scope_plan, registry, &deployed);
    let declared_stubs: Vec<StubStatusEntry> = scope_plan
        .tier0_stubs
        .iter()
        .map(|st| StubStatusEntry {
            skill_id: st.skill_id.clone(),
            artifact_name: st.artifact_name.clone(),
            stub_description: st.stub_description.clone(),
            description_bytes: st.stub_description.len(),
            referenced_by_scenes: st.referenced_by_scenes.clone(),
        })
        .collect();
    let tier0_stub_count = declared_stubs.len();

    ScopeStatusSummary {
        scope: scope_plan.scope.as_str().to_string(),
        project_root: scope_plan
            .project_root
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned()),
        declared_direct: scope_plan
            .direct_skills
            .iter()
            .map(|d| d.artifact_name.clone())
            .collect(),
        declared_stubs,
        tier0_stub_count,
        declared_scenes: scope_plan
            .scenes
            .iter()
            .map(|s| {
                let inline_count = s
                    .members
                    .iter()
                    .filter(|m| m.resolved_mount == ResolvedMountMode::Inline)
                    .count();
                let stub_count = s
                    .members
                    .iter()
                    .filter(|m| m.resolved_mount == ResolvedMountMode::Stub)
                    .count();
                let direct_ref_count = s
                    .members
                    .iter()
                    .filter(|m| m.resolved_mount == ResolvedMountMode::DirectReference)
                    .count();
                SceneStatusEntry {
                    scene_id: s.scene_id.clone(),
                    artifact_name: s.artifact_name.clone(),
                    mode: s.trigger.mode,
                    member_count: s.members.len(),
                    inline_count,
                    stub_count,
                    direct_ref_count,
                    description_chars: s.trigger.description.trim().chars().count(),
                    description_bytes: s.trigger.description.trim().len(),
                }
            })
            .collect(),
        deployed,
        host_budgets,
    }
}

/// Combined health bundle computed in a SINGLE pass (avoids redundant compile-plan & drift checks).
#[derive(Debug, Clone)]
pub struct HealthBundle {
    pub status: StatusReport,
    pub doctor: DoctorReport,
    pub audit: AuditReport,
    pub max_scene_body_bytes: usize,
    pub max_scene_body_limit_bytes: usize,
    pub in_sync: bool,
    pub pending_changes: usize,
    pub drift_count: usize,
    pub warnings: Vec<String>,
}

/// Computes status, doctor, audit, sync drift, and max scene body bytes in a SINGLE pass
/// (1 compile plan + 1 read-only check instead of 8+ redundant full scans).
pub fn compute_health_bundle(ctx: &CliContext, scope: CompileScope) -> Result<HealthBundle> {
    let mut db = open_readonly_db(ctx)?;
    let bridge_status = ctx.paths.check_bridge_status(env!("CARGO_PKG_VERSION"))?;
    let all_skills = db.list_skills()?;
    let library_total = all_skills.len();
    let global_cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml()).unwrap_or_default();
    let max_scene_body_limit_bytes = global_cfg
        .defaults
        .budget_guard
        .max_scene_body_kb
        .max(crate::schema::DEFAULT_MAX_SCENE_BODY_KB)
        * 1000;

    let project_exists = ctx.project_root.join(".skillscene.yaml").is_file();
    let project_arg = if project_exists || scope == CompileScope::Project {
        Some(ctx.project_root.as_path())
    } else {
        None
    };

    // 1. Build CompilePlan ONCE
    let mut warnings = Vec::new();
    let mut global_summary = None;
    let mut project_summary = None;
    let mut tier2_pool_count = library_total;
    let mut max_scene_body_bytes = 0usize;

    let plan_res = build_compile_plan(
        &ctx.paths,
        &db,
        &PlanRequest {
            scope,
            project_root: project_arg,
            user_home: &ctx.user_home,
            target_filter: None,
            allow_downgrade: true,
        },
    );

    let all_deployments = db.list_deployments(None, None)?;
    let skill_map: BTreeMap<&str, _> = all_skills.iter().map(|s| (s.id.as_str(), s)).collect();
    let mut mounted_ids = BTreeSet::new();
    let mut static_items = Vec::new();
    let mut tier0_count = 0usize;
    let mut tier0_stub_count = 0usize;
    let mut tier1_scene_count = 0usize;
    let mut findings = Vec::new();
    let mut scene_descs: BTreeMap<String, String> = BTreeMap::new();

    match &bridge_status {
        BridgeStatus::Missing => {
            findings.push(DoctorFinding {
                severity: "warning".to_string(),
                category: "bridge".to_string(),
                code: None,
                subject: ctx.paths.bridge_binary().to_string_lossy().into_owned(),
                message: "CLI bridge (~/.skillscene/bin/skillscene) is not installed".to_string(),
                hint: Some("Run `skillscene bridge install --with-meta-skill`.".to_string()),
            });
        }
        BridgeStatus::Outdated { installed, current } => {
            findings.push(DoctorFinding {
                severity: "warning".to_string(),
                category: "bridge".to_string(),
                code: None,
                subject: ctx.paths.bridge_binary().to_string_lossy().into_owned(),
                message: format!(
                    "CLI bridge version '{}' differs from running binary '{}'",
                    installed, current
                ),
                hint: Some("Run `skillscene bridge install` to refresh the bridge.".to_string()),
            });
        }
        BridgeStatus::UpToDate { .. } => {}
    }

    match &plan_res {
        Ok(plan) => {
            let registry = ToolRegistry::with_custom(&plan.custom_tools);
            warnings.extend(plan.warnings.clone());

            if let Some(ref g) = plan.global {
                tier2_pool_count = g.tier2_pool_ids.len();
                let deployed: Vec<_> = all_deployments
                    .iter()
                    .filter(|d| d.scope == "global" && d.project_root.is_empty())
                    .cloned()
                    .collect();
                global_summary = Some(summarize_scope_from_plan(g, &registry, deployed));
            }
            if let Some(ref p) = plan.project {
                let pr_str = ctx.project_root.to_string_lossy().into_owned();
                let deployed: Vec<_> = all_deployments
                    .iter()
                    .filter(|d| d.scope == "project" && d.project_root == pr_str)
                    .cloned()
                    .collect();
                if global_summary.is_none() {
                    tier2_pool_count = p.tier2_pool_ids.len();
                }
                project_summary = Some(summarize_scope_from_plan(p, &registry, deployed));
            }

            // Compute static audit items, scene body bytes, and overlap checks from the SAME plan!
            for sp in [&plan.global, &plan.project].into_iter().flatten() {
                let scope_str = sp.scope.as_str();
                let pr_str = sp
                    .project_root
                    .as_deref()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default();

                for d in &sp.direct_skills {
                    tier0_count += 1;
                    if let Some(id) = d.source.skill_id() {
                        mounted_ids.insert(id.to_string());
                    }
                    let deployed_tools: Vec<String> = all_deployments
                        .iter()
                        .filter(|dep| {
                            dep.scope == scope_str
                                && dep.project_root == pr_str
                                && dep.artifact_name == d.artifact_name
                        })
                        .map(|dep| dep.target_tool.clone())
                        .collect();
                    let rec = d.source.skill_id().and_then(|id| skill_map.get(id));
                    static_items.push(StaticTierItem {
                        scope: scope_str.to_string(),
                        tier: "tier0".to_string(),
                        id: d.artifact_name.clone(),
                        description_bytes: d.analysis.description_bytes,
                        capabilities: d
                            .analysis
                            .capabilities
                            .iter()
                            .map(|c| c.as_str().to_string())
                            .collect(),
                        deployed_tools,
                        updated_at: rec.map(|r| r.updated_at.clone()),
                        referenced_by_scenes: Vec::new(),
                    });
                }

                for st in &sp.tier0_stubs {
                    tier0_stub_count += 1;
                    mounted_ids.insert(st.skill_id.clone());
                    let deployed_tools: Vec<String> = all_deployments
                        .iter()
                        .filter(|dep| {
                            dep.scope == scope_str
                                && dep.project_root == pr_str
                                && dep.artifact_name == st.artifact_name
                                && dep.tier == "tier0_stub"
                        })
                        .map(|dep| dep.target_tool.clone())
                        .collect();
                    let rec = skill_map.get(st.skill_id.as_str());
                    static_items.push(StaticTierItem {
                        scope: scope_str.to_string(),
                        tier: "tier0_stub".to_string(),
                        id: st.artifact_name.clone(),
                        description_bytes: st.stub_description.len(),
                        capabilities: st
                            .analysis
                            .capabilities
                            .iter()
                            .map(|c| c.as_str().to_string())
                            .collect(),
                        deployed_tools,
                        updated_at: rec.map(|r| r.updated_at.clone()),
                        referenced_by_scenes: st.referenced_by_scenes.clone(),
                    });
                }

                for sc in &sp.scenes {
                    tier1_scene_count += 1;
                    scene_descs
                        .entry(sc.scene_id.clone())
                        .or_insert_with(|| sc.trigger.description.trim().to_string());
                    for m in &sc.members {
                        mounted_ids.insert(m.skill_id.clone());
                    }
                    // Render entry SKILL.md purely in-memory (0 disk I/O!)
                    match render_scene_entry_skill_md(
                        sc,
                        &PathRewriteTarget::ClaudeSkillDir,
                        &sp.budget_guard,
                    ) {
                        Ok((_, body_bytes)) => {
                            max_scene_body_bytes = max_scene_body_bytes.max(body_bytes);
                        }
                        Err(err) => {
                            findings.push(DoctorFinding {
                                severity: "error".to_string(),
                                category: "scene_body_budget".to_string(),
                                code: Some(err.code().as_str().to_string()),
                                subject: sc.artifact_name.clone(),
                                message: err.to_string(),
                                hint: err.hint().map(ToString::to_string),
                            });
                        }
                    }

                    let deployed_tools: Vec<String> = all_deployments
                        .iter()
                        .filter(|dep| {
                            dep.scope == scope_str
                                && dep.project_root == pr_str
                                && dep.artifact_name == sc.artifact_name
                        })
                        .map(|dep| dep.target_tool.clone())
                        .collect();
                    static_items.push(StaticTierItem {
                        scope: scope_str.to_string(),
                        tier: "tier1".to_string(),
                        id: sc.artifact_name.clone(),
                        description_bytes: sc.trigger.description.trim().len(),
                        capabilities: vec!["pure_knowledge".to_string()],
                        deployed_tools,
                        updated_at: None,
                        referenced_by_scenes: Vec::new(),
                    });
                }
            }
            check_scene_overlaps(&scene_descs, &mut findings);
        }
        Err(err) => {
            warnings.push(format!("Could not build full compile plan: {err}"));
            findings.push(DoctorFinding {
                severity: "error".to_string(),
                category: "config".to_string(),
                code: Some(err.code().as_str().to_string()),
                subject: ctx.paths.scenes_yaml().to_string_lossy().into_owned(),
                message: err.to_string(),
                hint: err.hint().map(ToString::to_string),
            });
        }
    }

    // 2. Run compile(check: true) ONCE and share drift across Doctor + Audit + SyncStatus!
    let check_report = compile(
        &ctx.paths,
        &mut db,
        &CompileOptions {
            scope: if project_exists {
                CompileScope::All
            } else {
                CompileScope::Global
            },
            project_root: project_exists.then(|| ctx.project_root.clone()),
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
    );

    let (in_sync, pending_changes, drift_count) = match check_report {
        Ok(rep) => {
            let changed_actions = rep
                .actions
                .iter()
                .filter(|a| a.action != "unchanged")
                .count();
            for drift in &rep.drift {
                findings.push(DoctorFinding {
                    severity: "warning".to_string(),
                    category: "drift".to_string(),
                    code: None,
                    subject: drift.path.clone(),
                    message: format!("[{}] {}", drift.kind, drift.detail),
                    hint: Some("Click Sync to reconcile.".to_string()),
                });
            }
            let dc = rep.drift.len();
            let pc = dc.max(changed_actions);
            (rep.in_sync && pc == 0, pc, dc)
        }
        Err(_) => (false, 1, 1),
    };

    let errors = findings.iter().filter(|f| f.severity == "error").count();
    let warnings_cnt = findings.iter().filter(|f| f.severity == "warning").count();
    let info_cnt = findings.iter().filter(|f| f.severity == "info").count();
    let doctor = DoctorReport {
        healthy: errors == 0 && warnings_cnt == 0,
        bridge_status: bridge_status.clone(),
        summary: DoctorSummary {
            errors,
            warnings: warnings_cnt,
            info: info_cnt,
        },
        findings,
    };

    // 3. Tier 2 exact load stats
    let days = 30i64;
    let since = (Utc::now() - Duration::days(days)).to_rfc3339();
    let excluded_t2: BTreeSet<&str> = global_cfg
        .tier2
        .exclude_from_search
        .iter()
        .map(String::as_str)
        .collect();
    let tier2_pool: Vec<String> = all_skills
        .iter()
        .map(|s| s.id.clone())
        .filter(|id| !mounted_ids.contains(id) && !excluded_t2.contains(id.as_str()))
        .collect();
    let loads = db.tier2_load_stats(Some(&since))?;
    let active_ids: BTreeSet<&str> = loads.iter().map(|s| s.skill_id.as_str()).collect();
    let zero_load_skills: Vec<String> = tier2_pool
        .iter()
        .filter(|id| !active_ids.contains(id.as_str()))
        .cloned()
        .collect();
    let promotion_candidates: Vec<Tier2LoadStat> = loads
        .iter()
        .filter(|s| s.load_count >= 3 && tier2_pool.contains(&s.skill_id))
        .cloned()
        .collect();

    let audit = AuditReport {
        library_total,
        tier2_observed: Tier2AuditSection {
            observability: "exact_cli_telemetry".to_string(),
            window_days: days,
            since,
            pool_total: tier2_pool.len(),
            active_count: loads.len(),
            zero_load_count: zero_load_skills.len(),
            loads,
            zero_load_skills,
            promotion_candidates,
        },
        tier0_tier1_static: Tier0Tier1StaticSection {
            observability: "static_health_only".to_string(),
            disclaimer: "Direct skills and scenes are read directly by AI tools without passing through SkillScene.".to_string(),
            tier0_count,
            tier0_stub_count,
            tier1_scene_count,
            drift_count,
            items: static_items,
        },
    };

    let status = StatusReport {
        version: env!("CARGO_PKG_VERSION").to_string(),
        home: ctx.paths.home().to_string_lossy().into_owned(),
        bridge_status,
        library_total,
        tier2_pool_count,
        global: global_summary,
        project: project_summary,
    };

    Ok(HealthBundle {
        status,
        doctor,
        audit,
        max_scene_body_bytes,
        max_scene_body_limit_bytes,
        in_sync,
        pending_changes,
        drift_count,
        warnings,
    })
}

/// Computes read-only status across requested scopes (shared by CLI `status` and Web UI `/api/overview`).
pub fn compute_status(ctx: &CliContext, scope: CompileScope) -> Result<(StatusReport, Vec<String>)> {
    let db = open_readonly_db(ctx)?;
    let bridge_status = ctx.paths.check_bridge_status(env!("CARGO_PKG_VERSION"))?;
    let all_skills = db.list_skills()?;
    let library_total = all_skills.len();

    let project_exists = ctx.project_root.join(".skillscene.yaml").is_file();
    let project_arg = if project_exists || scope == CompileScope::Project {
        Some(ctx.project_root.as_path())
    } else {
        None
    };

    let mut warnings = Vec::new();
    let mut global_summary = None;
    let mut project_summary = None;
    let mut tier2_pool_count = library_total;

    match build_compile_plan(
        &ctx.paths,
        &db,
        &PlanRequest {
            scope,
            project_root: project_arg,
            user_home: &ctx.user_home,
            target_filter: None,
            allow_downgrade: true,
        },
    ) {
        Ok(plan) => {
            let registry = ToolRegistry::with_custom(&plan.custom_tools);
            warnings.extend(plan.warnings);
            if let Some(ref g) = plan.global {
                tier2_pool_count = g.tier2_pool_ids.len();
                let deployed = db.list_deployments(Some("global"), Some(""))?;
                global_summary = Some(summarize_scope_from_plan(g, &registry, deployed));
            }
            if let Some(ref p) = plan.project {
                let pr_str = ctx.project_root.to_string_lossy().into_owned();
                let deployed = db.list_deployments(Some("project"), Some(&pr_str))?;
                if global_summary.is_none() {
                    tier2_pool_count = p.tier2_pool_ids.len();
                }
                project_summary = Some(summarize_scope_from_plan(p, &registry, deployed));
            }
        }
        Err(err) => {
            warnings.push(format!(
                "Could not build full compile plan for status ({}): showing persisted deployments only",
                err
            ));
            if scope.includes_global() {
                let deployed = db.list_deployments(Some("global"), Some(""))?;
                let stub_count = deployed.iter().filter(|d| d.tier == "tier0_stub").count();
                global_summary = Some(ScopeStatusSummary {
                    scope: "global".to_string(),
                    project_root: None,
                    declared_direct: Vec::new(),
                    declared_stubs: Vec::new(),
                    tier0_stub_count: stub_count,
                    declared_scenes: Vec::new(),
                    deployed,
                    host_budgets: Vec::new(),
                });
            }
            if scope.includes_project() && project_exists {
                let pr_str = ctx.project_root.to_string_lossy().into_owned();
                let deployed = db.list_deployments(Some("project"), Some(&pr_str))?;
                let stub_count = deployed.iter().filter(|d| d.tier == "tier0_stub").count();
                project_summary = Some(ScopeStatusSummary {
                    scope: "project".to_string(),
                    project_root: Some(pr_str),
                    declared_direct: Vec::new(),
                    declared_stubs: Vec::new(),
                    tier0_stub_count: stub_count,
                    declared_scenes: Vec::new(),
                    deployed,
                    host_budgets: Vec::new(),
                });
            }
        }
    }

    let report = StatusReport {
        version: env!("CARGO_PKG_VERSION").to_string(),
        home: ctx.paths.home().to_string_lossy().into_owned(),
        bridge_status,
        library_total,
        tier2_pool_count,
        global: global_summary,
        project: project_summary,
    };
    Ok((report, warnings))
}

/// Implements `skillscene status`.
pub fn handle_status(ctx: &CliContext, args: StatusArgs) -> Result<CommandOutput> {
    let (report, warnings) = compute_status(ctx, args.scope.into())?;

    let mut lines = Vec::new();
    lines.push(format!(
        "SkillScene v{}  |  home: {}  |  library: {} (Tier 2 pool: {})",
        report.version, report.home, report.library_total, report.tier2_pool_count
    ));
    lines.push(format!("CLI bridge: {:?}", report.bridge_status));

    for sec in [&report.global, &report.project].into_iter().flatten() {
        lines.push(String::new());
        match &sec.project_root {
            Some(pr) => lines.push(format!("== Scope: {} ({}) ==", sec.scope, pr)),
            None => lines.push(format!("== Scope: {} ==", sec.scope)),
        }
        lines.push(format!(
            "  Tier 0 direct ({}): {}",
            sec.declared_direct.len(),
            if sec.declared_direct.is_empty() {
                "(none)".to_string()
            } else {
                sec.declared_direct.join(", ")
            }
        ));
        if sec.declared_stubs.is_empty() {
            lines.push("  Tier 0-Stub (0): (none)".to_string());
        } else {
            lines.push(format!("  Tier 0-Stub ({}):", sec.declared_stubs.len()));
            for st in &sec.declared_stubs {
                lines.push(format!(
                    "    - {} ({}, {}B)",
                    st.artifact_name, st.stub_description, st.description_bytes
                ));
            }
        }
        if sec.declared_scenes.is_empty() {
            lines.push("  Tier 1 scenes (0): (none)".to_string());
        } else {
            lines.push(format!("  Tier 1 scenes ({}):", sec.declared_scenes.len()));
            for sc in &sec.declared_scenes {
                lines.push(format!(
                    "    - {} ({:?}, {} skills [inline={}, stub={}, direct={}], {} chars / {}B)",
                    sc.artifact_name,
                    sc.mode,
                    sc.member_count,
                    sc.inline_count,
                    sc.stub_count,
                    sc.direct_ref_count,
                    sc.description_chars,
                    sc.description_bytes
                ));
            }
        }
        for hb in &sec.host_budgets {
            let used = if hb.reference_unit == "B" {
                hb.description_bytes
            } else {
                hb.description_chars
            };
            let bar = render_bar(used, hb.reference_budget, 12);
            let noise_tag = if hb.stub_noise_exceeded {
                format!(
                    " | WARN: direct+stubs={} > {}",
                    hb.tier0_count + hb.tier0_stub_count,
                    hb.max_stub_entries_warn
                )
            } else {
                String::new()
            };
            lines.push(format!(
                "  [{}] {} {} / {} {} ({:.1}%) | stubs: {} ({}B) | deployed: {}{}",
                hb.tool,
                bar,
                used,
                hb.reference_budget,
                hb.reference_unit,
                hb.utilization_pct,
                hb.tier0_stub_count,
                hb.stub_description_bytes,
                hb.deployed_count,
                noise_tag
            ));
        }
    }

    Ok(CommandOutput::ok(&report, lines.join("\n"))?.with_warnings(warnings))
}

fn keyword_set(text: &str) -> BTreeSet<String> {
    let stops: BTreeSet<&str> = STOP_WORDS.iter().copied().collect();
    preprocess_search_tokens(text)
        .split_whitespace()
        .filter(|tok| tok.len() >= 3 && !stops.contains(*tok))
        .map(ToString::to_string)
        .collect()
}

fn check_scene_overlaps(
    scenes: &BTreeMap<String, String>,
    findings: &mut Vec<DoctorFinding>,
) {
    let entries: Vec<(&String, BTreeSet<String>)> = scenes
        .iter()
        .map(|(id, desc)| (id, keyword_set(desc)))
        .collect();

    for i in 0..entries.len() {
        for j in (i + 1)..entries.len() {
            let (id_a, set_a) = &entries[i];
            let (id_b, set_b) = &entries[j];
            if set_a.is_empty() || set_b.is_empty() {
                continue;
            }
            let shared: Vec<String> = set_a.intersection(set_b).cloned().collect();
            let union_len = set_a.union(set_b).count();
            let jaccard = if union_len == 0 {
                0.0
            } else {
                shared.len() as f64 / union_len as f64
            };
            if shared.len() >= 2 && jaccard >= 0.30 {
                findings.push(DoctorFinding {
                    severity: "warning".to_string(),
                    category: "trigger_overlap".to_string(),
                    code: None,
                    subject: format!("{} <-> {}", id_a, id_b),
                    message: format!(
                        "Scenes '{}' and '{}' share high trigger keyword overlap (Jaccard {:.2}: {})",
                        id_a,
                        id_b,
                        jaccard,
                        shared.join(", ")
                    ),
                    hint: Some(
                        "Refine trigger.description and add mutually exclusive `not_for` boundaries."
                            .to_string(),
                    ),
                });
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn inspect_scene_member_capability(
    ctx: &CliContext,
    db: &StateDb,
    scene_id: &str,
    scene_force_subdir: bool,
    member: &crate::schema::SceneSkillEntry,
    direct_ids: &BTreeSet<&str>,
    policy: Option<Tier1CapabilityPolicy>,
    findings: &mut Vec<DoctorFinding>,
) -> Result<()> {
    let dir = ctx.paths.skill_dir(&member.id);
    if !dir.is_dir() {
        findings.push(DoctorFinding {
            severity: "error".to_string(),
            category: "missing_skill".to_string(),
            code: Some("E_NOT_FOUND".to_string()),
            subject: format!("{scene_id}/{}", member.id),
            message: format!(
                "Skill '{}' referenced by scene '{}' is missing from central store",
                member.id, scene_id
            ),
            hint: Some(format!("Add or adopt '{}' before compiling.", member.id)),
        });
        return Ok(());
    }

    if direct_ids.contains(member.id.as_str()) {
        // Same-scope Tier 0 direct mount takes precedence (DirectReference)
        return Ok(());
    }

    if member.mount != SceneMountMode::Stub && (member.force_subdir || scene_force_subdir) {
        // Explicitly forced into scene-<id>/references/<skill>/ subdirectory
        return Ok(());
    }

    let Ok((analysis, _)) = scan_skill_dir_lenient(&dir) else {
        return Ok(());
    };
    let blocking: Vec<&str> = analysis
        .capabilities
        .iter()
        .filter(|c| c.blocks_tier1())
        .map(|c| c.as_str())
        .collect();
    if blocking.is_empty() {
        return Ok(());
    }

    let _ = db;
    match (member.mount, policy) {
        (SceneMountMode::Inline, Some(_)) => {
            findings.push(DoctorFinding {
                severity: "error".to_string(),
                category: "capability_gate".to_string(),
                code: Some("E_CAPABILITY_VIOLATION".to_string()),
                subject: format!("{scene_id}/{}", member.id),
                message: format!(
                    "Skill '{}' in scene '{}' requests mount=inline but requires native capabilities: {}",
                    member.id,
                    scene_id,
                    blocking.join(", ")
                ),
                hint: Some(format!(
                    "Switch to `--mount stub` (silent native copy) or promote with `skillscene scene promote {} --to tier0`.",
                    member.id
                )),
            });
        }
        (SceneMountMode::Auto, Some(Tier1CapabilityPolicy::Block)) => {
            findings.push(DoctorFinding {
                severity: "error".to_string(),
                category: "capability_gate".to_string(),
                code: Some("E_CAPABILITY_VIOLATION".to_string()),
                subject: format!("{scene_id}/{}", member.id),
                message: format!(
                    "Skill '{}' in Tier 1 scene '{}' has native-only capabilities ({}) under tier1_capability_policy=block",
                    member.id,
                    scene_id,
                    blocking.join(", ")
                ),
                hint: Some(format!(
                    "Promote to Tier 0 with `skillscene scene promote {} --to tier0`, or switch policy to `stub`.",
                    member.id
                )),
            });
        }
        (SceneMountMode::Stub, _) | (SceneMountMode::Auto, Some(Tier1CapabilityPolicy::Stub)) => {
            // Scripted skills mount transparently as native copies.
        }
        (_, None) => {}
    }

    Ok(())
}

fn inspect_config_health(
    ctx: &CliContext,
    db: &StateDb,
    global_cfg: &GlobalConfig,
    findings: &mut Vec<DoctorFinding>,
) -> Result<()> {
    let bg = &global_cfg.defaults.budget_guard;
    let policy = bg.effective_tier1_policy();
    let mut scene_descs: BTreeMap<String, String> = BTreeMap::new();
    let global_direct_ids: BTreeSet<&str> =
        global_cfg.direct.iter().map(|d| d.id.as_str()).collect();

    if global_cfg.direct.len() > 8 {
        findings.push(DoctorFinding {
            severity: "warning".to_string(),
            category: "budget".to_string(),
            code: None,
            subject: "global.direct".to_string(),
            message: format!(
                "Global Tier 0 direct has {} skills (recommended <= 8)",
                global_cfg.direct.len()
            ),
            hint: Some(
                "Demote lower-frequency skills with `skillscene scene demote <id> --to tier2`."
                    .to_string(),
            ),
        });
    }

    for entry in &global_cfg.direct {
        if is_claude_reserved_name(&entry.id) {
            findings.push(DoctorFinding {
                severity: "error".to_string(),
                category: "reserved_name".to_string(),
                code: Some("E_INVALID_CONFIG".to_string()),
                subject: entry.id.clone(),
                message: format!(
                    "Direct skill '{}' collides with Claude Code reserved name",
                    entry.id
                ),
                hint: Some("Rename skill ID before deploying to claude-code.".to_string()),
            });
        }
        let dir = ctx.paths.skill_dir(&entry.id);
        if !dir.is_dir() {
            findings.push(DoctorFinding {
                severity: "error".to_string(),
                category: "missing_skill".to_string(),
                code: Some("E_NOT_FOUND".to_string()),
                subject: entry.id.clone(),
                message: format!(
                    "Declared global Tier 0 skill '{}' is missing from central store",
                    entry.id
                ),
                hint: Some(format!("Install or adopt '{}' into ~/.skillscene/store/.", entry.id)),
            });
            continue;
        }
        if let Ok((analysis, _)) = scan_skill_dir_lenient(&dir) {
            if analysis.description_chars > bg.max_desc_chars {
                findings.push(DoctorFinding {
                    severity: "warning".to_string(),
                    category: "budget".to_string(),
                    code: Some("E_BUDGET_EXCEEDED".to_string()),
                    subject: entry.id.clone(),
                    message: format!(
                        "Tier 0 skill '{}' description is {} chars (> {} limit)",
                        entry.id, analysis.description_chars, bg.max_desc_chars
                    ),
                    hint: Some("Shorten frontmatter description to <= 1,024 chars.".to_string()),
                });
            }
            if analysis.description_bytes > bg.codex_desc_warn_bytes {
                findings.push(DoctorFinding {
                    severity: "warning".to_string(),
                    category: "codex_budget".to_string(),
                    code: None,
                    subject: entry.id.clone(),
                    message: format!(
                        "Tier 0 skill '{}' description is {} bytes (> {}B Codex guideline)",
                        entry.id, analysis.description_bytes, bg.codex_desc_warn_bytes
                    ),
                    hint: Some("Front-load core trigger keywords into the first 220 bytes.".to_string()),
                });
            }
            let when_len = analysis
                .frontmatter
                .extra
                .get("when_to_use")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().chars().count())
                .unwrap_or(0);
            if analysis.description_chars + when_len > CLAUDE_COMBINED_DESC_LIMIT_CHARS {
                findings.push(DoctorFinding {
                    severity: "error".to_string(),
                    category: "budget".to_string(),
                    code: Some("E_BUDGET_EXCEEDED".to_string()),
                    subject: entry.id.clone(),
                    message: format!(
                        "Tier 0 skill '{}' exceeds Claude Code combined 1,536-char limit",
                        entry.id
                    ),
                    hint: Some("Trim description or when_to_use.".to_string()),
                });
            }
        }
    }

    for (scene_id, scene) in &global_cfg.scenes {
        let desc = scene.trigger.description.trim();
        scene_descs.insert(scene_id.clone(), desc.to_string());

        let chars = desc.chars().count();
        if chars > bg.max_desc_chars {
            findings.push(DoctorFinding {
                severity: "error".to_string(),
                category: "budget".to_string(),
                code: Some("E_BUDGET_EXCEEDED".to_string()),
                subject: format!("scene-{scene_id}"),
                message: format!(
                    "Scene '{}' description is {} chars (> {} hard cap)",
                    scene_id, chars, bg.max_desc_chars
                ),
                hint: Some(format!(
                    "Run `skillscene scene edit {} --description ...`",
                    scene_id
                )),
            });
        } else if desc.len() > bg.codex_desc_warn_bytes {
            findings.push(DoctorFinding {
                severity: "warning".to_string(),
                category: "codex_budget".to_string(),
                code: None,
                subject: format!("scene-{scene_id}"),
                message: format!(
                    "Scene '{}' description is {} bytes (> {}B Codex grouped catalog warning)",
                    scene_id,
                    desc.len(),
                    bg.codex_desc_warn_bytes
                ),
                hint: Some("Keep key routing words within the first 220 bytes.".to_string()),
            });
        }

        match scene.trigger.mode {
            TriggerMode::Implicit if scene.skills.len() > 8 => {
                findings.push(DoctorFinding {
                    severity: "warning".to_string(),
                    category: "scene_capacity".to_string(),
                    code: None,
                    subject: format!("scene-{scene_id}"),
                    message: format!(
                        "Implicit scene '{}' has {} skills (recommended <= 8)",
                        scene_id,
                        scene.skills.len()
                    ),
                    hint: Some("Switch mode to `explicit` or split the scene.".to_string()),
                });
            }
            TriggerMode::Explicit | TriggerMode::AgentsMd if scene.skills.len() > 20 => {
                findings.push(DoctorFinding {
                    severity: "warning".to_string(),
                    category: "scene_capacity".to_string(),
                    code: None,
                    subject: format!("scene-{scene_id}"),
                    message: format!(
                        "Scene '{}' has {} skills (recommended <= 20)",
                        scene_id,
                        scene.skills.len()
                    ),
                    hint: Some("Demote long-tail skills to Tier 2 or split the scene.".to_string()),
                });
            }
            _ => {}
        }

        let scene_force_subdir = scene
            .force_subdir
            .unwrap_or(global_cfg.defaults.force_scene_subdir);
        for member in &scene.skills {
            inspect_scene_member_capability(
                ctx,
                db,
                scene_id,
                scene_force_subdir,
                member,
                &global_direct_ids,
                policy,
                findings,
            )?;
        }
    }

    // Check rendered Tier 1 SKILL.md 24 KB ceiling and Tier 0 + Tier 0-Stub noise budget
    let project_opt = if ctx.project_root.join(".skillscene.yaml").is_file() {
        Some(ctx.project_root.as_path())
    } else {
        None
    };
    if let Ok(plan) = build_compile_plan(
        &ctx.paths,
        db,
        &PlanRequest {
            scope: CompileScope::All,
            project_root: project_opt,
            user_home: &ctx.user_home,
            target_filter: None,
            allow_downgrade: true,
        },
    ) {
        for sp in [&plan.global, &plan.project].into_iter().flatten() {
            let total_native = sp.direct_skills.len() + sp.tier0_stubs.len();
            if total_native > sp.budget_guard.max_stub_entries_warn {
                findings.push(DoctorFinding {
                    severity: "warning".to_string(),
                    category: "stub_noise".to_string(),
                    code: None,
                    subject: format!("{}.tier0_stubs", sp.scope.as_str()),
                    message: format!(
                        "Scope '{}' has {} native entries ({} direct + {} stubs), exceeding max_stub_entries_warn ({}) — increases Codex ENTRY_TOKENS=100 catalog overhead",
                        sp.scope.as_str(),
                        total_native,
                        sp.direct_skills.len(),
                        sp.tier0_stubs.len(),
                        sp.budget_guard.max_stub_entries_warn
                    ),
                    hint: Some(
                        "Demote rarely used skills to Tier 2 (`skillscene scene demote <id> --to tier2`)."
                            .to_string(),
                    ),
                });
            }

            for scene in &sp.scenes {
                scene_descs
                    .entry(scene.scene_id.clone())
                    .or_insert_with(|| scene.trigger.description.trim().to_string());
                let target = PathRewriteTarget::ClaudeSkillDir;
                if let Err(err) = render_scene_entry_skill_md(scene, &target, &sp.budget_guard) {
                    findings.push(DoctorFinding {
                        severity: "error".to_string(),
                        category: "scene_body_budget".to_string(),
                        code: Some(err.code().as_str().to_string()),
                        subject: scene.artifact_name.clone(),
                        message: err.to_string(),
                        hint: err.hint().map(ToString::to_string),
                    });
                }
            }
        }
    }

    check_scene_overlaps(&scene_descs, findings);
    Ok(())
}

/// Computes read-only health diagnostics (shared by CLI `doctor` and Web UI `/api/overview`).
pub fn compute_doctor(ctx: &CliContext) -> Result<DoctorReport> {
    let mut db = open_readonly_db(ctx)?;
    let mut findings = Vec::new();

    // 1. CLI bridge check
    let bridge_status = ctx.paths.check_bridge_status(env!("CARGO_PKG_VERSION"))?;
    match &bridge_status {
        BridgeStatus::Missing => {
            findings.push(DoctorFinding {
                severity: "warning".to_string(),
                category: "bridge".to_string(),
                code: None,
                subject: ctx.paths.bridge_binary().to_string_lossy().into_owned(),
                message: "CLI bridge (~/.skillscene/bin/skillscene) is not installed".to_string(),
                hint: Some("Run `skillscene bridge install --with-meta-skill`.".to_string()),
            });
        }
        BridgeStatus::Outdated { installed, current } => {
            findings.push(DoctorFinding {
                severity: "warning".to_string(),
                category: "bridge".to_string(),
                code: None,
                subject: ctx.paths.bridge_binary().to_string_lossy().into_owned(),
                message: format!(
                    "CLI bridge version '{}' differs from running binary '{}'",
                    installed, current
                ),
                hint: Some("Run `skillscene bridge install` to refresh the bridge.".to_string()),
            });
        }
        BridgeStatus::UpToDate { .. } => {}
    }

    // 2. Global config & capability / budget / stub / overlap checks
    let loaded_global = match GlobalConfig::load_or_default(&ctx.paths.scenes_yaml()) {
        Ok(global_cfg) => {
            inspect_config_health(ctx, &db, &global_cfg, &mut findings)?;
            Some(global_cfg)
        }
        Err(err) => {
            findings.push(DoctorFinding {
                severity: "error".to_string(),
                category: "config".to_string(),
                code: Some(err.code().as_str().to_string()),
                subject: ctx.paths.scenes_yaml().to_string_lossy().into_owned(),
                message: err.to_string(),
                hint: err.hint().map(ToString::to_string),
            });
            None
        }
    };

    // 3. Project config check if present (including project scene member capability checks)
    let project_yaml = ctx.project_root.join(".skillscene.yaml");
    let has_project = project_yaml.is_file();
    if has_project {
        match ProjectConfig::load_with_local(&ctx.project_root) {
            Ok(loaded_proj) => {
                if let Some(ref gcfg) = loaded_global {
                    let policy = gcfg.defaults.budget_guard.effective_tier1_policy();
                    let proj_direct_ids: BTreeSet<&str> = loaded_proj
                        .config
                        .direct
                        .add
                        .iter()
                        .map(|d| d.id.as_str())
                        .collect();
                    for (scene_id, patch) in &loaded_proj.config.scenes {
                        let scene_force_subdir = gcfg
                            .scenes
                            .get(scene_id)
                            .and_then(|s| s.force_subdir)
                            .unwrap_or(gcfg.defaults.force_scene_subdir);
                        for member in &patch.add {
                            inspect_scene_member_capability(
                                ctx,
                                &db,
                                scene_id,
                                scene_force_subdir,
                                member,
                                &proj_direct_ids,
                                policy,
                                &mut findings,
                            )?;
                        }
                    }
                }
            }
            Err(err) => {
                findings.push(DoctorFinding {
                    severity: "error".to_string(),
                    category: "project_config".to_string(),
                    code: Some(err.code().as_str().to_string()),
                    subject: project_yaml.to_string_lossy().into_owned(),
                    message: err.to_string(),
                    hint: err.hint().map(ToString::to_string),
                });
            }
        }
    }

    // 4. Read-only compile `--check` drift audit
    let check_opts = CompileOptions {
        scope: if has_project {
            CompileScope::All
        } else {
            CompileScope::Global
        },
        project_root: if has_project {
            Some(ctx.project_root.clone())
        } else {
            None
        },
        user_home: ctx.user_home.clone(),
        targets: None,
        dry_run: true,
        check: true,
        force: false,
        shared: true,
        allow_downgrade: true,
        write_lockfile: false,
        takeover: false,
    };
    if let Ok(check_report) = compile(&ctx.paths, &mut db, &check_opts) {
        for drift in check_report.drift {
            findings.push(DoctorFinding {
                severity: "warning".to_string(),
                category: "drift".to_string(),
                code: None,
                subject: drift.path,
                message: format!("[{}] {}", drift.kind, drift.detail),
                hint: Some("Run `skillscene compile --dry-run` to review reconciliation.".to_string()),
            });
        }
    }

    let errors = findings.iter().filter(|f| f.severity == "error").count();
    let warnings = findings.iter().filter(|f| f.severity == "warning").count();
    let info = findings.iter().filter(|f| f.severity == "info").count();
    let healthy = errors == 0 && warnings == 0;

    Ok(DoctorReport {
        healthy,
        bridge_status,
        summary: DoctorSummary {
            errors,
            warnings,
            info,
        },
        findings,
    })
}

/// Implements `skillscene doctor`.
pub fn handle_doctor(ctx: &CliContext) -> Result<CommandOutput> {
    let report = compute_doctor(ctx)?;

    let mut lines = Vec::new();
    lines.push(format!(
        "SkillScene Doctor: {} (errors: {}, warnings: {}, info: {})",
        if report.healthy { "HEALTHY" } else { "ISSUES FOUND" },
        report.summary.errors,
        report.summary.warnings,
        report.summary.info
    ));
    for f in &report.findings {
        let code_tag = f
            .code
            .as_deref()
            .map(|c| format!(" [{c}]"))
            .unwrap_or_default();
        lines.push(format!(
            "  - [{}]{} ({}) {}: {}",
            f.severity.to_uppercase(),
            code_tag,
            f.category,
            f.subject,
            f.message
        ));
        if let Some(ref hint) = f.hint {
            lines.push(format!("      hint: {hint}"));
        }
    }

    CommandOutput::ok(&report, lines.join("\n"))
}

/// Computes strictly honest split audit telemetry (shared by CLI `audit` and Web UI `/api/overview`):
/// - Tier 2: exact CLI `load` counts from `state.db::tier2_loads`
/// - Tier 0 / Tier 0-Stub / Tier 1: static health, budget, capability, and drift summary ONLY
pub fn compute_audit(ctx: &CliContext, days_raw: i64) -> Result<AuditReport> {
    let mut db = open_readonly_db(ctx)?;
    let days = days_raw.max(1);
    let since = (Utc::now() - Duration::days(days)).to_rfc3339();

    let all_skills = db.list_skills()?;
    let global_cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
    let has_project = ctx.project_root.join(".skillscene.yaml").is_file();
    let all_deployments = db.list_deployments(None, None)?;
    let skill_map: BTreeMap<&str, _> = all_skills.iter().map(|s| (s.id.as_str(), s)).collect();

    let mut mounted_ids = BTreeSet::new();
    let mut static_items = Vec::new();
    let mut tier0_count = 0usize;
    let mut tier0_stub_count = 0usize;
    let mut tier1_scene_count = 0usize;

    let plan_res = build_compile_plan(
        &ctx.paths,
        &db,
        &PlanRequest {
            scope: if has_project {
                CompileScope::All
            } else {
                CompileScope::Global
            },
            project_root: if has_project {
                Some(ctx.project_root.as_path())
            } else {
                None
            },
            user_home: &ctx.user_home,
            target_filter: None,
            allow_downgrade: true,
        },
    );

    if let Ok(plan) = plan_res {
        for sp in [&plan.global, &plan.project].into_iter().flatten() {
            let scope_str = sp.scope.as_str();
            let pr_str = sp
                .project_root
                .as_deref()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default();

            for d in &sp.direct_skills {
                tier0_count += 1;
                if let Some(id) = d.source.skill_id() {
                    mounted_ids.insert(id.to_string());
                }
                let deployed_tools: Vec<String> = all_deployments
                    .iter()
                    .filter(|dep| {
                        dep.scope == scope_str
                            && dep.project_root == pr_str
                            && dep.artifact_name == d.artifact_name
                    })
                    .map(|dep| dep.target_tool.clone())
                    .collect();
                let rec = d.source.skill_id().and_then(|id| skill_map.get(id));
                static_items.push(StaticTierItem {
                    scope: scope_str.to_string(),
                    tier: "tier0".to_string(),
                    id: d.artifact_name.clone(),
                    description_bytes: d.analysis.description_bytes,
                    capabilities: d
                        .analysis
                        .capabilities
                        .iter()
                        .map(|c| c.as_str().to_string())
                        .collect(),
                    deployed_tools,
                    updated_at: rec.map(|r| r.updated_at.clone()),
                    referenced_by_scenes: Vec::new(),
                });
            }

            for st in &sp.tier0_stubs {
                tier0_stub_count += 1;
                mounted_ids.insert(st.skill_id.clone());
                let deployed_tools: Vec<String> = all_deployments
                    .iter()
                    .filter(|dep| {
                        dep.scope == scope_str
                            && dep.project_root == pr_str
                            && dep.artifact_name == st.artifact_name
                            && dep.tier == "tier0_stub"
                    })
                    .map(|dep| dep.target_tool.clone())
                    .collect();
                let rec = skill_map.get(st.skill_id.as_str());
                static_items.push(StaticTierItem {
                    scope: scope_str.to_string(),
                    tier: "tier0_stub".to_string(),
                    id: st.artifact_name.clone(),
                    description_bytes: st.stub_description.len(),
                    capabilities: st
                        .analysis
                        .capabilities
                        .iter()
                        .map(|c| c.as_str().to_string())
                        .collect(),
                    deployed_tools,
                    updated_at: rec.map(|r| r.updated_at.clone()),
                    referenced_by_scenes: st.referenced_by_scenes.clone(),
                });
            }

            for sc in &sp.scenes {
                tier1_scene_count += 1;
                for m in &sc.members {
                    mounted_ids.insert(m.skill_id.clone());
                }
                let deployed_tools: Vec<String> = all_deployments
                    .iter()
                    .filter(|dep| {
                        dep.scope == scope_str
                            && dep.project_root == pr_str
                            && dep.artifact_name == sc.artifact_name
                    })
                    .map(|dep| dep.target_tool.clone())
                    .collect();
                static_items.push(StaticTierItem {
                    scope: scope_str.to_string(),
                    tier: "tier1".to_string(),
                    id: sc.artifact_name.clone(),
                    description_bytes: sc.trigger.description.trim().len(),
                    capabilities: vec!["pure_knowledge".to_string()],
                    deployed_tools,
                    updated_at: None,
                    referenced_by_scenes: Vec::new(),
                });
            }
        }
    } else {
        // Fallback when compile plan cannot resolve (e.g. declared skill missing from store)
        for d in &global_cfg.direct {
            tier0_count += 1;
            mounted_ids.insert(d.id.clone());
            let rec = skill_map.get(d.id.as_str());
            let deployed_tools: Vec<String> = all_deployments
                .iter()
                .filter(|dep| dep.scope == "global" && dep.artifact_name == d.id)
                .map(|dep| dep.target_tool.clone())
                .collect();
            static_items.push(StaticTierItem {
                scope: "global".to_string(),
                tier: "tier0".to_string(),
                id: d.id.clone(),
                description_bytes: rec.map(|r| r.description.len()).unwrap_or(0),
                capabilities: rec
                    .map(|r| r.capabilities.iter().map(|c| c.as_str().to_string()).collect())
                    .unwrap_or_default(),
                deployed_tools,
                updated_at: rec.map(|r| r.updated_at.clone()),
                referenced_by_scenes: Vec::new(),
            });
        }

        for (scene_id, sc) in &global_cfg.scenes {
            tier1_scene_count += 1;
            for m in &sc.skills {
                mounted_ids.insert(m.id.clone());
            }
            let artifact = format!("scene-{scene_id}");
            let deployed_tools: Vec<String> = all_deployments
                .iter()
                .filter(|dep| dep.scope == "global" && dep.artifact_name == artifact)
                .map(|dep| dep.target_tool.clone())
                .collect();
            static_items.push(StaticTierItem {
                scope: "global".to_string(),
                tier: "tier1".to_string(),
                id: artifact,
                description_bytes: sc.trigger.description.trim().len(),
                capabilities: vec!["pure_knowledge".to_string()],
                deployed_tools,
                updated_at: None,
                referenced_by_scenes: Vec::new(),
            });
        }

        if has_project {
            if let Ok(loaded) = ProjectConfig::load_with_local(&ctx.project_root) {
                let pr_str = ctx.project_root.to_string_lossy().into_owned();
                let direct_excluded: BTreeSet<&str> = loaded
                    .config
                    .direct
                    .exclude
                    .iter()
                    .map(String::as_str)
                    .collect();
                for d in &loaded.config.direct.add {
                    if direct_excluded.contains(d.id.as_str()) {
                        continue;
                    }
                    tier0_count += 1;
                    if !d.id.starts_with("./") {
                        mounted_ids.insert(d.id.clone());
                    }
                    let artifact = if let Some(rel) = d.id.strip_prefix("./") {
                        Path::new(rel)
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or(&d.id)
                            .to_string()
                    } else {
                        d.id.clone()
                    };
                    let rec = skill_map.get(d.id.as_str());
                    let deployed_tools: Vec<String> = all_deployments
                        .iter()
                        .filter(|dep| {
                            dep.scope == "project"
                                && dep.project_root == pr_str
                                && dep.artifact_name == artifact
                        })
                        .map(|dep| dep.target_tool.clone())
                        .collect();
                    static_items.push(StaticTierItem {
                        scope: "project".to_string(),
                        tier: "tier0".to_string(),
                        id: artifact,
                        description_bytes: rec.map(|r| r.description.len()).unwrap_or(0),
                        capabilities: rec
                            .map(|r| r.capabilities.iter().map(|c| c.as_str().to_string()).collect())
                            .unwrap_or_default(),
                        deployed_tools,
                        updated_at: rec.map(|r| r.updated_at.clone()),
                        referenced_by_scenes: Vec::new(),
                    });
                }

                let mut proj_scenes: BTreeMap<String, (usize, BTreeSet<String>)> = BTreeMap::new();
                for ext in &loaded.config.extends {
                    if let Ok(sid) = validate_extends_entry(ext) {
                        if let Some(gsc) = global_cfg.scenes.get(&sid) {
                            let members: BTreeSet<String> =
                                gsc.skills.iter().map(|m| m.id.clone()).collect();
                            proj_scenes.insert(sid, (gsc.trigger.description.trim().len(), members));
                        }
                    }
                }
                for (sid, patch) in &loaded.config.scenes {
                    let entry = proj_scenes
                        .entry(sid.clone())
                        .or_insert_with(|| (0, BTreeSet::new()));
                    if let Some(ref trig) = patch.trigger {
                        entry.0 = trig.description.trim().len();
                    }
                    for rem in &patch.remove {
                        entry.1.remove(rem);
                    }
                    for add in &patch.add {
                        entry.1.insert(add.id.clone());
                    }
                }
                for (sid, (desc_bytes, members)) in proj_scenes {
                    tier1_scene_count += 1;
                    mounted_ids.extend(members);
                    let artifact = format!("scene-{sid}");
                    let deployed_tools: Vec<String> = all_deployments
                        .iter()
                        .filter(|dep| {
                            dep.scope == "project"
                                && dep.project_root == pr_str
                                && dep.artifact_name == artifact
                        })
                        .map(|dep| dep.target_tool.clone())
                        .collect();
                    static_items.push(StaticTierItem {
                        scope: "project".to_string(),
                        tier: "tier1".to_string(),
                        id: artifact,
                        description_bytes: desc_bytes,
                        capabilities: vec!["pure_knowledge".to_string()],
                        deployed_tools,
                        updated_at: None,
                        referenced_by_scenes: Vec::new(),
                    });
                }
            }
        }
    }

    let excluded_t2: BTreeSet<&str> = global_cfg
        .tier2
        .exclude_from_search
        .iter()
        .map(String::as_str)
        .collect();
    let tier2_pool: Vec<String> = all_skills
        .iter()
        .map(|s| s.id.clone())
        .filter(|id| !mounted_ids.contains(id) && !excluded_t2.contains(id.as_str()))
        .collect();

    let loads = db.tier2_load_stats(Some(&since))?;
    let active_ids: BTreeSet<&str> = loads.iter().map(|s| s.skill_id.as_str()).collect();
    let zero_load_skills: Vec<String> = tier2_pool
        .iter()
        .filter(|id| !active_ids.contains(id.as_str()))
        .cloned()
        .collect();
    let promotion_candidates: Vec<Tier2LoadStat> = loads
        .iter()
        .filter(|s| s.load_count >= 3 && tier2_pool.contains(&s.skill_id))
        .cloned()
        .collect();

    let tier2_observed = Tier2AuditSection {
        observability: "exact_cli_telemetry".to_string(),
        window_days: days,
        since,
        pool_total: tier2_pool.len(),
        active_count: loads.len(),
        zero_load_count: zero_load_skills.len(),
        loads,
        zero_load_skills,
        promotion_candidates,
    };

    let check_drift_count = compile(
        &ctx.paths,
        &mut db,
        &CompileOptions {
            scope: if has_project {
                CompileScope::All
            } else {
                CompileScope::Global
            },
            project_root: if has_project {
                Some(ctx.project_root.clone())
            } else {
                None
            },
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
    )
    .map(|r| r.drift.len())
    .unwrap_or(0);

    let disclaimer = "Tier 0, Tier 0-Stub, and Tier 1 artifacts are read directly by host agents without passing through skillscene CLI; invocation counts are NOT fabricated. Only static health, budget, capability, and drift metrics are reported.".to_string();

    let tier0_tier1_static = Tier0Tier1StaticSection {
        observability: "static_health_only".to_string(),
        disclaimer,
        tier0_count,
        tier0_stub_count,
        tier1_scene_count,
        drift_count: check_drift_count,
        items: static_items,
    };

    Ok(AuditReport {
        library_total: all_skills.len(),
        tier2_observed,
        tier0_tier1_static,
    })
}

/// Implements `skillscene audit [--days N]`.
pub fn handle_audit(ctx: &CliContext, args: AuditArgs) -> Result<CommandOutput> {
    let report = compute_audit(ctx, args.days)?;

    let mut lines = Vec::new();
    lines.push(format!(
        "SkillScene Audit (last {} days, library total: {})",
        report.tier2_observed.window_days, report.library_total
    ));
    lines.push(String::new());
    lines.push(format!(
        "[Tier 2 Observed — exact_cli_telemetry] pool: {}, loaded: {}, zero-load: {}",
        report.tier2_observed.pool_total,
        report.tier2_observed.active_count,
        report.tier2_observed.zero_load_count
    ));
    for stat in &report.tier2_observed.loads {
        lines.push(format!(
            "  - {}: {} load(s), {} resource read(s) (last: {})",
            stat.skill_id, stat.load_count, stat.resource_load_count, stat.last_loaded_at
        ));
    }
    if !report.tier2_observed.promotion_candidates.is_empty() {
        let names: Vec<&str> = report
            .tier2_observed
            .promotion_candidates
            .iter()
            .map(|c| c.skill_id.as_str())
            .collect();
        lines.push(format!(
            "  promotion candidates (>= 3 loads): {}",
            names.join(", ")
        ));
    }
    lines.push(String::new());
    lines.push(format!(
        "[Tier 0 / Tier 0-Stub / Tier 1 — static_health_only] tier0: {}, tier0-stub: {}, tier1 scenes: {}, drift: {}",
        report.tier0_tier1_static.tier0_count,
        report.tier0_tier1_static.tier0_stub_count,
        report.tier0_tier1_static.tier1_scene_count,
        report.tier0_tier1_static.drift_count
    ));
    lines.push(format!("  note: {}", report.tier0_tier1_static.disclaimer));

    CommandOutput::ok(&report, lines.join("\n"))
}
