use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::error::Result;
use crate::schema::{RiskLevel, SkillCapability, TierRestriction};

const DB_SCHEMA_VERSION: i32 = 3;

/// Row stored in the `skills` table of `state.db`, enriched with live script-trust state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillRecord {
    pub id: String,
    pub name: String,
    pub description: String,
    pub source_type: String,
    pub source_uri: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_commit: Option<String>,
    pub content_sha256: String,
    pub capabilities: Vec<SkillCapability>,
    pub risk_level: RiskLevel,
    pub tier_restriction: TierRestriction,
    pub body_bytes: usize,
    pub body_preview: String,
    pub resource_files: Vec<String>,
    pub installed_at: String,
    pub updated_at: String,
    /// True iff `trusted_scripts` has a row matching `content_sha256`.
    #[serde(default)]
    pub trusted: bool,
    /// Timestamp when the current `content_sha256` was explicitly trusted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trusted_at: Option<String>,
    /// Local user-authored note stored only in SQLite (never mutates `SKILL.md`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Last update timestamp of the local skill note.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note_updated_at: Option<String>,
}

/// Row stored in `trusted_scripts` pinning trust strictly to an exact `content_sha256`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustedScriptRecord {
    pub skill_id: String,
    pub trusted_sha256: String,
    pub trusted_at: String,
}

/// Row stored in the `deployments` table of `state.db`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeploymentRecord {
    pub scope: String,
    pub project_root: String,
    pub target_tool: String,
    pub target_dir: String,
    pub artifact_name: String,
    pub tier: String,
    pub sync_mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_skill_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scene_id: Option<String>,
    pub content_sha256: String,
    pub deployed_at: String,
}

/// Row stored in `shared_dir_owners` for multi-tool shared directory reference counting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedDirOwner {
    pub shared_dir: String,
    pub artifact_name: String,
    pub owner_tool: String,
    pub scope: String,
    pub project_root: String,
    pub registered_at: String,
}

/// Aggregated Tier 2 load statistics returned by `audit`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tier2LoadStat {
    pub skill_id: String,
    pub load_count: usize,
    pub resource_load_count: usize,
    pub last_loaded_at: String,
}

/// Raw snapshot row stored in `snapshots`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotRow {
    pub id: String,
    pub created_at: String,
    pub reason: String,
    pub scope: String,
    pub project_root: Option<String>,
    pub global_config_yaml: Option<String>,
    pub project_config_yaml: Option<String>,
    pub local_config_yaml: Option<String>,
    pub lockfile_json: Option<String>,
    pub deployments_json: String,
    pub kept_copies_json: String,
}

/// SQLite WAL state database backing central library index, FTS5 search, deployments,
/// shared-dir refcounts, Tier 2 load telemetry, and lightweight snapshots.
pub struct StateDb {
    conn: Connection,
}

