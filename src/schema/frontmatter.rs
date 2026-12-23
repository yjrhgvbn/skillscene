use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use walkdir::WalkDir;

use crate::error::{AppError, Result};

/// Static capability flags discovered from `SKILL.md` frontmatter, body, and directory layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillCapability {
    PureKnowledge,
    HasScripts,
    AllowedTools,
    DisallowedTools,
    ContextFork,
    Hooks,
    PathsGlobs,
    DisableModelInvocation,
    DynamicCommandPreprocess,
    OpenAiAgentPolicy,
}

impl SkillCapability {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PureKnowledge => "pure_knowledge",
            Self::HasScripts => "has_scripts",
            Self::AllowedTools => "allowed_tools",
            Self::DisallowedTools => "disallowed_tools",
            Self::ContextFork => "context_fork",
            Self::Hooks => "hooks",
            Self::PathsGlobs => "paths_globs",
            Self::DisableModelInvocation => "disable_model_invocation",
            Self::DynamicCommandPreprocess => "dynamic_command_preprocess",
            Self::OpenAiAgentPolicy => "openai_agent_policy",
        }
    }

    /// Returns true if this capability prevents the skill from being compiled into a Tier 1 scene.
    pub const fn blocks_tier1(self) -> bool {
        !matches!(self, Self::PureKnowledge)
    }
}

/// Static risk classification derived from capabilities and script inspection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RiskLevel {
    Clean,
    ElevatedCapabilities,
    ScriptsUnreviewed,
    ScriptsReviewed,
    HighRisk,
}

impl RiskLevel {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Clean => "clean",
            Self::ElevatedCapabilities => "elevated_capabilities",
            Self::ScriptsUnreviewed => "scripts_unreviewed",
            Self::ScriptsReviewed => "scripts_reviewed",
            Self::HighRisk => "high_risk",
        }
    }

    pub const fn requires_human_confirmation(self) -> bool {
        matches!(self, Self::ScriptsUnreviewed | Self::HighRisk)
    }
}

/// Placement restriction enforced by the compiler's capability gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TierRestriction {
    Any,
    Tier0Only,
}

impl TierRestriction {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Any => "any",
            Self::Tier0Only => "tier0_only",
        }
    }

    pub const fn allows_tier1(self) -> bool {
        matches!(self, Self::Any)
    }
}

/// Parsed YAML frontmatter fields of a `SKILL.md` file.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SkillFrontmatter {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowed_tools: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disallowed_tools: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hooks: Option<serde_yaml::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paths: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub globs: Option<Vec<String>>,
    #[serde(default)]
    pub disable_model_invocation: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra: BTreeMap<String, serde_yaml::Value>,
}

/// Raw split + parsed representation of `SKILL.md`.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedSkillMd {
    pub frontmatter: SkillFrontmatter,
    pub raw_frontmatter: Option<String>,
    pub body: String,
    pub body_bytes: usize,
    pub has_frontmatter: bool,
}

/// Complete static analysis of a skill directory.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SkillAnalysis {
    pub name: String,
    pub description: String,
    pub description_chars: usize,
    pub description_bytes: usize,
    pub body_bytes: usize,
    pub has_frontmatter: bool,
    pub capabilities: Vec<SkillCapability>,
    pub risk_level: RiskLevel,
    pub tier_restriction: TierRestriction,
    pub script_files: Vec<String>,
    pub resource_files: Vec<String>,
    pub has_openai_yaml: bool,
    pub dynamic_commands: Vec<String>,
    pub frontmatter: SkillFrontmatter,
}

/// Locates `SKILL.md` (preferred) or `skill.md` directly inside `dir`.
pub fn find_skill_md_file(dir: &Path) -> Option<PathBuf> {
    let upper = dir.join("SKILL.md");
    if upper.is_file() {
        return Some(upper);
    }
    let lower = dir.join("skill.md");
    if lower.is_file() {
        return Some(lower);
    }
    None
}

