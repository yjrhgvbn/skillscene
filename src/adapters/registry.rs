use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::adapters::{
    is_shared_agents_dir_path, shared_agents_skills_dir, ResolvedTargetDir, TakeoverAdditionalDir,
};
use crate::error::{AppError, Result};
use crate::schema::{
    CustomToolConfig, ToolCategory, ToolTarget, CLAUDE_COMBINED_DESC_LIMIT_CHARS,
    DEFAULT_CODEX_DESC_WARN_BYTES, DEFAULT_MAX_DESC_CHARS, DEFAULT_MAX_SCENE_BODY_KB,
};
use crate::store::ToolRoot;

/// Static definition of a built-in AI tool adapter (aligned with `skills-manager` 56 tools + `mimo-code`).
#[derive(Debug, Clone, Copy)]
struct BuiltinToolDef {
    key: &'static str,
    display_name: &'static str,
    category: ToolCategory,
    global_rel_dir: &'static str,
    project_native_rel_dir: &'static str,
    detect_rel_dirs: &'static [&'static str],
    additional_global_scan_dirs: &'static [&'static str],
    supports_shared_agents_dir: bool,
    supports_symlink: bool,
    supports_claude_skill_dir_var: bool,
    recursive_scan_without_pruning: bool,
    recursive_scan: bool,
    max_desc_chars: usize,
    claude_combined_desc_chars: Option<usize>,
    codex_desc_warn_bytes: Option<usize>,
    max_scene_body_bytes: Option<usize>,
}

const fn coding_tool(
    key: &'static str,
    display_name: &'static str,
    global_rel_dir: &'static str,
    project_native_rel_dir: &'static str,
    detect_rel_dirs: &'static [&'static str],
    additional_global_scan_dirs: &'static [&'static str],
    supports_shared_agents_dir: bool,
) -> BuiltinToolDef {
    BuiltinToolDef {
        key,
        display_name,
        category: ToolCategory::Coding,
        global_rel_dir,
        project_native_rel_dir,
        detect_rel_dirs,
        additional_global_scan_dirs,
        supports_shared_agents_dir,
        supports_symlink: true,
        supports_claude_skill_dir_var: false,
        recursive_scan_without_pruning: false,
        recursive_scan: false,
        max_desc_chars: DEFAULT_MAX_DESC_CHARS,
        claude_combined_desc_chars: None,
        codex_desc_warn_bytes: None,
        max_scene_body_bytes: None,
    }
}

const fn assistant_tool(
    key: &'static str,
    display_name: &'static str,
    global_rel_dir: &'static str,
    detect_rel_dirs: &'static [&'static str],
    recursive_scan: bool,
) -> BuiltinToolDef {
    BuiltinToolDef {
        key,
        display_name,
        category: ToolCategory::Assistant,
        global_rel_dir,
        project_native_rel_dir: global_rel_dir,
        detect_rel_dirs,
        additional_global_scan_dirs: &[],
        supports_shared_agents_dir: false,
        supports_symlink: true,
        supports_claude_skill_dir_var: false,
        recursive_scan_without_pruning: false,
        recursive_scan,
        max_desc_chars: DEFAULT_MAX_DESC_CHARS,
        claude_combined_desc_chars: None,
        codex_desc_warn_bytes: None,
        max_scene_body_bytes: None,
    }
}

