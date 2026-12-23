use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use chrono::Utc;
use serde::{Deserialize, Serialize};

use crate::error::{AppError, Result};
use crate::store::db::{DeploymentRecord, SnapshotRow, StateDb};
use crate::store::paths::SkillScenePaths;

static SNAPSHOT_SEQ: AtomicU64 = AtomicU64::new(0);

/// Reference to a conflict backup saved under `<home>/kept-copies/<tool>/<ts>/`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeptCopyRef {
    pub tool: String,
    pub original_path: String,
    pub backup_path: String,
    pub backed_up_at: String,
}

/// Lightweight snapshot capturing declarative config texts, deployment metadata,
/// and conflict backup references (compiler re-materializes host dirs deterministically).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotRecord {
    pub id: String,
    pub created_at: String,
    pub reason: String,
    pub scope: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_root: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub global_config_yaml: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_config_yaml: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_config_yaml: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lockfile_json: Option<String>,
    pub deployments: Vec<DeploymentRecord>,
    pub kept_copies: Vec<KeptCopyRef>,
}

/// Compact summary returned when listing snapshots.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotSummary {
    pub id: String,
    pub created_at: String,
    pub reason: String,
    pub scope: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_root: Option<String>,
    pub deployment_count: usize,
    pub kept_copy_count: usize,
}

/// Parameters for creating a lightweight snapshot prior to a mutating operation.
#[derive(Debug, Clone)]
pub struct CreateSnapshotRequest {
    pub reason: String,
    pub scope: String,
    pub project_root: Option<PathBuf>,
    pub kept_copies: Vec<KeptCopyRef>,
}

/// Result of restoring a snapshot (`undo`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestoreSnapshotResult {
    pub snapshot_id: String,
    pub scope: String,
    pub dry_run: bool,
    pub restored_files: Vec<String>,
    pub restored_deployments: usize,
    pub kept_copies_available: Vec<KeptCopyRef>,
    pub needs_recompile: bool,
}

fn generate_snapshot_id() -> String {
    let ts = Utc::now().format("%Y%m%dT%H%M%S%.3fZ");
    let seq = SNAPSHOT_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("snap-{}-{}-{:04}", ts, std::process::id(), seq)
}

fn read_optional_file(path: &Path) -> Result<Option<String>> {
    if !path.is_file() {
        return Ok(None);
    }
    Ok(Some(fs::read_to_string(path)?))
}

fn row_to_record(row: SnapshotRow) -> Result<SnapshotRecord> {
    let deployments: Vec<DeploymentRecord> = serde_json::from_str(&row.deployments_json)?;
    let kept_copies: Vec<KeptCopyRef> = serde_json::from_str(&row.kept_copies_json)?;
    Ok(SnapshotRecord {
        id: row.id,
        created_at: row.created_at,
        reason: row.reason,
        scope: row.scope,
        project_root: row.project_root,
        global_config_yaml: row.global_config_yaml,
        project_config_yaml: row.project_config_yaml,
        local_config_yaml: row.local_config_yaml,
        lockfile_json: row.lockfile_json,
        deployments,
        kept_copies,
    })
}

/// Captures a lightweight snapshot of current declarative configs, deployment metadata,
/// and any conflict backup references into `state.db` and `<home>/snapshots/<id>.json`.
pub fn create_snapshot(
    paths: &SkillScenePaths,
    db: &StateDb,
    req: CreateSnapshotRequest,
) -> Result<SnapshotRecord> {
    paths.ensure_layout()?;

    let id = generate_snapshot_id();
    let created_at = Utc::now().to_rfc3339();

    let global_config_yaml = read_optional_file(&paths.scenes_yaml())?;

    let (project_root_str, project_config_yaml, local_config_yaml, lockfile_json) =
        if let Some(ref root) = req.project_root {
            let root_str = root.to_string_lossy().into_owned();
            let proj = read_optional_file(&root.join(".skillscene.yaml"))?;
            let local = read_optional_file(&root.join(".skillscene.local.yaml"))?;
            let lock = read_optional_file(&root.join("skillscene.lock"))?;
            (Some(root_str), proj, local, lock)
        } else {
            (None, None, None, None)
        };

    let deployments = match req.scope.as_str() {
        "global" => db.list_deployments(Some("global"), Some(""))?,
        "project" => db.list_deployments(Some("project"), project_root_str.as_deref())?,
        _ => db.list_deployments(None, None)?,
    };

    let record = SnapshotRecord {
        id: id.clone(),
        created_at: created_at.clone(),
        reason: req.reason,
        scope: req.scope,
        project_root: project_root_str,
        global_config_yaml,
        project_config_yaml,
        local_config_yaml,
        lockfile_json,
        deployments,
        kept_copies: req.kept_copies,
    };

    let row = SnapshotRow {
        id: record.id.clone(),
        created_at: record.created_at.clone(),
        reason: record.reason.clone(),
        scope: record.scope.clone(),
        project_root: record.project_root.clone(),
        global_config_yaml: record.global_config_yaml.clone(),
        project_config_yaml: record.project_config_yaml.clone(),
        local_config_yaml: record.local_config_yaml.clone(),
        lockfile_json: record.lockfile_json.clone(),
        deployments_json: serde_json::to_string(&record.deployments)?,
        kept_copies_json: serde_json::to_string(&record.kept_copies)?,
    };
    db.insert_snapshot(&row)?;

    // Also persist a human-inspectable JSON copy in `<home>/snapshots/<id>.json`
    let snap_file = paths.snapshots_dir().join(format!("{}.json", record.id));
    fs::write(snap_file, serde_json::to_string_pretty(&record)?)?;

    Ok(record)
}

