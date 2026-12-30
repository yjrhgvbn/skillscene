use std::fs;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use walkdir::WalkDir;

use crate::error::{AppError, Result};

pub const DEFAULT_HASH_EXCLUDES: &[&str] = &[".git", ".DS_Store"];

/// Generates a cryptographically secure 32-byte (64-hex-character) CSRF token
/// backed directly by the OS CSPRNG via `getrandom`.
pub fn generate_csrf_token() -> Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|err| {
        AppError::internal(format!("Failed to generate OS random CSRF token: {err}"))
    })?;
    Ok(hex::encode(bytes))
}

/// Computes `"sha256:<hex>"` for an arbitrary byte slice.
pub fn hash_bytes(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("sha256:{}", hex::encode(hasher.finalize()))
}

/// Computes the exact same directory SHA-256 hash as [`hash_directory`] for a directory
/// containing a single regular file at `rel_posix` (e.g. `"SKILL.md"`), without touching disk.
pub fn hash_single_file_dir(rel_posix: &str, bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"F\0");
    hasher.update(rel_posix.as_bytes());
    hasher.update(b"\0");
    hasher.update((bytes.len() as u64).to_le_bytes());
    hasher.update(b"\0");
    hasher.update(bytes);
    hasher.update(b"\0");
    format!("sha256:{}", hex::encode(hasher.finalize()))
}

/// Computes a deterministic SHA-256 content hash over a directory tree,
/// excluding `.git` and `.DS_Store` and sorting all normalized relative POSIX paths.
pub fn hash_directory(root: &Path) -> Result<String> {
    hash_directory_with_excludes(root, DEFAULT_HASH_EXCLUDES)
}

/// Computes a deterministic SHA-256 content hash over a directory tree with custom excluded entry names.
pub fn hash_directory_with_excludes(root: &Path, exclude_names: &[&str]) -> Result<String> {
    if !root.is_dir() {
        return Err(AppError::not_found(format!(
            "Cannot hash non-existent directory: {}",
            root.display()
        )));
    }

    let mut entries: Vec<(String, PathBuf, bool)> = Vec::new();
    for entry in WalkDir::new(root)
        .follow_links(false)
        .into_iter()
        .filter_entry(|e| {
            if e.depth() == 0 {
                return true;
            }
            let name = e.file_name().to_string_lossy();
            !exclude_names.iter().any(|ex| *ex == name.as_ref())
        })
    {
        let entry = entry?;
        if entry.depth() == 0 {
            continue;
        }
        let is_symlink = entry.path_is_symlink();
        if !is_symlink && !entry.file_type().is_file() {
            continue;
        }
        let rel = entry
            .path()
            .strip_prefix(root)
            .map_err(|e| AppError::internal(format!("strip_prefix failed: {e}")))?;
        let rel_posix = to_posix_rel_path(rel);
        entries.push((rel_posix, entry.path().to_path_buf(), is_symlink));
    }

    entries.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));

    let mut hasher = Sha256::new();
    for (rel_posix, full_path, is_symlink) in entries {
        if is_symlink {
            let target = fs::read_link(&full_path)?;
            let target_str = target.to_string_lossy();
            hasher.update(b"L\0");
            hasher.update(rel_posix.as_bytes());
            hasher.update(b"\0");
            hasher.update((target_str.len() as u64).to_le_bytes());
            hasher.update(b"\0");
            hasher.update(target_str.as_bytes());
            hasher.update(b"\0");
        } else {
            let data = fs::read(&full_path)?;
            hasher.update(b"F\0");
            hasher.update(rel_posix.as_bytes());
            hasher.update(b"\0");
            hasher.update((data.len() as u64).to_le_bytes());
            hasher.update(b"\0");
            hasher.update(&data);
            hasher.update(b"\0");
        }
    }

    Ok(format!("sha256:{}", hex::encode(hasher.finalize())))
}

/// Lists sorted relative POSIX file/symlink paths inside `root`, filtering `exclude_names`.
pub fn list_relative_files(root: &Path, exclude_names: &[&str]) -> Result<Vec<String>> {
    if !root.is_dir() {
        return Err(AppError::not_found(format!(
            "Directory does not exist: {}",
            root.display()
        )));
    }
    let mut files = Vec::new();
    for entry in WalkDir::new(root)
        .follow_links(false)
        .into_iter()
        .filter_entry(|e| {
            if e.depth() == 0 {
                return true;
            }
            let name = e.file_name().to_string_lossy();
            !exclude_names.iter().any(|ex| *ex == name.as_ref())
        })
    {
        let entry = entry?;
        if entry.depth() == 0 {
            continue;
        }
        if entry.path_is_symlink() || entry.file_type().is_file() {
            let rel = entry
                .path()
                .strip_prefix(root)
                .map_err(|e| AppError::internal(format!("strip_prefix failed: {e}")))?;
            files.push(to_posix_rel_path(rel));
        }
    }
    files.sort();
    Ok(files)
}

pub(crate) fn to_posix_rel_path(rel: &Path) -> String {
    rel.components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn hash_is_deterministic_and_ignores_git_directory() {
        let dir_a = TempDir::new().unwrap();
        let dir_b = TempDir::new().unwrap();

        fs::create_dir_all(dir_a.path().join("references")).unwrap();
        fs::create_dir_all(dir_a.path().join(".git/objects")).unwrap();
        fs::write(dir_a.path().join("SKILL.md"), "# Skill\n").unwrap();
        fs::write(dir_a.path().join("references/a.md"), "alpha").unwrap();
        fs::write(dir_a.path().join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        fs::write(dir_a.path().join(".DS_Store"), "junk").unwrap();

        fs::create_dir_all(dir_b.path().join("references")).unwrap();
        fs::write(dir_b.path().join("references/a.md"), "alpha").unwrap();
        fs::write(dir_b.path().join("SKILL.md"), "# Skill\n").unwrap();

        let h_a = hash_directory(dir_a.path()).unwrap();
        let h_b = hash_directory(dir_b.path()).unwrap();
        assert_eq!(h_a, h_b);
        assert!(h_a.starts_with("sha256:"));
        assert_eq!(h_a.len(), "sha256:".len() + 64);

        // Changing content changes hash
        fs::write(dir_b.path().join("references/a.md"), "beta").unwrap();
        let h_c = hash_directory(dir_b.path()).unwrap();
        assert_ne!(h_a, h_c);
    }

    #[test]
    fn hash_single_file_dir_matches_hash_directory() {
        let dir = TempDir::new().unwrap();
        let body = "---\nname: skillscene\ndescription: test\n---\n# Body\n";
        fs::write(dir.path().join("SKILL.md"), body).unwrap();
        assert_eq!(
            hash_single_file_dir("SKILL.md", body.as_bytes()),
            hash_directory(dir.path()).unwrap()
        );
    }

    #[test]
    fn generates_distinct_64_hex_csrf_tokens() {
        let t1 = generate_csrf_token().unwrap();
        let t2 = generate_csrf_token().unwrap();
        assert_eq!(t1.len(), 64);
        assert_eq!(t2.len(), 64);
        assert!(t1.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(t1, t2);
    }
}
