use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize};

use crate::error::{AppError, Result};
use crate::schema::frontmatter::{RiskLevel, SkillCapability, TierRestriction};

pub const SCHEMA_VERSION: u32 = 1;
pub const LOCK_VERSION: u32 = 1;
pub const MAX_SCENE_ID_LEN: usize = 58;
pub const MAX_SKILL_ID_LEN: usize = 64;
pub const DEFAULT_MAX_DESC_CHARS: usize = 1024;
pub const DEFAULT_CODEX_DESC_WARN_BYTES: usize = 256;
pub const DEFAULT_MAX_SCENE_BODY_KB: usize = 24;
pub const DEFAULT_MAX_STUB_ENTRIES_WARN: usize = 15;
pub const CLAUDE_COMBINED_DESC_LIMIT_CHARS: usize = 1536;
pub const MANAGED_BLOCK_MAX_BYTES: usize = 1536;

fn default_schema_version() -> u32 {
    SCHEMA_VERSION
}

fn default_true() -> bool {
    true
}

fn default_max_desc_chars() -> usize {
    DEFAULT_MAX_DESC_CHARS
}

fn default_codex_desc_warn_bytes() -> usize {
    DEFAULT_CODEX_DESC_WARN_BYTES
}

fn default_max_scene_body_kb() -> usize {
    DEFAULT_MAX_SCENE_BODY_KB
}

fn default_max_stub_entries_warn() -> usize {
    DEFAULT_MAX_STUB_ENTRIES_WARN
}

fn default_targets() -> Vec<ToolTarget> {
    ToolTarget::mvp0_defaults()
}

fn default_custom_category() -> ToolCategory {
    ToolCategory::Custom
}

/// High-level grouping for supported AI tools (`coding`, `assistant` / `lobster`, or `custom`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ToolCategory {
    /// Coding IDEs and CLI agents (Claude Code, Codex, Grok Build, OpenCode, etc.).
    #[default]
    Coding,
    /// Personal AI assistants (OpenClaw / Lobster ecosystem, Hermes Agent, WorkBuddy, etc.).
    #[serde(alias = "lobster")]
    Assistant,
    /// User-defined custom tools registered under `custom_tools` in `scenes.yaml`.
    Custom,
}

impl ToolCategory {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Coding => "coding",
            Self::Assistant => "assistant",
            Self::Custom => "custom",
        }
    }
}

impl fmt::Display for ToolCategory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ToolCategory {
    type Err = AppError;

    fn from_str(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "coding" => Ok(Self::Coding),
            "assistant" | "lobster" => Ok(Self::Assistant),
            "custom" => Ok(Self::Custom),
            other => Err(AppError::invalid_config(format!(
                "Unknown tool category '{}'. Valid values: coding, assistant, custom",
                other
            ))),
        }
    }
}

/// Validates a canonical kebab-case tool key (`^[a-z0-9]+(-[a-z0-9]+)*$`, 1..=64 chars).
pub fn validate_tool_key(key: &str) -> Result<()> {
    if key.is_empty() || key.len() > MAX_SKILL_ID_LEN {
        return Err(AppError::invalid_config(format!(
            "tool key '{}' must be 1..={} characters",
            key, MAX_SKILL_ID_LEN
        )));
    }
    let bytes = key.as_bytes();
    if bytes[0] == b'-' || bytes[bytes.len() - 1] == b'-' {
        return Err(AppError::invalid_config(format!(
            "tool key '{}' must match ^[a-z0-9]+(-[a-z0-9]+)*$",
            key
        )));
    }
    let mut prev_hyphen = false;
    for &b in bytes {
        if b.is_ascii_lowercase() || b.is_ascii_digit() {
            prev_hyphen = false;
        } else if b == b'-' {
            if prev_hyphen {
                return Err(AppError::invalid_config(format!(
                    "tool key '{}' must not contain consecutive hyphens",
                    key
                )));
            }
            prev_hyphen = true;
        } else {
            return Err(AppError::invalid_config(format!(
                "tool key '{}' contains invalid character '{}'; allowed: [a-z0-9-]",
                key, b as char
            )));
        }
    }
    Ok(())
}

/// Extensible, alias-normalized target agent tool key (built-in 57 tools or user-defined custom tool).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct ToolTarget(String);

impl ToolTarget {
    pub const CLAUDE_CODE: &'static str = "claude-code";
    pub const CODEX: &'static str = "codex";
    pub const ANTIGRAVITY: &'static str = "antigravity";
    pub const GROK_BUILD: &'static str = "grok-build";
    pub const GROK_CLI: &'static str = "grok-cli";
    pub const GEMINI_CLI: &'static str = "gemini-cli";
    pub const DEVIN_LOCAL: &'static str = "devin-local";
    pub const MIMO_CODE: &'static str = "mimo-code";

    pub fn claude_code() -> Self {
        Self(Self::CLAUDE_CODE.to_string())
    }

    pub fn codex() -> Self {
        Self(Self::CODEX.to_string())
    }

    pub fn antigravity() -> Self {
        Self(Self::ANTIGRAVITY.to_string())
    }

    pub fn grok_build() -> Self {
        Self(Self::GROK_BUILD.to_string())
    }

    pub fn grok_cli() -> Self {
        Self(Self::GROK_CLI.to_string())
    }

    pub fn gemini_cli() -> Self {
        Self(Self::GEMINI_CLI.to_string())
    }

    pub fn devin_local() -> Self {
        Self(Self::DEVIN_LOCAL.to_string())
    }

    pub fn mimo_code() -> Self {
        Self(Self::MIMO_CODE.to_string())
    }

    /// Constructs a `ToolTarget` from a known-canonical built-in key.
    pub fn from_canonical(canonical: &str) -> Self {
        debug_assert!(validate_tool_key(canonical).is_ok());
        Self(canonical.to_string())
    }

    /// Normalizes a raw tool key (trims, lowercases, maps `_` -> `-`, resolves known aliases)
    /// and validates kebab-case syntax.
    pub fn normalize_raw(raw: &str) -> Result<String> {
        let lowered = raw.trim().to_ascii_lowercase().replace('_', "-");
        if lowered.is_empty() {
            return Err(AppError::invalid_config("Target tool key must not be empty"));
        }
        let mapped = match lowered.as_str() {
            "claude" | "claude-code" => Self::CLAUDE_CODE,
            "codex" | "codex-cli" | "openai-codex" => Self::CODEX,
            "antigravity" | "agy" => Self::ANTIGRAVITY,
            "cursor" | "grok-build" => Self::GROK_BUILD,
            "grok" | "grok-cli" | "grok-build-cli" => Self::GROK_CLI,
            "gemini" | "gemini-cli" => Self::GEMINI_CLI,
            "windsurf" | "devin-local" => Self::DEVIN_LOCAL,
            "copilot" | "github-copilot" => "github-copilot",
            "roo" | "roo-code" => "roo-code",
            "kilo" | "kilo-code" => "kilo-code",
            "kimi" | "kimi-code" | "kimi-code-cli" => "kimi",
            "omp" | "omp-agent" => "omp-agent",
            "mimo" | "mimo-code" | "mimocode" => Self::MIMO_CODE,
            "minimax" | "minimax-code" => "minimax-code",
            "qwen" | "qwen-code" => "qwen-code",
            "deepseek" | "deepseek-harness" => "deepseek-harness",
            "gitlab" | "gitlab-duo" => "gitlab-duo",
            "mistral" | "mistral-vibe" => "mistral-vibe",
            "hermes" | "hermes-agent" => "hermes",
            "workbuddy-ai" | "workbuddy-overseas" => "workbuddy-overseas",
            other => {
                validate_tool_key(other)?;
                return Ok(other.to_string());
            }
        };
        Ok(mapped.to_string())
    }

