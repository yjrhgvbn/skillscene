pub mod commands;
pub mod inspect;
pub mod schedule;
pub mod upgrade;

use std::ffi::OsString;
use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};
use serde::Serialize;

use crate::compiler::planner::CompileScope;
use crate::error::{AppError, ErrorDetail, JsonEnvelope, Result};
use crate::schema::{
    AgentsMdMode, GitStrategy, RiskLevel, SceneMountMode, SubdirMode, TierRestriction,
    ToolCategory, ToolTarget, TriggerMode,
};
use crate::store::{resolve_user_home, SkillScenePaths};

/// Resolved runtime context shared by all CLI subcommands and the embedded Web UI server.
#[derive(Debug, Clone)]
pub struct CliContext {
    pub paths: SkillScenePaths,
    pub user_home: PathBuf,
    pub project_root: PathBuf,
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

    /// Override project workspace root directory (defaults to current working directory)
    #[arg(long, global = true)]
    pub project: Option<PathBuf>,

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
    /// Declarative scene curation and tier promotion/demotion
    Scene {
        #[command(subcommand)]
        command: SceneCommand,
    },
    /// Project-level declaration, dependency sync, diff, and Git strategy
    Project {
        #[command(subcommand)]
        command: ProjectCommand,
    },
    /// Deterministically compile Tier 0 + Tier 0-Stub + Tier 1 artifacts to host agent directories
    Compile(CompileArgs),
    /// Safely remove managed compiled artifacts respecting ReplacePolicy and shared-dir refcounts
    Clean(CleanArgs),
    /// Search central library via SQLite FTS5/BM25 (+ CJK fallback)
    Find(FindArgs),
    /// Load a Tier 2 skill's instructions (with SKILL_ROOT) or a verified single resource file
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
    /// Manage fixed-path CLI bridge (~/.skillscene/bin/skillscene) and bundled manage-skillscene Meta-Skill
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
    /// View or update persistent preferences (`auto_sync`, `update_interval_hours`, `github_mirror`, etc.)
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
        #[arg(long = "git-ref", alias = "ref")]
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
        /// Also remove references from global scenes.yaml and current project .skillscene.yaml (records snapshot)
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
    CheckUpdates,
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
    /// List declared scenes and Tier 0 direct skills
    List {
        /// Scope to inspect
        #[arg(long, value_enum, default_value_t = ScopeArg::All)]
        scope: ScopeArg,
    },
    /// Show detailed metadata, member mount modes, and live compilation preview of a scene
    Show {
        /// Scene ID
        id: String,
        /// Scope to inspect
        #[arg(long, value_enum, default_value_t = SingleScopeArg::Global)]
        scope: SingleScopeArg,
    },
    /// Create a new Tier 1 scene declaration
    Create {
        /// Scene ID (<= 58 chars, ^[a-z0-9]+(-[a-z0-9]+)*$)
        id: String,
        /// Single-source routing description (put core trigger keywords in first 220 bytes; <= 1024 chars)
        #[arg(long = "description", alias = "desc")]
        description: String,
        /// Trigger mode controlling capacity guidelines and AGENTS.md participation
        #[arg(long, value_enum, default_value_t = TriggerModeArg::Explicit)]
        mode: TriggerModeArg,
        /// Optional negative routing boundary to prevent false triggers
        #[arg(long = "not-for")]
        not_for: Option<String>,
        /// Scope where the scene is declared
        #[arg(long, value_enum, default_value_t = SingleScopeArg::Global)]
        scope: SingleScopeArg,
    },
    /// Edit an existing scene's trigger metadata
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
        /// Scope where the scene is declared
        #[arg(long, value_enum, default_value_t = SingleScopeArg::Global)]
        scope: SingleScopeArg,
    },
    /// Delete a scene declaration (records a pre-delete undo snapshot)
    Delete {
        /// Scene ID to delete
        id: String,
        /// Scope to delete from
        #[arg(long, value_enum, default_value_t = SingleScopeArg::Global)]
        scope: SingleScopeArg,
        /// Also delete skills that belong ONLY to this scene (keeps skills shared with other scenes or Layer 1)
        #[arg(long = "with-skills", alias = "delete-exclusive-skills")]
        with_skills: bool,
    },
    /// Add (or update) a skill inside a Tier 1 scene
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
        /// Mounting strategy: auto (policy-driven), inline (guide.md), or stub (silent native copy)
        #[arg(long, value_enum, default_value_t = SceneMountModeArg::Auto)]
        mount: SceneMountModeArg,
        /// Scope to modify
        #[arg(long, value_enum, default_value_t = SingleScopeArg::Global)]
        scope: SingleScopeArg,
    },
    /// Remove a skill from a Tier 1 scene
    RemoveSkill {
        /// Target scene ID
        scene_id: String,
        /// Skill ID to remove
        skill_id: String,
        /// Scope to modify
        #[arg(long, value_enum, default_value_t = SingleScopeArg::Global)]
        scope: SingleScopeArg,
    },
    /// Set or update a scene-specific note on a member skill
    SetNote {
        /// Target scene ID
        scene_id: String,
        /// Member skill ID
        skill_id: String,
        /// Override note text
        note: String,
        /// Scope to modify
        #[arg(long, value_enum, default_value_t = SingleScopeArg::Global)]
        scope: SingleScopeArg,
    },
    /// Promote a skill to Tier 0 direct mount (or into a Tier 1 scene)
    Promote {
        /// Skill ID (or `./local-path` in project scope)
        skill_id: String,
        /// Target tier (default: tier0)
        #[arg(long, value_enum, default_value_t = PromoteTierArg::Tier0)]
        to: PromoteTierArg,
        /// Scope to update
        #[arg(long, value_enum, default_value_t = SingleScopeArg::Global)]
        scope: SingleScopeArg,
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
    /// Demote a skill to Tier 2 library pool (or into a Tier 1 scene)
    Demote {
        /// Skill ID to demote
        skill_id: String,
        /// Target tier (default: tier2)
        #[arg(long, value_enum, default_value_t = DemoteTierArg::Tier2)]
        to: DemoteTierArg,
        /// Scope to update
        #[arg(long, value_enum, default_value_t = SingleScopeArg::Global)]
        scope: SingleScopeArg,
        /// Target scene ID when demoting `--to tier1`
        #[arg(long)]
        scene: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
pub enum ProjectCommand {
    /// Initialize `<project>/.skillscene.yaml`
    Init {
        /// Project display name (defaults to directory name)
        #[arg(long)]
        name: Option<String>,
        /// Target host tools (comma-separated or repeated)
        #[arg(long = "targets", value_delimiter = ',')]
        targets: Vec<String>,
        /// Project Git boundary strategy
        #[arg(long = "git-strategy", alias = "strategy", value_enum, default_value_t = GitStrategyArg::LocalExclude)]
        git_strategy: GitStrategyArg,
        /// Global scenes to extend (e.g. `global:frontend-craft`, comma-separated or repeated)
        #[arg(long, value_delimiter = ',')]
        extends: Vec<String>,
        /// AGENTS.md managed anchor mode
        #[arg(long = "agents-md", value_enum, default_value_t = AgentsMdModeArg::Off)]
        agents_md: AgentsMdModeArg,
        /// Overwrite existing `.skillscene.yaml`
        #[arg(long)]
        force: bool,
    },
    /// Sync missing project skills against `.skillscene.yaml` and `skillscene.lock`
    Sync {
        /// Preview missing/mismatched skills without installing
        #[arg(long = "dry-run")]
        dry_run: bool,
    },
    /// Show read-only drift between project declaration, lockfile, central store, and disk
    Diff,
    /// Switch project `git_strategy` between `local-exclude` and `repo-committed`
    SetStrategy {
        /// New Git strategy
        #[arg(value_enum)]
        strategy: GitStrategyArg,
    },
    /// Manage project subdirectory skill placement (AI auto-decide vs force subdirectory)
    Subdir {
        #[command(subcommand)]
        command: ProjectSubdirCommand,
    },
}

#[derive(Debug, Subcommand)]
pub enum ProjectSubdirCommand {
    /// List detected subdirectories and configured subdirectory placement rules
    List,
    /// Set project-level subdirectory mode (`auto` = AI decides, `force` = force subdirectory)
    SetMode {
        #[arg(value_enum)]
        mode: SubdirModeArg,
    },
    /// Add or update a subdirectory placement rule binding skills/scenes to `<project>/<path>/`
    Add {
        /// Project-relative subdirectory path (e.g. `web-ui` or `packages/app`)
        path: String,
        /// Placement mode for this subdirectory
        #[arg(long, value_enum, default_value_t = SubdirModeArg::Force)]
        mode: SubdirModeArg,
        /// Skill IDs to deploy into this subdirectory (comma-separated)
        #[arg(long, value_delimiter = ',')]
        skills: Vec<String>,
        /// Scene IDs to deploy into this subdirectory (comma-separated)
        #[arg(long, value_delimiter = ',')]
        scenes: Vec<String>,
    },
    /// Remove a subdirectory placement rule
    Remove {
        /// Project-relative subdirectory path to remove
        path: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum SubdirModeArg {
    Auto,
    Force,
}

impl From<SubdirModeArg> for SubdirMode {
    fn from(value: SubdirModeArg) -> Self {
        match value {
            SubdirModeArg::Auto => Self::Auto,
            SubdirModeArg::Force => Self::Force,
        }
    }
}

#[derive(Debug, Args)]
pub struct CompileArgs {
    /// Compilation scope
    #[arg(long, value_enum, default_value_t = ScopeArg::All)]
    pub scope: ScopeArg,
    /// Restrict compilation to specific host target tool(s)
    #[arg(long = "target", value_delimiter = ',')]
    pub targets: Vec<String>,
    /// Preview actions, conflicts, and budget impact without touching host directories
    #[arg(long = "dry-run")]
    pub dry_run: bool,
    /// Read-only CI drift verification (exits non-zero if artifacts/lockfile/anchors differ)
    #[arg(long)]
    pub check: bool,
    /// Allow overwriting unmanaged or locally modified targets (backs up to kept-copies/ first)
    #[arg(long)]
    pub force: bool,
    /// Confirm impact on multi-tool shared directories such as `.agents/skills`
    #[arg(long)]
    pub shared: bool,
    /// Allow downgrading Tier 0-only skills into inline Tier 1 scenes (strips native capabilities)
    #[arg(long = "allow-downgrade")]
    pub allow_downgrade: bool,
    /// Write/update `<project>/skillscene.lock` even under `local-exclude`
    #[arg(long = "write-lockfile")]
    pub write_lockfile: bool,
    /// Full takeover mode: clean unmanaged symlinks/dirs in target dirs & global ~/.agents/skills/ (backs up real dirs, skips .* hidden dirs)
    #[arg(long)]
    pub takeover: bool,
}

#[derive(Debug, Args)]
pub struct CleanArgs {
    /// Clean scope
    #[arg(long, value_enum, default_value_t = ScopeArg::All)]
    pub scope: ScopeArg,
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
    /// Scope to inspect
    #[arg(long, value_enum, default_value_t = ScopeArg::All)]
    pub scope: ScopeArg,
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
    /// Enable or disable automatic sync after CLI and Web UI changes (`true` or `false`)
    #[arg(long = "auto-sync")]
    pub auto_sync: Option<bool>,
    /// Enable or disable automatic periodic update checks (`true` or `false`)
    #[arg(long = "auto-check-updates")]
    pub auto_check_updates: Option<bool>,
    /// Enable or disable automatic applying of detected skill updates (`true` or `false`)
    #[arg(long = "auto-update")]
    pub auto_update: Option<bool>,
    /// Periodic update check/auto-update interval in hours (`1..=720`, default 24)
    #[arg(long = "update-interval-hours")]
    pub update_interval_hours: Option<u32>,
    /// GitHub download acceleration mirror prefix(es), comma-separated (e.g. `https://gh-proxy.com/`, or `off` for direct)
    #[arg(long = "github-mirror")]
    pub github_mirror: Option<String>,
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
    /// Skip updating the bundled `manage-skillscene` Meta-Skill after upgrading
    #[arg(long = "no-meta-skill")]
    pub no_meta_skill: bool,
}

#[derive(Debug, Subcommand)]
pub enum BridgeCommand {
    /// Install/update `~/.skillscene/bin/skillscene` + `.version` (and optionally import manage-skillscene)
    Install {
        /// Also import bundled `manage-skillscene` Meta-Skill into the central store
        #[arg(long = "with-meta-skill")]
        with_meta_skill: bool,
        /// Import `manage-skillscene` AND add it to global Tier 0 `direct`
        #[arg(long = "promote-meta-skill")]
        promote_meta_skill: bool,
        /// Optional custom directory containing `manage-skillscene/SKILL.md`
        #[arg(long = "meta-skill-path")]
        meta_skill_path: Option<PathBuf>,
        /// Overwrite existing `manage-skillscene` in central store
        #[arg(long)]
        overwrite: bool,
        /// Language for the bundled `manage-skillscene` Meta-Skill (`zh-CN` or `en`)
        #[arg(long)]
        lang: Option<String>,
    },
    /// Switch the installed `manage-skillscene` Meta-Skill language (`zh-CN` or `en`)
    SetLang {
        /// Target language code (`zh-CN` or `en`)
        lang: String,
    },
    /// Inspect CLI bridge version alignment and manage-skillscene installation status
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
        /// Optional project-relative skills directory (e.g. `.my-agent/skills`)
        #[arg(long = "project-dir")]
        project_dir: Option<String>,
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
    /// Set active compilation target tools for global scenes.yaml or project .skillscene.yaml
    SetTargets {
        /// Target tool keys (space-separated or comma-separated; supports aliases like cursor, windsurf, claude_code)
        #[arg(required = true, value_delimiter = ',')]
        targets: Vec<String>,
        /// Configuration scope to update (`global` or `project`)
        #[arg(long, value_enum, default_value_t = SingleScopeArg::Global)]
        scope: SingleScopeArg,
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
pub enum ScopeArg {
    Global,
    Project,
    All,
}

impl From<ScopeArg> for CompileScope {
    fn from(value: ScopeArg) -> Self {
        match value {
            ScopeArg::Global => Self::Global,
            ScopeArg::Project => Self::Project,
            ScopeArg::All => Self::All,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum SingleScopeArg {
    Global,
    Project,
}

impl SingleScopeArg {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::Project => "project",
        }
    }
}

impl From<SingleScopeArg> for CompileScope {
    fn from(value: SingleScopeArg) -> Self {
        match value {
            SingleScopeArg::Global => Self::Global,
            SingleScopeArg::Project => Self::Project,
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
pub enum GitStrategyArg {
    #[value(name = "local-exclude")]
    LocalExclude,
    #[value(name = "repo-committed")]
    RepoCommitted,
}

impl From<GitStrategyArg> for GitStrategy {
    fn from(value: GitStrategyArg) -> Self {
        match value {
            GitStrategyArg::LocalExclude => Self::LocalExclude,
            GitStrategyArg::RepoCommitted => Self::RepoCommitted,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum AgentsMdModeArg {
    Off,
    #[value(name = "managed-block")]
    ManagedBlock,
}

impl From<AgentsMdModeArg> for AgentsMdMode {
    fn from(value: AgentsMdModeArg) -> Self {
        match value {
            AgentsMdModeArg::Off => Self::Off,
            AgentsMdModeArg::ManagedBlock => Self::ManagedBlock,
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
    let project_root = match &cli.project {
        Some(p) => p.clone(),
        None => std::env::current_dir()?,
    };
    Ok(CliContext {
        paths,
        user_home,
        project_root,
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
                | Commands::Project { .. }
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
            command: LibCommand::Update { .. } | LibCommand::CheckUpdates
        })
    );

    let out = match cli.command {
        None => {
            let info = serde_json::json!({
                "version": env!("CARGO_PKG_VERSION"),
                "home": ctx.paths.home(),
                "user_home": ctx.user_home,
                "project_root": ctx.project_root,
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
        Some(Commands::Project { command }) => commands::handle_project(&ctx, command)?,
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
