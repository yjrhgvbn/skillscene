pub mod commands;
pub mod inspect;
pub mod schedule;
pub mod upgrade;

use std::ffi::OsString;
use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};
use serde::Serialize;

use crate::error::{AppError, ErrorDetail, JsonEnvelope, Result};
use crate::schema::{
    RiskLevel, SceneMountMode, TierRestriction, ToolCategory, ToolTarget, TriggerMode,
};
use crate::store::{resolve_user_home, SkillScenePaths, UpdateMode};

/// Resolved runtime context shared by all CLI subcommands and the embedded Web UI server.
#[derive(Debug, Clone)]
pub struct CliContext {
    pub paths: SkillScenePaths,
    pub user_home: PathBuf,
    pub json: bool,
    /// When true, suppresses automatic post-mutation CLI compilation/sync (`--no-sync` / `SKILLSCENE_NO_SYNC=1`).
    pub no_sync: bool,
}

/// Uniform command execution result rendered either as `JsonEnvelope<T>` or human-readable output.
#[derive(Debug)]
pub struct CommandOutput {
    pub json_data: serde_json::Value,
    pub human_text: String,
    pub warnings: Vec<String>,
    pub next_actions: Vec<String>,
    pub custom_failure: Option<(i32, Vec<ErrorDetail>)>,
}

impl CommandOutput {
    pub fn ok<T: Serialize>(data: &T, human_text: impl Into<String>) -> Result<Self> {
        Ok(Self {
            json_data: serde_json::to_value(data)?,
            human_text: human_text.into(),
            warnings: Vec::new(),
            next_actions: Vec::new(),
            custom_failure: None,
        })
    }

    pub fn with_warnings<I, S>(mut self, warnings: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.warnings.extend(warnings.into_iter().map(Into::into));
        self
    }

    pub fn with_next_actions<I, S>(mut self, actions: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.next_actions
            .extend(actions.into_iter().map(Into::into));
        self
    }

    pub fn with_failure(mut self, exit_code: i32, errors: Vec<ErrorDetail>) -> Self {
        self.custom_failure = Some((exit_code, errors));
        self
    }
}

#[derive(Debug, Parser)]
#[command(
    name = "skillscene",
    version,
    about = "AI-Native declarative skill and scene compiler"
)]
pub struct Cli {
    /// Override central SkillScene home directory (defaults to SKILLSCENE_HOME or ~/.skillscene)
    #[arg(long, global = true)]
    pub home: Option<PathBuf>,

    /// Override user home directory for host tool roots (defaults to $HOME / %USERPROFILE%)
    #[arg(long = "user-home", global = true)]
    pub user_home: Option<PathBuf>,

    /// Deprecated no-op kept hidden solely so `v0.3.x` `skillscene upgrade` / `__bg-check`
    /// invocations passing `--project <DIR>` continue succeeding seamlessly across upgrades.
    #[arg(long = "project", global = true, hide = true, value_name = "DIR")]
    pub _deprecated_project: Option<PathBuf>,

    /// Output strict machine-readable JSON envelope on stdout
    #[arg(long, global = true)]
    pub json: bool,

    /// Skip automatic compilation/sync after mutating commands (also via SKILLSCENE_NO_SYNC=1)
    #[arg(long = "no-sync", global = true)]
    pub no_sync: bool,

    #[command(subcommand)]
    pub command: Option<Commands>,
}

#[derive(Debug, Subcommand)]
pub enum Commands {
    /// One-step setup: install CLI binary, auto-detect AI tools, deploy `skillscene` skill, and sync
    #[command(alias = "setup")]
    Init(InitArgs),
    /// Central skill library discovery, installation, update, and removal
    Lib {
        #[command(subcommand)]
        command: LibCommand,
    },
    /// Declarative scene curation and member management
    Scene {
        #[command(subcommand)]
        command: SceneCommand,
    },
    /// Deterministically compile standalone skills, stubs, and scenes to host agent directories
    Compile(CompileArgs),
    /// Safely remove managed compiled artifacts respecting ReplacePolicy and shared-dir refcounts
    Clean(CleanArgs),
    /// Search central library via SQLite FTS5/BM25 (+ CJK fallback)
    Find(FindArgs),
    /// Load a library skill's instructions (with SKILL_ROOT) or a verified single resource file
    Load(LoadArgs),
    /// Read-only status overview with per-host effective manifests and budget bars
    Status(StatusArgs),
    /// Read-only health check (budgets, Codex 256B, 24KB cap, stub policy, overlap, drift, bridge)
    Doctor,
    /// Honest observability audit (exact Tier 2 load counts + static Tier 0/Stub/1 health only)
    Audit(AuditArgs),
    /// List recorded lightweight undo snapshots
    Snapshots(SnapshotsArgs),
    /// Restore declarative configs from a snapshot and deterministically recompile
    Undo(UndoArgs),
    /// Manage fixed-path CLI bridge (~/.skillscene/bin/skillscene) and bundled `skillscene` management skill
    Bridge {
        #[command(subcommand)]
        command: BridgeCommand,
    },
    /// Inspect supported AI tools (57 built-in + custom), auto-detect installed tools, and manage target selection
    Tools {
        #[command(subcommand)]
        command: ToolsCommand,
    },
    /// Launch the embedded local Web UI (binds strictly to 127.0.0.1)
    Ui(UiArgs),
    /// Check for and install the latest SkillScene CLI release from GitHub Releases
    #[command(alias = "self-update")]
    Upgrade(UpgradeArgs),
    /// View or update persistent preferences (`update_mode`, `update_interval_hours`, `github_mirror`, `force_scene_subdir`)
    Settings(SettingsArgs),
    /// Configure OS-level periodic background skill & version auto-updates (launchd / systemd / cron / schtasks)
    Schedule {
        #[command(subcommand)]
        command: ScheduleCommand,
    },
    /// Internal detached background update checker (invoked automatically when update interval elapses)
    #[command(name = "__bg-check", hide = true)]
    BgCheck,
}