/// Lists snapshots newest-first.
pub fn list_snapshots(db: &StateDb, limit: Option<usize>) -> Result<Vec<SnapshotSummary>> {
    let rows = db.list_snapshot_rows(limit)?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let deployments: Vec<DeploymentRecord> = serde_json::from_str(&row.deployments_json)?;
        let kept_copies: Vec<KeptCopyRef> = serde_json::from_str(&row.kept_copies_json)?;
        out.push(SnapshotSummary {
            id: row.id,
            created_at: row.created_at,
            reason: row.reason,
            scope: row.scope,
            project_root: row.project_root,
            deployment_count: deployments.len(),
            kept_copy_count: kept_copies.len(),
        });
    }
    Ok(out)
}

/// Retrieves a full snapshot record by ID.
pub fn get_snapshot(db: &StateDb, snap_id: &str) -> Result<SnapshotRecord> {
    let row = db
        .get_snapshot_row(snap_id)?
        .ok_or_else(|| AppError::not_found(format!("Snapshot '{}' not found", snap_id)))?;
    row_to_record(row)
}

/// Retrieves the most recent snapshot.
pub fn latest_snapshot(db: &StateDb) -> Result<SnapshotRecord> {
    let mut rows = db.list_snapshot_rows(Some(1))?;
    let row = rows
        .pop()
        .ok_or_else(|| AppError::not_found("No snapshots available to restore"))?;
    row_to_record(row)
}