/// Complete built-in registry: 56 upstream tools (49 Coding + 7 Lobster/Assistant) + MiMo Code (57 total).
const BUILTIN_TOOL_DEFS: [BuiltinToolDef; 57] = [
    // ---- Top 5 Core Coding Tools (strictly preserving SkillScene hard rules) ----
    BuiltinToolDef {
        key: "claude-code",
        display_name: "Claude Code",
        category: ToolCategory::Coding,
        global_rel_dir: ".claude/skills",
        project_native_rel_dir: ".claude/skills",
        detect_rel_dirs: &[".claude"],
        additional_global_scan_dirs: &[],
        supports_shared_agents_dir: false,
        supports_symlink: true,
        supports_claude_skill_dir_var: true,
        recursive_scan_without_pruning: false,
        recursive_scan: false,
        max_desc_chars: DEFAULT_MAX_DESC_CHARS,
        claude_combined_desc_chars: Some(CLAUDE_COMBINED_DESC_LIMIT_CHARS),
        codex_desc_warn_bytes: None,
        max_scene_body_bytes: None,
    },
    BuiltinToolDef {
        key: "codex",
        display_name: "Codex CLI",
        category: ToolCategory::Coding,
        global_rel_dir: ".codex/skills",
        project_native_rel_dir: ".agents/skills",
        detect_rel_dirs: &[".codex"],
        additional_global_scan_dirs: &[".agents/skills"],
        supports_shared_agents_dir: true,
        supports_symlink: true,
        supports_claude_skill_dir_var: false,
        recursive_scan_without_pruning: true,
        recursive_scan: false,
        max_desc_chars: DEFAULT_MAX_DESC_CHARS,
        claude_combined_desc_chars: None,
        codex_desc_warn_bytes: Some(DEFAULT_CODEX_DESC_WARN_BYTES),
        max_scene_body_bytes: None,
    },
    BuiltinToolDef {
        key: "antigravity",
        display_name: "Antigravity",
        category: ToolCategory::Coding,
        global_rel_dir: ".gemini/config/skills",
        project_native_rel_dir: ".agents/skills",
        detect_rel_dirs: &[".gemini/antigravity", ".gemini/antigravity-cli"],
        additional_global_scan_dirs: &[".agents/skills"],
        supports_shared_agents_dir: true,
        supports_symlink: true, // Special rule in decide_sync_mode: Project & Windows Copy; Global Auto Copy
        supports_claude_skill_dir_var: false,
        recursive_scan_without_pruning: false,
        recursive_scan: false,
        max_desc_chars: DEFAULT_MAX_DESC_CHARS,
        claude_combined_desc_chars: None,
        codex_desc_warn_bytes: None,
        max_scene_body_bytes: Some(DEFAULT_MAX_SCENE_BODY_KB * 1000),
    },
    BuiltinToolDef {
        key: "grok-build",
        display_name: "Grok Build (Cursor)",
        category: ToolCategory::Coding,
        global_rel_dir: ".cursor/skills",
        project_native_rel_dir: ".cursor/skills",
        detect_rel_dirs: &[".cursor"],
        additional_global_scan_dirs: &[".agents/skills", ".grok/skills"],
        supports_shared_agents_dir: true,
        supports_symlink: true,
        supports_claude_skill_dir_var: false,
        recursive_scan_without_pruning: false,
        recursive_scan: false,
        max_desc_chars: DEFAULT_MAX_DESC_CHARS,
        claude_combined_desc_chars: None,
        codex_desc_warn_bytes: None,
        max_scene_body_bytes: None,
    },
    BuiltinToolDef {
        key: "gemini-cli",
        display_name: "Gemini CLI",
        category: ToolCategory::Coding,
        global_rel_dir: ".gemini/skills",
        project_native_rel_dir: ".gemini/skills",
        // Distinct Gemini CLI footprints (never bare `.gemini`, which Antigravity also uses)
        detect_rel_dirs: &[
            ".gemini/skills",
            ".gemini/settings.json",
            ".gemini/GEMINI.md",
            ".gemini/oauth_creds.json",
        ],
        additional_global_scan_dirs: &[".agents/skills"],
        supports_shared_agents_dir: true,
        // Gemini CLI enforces strict workspace realpath checks -> force physical Copy
        supports_symlink: false,
        supports_claude_skill_dir_var: false,
        recursive_scan_without_pruning: false,
        recursive_scan: false,
        max_desc_chars: DEFAULT_MAX_DESC_CHARS,
        claude_combined_desc_chars: None,
        codex_desc_warn_bytes: None,
        max_scene_body_bytes: None,
    },
    // ---- Remaining 44 Upstream Coding Tools + MiMo Code ----
    coding_tool(
        "grok-cli",
        "Grok Build CLI",
        ".grok/skills",
        ".grok/skills",
        &[".grok"],
        &[],
        false,
    ),
    coding_tool(
        "omp-agent",
        "OMP Agent",
        ".omp/agent/skills",
        ".omp/skills",
        &[".omp/agent"],
        &[],
        false,
    ),
    coding_tool(
        "opencode",
        "OpenCode",
        ".config/opencode/skills",
        ".opencode/skills",
        &[".config/opencode"],
        &[".agents/skills"],
        true,
    ),
    coding_tool(
        "amp",
        "Amp",
        ".config/agents/skills",
        ".config/agents/skills",
        &[".config/agents"],
        &[],
        false,
    ),
    coding_tool(
        "kilo-code",
        "Kilo Code",
        ".kilocode/skills",
        ".kilocode/skills",
        &[".kilocode"],
        &[],
        false,
    ),
    coding_tool(
        "roo-code",
        "Roo Code",
        ".roo/skills",
        ".roo/skills",
        &[".roo"],
        &[],
        false,
    ),
    coding_tool(
        "goose",
        "Goose",
        ".config/goose/skills",
        ".config/goose/skills",
        &[".config/goose"],
        &[],
        false,
    ),
    coding_tool(
        "github-copilot",
        "GitHub Copilot",
        ".copilot/skills",
        ".copilot/skills",
        &[".copilot"],
        &[".agents/skills"],
        true,
    ),
    coding_tool(
        "droid",
        "Droid",
        ".factory/skills",
        ".factory/skills",
        &[".factory"],
        &[],
        false,
    ),
    coding_tool(
        "devin-local",
        "Windsurf",
        ".codeium/windsurf/skills",
        ".codeium/windsurf/skills",
        &[".codeium/windsurf"],
        &[],
        false,
    ),
    coding_tool(
        "trae",
        "TRAE IDE",
        ".trae/skills",
        ".trae/skills",
        &[".trae"],
        &[],
        false,
    ),
    coding_tool(
        "cline",
        "Cline",
        ".agents/skills",
        ".agents/skills",
        &[".cline"],
        &[],
        true,
    ),
    coding_tool(
        "deepagents",
        "Deep Agents",
        ".deepagents/agent/skills",
        ".deepagents/agent/skills",
        &[".deepagents"],
        &[],
        false,
    ),
    coding_tool(
        "firebender",
        "Firebender",
        ".firebender/skills",
        ".firebender/skills",
        &[".firebender"],
        &[],
        false,
    ),
    coding_tool(
        "kimi",
        "Kimi Code CLI",
        ".kimi-code/skills",
        ".kimi-code/skills",
        &[".kimi-code"],
        &[],
        false,
    ),
    coding_tool(
        "replit",
        "Replit",
        ".config/agents/skills",
        ".config/agents/skills",
        &[".replit"],
        &[],
        false,
    ),
    coding_tool(
        "warp",
        "Warp",
        ".agents/skills",
        ".agents/skills",
        &[".warp"],
        &[],
        true,
    ),
    coding_tool(
        "augment",
        "Augment",
        ".augment/skills",
        ".augment/skills",
        &[".augment"],
        &[],
        false,
    ),
    coding_tool(
        "bob",
        "IBM Bob",
        ".bob/skills",
        ".bob/skills",
        &[".bob"],
        &[],
        false,
    ),
    coding_tool(
        "codebuddy",
        "CodeBuddy",
        ".codebuddy/skills",
        ".codebuddy/skills",
        &[".codebuddy"],
        &[],
        false,
    ),
    coding_tool(
        "command-code",
        "Command Code",
        ".commandcode/skills",
        ".commandcode/skills",
        &[".commandcode"],
        &[],
        false,
    ),
    coding_tool(
        "continue",
        "Continue",
        ".continue/skills",
        ".continue/skills",
        &[".continue"],
        &[],
        false,
    ),
    coding_tool(
        "cortex",
        "Cortex Code",
        ".snowflake/cortex/skills",
        ".snowflake/cortex/skills",
        &[".snowflake/cortex"],
        &[],
        false,
    ),
    coding_tool(
        "crush",
        "Crush",
        ".config/crush/skills",
        ".config/crush/skills",
        &[".config/crush"],
        &[],
        false,
    ),
    coding_tool(
        "iflow",
        "iFlow CLI",
        ".iflow/skills",
        ".iflow/skills",
        &[".iflow"],
        &[],
        false,
    ),
    coding_tool(
        "junie",
        "Junie",
        ".junie/skills",
        ".junie/skills",
        &[".junie"],
        &[],
        false,
    ),
    coding_tool(
        "kiro",
        "Kiro CLI",
        ".kiro/skills",
        ".kiro/skills",
        &[".kiro"],
        &[],
        false,
    ),
    coding_tool(
        "kode",
        "Kode",
        ".kode/skills",
        ".kode/skills",
        &[".kode"],
        &[],
        false,
    ),
    coding_tool(
        "mcpjam",
        "MCPJam",
        ".mcpjam/skills",
        ".mcpjam/skills",
        &[".mcpjam"],
        &[],
        false,
    ),
    coding_tool(
        "mistral-vibe",
        "Mistral Vibe",
        ".vibe/skills",
        ".vibe/skills",
        &[".vibe"],
        &[],
        false,
    ),
    coding_tool(
        "mux",
        "Mux",
        ".mux/skills",
        ".mux/skills",
        &[".mux"],
        &[],
        false,
    ),
    coding_tool(
        "neovate",
        "Neovate",
        ".neovate/skills",
        ".neovate/skills",
        &[".neovate"],
        &[],
        false,
    ),
    coding_tool(
        "openhands",
        "OpenHands",
        ".openhands/skills",
        ".openhands/skills",
        &[".openhands"],
        &[],
        false,
    ),
    coding_tool(
        "pi",
        "Pi",
        ".pi/agent/skills",
        ".pi/skills",
        &[".pi/agent"],
        &[".agents/skills"],
        true,
    ),
    coding_tool(
        "pochi",
        "Pochi",
        ".pochi/skills",
        ".pochi/skills",
        &[".pochi"],
        &[],
        false,
    ),
    coding_tool(
        "qoder",
        "Qoder",
        ".qoder/skills",
        ".qoder/skills",
        &[".qoder"],
        &[],
        false,
    ),
    coding_tool(
        "qwen-code",
        "Qwen Code",
        ".qwen/skills",
        ".qwen/skills",
        &[".qwen"],
        &[],
        false,
    ),
    coding_tool(
        "trae-cn",
        "TRAE CN",
        ".trae-cn/skills",
        ".trae/skills",
        &[".trae-cn"],
        &[],
        false,
    ),
    coding_tool(
        "zencoder",
        "Zencoder",
        ".zencoder/skills",
        ".zencoder/skills",
        &[".zencoder"],
        &[],
        false,
    ),
    coding_tool(
        "zcode",
        "ZCode",
        ".zcode/skills",
        ".zcode/skills",
        &[".zcode"],
        &[],
        false,
    ),
    coding_tool(
        "adal",
        "AdaL",
        ".adal/skills",
        ".adal/skills",
        &[".adal"],
        &[],
        false,
    ),
    coding_tool(
        "deepseek-harness",
        "DeepSeek Harness",
        ".dsh/skills",
        ".dsh/skills",
        &[".dsh"],
        &[".agents/skills"],
        true,
    ),
    coding_tool(
        "gitlab-duo",
        "GitLab Duo",
        ".gitlab/duo/skills",
        ".agents/skills",
        &[".gitlab/duo"],
        &[".agents/skills"],
        true,
    ),
    coding_tool(
        "minimax-code",
        "MiniMax Code",
        ".minimax/skills",
        ".minimax/skills",
        &[".minimax"],
        &[".agents/skills"],
        true,
    ),
    BuiltinToolDef {
        key: "mimo-code",
        display_name: "MiMo Code",
        category: ToolCategory::Coding,
        global_rel_dir: ".config/mimocode/skills",
        project_native_rel_dir: ".mimocode/skills",
        detect_rel_dirs: &[".config/mimocode", ".mimocode"],
        additional_global_scan_dirs: &[".agents/skills"],
        supports_shared_agents_dir: true,
        // MiMo Code forbids symlinks -> always force physical Copy
        supports_symlink: false,
        supports_claude_skill_dir_var: false,
        recursive_scan_without_pruning: false,
        recursive_scan: false,
        max_desc_chars: DEFAULT_MAX_DESC_CHARS,
        claude_combined_desc_chars: None,
        codex_desc_warn_bytes: None,
        max_scene_body_bytes: None,
    },
    // ---- 7 Upstream Personal Assistant (Lobster) Tools ----
    assistant_tool("openclaw", "OpenClaw", ".openclaw/skills", &[".openclaw"], false),
    assistant_tool("hermes", "Hermes Agent", ".hermes/skills", &[".hermes"], true),
    assistant_tool("qclaw", "QClaw", ".qclaw/skills", &[".qclaw"], false),
    assistant_tool("easyclaw", "EasyClaw", ".easyclaw/skills", &[".easyclaw"], false),
    assistant_tool(
        "autoclaw",
        "AutoClaw",
        ".openclaw-autoclaw/skills",
        &[".openclaw-autoclaw"],
        false,
    ),
    assistant_tool(
        "workbuddy",
        "WorkBuddy",
        ".workbuddy/skills",
        &[".workbuddy"],
        false,
    ),
    assistant_tool(
        "workbuddy-overseas",
        "WorkBuddy AI",
        ".workbuddy-ai/skills",
        &[".workbuddy-ai"],
        false,
    ),
];

