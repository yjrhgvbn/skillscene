use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use chrono::Utc;
use serde::{Deserialize, Serialize};
use walkdir::WalkDir;

use crate::error::{AppError, Result};
use crate::schema::{GitStrategy, SyncMode, ToolTarget};
use crate::store::{
    copy_skill_dir_safely, hash_directory, KeptCopyRef, SkillScenePaths,
};

static SYNC_STAGING_SEQ: AtomicU64 = AtomicU64::new(0);

/// Logical tier of a compiled deployment artifact.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArtifactTier {
    Tier0,
    Tier0Stub,
    Tier1,
}

impl ArtifactTier {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Tier0 => "tier0",
            Self::Tier0Stub => "tier0_stub",
            Self::Tier1 => "tier1",
        }
    }
}

/// Deployment scope (global user directory vs project repository).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DeployScope {
    Global,
    Project,
}

impl DeployScope {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::Project => "project",
        }
    }
}

/// Concrete filesystem synchronization mode actually executed on disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EffectiveSyncMode {
    Symlink,
    Copy,
}

impl EffectiveSyncMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Symlink => "symlink",
            Self::Copy => "copy",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "symlink" => Some(Self::Symlink),
            "copy" => Some(Self::Copy),
            _ => None,
        }
    }
}

/// Current state of a target deployment path inspected via `symlink_metadata` (never following links).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TargetState {
    Absent,
    LinkToSource,
    ForeignLink { target: PathBuf },
    RealDir,
    File,
}

/// Three-state anti-clobber policy inherited from `skills-manager` (`sync_engine.rs`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplacePolicy {
    /// Only proceed when nothing belonging to the user can be lost (`Absent` or `LinkToSource`).
    NoClobber,
    /// Authorize replacing a previously recorded managed target ONLY when its current on-disk
    /// object type matches `mode` AND (for `Copy`) its content hash still matches `content_hash`.
    Recorded {
        mode: EffectiveSyncMode,
        content_hash: String,
    },
    /// Explicit `--force` confirmation: back up unmanaged/modified target to `kept-copies/` before replacing.
    UserConfirmed,
}

/// Inputs for the deterministic Symlink vs Copy decision tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncModeContext {
    pub tier: ArtifactTier,
    pub target: ToolTarget,
    pub scope: DeployScope,
    pub configured_mode: SyncMode,
    pub git_strategy: GitStrategy,
    pub strict_sandbox: bool,
    pub has_escaping_internal_symlinks: bool,
    pub is_windows: bool,
    pub supports_symlink: bool,
}

/// Outcome of syncing or committing a single deployment artifact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncOutcome {
    pub mode: EffectiveSyncMode,
    pub action: String,
    pub content_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kept_copy: Option<KeptCopyRef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub filtered_symlinks: Vec<String>,
}

/// Destination layout for conflict or takeover backups inside `<home>/kept-copies/`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackupTarget<'a> {
    /// Standard per-tool layout: `<home>/kept-copies/<tool>/<ts>/<artifact_name>`
    Standard(&'a str),
    /// Takeover batch layout: `<home>/kept-copies/<batch_dir>/<label>/<artifact_name>`
    TakeoverBatch { batch_dir: &'a str, label: &'a str },
}

/// Outcome of inspecting or removing an unmanaged/legacy entry during Takeover mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TakeoverRemoveOutcome {
    pub kind: &'static str,
    pub symlink_target: Option<String>,
    pub kept_copy: Option<KeptCopyRef>,
}

/// Outcome of removing a previously deployed artifact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoveOutcome {
    pub removed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kept_copy: Option<KeptCopyRef>,
}

/// RAII staging directory on the same partition as the target parent directory.
pub struct SamePartitionStaging {
    path: PathBuf,
    disarmed: bool,
}