/// Restores declarative configuration files and deployment metadata from a snapshot.
/// Callers should invoke the compiler afterward (`needs_recompile == true`) to
/// deterministically re-materialize host target directories.
pub fn restore_snapshot(
    paths: &SkillScenePaths,
    db: &mut StateDb,
    snap_id: Option<&str>,
    dry_run: bool,
) -> Result<RestoreSnapshotResult> {
    let record = match snap_id {
        Some(id) => get_snapshot(db, id)?,
        None => latest_snapshot(db)?,
    };

    let mut restored_files = Vec::new();

    if let Some(ref yaml) = record.global_config_yaml {
        let target = paths.scenes_yaml();
        if !dry_run {
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&target, yaml)?;
        }
        restored_files.push(target.to_string_lossy().into_owned());
    }

    if let Some(ref proj_root_str) = record.project_root {
        let proj_root = Path::new(proj_root_str);
        if let Some(ref yaml) = record.project_config_yaml {
            let target = proj_root.join(".skillscene.yaml");
            if !dry_run {
                fs::create_dir_all(proj_root)?;
                fs::write(&target, yaml)?;
            }
            restored_files.push(target.to_string_lossy().into_owned());
        }
        if let Some(ref yaml) = record.local_config_yaml {
            let target = proj_root.join(".skillscene.local.yaml");
            if !dry_run {
                fs::create_dir_all(proj_root)?;
                fs::write(&target, yaml)?;
            }
            restored_files.push(target.to_string_lossy().into_owned());
        }
        if let Some(ref lock_json) = record.lockfile_json {
            let target = proj_root.join("skillscene.lock");
            if !dry_run {
                fs::create_dir_all(proj_root)?;
                fs::write(&target, lock_json)?;
            }
            restored_files.push(target.to_string_lossy().into_owned());
        }
    }

    if !dry_run {
        match record.scope.as_str() {
            "global" => {
                db.replace_deployments_for_scope("global", "", &record.deployments)?;
            }
            "project" => {
                let pr = record.project_root.as_deref().unwrap_or("");
                db.replace_deployments_for_scope("project", pr, &record.deployments)?;
            }
            _ => {
                let global_deps: Vec<_> = record
                    .deployments
                    .iter()
                    .filter(|d| d.scope == "global")
                    .cloned()
                    .collect();
                db.replace_deployments_for_scope("global", "", &global_deps)?;
                if let Some(ref pr) = record.project_root {
                    let proj_deps: Vec<_> = record
                        .deployments
                        .iter()
                        .filter(|d| d.scope == "project" && d.project_root == *pr)
                        .cloned()
                        .collect();
                    db.replace_deployments_for_scope("project", pr, &proj_deps)?;
                }
            }
        }
    }

    Ok(RestoreSnapshotResult {
        snapshot_id: record.id,
        scope: record.scope,
        dry_run,
        restored_files,
        restored_deployments: record.deployments.len(),
        kept_copies_available: record.kept_copies,
        needs_recompile: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn creates_lists_and_restores_lightweight_snapshot() {
        let tmp = TempDir::new().unwrap();
        let home = tmp.path().join("home");
        let project = tmp.path().join("project");
        fs::create_dir_all(&project).unwrap();

        let paths = SkillScenePaths::from_home(&home);
        paths.ensure_layout().unwrap();
        let mut db = StateDb::open(&paths.state_db()).unwrap();

        let original_global = "version: 1\ndirect:\n  - id: git-workflow\n";
        let original_project = "version: 1\nproject: demo\ngit_strategy: local-exclude\n";
        fs::write(paths.scenes_yaml(), original_global).unwrap();
        fs::write(project.join(".skillscene.yaml"), original_project).unwrap();

        db.upsert_deployment(&DeploymentRecord {
            scope: "project".to_string(),
            project_root: project.to_string_lossy().into_owned(),
            target_tool: "claude-code".to_string(),
            target_dir: project
                .join(".claude/skills/git-workflow")
                .to_string_lossy()
                .into_owned(),
            artifact_name: "git-workflow".to_string(),
            tier: "tier0".to_string(),
            sync_mode: "symlink".to_string(),
            source_skill_id: Some("git-workflow".to_string()),
            scene_id: None,
            content_sha256: format!("sha256:{}", "1".repeat(64)),
            deployed_at: Utc::now().to_rfc3339(),
        })
        .unwrap();

        let snap = create_snapshot(
            &paths,
            &db,
            CreateSnapshotRequest {
                reason: "pre-compile".to_string(),
                scope: "all".to_string(),
                project_root: Some(project.clone()),
                kept_copies: vec![KeptCopyRef {
                    tool: "claude-code".to_string(),
                    original_path: "/tmp/old".to_string(),
                    backup_path: paths
                        .kept_copy_target("claude-code", "20260101T000000Z")
                        .to_string_lossy()
                        .into_owned(),
                    backed_up_at: Utc::now().to_rfc3339(),
                }],
            },
        )
        .unwrap();

        let list = list_snapshots(&db, Some(10)).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, snap.id);
        assert_eq!(list[0].deployment_count, 1);
        assert_eq!(list[0].kept_copy_count, 1);

        // Mutate configs
        fs::write(paths.scenes_yaml(), "version: 1\ndirect: []\n").unwrap();
        fs::write(project.join(".skillscene.yaml"), "version: 1\nproject: mutated\n").unwrap();

        // Dry-run restore should not touch disk
        let dry = restore_snapshot(&paths, &mut db, Some(&snap.id), true).unwrap();
        assert!(dry.dry_run);
        assert_eq!(dry.restored_files.len(), 2);
        assert!(fs::read_to_string(paths.scenes_yaml())
            .unwrap()
            .contains("direct: []"));

        // Actual restore brings back original configs and deployment metadata
        let res = restore_snapshot(&paths, &mut db, None, false).unwrap();
        assert!(!res.dry_run);
        assert!(res.needs_recompile);
        assert_eq!(fs::read_to_string(paths.scenes_yaml()).unwrap(), original_global);
        assert_eq!(
            fs::read_to_string(project.join(".skillscene.yaml")).unwrap(),
            original_project
        );
    }
}