/// Complete owned descriptor for a built-in or user-defined custom AI tool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolSpec {
    pub key: String,
    pub display_name: String,
    pub category: ToolCategory,
    pub is_custom: bool,
    /// Global skills directory (home-relative e.g. `.claude/skills`, `~/...`, or absolute path for custom tools).
    pub global_skills_dir: String,
    /// Project-relative skills directory (e.g. `.claude/skills`, `.agents/skills`), or `None` for global-only custom tools.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_skills_dir: Option<String>,
    /// Home-relative detection footprints checked by `detect_installed_tools(user_home)`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub detect_rel_dirs: Vec<String>,
    /// Additional global directories scanned by the host (e.g. `.agents/skills`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub additional_global_scan_dirs: Vec<String>,
    /// Whether this tool participates in project-level `.agents/skills/` deduplication.
    pub supports_shared_agents_dir: bool,
    /// Whether top-level symlinks are allowed for Tier 0 (`false` forces physical Copy).
    pub supports_symlink: bool,
    /// Whether the host expands `${CLAUDE_SKILL_DIR}` inside `SKILL.md` (Claude Code).
    pub supports_claude_skill_dir_var: bool,
    /// Whether the host recursively scans subdirectories without pruning on `SKILL.md` (Codex CLI).
    pub recursive_scan_without_pruning: bool,
    /// Whether `lib scan` recursively walks nested category directories (Hermes Agent).
    pub recursive_scan: bool,
    pub max_desc_chars: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claude_combined_desc_chars: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codex_desc_warn_bytes: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_scene_body_bytes: Option<usize>,
}

