use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};

use fs2::FileExt;

use crate::error::Result;

/// Cross-process advisory file lock guard powered by `fs2`.
#[derive(Debug)]
pub struct ProcessLock {
    file: File,
    path: PathBuf,
}

impl ProcessLock {
    fn open_lock_file(lock_path: &Path) -> Result<File> {
        if let Some(parent) = lock_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(lock_path)?;
        Ok(file)
    }

    /// Blocks until an exclusive cross-process lock is acquired.
    pub fn acquire_exclusive(lock_path: &Path) -> Result<Self> {
        let file = Self::open_lock_file(lock_path)?;
        file.lock_exclusive()?;
        Ok(Self {
            file,
            path: lock_path.to_path_buf(),
        })
    }

    /// Attempts to acquire an exclusive lock without blocking. Returns `Ok(None)` if contended.
    pub fn try_acquire_exclusive(lock_path: &Path) -> Result<Option<Self>> {
        let file = Self::open_lock_file(lock_path)?;
        match file.try_lock_exclusive() {
            Ok(()) => Ok(Some(Self {
                file,
                path: lock_path.to_path_buf(),
            })),
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => Ok(None),
            #[cfg(unix)]
            Err(err) if err.raw_os_error() == Some(35) || err.raw_os_error() == Some(11) => {
                // EAGAIN / EWOULDBLOCK on macOS (35) and Linux (11)
                Ok(None)
            }
            Err(err) => Err(err.into()),
        }
    }

    /// Blocks until a shared (reader) cross-process lock is acquired.
    pub fn acquire_shared(lock_path: &Path) -> Result<Self> {
        let file = Self::open_lock_file(lock_path)?;
        file.lock_shared()?;
        Ok(Self {
            file,
            path: lock_path.to_path_buf(),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for ProcessLock {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn exclusive_lock_blocks_second_try_and_releases_on_drop() {
        let tmp = TempDir::new().unwrap();
        let lock_path = tmp.path().join(".skillscene.lock");

        let guard1 = ProcessLock::acquire_exclusive(&lock_path).unwrap();
        assert_eq!(guard1.path(), lock_path.as_path());

        let attempt = ProcessLock::try_acquire_exclusive(&lock_path).unwrap();
        assert!(attempt.is_none());

        drop(guard1);

        let guard2 = ProcessLock::try_acquire_exclusive(&lock_path).unwrap();
        assert!(guard2.is_some());
    }
}