impl SamePartitionStaging {
    pub fn create_beside(target: &Path, label: &str) -> Result<Self> {
        let parent = target.parent().ok_or_else(|| {
            AppError::io_msg(format!(
                "Target path '{}' has no parent directory",
                target.display()
            ))
        })?;
        fs::create_dir_all(parent)?;
        let seq = SYNC_STAGING_SEQ.fetch_add(1, Ordering::Relaxed);
        let staging = parent.join(format!(
            ".skillscene-tmp-{}-{}-{}",
            label,
            std::process::id(),
            seq
        ));
        if staging.exists() {
            fs::remove_dir_all(&staging)?;
        }
        fs::create_dir_all(&staging)?;
        Ok(Self {
            path: staging,
            disarmed: false,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn disarm(&mut self) {
        self.disarmed = true;
    }
}

impl Drop for SamePartitionStaging {
    fn drop(&mut self) {
        if !self.disarmed && self.path.exists() {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

/// Deterministic Symlink vs Copy decision tree aligned with the Top 5 host matrix.
pub fn decide_sync_mode(ctx: &SyncModeContext) -> EffectiveSyncMode {
    // Tier 1 scene packages AND Tier 0-Stubs are ALWAYS physically materialized copies:
    // - Tier 1 rewrites paths and renames sub-skill SKILL.md -> guide.md.
    // - Tier 0-Stub rewrites the copy's frontmatter `description` to `"Via scene-..."`
    //   and MUST NEVER use a symlink that would risk mutating the central store source.
    if matches!(ctx.tier, ArtifactTier::Tier1 | ArtifactTier::Tier0Stub) {
        return EffectiveSyncMode::Copy;
    }

    // Repo-committed project skills must be physical copies for Git & Cloud Agents.
    if ctx.scope == DeployScope::Project && ctx.git_strategy == GitStrategy::RepoCommitted {
        return EffectiveSyncMode::Copy;
    }

    // Strict sandbox mode forces physical Copy across all hosts.
    if ctx.strict_sandbox {
        return EffectiveSyncMode::Copy;
    }

    // Explicit Copy preference always wins.
    if ctx.configured_mode == SyncMode::Copy {
        return EffectiveSyncMode::Copy;
    }

    // Any internal escaping symlink inside the source forces safe Copy (strips escaping links).
    if ctx.has_escaping_internal_symlinks {
        return EffectiveSyncMode::Copy;
    }

    // Tools that forbid symlinks (MiMo Code, Gemini CLI, or `--no-symlink` custom tools)
    // ALWAYS use physical Copy.
    if !ctx.supports_symlink || ctx.target.is_mimo_code() || ctx.target.is_gemini_cli() {
        return EffectiveSyncMode::Copy;
    }

    // Antigravity special rules (#653, #762):
    // - Project `.agents/skills` does not load symlinks pointing outside workspace -> Copy
    // - Windows skips directory junctions -> Copy
    // - macOS/Linux global Auto defaults to Copy (only explicit Symlink overrides)
    if ctx.target.is_antigravity() {
        if ctx.scope == DeployScope::Project || ctx.is_windows {
            return EffectiveSyncMode::Copy;
        }
        return match ctx.configured_mode {
            SyncMode::Symlink => EffectiveSyncMode::Symlink,
            SyncMode::Auto | SyncMode::Copy => EffectiveSyncMode::Copy,
        };
    }

    // Symlink-capable hosts (Claude Code, Codex, Grok Build, OpenCode, etc.)
    EffectiveSyncMode::Symlink
}

/// Inspects a directory tree (`follow_links = false`) and returns true if any internal symlink
/// is dangling or resolves outside the directory's canonical root.
pub fn has_escaping_symlinks(dir: &Path) -> Result<bool> {
    if !dir.is_dir() {
        return Ok(false);
    }
    let canonical_root = dir.canonicalize()?;
    for entry in WalkDir::new(dir)
        .follow_links(false)
        .into_iter()
        .filter_entry(|e| {
            if e.depth() == 0 {
                return true;
            }
            let name = e.file_name().to_string_lossy();
            name != ".git" && name != ".DS_Store"
        })
    {
        let entry = entry?;
        if entry.depth() == 0 {
            continue;
        }
        if entry.path_is_symlink() {
            match fs::canonicalize(entry.path()) {
                Ok(resolved) if resolved.starts_with(&canonical_root) => {}
                _ => return Ok(true),
            }
        }
    }
    Ok(false)
}

/// Lexically normalizes `.` and `..` without touching the filesystem or following symlinks.
fn lexical_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push(comp);
                }
            }
            other => out.push(other),
        }
    }
    out
}

/// Resolves the deepest existing ancestor of `path` canonically and appends remaining components.
fn canonicalize_with_nonexistent_tail(path: &Path) -> Option<PathBuf> {
    let mut current = path.to_path_buf();
    let mut tail = Vec::new();
    loop {
        if let Ok(canon) = fs::canonicalize(&current) {
            let mut result = canon;
            for part in tail.into_iter().rev() {
                result.push(part);
            }
            return Some(result);
        }
        let file_name = current.file_name()?.to_os_string();
        tail.push(file_name);
        if !current.pop() {
            return None;
        }
    }
}

/// Prevents destructive sync operations where `dst` equals or lives inside `src`
/// (checking BOTH lexical and canonical paths, while permitting replacing a symlink at `dst`
/// that currently points to `src` when switching symlink -> copy).
pub fn ensure_dst_not_inside_src(src: &Path, dst: &Path) -> Result<()> {
    let lex_src = lexical_normalize(src);
    let lex_dst = lexical_normalize(dst);

    if lex_src == lex_dst {
        return Err(AppError::target_conflict(
            format!(
                "Source and destination refer to the same path '{}'",
                dst.display()
            ),
            "Refusing to overwrite the source directory in place.",
        ));
    }

    if lex_dst.starts_with(&lex_src) {
        return Err(AppError::target_conflict(
            format!(
                "Destination '{}' is inside source directory '{}'",
                dst.display(),
                src.display()
            ),
            "Choose a destination path outside the source directory.",
        ));
    }

    let src_canon = src.canonicalize().map_err(|e| {
        AppError::io_msg(format!(
            "Source directory '{}' is not accessible: {}",
            src.display(),
            e
        ))
    })?;

    // Check if `dst` itself is a symlink (unlinking a symlink never touches its pointee)
    let dst_meta = fs::symlink_metadata(dst).ok();
    let dst_is_symlink = dst_meta
        .as_ref()
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false);

    if dst_is_symlink {
        // Only check that `dst`'s parent directory is not inside `src_canon`
        if let Some(parent) = dst.parent() {
            if let Some(parent_canon) = canonicalize_with_nonexistent_tail(parent) {
                if parent_canon == src_canon || parent_canon.starts_with(&src_canon) {
                    return Err(AppError::target_conflict(
                        format!(
                            "Destination symlink '{}' resides inside source directory '{}'",
                            dst.display(),
                            src_canon.display()
                        ),
                        "Choose a destination outside the source directory.",
                    ));
                }
            }
        }
        return Ok(());
    }

    if let Some(dst_canon) = canonicalize_with_nonexistent_tail(dst) {
        if dst_canon == src_canon || dst_canon.starts_with(&src_canon) {
            return Err(AppError::target_conflict(
                format!(
                    "Canonical destination '{}' overlaps or is inside source '{}'",
                    dst_canon.display(),
                    src_canon.display()
                ),
                "Refusing to mutate a path inside the canonical source directory.",
            ));
        }
    }

    Ok(())
}