/// Splits optional YAML frontmatter (`--- ... ---`) from a `SKILL.md` document.
fn split_frontmatter(content: &str) -> (Option<String>, String) {
    let stripped = content.strip_prefix('\u{feff}').unwrap_or(content);
    let normalized = stripped.replace("\r\n", "\n");

    let mut lines = normalized.lines();
    let Some(first_line) = lines.next() else {
        return (None, String::new());
    };

    if first_line.trim() != "---" {
        return (None, normalized);
    }

    let mut fm_lines = Vec::new();
    let mut found_closing = false;
    let mut rest_offset_lines = 1usize;

    for line in lines {
        rest_offset_lines += 1;
        let trimmed = line.trim();
        if trimmed == "---" || trimmed == "..." {
            found_closing = true;
            break;
        }
        fm_lines.push(line);
    }

    if !found_closing {
        return (None, normalized);
    }

    let body = normalized
        .lines()
        .skip(rest_offset_lines)
        .collect::<Vec<_>>()
        .join("\n");
    let raw_fm = fm_lines.join("\n");
    (Some(raw_fm), body)
}

fn parse_string_or_seq(value: &serde_yaml::Value) -> Option<Vec<String>> {
    match value {
        serde_yaml::Value::Null => None,
        serde_yaml::Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return None;
            }
            let items: Vec<String> = if trimmed.contains(',') {
                trimmed
                    .split(',')
                    .map(|p| p.trim().to_string())
                    .filter(|p| !p.is_empty())
                    .collect()
            } else {
                trimmed
                    .split_whitespace()
                    .map(|p| p.trim().to_string())
                    .filter(|p| !p.is_empty())
                    .collect()
            };
            if items.is_empty() {
                None
            } else {
                Some(items)
            }
        }
        serde_yaml::Value::Sequence(seq) => {
            let items: Vec<String> = seq
                .iter()
                .filter_map(|v| match v {
                    serde_yaml::Value::String(s) => {
                        let t = s.trim();
                        if t.is_empty() {
                            None
                        } else {
                            Some(t.to_string())
                        }
                    }
                    serde_yaml::Value::Number(n) => Some(n.to_string()),
                    serde_yaml::Value::Bool(b) => Some(b.to_string()),
                    _ => None,
                })
                .collect();
            if items.is_empty() {
                None
            } else {
                Some(items)
            }
        }
        _ => None,
    }
}

fn parse_frontmatter_yaml(raw_yaml: &str) -> Result<SkillFrontmatter> {
    if raw_yaml.trim().is_empty() {
        return Ok(SkillFrontmatter::default());
    }

    let value: serde_yaml::Value = serde_yaml::from_str(raw_yaml)?;
    let Some(mapping) = value.as_mapping() else {
        return Err(AppError::invalid_config(
            "SKILL.md YAML frontmatter must be a mapping",
        ));
    };

    let mut fm = SkillFrontmatter::default();
    for (k, v) in mapping {
        let Some(key) = k.as_str() else {
            continue;
        };
        match key {
            "name" => {
                if let Some(s) = v.as_str() {
                    let trimmed = s.trim();
                    if !trimmed.is_empty() {
                        fm.name = Some(trimmed.to_string());
                    }
                }
            }
            "description" => {
                if let Some(s) = v.as_str() {
                    let trimmed = s.trim();
                    if !trimmed.is_empty() {
                        fm.description = Some(trimmed.to_string());
                    }
                }
            }
            "allowed-tools" | "allowed_tools" => {
                fm.allowed_tools = parse_string_or_seq(v);
            }
            "disallowed-tools" | "disallowed_tools" => {
                fm.disallowed_tools = parse_string_or_seq(v);
            }
            "context" => {
                if let Some(s) = v.as_str() {
                    let trimmed = s.trim();
                    if !trimmed.is_empty() {
                        fm.context = Some(trimmed.to_string());
                    }
                }
            }
            "hooks" => {
                let is_non_empty = match v {
                    serde_yaml::Value::Null => false,
                    serde_yaml::Value::Mapping(m) => !m.is_empty(),
                    serde_yaml::Value::Sequence(s) => !s.is_empty(),
                    serde_yaml::Value::String(s) => !s.trim().is_empty(),
                    _ => true,
                };
                if is_non_empty {
                    fm.hooks = Some(v.clone());
                }
            }
            "paths" => {
                fm.paths = parse_string_or_seq(v);
            }
            "globs" => {
                fm.globs = parse_string_or_seq(v);
            }
            "disable-model-invocation" | "disable_model_invocation" => {
                if let Some(b) = v.as_bool() {
                    fm.disable_model_invocation = b;
                } else if let Some(s) = v.as_str() {
                    fm.disable_model_invocation = s.trim().eq_ignore_ascii_case("true");
                }
            }
            other => {
                fm.extra.insert(other.to_string(), v.clone());
            }
        }
    }

    Ok(fm)
}