    pub fn parse(raw: &str) -> Result<Self> {
        Ok(Self(Self::normalize_raw(raw)?))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_claude_code(&self) -> bool {
        self.0 == Self::CLAUDE_CODE
    }

    pub fn is_codex(&self) -> bool {
        self.0 == Self::CODEX
    }

    pub fn is_antigravity(&self) -> bool {
        self.0 == Self::ANTIGRAVITY
    }

    pub fn is_grok_build(&self) -> bool {
        self.0 == Self::GROK_BUILD
    }

    pub fn is_gemini_cli(&self) -> bool {
        self.0 == Self::GEMINI_CLI
    }

    pub fn is_mimo_code(&self) -> bool {
        self.0 == Self::MIMO_CODE
    }

    pub fn mvp0_defaults() -> Vec<Self> {
        vec![Self::claude_code(), Self::codex(), Self::antigravity()]
    }

    pub fn top5() -> Vec<Self> {
        vec![
            Self::claude_code(),
            Self::codex(),
            Self::antigravity(),
            Self::grok_build(),
            Self::gemini_cli(),
        ]
    }

    /// Returns the Top 5 default core tools (preserved for backwards compatibility).
    pub fn all() -> Vec<Self> {
        Self::top5()
    }
}

impl AsRef<str> for ToolTarget {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ToolTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ToolTarget {
    type Err = AppError;

    fn from_str(s: &str) -> Result<Self> {
        Self::parse(s)
    }
}

impl<'de> Deserialize<'de> for ToolTarget {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).map_err(serde::de::Error::custom)
    }
}

/// User-defined custom AI tool configured in `~/.skillscene/scenes.yaml` under `custom_tools`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CustomToolConfig {
    pub display_name: String,
    /// Global skills directory (absolute path, `~/...`, or home-relative such as `.my-agent/skills`).
    pub global_skills_dir: String,
    /// Optional project-relative skills directory (e.g. `.my-agent/skills`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_skills_dir: Option<String>,
    #[serde(default = "default_custom_category")]
    pub category: ToolCategory,
    #[serde(default = "default_true")]
    pub supports_symlink: bool,
}

/// Validates a custom tool definition (key format and safe global/project directory paths).
pub fn validate_custom_tool(key: &str, cfg: &CustomToolConfig) -> Result<()> {
    validate_tool_key(key)?;
    if cfg.display_name.trim().is_empty() {
        return Err(AppError::invalid_config(format!(
            "custom_tools.{key}.display_name must not be empty"
        )));
    }

    let global_dir = cfg.global_skills_dir.trim();
    if global_dir.is_empty() || global_dir.contains('\0') {
        return Err(AppError::invalid_config(format!(
            "custom_tools.{key}.global_skills_dir must be a non-empty valid path"
        )));
    }
    let global_check_str = global_dir
        .strip_prefix("~/")
        .or_else(|| global_dir.strip_prefix("~\\"))
        .unwrap_or(global_dir);
    if global_check_str.is_empty() || global_dir == "~" {
        return Err(AppError::invalid_config(format!(
            "custom_tools.{key}.global_skills_dir must point to a skills subdirectory, not '~'"
        )));
    }
    if Path::new(global_check_str)
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return Err(AppError::invalid_config(format!(
            "custom_tools.{key}.global_skills_dir '{}' must not contain '..' traversal segments",
            cfg.global_skills_dir
        )));
    }

    if let Some(ref proj_dir) = cfg.project_skills_dir {
        let trimmed = proj_dir.trim();
        if trimmed.is_empty() || trimmed.contains('\0') {
            return Err(AppError::invalid_config(format!(
                "custom_tools.{key}.project_skills_dir must not be empty when specified"
            )));
        }
        if trimmed.starts_with('~') {
            return Err(AppError::invalid_config(format!(
                "custom_tools.{key}.project_skills_dir '{}' must be a project-relative path (not '~')",
                proj_dir
            )));
        }
        let proj_path = Path::new(trimmed);
        if proj_path.is_absolute()
            || proj_path.components().any(|c| {
                matches!(
                    c,
                    Component::ParentDir | Component::RootDir | Component::Prefix(_)
                )
            })
        {
            return Err(AppError::invalid_config(format!(
                "custom_tools.{key}.project_skills_dir '{}' must be a safe relative path inside the project",
                proj_dir
            )));
        }
    }

    Ok(())
}

/// Tier 0 synchronization strategy (`auto` chooses symlink/copy per host matrix; Tier 1 is always materialized copy).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SyncMode {
    #[default]
    Auto,
    Symlink,
    Copy,
}

/// Scene trigger classification controlling budget heuristics and anchor participation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TriggerMode {
    #[default]
    Explicit,
    Implicit,
    AgentsMd,
}

/// Project Git boundary strategy.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GitStrategy {
    #[default]
    LocalExclude,
    RepoCommitted,
}

/// Project `AGENTS.md` managed block switch (single source of truth; fixed marker fence).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AgentsMdMode {
    #[default]
    Off,
    ManagedBlock,
}

/// Subdirectory placement mode controlling whether AI decides placement automatically
/// or SkillScene forcefully compiles chosen skills/scenes into a workspace subdirectory.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubdirMode {
    /// Let AI / workspace auto-detection decide placement (default).
    #[default]
    Auto,
    /// Force placement into the specified subdirectory (`<project>/<subdir>/<tool_skills_dir>/`).
    Force,
}

impl SubdirMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Force => "force",
        }
    }

    pub const fn is_default(&self) -> bool {
        matches!(self, Self::Auto)
    }
}

impl fmt::Display for SubdirMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for SubdirMode {
    type Err = AppError;

    fn from_str(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" => Ok(Self::Auto),
            "force" => Ok(Self::Force),
            other => Err(AppError::invalid_config(format!(
                "Unknown subdir_mode '{}'. Valid values: auto, force",
                other
            ))),
        }
    }
}