/// Machine-readable tool listing item with local detection state (consumed by CLI & Web UI).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetectedToolInfo {
    pub key: String,
    pub display_name: String,
    pub category: ToolCategory,
    pub is_custom: bool,
    pub detected: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detected_path: Option<PathBuf>,
    pub global_skills_dir: String,
    pub resolved_global_skills_dir: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_skills_dir: Option<String>,
    pub supports_shared_agents_dir: bool,
    pub supports_symlink: bool,
    pub recursive_scan: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub additional_global_scan_dirs: Vec<String>,
}

impl From<&BuiltinToolDef> for ToolSpec {
    fn from(def: &BuiltinToolDef) -> Self {
        Self {
            key: def.key.to_string(),
            display_name: def.display_name.to_string(),
            category: def.category,
            is_custom: false,
            global_skills_dir: def.global_rel_dir.to_string(),
            project_skills_dir: Some(def.project_native_rel_dir.to_string()),
            detect_rel_dirs: def
                .detect_rel_dirs
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            additional_global_scan_dirs: def
                .additional_global_scan_dirs
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            supports_shared_agents_dir: def.supports_shared_agents_dir,
            supports_symlink: def.supports_symlink,
            supports_claude_skill_dir_var: def.supports_claude_skill_dir_var,
            recursive_scan_without_pruning: def.recursive_scan_without_pruning,
            recursive_scan: def.recursive_scan,
            max_desc_chars: def.max_desc_chars,
            claude_combined_desc_chars: def.claude_combined_desc_chars,
            codex_desc_warn_bytes: def.codex_desc_warn_bytes,
            max_scene_body_bytes: def.max_scene_body_bytes,
        }
    }
}

impl ToolSpec {
    pub fn from_custom(key: &str, cfg: &CustomToolConfig) -> Self {
        Self {
            key: key.to_string(),
            display_name: cfg.display_name.trim().to_string(),
            category: cfg.category,
            is_custom: true,
            global_skills_dir: cfg.global_skills_dir.trim().to_string(),
            project_skills_dir: cfg
                .project_skills_dir
                .as_ref()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            detect_rel_dirs: Vec::new(),
            additional_global_scan_dirs: Vec::new(),
            supports_shared_agents_dir: false,
            supports_symlink: cfg.supports_symlink,
            supports_claude_skill_dir_var: false,
            recursive_scan_without_pruning: false,
            recursive_scan: false,
            max_desc_chars: DEFAULT_MAX_DESC_CHARS,
            claude_combined_desc_chars: None,
            codex_desc_warn_bytes: None,
            max_scene_body_bytes: None,
        }
    }

    pub fn target(&self) -> ToolTarget {
        ToolTarget::from_canonical(&self.key)
    }

    /// Resolves this tool's global skills directory under an explicit `user_home`.
    /// Supports home-relative paths (`.claude/skills`), `~/...`, and absolute paths (for custom tools).
    pub fn global_skills_path(&self, user_home: &Path) -> PathBuf {
        resolve_home_or_abs_path(user_home, &self.global_skills_dir)
    }

    /// Alias kept for readability with older call sites.
    pub fn global_skills_dir(&self, user_home: &Path) -> PathBuf {
        self.global_skills_path(user_home)
    }

