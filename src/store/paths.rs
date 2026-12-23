use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{AppError, Result};

pub const ENV_SKILLSCENE_HOME: &str = "SKILLSCENE_HOME";

/// Central `~/.skillscene/` path resolver supporting `--home` and `SKILLSCENE_HOME` overrides.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillScenePaths {
    home: PathBuf,
}

/// Status of the fixed-path CLI bridge (`<home>/bin/skillscene` + `<home>/bin/.version`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum BridgeStatus {
    Missing,
    UpToDate { version: String },
    Outdated { installed: String, current: String },
}

/// Discovery root for a host AI coding tool's global skills directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolRoot {
    pub tool: String,
    pub path: PathBuf,
    pub is_shared: bool,
}

impl SkillScenePaths {
    /// Constructs paths anchored at an explicit `SKILLSCENE_HOME` directory.
    pub fn from_home(home: impl Into<PathBuf>) -> Self {
        Self { home: home.into() }
    }

    /// Resolves `SKILLSCENE_HOME` in precedence order:
    /// 1. Explicit `--home` flag
    /// 2. `SKILLSCENE_HOME` environment variable
    /// 3. `$HOME/.skillscene` (or `%USERPROFILE%\.skillscene` on Windows)
    pub fn resolve(explicit_home: Option<&Path>) -> Result<Self> {
        let env_home = env::var_os(ENV_SKILLSCENE_HOME).map(PathBuf::from);
        Self::resolve_with_env(explicit_home, env_home.as_deref())
    }

    /// Deterministic resolver helper for testing precedence without mutating process env.
    pub fn resolve_with_env(
        explicit_home: Option<&Path>,
        env_home: Option<&Path>,
    ) -> Result<Self> {
        if let Some(p) = explicit_home {
            return Ok(Self::from_home(p.to_path_buf()));
        }
        if let Some(p) = env_home {
            if !p.as_os_str().is_empty() {
                return Ok(Self::from_home(p.to_path_buf()));
            }
        }
        let user_home = resolve_user_home()?;
        Ok(Self::from_home(user_home.join(".skillscene")))
    }

    pub fn home(&self) -> &Path {
        &self.home
    }

    pub fn store_dir(&self) -> PathBuf {
        self.home.join("store")
    }

    pub fn skill_dir(&self, skill_id: &str) -> PathBuf {
        self.store_dir().join(skill_id)
    }

    pub fn scenes_yaml(&self) -> PathBuf {
        self.home.join("scenes.yaml")
    }

    pub fn state_db(&self) -> PathBuf {
        self.home.join("state.db")
    }

    pub fn process_lock_file(&self) -> PathBuf {
        self.home.join(".skillscene.lock")
    }

    pub fn kept_copies_dir(&self) -> PathBuf {
        self.home.join("kept-copies")
    }

    pub fn kept_copy_target(&self, tool: &str, timestamp: &str) -> PathBuf {
        self.kept_copies_dir().join(tool).join(timestamp)
    }

    pub fn bin_dir(&self) -> PathBuf {
        self.home.join("bin")
    }

    pub fn bridge_binary(&self) -> PathBuf {
        let name = if cfg!(windows) {
            "skillscene.exe"
        } else {
            "skillscene"
        };
        self.bin_dir().join(name)
    }

    pub fn bridge_version_file(&self) -> PathBuf {
        self.bin_dir().join(".version")
    }

    pub fn snapshots_dir(&self) -> PathBuf {
        self.home.join("snapshots")
    }

    /// Creates the central `~/.skillscene/` directory layout idempotently.
    pub fn ensure_layout(&self) -> Result<()> {
        fs::create_dir_all(&self.home)?;
        fs::create_dir_all(self.store_dir())?;
        fs::create_dir_all(self.kept_copies_dir())?;
        fs::create_dir_all(self.bin_dir())?;
        fs::create_dir_all(self.snapshots_dir())?;
        Ok(())
    }

    /// Inspects `<home>/bin/skillscene` and `<home>/bin/.version` against `current_version`.
    pub fn check_bridge_status(&self, current_version: &str) -> Result<BridgeStatus> {
        let bin_path = self.bridge_binary();
        let ver_path = self.bridge_version_file();
        if !bin_path.is_file() || !ver_path.is_file() {
            return Ok(BridgeStatus::Missing);
        }
        let installed = fs::read_to_string(&ver_path)?.trim().to_string();
        if installed == current_version {
            Ok(BridgeStatus::UpToDate { version: installed })
        } else {
            Ok(BridgeStatus::Outdated {
                installed,
                current: current_version.to_string(),
            })
        }
    }

    /// Atomically installs/updates `<home>/bin/skillscene` and stamps `<home>/bin/.version`.
    pub fn install_bridge(&self, source_exe: &Path, current_version: &str) -> Result<PathBuf> {
        if !source_exe.is_file() {
            return Err(AppError::not_found(format!(
                "Source executable does not exist: {}",
                source_exe.display()
            )));
        }
        self.ensure_layout()?;

        let target = self.bridge_binary();
        let staging = self.bin_dir().join(format!(
            ".skillscene.bridge.tmp.{}",
            std::process::id()
        ));

        fs::copy(source_exe, &staging)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&staging, fs::Permissions::from_mode(0o755))?;
        }
        fs::rename(&staging, &target)?;

        let ver_staging = self
            .bin_dir()
            .join(format!(".version.tmp.{}", std::process::id()));
        fs::write(&ver_staging, format!("{}\n", current_version.trim()))?;
        fs::rename(&ver_staging, self.bridge_version_file())?;

        Ok(target)
    }
}