/// Validates and normalizes a workspace subdirectory path (safe relative POSIX path, no `..`, not `.`).
pub fn validate_subdir_path(raw: &str) -> Result<String> {
    let trimmed = raw.trim().replace('\\', "/");
    let stripped = trimmed.trim_start_matches("./").trim_matches('/');
    if stripped.is_empty() || stripped == "." {
        return Err(AppError::invalid_config(
            "Subdirectory path must point to a nested folder inside the project (e.g. 'web-ui' or 'packages/app')",
        ));
    }
    if stripped.starts_with('~') || stripped.contains('\0') {
        return Err(AppError::invalid_config(format!(
            "Subdirectory path '{}' must be a project-relative path",
            raw
        )));
    }
    let path = Path::new(stripped);
    if path.is_absolute() {
        return Err(AppError::invalid_config(format!(
            "Subdirectory path '{}' must be relative to the project root",
            raw
        )));
    }
    let mut parts = Vec::new();
    for comp in path.components() {
        match comp {
            Component::Normal(seg) => {
                let s = seg.to_string_lossy();
                if s.is_empty() {
                    continue;
                }
                parts.push(s.into_owned());
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(AppError::invalid_config(format!(
                    "Subdirectory path '{}' must not traverse outside the project root",
                    raw
                )));
            }
        }
    }
    if parts.is_empty() {
        return Err(AppError::invalid_config(format!(
            "Subdirectory path '{}' is empty",
            raw
        )));
    }
    Ok(parts.join("/"))
}

/// Rule binding a workspace subdirectory (`<project>/<path>/`) to specific skills and/or scenes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubdirPlacementRule {
    /// Project-relative subdirectory path (e.g. `web-ui`, `packages/frontend`).
    pub path: String,
    #[serde(default)]
    pub mode: SubdirMode,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scenes: Vec<String>,
}

/// Controls how a member skill inside a Tier 1 scene is compiled and mounted.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SceneMountMode {
    /// Pure-knowledge skills inline into `references/<id>/guide.md`;
    /// elevated/script skills follow `BudgetGuard::tier1_capability_policy` (default: Tier 0-Stub).
    #[default]
    Auto,
    /// Inline into `references/<id>/guide.md` (requires pure knowledge or `--allow-downgrade`).
    Inline,
    /// Mount silently as a native Tier 0-Stub alongside the Tier 1 scene pack.
    Stub,
}

impl SceneMountMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Inline => "inline",
            Self::Stub => "stub",
        }
    }
}

impl fmt::Display for SceneMountMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for SceneMountMode {
    type Err = AppError;

    fn from_str(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" => Ok(Self::Auto),
            "inline" => Ok(Self::Inline),
            "stub" => Ok(Self::Stub),
            other => Err(AppError::invalid_config(format!(
                "Unknown mount mode '{}'. Valid values: auto, inline, stub",
                other
            ))),
        }
    }
}

/// Compiler policy when an elevated/script skill appears inside a Tier 1 scene with `mount: auto`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tier1CapabilityPolicy {
    /// Automatically mount elevated/script members as silent native Tier 0-Stubs (default).
    #[default]
    Stub,
    /// Hard-reject elevated/script members in Tier 1 with `E_CAPABILITY_VIOLATION`.
    Block,
}

impl Tier1CapabilityPolicy {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Stub => "stub",
            Self::Block => "block",
        }
    }
}

impl fmt::Display for Tier1CapabilityPolicy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Tier1CapabilityPolicy {
    type Err = AppError;

    fn from_str(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "stub" => Ok(Self::Stub),
            "block" => Ok(Self::Block),
            other => Err(AppError::invalid_config(format!(
                "Unknown tier1_capability_policy '{}'. Valid values: stub, block",
                other
            ))),
        }
    }
}

/// Checks whether a skill or directory name collides with Claude Code reserved names.
pub fn is_claude_reserved_name(name: &str) -> bool {
    name == "synced" || name.starts_with("anthropic-skills")
}

/// Validates `<scene-id>`: non-empty, `<= 58` characters (so `scene-<id> <= 64`), and matches `^[a-z0-9]+(-[a-z0-9]+)*$`.
pub fn validate_scene_id(id: &str) -> Result<()> {
    if id.is_empty() {
        return Err(AppError::invalid_config("scene id must not be empty"));
    }
    if id.len() > MAX_SCENE_ID_LEN {
        return Err(AppError::invalid_config(format!(
            "scene id '{}' is {} characters, exceeding the {}-character limit (ensures 'scene-<id>' <= 64)",
            id,
            id.len(),
            MAX_SCENE_ID_LEN
        )));
    }
    let bytes = id.as_bytes();
    if bytes[0] == b'-' || bytes[bytes.len() - 1] == b'-' {
        return Err(AppError::invalid_config(format!(
            "scene id '{}' must match ^[a-z0-9]+(-[a-z0-9]+)*$",
            id
        )));
    }
    let mut prev_hyphen = false;
    for &b in bytes {
        let is_alnum = b.is_ascii_lowercase() || b.is_ascii_digit();
        if is_alnum {
            prev_hyphen = false;
        } else if b == b'-' {
            if prev_hyphen {
                return Err(AppError::invalid_config(format!(
                    "scene id '{}' must not contain consecutive hyphens (must match ^[a-z0-9]+(-[a-z0-9]+)*$)",
                    id
                )));
            }
            prev_hyphen = true;
        } else {
            return Err(AppError::invalid_config(format!(
                "scene id '{}' contains invalid character '{}'; must match ^[a-z0-9]+(-[a-z0-9]+)*$",
                id, b as char
            )));
        }
    }
    Ok(())
}

/// Validates a canonical central-store skill ID (no path separators or traversal).
pub fn validate_skill_id(id: &str) -> Result<()> {
    if id.is_empty() || id.len() > MAX_SKILL_ID_LEN {
        return Err(AppError::invalid_config(format!(
            "skill id '{}' must be 1..={} characters",
            id, MAX_SKILL_ID_LEN
        )));
    }
    if id.contains('/') || id.contains('\\') || id.contains("..") || id == "." {
        return Err(AppError::invalid_config(format!(
            "skill id '{}' must not contain path separators or traversal segments",
            id
        )));
    }
    let first = id.as_bytes()[0];
    if !(first.is_ascii_alphanumeric()) {
        return Err(AppError::invalid_config(format!(
            "skill id '{}' must start with an ASCII letter or digit",
            id
        )));
    }
    if !id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
    {
        return Err(AppError::invalid_config(format!(
            "skill id '{}' contains unsupported characters; allowed: [A-Za-z0-9._-]",
            id
        )));
    }
    Ok(())
}