    /// Resolves this tool's native single-tool project skills directory under `project_root`.
    pub fn project_native_skills_path(&self, project_root: &Path) -> Option<PathBuf> {
        self.project_skills_dir
            .as_deref()
            .map(|rel| join_posix(project_root, rel))
    }

    /// Resolves any additional global scan directories under `user_home`.
    pub fn additional_global_dirs(&self, user_home: &Path) -> Vec<PathBuf> {
        self.additional_global_scan_dirs
            .iter()
            .map(|rel| resolve_home_or_abs_path(user_home, rel))
            .collect()
    }

    /// Returns `Some(matched_path)` when the tool is detected under `user_home` (or always for custom tools).
    pub fn detect_path(&self, user_home: &Path) -> Option<PathBuf> {
        if self.is_custom {
            return Some(self.global_skills_path(user_home));
        }
        for rel in &self.detect_rel_dirs {
            let candidate = join_posix(user_home, rel);
            if candidate.exists() {
                return Some(candidate);
            }
        }
        None
    }

    pub fn is_detected(&self, user_home: &Path) -> bool {
        self.detect_path(user_home).is_some()
    }

    pub fn reads_global_shared_agents_dir(&self) -> bool {
        self.global_skills_dir == ".agents/skills"
            || self
                .additional_global_scan_dirs
                .iter()
                .any(|d| d == ".agents/skills")
    }
}

pub(crate) fn join_posix(root: &Path, rel: &str) -> PathBuf {
    let mut path = root.to_path_buf();
    for seg in rel.split(['/', '\\']) {
        if !seg.is_empty() && seg != "." {
            path.push(seg);
        }
    }
    path
}

fn resolve_home_or_abs_path(user_home: &Path, raw: &str) -> PathBuf {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed
        .strip_prefix("~/")
        .or_else(|| trimmed.strip_prefix("~\\"))
    {
        return join_posix(user_home, rest);
    }
    let candidate = Path::new(trimmed);
    if candidate.is_absolute() {
        return candidate.to_path_buf();
    }
    join_posix(user_home, trimmed)
}

/// Data-driven registry combining all 57 built-in AI tools with user-defined `custom_tools`.
#[derive(Debug, Clone)]
pub struct ToolRegistry {
    tools: Vec<ToolSpec>,
    index_by_key: BTreeMap<String, usize>,
}

impl Default for ToolRegistry {
    fn default() -> Self {
        Self::builtins()
    }
}

impl ToolRegistry {
    /// Returns the number of built-in AI tools (57: 50 Coding + 7 Assistant/Lobster).
    pub const fn builtin_count() -> usize {
        BUILTIN_TOOL_DEFS.len()
    }

    /// Returns true if `key` (after alias normalization) matches a built-in tool key.
    pub fn is_builtin_key(raw_key: &str) -> bool {
        let Ok(norm) = ToolTarget::normalize_raw(raw_key) else {
            return false;
        };
        BUILTIN_TOOL_DEFS.iter().any(|d| d.key == norm)
    }

    /// Constructs a registry containing all built-in tools.
    pub fn builtins() -> Self {
        let mut tools = Vec::with_capacity(BUILTIN_TOOL_DEFS.len());
        let mut index_by_key = BTreeMap::new();
        for def in &BUILTIN_TOOL_DEFS {
            let idx = tools.len();
            let spec = ToolSpec::from(def);
            index_by_key.insert(spec.key.clone(), idx);
            tools.push(spec);
        }
        Self {
            tools,
            index_by_key,
        }
    }

    /// Constructs a registry merging all built-in tools with `custom_tools` from `GlobalConfig`.
    /// Built-in keys take precedence and are never shadowed by custom entries.
    pub fn with_custom(custom_tools: &BTreeMap<String, CustomToolConfig>) -> Self {
        let mut reg = Self::builtins();
        for (raw_key, cfg) in custom_tools {
            let Ok(norm_key) = ToolTarget::normalize_raw(raw_key) else {
                continue;
            };
            if reg.index_by_key.contains_key(&norm_key) {
                continue;
            }
            let idx = reg.tools.len();
            let spec = ToolSpec::from_custom(&norm_key, cfg);
            reg.index_by_key.insert(norm_key, idx);
            reg.tools.push(spec);
        }
        reg
    }

    /// Returns all registered tool specs in deterministic order (built-ins followed by custom tools).
    pub fn all(&self) -> &[ToolSpec] {
        &self.tools
    }

    /// Looks up a registered tool by canonical `ToolTarget`.
    pub fn get(&self, target: &ToolTarget) -> Option<&ToolSpec> {
        self.index_by_key
            .get(target.as_str())
            .map(|&idx| &self.tools[idx])
    }

    /// Looks up a registered tool by raw key or alias (e.g. `cursor`, `claude_code`, `windsurf`).
    pub fn get_by_key(&self, raw_key: &str) -> Option<&ToolSpec> {
        let target = ToolTarget::parse(raw_key).ok()?;
        self.get(&target)
    }

    /// Looks up a registered tool or returns `E_INVALID_CONFIG` with an actionable hint.
    pub fn require(&self, target: &ToolTarget) -> Result<&ToolSpec> {
        self.get(target).ok_or_else(|| {
            AppError::with_hint(
                crate::error::ErrorCode::E_INVALID_CONFIG,
                format!("Unknown target tool '{}'", target.as_str()),
                "Run `skillscene tools list` to view all built-in tools or register a custom tool with `skillscene tools add-custom`.",
            )
        })
    }

    /// Validates that every target in `targets` exists in this registry.
    pub fn validate_targets(&self, targets: &[ToolTarget]) -> Result<()> {
        for target in targets {
            self.require(target)?;
        }
        Ok(())
    }

