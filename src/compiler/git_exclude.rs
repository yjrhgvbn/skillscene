use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};

use crate::error::{AppError, Result};

pub const GIT_EXCLUDE_BEGIN: &str = "# >>> skillscene managed >>>";
pub const GIT_EXCLUDE_END: &str = "# <<< skillscene managed <<<";

/// Result of updating or checking `.git/info/exclude` (resolved via `--git-common-dir`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitExcludeResult {
    pub is_git_repo: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exclude_file: Option<PathBuf>,
    pub entries: Vec<String>,
    pub changed: bool,
    pub dry_run: bool,
}

/// Resolves the common `.git` directory for `project_root` via `git rev-parse --git-common-dir`
/// (handles both standard repositories and linked Git worktrees).
/// Returns `Ok(None)` when `project_root` is not inside a Git work tree.
pub fn resolve_git_common_dir(project_root: &Path) -> Result<Option<PathBuf>> {
    let output = Command::new("git")
        .arg("-C")
        .arg(project_root)
        .arg("rev-parse")
        .arg("--git-common-dir")
        .output();

    let output = match output {
        Ok(o) => o,
        Err(_) => return Ok(None),
    };

    if !output.status.success() {
        return Ok(None);
    }

    let raw = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if raw.is_empty() {
        return Ok(None);
    }

    let path = PathBuf::from(&raw);
    let resolved = if path.is_absolute() {
        path
    } else {
        project_root.join(path)
    };
    Ok(Some(resolved))
}

/// Returns true if `rel_path` (relative to `project_root`) is tracked in the Git index.
pub fn is_file_git_tracked(project_root: &Path, rel_path: &str) -> Result<bool> {
    let normalized = rel_path.trim_start_matches("./").replace('\\', "/");
    let output = Command::new("git")
        .arg("-C")
        .arg(project_root)
        .arg("ls-files")
        .arg("--error-unmatch")
        .arg("--")
        .arg(&normalized)
        .output();

    match output {
        Ok(o) => Ok(o.status.success()),
        Err(_) => Ok(false),
    }
}

/// Renders the managed exclude block for a sorted, deduplicated set of POSIX relative entries.
pub fn render_managed_exclude_block(entries: &[String]) -> Option<String> {
    let unique: BTreeSet<String> = entries
        .iter()
        .map(|e| e.trim().trim_start_matches("./").replace('\\', "/"))
        .filter(|e| !e.is_empty())
        .collect();
    if unique.is_empty() {
        return None;
    }
    let mut lines = Vec::with_capacity(unique.len() + 2);
    lines.push(GIT_EXCLUDE_BEGIN.to_string());
    for entry in unique {
        lines.push(entry);
    }
    lines.push(GIT_EXCLUDE_END.to_string());
    Some(lines.join("\n"))
}

/// Splices or removes the `# >>> skillscene managed >>>` block while preserving all surrounding lines verbatim.
pub fn splice_managed_exclude(existing: &str, entries: &[String]) -> Result<String> {
    let normalized = existing.replace("\r\n", "\n");
    let block = render_managed_exclude_block(entries);

    if let Some(start_idx) = normalized.find(GIT_EXCLUDE_BEGIN) {
        let after_begin = start_idx + GIT_EXCLUDE_BEGIN.len();
        let Some(end_rel) = normalized[after_begin..].find(GIT_EXCLUDE_END) else {
            return Err(AppError::invalid_config(
                "Malformed skillscene managed block in .git/info/exclude: missing end marker",
            ));
        };
        let end_idx = after_begin + end_rel + GIT_EXCLUDE_END.len();
        let before = &normalized[..start_idx];
        let after = &normalized[end_idx..];

        let mut out = String::new();
        match block {
            Some(new_block) => {
                out.push_str(before);
                out.push_str(&new_block);
                out.push_str(after);
            }
            None => {
                let trimmed_before = before.trim_end_matches('\n');
                let trimmed_after = after.trim_start_matches('\n');
                if !trimmed_before.is_empty() {
                    out.push_str(trimmed_before);
                    out.push('\n');
                }
                if !trimmed_after.is_empty() {
                    if !out.is_empty() {
                        out.push('\n');
                    }
                    out.push_str(trimmed_after);
                }
            }
        }
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        return Ok(out);
    }

    match block {
        None => Ok(normalized),
        Some(new_block) => {
            let mut out = normalized;
            if !out.is_empty() && !out.ends_with('\n') {
                out.push('\n');
            }
            if !out.is_empty() && !out.ends_with("\n\n") {
                out.push('\n');
            }
            out.push_str(&new_block);
            out.push('\n');
            Ok(out)
        }
    }
}