/// Strictly parses `SKILL.md` YAML frontmatter and body.
pub fn parse_skill_md(content: &str) -> Result<ParsedSkillMd> {
    let (raw_fm, body) = split_frontmatter(content);
    let body_bytes = body.len();
    match raw_fm {
        Some(raw) => {
            let frontmatter = parse_frontmatter_yaml(&raw)?;
            Ok(ParsedSkillMd {
                frontmatter,
                raw_frontmatter: Some(raw),
                body,
                body_bytes,
                has_frontmatter: true,
            })
        }
        None => Ok(ParsedSkillMd {
            frontmatter: SkillFrontmatter::default(),
            raw_frontmatter: None,
            body,
            body_bytes,
            has_frontmatter: false,
        }),
    }
}

/// Leniently parses `SKILL.md`, falling back to line-based extraction if YAML frontmatter is malformed.
pub fn parse_skill_md_lenient(content: &str) -> (ParsedSkillMd, Vec<String>) {
    match parse_skill_md(content) {
        Ok(parsed) => (parsed, Vec::new()),
        Err(err) => {
            let (raw_fm, body) = split_frontmatter(content);
            let mut fm = SkillFrontmatter::default();
            if let Some(ref raw) = raw_fm {
                for line in raw.lines() {
                    let trimmed = line.trim();
                    if let Some(rest) = trimmed.strip_prefix("name:") {
                        let val = rest.trim().trim_matches('"').trim_matches('\'');
                        if !val.is_empty() {
                            fm.name = Some(val.to_string());
                        }
                    } else if let Some(rest) = trimmed.strip_prefix("description:") {
                        let val = rest.trim().trim_matches('"').trim_matches('\'');
                        if !val.is_empty() && val != ">" && val != ">-" && val != "|" && val != "|-"
                        {
                            fm.description = Some(val.to_string());
                        }
                    }
                }
            }
            let warning = format!("Malformed SKILL.md YAML frontmatter (lenient fallback): {err}");
            let body_bytes = body.len();
            (
                ParsedSkillMd {
                    frontmatter: fm,
                    raw_frontmatter: raw_fm,
                    body,
                    body_bytes,
                    has_frontmatter: true,
                },
                vec![warning],
            )
        }
    }
}

/// Detects Claude-style dynamic command preprocessing directives of the form `` !`command` ``.
pub fn detect_dynamic_commands(body: &str) -> Vec<String> {
    let mut commands = Vec::new();
    let bytes = body.as_bytes();
    let mut i = 0usize;

    while i + 2 < bytes.len() {
        if bytes[i] == b'!' && bytes[i + 1] == b'`' {
            // Skip escaped `\!` and double backticks `` !`` ``
            let escaped = i > 0 && bytes[i - 1] == b'\\';
            let is_double_backtick = i + 2 < bytes.len() && bytes[i + 2] == b'`';
            if !escaped && !is_double_backtick {
                let start = i + 2;
                let mut end = start;
                while end < bytes.len() && bytes[end] != b'`' && bytes[end] != b'\n' {
                    end += 1;
                }
                if end < bytes.len() && bytes[end] == b'`' {
                    let cmd = body[start..end].trim();
                    if !cmd.is_empty() {
                        commands.push(cmd.to_string());
                    }
                    i = end + 1;
                    continue;
                }
            }
        }
        i += 1;
    }

    commands
}