    /// Lists tools with local detection metadata under `user_home`, optionally filtered by
    /// `category` and/or `detected_only`.
    pub fn list_with_detection(
        &self,
        user_home: &Path,
        category: Option<ToolCategory>,
        detected_only: bool,
    ) -> Vec<DetectedToolInfo> {
        let mut out = Vec::new();
        for spec in &self.tools {
            if let Some(cat) = category {
                if spec.category != cat {
                    continue;
                }
            }
            let detected_path = spec.detect_path(user_home);
            let detected = detected_path.is_some();
            if detected_only && !detected {
                continue;
            }
            out.push(DetectedToolInfo {
                key: spec.key.clone(),
                display_name: spec.display_name.clone(),
                category: spec.category,
                is_custom: spec.is_custom,
                detected,
                detected_path,
                global_skills_dir: spec.global_skills_dir.clone(),
                resolved_global_skills_dir: spec.global_skills_path(user_home),
                project_skills_dir: spec.project_skills_dir.clone(),
                supports_shared_agents_dir: spec.supports_shared_agents_dir,
                supports_symlink: spec.supports_symlink,
                recursive_scan: spec.recursive_scan,
                additional_global_scan_dirs: spec.additional_global_scan_dirs.clone(),
            });
        }
        out
    }

    /// Detects tools installed under an explicit `user_home` (plus user-defined custom tools).
    pub fn detect_installed_tools(&self, user_home: &Path) -> Vec<DetectedToolInfo> {
        self.list_with_detection(user_home, None, true)
    }

    /// Returns all tools that scan `<project>/.agents/skills/`.
    pub fn project_shared_agents_consumers(&self) -> Vec<ToolTarget> {
        self.tools
            .iter()
            .filter(|t| t.supports_shared_agents_dir)
            .map(ToolSpec::target)
            .collect()
    }

    /// Returns all tools that read `~/.agents/skills/` globally (either as primary or additional scan dir).
    pub fn global_shared_agents_consumers(&self) -> Vec<ToolTarget> {
        self.tools
            .iter()
            .filter(|t| t.reads_global_shared_agents_dir())
            .map(ToolSpec::target)
            .collect()
    }

    /// Resolves deduplicated global write destinations under `user_home`.
    /// Tools sharing the exact same global path (e.g. `cline` + `warp` -> `~/.agents/skills`,
    /// or `amp` + `replit` -> `~/.config/agents/skills`) are deduplicated into a single write target.
    pub fn resolve_global_write_targets(
        &self,
        user_home: &Path,
        targets: &[ToolTarget],
    ) -> Result<Vec<ResolvedTargetDir>> {
        let unique = dedup_targets(targets);
        let mut order: Vec<PathBuf> = Vec::new();
        let mut by_dir: BTreeMap<PathBuf, Vec<ToolTarget>> = BTreeMap::new();

        for target in unique {
            let spec = self.require(&target)?;
            let dir = spec.global_skills_path(user_home);
            if !by_dir.contains_key(&dir) {
                order.push(dir.clone());
            }
            by_dir.entry(dir).or_default().push(target);
        }

        let shared_global_consumers = self.global_shared_agents_consumers();
        let mut out = Vec::with_capacity(order.len());
        for dir in order {
            let owner_tools = by_dir.remove(&dir).unwrap_or_default();
            if owner_tools.is_empty() {
                continue;
            }
            let primary_tool = owner_tools[0].clone();
            let is_agents_shared = is_shared_agents_dir_path(&dir);
            let is_shared = is_agents_shared || owner_tools.len() > 1;
            let affected_tools = if is_agents_shared {
                shared_global_consumers.clone()
            } else {
                owner_tools.clone()
            };
            out.push(ResolvedTargetDir {
                primary_tool,
                owner_tools,
                skills_dir: dir,
                rel_skills_dir: None,
                is_shared,
                affected_tools,
            });
        }
        Ok(out)
    }