/// Inspects the real filesystem object at `target` without following symlinks.
pub fn inspect_target_state(target: &Path, expected_source: Option<&Path>) -> Result<TargetState> {
    let meta = match fs::symlink_metadata(target) {
        Ok(m) => m,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(TargetState::Absent),
        Err(err) => return Err(err.into()),
    };

    if meta.file_type().is_symlink() {
        let link_target = fs::read_link(target)?;
        if let Some(src) = expected_source {
            if let (Ok(resolved_dst), Ok(resolved_src)) =
                (fs::canonicalize(target), fs::canonicalize(src))
            {
                if resolved_dst == resolved_src {
                    return Ok(TargetState::LinkToSource);
                }
            } else {
                // Handle dangling managed symlinks whose central store source was just deleted
                // (e.g. `lib remove <id> --prune-refs` followed immediately by `compile` or `clean`).
                let link_abs = if link_target.is_absolute() {
                    lexical_normalize(&link_target)
                } else if let Some(parent) = target.parent() {
                    let base = fs::canonicalize(parent).unwrap_or_else(|_| parent.to_path_buf());
                    lexical_normalize(&base.join(&link_target))
                } else {
                    lexical_normalize(&link_target)
                };
                let src_abs = if src.is_absolute() {
                    lexical_normalize(src)
                } else if let Ok(cwd) = std::env::current_dir() {
                    lexical_normalize(&cwd.join(src))
                } else {
                    lexical_normalize(src)
                };
                if let (Some(resolved_link), Some(resolved_src)) = (
                    canonicalize_with_nonexistent_tail(&link_abs),
                    canonicalize_with_nonexistent_tail(&src_abs),
                ) {
                    if resolved_link == resolved_src {
                        return Ok(TargetState::LinkToSource);
                    }
                }
            }
        }
        return Ok(TargetState::ForeignLink {
            target: link_target,
        });
    }

    if meta.is_dir() {
        return Ok(TargetState::RealDir);
    }

    Ok(TargetState::File)
}

/// Evaluates whether `policy` permits replacing/removing `target` without losing user work.
/// Returns `Ok(needs_backup)` when permitted, or `Err(E_TARGET_CONFLICT)` when blocked.
pub fn verify_replace_policy(
    target: &Path,
    expected_source: Option<&Path>,
    policy: &ReplacePolicy,
) -> Result<bool> {
    let state = inspect_target_state(target, expected_source)?;
    match state {
        TargetState::Absent | TargetState::LinkToSource => Ok(false),
        TargetState::ForeignLink { target: link_to } => match policy {
            ReplacePolicy::UserConfirmed => Ok(false),
            ReplacePolicy::NoClobber | ReplacePolicy::Recorded { .. } => {
                Err(AppError::target_conflict(
                    format!(
                        "Target '{}' is an unmanaged symlink pointing to '{}'",
                        target.display(),
                        link_to.display()
                    ),
                    "Confirm with user and re-run with --force to replace it.",
                ))
            }
        },
        TargetState::RealDir => match policy {
            ReplacePolicy::NoClobber => Err(AppError::target_conflict(
                format!(
                    "Target '{}' already exists as an unmanaged directory",
                    target.display()
                ),
                "Adopt it first (`skillscene lib adopt`) or re-run with --force (existing dir will be backed up to kept-copies/).",
            )),
            ReplacePolicy::Recorded {
                mode: EffectiveSyncMode::Symlink,
                ..
            } => Err(AppError::target_conflict(
                format!(
                    "Target '{}' was recorded as a symlink, but a real directory now exists on disk",
                    target.display()
                ),
                "Refusing to delete a real directory based on a symlink record. Re-run with --force after reviewing (backup will be saved to kept-copies/).",
            )),
            ReplacePolicy::Recorded {
                mode: EffectiveSyncMode::Copy,
                content_hash,
            } => {
                let current_hash = hash_directory(target)?;
                if &current_hash == content_hash {
                    Ok(false)
                } else {
                    Err(AppError::target_conflict(
                        format!(
                            "Target '{}' has local modifications (expected {}, found {})",
                            target.display(),
                            content_hash,
                            current_hash
                        ),
                        "Review local edits or re-run with --force to back up to kept-copies/ and overwrite.",
                    ))
                }
            }
            ReplacePolicy::UserConfirmed => Ok(true),
        },
        TargetState::File => match policy {
            ReplacePolicy::UserConfirmed => Ok(true),
            ReplacePolicy::NoClobber | ReplacePolicy::Recorded { .. } => {
                Err(AppError::target_conflict(
                    format!(
                        "Target '{}' exists as an unmanaged regular file",
                        target.display()
                    ),
                    "Re-run with --force to back up to kept-copies/ and replace.",
                ))
            }
        },
    }
}

/// Copies an existing conflicted file or directory to `<home>/kept-copies/<tool>/<ts>/<artifact_name>`.
pub fn backup_to_kept_copies(
    paths: &SkillScenePaths,
    tool_key: &str,
    target: &Path,
) -> Result<KeptCopyRef> {
    let now = Utc::now();
    let seq = SYNC_STAGING_SEQ.fetch_add(1, Ordering::Relaxed);
    let ts = format!("{}-{:04}", now.format("%Y%m%dT%H%M%SZ"), seq);
    let artifact_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("artifact");
    let backup_root = paths.kept_copy_target(tool_key, &ts);
    let backup_path = backup_root.join(artifact_name);

    let meta = fs::symlink_metadata(target)?;
    if meta.is_dir() {
        copy_skill_dir_safely(target, &backup_path)?;
    } else if meta.is_file() {
        fs::create_dir_all(&backup_root)?;
        fs::copy(target, &backup_path)?;
    }

    Ok(KeptCopyRef {
        tool: tool_key.to_string(),
        original_path: target.to_string_lossy().into_owned(),
        backup_path: backup_path.to_string_lossy().into_owned(),
        backed_up_at: now.to_rfc3339(),
    })
}