/// Updates (or checks in `dry_run`) `<git-common-dir>/info/exclude` with the managed `entries`.
/// Passing an empty slice removes the managed block cleanly.
pub fn sync_git_exclude(
    project_root: &Path,
    entries: &[String],
    dry_run: bool,
) -> Result<GitExcludeResult> {
    let Some(common_git_dir) = resolve_git_common_dir(project_root)? else {
        return Ok(GitExcludeResult {
            is_git_repo: false,
            exclude_file: None,
            entries: Vec::new(),
            changed: false,
            dry_run,
        });
    };

    let exclude_file = common_git_dir.join("info").join("exclude");
    let existing = if exclude_file.is_file() {
        fs::read_to_string(&exclude_file)?
    } else {
        String::new()
    };

    let sorted_entries: Vec<String> = entries
        .iter()
        .map(|e| e.trim().trim_start_matches("./").replace('\\', "/"))
        .filter(|e| !e.is_empty())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();

    let updated = splice_managed_exclude(&existing, &sorted_entries)?;
    let changed = updated != existing.replace("\r\n", "\n");

    if changed && !dry_run {
        if let Some(parent) = exclude_file.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&exclude_file, updated)?;
    }

    Ok(GitExcludeResult {
        is_git_repo: true,
        exclude_file: Some(exclude_file),
        entries: sorted_entries,
        changed,
        dry_run,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn run_git(dir: &Path, args: &[&str]) {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn init_git_repo(dir: &Path) {
        run_git(dir, &["init"]);
        run_git(dir, &["config", "user.email", "test@skillscene.dev"]);
        run_git(dir, &["config", "user.name", "SkillScene Test"]);
    }

    #[test]
    fn updates_and_clears_managed_block_while_preserving_user_lines() {
        let tmp = TempDir::new().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_git_repo(&repo);

        let exclude_path = repo.join(".git/info/exclude");
        fs::create_dir_all(exclude_path.parent().unwrap()).unwrap();
        fs::write(&exclude_path, "# user comment\n*.local\n").unwrap();

        let entries = vec![
            ".agents/skills/scene-frontend".to_string(),
            ".claude/skills/git-workflow".to_string(),
        ];

        let dry = sync_git_exclude(&repo, &entries, true).unwrap();
        assert!(dry.is_git_repo);
        assert!(dry.changed);
        assert!(!fs::read_to_string(&exclude_path)
            .unwrap()
            .contains(GIT_EXCLUDE_BEGIN));

        let applied = sync_git_exclude(&repo, &entries, false).unwrap();
        assert!(applied.changed);
        let content = fs::read_to_string(&exclude_path).unwrap();
        assert!(content.contains("# user comment\n*.local\n"));
        assert!(content.contains(GIT_EXCLUDE_BEGIN));
        assert!(content.contains(".agents/skills/scene-frontend"));
        assert!(content.contains(GIT_EXCLUDE_END));

        // Second run is idempotent
        let second = sync_git_exclude(&repo, &entries, false).unwrap();
        assert!(!second.changed);

        // Clearing removes only managed block
        let cleared = sync_git_exclude(&repo, &[], false).unwrap();
        assert!(cleared.changed);
        let after_clear = fs::read_to_string(&exclude_path).unwrap();
        assert!(after_clear.contains("# user comment\n*.local"));
        assert!(!after_clear.contains(GIT_EXCLUDE_BEGIN));
    }

    #[test]
    fn resolves_common_git_dir_for_linked_worktree() {
        let tmp = TempDir::new().unwrap();
        let main_repo = tmp.path().join("main-repo");
        let worktree = tmp.path().join("linked-wt");
        fs::create_dir_all(&main_repo).unwrap();
        init_git_repo(&main_repo);
        fs::write(main_repo.join("README.md"), "# Main\n").unwrap();
        run_git(&main_repo, &["add", "README.md"]);
        run_git(&main_repo, &["commit", "-m", "init"]);
        run_git(
            &main_repo,
            &["worktree", "add", "-b", "feat", worktree.to_str().unwrap()],
        );

        let res = sync_git_exclude(
            &worktree,
            &[".agents/skills/scene-frontend".to_string()],
            false,
        )
        .unwrap();
        assert!(res.is_git_repo);
        assert!(res.changed);

        // The exclude file must live inside main_repo/.git/info/exclude
        let common_exclude = main_repo.join(".git/info/exclude");
        assert_eq!(
            fs::canonicalize(res.exclude_file.unwrap()).unwrap(),
            fs::canonicalize(&common_exclude).unwrap()
        );
        assert!(fs::read_to_string(&common_exclude)
            .unwrap()
            .contains(".agents/skills/scene-frontend"));

        assert!(is_file_git_tracked(&worktree, "README.md").unwrap());
        assert!(!is_file_git_tracked(&worktree, "UNTRACKED.md").unwrap());
    }
}