    /// Resolves project-level write destinations with multi-tool `.agents/skills/` deduplication
    /// and same-directory deduplication (e.g. `trae` + `trae-cn` -> `.trae/skills`).
    pub fn resolve_project_write_targets(
        &self,
        project_root: &Path,
        targets: &[ToolTarget],
    ) -> Result<Vec<ResolvedTargetDir>> {
        let unique = dedup_targets(targets);
        let mut native_order: Vec<PathBuf> = Vec::new();
        let mut native_by_dir: BTreeMap<PathBuf, (String, Vec<ToolTarget>)> = BTreeMap::new();
        let mut shared_capable: Vec<(ToolTarget, &ToolSpec)> = Vec::new();

        for target in unique {
            let spec = self.require(&target)?;
            let Some(ref proj_rel) = spec.project_skills_dir else {
                // Global-only custom tool: skip project-scope write cleanly
                continue;
            };
            if spec.supports_shared_agents_dir {
                shared_capable.push((target, spec));
            } else {
                let dir = join_posix(project_root, proj_rel);
                if !native_by_dir.contains_key(&dir) {
                    native_order.push(dir.clone());
                }
                native_by_dir
                    .entry(dir)
                    .or_insert_with(|| (proj_rel.clone(), Vec::new()))
                    .1
                    .push(target);
            }
        }

        let mut out = Vec::new();
        for dir in native_order {
            if let Some((rel, owner_tools)) = native_by_dir.remove(&dir) {
                let primary_tool = owner_tools[0].clone();
                let is_shared = owner_tools.len() > 1 || is_shared_agents_dir_path(&dir);
                let affected_tools = if is_shared_agents_dir_path(&dir) {
                    self.project_shared_agents_consumers()
                } else {
                    owner_tools.clone()
                };
                out.push(ResolvedTargetDir {
                    primary_tool,
                    owner_tools,
                    skills_dir: dir,
                    rel_skills_dir: Some(rel),
                    is_shared,
                    affected_tools,
                });
            }
        }

        if shared_capable.len() == 1 {
            let (only, spec) = shared_capable.into_iter().next().unwrap();
            let proj_rel = spec
                .project_skills_dir
                .as_deref()
                .unwrap_or(".agents/skills");
            if proj_rel == ".agents/skills" {
                out.push(ResolvedTargetDir {
                    primary_tool: only.clone(),
                    owner_tools: vec![only],
                    skills_dir: shared_agents_skills_dir(project_root),
                    rel_skills_dir: Some(".agents/skills".to_string()),
                    is_shared: true,
                    affected_tools: self.project_shared_agents_consumers(),
                });
            } else {
                out.push(ResolvedTargetDir {
                    primary_tool: only.clone(),
                    owner_tools: vec![only.clone()],
                    skills_dir: join_posix(project_root, proj_rel),
                    rel_skills_dir: Some(proj_rel.to_string()),
                    is_shared: false,
                    affected_tools: vec![only],
                });
            }
        } else if shared_capable.len() >= 2 {
            let owner_tools: Vec<ToolTarget> =
                shared_capable.into_iter().map(|(t, _)| t).collect();
            out.push(ResolvedTargetDir {
                primary_tool: owner_tools[0].clone(),
                owner_tools,
                skills_dir: shared_agents_skills_dir(project_root),
                rel_skills_dir: Some(".agents/skills".to_string()),
                is_shared: true,
                affected_tools: self.project_shared_agents_consumers(),
            });
        }

        Ok(out)
    }

    /// Resolves deduplicated global `additional_scan_dirs` (such as `<user_home>/.agents/skills/`)
    /// for Takeover mode across all selected targets.
    pub fn resolve_takeover_additional_global_dirs(
        &self,
        user_home: &Path,
        targets: &[ToolTarget],
    ) -> Vec<TakeoverAdditionalDir> {
        let unique = dedup_targets(targets);
        let mut by_dir: BTreeMap<PathBuf, (String, bool, Vec<ToolTarget>)> = BTreeMap::new();

        for target in unique {
            let Some(spec) = self.get(&target) else {
                continue;
            };
            for rel in &spec.additional_global_scan_dirs {
                let dir = resolve_home_or_abs_path(user_home, rel);
                let is_shared = is_shared_agents_dir_path(&dir);
                let label = if is_shared {
                    "agents-shared".to_string()
                } else {
                    format!("{}-extra", spec.key)
                };
                let entry = by_dir
                    .entry(dir)
                    .or_insert_with(|| (label, is_shared, Vec::new()));
                if !entry.2.contains(&target) {
                    entry.2.push(target.clone());
                }
            }
        }

        by_dir
            .into_iter()
            .map(
                |(skills_dir, (label, is_shared, owner_tools))| TakeoverAdditionalDir {
                    label,
                    skills_dir,
                    is_shared,
                    owner_tools,
                },
            )
            .collect()
    }

    /// Builds deduplicated discovery roots across all 57 built-in tools + custom tools +
    /// shared `~/.agents/skills` + legacy `~/.skills-manager/skills`.
    pub fn tool_roots_for_home(&self, user_home: &Path) -> Vec<ToolRoot> {
        let mut roots: Vec<ToolRoot> = Vec::new();
        let mut index_by_path: BTreeMap<PathBuf, usize> = BTreeMap::new();

        for spec in &self.tools {
            let path = spec.global_skills_path(user_home);
            if is_shared_agents_dir_path(&path) {
                continue;
            }
            if let Some(&idx) = index_by_path.get(&path) {
                roots[idx].is_shared = true;
                roots[idx].recursive_scan |= spec.recursive_scan;
            } else {
                let idx = roots.len();
                index_by_path.insert(path.clone(), idx);
                roots.push(ToolRoot {
                    tool: spec.key.clone(),
                    path,
                    is_shared: false,
                    recursive_scan: spec.recursive_scan,
                });
            }

            for extra_rel in &spec.additional_global_scan_dirs {
                let extra_path = resolve_home_or_abs_path(user_home, extra_rel);
                if is_shared_agents_dir_path(&extra_path)
                    || index_by_path.contains_key(&extra_path)
                {
                    continue;
                }
                let idx = roots.len();
                index_by_path.insert(extra_path.clone(), idx);
                roots.push(ToolRoot {
                    tool: format!("{}-extra", spec.key),
                    path: extra_path,
                    is_shared: false,
                    recursive_scan: false,
                });
            }
        }

        // Shared `~/.agents/skills` (single deduplicated entry)
        let agents_shared = shared_agents_skills_dir(user_home);
        if !index_by_path.contains_key(&agents_shared) {
            index_by_path.insert(agents_shared.clone(), roots.len());
            roots.push(ToolRoot {
                tool: "agents-shared".to_string(),
                path: agents_shared,
                is_shared: true,
                recursive_scan: false,
            });
        }

        // Legacy `skills-manager` central directory for effortless migration
        let legacy_sm = user_home.join(".skills-manager").join("skills");
        if !index_by_path.contains_key(&legacy_sm) {
            roots.push(ToolRoot {
                tool: "skills-manager".to_string(),
                path: legacy_sm,
                is_shared: false,
                recursive_scan: false,
            });
        }

        roots
    }
}