/// Resolves the user's home directory from environment variables.
pub fn resolve_user_home() -> Result<PathBuf> {
    if let Some(home) = env::var_os("HOME") {
        if !home.is_empty() {
            return Ok(PathBuf::from(home));
        }
    }
    if let Some(profile) = env::var_os("USERPROFILE") {
        if !profile.is_empty() {
            return Ok(PathBuf::from(profile));
        }
    }
    Err(AppError::io_msg(
        "Could not determine home directory (HOME / USERPROFILE not set)",
    ))
}

/// Builds the Top 5 global tool discovery roots + shared `~/.agents/skills` + legacy `~/.skills-manager/skills`
/// relative to an arbitrary `user_home` (pass `TempDir::path()` in tests for full isolation).
pub fn default_tool_roots_for_home(user_home: &Path) -> Vec<ToolRoot> {
    vec![
        ToolRoot {
            tool: "claude-code".to_string(),
            path: user_home.join(".claude").join("skills"),
            is_shared: false,
        },
        ToolRoot {
            tool: "codex".to_string(),
            path: user_home.join(".codex").join("skills"),
            is_shared: false,
        },
        ToolRoot {
            tool: "antigravity".to_string(),
            path: user_home.join(".gemini").join("config").join("skills"),
            is_shared: false,
        },
        ToolRoot {
            tool: "grok-build".to_string(),
            path: user_home.join(".cursor").join("skills"),
            is_shared: false,
        },
        ToolRoot {
            tool: "grok-cli".to_string(),
            path: user_home.join(".grok").join("skills"),
            is_shared: false,
        },
        ToolRoot {
            tool: "gemini-cli".to_string(),
            path: user_home.join(".gemini").join("skills"),
            is_shared: false,
        },
        ToolRoot {
            tool: "agents-shared".to_string(),
            path: user_home.join(".agents").join("skills"),
            is_shared: true,
        },
        ToolRoot {
            tool: "skills-manager".to_string(),
            path: user_home.join(".skills-manager").join("skills"),
            is_shared: false,
        },
    ]
}

/// Returns the host system's default tool roots based on `$HOME`.
pub fn system_tool_roots() -> Result<Vec<ToolRoot>> {
    let home = resolve_user_home()?;
    Ok(default_tool_roots_for_home(&home))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn explicit_home_overrides_env_and_installs_bridge() {
        let tmp = TempDir::new().unwrap();
        let home_dir = tmp.path().join("custom-skillscene");
        let paths = SkillScenePaths::resolve(Some(&home_dir)).unwrap();
        assert_eq!(paths.home(), home_dir.as_path());
        paths.ensure_layout().unwrap();
        assert!(paths.store_dir().is_dir());
        assert!(paths.kept_copies_dir().is_dir());
        assert!(paths.bin_dir().is_dir());

        assert_eq!(
            paths.check_bridge_status("0.1.0").unwrap(),
            BridgeStatus::Missing
        );

        let fake_exe = tmp.path().join("fake-bin");
        fs::write(&fake_exe, b"#!/bin/sh\necho ok\n").unwrap();

        let installed = paths.install_bridge(&fake_exe, "0.1.0").unwrap();
        assert!(installed.is_file());
        assert_eq!(
            paths.check_bridge_status("0.1.0").unwrap(),
            BridgeStatus::UpToDate {
                version: "0.1.0".to_string()
            }
        );
        assert_eq!(
            paths.check_bridge_status("0.2.0").unwrap(),
            BridgeStatus::Outdated {
                installed: "0.1.0".to_string(),
                current: "0.2.0".to_string()
            }
        );
    }

    #[test]
    fn resolve_precedence_explicit_over_env() {
        let tmp = TempDir::new().unwrap();
        let explicit = tmp.path().join("explicit-home");
        let env_dir = tmp.path().join("env-home");

        let from_explicit =
            SkillScenePaths::resolve_with_env(Some(&explicit), Some(&env_dir)).unwrap();
        assert_eq!(from_explicit.home(), explicit.as_path());

        let from_env = SkillScenePaths::resolve_with_env(None, Some(&env_dir)).unwrap();
        assert_eq!(from_env.home(), env_dir.as_path());
    }

    #[test]
    fn tool_roots_respect_isolated_user_home() {
        let tmp = TempDir::new().unwrap();
        let roots = default_tool_roots_for_home(tmp.path());
        assert_eq!(roots.len(), 8);
        assert!(roots.iter().all(|r| r.path.starts_with(tmp.path())));
        let shared: Vec<_> = roots.iter().filter(|r| r.is_shared).collect();
        assert_eq!(shared.len(), 1);
        assert_eq!(shared[0].tool, "agents-shared");
    }
}