/// Copies an existing file or directory into a grouped Takeover backup directory:
/// `<home>/kept-copies/<batch_dir>/<label>/<artifact_name>`.
pub fn backup_to_kept_copies_in_batch(
    paths: &SkillScenePaths,
    batch_dir: &str,
    label: &str,
    target: &Path,
) -> Result<KeptCopyRef> {
    let now = Utc::now();
    let artifact_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("artifact");
    let backup_root = paths.kept_copies_dir().join(batch_dir).join(label);
    let mut backup_path = backup_root.join(artifact_name);
    if fs::symlink_metadata(&backup_path).is_ok() {
        let seq = SYNC_STAGING_SEQ.fetch_add(1, Ordering::Relaxed);
        backup_path = backup_root.join(format!("{artifact_name}-{seq}"));
    }

    let meta = fs::symlink_metadata(target)?;
    if meta.is_dir() {
        copy_skill_dir_safely(target, &backup_path)?;
    } else if meta.is_file() {
        fs::create_dir_all(&backup_root)?;
        fs::copy(target, &backup_path)?;
    }

    Ok(KeptCopyRef {
        tool: label.to_string(),
        original_path: target.to_string_lossy().into_owned(),
        backup_path: backup_path.to_string_lossy().into_owned(),
        backed_up_at: now.to_rfc3339(),
    })
}

fn backup_with_target(
    paths: &SkillScenePaths,
    backup: BackupTarget<'_>,
    target: &Path,
) -> Result<KeptCopyRef> {
    match backup {
        BackupTarget::Standard(tool_key) => backup_to_kept_copies(paths, tool_key, target),
        BackupTarget::TakeoverBatch { batch_dir, label } => {
            backup_to_kept_copies_in_batch(paths, batch_dir, label, target)
        }
    }
}

fn remove_symlink_entry(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        fs::remove_file(path)?;
        Ok(())
    }
    #[cfg(windows)]
    {
        if let Err(file_err) = fs::remove_file(path) {
            fs::remove_dir(path).map_err(|_| file_err)?;
        }
        Ok(())
    }
}

fn remove_existing_path_entry(path: &Path) -> Result<()> {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err.into()),
    };
    if meta.file_type().is_symlink() {
        remove_symlink_entry(path)?;
    } else if meta.is_file() {
        fs::remove_file(path)?;
    } else if meta.is_dir() {
        fs::remove_dir_all(path)?;
    }
    Ok(())
}

#[cfg(unix)]
fn create_dir_symlink(src: &Path, dst: &Path) -> Result<()> {
    std::os::unix::fs::symlink(src, dst)?;
    Ok(())
}

#[cfg(windows)]
fn create_dir_symlink(src: &Path, dst: &Path) -> Result<()> {
    std::os::windows::fs::symlink_dir(src, dst)?;
    Ok(())
}

/// Atomically swaps `staging` into `target` on the same partition, rolling back on rename failure.
fn atomic_swap_dir(staging: &mut SamePartitionStaging, target: &Path) -> Result<()> {
    let target_meta = fs::symlink_metadata(target).ok();
    match target_meta {
        None => {
            fs::rename(staging.path(), target)?;
            staging.disarm();
        }
        Some(meta) if meta.file_type().is_symlink() || meta.is_file() => {
            let seq = SYNC_STAGING_SEQ.fetch_add(1, Ordering::Relaxed);
            let old = target.with_file_name(format!(
                ".skillscene-old-{}-{}",
                std::process::id(),
                seq
            ));
            fs::rename(target, &old)?;
            if let Err(err) = fs::rename(staging.path(), target) {
                let _ = fs::rename(&old, target);
                return Err(err.into());
            }
            staging.disarm();
            let _ = remove_existing_path_entry(&old);
        }
        Some(_) => {
            let seq = SYNC_STAGING_SEQ.fetch_add(1, Ordering::Relaxed);
            let old = target.with_file_name(format!(
                ".skillscene-old-{}-{}",
                std::process::id(),
                seq
            ));
            if old.exists() {
                fs::remove_dir_all(&old)?;
            }
            fs::rename(target, &old)?;
            if let Err(err) = fs::rename(staging.path(), target) {
                let _ = fs::rename(&old, target);
                return Err(err.into());
            }
            staging.disarm();
            let _ = fs::remove_dir_all(&old);
        }
    }
    Ok(())
}

/// Commits an already-populated same-partition staging directory into `target` under `ReplacePolicy`.
/// Used directly by Tier 1 materialized scene builds as well as Tier 0 copy syncs.
pub fn commit_staged_dir(
    paths: &SkillScenePaths,
    staging: &mut SamePartitionStaging,
    target: &Path,
    tool_key: &str,
    policy: &ReplacePolicy,
) -> Result<SyncOutcome> {
    commit_staged_dir_with_backup(
        paths,
        staging,
        target,
        BackupTarget::Standard(tool_key),
        policy,
    )
}

/// Variant of `commit_staged_dir` allowing callers (such as Takeover mode) to route
/// conflict backups into a grouped `kept-copies/takeover-<ts>/<label>/` batch directory.
pub fn commit_staged_dir_with_backup(
    paths: &SkillScenePaths,
    staging: &mut SamePartitionStaging,
    target: &Path,
    backup: BackupTarget<'_>,
    policy: &ReplacePolicy,
) -> Result<SyncOutcome> {
    let existed = fs::symlink_metadata(target).is_ok();
    let needs_backup = verify_replace_policy(target, None, policy)?;
    let kept_copy = if needs_backup {
        Some(backup_with_target(paths, backup, target)?)
    } else {
        None
    };

    let content_sha256 = hash_directory(staging.path())?;
    atomic_swap_dir(staging, target)?;

    Ok(SyncOutcome {
        mode: EffectiveSyncMode::Copy,
        action: if existed {
            "update".to_string()
        } else {
            "create".to_string()
        },
        content_sha256,
        kept_copy,
        filtered_symlinks: Vec::new(),
    })
}