impl StateDb {
    /// Opens (or initializes) `state.db` in WAL mode with FTS5 and all required tables.
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        let db = Self { conn };
        db.configure_pragmas(true)?;
        db.migrate()?;
        Ok(db)
    }

    /// Opens an ephemeral in-memory SQLite database (ideal for unit tests).
    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        let db = Self { conn };
        db.configure_pragmas(false)?;
        db.migrate()?;
        Ok(db)
    }

    pub fn conn(&self) -> &Connection {
        &self.conn
    }

    pub fn conn_mut(&mut self) -> &mut Connection {
        &mut self.conn
    }

    fn configure_pragmas(&self, enable_wal: bool) -> Result<()> {
        if enable_wal {
            let _: String = self
                .conn
                .query_row("PRAGMA journal_mode = WAL;", [], |row| row.get(0))?;
        }
        self.conn.execute_batch(
            "PRAGMA foreign_keys = ON;
             PRAGMA busy_timeout = 5000;
             PRAGMA synchronous = NORMAL;",
        )?;
        Ok(())
    }

    fn migrate(&self) -> Result<()> {
        self.conn.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS skills (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                description TEXT NOT NULL DEFAULT '',
                source_type TEXT NOT NULL,
                source_uri TEXT NOT NULL DEFAULT '',
                resolved_commit TEXT,
                content_sha256 TEXT NOT NULL,
                capabilities_json TEXT NOT NULL DEFAULT '[]',
                risk_level TEXT NOT NULL DEFAULT 'clean',
                tier_restriction TEXT NOT NULL DEFAULT 'any',
                body_bytes INTEGER NOT NULL DEFAULT 0,
                body_preview TEXT NOT NULL DEFAULT '',
                resource_files_json TEXT NOT NULL DEFAULT '[]',
                installed_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE VIRTUAL TABLE IF NOT EXISTS skills_fts USING fts5(
                skill_id UNINDEXED,
                name,
                description,
                body_text,
                search_tokens,
                tokenize = 'unicode61 remove_diacritics 2'
            );

            CREATE TABLE IF NOT EXISTS deployments (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                scope TEXT NOT NULL,
                project_root TEXT NOT NULL DEFAULT '',
                target_tool TEXT NOT NULL,
                target_dir TEXT NOT NULL,
                artifact_name TEXT NOT NULL,
                tier TEXT NOT NULL,
                sync_mode TEXT NOT NULL,
                source_skill_id TEXT,
                scene_id TEXT,
                content_sha256 TEXT NOT NULL,
                deployed_at TEXT NOT NULL,
                UNIQUE(scope, project_root, target_tool, artifact_name)
            );

            CREATE INDEX IF NOT EXISTS idx_deployments_scope_project
                ON deployments(scope, project_root);

            CREATE TABLE IF NOT EXISTS shared_dir_owners (
                shared_dir TEXT NOT NULL,
                artifact_name TEXT NOT NULL,
                owner_tool TEXT NOT NULL,
                scope TEXT NOT NULL,
                project_root TEXT NOT NULL DEFAULT '',
                registered_at TEXT NOT NULL,
                PRIMARY KEY (shared_dir, artifact_name, owner_tool, scope, project_root)
            );

            CREATE INDEX IF NOT EXISTS idx_shared_dir_lookup
                ON shared_dir_owners(shared_dir, artifact_name);

            CREATE TABLE IF NOT EXISTS tier2_loads (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                skill_id TEXT NOT NULL,
                resource_path TEXT,
                project_root TEXT,
                loaded_at TEXT NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_tier2_loads_skill_time
                ON tier2_loads(skill_id, loaded_at);

            CREATE TABLE IF NOT EXISTS snapshots (
                id TEXT PRIMARY KEY,
                created_at TEXT NOT NULL,
                reason TEXT NOT NULL,
                scope TEXT NOT NULL,
                project_root TEXT,
                global_config_yaml TEXT,
                project_config_yaml TEXT,
                local_config_yaml TEXT,
                lockfile_json TEXT,
                deployments_json TEXT NOT NULL DEFAULT '[]',
                kept_copies_json TEXT NOT NULL DEFAULT '[]'
            );

            CREATE TABLE IF NOT EXISTS trusted_scripts (
                skill_id TEXT PRIMARY KEY,
                trusted_sha256 TEXT NOT NULL,
                trusted_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS skill_notes (
                skill_id TEXT PRIMARY KEY,
                note TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );
            ",
        )?;

        self.conn
            .pragma_update(None, "user_version", DB_SCHEMA_VERSION)?;
        Ok(())
    }

    // ---- Skills CRUD ----

    pub fn upsert_skill(&self, record: &SkillRecord) -> Result<()> {
        let caps_json = serde_json::to_string(&record.capabilities)?;
        let risk_str = record.risk_level.as_str();
        let tier_str = record.tier_restriction.as_str();
        let resources_json = serde_json::to_string(&record.resource_files)?;

        self.conn.execute(
            "INSERT INTO skills (
                id, name, description, source_type, source_uri, resolved_commit,
                content_sha256, capabilities_json, risk_level, tier_restriction,
                body_bytes, body_preview, resource_files_json, installed_at, updated_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
            ON CONFLICT(id) DO UPDATE SET
                name = excluded.name,
                description = excluded.description,
                source_type = excluded.source_type,
                source_uri = excluded.source_uri,
                resolved_commit = excluded.resolved_commit,
                content_sha256 = excluded.content_sha256,
                capabilities_json = excluded.capabilities_json,
                risk_level = excluded.risk_level,
                tier_restriction = excluded.tier_restriction,
                body_bytes = excluded.body_bytes,
                body_preview = excluded.body_preview,
                resource_files_json = excluded.resource_files_json,
                updated_at = excluded.updated_at",
            params![
                record.id,
                record.name,
                record.description,
                record.source_type,
                record.source_uri,
                record.resolved_commit,
                record.content_sha256,
                caps_json,
                risk_str,
                tier_str,
                record.body_bytes as i64,
                record.body_preview,
                resources_json,
                record.installed_at,
                record.updated_at,
            ],
        )?;
        Ok(())
    }

    pub fn get_skill(&self, skill_id: &str) -> Result<Option<SkillRecord>> {
        let mut stmt = self.conn.prepare(
            "SELECT s.id, s.name, s.description, s.source_type, s.source_uri, s.resolved_commit,
                    s.content_sha256, s.capabilities_json, s.risk_level, s.tier_restriction,
                    s.body_bytes, s.body_preview, s.resource_files_json, s.installed_at, s.updated_at,
                    t.trusted_sha256, t.trusted_at,
                    n.note, n.updated_at
             FROM skills s
             LEFT JOIN trusted_scripts t ON t.skill_id = s.id
             LEFT JOIN skill_notes n ON n.skill_id = s.id
             WHERE s.id = ?1",
        )?;
        let row = stmt
            .query_row(params![skill_id], Self::row_to_skill_record)
            .optional()?;
        Ok(row)
    }

    pub fn list_skills(&self) -> Result<Vec<SkillRecord>> {
        let mut stmt = self.conn.prepare(
            "SELECT s.id, s.name, s.description, s.source_type, s.source_uri, s.resolved_commit,
                    s.content_sha256, s.capabilities_json, s.risk_level, s.tier_restriction,
                    s.body_bytes, s.body_preview, s.resource_files_json, s.installed_at, s.updated_at,
                    t.trusted_sha256, t.trusted_at,
                    n.note, n.updated_at
             FROM skills s
             LEFT JOIN trusted_scripts t ON t.skill_id = s.id
             LEFT JOIN skill_notes n ON n.skill_id = s.id
             ORDER BY s.id ASC",
        )?;
        let rows = stmt.query_map([], Self::row_to_skill_record)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn delete_skill(&self, skill_id: &str) -> Result<bool> {
        self.delete_skill_fts(skill_id)?;
        let _ = self.remove_script_trust(skill_id)?;
        let _ = self.delete_skill_note(skill_id)?;
        let affected = self
            .conn
            .execute("DELETE FROM skills WHERE id = ?1", params![skill_id])?;
        Ok(affected > 0)
    }

    fn row_to_skill_record(row: &rusqlite::Row<'_>) -> rusqlite::Result<SkillRecord> {
        let content_sha256: String = row.get(6)?;
        let caps_json: String = row.get(7)?;
        let risk_str: String = row.get(8)?;
        let tier_str: String = row.get(9)?;
        let body_bytes: i64 = row.get(10)?;
        let resources_json: String = row.get(12)?;
        let trusted_sha256: Option<String> = row.get(15)?;
        let raw_trusted_at: Option<String> = row.get(16)?;
        let note: Option<String> = row.get(17)?;
        let note_updated_at: Option<String> = row.get(18)?;

        let capabilities: Vec<SkillCapability> =
            serde_json::from_str(&caps_json).unwrap_or_default();
        let raw_risk: RiskLevel =
            serde_json::from_str(&format!("\"{risk_str}\"")).unwrap_or(RiskLevel::Clean);
        let tier_restriction: TierRestriction =
            serde_json::from_str(&format!("\"{tier_str}\"")).unwrap_or(TierRestriction::Any);
        let resource_files: Vec<String> = serde_json::from_str(&resources_json).unwrap_or_default();

        let trusted = trusted_sha256.as_deref() == Some(content_sha256.as_str());
        let risk_level = resolve_effective_risk(raw_risk, trusted);
        let trusted_at = if trusted { raw_trusted_at } else { None };

        Ok(SkillRecord {
            id: row.get(0)?,
            name: row.get(1)?,
            description: row.get(2)?,
            source_type: row.get(3)?,
            source_uri: row.get(4)?,
            resolved_commit: row.get(5)?,
            content_sha256,
            capabilities,
            risk_level,
            tier_restriction,
            body_bytes: body_bytes.max(0) as usize,
            body_preview: row.get(11)?,
            resource_files,
            installed_at: row.get(13)?,
            updated_at: row.get(14)?,
            trusted,
            trusted_at,
            note,
            note_updated_at,
        })
    }

    // ---- Local skill notes (SQLite-only, never mutates SKILL.md or content_sha256) ----

    /// Upserts a local skill note; if `note.trim()` is empty, deletes the existing note and returns `Ok(None)`.
    pub fn set_skill_note(&self, skill_id: &str, note: &str) -> Result<Option<String>> {
        let trimmed = note.trim();
        if trimmed.is_empty() {
            let _ = self.delete_skill_note(skill_id)?;
            return Ok(None);
        }
        let updated_at = Utc::now().to_rfc3339();
        self.conn.execute(
            "INSERT INTO skill_notes (skill_id, note, updated_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(skill_id) DO UPDATE SET
                note = excluded.note,
                updated_at = excluded.updated_at",
            params![skill_id, trimmed, updated_at],
        )?;
        Ok(Some(updated_at))
    }

    /// Returns `Some((note, updated_at))` if a local note exists for `skill_id`.
    pub fn get_skill_note(&self, skill_id: &str) -> Result<Option<(String, String)>> {
        let mut stmt = self.conn.prepare(
            "SELECT note, updated_at FROM skill_notes WHERE skill_id = ?1",
        )?;
        let row = stmt
            .query_row(params![skill_id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        Ok(row)
    }

    /// Deletes the local note for `skill_id`. Returns `true` if a row was removed.
    pub fn delete_skill_note(&self, skill_id: &str) -> Result<bool> {
        let affected = self.conn.execute(
            "DELETE FROM skill_notes WHERE skill_id = ?1",
            params![skill_id],
        )?;
        Ok(affected > 0)
    }

    /// Lists all local skill notes ordered by `skill_id`, mapping `skill_id -> (note, updated_at)`.
    pub fn list_skill_notes(&self) -> Result<BTreeMap<String, (String, String)>> {
        let mut stmt = self.conn.prepare(
            "SELECT skill_id, note, updated_at FROM skill_notes ORDER BY skill_id ASC",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        let mut out = BTreeMap::new();
        for row in rows {
            let (skill_id, note, updated_at): (String, String, String) = row?;
            out.insert(skill_id, (note, updated_at));
        }
        Ok(out)
    }

    // ---- Script trust (hash-pinned supply-chain guard) ----

    pub fn set_script_trust(
        &self,
        skill_id: &str,
        trusted_sha256: &str,
    ) -> Result<TrustedScriptRecord> {
        let trusted_at = Utc::now().to_rfc3339();
        self.conn.execute(
            "INSERT INTO trusted_scripts (skill_id, trusted_sha256, trusted_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(skill_id) DO UPDATE SET
                trusted_sha256 = excluded.trusted_sha256,
                trusted_at = excluded.trusted_at",
            params![skill_id, trusted_sha256, trusted_at],
        )?;
        Ok(TrustedScriptRecord {
            skill_id: skill_id.to_string(),
            trusted_sha256: trusted_sha256.to_string(),
            trusted_at,
        })
    }

    pub fn remove_script_trust(&self, skill_id: &str) -> Result<bool> {
        let affected = self.conn.execute(
            "DELETE FROM trusted_scripts WHERE skill_id = ?1",
            params![skill_id],
        )?;
        Ok(affected > 0)
    }

    pub fn get_script_trust(&self, skill_id: &str) -> Result<Option<TrustedScriptRecord>> {
        let mut stmt = self.conn.prepare(
            "SELECT skill_id, trusted_sha256, trusted_at
             FROM trusted_scripts WHERE skill_id = ?1",
        )?;
        let row = stmt
            .query_row(params![skill_id], |r| {
                Ok(TrustedScriptRecord {
                    skill_id: r.get(0)?,
                    trusted_sha256: r.get(1)?,
                    trusted_at: r.get(2)?,
                })
            })
            .optional()?;
        Ok(row)
    }

    pub fn list_script_trusts(&self) -> Result<Vec<TrustedScriptRecord>> {
        let mut stmt = self.conn.prepare(
            "SELECT skill_id, trusted_sha256, trusted_at
             FROM trusted_scripts ORDER BY skill_id ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(TrustedScriptRecord {
                skill_id: r.get(0)?,
                trusted_sha256: r.get(1)?,
                trusted_at: r.get(2)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// Returns `true` iff `skill_id` has an active trust entry pinned to the exact `current_sha256`.
    pub fn is_skill_trusted(&self, skill_id: &str, current_sha256: &str) -> Result<bool> {
        Ok(self
            .get_script_trust(skill_id)?
            .is_some_and(|rec| rec.trusted_sha256 == current_sha256))
    }

    /// Computes effective `RiskLevel` for `skill_id` against a live `current_sha256`.
    /// Upgrades `ScriptsUnreviewed` -> `ScriptsReviewed` only when `trusted_sha256 == current_sha256`.
    pub fn effective_risk_level(
        &self,
        skill_id: &str,
        raw_risk: RiskLevel,
        current_sha256: &str,
    ) -> Result<RiskLevel> {
        let trusted = self.is_skill_trusted(skill_id, current_sha256)?;
        Ok(resolve_effective_risk(raw_risk, trusted))
    }

    // ---- FTS5 index maintenance ----

    pub fn upsert_skill_fts(
        &self,
        skill_id: &str,
        name: &str,
        description: &str,
        body_text: &str,
        search_tokens: &str,
    ) -> Result<()> {
        self.delete_skill_fts(skill_id)?;
        self.conn.execute(
            "INSERT INTO skills_fts (skill_id, name, description, body_text, search_tokens)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![skill_id, name, description, body_text, search_tokens],
        )?;
        Ok(())
    }

    pub fn delete_skill_fts(&self, skill_id: &str) -> Result<()> {
        self.conn.execute(
            "DELETE FROM skills_fts WHERE skill_id = ?1",
            params![skill_id],
        )?;
        Ok(())
    }

    pub fn has_skill_fts(&self, skill_id: &str) -> Result<bool> {
        let count: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM skills_fts WHERE skill_id = ?1",
            params![skill_id],
            |row| row.get(0),
        )?;
        Ok(count > 0)
    }

    // ---- Deployments CRUD ----

    pub fn upsert_deployment(&self, dep: &DeploymentRecord) -> Result<()> {
        self.conn.execute(
            "INSERT INTO deployments (
                scope, project_root, target_tool, target_dir, artifact_name,
                tier, sync_mode, source_skill_id, scene_id, content_sha256, deployed_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
            ON CONFLICT(scope, project_root, target_tool, artifact_name) DO UPDATE SET
                target_dir = excluded.target_dir,
                tier = excluded.tier,
                sync_mode = excluded.sync_mode,
                source_skill_id = excluded.source_skill_id,
                scene_id = excluded.scene_id,
                content_sha256 = excluded.content_sha256,
                deployed_at = excluded.deployed_at",
            params![
                dep.scope,
                dep.project_root,
                dep.target_tool,
                dep.target_dir,
                dep.artifact_name,
                dep.tier,
                dep.sync_mode,
                dep.source_skill_id,
                dep.scene_id,
                dep.content_sha256,
                dep.deployed_at,
            ],
        )?;
        Ok(())
    }

    pub fn list_deployments(
        &self,
        scope: Option<&str>,
        project_root: Option<&str>,
    ) -> Result<Vec<DeploymentRecord>> {
        let mut out = Vec::new();
        match (scope, project_root) {
            (Some(s), Some(p)) => {
                let mut stmt = self.conn.prepare(
                    "SELECT scope, project_root, target_tool, target_dir, artifact_name,
                            tier, sync_mode, source_skill_id, scene_id, content_sha256, deployed_at
                     FROM deployments
                     WHERE scope = ?1 AND project_root = ?2
                     ORDER BY target_tool, artifact_name",
                )?;
                let rows = stmt.query_map(params![s, p], Self::row_to_deployment)?;
                for row in rows {
                    out.push(row?);
                }
            }
            (Some(s), None) => {
                let mut stmt = self.conn.prepare(
                    "SELECT scope, project_root, target_tool, target_dir, artifact_name,
                            tier, sync_mode, source_skill_id, scene_id, content_sha256, deployed_at
                     FROM deployments
                     WHERE scope = ?1
                     ORDER BY project_root, target_tool, artifact_name",
                )?;
                let rows = stmt.query_map(params![s], Self::row_to_deployment)?;
                for row in rows {
                    out.push(row?);
                }
            }
            _ => {
                let mut stmt = self.conn.prepare(
                    "SELECT scope, project_root, target_tool, target_dir, artifact_name,
                            tier, sync_mode, source_skill_id, scene_id, content_sha256, deployed_at
                     FROM deployments
                     ORDER BY scope, project_root, target_tool, artifact_name",
                )?;
                let rows = stmt.query_map([], Self::row_to_deployment)?;
                for row in rows {
                    out.push(row?);
                }
            }
        }
        Ok(out)
    }

    pub fn delete_deployment(
        &self,
        scope: &str,
        project_root: &str,
        target_tool: &str,
        artifact_name: &str,
    ) -> Result<bool> {
        let n = self.conn.execute(
            "DELETE FROM deployments
             WHERE scope = ?1 AND project_root = ?2 AND target_tool = ?3 AND artifact_name = ?4",
            params![scope, project_root, target_tool, artifact_name],
        )?;
        Ok(n > 0)
    }

    pub fn replace_deployments_for_scope(
        &self,
        scope: &str,
        project_root: &str,
        deployments: &[DeploymentRecord],
    ) -> Result<()> {
        self.conn.execute(
            "DELETE FROM deployments WHERE scope = ?1 AND project_root = ?2",
            params![scope, project_root],
        )?;
        for dep in deployments {
            self.upsert_deployment(dep)?;
        }
        Ok(())
    }

    fn row_to_deployment(row: &rusqlite::Row<'_>) -> rusqlite::Result<DeploymentRecord> {
        Ok(DeploymentRecord {
            scope: row.get(0)?,
            project_root: row.get(1)?,
            target_tool: row.get(2)?,
            target_dir: row.get(3)?,
            artifact_name: row.get(4)?,
            tier: row.get(5)?,
            sync_mode: row.get(6)?,
            source_skill_id: row.get(7)?,
            scene_id: row.get(8)?,
            content_sha256: row.get(9)?,
            deployed_at: row.get(10)?,
        })
    }

    // ---- Shared directory ownership refcounting ----

    pub fn add_shared_dir_owner(&self, owner: &SharedDirOwner) -> Result<()> {
        self.conn.execute(
            "INSERT INTO shared_dir_owners (
                shared_dir, artifact_name, owner_tool, scope, project_root, registered_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
            ON CONFLICT(shared_dir, artifact_name, owner_tool, scope, project_root)
            DO UPDATE SET registered_at = excluded.registered_at",
            params![
                owner.shared_dir,
                owner.artifact_name,
                owner.owner_tool,
                owner.scope,
                owner.project_root,
                owner.registered_at,
            ],
        )?;
        Ok(())
    }

    pub fn remove_shared_dir_owner(
        &self,
        shared_dir: &str,
        artifact_name: &str,
        owner_tool: &str,
        scope: &str,
        project_root: &str,
    ) -> Result<bool> {
        let n = self.conn.execute(
            "DELETE FROM shared_dir_owners
             WHERE shared_dir = ?1 AND artifact_name = ?2 AND owner_tool = ?3
               AND scope = ?4 AND project_root = ?5",
            params![shared_dir, artifact_name, owner_tool, scope, project_root],
        )?;
        Ok(n > 0)
    }

    pub fn list_shared_dir_owners(
        &self,
        shared_dir: &str,
        artifact_name: &str,
    ) -> Result<Vec<SharedDirOwner>> {
        let mut stmt = self.conn.prepare(
            "SELECT shared_dir, artifact_name, owner_tool, scope, project_root, registered_at
             FROM shared_dir_owners
             WHERE shared_dir = ?1 AND artifact_name = ?2
             ORDER BY owner_tool ASC",
        )?;
        let rows = stmt.query_map(params![shared_dir, artifact_name], |row| {
            Ok(SharedDirOwner {
                shared_dir: row.get(0)?,
                artifact_name: row.get(1)?,
                owner_tool: row.get(2)?,
                scope: row.get(3)?,
                project_root: row.get(4)?,
                registered_at: row.get(5)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn shared_dir_refcount(&self, shared_dir: &str, artifact_name: &str) -> Result<usize> {
        let count: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM shared_dir_owners WHERE shared_dir = ?1 AND artifact_name = ?2",
            params![shared_dir, artifact_name],
            |row| row.get(0),
        )?;
        Ok(count.max(0) as usize)
    }

    // ---- Tier 2 load telemetry ----

    pub fn record_tier2_load(
        &self,
        skill_id: &str,
        resource_path: Option<&str>,
        project_root: Option<&str>,
    ) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        self.conn.execute(
            "INSERT INTO tier2_loads (skill_id, resource_path, project_root, loaded_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![skill_id, resource_path, project_root, now],
        )?;
        Ok(())
    }

    pub fn tier2_load_stats(&self, since_iso: Option<&str>) -> Result<Vec<Tier2LoadStat>> {
        let mut out = Vec::new();
        if let Some(since) = since_iso {
            let mut stmt = self.conn.prepare(
                "SELECT skill_id,
                        SUM(CASE WHEN resource_path IS NULL THEN 1 ELSE 0 END) AS load_count,
                        SUM(CASE WHEN resource_path IS NOT NULL THEN 1 ELSE 0 END) AS res_count,
                        MAX(loaded_at) AS last_loaded_at
                 FROM tier2_loads
                 WHERE loaded_at >= ?1
                 GROUP BY skill_id
                 ORDER BY load_count DESC, skill_id ASC",
            )?;
            let rows = stmt.query_map(params![since], |row| {
                Ok(Tier2LoadStat {
                    skill_id: row.get(0)?,
                    load_count: row.get::<_, i64>(1)?.max(0) as usize,
                    resource_load_count: row.get::<_, i64>(2)?.max(0) as usize,
                    last_loaded_at: row.get(3)?,
                })
            })?;
            for row in rows {
                out.push(row?);
            }
        } else {
            let mut stmt = self.conn.prepare(
                "SELECT skill_id,
                        SUM(CASE WHEN resource_path IS NULL THEN 1 ELSE 0 END) AS load_count,
                        SUM(CASE WHEN resource_path IS NOT NULL THEN 1 ELSE 0 END) AS res_count,
                        MAX(loaded_at) AS last_loaded_at
                 FROM tier2_loads
                 GROUP BY skill_id
                 ORDER BY load_count DESC, skill_id ASC",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok(Tier2LoadStat {
                    skill_id: row.get(0)?,
                    load_count: row.get::<_, i64>(1)?.max(0) as usize,
                    resource_load_count: row.get::<_, i64>(2)?.max(0) as usize,
                    last_loaded_at: row.get(3)?,
                })
            })?;
            for row in rows {
                out.push(row?);
            }
        }
        Ok(out)
    }

    // ---- Snapshots CRUD ----

    pub fn insert_snapshot(&self, row: &SnapshotRow) -> Result<()> {
        self.conn.execute(
            "INSERT INTO snapshots (
                id, created_at, reason, scope, project_root,
                global_config_yaml, project_config_yaml, local_config_yaml,
                lockfile_json, deployments_json, kept_copies_json
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                row.id,
                row.created_at,
                row.reason,
                row.scope,
                row.project_root,
                row.global_config_yaml,
                row.project_config_yaml,
                row.local_config_yaml,
                row.lockfile_json,
                row.deployments_json,
                row.kept_copies_json,
            ],
        )?;
        Ok(())
    }

    pub fn get_snapshot_row(&self, snap_id: &str) -> Result<Option<SnapshotRow>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, created_at, reason, scope, project_root,
                    global_config_yaml, project_config_yaml, local_config_yaml,
                    lockfile_json, deployments_json, kept_copies_json
             FROM snapshots WHERE id = ?1",
        )?;
        let row = stmt
            .query_row(params![snap_id], Self::row_to_snapshot)
            .optional()?;
        Ok(row)
    }

    pub fn list_snapshot_rows(&self, limit: Option<usize>) -> Result<Vec<SnapshotRow>> {
        let mut out = Vec::new();
        let lim = limit.unwrap_or(50) as i64;
        let mut stmt = self.conn.prepare(
            "SELECT id, created_at, reason, scope, project_root,
                    global_config_yaml, project_config_yaml, local_config_yaml,
                    lockfile_json, deployments_json, kept_copies_json
             FROM snapshots
             ORDER BY created_at DESC, id DESC
             LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![lim], Self::row_to_snapshot)?;
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    fn row_to_snapshot(row: &rusqlite::Row<'_>) -> rusqlite::Result<SnapshotRow> {
        Ok(SnapshotRow {
            id: row.get(0)?,
            created_at: row.get(1)?,
            reason: row.get(2)?,
            scope: row.get(3)?,
            project_root: row.get(4)?,
            global_config_yaml: row.get(5)?,
            project_config_yaml: row.get(6)?,
            local_config_yaml: row.get(7)?,
            lockfile_json: row.get(8)?,
            deployments_json: row.get(9)?,
            kept_copies_json: row.get(10)?,
        })
    }
}

fn resolve_effective_risk(raw_risk: RiskLevel, trusted: bool) -> RiskLevel {
    match (raw_risk, trusted) {
        (RiskLevel::ScriptsUnreviewed, true) => RiskLevel::ScriptsReviewed,
        (RiskLevel::ScriptsReviewed, false) => RiskLevel::ScriptsUnreviewed,
        (other, _) => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn opens_wal_mode_and_supports_all_core_tables() {
        let tmp = TempDir::new().unwrap();
        let db_path = tmp.path().join("state.db");
        let db = StateDb::open(&db_path).unwrap();

        let mode: String = db
            .conn()
            .query_row("PRAGMA journal_mode;", [], |r| r.get(0))
            .unwrap();
        assert_eq!(mode.to_ascii_lowercase(), "wal");

        let now = Utc::now().to_rfc3339();
        let skill = SkillRecord {
            id: "react-best-practices".to_string(),
            name: "react-best-practices".to_string(),
            description: "React rules".to_string(),
            source_type: "local".to_string(),
            source_uri: "/tmp/react".to_string(),
            resolved_commit: None,
            content_sha256: format!("sha256:{}", "0".repeat(64)),
            capabilities: vec![SkillCapability::PureKnowledge],
            risk_level: RiskLevel::Clean,
            tier_restriction: TierRestriction::Any,
            body_bytes: 120,
            body_preview: "Prefer derived state".to_string(),
            resource_files: vec!["references/hooks.md".to_string()],
            installed_at: now.clone(),
            updated_at: now.clone(),
            trusted: false,
            trusted_at: None,
            note: None,
            note_updated_at: None,
        };
        db.upsert_skill(&skill).unwrap();
        db.upsert_skill_fts(
            &skill.id,
            &skill.name,
            &skill.description,
            "Prefer derived state",
            "react best practices",
        )
        .unwrap();

        let fetched = db.get_skill("react-best-practices").unwrap().unwrap();
        assert_eq!(fetched.id, skill.id);
        assert!(db.has_skill_fts("react-best-practices").unwrap());

        // Shared dir refcounting
        let owner1 = SharedDirOwner {
            shared_dir: "/home/u/.agents/skills".to_string(),
            artifact_name: "scene-frontend".to_string(),
            owner_tool: "codex".to_string(),
            scope: "global".to_string(),
            project_root: String::new(),
            registered_at: now.clone(),
        };
        let owner2 = SharedDirOwner {
            owner_tool: "antigravity".to_string(),
            ..owner1.clone()
        };
        db.add_shared_dir_owner(&owner1).unwrap();
        db.add_shared_dir_owner(&owner2).unwrap();
        assert_eq!(
            db.shared_dir_refcount("/home/u/.agents/skills", "scene-frontend")
                .unwrap(),
            2
        );

        // Tier 2 loads
        db.record_tier2_load("react-best-practices", None, None)
            .unwrap();
        db.record_tier2_load("react-best-practices", Some("references/hooks.md"), None)
            .unwrap();
        let stats = db.tier2_load_stats(None).unwrap();
        assert_eq!(stats.len(), 1);
        assert_eq!(stats[0].load_count, 1);
        assert_eq!(stats[0].resource_load_count, 1);
    }

    #[test]
    fn script_trust_pins_to_exact_sha256_and_auto_revokes_on_hash_change() {
        let db = StateDb::open_in_memory().unwrap();
        let now = Utc::now().to_rfc3339();
        let hash_v1 = format!("sha256:{}", "a".repeat(64));
        let hash_v2 = format!("sha256:{}", "b".repeat(64));

        let mut skill = SkillRecord {
            id: "e2e-runner".to_string(),
            name: "e2e-runner".to_string(),
            description: "Playwright script skill".to_string(),
            source_type: "local".to_string(),
            source_uri: "/tmp/e2e".to_string(),
            resolved_commit: None,
            content_sha256: hash_v1.clone(),
            capabilities: vec![SkillCapability::HasScripts],
            risk_level: RiskLevel::ScriptsUnreviewed,
            tier_restriction: TierRestriction::Tier0Only,
            body_bytes: 80,
            body_preview: "Run tests".to_string(),
            resource_files: vec!["scripts/run.sh".to_string()],
            installed_at: now.clone(),
            updated_at: now.clone(),
            trusted: false,
            trusted_at: None,
            note: None,
            note_updated_at: None,
        };
        db.upsert_skill(&skill).unwrap();

        let fetched = db.get_skill("e2e-runner").unwrap().unwrap();
        assert!(!fetched.trusted);
        assert_eq!(fetched.risk_level, RiskLevel::ScriptsUnreviewed);
        assert!(!db.is_skill_trusted("e2e-runner", &hash_v1).unwrap());

        // Trust pinned to hash_v1
        db.set_script_trust("e2e-runner", &hash_v1).unwrap();
        assert!(db.is_skill_trusted("e2e-runner", &hash_v1).unwrap());
        assert!(!db.is_skill_trusted("e2e-runner", &hash_v2).unwrap());

        let trusted_rec = db.get_skill("e2e-runner").unwrap().unwrap();
        assert!(trusted_rec.trusted);
        assert!(trusted_rec.trusted_at.is_some());
        assert_eq!(trusted_rec.risk_level, RiskLevel::ScriptsReviewed);

        // Once skill content hash changes to hash_v2, trust automatically fails & risk reverts!
        skill.content_sha256 = hash_v2.clone();
        db.upsert_skill(&skill).unwrap();
        let mutated_rec = db.get_skill("e2e-runner").unwrap().unwrap();
        assert!(!mutated_rec.trusted);
        assert!(mutated_rec.trusted_at.is_none());
        assert_eq!(mutated_rec.risk_level, RiskLevel::ScriptsUnreviewed);
        assert_eq!(
            db.effective_risk_level("e2e-runner", RiskLevel::ScriptsUnreviewed, &hash_v2)
                .unwrap(),
            RiskLevel::ScriptsUnreviewed
        );
    }

    #[test]
    fn skill_notes_crud_left_join_and_cascade_delete() {
        let db = StateDb::open_in_memory().unwrap();
        let now = Utc::now().to_rfc3339();
        let skill = SkillRecord {
            id: "react-tips".to_string(),
            name: "react-tips".to_string(),
            description: "React guidelines".to_string(),
            source_type: "local".to_string(),
            source_uri: "/tmp/react".to_string(),
            resolved_commit: None,
            content_sha256: format!("sha256:{}", "c".repeat(64)),
            capabilities: vec![SkillCapability::PureKnowledge],
            risk_level: RiskLevel::Clean,
            tier_restriction: TierRestriction::Any,
            body_bytes: 50,
            body_preview: "Body".to_string(),
            resource_files: vec![],
            installed_at: now.clone(),
            updated_at: now,
            trusted: false,
            trusted_at: None,
            note: None,
            note_updated_at: None,
        };
        db.upsert_skill(&skill).unwrap();

        assert!(db.get_skill_note("react-tips").unwrap().is_none());
        assert!(db.list_skill_notes().unwrap().is_empty());

        let ts = db
            .set_skill_note("react-tips", "  Focus on React 19 server actions  ")
            .unwrap()
            .expect("should return updated_at");
        let (note, updated_at) = db.get_skill_note("react-tips").unwrap().unwrap();
        assert_eq!(note, "Focus on React 19 server actions");
        assert_eq!(updated_at, ts);

        let all_notes = db.list_skill_notes().unwrap();
        assert_eq!(all_notes.len(), 1);
        assert_eq!(all_notes["react-tips"].0, "Focus on React 19 server actions");

        // LEFT JOIN automatically populates SkillRecord
        let rec = db.get_skill("react-tips").unwrap().unwrap();
        assert_eq!(rec.note.as_deref(), Some("Focus on React 19 server actions"));
        assert_eq!(rec.note_updated_at.as_deref(), Some(ts.as_str()));

        // Whitespace-only clears the note
        assert!(db.set_skill_note("react-tips", "   \n\t ").unwrap().is_none());
        assert!(db.get_skill_note("react-tips").unwrap().is_none());
        let rec_cleared = db.get_skill("react-tips").unwrap().unwrap();
        assert!(rec_cleared.note.is_none());
        assert!(rec_cleared.note_updated_at.is_none());

        // Cascade delete cleans up skill_notes
        db.set_skill_note("react-tips", "Keep before delete").unwrap();
        assert!(db.delete_skill("react-tips").unwrap());
        assert!(db.get_skill_note("react-tips").unwrap().is_none());
    }
}