/// Validates a project `direct.add` skill reference (either a canonical skill ID or a safe `./local-path`).
pub fn validate_project_skill_ref(reference: &str) -> Result<()> {
    if let Some(rel) = reference.strip_prefix("./") {
        if rel.is_empty() {
            return Err(AppError::invalid_config(
                "local skill path './' must point to a subdirectory",
            ));
        }
        let path = Path::new(rel);
        for comp in path.components() {
            match comp {
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                    return Err(AppError::invalid_config(format!(
                        "local skill path '{}' must not traverse outside the repository",
                        reference
                    )));
                }
                _ => {}
            }
        }
        Ok(())
    } else {
        validate_skill_id(reference)
    }
}

/// Validates an `extends` entry (`global:<scene-id>` only in MVP) and returns `<scene-id>`.
pub fn validate_extends_entry(entry: &str) -> Result<String> {
    if let Some(scene_id) = entry.strip_prefix("global:") {
        validate_scene_id(scene_id)?;
        Ok(scene_id.to_string())
    } else {
        Err(AppError::with_hint(
            crate::error::ErrorCode::E_INVALID_CONFIG,
            format!("Unsupported extends entry '{}'", entry),
            "MVP only supports 'global:<scene-id>'; remote git+https:// extends are deferred to V2.",
        ))
    }
}

/// Global `~/.skillscene/scenes.yaml` schema.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GlobalConfig {
    #[serde(default = "default_schema_version")]
    pub version: u32,
    #[serde(default)]
    pub defaults: GlobalDefaults,
    #[serde(default)]
    pub direct: Vec<DirectSkillEntry>,
    #[serde(default)]
    pub scenes: BTreeMap<String, SceneConfig>,
    #[serde(default)]
    pub tier2: Tier2Config,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub custom_tools: BTreeMap<String, CustomToolConfig>,
}

impl Default for GlobalConfig {
    fn default() -> Self {
        Self {
            version: SCHEMA_VERSION,
            defaults: GlobalDefaults::default(),
            direct: Vec::new(),
            scenes: BTreeMap::new(),
            tier2: Tier2Config::default(),
            custom_tools: BTreeMap::new(),
        }
    }
}