#[derive(Debug, Subcommand)]
pub enum LibCommand {
    /// Scan host tool directories (deduplicating shared ~/.agents/skills) for skills to adopt
    Scan,
    /// Adopt an existing local skill (by directory path or scanned name/id) into the central store
    Adopt {
        /// Skill directory path or discovered skill name/ID
        target: String,
        /// Optional custom canonical skill ID
        #[arg(long)]
        id: Option<String>,
        /// Overwrite existing store entry if ID already exists
        #[arg(long)]
        overwrite: bool,
    },
    /// Inspect a local folder or Git repository for single or multiple installable skills
    Inspect {
        /// Local folder path (supports `~/...`) or Git URL (supports `<url>#<subpath>`)
        source: String,
        /// Optional subdirectory inside the local folder or Git repository
        #[arg(long)]
        subpath: Option<String>,
        /// Optional Git branch, tag, or commit SHA
        #[arg(long = "ref", alias = "git-ref")]
        git_ref: Option<String>,
    },
    /// Add a skill (or batch-import a folder/repo) into the central store from a local path or Git URL
    Add {
        /// Local directory path (supports `~/...`) or Git URL (supports `<url>#<subpath>`)
        source: String,
        /// Optional custom canonical skill ID (single-skill mode only)
        #[arg(long)]
        id: Option<String>,
        /// Optional subdirectory inside a local folder or Git repository
        #[arg(long)]
        subpath: Option<String>,
        /// Optional Git branch, tag, or commit SHA
        #[arg(long = "ref", alias = "git-ref")]
        git_ref: Option<String>,
        /// Overwrite existing store entry if ID already exists
        #[arg(long)]
        overwrite: bool,
        /// Batch-import all skills discovered inside a local folder or multi-skill Git repository
        #[arg(long)]
        batch: bool,
    },
    /// List skills registered in the central library
    List {
        /// Filter by static risk level
        #[arg(long, value_enum)]
        risk: Option<RiskLevelArg>,
        /// Filter by tier placement restriction
        #[arg(long, value_enum)]
        tier: Option<TierRestrictionArg>,
        /// Compact output omitting body_preview & full resource_files, enriched with placement and cached update status
        #[arg(long)]
        compact: bool,
        /// Filter by effective placement (direct, scene, unassigned; comma-separated or repeated)
        #[arg(long, value_enum, value_delimiter = ',')]
        placement: Vec<PlacementFilterArg>,
        /// Filter by cached upstream update status (supports `issues` shortcut; comma-separated or repeated)
        #[arg(long = "update-status", value_enum, value_delimiter = ',')]
        update_status: Vec<UpdateStatusFilterArg>,
    },
    /// Enable a skill as standalone on the Workbench (`direct`) without modifying any scene memberships
    Pin {
        /// Canonical skill ID to enable standalone
        id: String,
        /// Optional rationale stored on the direct entry (e.g. slash-command, cross-scene-base)
        #[arg(long)]
        reason: Option<String>,
    },
    /// Disable a skill's standalone Workbench mount (`direct`) while preserving all scene memberships
    Unpin {
        /// Canonical skill ID to disable from standalone direct mount
        id: String,
    },
    /// Partially edit an existing skill's name, description, or Markdown body while preserving source history and notes
    Edit {
        /// Canonical skill ID to edit
        id: String,
        /// Updated display name
        #[arg(long)]
        name: Option<String>,
        /// Updated trigger description
        #[arg(long = "description", alias = "desc")]
        description: Option<String>,
        /// Updated inline Markdown instructions body
        #[arg(long)]
        body: Option<String>,
        /// Read updated Markdown instructions body from a file
        #[arg(long = "body-file")]
        body_file: Option<PathBuf>,
    },
    /// Convert a remote/missing-upstream skill to local-only (clears upstream update tracking)
    DetachSource {
        /// Canonical skill ID to detach from upstream source
        id: String,
    },
    /// Read, set, or clear a local-only note for a library skill (stored in local SQLite; never edits SKILL.md)
    Note {
        /// Canonical skill ID
        id: String,
        /// Note text to save (omit to view current note; empty/whitespace clears)
        note: Option<String>,
        /// Clear the local note for this skill
        #[arg(long)]
        clear: bool,
    },
    /// Update one skill (or all skills) from recorded upstream source with held-back removal protection
    Update {
        /// Specific skill ID to update (omit to update all library skills)
        id: Option<String>,
        /// Confirm deletion of local files removed upstream (resolves E_HELD_BACK_REMOVALS)
        #[arg(long = "allow-removals")]
        allow_removals: bool,
    },
    /// Remove a skill from the central library and FTS5 index
    Remove {
        /// Canonical skill ID to remove
        id: String,
        /// Also remove references from global scenes.yaml (records snapshot)
        #[arg(long = "prune-refs")]
        prune_refs: bool,
    },
    /// Manually create a new skill directly from description and Markdown instructions
    Create {
        /// Canonical skill ID (kebab-case)
        id: String,
        /// Display name (defaults to id)
        #[arg(long)]
        name: Option<String>,
        /// Short trigger description explaining when AI should use this skill
        #[arg(long = "description", alias = "desc")]
        description: String,
        /// Inline Markdown instructions body
        #[arg(long)]
        body: Option<String>,
        /// Read Markdown instructions body from a file
        #[arg(long = "body-file")]
        body_file: Option<PathBuf>,
        /// Overwrite existing skill with the same ID
        #[arg(long)]
        overwrite: bool,
    },
    /// Fast parallel check for upstream updates across all installed skills
    CheckUpdates {
        /// Read cached update statuses directly from SQLite without making network requests
        #[arg(long)]
        cached: bool,
        /// Filter returned skills to only actionable subsets (outdated, missing, error, issues)
        #[arg(long, value_enum)]
        only: Option<UpdateOnlyFilterArg>,
    },
    /// Search public skills on skills.sh marketplace
    Discover {
        /// Search query (omit or leave empty to show popular skills)
        #[arg(default_value = "")]
        query: String,
        /// Maximum number of results
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Install a skill directly from skills.sh (`<owner/repo>` + `<skill-id>`)
    InstallRemote {
        /// Repository slug on skills.sh (e.g. `vercel-labs/agent-skills`)
        source: String,
        /// Target skill ID inside the repository
        skill_id: String,
        /// Overwrite existing skill if already installed
        #[arg(long)]
        overwrite: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum SceneCommand {
    /// List declared scenes and standalone direct skills
    List {
        /// Embed compact member lists (resolved mount, role/use_when flags, capabilities) for each scene
        #[arg(long = "with-skills")]
        with_skills: bool,
    },
    /// Show detailed metadata, member mount modes, and live compilation preview of a scene
    Show {
        /// Scene ID
        id: String,
        /// Omit rendered_skill_md from JSON preview output
        #[arg(long = "no-render")]
        no_render: bool,
    },
    /// Create a new Tier 1 scene declaration
    Create {
        /// Scene ID (<= 58 chars, ^[a-z0-9]+(-[a-z0-9]+)*$)
        id: String,
        /// Single-source routing description (put core trigger keywords in first 220 bytes; <= 1024 chars)
        #[arg(long = "description", alias = "desc")]
        description: String,
        /// Trigger mode controlling capacity guidelines
        #[arg(long, value_enum, default_value_t = TriggerModeArg::Explicit)]
        mode: TriggerModeArg,
        /// Optional negative routing boundary to prevent false triggers
        #[arg(long = "not-for")]
        not_for: Option<String>,
    },
    /// Edit an existing scene's trigger metadata, enabled switch, or scripted-skill subdirectory policy
    Edit {
        /// Scene ID
        id: String,
        /// Updated routing description (<= 1024 chars)
        #[arg(long = "description", alias = "desc")]
        description: Option<String>,
        /// Updated trigger mode
        #[arg(long, value_enum)]
        mode: Option<TriggerModeArg>,
        /// Updated negative routing boundary
        #[arg(long = "not-for")]
        not_for: Option<String>,
        /// Clear existing negative routing boundary
        #[arg(long = "clear-not-for")]
        clear_not_for: bool,
        /// Enable or disable this scene without deleting it (`true` or `false`)
        #[arg(long)]
        enabled: Option<bool>,
        /// Override scripted-skill subdirectory bundling policy (`inherit`, `auto`, or `force`)
        #[arg(long = "force-subdir", value_enum)]
        force_subdir: Option<ForceSubdirPolicyArg>,
    },
    /// Delete a scene declaration (records a pre-delete undo snapshot)
    Delete {
        /// Scene ID to delete
        id: String,
        /// Also delete skills that belong ONLY to this scene (keeps skills shared with other scenes or Layer 1)
        #[arg(long = "with-skills", alias = "delete-exclusive-skills")]
        with_skills: bool,
    },
    /// Add (or partially update) a skill inside a Tier 1 scene
    AddSkill {
        /// Target scene ID
        scene_id: String,
        /// Central skill ID to add
        skill_id: String,
        /// When the agent should load this sub-skill inside the scene
        #[arg(long = "use-when")]
        use_when: Option<String>,
        /// Semantic role inside the scene (e.g. core-standard, review-checklist)
        #[arg(long)]
        role: Option<String>,
        /// Scene-specific override note
        #[arg(long)]
        note: Option<String>,
        /// Mounting strategy: auto (policy-driven), inline (guide.md), or stub (silent native copy). Omit when updating an existing member to preserve its current mount.
        #[arg(long, value_enum)]
        mount: Option<SceneMountModeArg>,
    },
    /// Edit metadata, placement, mount strategy, or enabled state of an existing scene member (fails if not present)
    EditSkill {
        /// Target scene ID
        scene_id: String,
        /// Existing member skill ID
        skill_id: String,
        /// Updated semantic role inside the scene
        #[arg(long)]
        role: Option<String>,
        /// Clear existing role
        #[arg(long = "clear-role")]
        clear_role: bool,
        /// Updated `when to read` routing summary
        #[arg(long = "use-when")]
        use_when: Option<String>,
        /// Clear existing use_when
        #[arg(long = "clear-use-when")]
        clear_use_when: bool,
        /// Updated scene-specific override note
        #[arg(long)]
        note: Option<String>,
        /// Clear existing scene note
        #[arg(long = "clear-note")]
        clear_note: bool,
        /// Updated low-level mounting strategy (`auto`, `inline`, `stub`)
        #[arg(long, value_enum)]
        mount: Option<SceneMountModeArg>,
        /// High-level scripted-skill placement (`auto` = follow scene policy, `force-subdir` = bundle inside scene subdir, `stub` = keep outer native copy)
        #[arg(long, value_enum)]
        placement: Option<MemberPlacementArg>,
        /// Enable or disable this member inside the scene (`true` or `false`)
        #[arg(long)]
        enabled: Option<bool>,
    },
    /// Move a member skill from one scene to another in a single snapshot (preserving role/use_when/note/mount)
    MoveSkill {
        /// Source scene ID
        from_scene: String,
        /// Destination scene ID
        to_scene: String,
        /// Member skill ID to move
        skill_id: String,
        /// Optional updated role in destination scene
        #[arg(long)]
        role: Option<String>,
        /// Optional updated use_when in destination scene
        #[arg(long = "use-when")]
        use_when: Option<String>,
    },
    /// Remove a skill from a Tier 1 scene
    RemoveSkill {
        /// Target scene ID
        scene_id: String,
        /// Skill ID to remove
        skill_id: String,
    },
    /// Legacy alias: set a scene-specific note on a member skill (prefer `scene edit-skill --note`)
    #[command(hide = true)]
    SetNote {
        /// Target scene ID
        scene_id: String,
        /// Member skill ID
        skill_id: String,
        /// Override note text
        note: String,
    },
    /// Promote a skill to standalone Tier 0 direct mount (note: removes from scenes unless `--keep-scenes`; prefer `lib pin` to keep scenes safely)
    Promote {
        /// Skill ID
        skill_id: String,
        /// Target tier (default: tier0)
        #[arg(long, value_enum, default_value_t = PromoteTierArg::Tier0)]
        to: PromoteTierArg,
        /// Optional rationale stored on Tier 0 entry (e.g. slash-command, has-scripts)
        #[arg(long)]
        reason: Option<String>,
        /// Target scene ID when promoting `--to tier1`
        #[arg(long)]
        scene: Option<String>,
        /// Keep the skill in its existing scenes while also enabling it in Layer 1
        #[arg(long = "keep-scenes")]
        keep_scenes: bool,
    },
    /// Demote a skill to library-only Tier 2 (removes direct AND scenes unless `--direct-only`; prefer `lib unpin` to disable standalone only)
    Demote {
        /// Skill ID to demote
        skill_id: String,
        /// Target tier (default: tier2)
        #[arg(long, value_enum, default_value_t = DemoteTierArg::Tier2)]
        to: DemoteTierArg,
        /// Target scene ID when demoting `--to tier1`
        #[arg(long)]
        scene: Option<String>,
        /// Only remove from standalone Layer 1 direct mount while preserving scene memberships
        #[arg(long = "direct-only")]
        direct_only: bool,
    },
}

#[derive(Debug, Args)]
pub struct CompileArgs {
    /// Restrict compilation to specific host target tool(s)
    #[arg(long = "target", value_delimiter = ',')]
    pub targets: Vec<String>,
    /// Preview actions, conflicts, and budget impact without touching host directories
    #[arg(long = "dry-run")]
    pub dry_run: bool,
    /// Read-only drift verification (exits non-zero if artifacts differ)
    #[arg(long)]
    pub check: bool,
    /// Allow overwriting unmanaged or locally modified targets (backs up to kept-copies/ first)
    #[arg(long)]
    pub force: bool,
    /// Confirm impact on multi-tool shared directories such as `~/.agents/skills`
    #[arg(long)]
    pub shared: bool,
    /// Allow downgrading Tier 0-only skills into inline Tier 1 scenes (strips native capabilities)
    #[arg(long = "allow-downgrade")]
    pub allow_downgrade: bool,
    /// Full takeover mode: clean unmanaged symlinks/dirs in target dirs & global `~/.agents/skills/` (backs up real dirs, skips `.*` hidden dirs)
    #[arg(long)]
    pub takeover: bool,
}

#[derive(Debug, Args)]
pub struct CleanArgs {
    /// Restrict cleanup to specific host target tool(s)
    #[arg(long = "target", value_delimiter = ',')]
    pub targets: Vec<String>,
    /// Preview removals without deleting anything
    #[arg(long = "dry-run")]
    pub dry_run: bool,
    /// Allow removing locally modified directories (backs up to kept-copies/ first)
    #[arg(long)]
    pub force: bool,
    /// Confirm removal inside multi-tool shared directories
    #[arg(long)]
    pub shared: bool,
}

#[derive(Debug, Args)]
pub struct FindArgs {
    /// Search query (supports English camelCase/hyphen terms and Chinese substring fallback)
    pub query: String,
    /// Optional scene ID to filter matches within
    #[arg(long)]
    pub scene: Option<String>,
    /// Maximum hits to return (1..=50)
    #[arg(long, default_value_t = 5)]
    pub limit: usize,
}

#[derive(Debug, Args)]
pub struct LoadArgs {
    /// Canonical skill ID in the central store
    pub skill_id: String,
    /// Optional relative path to load a single verified resource file inside SKILL_ROOT
    #[arg(long)]
    pub resource: Option<String>,
}

#[derive(Debug, Args)]
pub struct StatusArgs {
    /// Omit per-artifact deployed records from JSON output while keeping deployed_count & budgets
    #[arg(long)]
    pub compact: bool,
}

#[derive(Debug, Args)]
pub struct AuditArgs {
    /// Lookback window in days for Tier 2 load telemetry
    #[arg(long, default_value_t = 30)]
    pub days: i64,
}

#[derive(Debug, Args)]
pub struct SnapshotsArgs {
    /// Maximum snapshots to list
    #[arg(long, default_value_t = 20)]
    pub limit: usize,
}

#[derive(Debug, Args)]
pub struct UndoArgs {
    /// Specific snapshot ID to restore (defaults to latest snapshot whose config differs)
    pub snap_id: Option<String>,
    /// Preview snapshot restoration without modifying configs or recompiling
    #[arg(long = "dry-run")]
    pub dry_run: bool,
    /// Pass `--force` to the post-restore recompile
    #[arg(long)]
    pub force: bool,
    /// Pass `--shared` to the post-restore recompile
    #[arg(long)]
    pub shared: bool,
    /// Pass `--allow-downgrade` to the post-restore recompile
    #[arg(long = "allow-downgrade")]
    pub allow_downgrade: bool,
}

#[derive(Debug, Args)]
pub struct UiArgs {
    /// Localhost TCP port to bind on 127.0.0.1 (0 picks an available ephemeral port)
    #[arg(long, default_value_t = 17320)]
    pub port: u16,
    /// Do not automatically open the browser on startup
    #[arg(long = "no-open")]
    pub no_open: bool,
}

#[derive(Debug, Args)]
pub struct InitArgs {
    /// Language for the bundled `skillscene` skill (`zh-CN` or `en`; auto-detected from locale if omitted)
    #[arg(long)]
    pub lang: Option<String>,
    /// Skip deploying the bundled `skillscene` skill (install CLI binary and detect tools only)
    #[arg(long = "no-skill", alias = "no-meta-skill")]
    pub no_skill: bool,
    /// Explicitly choose target AI tools (comma-separated or repeated; defaults to auto-detected tools)
    #[arg(long, value_delimiter = ',')]
    pub targets: Vec<String>,
}

#[derive(Debug, Args)]
pub struct SettingsArgs {
    /// Unified update strategy: `manual` (no auto check), `notify` (check & remind), or `auto` (check & auto-update skills)
    #[arg(long = "update-mode", value_enum)]
    pub update_mode: Option<UpdateMode>,
    /// Periodic update check/auto-update interval in hours (`1..=720`, default 24)
    #[arg(long = "update-interval-hours")]
    pub update_interval_hours: Option<u32>,
    /// GitHub download acceleration mirror prefix(es), comma-separated (e.g. `https://gh-proxy.com/`, or `off` for direct)
    #[arg(long = "github-mirror")]
    pub github_mirror: Option<String>,
    /// Global default for bundling scripted scene members into `scene-<id>/references/<skill>/` (`true` or `false`)
    #[arg(long = "force-scene-subdir")]
    pub force_scene_subdir: Option<bool>,
}

#[derive(Debug, Subcommand)]
pub enum ScheduleCommand {
    /// Show OS background auto-update schedule status and recent log entries
    Status,
    /// Enable (or update) OS-level periodic background auto-updates
    Enable {
        /// Interval in hours (1..=720; defaults to configured `update_interval_hours`)
        #[arg(long = "every")]
        every: Option<u32>,
        /// Allow deleting local skill files removed upstream during scheduled updates
        #[arg(long = "allow-removals")]
        allow_removals: bool,
    },
    /// Disable and remove the OS-level periodic background auto-update schedule
    Disable,
    /// Execute one scheduled update cycle immediately (checks CLI version, updates skills, auto-syncs, logs result)
    RunNow {
        /// Allow deleting local skill files removed upstream
        #[arg(long = "allow-removals")]
        allow_removals: bool,
    },
}

#[derive(Debug, Args)]
pub struct UpgradeArgs {
    /// Check whether a newer SkillScene CLI release is available without installing
    #[arg(long)]
    pub check: bool,
    /// Install a specific release version/tag (e.g. `0.2.0` or `v0.2.0`)
    #[arg(long)]
    pub version: Option<String>,
    /// Reinstall even if the current version already matches the target release
    #[arg(long)]
    pub force: bool,
    /// Skip updating the bundled `skillscene` management skill after upgrading
    #[arg(long = "no-meta-skill", alias = "no-skill")]
    pub no_meta_skill: bool,
}

#[derive(Debug, Subcommand)]
pub enum BridgeCommand {
    /// Install/update `~/.skillscene/bin/skillscene` + `.version` (and optionally import bundled `skillscene` skill)
    Install {
        /// Also import bundled `skillscene` management skill into the central store
        #[arg(long = "with-meta-skill")]
        with_meta_skill: bool,
        /// Import bundled `skillscene` skill AND pin it standalone on the Workbench
        #[arg(long = "promote-meta-skill")]
        promote_meta_skill: bool,
        /// Optional custom directory containing `skillscene/SKILL.md`
        #[arg(long = "meta-skill-path")]
        meta_skill_path: Option<PathBuf>,
        /// Overwrite existing `skillscene` skill in central store
        #[arg(long)]
        overwrite: bool,
        /// Language for the bundled `skillscene` skill (`zh-CN` or `en`)
        #[arg(long)]
        lang: Option<String>,
    },
    /// Switch the installed `skillscene` management skill language (`zh-CN` or `en`)
    SetLang {
        /// Target language code (`zh-CN` or `en`)
        lang: String,
    },
    /// Reset the bundled `skillscene` management skill back to its built-in default (auto-snapshots first)
    Reset,
    /// Inspect CLI bridge version alignment and bundled `skillscene` skill status
    Status,
}

#[derive(Debug, Subcommand)]
pub enum ToolsCommand {
    /// List supported built-in and custom AI tools (with optional detection and category filters)
    List {
        /// Only show tools detected under user_home (plus user-defined custom tools)
        #[arg(long)]
        detected: bool,
        /// Filter by tool category (`coding`, `assistant`, or `custom`)
        #[arg(long, value_enum)]
        category: Option<ToolCategoryArg>,
    },
    /// Detect which AI tools are installed on this machine (strictly ignores empty ~/.agents)
    Detect,
    /// Register a user-defined custom AI tool in ~/.skillscene/scenes.yaml
    AddCustom {
        /// Custom tool key (normalized to kebab-case, e.g. `my-agent`)
        key: String,
        /// Human-readable display name
        #[arg(long = "name")]
        display_name: String,
        /// Global skills directory (absolute path, `~/...`, or home-relative such as `.my-agent/skills`)
        #[arg(long = "global-dir")]
        global_dir: String,
        /// Tool category (`coding`, `assistant`, or `custom`; defaults to `custom`)
        #[arg(long, value_enum, default_value_t = ToolCategoryArg::Custom)]
        category: ToolCategoryArg,
        /// Forbid symlinks and force physical copy mode for this tool
        #[arg(long = "no-symlink")]
        no_symlink: bool,
    },
    /// Remove a user-defined custom AI tool from ~/.skillscene/scenes.yaml
    RemoveCustom {
        /// Custom tool key to remove
        key: String,
    },
    /// Set active compilation target tools in ~/.skillscene/scenes.yaml
    SetTargets {
        /// Target tool keys (space-separated or comma-separated; supports aliases like cursor, windsurf, claude_code)
        #[arg(required = true, value_delimiter = ',')]
        targets: Vec<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ToolCategoryArg {
    Coding,
    #[value(alias = "lobster")]
    Assistant,
    Custom,
}

impl From<ToolCategoryArg> for ToolCategory {
    fn from(value: ToolCategoryArg) -> Self {
        match value {
            ToolCategoryArg::Coding => Self::Coding,
            ToolCategoryArg::Assistant => Self::Assistant,
            ToolCategoryArg::Custom => Self::Custom,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ForceSubdirPolicyArg {
    /// Follow the global `force_scene_subdir` default
    Inherit,
    /// Auto-decide per skill (pure docs inline, scripted skills as outer stub)
    Auto,
    /// Force all scene members (including scripts/) into `scene-<id>/references/<skill>/`
    Force,
}

impl ForceSubdirPolicyArg {
    pub const fn to_option_bool(self) -> Option<bool> {
        match self {
            Self::Inherit => None,
            Self::Auto => Some(false),
            Self::Force => Some(true),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum MemberPlacementArg {
    /// Follow scene subdirectory policy
    Auto,
    /// Force this skill (including scripts/) into `scene-<id>/references/<skill>/`
    #[value(name = "force-subdir", alias = "force_subdir", alias = "subdir")]
    ForceSubdir,
    /// Keep as outer native copy (Tier 0-Stub)
    #[value(alias = "outer")]
    Stub,
}

impl MemberPlacementArg {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::ForceSubdir => "force_subdir",
            Self::Stub => "stub",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum TriggerModeArg {
    Explicit,
    Implicit,
    #[value(name = "agents_md", alias = "agents-md")]
    AgentsMd,
}

impl From<TriggerModeArg> for TriggerMode {
    fn from(value: TriggerModeArg) -> Self {
        match value {
            TriggerModeArg::Explicit => Self::Explicit,
            TriggerModeArg::Implicit => Self::Implicit,
            TriggerModeArg::AgentsMd => Self::AgentsMd,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum SceneMountModeArg {
    Auto,
    Inline,
    Stub,
}

impl From<SceneMountModeArg> for SceneMountMode {
    fn from(value: SceneMountModeArg) -> Self {
        match value {
            SceneMountModeArg::Auto => Self::Auto,
            SceneMountModeArg::Inline => Self::Inline,
            SceneMountModeArg::Stub => Self::Stub,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum PromoteTierArg {
    Tier0,
    Tier1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum DemoteTierArg {
    Tier1,
    Tier2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum RiskLevelArg {
    Clean,
    #[value(name = "elevated_capabilities", alias = "elevated-capabilities")]
    ElevatedCapabilities,
    #[value(name = "scripts_unreviewed", alias = "scripts-unreviewed")]
    ScriptsUnreviewed,
    #[value(name = "high_risk", alias = "high-risk")]
    HighRisk,
}

impl From<RiskLevelArg> for RiskLevel {
    fn from(value: RiskLevelArg) -> Self {
        match value {
            RiskLevelArg::Clean => Self::Clean,
            RiskLevelArg::ElevatedCapabilities => Self::ElevatedCapabilities,
            RiskLevelArg::ScriptsUnreviewed => Self::ScriptsUnreviewed,
            RiskLevelArg::HighRisk => Self::HighRisk,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum TierRestrictionArg {
    Any,
    #[value(name = "tier0_only", alias = "tier0-only")]
    Tier0Only,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum PlacementFilterArg {
    Direct,
    Scene,
    Unassigned,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum UpdateStatusFilterArg {
    #[value(name = "up_to_date", alias = "up-to-date")]
    UpToDate,
    #[value(name = "update_available", alias = "update-available", alias = "outdated")]
    UpdateAvailable,
    #[value(name = "source_missing", alias = "source-missing", alias = "missing")]
    SourceMissing,
    Error,
    #[value(name = "local_only", alias = "local-only")]
    LocalOnly,
    Unchecked,
    /// Matches any actionable issue (`update_available`, `source_missing`, or `error`)
    Issues,
}

impl UpdateStatusFilterArg {
    pub fn matches_status(self, status: &str) -> bool {
        match self {
            Self::UpToDate => status == "up_to_date",
            Self::UpdateAvailable => status == "update_available",
            Self::SourceMissing => status == "source_missing",
            Self::Error => status == "error",
            Self::LocalOnly => status == "local_only",
            Self::Unchecked => status == "unchecked",
            Self::Issues => matches!(status, "update_available" | "source_missing" | "error"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum UpdateOnlyFilterArg {
    Outdated,
    Missing,
    Error,
    Issues,
}

impl From<TierRestrictionArg> for TierRestriction {
    fn from(value: TierRestrictionArg) -> Self {
        match value {
            TierRestrictionArg::Any => Self::Any,
            TierRestrictionArg::Tier0Only => Self::Tier0Only,
        }
    }
}

pub fn parse_tool_targets(raw: &[String]) -> Result<Vec<ToolTarget>> {
    let mut out = Vec::new();
    for item in raw {
        let trimmed = item.trim();
        if trimmed.is_empty() {
            continue;
        }
        let target: ToolTarget = trimmed.parse()?;
        if !out.contains(&target) {
            out.push(target);
        }
    }
    Ok(out)
}

/// Primary CLI entry point invoked by `src/main.rs`.
pub fn run() -> i32 {
    run_from(std::env::args_os())
}

/// Runs the CLI against an arbitrary argument list and returns a POSIX exit code.
pub fn run_from<I, T>(args: I) -> i32
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    let raw_args: Vec<OsString> = args.into_iter().map(Into::into).collect();
    let wants_json = raw_args.iter().any(|a| a == "--json");

    let cli = match Cli::try_parse_from(&raw_args) {
        Ok(cli) => cli,
        Err(err) => {
            if !err.use_stderr() {
                let _ = err.print();
                return 0;
            }
            if wants_json {
                let app_err = AppError::invalid_config(err.to_string().trim().to_string());
                emit_json_error(&app_err);
                return app_err.exit_code();
            }
            let _ = err.print();
            return err.exit_code();
        }
    };

    match execute_cli(cli) {
        Ok((json_mode, output)) => {
            if let Some((exit_code, errors)) = output.custom_failure {
                if json_mode {
                    let env = JsonEnvelope {
                        ok: false,
                        data: Some(output.json_data),
                        warnings: output.warnings,
                        errors,
                        next_actions: output.next_actions,
                    };
                    println!("{}", serde_json::to_string_pretty(&env).unwrap_or_default());
                } else {
                    if !output.human_text.is_empty() {
                        println!("{}", output.human_text);
                    }
                    for w in &output.warnings {
                        eprintln!("warning: {w}");
                    }
                    for e in &errors {
                        eprintln!("{}: {}", e.code, e.message);
                        if let Some(ref hint) = e.hint {
                            eprintln!("hint: {hint}");
                        }
                    }
                }
                return exit_code;
            }

            if json_mode {
                let env = JsonEnvelope::success(output.json_data)
                    .with_warnings(output.warnings)
                    .with_next_actions(output.next_actions);
                println!("{}", serde_json::to_string_pretty(&env).unwrap_or_default());
            } else {
                if !output.human_text.is_empty() {
                    println!("{}", output.human_text);
                }
                for w in &output.warnings {
                    eprintln!("warning: {w}");
                }
                for a in &output.next_actions {
                    eprintln!("next: {a}");
                }
            }
            0
        }
        Err(err) => {
            if wants_json {
                emit_json_error(&err);
            } else {
                eprintln!("{err}");
                if let Some(hint) = err.hint() {
                    eprintln!("hint: {hint}");
                }
            }
            err.exit_code()
        }
    }
}

fn emit_json_error(err: &AppError) {
    let mut env: JsonEnvelope<serde_json::Value> = JsonEnvelope::failure(err);
    if let Some(hint) = err.hint() {
        env.next_actions.push(hint.to_string());
    }
    println!("{}", serde_json::to_string_pretty(&env).unwrap_or_default());
}

fn is_env_truthy(var: &str) -> bool {
    std::env::var(var)
        .ok()
        .map(|v| {
            matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        })
        .unwrap_or(false)
}

fn build_context(cli: &Cli) -> Result<CliContext> {
    let paths = SkillScenePaths::resolve(cli.home.as_deref())?;
    let user_home = match &cli.user_home {
        Some(p) => p.clone(),
        None => resolve_user_home()?,
    };
    Ok(CliContext {
        paths,
        user_home,
        json: cli.json,
        no_sync: cli.no_sync || is_env_truthy("SKILLSCENE_NO_SYNC"),
    })
}

fn execute_cli(cli: Cli) -> Result<(bool, CommandOutput)> {
    let json = cli.json;
    let ctx = build_context(&cli)?;

    let run_runtime_hook = matches!(
        cli.command.as_ref(),
        Some(
            Commands::Init(_)
                | Commands::Lib { .. }
                | Commands::Scene { .. }
                | Commands::Compile(_)
                | Commands::Clean(_)
                | Commands::Find(_)
                | Commands::Load(_)
                | Commands::Status(_)
                | Commands::Doctor
                | Commands::Audit(_)
                | Commands::Snapshots(_)
                | Commands::Undo(_)
                | Commands::Bridge { .. }
                | Commands::Tools { .. }
                | Commands::Settings(_)
        )
    );
    let include_skill_notice = !matches!(
        cli.command.as_ref(),
        Some(Commands::Lib {
            command: LibCommand::Update { .. } | LibCommand::CheckUpdates { .. }
        })
    );

    let out = match cli.command {
        None => {
            let info = serde_json::json!({
                "version": env!("CARGO_PKG_VERSION"),
                "home": ctx.paths.home(),
                "user_home": ctx.user_home,
            });
            let human = format!(
                "skillscene {} (home: {})",
                env!("CARGO_PKG_VERSION"),
                ctx.paths.home().display()
            );
            CommandOutput::ok(&info, human)?
        }
        Some(Commands::Init(args)) => commands::handle_init(&ctx, args)?,
        Some(Commands::Lib { command }) => commands::handle_lib(&ctx, command)?,
        Some(Commands::Scene { command }) => commands::handle_scene(&ctx, command)?,
        Some(Commands::Compile(args)) => commands::handle_compile(&ctx, args)?,
        Some(Commands::Clean(args)) => commands::handle_clean(&ctx, args)?,
        Some(Commands::Find(args)) => commands::handle_find(&ctx, args)?,
        Some(Commands::Load(args)) => commands::handle_load(&ctx, args)?,
        Some(Commands::Status(args)) => inspect::handle_status(&ctx, args)?,
        Some(Commands::Doctor) => inspect::handle_doctor(&ctx)?,
        Some(Commands::Audit(args)) => inspect::handle_audit(&ctx, args)?,
        Some(Commands::Snapshots(args)) => commands::handle_snapshots(&ctx, args)?,
        Some(Commands::Undo(args)) => commands::handle_undo(&ctx, args)?,
        Some(Commands::Bridge { command }) => commands::handle_bridge(&ctx, command)?,
        Some(Commands::Tools { command }) => commands::handle_tools(&ctx, command)?,
        Some(Commands::Ui(args)) => commands::handle_ui(&ctx, args)?,
        Some(Commands::Upgrade(args)) => upgrade::handle_upgrade(&ctx, args)?,
        Some(Commands::Settings(args)) => commands::handle_settings(&ctx, args)?,
        Some(Commands::Schedule { command }) => schedule::handle_schedule(&ctx, command)?,
        Some(Commands::BgCheck) => schedule::handle_bg_check(&ctx)?,
    };

    if run_runtime_hook {
        schedule::maybe_run_runtime_update_hook(&ctx, include_skill_notice);
    }

    Ok((json, out))
}