fn is_doc_only_extension(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .as_deref(),
        Some("md" | "txt" | "rst")
    )
}

#[cfg(unix)]
fn has_executable_bit(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path)
        .map(|m| m.is_file() && (m.permissions().mode() & 0o111 != 0))
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn has_executable_bit(_path: &Path) -> bool {
    false
}

fn is_script_extension(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .as_deref(),
        Some("sh" | "bash" | "zsh" | "py" | "js" | "mjs" | "cjs" | "ts" | "rb" | "pl" | "ps1" | "bat" | "cmd")
    )
}

fn analyze_skill_dir_inner(dir: &Path, lenient: bool) -> Result<(SkillAnalysis, Vec<String>)> {
    if !dir.is_dir() {
        return Err(AppError::not_found(format!(
            "Skill directory does not exist: {}",
            dir.display()
        )));
    }

    let skill_md_path = find_skill_md_file(dir).ok_or_else(|| {
        AppError::not_found(format!("No SKILL.md or skill.md found in {}", dir.display()))
    })?;
    let skill_md_name = skill_md_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("SKILL.md")
        .to_string();

    let raw_content = fs::read_to_string(&skill_md_path)?;
    let (parsed, warnings) = if lenient {
        parse_skill_md_lenient(&raw_content)
    } else {
        (parse_skill_md(&raw_content)?, Vec::new())
    };

    let fallback_name = dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("unnamed-skill")
        .to_string();
    let name = parsed
        .frontmatter
        .name
        .clone()
        .unwrap_or(fallback_name);
    let description = parsed.frontmatter.description.clone().unwrap_or_default();
    let description_chars = description.chars().count();
    let description_bytes = description.len();

    let canonical_root = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
    let mut script_files = Vec::new();
    let mut resource_files = Vec::new();
    let mut has_openai_yaml = false;

    for entry in WalkDir::new(dir)
        .follow_links(false)
        .into_iter()
        .filter_entry(|e| {
            if e.depth() == 0 {
                return true;
            }
            let file_name = e.file_name().to_string_lossy();
            file_name != ".git" && file_name != ".DS_Store" && file_name != ".skillscene-managed.json"
        })
    {
        let entry = entry?;
        if entry.depth() == 0 {
            continue;
        }
        let path = entry.path();

        // Skip escaping symlinks during static scan
        if entry.path_is_symlink() {
            match fs::canonicalize(path) {
                Ok(resolved) if resolved.starts_with(&canonical_root) => {
                    if !resolved.is_file() {
                        continue;
                    }
                }
                _ => continue,
            }
        } else if !entry.file_type().is_file() {
            continue;
        }

        let rel = path
            .strip_prefix(dir)
            .map_err(|e| AppError::internal(format!("strip_prefix failed: {e}")))?;
        let rel_posix = rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/");

        if rel_posix == skill_md_name {
            continue;
        }

        if rel_posix == "agents/openai.yaml" || rel_posix == "agents/openai.yml" {
            has_openai_yaml = true;
        }

        let in_scripts_dir = rel_posix.starts_with("scripts/");
        let is_hidden_file = path
            .file_name()
            .and_then(|n| n.to_str())
            .map(|n| n.starts_with('.'))
            .unwrap_or(false);

        if (in_scripts_dir && !is_hidden_file && !is_doc_only_extension(path))
            || (!is_hidden_file
                && !is_doc_only_extension(path)
                && has_executable_bit(path)
                && (in_scripts_dir || is_script_extension(path)))
        {
            script_files.push(rel_posix.clone());
        }

        resource_files.push(rel_posix);
    }

    script_files.sort();
    resource_files.sort();

    let dynamic_commands = detect_dynamic_commands(&parsed.body);

    let mut cap_set = BTreeSet::new();
    if !script_files.is_empty() {
        cap_set.insert(SkillCapability::HasScripts);
    }
    if parsed
        .frontmatter
        .allowed_tools
        .as_ref()
        .is_some_and(|v| !v.is_empty())
    {
        cap_set.insert(SkillCapability::AllowedTools);
    }
    if parsed
        .frontmatter
        .disallowed_tools
        .as_ref()
        .is_some_and(|v| !v.is_empty())
    {
        cap_set.insert(SkillCapability::DisallowedTools);
    }
    if parsed
        .frontmatter
        .context
        .as_deref()
        .is_some_and(|c| c.trim().eq_ignore_ascii_case("fork"))
    {
        cap_set.insert(SkillCapability::ContextFork);
    }
    if parsed.frontmatter.hooks.is_some() {
        cap_set.insert(SkillCapability::Hooks);
    }
    if parsed
        .frontmatter
        .paths
        .as_ref()
        .is_some_and(|v| !v.is_empty())
        || parsed
            .frontmatter
            .globs
            .as_ref()
            .is_some_and(|v| !v.is_empty())
    {
        cap_set.insert(SkillCapability::PathsGlobs);
    }
    if parsed.frontmatter.disable_model_invocation {
        cap_set.insert(SkillCapability::DisableModelInvocation);
    }
    if !dynamic_commands.is_empty() {
        cap_set.insert(SkillCapability::DynamicCommandPreprocess);
    }
    if has_openai_yaml {
        cap_set.insert(SkillCapability::OpenAiAgentPolicy);
    }

    let has_blocking_cap = !cap_set.is_empty();
    if !has_blocking_cap {
        cap_set.insert(SkillCapability::PureKnowledge);
    }

    let risk_level = if cap_set.contains(&SkillCapability::HasScripts)
        || cap_set.contains(&SkillCapability::DynamicCommandPreprocess)
    {
        RiskLevel::ScriptsUnreviewed
    } else if has_blocking_cap {
        RiskLevel::ElevatedCapabilities
    } else {
        RiskLevel::Clean
    };

    let tier_restriction = if has_blocking_cap {
        TierRestriction::Tier0Only
    } else {
        TierRestriction::Any
    };

    Ok((
        SkillAnalysis {
            name,
            description,
            description_chars,
            description_bytes,
            body_bytes: parsed.body_bytes,
            has_frontmatter: parsed.has_frontmatter,
            capabilities: cap_set.into_iter().collect(),
            risk_level,
            tier_restriction,
            script_files,
            resource_files,
            has_openai_yaml,
            dynamic_commands,
            frontmatter: parsed.frontmatter,
        },
        warnings,
    ))
}

