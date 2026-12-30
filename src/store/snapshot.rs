use std::fs;
use std::path::Path;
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

/// Lightweight snapshot capturing global declarative config text, deployment metadata,
/// and conflict backup references (compiler re-materializes host dirs deterministically).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotRecord {
    pub id: String,
    pub created_at: String,
    pub reason: String,
    pub scope: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub global_config_yaml: Option<String>,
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
    pub deployment_count: usize,
    pub kept_copy_count: usize,
}

/// Parameters for creating a lightweight snapshot prior to a mutating operation.
#[derive(Debug, Clone)]
pub struct CreateSnapshotRequest {
    pub reason: String,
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
        global_config_yaml: row.global_config_yaml,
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
    let deployments = db.list_deployments(Some("global"), Some(""))?;

    let record = SnapshotRecord {
        id: id.clone(),
        created_at: created_at.clone(),
        reason: req.reason,
        scope: "global".to_string(),
        global_config_yaml,
        deployments,
        kept_copies: req.kept_copies,
    };

    let row = SnapshotRow {
        id: record.id.clone(),
        created_at: record.created_at.clone(),
        reason: record.reason.clone(),
        scope: record.scope.clone(),
        project_root: None,
        global_config_yaml: record.global_config_yaml.clone(),
        project_config_yaml: None,
        local_config_yaml: None,
        lockfile_json: None,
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

    if !dry_run {
        let global_deps: Vec<_> = record
            .deployments
            .iter()
            .filter(|d| d.scope == "global")
            .cloned()
            .collect();
        db.replace_deployments_for_scope("global", "", &global_deps)?;
    }

    Ok(RestoreSnapshotResult {
        snapshot_id: record.id,
        scope: "global".to_string(),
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

        let paths = SkillScenePaths::from_home(&home);
        paths.ensure_layout().unwrap();
        let mut db = StateDb::open(&paths.state_db()).unwrap();

        let original_global = "version: 1\ndirect:\n  - id: git-workflow\n";
        fs::write(paths.scenes_yaml(), original_global).unwrap();

        db.upsert_deployment(&DeploymentRecord {
            scope: "global".to_string(),
            project_root: String::new(),
            target_tool: "claude-code".to_string(),
            target_dir: home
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

        // Mutate config
        fs::write(paths.scenes_yaml(), "version: 1\ndirect: []\n").unwrap();

        // Dry-run restore should not touch disk
        let dry = restore_snapshot(&paths, &mut db, Some(&snap.id), true).unwrap();
        assert!(dry.dry_run);
        assert_eq!(dry.restored_files.len(), 1);
        assert!(fs::read_to_string(paths.scenes_yaml())
            .unwrap()
            .contains("direct: []"));

        // Actual restore brings back original config and deployment metadata
        let res = restore_snapshot(&paths, &mut db, None, false).unwrap();
        assert!(!res.dry_run);
        assert!(res.needs_recompile);
        assert_eq!(fs::read_to_string(paths.scenes_yaml()).unwrap(), original_global);
    }
}