/// Synchronizes a Tier 0 skill directory `source` to `target` using `mode` and `ReplacePolicy`.
pub fn sync_skill_dir(
    paths: &SkillScenePaths,
    source: &Path,
    target: &Path,
    tool_key: &str,
    mode: EffectiveSyncMode,
    policy: &ReplacePolicy,
) -> Result<SyncOutcome> {
    sync_skill_dir_with_backup(
        paths,
        source,
        target,
        BackupTarget::Standard(tool_key),
        mode,
        policy,
    )
}

/// Variant of `sync_skill_dir` allowing callers (such as Takeover mode) to route
/// conflict backups into a grouped `kept-copies/takeover-<ts>/<label>/` batch directory.
pub fn sync_skill_dir_with_backup(
    paths: &SkillScenePaths,
    source: &Path,
    target: &Path,
    backup: BackupTarget<'_>,
    mode: EffectiveSyncMode,
    policy: &ReplacePolicy,
) -> Result<SyncOutcome> {
    ensure_dst_not_inside_src(source, target)?;

    let prior_state = inspect_target_state(target, Some(source))?;
    let needs_backup = verify_replace_policy(target, Some(source), policy)?;
    let content_sha256 = hash_directory(source)?;

    // Fast path: already an identical symlink to source
    if mode == EffectiveSyncMode::Symlink && prior_state == TargetState::LinkToSource {
        return Ok(SyncOutcome {
            mode: EffectiveSyncMode::Symlink,
            action: "unchanged".to_string(),
            content_sha256,
            kept_copy: None,
            filtered_symlinks: Vec::new(),
        });
    }

    // Fast path: already an identical Copy with matching content hash (even under --force,
    // never create a spurious kept-copies backup of an unmodified identical directory).
    if mode == EffectiveSyncMode::Copy
        && prior_state == TargetState::RealDir
        && hash_directory(target)? == content_sha256
    {
        return Ok(SyncOutcome {
            mode: EffectiveSyncMode::Copy,
            action: "unchanged".to_string(),
            content_sha256,
            kept_copy: None,
            filtered_symlinks: Vec::new(),
        });
    }

    let kept_copy = if needs_backup {
        Some(backup_with_target(paths, backup, target)?)
    } else {
        None
    };

    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }

    match mode {
        EffectiveSyncMode::Copy => {
            let mut staging = SamePartitionStaging::create_beside(target, "tier0")?;
            let copy_report = copy_skill_dir_safely(source, staging.path())?;
            let final_hash = hash_directory(staging.path())?;
            atomic_swap_dir(&mut staging, target)?;
            Ok(SyncOutcome {
                mode: EffectiveSyncMode::Copy,
                action: if prior_state == TargetState::Absent {
                    "create".to_string()
                } else {
                    "update".to_string()
                },
                content_sha256: final_hash,
                kept_copy,
                filtered_symlinks: copy_report.filtered_symlinks,
            })
        }
        EffectiveSyncMode::Symlink => {
            let canonical_src = source.canonicalize()?;
            let seq = SYNC_STAGING_SEQ.fetch_add(1, Ordering::Relaxed);
            let tmp_link = target.with_file_name(format!(
                ".skillscene-link-{}-{}",
                std::process::id(),
                seq
            ));
            let _ = remove_existing_path_entry(&tmp_link);
            create_dir_symlink(&canonical_src, &tmp_link)?;

            // Replace target atomically (rename old dir away first if RealDir)
            if prior_state == TargetState::RealDir {
                let old = target.with_file_name(format!(
                    ".skillscene-old-{}-{}",
                    std::process::id(),
                    seq
                ));
                fs::rename(target, &old)?;
                if let Err(err) = fs::rename(&tmp_link, target) {
                    let _ = fs::rename(&old, target);
                    let _ = remove_existing_path_entry(&tmp_link);
                    return Err(err.into());
                }
                let _ = fs::remove_dir_all(&old);
            } else {
                if prior_state != TargetState::Absent {
                    remove_existing_path_entry(target)?;
                }
                if let Err(err) = fs::rename(&tmp_link, target) {
                    let _ = remove_existing_path_entry(&tmp_link);
                    return Err(err.into());
                }
            }

            Ok(SyncOutcome {
                mode: EffectiveSyncMode::Symlink,
                action: if prior_state == TargetState::Absent {
                    "create".to_string()
                } else {
                    "update".to_string()
                },
                content_sha256,
                kept_copy,
                filtered_symlinks: Vec::new(),
            })
        }
    }
}

/// Safely removes a deployed artifact under `ReplacePolicy`.
pub fn remove_deployed_artifact(
    paths: &SkillScenePaths,
    target: &Path,
    expected_source: Option<&Path>,
    tool_key: &str,
    policy: &ReplacePolicy,
    dry_run: bool,
) -> Result<RemoveOutcome> {
    remove_deployed_artifact_with_backup(
        paths,
        target,
        expected_source,
        BackupTarget::Standard(tool_key),
        policy,
        dry_run,
    )
}