/// Strictly parses and scans a skill directory for capabilities, risk level, and tier restriction.
pub fn scan_skill_dir(dir: &Path) -> Result<SkillAnalysis> {
    analyze_skill_dir_inner(dir, false).map(|(analysis, _)| analysis)
}

/// Leniently parses and scans a skill directory (useful during `lib scan` over third-party skills).
pub fn scan_skill_dir_lenient(dir: &Path) -> Result<(SkillAnalysis, Vec<String>)> {
    analyze_skill_dir_inner(dir, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn pure_knowledge_skill_is_clean_and_tier_any() {
        let tmp = TempDir::new().unwrap();
        let skill_dir = tmp.path().join("react-best-practices");
        fs::create_dir_all(skill_dir.join("references")).unwrap();
        fs::write(
            skill_dir.join("SKILL.md"),
            r#"---
name: react-best-practices
description: React component and hooks guidelines.
---
# React Best Practices

Prefer derived state over effects.
"#,
        )
        .unwrap();
        fs::write(skill_dir.join("references/hooks.md"), "# Hooks\n").unwrap();

        let analysis = scan_skill_dir(&skill_dir).unwrap();
        assert_eq!(analysis.name, "react-best-practices");
        assert_eq!(analysis.capabilities, vec![SkillCapability::PureKnowledge]);
        assert_eq!(analysis.risk_level, RiskLevel::Clean);
        assert_eq!(analysis.tier_restriction, TierRestriction::Any);
        assert_eq!(analysis.resource_files, vec!["references/hooks.md"]);
        assert!(analysis.script_files.is_empty());
    }

    #[test]
    fn detects_all_elevated_capabilities_and_blocks_tier1() {
        let tmp = TempDir::new().unwrap();
        let skill_dir = tmp.path().join("power-skill");
        fs::create_dir_all(skill_dir.join("scripts")).unwrap();
        fs::create_dir_all(skill_dir.join("agents")).unwrap();
        fs::write(skill_dir.join("scripts/check.py"), "print('hi')\n").unwrap();
        fs::write(
            skill_dir.join("agents/openai.yaml"),
            "policy:\n  allow_implicit_invocation: false\n",
        )
        .unwrap();
        fs::write(
            skill_dir.join("SKILL.md"),
            r#"---
name: power-skill
description: Full capability test skill.
allowed-tools: Read, Bash(git:*)
disallowed-tools:
  - Write
context: fork
hooks:
  PreToolUse:
    - matcher: Bash
paths:
  - "src/**/*.rs"
disable-model-invocation: true
---
# Power Skill

Current branch: !`git branch --show-current`
Escaped literal: \! `not a command`
"#,
        )
        .unwrap();

        let analysis = scan_skill_dir(&skill_dir).unwrap();
        assert_eq!(analysis.tier_restriction, TierRestriction::Tier0Only);
        assert_eq!(analysis.risk_level, RiskLevel::ScriptsUnreviewed);
        assert_eq!(analysis.script_files, vec!["scripts/check.py"]);
        assert!(analysis.has_openai_yaml);
        assert_eq!(
            analysis.dynamic_commands,
            vec!["git branch --show-current"]
        );

        for expected in [
            SkillCapability::HasScripts,
            SkillCapability::AllowedTools,
            SkillCapability::DisallowedTools,
            SkillCapability::ContextFork,
            SkillCapability::Hooks,
            SkillCapability::PathsGlobs,
            SkillCapability::DisableModelInvocation,
            SkillCapability::DynamicCommandPreprocess,
            SkillCapability::OpenAiAgentPolicy,
        ] {
            assert!(
                analysis.capabilities.contains(&expected),
                "missing capability {:?}",
                expected
            );
        }
        assert!(!analysis.capabilities.contains(&SkillCapability::PureKnowledge));
    }

    #[test]
    fn handles_globs_and_elevated_without_scripts() {
        let tmp = TempDir::new().unwrap();
        let skill_dir = tmp.path().join("scoped-rule");
        fs::create_dir_all(&skill_dir).unwrap();
        fs::write(
            skill_dir.join("SKILL.md"),
            "---\nname: scoped-rule\ndescription: Globs only\nglobs: \"*.tsx\"\n---\nBody\n",
        )
        .unwrap();

        let analysis = scan_skill_dir(&skill_dir).unwrap();
        assert_eq!(analysis.capabilities, vec![SkillCapability::PathsGlobs]);
        assert_eq!(analysis.risk_level, RiskLevel::ElevatedCapabilities);
        assert_eq!(analysis.tier_restriction, TierRestriction::Tier0Only);
    }

    #[test]
    fn dynamic_command_detection_ignores_escaped_and_empty() {
        let cmds = detect_dynamic_commands("a !`git status` b \\!`ignored` c !`` d !`date -u`");
        assert_eq!(cmds, vec!["git status", "date -u"]);
    }
}