fn is_false(v: &bool) -> bool {
    !*v
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GlobalDefaults {
    #[serde(default = "default_targets")]
    pub targets: Vec<ToolTarget>,
    #[serde(default)]
    pub sync_mode: SyncMode,
    #[serde(default)]
    pub strict_sandbox: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub force_scene_subdir: bool,
    #[serde(default)]
    pub budget_guard: BudgetGuard,
}

impl Default for GlobalDefaults {
    fn default() -> Self {
        Self {
            targets: default_targets(),
            sync_mode: SyncMode::Auto,
            strict_sandbox: false,
            force_scene_subdir: false,
            budget_guard: BudgetGuard::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BudgetGuard {
    #[serde(default = "default_max_desc_chars")]
    pub max_desc_chars: usize,
    #[serde(default = "default_codex_desc_warn_bytes")]
    pub codex_desc_warn_bytes: usize,
    #[serde(default = "default_max_scene_body_kb")]
    pub max_scene_body_kb: usize,
    #[serde(default = "default_true")]
    pub enforce_tier1_capability_gate: bool,
    #[serde(default)]
    pub tier1_capability_policy: Tier1CapabilityPolicy,
    #[serde(default = "default_max_stub_entries_warn")]
    pub max_stub_entries_warn: usize,
}

impl Default for BudgetGuard {
    fn default() -> Self {
        Self {
            max_desc_chars: DEFAULT_MAX_DESC_CHARS,
            codex_desc_warn_bytes: DEFAULT_CODEX_DESC_WARN_BYTES,
            max_scene_body_kb: DEFAULT_MAX_SCENE_BODY_KB,
            enforce_tier1_capability_gate: true,
            tier1_capability_policy: Tier1CapabilityPolicy::Stub,
            max_stub_entries_warn: DEFAULT_MAX_STUB_ENTRIES_WARN,
        }
    }
}

impl BudgetGuard {
    /// Effective Tier 1 capability policy:
    /// - When `enforce_tier1_capability_gate == false`, returns `None` (legacy downgrade allowed).
    /// - When `enforce_tier1_capability_gate == true`, returns `Some(tier1_capability_policy)` (`Stub` or `Block`).
    pub const fn effective_tier1_policy(&self) -> Option<Tier1CapabilityPolicy> {
        if !self.enforce_tier1_capability_gate {
            None
        } else {
            Some(self.tier1_capability_policy)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DirectSkillEntry {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

fn is_true(v: &bool) -> bool {
    *v
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SceneConfig {
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub force_subdir: Option<bool>,
    pub trigger: SceneTrigger,
    #[serde(default)]
    pub skills: Vec<SceneSkillEntry>,
}

/// Scene trigger metadata (single-source `description`; `short_desc` is intentionally banned).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SceneTrigger {
    #[serde(default, skip_serializing)]
    pub mode: TriggerMode,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_for: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SceneSkillEntry {
    pub id: String,
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub force_subdir: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub use_when: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default)]
    pub mount: SceneMountMode,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tier2Config {
    #[serde(default = "default_true")]
    pub index_all_library: bool,
    #[serde(default)]
    pub exclude_from_search: Vec<String>,
}

impl Default for Tier2Config {
    fn default() -> Self {
        Self {
            index_all_library: true,
            exclude_from_search: Vec::new(),
        }
    }
}

impl GlobalConfig {
    pub fn load(path: &Path) -> Result<Self> {
        let raw = fs::read_to_string(path)?;
        let cfg: Self = serde_yaml::from_str(&raw)?;
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn load_or_default(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        Self::load(path)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        self.validate()?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let yaml = serde_yaml::to_string(self)?;
        fs::write(path, yaml)?;
        Ok(())
    }

    /// Validates schema invariants and budget hard limits; returns non-fatal advisory warnings.
    pub fn validate(&self) -> Result<Vec<String>> {
        let mut warnings = Vec::new();

        if self.version != SCHEMA_VERSION {
            return Err(AppError::invalid_config(format!(
                "Unsupported scenes.yaml version {}; expected {}",
                self.version, SCHEMA_VERSION
            )));
        }

        if self.defaults.targets.is_empty() {
            return Err(AppError::invalid_config(
                "defaults.targets must include at least one target tool",
            ));
        }

        if self.defaults.budget_guard.max_desc_chars == 0 {
            return Err(AppError::invalid_config(
                "defaults.budget_guard.max_desc_chars must be > 0",
            ));
        }
        if self.defaults.budget_guard.max_scene_body_kb == 0 {
            return Err(AppError::invalid_config(
                "defaults.budget_guard.max_scene_body_kb must be > 0",
            ));
        }

        let mut seen_direct = BTreeSet::new();
        for entry in &self.direct {
            validate_skill_id(&entry.id)?;
            if !seen_direct.insert(entry.id.as_str()) {
                return Err(AppError::invalid_config(format!(
                    "Duplicate direct skill id '{}' in scenes.yaml",
                    entry.id
                )));
            }
            if is_claude_reserved_name(&entry.id) {
                warnings.push(format!(
                    "Direct skill '{}' collides with a Claude Code reserved name ('synced' or 'anthropic-skills*')",
                    entry.id
                ));
            }
        }
        if self.direct.len() > 8 {
            warnings.push(format!(
                "Global Tier 0 direct list has {} skills (recommended <= 8 to preserve prompt budget)",
                self.direct.len()
            ));
        }

        for (scene_id, scene) in &self.scenes {
            validate_scene_id(scene_id)?;
            let desc = scene.trigger.description.trim();
            if desc.is_empty() {
                return Err(AppError::invalid_config(format!(
                    "Scene '{}' trigger.description must not be empty",
                    scene_id
                )));
            }
            let desc_chars = desc.chars().count();
            if desc_chars > self.defaults.budget_guard.max_desc_chars {
                return Err(AppError::budget_exceeded(
                    format!(
                        "Scene '{}' description is {} chars, exceeding max_desc_chars ({})",
                        scene_id, desc_chars, self.defaults.budget_guard.max_desc_chars
                    ),
                    "Shorten trigger.description so core routing keywords stay concise.",
                ));
            }
            if desc.len() > self.defaults.budget_guard.codex_desc_warn_bytes {
                warnings.push(format!(
                    "Scene '{}' description is {} bytes (> {}B Codex guideline); ensure core routing keywords appear in the first 220 bytes",
                    scene_id,
                    desc.len(),
                    self.defaults.budget_guard.codex_desc_warn_bytes
                ));
            }

            let mut seen_scene_skills = BTreeSet::new();
            for skill in &scene.skills {
                validate_skill_id(&skill.id)?;
                if !seen_scene_skills.insert(skill.id.as_str()) {
                    return Err(AppError::invalid_config(format!(
                        "Duplicate skill '{}' inside scene '{}'",
                        skill.id, scene_id
                    )));
                }
            }

            match scene.trigger.mode {
                TriggerMode::Implicit if scene.skills.len() > 8 => {
                    warnings.push(format!(
                        "Implicit scene '{}' has {} skills (recommended <= 8)",
                        scene_id,
                        scene.skills.len()
                    ));
                }
                TriggerMode::Explicit | TriggerMode::AgentsMd if scene.skills.len() > 20 => {
                    warnings.push(format!(
                        "Scene '{}' has {} skills (recommended <= 20)",
                        scene_id,
                        scene.skills.len()
                    ));
                }
                _ => {}
            }
        }

        for excluded in &self.tier2.exclude_from_search {
            validate_skill_id(excluded)?;
        }

        for (custom_key, custom_cfg) in &self.custom_tools {
            validate_custom_tool(custom_key, custom_cfg)?;
        }

        Ok(warnings)
    }
}

/// Project `.skillscene.yaml` schema.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectConfig {
    #[serde(default = "default_schema_version")]
    pub version: u32,
    pub project: String,
    #[serde(default)]
    pub extends: Vec<String>,
    #[serde(default)]
    pub git_strategy: GitStrategy,
    #[serde(default = "default_targets")]
    pub targets: Vec<ToolTarget>,
    #[serde(default)]
    pub agents_md: AgentsMdMode,
    #[serde(default)]
    pub direct: ProjectDirectPatch,
    #[serde(default)]
    pub scenes: BTreeMap<String, ProjectScenePatch>,
    #[serde(default, skip_serializing_if = "SubdirMode::is_default")]
    pub subdir_mode: SubdirMode,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subdirectories: Vec<SubdirPlacementRule>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectDirectPatch {
    #[serde(default)]
    pub add: Vec<ProjectDirectEntry>,
    #[serde(default)]
    pub exclude: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectDirectEntry {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectScenePatch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger: Option<SceneTrigger>,
    #[serde(default)]
    pub add: Vec<SceneSkillEntry>,
    #[serde(default)]
    pub remove: Vec<String>,
}

/// Optional personal `.skillscene.local.yaml` override (excluded from Git, merged onto `.skillscene.yaml`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectLocalConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extends: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_strategy: Option<GitStrategy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub targets: Option<Vec<ToolTarget>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agents_md: Option<AgentsMdMode>,
    #[serde(default)]
    pub direct: ProjectDirectPatch,
    #[serde(default)]
    pub scenes: BTreeMap<String, ProjectScenePatch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subdir_mode: Option<SubdirMode>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subdirectories: Vec<SubdirPlacementRule>,
}

/// Result of loading `.skillscene.yaml` optionally merged with `.skillscene.local.yaml`.
#[derive(Debug, Clone)]
pub struct LoadedProjectConfig {
    pub config: ProjectConfig,
    pub has_local_override: bool,
    pub base_path: PathBuf,
    pub local_path: PathBuf,
    pub warnings: Vec<String>,
}

impl ProjectConfig {
    pub fn load(path: &Path) -> Result<Self> {
        let raw = fs::read_to_string(path)?;
        let cfg: Self = serde_yaml::from_str(&raw)?;
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn load_with_local(project_root: &Path) -> Result<LoadedProjectConfig> {
        let base_path = project_root.join(".skillscene.yaml");
        let local_path = project_root.join(".skillscene.local.yaml");
        if !base_path.exists() {
            return Err(AppError::not_found(format!(
                "Project config not found: {}",
                base_path.display()
            )));
        }
        let base = Self::load(&base_path)?;
        if local_path.exists() {
            let local_raw = fs::read_to_string(&local_path)?;
            let local: ProjectLocalConfig = serde_yaml::from_str(&local_raw)?;
            let merged = base.merge_local(&local)?;
            let warnings = merged.validate()?;
            Ok(LoadedProjectConfig {
                config: merged,
                has_local_override: true,
                base_path,
                local_path,
                warnings,
            })
        } else {
            let warnings = base.validate()?;
            Ok(LoadedProjectConfig {
                config: base,
                has_local_override: false,
                base_path,
                local_path,
                warnings,
            })
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        self.validate()?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let yaml = serde_yaml::to_string(self)?;
        fs::write(path, yaml)?;
        Ok(())
    }

    /// Deterministically merges `.skillscene.local.yaml` personal overrides onto this project config.
    pub fn merge_local(&self, local: &ProjectLocalConfig) -> Result<Self> {
        if let Some(v) = local.version {
            if v != SCHEMA_VERSION {
                return Err(AppError::invalid_config(format!(
                    "Unsupported .skillscene.local.yaml version {}; expected {}",
                    v, SCHEMA_VERSION
                )));
            }
        }

        let mut merged = self.clone();

        if let Some(ref targets) = local.targets {
            merged.targets = targets.clone();
        }
        if let Some(strategy) = local.git_strategy {
            merged.git_strategy = strategy;
        }
        if let Some(agents_md) = local.agents_md {
            merged.agents_md = agents_md;
        }
        if let Some(ref extra_extends) = local.extends {
            for ext in extra_extends {
                if !merged.extends.contains(ext) {
                    merged.extends.push(ext.clone());
                }
            }
        }

        // Merge direct.exclude & direct.add cleanly
        let mut excluded: BTreeSet<String> = merged.direct.exclude.iter().cloned().collect();
        for ex in &local.direct.exclude {
            excluded.insert(ex.clone());
            merged.direct.add.retain(|item| item.id != *ex);
        }
        for add_item in &local.direct.add {
            excluded.remove(&add_item.id);
            if let Some(existing) = merged.direct.add.iter_mut().find(|x| x.id == add_item.id) {
                *existing = add_item.clone();
            } else {
                merged.direct.add.push(add_item.clone());
            }
        }
        merged.direct.exclude = excluded.into_iter().collect();

        // Merge scene patches
        for (scene_id, local_patch) in &local.scenes {
            let entry = merged.scenes.entry(scene_id.clone()).or_default();
            if let Some(ref trigger) = local_patch.trigger {
                entry.trigger = Some(trigger.clone());
            }

            let mut removes: BTreeSet<String> = entry.remove.iter().cloned().collect();
            for rem in &local_patch.remove {
                removes.insert(rem.clone());
                entry.add.retain(|s| s.id != *rem);
            }
            for add_skill in &local_patch.add {
                removes.remove(&add_skill.id);
                if let Some(existing) = entry.add.iter_mut().find(|s| s.id == add_skill.id) {
                    *existing = add_skill.clone();
                } else {
                    entry.add.push(add_skill.clone());
                }
            }
            entry.remove = removes.into_iter().collect();
        }

        if let Some(sm) = local.subdir_mode {
            merged.subdir_mode = sm;
        }
        for rule in &local.subdirectories {
            if let Some(existing) = merged.subdirectories.iter_mut().find(|r| r.path == rule.path) {
                *existing = rule.clone();
            } else {
                merged.subdirectories.push(rule.clone());
            }
        }

        merged.validate()?;
        Ok(merged)
    }

    /// Validates project config schema invariants and returns advisory warnings.
    pub fn validate(&self) -> Result<Vec<String>> {
        let mut warnings = Vec::new();

        if self.version != SCHEMA_VERSION {
            return Err(AppError::invalid_config(format!(
                "Unsupported .skillscene.yaml version {}; expected {}",
                self.version, SCHEMA_VERSION
            )));
        }

        if self.project.trim().is_empty() {
            return Err(AppError::invalid_config(
                "project name in .skillscene.yaml must not be empty",
            ));
        }

        if self.targets.is_empty() {
            return Err(AppError::invalid_config(
                "targets in .skillscene.yaml must include at least one target tool",
            ));
        }

        for ext in &self.extends {
            validate_extends_entry(ext)?;
        }

        let mut seen_direct = BTreeSet::new();
        for entry in &self.direct.add {
            validate_project_skill_ref(&entry.id)?;
            if !seen_direct.insert(entry.id.as_str()) {
                return Err(AppError::invalid_config(format!(
                    "Duplicate skill '{}' in project direct.add",
                    entry.id
                )));
            }
            if !entry.id.starts_with("./") && is_claude_reserved_name(&entry.id) {
                warnings.push(format!(
                    "Project direct skill '{}' collides with a Claude Code reserved name",
                    entry.id
                ));
            }
        }
        for ex in &self.direct.exclude {
            validate_skill_id(ex)?;
        }

        for (scene_id, patch) in &self.scenes {
            validate_scene_id(scene_id)?;
            if let Some(ref trigger) = patch.trigger {
                let desc = trigger.description.trim();
                if desc.is_empty() {
                    return Err(AppError::invalid_config(format!(
                        "Project scene '{}' trigger.description must not be empty",
                        scene_id
                    )));
                }
                if desc.chars().count() > DEFAULT_MAX_DESC_CHARS {
                    return Err(AppError::budget_exceeded(
                        format!(
                            "Project scene '{}' description exceeds {} chars",
                            scene_id, DEFAULT_MAX_DESC_CHARS
                        ),
                        "Shorten trigger.description to <= 1024 characters.",
                    ));
                }
                if desc.len() > DEFAULT_CODEX_DESC_WARN_BYTES {
                    warnings.push(format!(
                        "Project scene '{}' description is {} bytes (> 256B Codex guideline)",
                        scene_id,
                        desc.len()
                    ));
                }
            }
            let mut seen_add = BTreeSet::new();
            for skill in &patch.add {
                validate_skill_id(&skill.id)?;
                if !seen_add.insert(skill.id.as_str()) {
                    return Err(AppError::invalid_config(format!(
                        "Duplicate skill '{}' in project scene '{}' add list",
                        skill.id, scene_id
                    )));
                }
            }
            for rem in &patch.remove {
                validate_skill_id(rem)?;
            }
        }

        let mut seen_subdirs = BTreeSet::new();
        for rule in &self.subdirectories {
            let norm = validate_subdir_path(&rule.path)?;
            if !seen_subdirs.insert(norm.clone()) {
                return Err(AppError::invalid_config(format!(
                    "Duplicate subdirectory placement rule for '{}'",
                    norm
                )));
            }
            for skill_id in &rule.skills {
                validate_project_skill_ref(skill_id)?;
            }
            for scene_id in &rule.scenes {
                validate_scene_id(scene_id)?;
            }
        }

        Ok(warnings)
    }
}

/// Deterministic project lockfile (`skillscene.lock`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Lockfile {
    pub lock_version: u32,
    pub compiler_version: String,
    #[serde(default)]
    pub skills: BTreeMap<String, LockedSkill>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LockedSkill {
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_commit: Option<String>,
    pub content_sha256: String,
    #[serde(default)]
    pub capabilities: Vec<SkillCapability>,
    pub risk_level: RiskLevel,
    pub tier_restriction: TierRestriction,
}

impl Lockfile {
    pub fn new(compiler_version: impl Into<String>) -> Self {
        Self {
            lock_version: LOCK_VERSION,
            compiler_version: compiler_version.into(),
            skills: BTreeMap::new(),
        }
    }

    pub fn load(path: &Path) -> Result<Self> {
        let raw = fs::read_to_string(path)?;
        let lock: Self = serde_json::from_str(&raw)?;
        lock.validate()?;
        Ok(lock)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        self.validate()?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(self)?;
        fs::write(path, format!("{json}\n"))?;
        Ok(())
    }

    pub fn validate(&self) -> Result<()> {
        if self.lock_version != LOCK_VERSION {
            return Err(AppError::invalid_config(format!(
                "Unsupported skillscene.lock version {}; expected {}",
                self.lock_version, LOCK_VERSION
            )));
        }
        if self.compiler_version.trim().is_empty() {
            return Err(AppError::invalid_config(
                "skillscene.lock compiler_version must not be empty",
            ));
        }
        for (skill_id, skill) in &self.skills {
            validate_skill_id(skill_id)?;
            if !skill.content_sha256.starts_with("sha256:") || skill.content_sha256.len() < 15 {
                return Err(AppError::invalid_config(format!(
                    "Invalid content_sha256 '{}' for locked skill '{}'",
                    skill.content_sha256, skill_id
                )));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorCode;
    use tempfile::TempDir;

    #[test]
    fn validates_scene_id_boundaries_and_pattern() {
        assert!(validate_scene_id("frontend-craft").is_ok());
        assert!(validate_scene_id("a").is_ok());
        assert!(validate_scene_id(&"a".repeat(58)).is_ok());

        assert!(validate_scene_id("").is_err());
        assert!(validate_scene_id(&"a".repeat(59)).is_err());
        assert!(validate_scene_id("Frontend-Craft").is_err());
        assert!(validate_scene_id("-leading").is_err());
        assert!(validate_scene_id("trailing-").is_err());
        assert!(validate_scene_id("double--hyphen").is_err());
        assert!(validate_scene_id("under_score").is_err());
    }

    #[test]
    fn parses_blueprint_global_config_and_rejects_short_desc() {
        let yaml = r#"
version: 1
defaults:
  targets: [claude-code, codex, antigravity]
  sync_mode: auto
  strict_sandbox: false
  budget_guard:
    max_desc_chars: 1024
    codex_desc_warn_bytes: 256
    max_scene_body_kb: 24
    enforce_tier1_capability_gate: true
direct:
  - id: git-workflow
    reason: cross-scene-base
  - id: manage-skillscene
    reason: control-plane
scenes:
  frontend-craft:
    trigger:
      mode: explicit
      description: >-
        Frontend UI, CSS, a11y & component craft rules.
      not_for: "Backend APIs"
    skills:
      - id: react-best-practices
        role: core-standard
        use_when: "Writing React components"
        note: "Follow WCAG 2.1 AA"
tier2:
  index_all_library: true
  exclude_from_search: [deprecated-jquery-tips]
"#;
        let cfg: GlobalConfig = serde_yaml::from_str(yaml).unwrap();
        let warnings = cfg.validate().unwrap();
        assert!(warnings.is_empty());
        assert!(!cfg.defaults.strict_sandbox);

        // Deprecated short_desc must be rejected
        let bad_yaml = yaml.replace(
            "not_for: \"Backend APIs\"",
            "short_desc: \"legacy\"\n      not_for: \"Backend APIs\"",
        );
        assert!(serde_yaml::from_str::<GlobalConfig>(&bad_yaml).is_err());
    }

    #[test]
    fn enforces_description_budget_guard() {
        let mut cfg = GlobalConfig::default();
        cfg.scenes.insert(
            "too-long".to_string(),
            SceneConfig {
                enabled: true,
                force_subdir: None,
                trigger: SceneTrigger {
                    mode: TriggerMode::Explicit,
                    description: "x".repeat(1025),
                    not_for: None,
                },
                skills: vec![],
            },
        );
        let err = cfg.validate().unwrap_err();
        assert_eq!(err.code(), ErrorCode::E_BUDGET_EXCEEDED);
    }

    #[test]
    fn merges_project_config_with_local_override() {
        let tmp = TempDir::new().unwrap();
        let project_yaml = r#"
version: 1
project: checkout-web
extends:
  - global:frontend-craft
git_strategy: local-exclude
targets: [claude-code, codex, antigravity]
agents_md: off
direct:
  add:
    - id: playwright-e2e
    - id: ./local-skills/checkout-domain
  exclude: []
scenes:
  frontend-craft:
    add:
      - id: tailwind-v4-patterns
        use_when: "Styling with Tailwind v4"
    remove: [design-taste-frontend]
"#;
        let local_yaml = r#"
version: 1
targets: [claude-code, gemini-cli]
agents_md: managed-block
direct:
  add:
    - id: personal-debugger
  exclude: [playwright-e2e]
scenes:
  frontend-craft:
    add:
      - id: css-grid-tips
    remove: [tailwind-v4-patterns]
"#;
        fs::write(tmp.path().join(".skillscene.yaml"), project_yaml).unwrap();
        fs::write(tmp.path().join(".skillscene.local.yaml"), local_yaml).unwrap();

        let loaded = ProjectConfig::load_with_local(tmp.path()).unwrap();
        assert!(loaded.has_local_override);
        assert_eq!(
            loaded.config.targets,
            vec![ToolTarget::claude_code(), ToolTarget::gemini_cli()]
        );
        assert_eq!(loaded.config.agents_md, AgentsMdMode::ManagedBlock);
        assert_eq!(loaded.config.direct.exclude, vec!["playwright-e2e"]);
        assert_eq!(
            loaded
                .config
                .direct
                .add
                .iter()
                .map(|e| e.id.as_str())
                .collect::<Vec<_>>(),
            vec!["./local-skills/checkout-domain", "personal-debugger"]
        );

        let patch = loaded.config.scenes.get("frontend-craft").unwrap();
        assert_eq!(
            patch.add.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
            vec!["css-grid-tips"]
        );
        assert!(patch.remove.contains(&"tailwind-v4-patterns".to_string()));
        assert!(patch.remove.contains(&"design-taste-frontend".to_string()));
    }

    #[test]
    fn rejects_remote_extends_in_mvp() {
        let err = validate_extends_entry("git+https://github.com/acme/skills#presets/web@v1")
            .unwrap_err();
        assert_eq!(err.code(), ErrorCode::E_INVALID_CONFIG);
    }

    #[test]
    fn lockfile_round_trip() {
        let tmp = TempDir::new().unwrap();
        let lock_path = tmp.path().join("skillscene.lock");
        let mut lock = Lockfile::new("0.1.0");
        lock.skills.insert(
            "playwright-e2e".to_string(),
            LockedSkill {
                source: "github:acme/skills/playwright-e2e".to_string(),
                resolved_commit: Some("a94f2c18e7b3".to_string()),
                content_sha256: format!("sha256:{}", "a".repeat(64)),
                capabilities: vec![SkillCapability::HasScripts, SkillCapability::AllowedTools],
                risk_level: RiskLevel::ScriptsReviewed,
                tier_restriction: TierRestriction::Tier0Only,
            },
        );
        lock.save(&lock_path).unwrap();
        let loaded = Lockfile::load(&lock_path).unwrap();
        assert_eq!(loaded, lock);
    }

    #[test]
    fn parses_global_and_project_yaml_configs() {
        let global_yaml = r#"
version: 1
defaults:
  targets: [claude-code, codex, antigravity]
  force_scene_subdir: true
scenes:
  frontend-craft:
    force_subdir: false
    trigger:
      description: "Frontend React and CSS guidelines."
    skills:
      - id: react-best-practices
        mount: auto
"#;
        let cfg: GlobalConfig = serde_yaml::from_str(global_yaml).unwrap();
        assert_eq!(cfg.version, 1);
        assert!(cfg.defaults.force_scene_subdir);
        assert_eq!(cfg.scenes["frontend-craft"].force_subdir, Some(false));
        assert_eq!(
            cfg.defaults.budget_guard.tier1_capability_policy,
            Tier1CapabilityPolicy::Stub
        );
        assert_eq!(
            cfg.defaults.budget_guard.max_stub_entries_warn,
            DEFAULT_MAX_STUB_ENTRIES_WARN
        );
        assert_eq!(
            cfg.scenes["frontend-craft"].skills[0].mount,
            SceneMountMode::Auto
        );

        let project_yaml = r#"
version: 1
project: demo-web
git_strategy: local-exclude
agents_md: off
targets: [claude-code, codex]
"#;
        let pcfg: ProjectConfig = serde_yaml::from_str(project_yaml).unwrap();
        assert_eq!(pcfg.version, 1);
        assert_eq!(pcfg.git_strategy, GitStrategy::LocalExclude);
        assert_eq!(pcfg.agents_md, AgentsMdMode::Off);
    }

    #[test]
    fn parses_scene_mount_modes_and_tier1_capability_policy() {
        let yaml = r#"
version: 1
defaults:
  targets: [claude-code, codex]
  budget_guard:
    enforce_tier1_capability_gate: true
    tier1_capability_policy: block
    max_stub_entries_warn: 10
scenes:
  qa:
    trigger:
      mode: explicit
      description: "QA workflows and testing guidelines."
    skills:
      - id: playwright-e2e
        mount: stub
      - id: react-testing
        mount: inline
      - id: unit-patterns
"#;
        let cfg: GlobalConfig = serde_yaml::from_str(yaml).unwrap();
        cfg.validate().unwrap();
        assert_eq!(
            cfg.defaults.budget_guard.tier1_capability_policy,
            Tier1CapabilityPolicy::Block
        );
        assert_eq!(
            cfg.defaults.budget_guard.effective_tier1_policy(),
            Some(Tier1CapabilityPolicy::Block)
        );
        assert_eq!(cfg.defaults.budget_guard.max_stub_entries_warn, 10);

        let skills = &cfg.scenes["qa"].skills;
        assert_eq!(skills[0].mount, SceneMountMode::Stub);
        assert_eq!(skills[1].mount, SceneMountMode::Inline);
        assert_eq!(skills[2].mount, SceneMountMode::Auto);

        // Legacy enforce_tier1_capability_gate: false disables policy gate
        let mut legacy = BudgetGuard::default();
        assert_eq!(
            legacy.effective_tier1_policy(),
            Some(Tier1CapabilityPolicy::Stub)
        );
        legacy.enforce_tier1_capability_gate = false;
        assert_eq!(legacy.effective_tier1_policy(), None);

        assert_eq!("auto".parse::<SceneMountMode>().unwrap(), SceneMountMode::Auto);
        assert_eq!(
            "inline".parse::<SceneMountMode>().unwrap(),
            SceneMountMode::Inline
        );
        assert_eq!("stub".parse::<SceneMountMode>().unwrap(), SceneMountMode::Stub);
        assert!("invalid".parse::<SceneMountMode>().is_err());

        assert_eq!(
            "stub".parse::<Tier1CapabilityPolicy>().unwrap(),
            Tier1CapabilityPolicy::Stub
        );
        assert_eq!(
            "block".parse::<Tier1CapabilityPolicy>().unwrap(),
            Tier1CapabilityPolicy::Block
        );
        assert!("invalid".parse::<Tier1CapabilityPolicy>().is_err());
    }

    #[test]
    fn tool_target_normalizes_aliases_underscores_and_validates_custom_tools() {
        assert_eq!(
            "claude_code".parse::<ToolTarget>().unwrap(),
            ToolTarget::claude_code()
        );
        assert_eq!(
            "cursor".parse::<ToolTarget>().unwrap(),
            ToolTarget::grok_build()
        );
        assert_eq!(
            "windsurf".parse::<ToolTarget>().unwrap(),
            ToolTarget::devin_local()
        );
        assert_eq!(
            "gemini_cli".parse::<ToolTarget>().unwrap(),
            ToolTarget::gemini_cli()
        );
        assert_eq!(
            "github_copilot".parse::<ToolTarget>().unwrap().as_str(),
            "github-copilot"
        );
        assert_eq!(
            "grok".parse::<ToolTarget>().unwrap(),
            ToolTarget::grok_cli()
        );
        assert_eq!(
            "mimo_code".parse::<ToolTarget>().unwrap(),
            ToolTarget::mimo_code()
        );
        assert_eq!(
            "my_custom_bot".parse::<ToolTarget>().unwrap().as_str(),
            "my-custom-bot"
        );
        assert!("../evil".parse::<ToolTarget>().is_err());
        assert!("".parse::<ToolTarget>().is_err());

        // YAML with aliases + custom_tools round-trips cleanly
        let yaml = r#"
version: 1
defaults:
  targets: [claude_code, cursor, windsurf, my-agent]
custom_tools:
  my-agent:
    display_name: "My Agent"
    global_skills_dir: ".my-agent/skills"
    project_skills_dir: ".my-agent/skills"
    category: custom
    supports_symlink: false
"#;
        let cfg: GlobalConfig = serde_yaml::from_str(yaml).unwrap();
        cfg.validate().unwrap();
        assert_eq!(
            cfg.defaults.targets,
            vec![
                ToolTarget::claude_code(),
                ToolTarget::grok_build(),
                ToolTarget::devin_local(),
                ToolTarget::parse("my-agent").unwrap(),
            ]
        );
        assert_eq!(cfg.custom_tools.len(), 1);
        assert!(!cfg.custom_tools["my-agent"].supports_symlink);

        // Traversal in global_skills_dir or absolute project_skills_dir MUST be rejected
        let bad_global = CustomToolConfig {
            display_name: "Bad".into(),
            global_skills_dir: "../escape".into(),
            project_skills_dir: None,
            category: ToolCategory::Custom,
            supports_symlink: true,
        };
        assert!(validate_custom_tool("bad-tool", &bad_global).is_err());

        let bad_proj = CustomToolConfig {
            display_name: "Bad".into(),
            global_skills_dir: ".ok/skills".into(),
            project_skills_dir: Some("/abs/skills".into()),
            category: ToolCategory::Custom,
            supports_symlink: true,
        };
        assert!(validate_custom_tool("bad-tool", &bad_proj).is_err());
    }
}