/// Variant of `remove_deployed_artifact` allowing callers to specify a `BackupTarget`.
pub fn remove_deployed_artifact_with_backup(
    paths: &SkillScenePaths,
    target: &Path,
    expected_source: Option<&Path>,
    backup: BackupTarget<'_>,
    policy: &ReplacePolicy,
    dry_run: bool,
) -> Result<RemoveOutcome> {
    let state = inspect_target_state(target, expected_source)?;
    if state == TargetState::Absent {
        return Ok(RemoveOutcome {
            removed: false,
            kept_copy: None,
        });
    }

    let needs_backup = verify_replace_policy(target, expected_source, policy)?;
    if dry_run {
        return Ok(RemoveOutcome {
            removed: true,
            kept_copy: None,
        });
    }

    let kept_copy = if needs_backup {
        Some(backup_with_target(paths, backup, target)?)
    } else {
        None
    };

    remove_existing_path_entry(target)?;
    Ok(RemoveOutcome {
        removed: true,
        kept_copy,
    })
}

/// Inspects (when `dry_run == true`) or safely backs up and removes (when `dry_run == false`)
/// a single unmanaged or legacy entry in a host skills directory during Takeover mode.
///
/// Safety guarantees:
/// - Refuses any dot-prefixed hidden/system entry (e.g. `.system`, `.DS_Store`).
/// - Symlinks are unlinked without following their targets, recording `read_link`.
/// - Real directories and files are completely backed up to
///   `<home>/kept-copies/<batch_dir>/<label>/<entry_name>` BEFORE deleting the original.
pub fn remove_takeover_entry(
    paths: &SkillScenePaths,
    batch_dir: &str,
    label: &str,
    target: &Path,
    dry_run: bool,
) -> Result<TakeoverRemoveOutcome> {
    if let Some(name) = target.file_name().and_then(|n| n.to_str()) {
        if name.starts_with('.') {
            return Err(AppError::target_conflict(
                format!(
                    "Refusing to remove hidden/system entry '{}' during takeover",
                    target.display()
                ),
                "Dot-prefixed entries such as .system are protected and must never be removed.",
            ));
        }
    }

    let meta = fs::symlink_metadata(target)?;
    if meta.file_type().is_symlink() {
        let link_target = fs::read_link(target)?.to_string_lossy().into_owned();
        if !dry_run {
            remove_symlink_entry(target)?;
        }
        return Ok(TakeoverRemoveOutcome {
            kind: "symlink",
            symlink_target: Some(link_target),
            kept_copy: None,
        });
    }

    if meta.is_dir() {
        let kept_copy = if dry_run {
            None
        } else {
            let kc = backup_to_kept_copies_in_batch(paths, batch_dir, label, target)?;
            fs::remove_dir_all(target)?;
            Some(kc)
        };
        return Ok(TakeoverRemoveOutcome {
            kind: "directory",
            symlink_target: None,
            kept_copy,
        });
    }

    let kept_copy = if dry_run {
        None
    } else {
        let kc = backup_to_kept_copies_in_batch(paths, batch_dir, label, target)?;
        fs::remove_file(target)?;
        Some(kc)
    };
    Ok(TakeoverRemoveOutcome {
        kind: "file",
        symlink_target: None,
        kept_copy,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorCode;
    use tempfile::TempDir;

    fn make_skill(dir: &Path, body: &str) {
        fs::create_dir_all(dir).unwrap();
        fs::write(
            dir.join("SKILL.md"),
            format!("---\nname: sample\ndescription: Sample skill\n---\n{body}\n"),
        )
        .unwrap();
    }

    #[test]
    fn decide_sync_mode_enforces_tier_platform_and_sandbox_matrix() {
        let base = SyncModeContext {
            tier: ArtifactTier::Tier0,
            target: ToolTarget::claude_code(),
            scope: DeployScope::Project,
            configured_mode: SyncMode::Auto,
            git_strategy: GitStrategy::LocalExclude,
            strict_sandbox: false,
            has_escaping_internal_symlinks: false,
            is_windows: false,
            supports_symlink: true,
        };
        assert_eq!(decide_sync_mode(&base), EffectiveSyncMode::Symlink);

        // Tier 1 is ALWAYS Copy
        assert_eq!(
            decide_sync_mode(&SyncModeContext {
                tier: ArtifactTier::Tier1,
                ..base.clone()
            }),
            EffectiveSyncMode::Copy
        );

        // Tier 0-Stub is ALWAYS Copy even when SyncMode::Symlink is explicitly configured
        assert_eq!(
            decide_sync_mode(&SyncModeContext {
                tier: ArtifactTier::Tier0Stub,
                configured_mode: SyncMode::Symlink,
                ..base.clone()
            }),
            EffectiveSyncMode::Copy
        );
        assert_eq!(ArtifactTier::Tier0Stub.as_str(), "tier0_stub");

        // Repo-committed project is ALWAYS Copy
        assert_eq!(
            decide_sync_mode(&SyncModeContext {
                git_strategy: GitStrategy::RepoCommitted,
                ..base.clone()
            }),
            EffectiveSyncMode::Copy
        );

        // strict_sandbox forces Copy
        assert_eq!(
            decide_sync_mode(&SyncModeContext {
                strict_sandbox: true,
                ..base.clone()
            }),
            EffectiveSyncMode::Copy
        );

        // Antigravity project and Windows global force Copy
        assert_eq!(
            decide_sync_mode(&SyncModeContext {
                target: ToolTarget::antigravity(),
                scope: DeployScope::Project,
                ..base.clone()
            }),
            EffectiveSyncMode::Copy
        );
        assert_eq!(
            decide_sync_mode(&SyncModeContext {
                target: ToolTarget::antigravity(),
                scope: DeployScope::Global,
                configured_mode: SyncMode::Symlink,
                is_windows: true,
                ..base.clone()
            }),
            EffectiveSyncMode::Copy
        );

        // Gemini CLI, MiMo Code, and `--no-symlink` custom tools ALWAYS force Copy
        assert_eq!(
            decide_sync_mode(&SyncModeContext {
                target: ToolTarget::gemini_cli(),
                configured_mode: SyncMode::Symlink,
                ..base.clone()
            }),
            EffectiveSyncMode::Copy
        );
        assert_eq!(
            decide_sync_mode(&SyncModeContext {
                target: ToolTarget::mimo_code(),
                configured_mode: SyncMode::Symlink,
                ..base.clone()
            }),
            EffectiveSyncMode::Copy
        );
        assert_eq!(
            decide_sync_mode(&SyncModeContext {
                target: ToolTarget::parse("my-custom").unwrap(),
                configured_mode: SyncMode::Symlink,
                supports_symlink: false,
                ..base.clone()
            }),
            EffectiveSyncMode::Copy
        );

        // Internal escaping symlink forces Copy even for symlink-capable tools
        assert_eq!(
            decide_sync_mode(&SyncModeContext {
                target: ToolTarget::codex(),
                has_escaping_internal_symlinks: true,
                ..base
            }),
            EffectiveSyncMode::Copy
        );
    }

    #[test]
    fn replace_policy_blocks_unmanaged_and_locally_edited_dirs_and_backs_up_on_force() {
        let tmp = TempDir::new().unwrap();
        let paths = SkillScenePaths::from_home(tmp.path().join("home"));
        paths.ensure_layout().unwrap();

        let src = paths.skill_dir("sample");
        make_skill(&src, "Original v1");
        let target = tmp.path().join("claude/skills/sample");

        // Unmanaged real directory blocks NoClobber
        make_skill(&target, "Handcrafted user version");
        let err = sync_skill_dir(
            &paths,
            &src,
            &target,
            "claude-code",
            EffectiveSyncMode::Copy,
            &ReplacePolicy::NoClobber,
        )
        .unwrap_err();
        assert_eq!(err.code(), ErrorCode::E_TARGET_CONFLICT);

        // Symlink record MUST NEVER authorize deleting a real directory
        let err2 = sync_skill_dir(
            &paths,
            &src,
            &target,
            "claude-code",
            EffectiveSyncMode::Copy,
            &ReplacePolicy::Recorded {
                mode: EffectiveSyncMode::Symlink,
                content_hash: hash_directory(&src).unwrap(),
            },
        )
        .unwrap_err();
        assert_eq!(err2.code(), ErrorCode::E_TARGET_CONFLICT);

        // UserConfirmed (--force) backs up to kept-copies/ before replacing
        let outcome = sync_skill_dir(
            &paths,
            &src,
            &target,
            "claude-code",
            EffectiveSyncMode::Copy,
            &ReplacePolicy::UserConfirmed,
        )
        .unwrap();
        assert_eq!(outcome.action, "update");
        let kept = outcome.kept_copy.expect("kept copy must be created");
        assert!(Path::new(&kept.backup_path).join("SKILL.md").is_file());
        assert!(fs::read_to_string(Path::new(&kept.backup_path).join("SKILL.md"))
            .unwrap()
            .contains("Handcrafted user version"));

        // Unmodified copy allows Recorded { Copy, matching_hash }
        let recorded_hash = outcome.content_sha256.clone();
        make_skill(&src, "Original v2");
        let updated = sync_skill_dir(
            &paths,
            &src,
            &target,
            "claude-code",
            EffectiveSyncMode::Copy,
            &ReplacePolicy::Recorded {
                mode: EffectiveSyncMode::Copy,
                content_hash: recorded_hash,
            },
        )
        .unwrap();
        assert_eq!(updated.action, "update");
        assert!(updated.kept_copy.is_none());

        // Local user edit breaks hash -> Recorded blocks with E_TARGET_CONFLICT
        fs::write(target.join("LOCAL_NOTE.md"), "user edit").unwrap();
        let err3 = sync_skill_dir(
            &paths,
            &src,
            &target,
            "claude-code",
            EffectiveSyncMode::Copy,
            &ReplacePolicy::Recorded {
                mode: EffectiveSyncMode::Copy,
                content_hash: updated.content_sha256,
            },
        )
        .unwrap_err();
        assert_eq!(err3.code(), ErrorCode::E_TARGET_CONFLICT);
    }

    #[test]
    fn ensure_dst_not_inside_src_catches_lexical_and_canonical_overlap_but_allows_link_to_copy() {
        let tmp = TempDir::new().unwrap();
        let paths = SkillScenePaths::from_home(tmp.path().join("home"));
        paths.ensure_layout().unwrap();

        let src = paths.skill_dir("sample");
        make_skill(&src, "Body");

        // Same path rejected
        assert_eq!(
            ensure_dst_not_inside_src(&src, &src).unwrap_err().code(),
            ErrorCode::E_TARGET_CONFLICT
        );
        // Nested path inside src rejected
        assert_eq!(
            ensure_dst_not_inside_src(&src, &src.join("nested/copy"))
                .unwrap_err()
                .code(),
            ErrorCode::E_TARGET_CONFLICT
        );

        // Symlink -> Copy switch on an existing link pointing to src MUST succeed
        let link_dst = tmp.path().join("target/sample");
        let res1 = sync_skill_dir(
            &paths,
            &src,
            &link_dst,
            "claude-code",
            EffectiveSyncMode::Symlink,
            &ReplacePolicy::NoClobber,
        )
        .unwrap();
        assert_eq!(res1.mode, EffectiveSyncMode::Symlink);
        assert!(fs::symlink_metadata(&link_dst)
            .unwrap()
            .file_type()
            .is_symlink());

        // Now switch symlink -> copy safely
        let res2 = sync_skill_dir(
            &paths,
            &src,
            &link_dst,
            "claude-code",
            EffectiveSyncMode::Copy,
            &ReplacePolicy::NoClobber,
        )
        .unwrap();
        assert_eq!(res2.mode, EffectiveSyncMode::Copy);
        assert!(!fs::symlink_metadata(&link_dst)
            .unwrap()
            .file_type()
            .is_symlink());
        assert!(src.join("SKILL.md").is_file());
    }

    #[cfg(unix)]
    #[test]
    fn remove_takeover_entry_backs_up_dirs_and_files_deletes_symlinks_and_protects_dot_entries() {
        let tmp = TempDir::new().unwrap();
        let paths = SkillScenePaths::from_home(tmp.path().join("home"));
        paths.ensure_layout().unwrap();

        let host_dir = tmp.path().join("codex-skills");
        fs::create_dir_all(&host_dir).unwrap();

        // 1. Dot-prefixed `.system` must be strictly refused
        let dot_sys = host_dir.join(".system");
        fs::create_dir_all(&dot_sys).unwrap();
        let dot_err =
            remove_takeover_entry(&paths, "takeover-test", "codex", &dot_sys, false).unwrap_err();
        assert_eq!(dot_err.code(), ErrorCode::E_TARGET_CONFLICT);
        assert!(dot_sys.is_dir());

        // 2. Symlink is deleted without touching its target
        let external = tmp.path().join(".skills-manager/skills/old-skill");
        make_skill(&external, "External");
        let link = host_dir.join("old-skill");
        std::os::unix::fs::symlink(&external, &link).unwrap();

        let dry_link =
            remove_takeover_entry(&paths, "takeover-test", "codex", &link, true).unwrap();
        assert_eq!(dry_link.kind, "symlink");
        assert!(dry_link
            .symlink_target
            .as_deref()
            .unwrap()
            .contains(".skills-manager"));
        assert!(dry_link.kept_copy.is_none());
        assert!(fs::symlink_metadata(&link).is_ok());

        let applied_link =
            remove_takeover_entry(&paths, "takeover-test", "codex", &link, false).unwrap();
        assert_eq!(applied_link.kind, "symlink");
        assert!(applied_link.kept_copy.is_none());
        assert!(fs::symlink_metadata(&link).is_err());
        assert!(external.join("SKILL.md").is_file());

        // 3. Real dir is backed up to kept-copies/takeover-test/codex/manual-dir BEFORE deletion
        let manual_dir = host_dir.join("manual-dir");
        make_skill(&manual_dir, "Precious user content");
        let applied_dir =
            remove_takeover_entry(&paths, "takeover-test", "codex", &manual_dir, false).unwrap();
        assert_eq!(applied_dir.kind, "directory");
        assert!(!manual_dir.exists());
        let kc_dir = applied_dir.kept_copy.unwrap();
        let expected_dir_backup = paths
            .kept_copies_dir()
            .join("takeover-test")
            .join("codex")
            .join("manual-dir");
        assert_eq!(PathBuf::from(&kc_dir.backup_path), expected_dir_backup);
        assert!(expected_dir_backup.join("SKILL.md").is_file());

        // 4. Stray file is backed up BEFORE deletion
        let stray = host_dir.join("notes.txt");
        fs::write(&stray, "hello").unwrap();
        let applied_file =
            remove_takeover_entry(&paths, "takeover-test", "codex", &stray, false).unwrap();
        assert_eq!(applied_file.kind, "file");
        assert!(!stray.exists());
        let kc_file = applied_file.kept_copy.unwrap();
        assert_eq!(fs::read_to_string(&kc_file.backup_path).unwrap(), "hello");
    }

    #[cfg(unix)]
    #[test]
    fn inspect_target_state_recognizes_dangling_managed_symlink_but_rejects_foreign_dangling_link()
    {
        let tmp = TempDir::new().unwrap();
        let paths = SkillScenePaths::from_home(tmp.path().join("home"));
        paths.ensure_layout().unwrap();

        let src = paths.skill_dir("web-del");
        make_skill(&src, "To be removed");

        let target = tmp.path().join("claude-skills/web-del");
        let synced = sync_skill_dir(
            &paths,
            &src,
            &target,
            "claude-code",
            EffectiveSyncMode::Symlink,
            &ReplacePolicy::NoClobber,
        )
        .unwrap();
        assert_eq!(synced.mode, EffectiveSyncMode::Symlink);

        // Delete the central store source dir (simulating `lib remove web-del --prune-refs`)
        fs::remove_dir_all(&src).unwrap();
        assert!(!src.exists());
        assert!(fs::symlink_metadata(&target)
            .unwrap()
            .file_type()
            .is_symlink());

        // Must STILL recognize as LinkToSource (handles macOS /var <-> /private/var)
        assert_eq!(
            inspect_target_state(&target, Some(&src)).unwrap(),
            TargetState::LinkToSource
        );

        // Recorded symlink policy must allow removal without E_TARGET_CONFLICT
        let removed = remove_deployed_artifact(
            &paths,
            &target,
            Some(&src),
            "claude-code",
            &ReplacePolicy::Recorded {
                mode: EffectiveSyncMode::Symlink,
                content_hash: synced.content_sha256,
            },
            false,
        )
        .unwrap();
        assert!(removed.removed);
        assert!(fs::symlink_metadata(&target).is_err());

        // A dangling symlink pointing to an unrelated missing path must remain ForeignLink
        let foreign_missing = tmp.path().join("elsewhere/missing-skill");
        let foreign_link = tmp.path().join("claude-skills/foreign-dangling");
        std::os::unix::fs::symlink(&foreign_missing, &foreign_link).unwrap();
        assert!(matches!(
            inspect_target_state(&foreign_link, Some(&src)).unwrap(),
            TargetState::ForeignLink { .. }
        ));
    }
}