fn dedup_targets(targets: &[ToolTarget]) -> Vec<ToolTarget> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for t in targets {
        if seen.insert(t.as_str().to_string()) {
            out.push(t.clone());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    #[test]
    fn registry_contains_all_57_unique_builtin_tools_and_categories() {
        let reg = ToolRegistry::builtins();
        assert!(reg.all().len() >= 56);
        assert_eq!(reg.all().len(), 57);

        let keys: BTreeSet<&str> = reg.all().iter().map(|t| t.key.as_str()).collect();
        assert_eq!(keys.len(), 57, "all built-in tool keys must be unique");

        let coding_count = reg
            .all()
            .iter()
            .filter(|t| t.category == ToolCategory::Coding)
            .count();
        let assistant_count = reg
            .all()
            .iter()
            .filter(|t| t.category == ToolCategory::Assistant)
            .count();
        assert_eq!(coding_count, 50);
        assert_eq!(assistant_count, 7);

        // Hard rules preserved
        assert!(!reg.get_by_key("mimo-code").unwrap().supports_symlink);
        assert!(!reg.get_by_key("gemini-cli").unwrap().supports_symlink);
        assert!(reg.get_by_key("hermes").unwrap().recursive_scan);
        assert!(reg
            .get_by_key("codex")
            .unwrap()
            .recursive_scan_without_pruning);
        assert_eq!(
            reg.get_by_key("claude-code")
                .unwrap()
                .claude_combined_desc_chars,
            Some(CLAUDE_COMBINED_DESC_LIMIT_CHARS)
        );
        assert_eq!(
            reg.get_by_key("antigravity").unwrap().max_scene_body_bytes,
            Some(24_000)
        );
        assert_eq!(
            reg.get_by_key("windsurf").unwrap().key,
            ToolTarget::DEVIN_LOCAL
        );
        assert_eq!(
            reg.get_by_key("cursor").unwrap().key,
            ToolTarget::GROK_BUILD
        );
        assert_eq!(
            reg.get_by_key("github_copilot").unwrap().key,
            "github-copilot"
        );
    }

    #[test]
    fn detect_installed_tools_never_false_positives_on_empty_agents_dir() {
        let tmp = TempDir::new().unwrap();
        let home = tmp.path();
        let reg = ToolRegistry::builtins();

        // Empty `~/.agents` and `~/.agents/skills` MUST NOT trigger any tool detection
        fs::create_dir_all(home.join(".agents/skills")).unwrap();
        assert!(
            reg.detect_installed_tools(home).is_empty(),
            "empty ~/.agents must not trigger false-positive detections"
        );

        // Creating Antigravity appDataDir must detect ONLY antigravity (NOT gemini-cli!)
        fs::create_dir_all(home.join(".gemini/antigravity")).unwrap();
        let detected_agy = reg.detect_installed_tools(home);
        assert_eq!(detected_agy.len(), 1);
        assert_eq!(detected_agy[0].key, "antigravity");

        // Creating Claude, Codex, OpenCode, Hermes detects exactly those 5
        fs::create_dir_all(home.join(".claude")).unwrap();
        fs::create_dir_all(home.join(".codex")).unwrap();
        fs::create_dir_all(home.join(".config/opencode")).unwrap();
        fs::create_dir_all(home.join(".hermes")).unwrap();

        let keys: BTreeSet<String> = reg
            .detect_installed_tools(home)
            .into_iter()
            .map(|d| d.key)
            .collect();
        assert_eq!(
            keys,
            BTreeSet::from([
                "antigravity".to_string(),
                "claude-code".to_string(),
                "codex".to_string(),
                "hermes".to_string(),
                "opencode".to_string(),
            ])
        );
    }

    #[test]
    fn custom_tools_merge_into_registry_without_shadowing_builtins() {
        let mut custom = BTreeMap::new();
        custom.insert(
            "my-agent".to_string(),
            CustomToolConfig {
                display_name: "My Agent".to_string(),
                global_skills_dir: ".my-agent/skills".to_string(),
                project_skills_dir: Some(".my-agent/skills".to_string()),
                category: ToolCategory::Custom,
                supports_symlink: false,
            },
        );
        // Attempt to shadow built-in `codex` must be ignored
        custom.insert(
            "codex".to_string(),
            CustomToolConfig {
                display_name: "Fake Codex".to_string(),
                global_skills_dir: ".fake/skills".to_string(),
                project_skills_dir: None,
                category: ToolCategory::Custom,
                supports_symlink: false,
            },
        );

        let reg = ToolRegistry::with_custom(&custom);
        assert_eq!(reg.all().len(), 58);
        assert_eq!(reg.get_by_key("codex").unwrap().display_name, "Codex CLI");
        assert!(!reg.get_by_key("codex").unwrap().is_custom);

        let my_agent = reg.get_by_key("my-agent").unwrap();
        assert!(my_agent.is_custom);
        assert!(!my_agent.supports_symlink);
        assert_eq!(my_agent.category, ToolCategory::Custom);
    }

    #[test]
    fn global_shared_agents_consumers_covers_all_shared_readers() {
        let reg = ToolRegistry::builtins();
        let consumers: BTreeSet<String> = reg
            .global_shared_agents_consumers()
            .into_iter()
            .map(|t| t.as_str().to_string())
            .collect();
        for expected in [
            "antigravity",
            "cline",
            "codex",
            "deepseek-harness",
            "gemini-cli",
            "github-copilot",
            "gitlab-duo",
            "grok-build",
            "mimo-code",
            "minimax-code",
            "opencode",
            "pi",
            "warp",
        ] {
            assert!(
                consumers.contains(expected),
                "expected '{}' in global_shared_agents_consumers",
                expected
            );
        }
        assert!(!consumers.contains("claude-code"));
    }
}
