//! Keeps a project from being open twice, where one save would overwrite
//! the other's.

use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use vv_core::PersistenceError;

/// Released when the last clone goes. Empty where the folder does not allow
/// a lock: not being able to lock never stops the user from working.
#[derive(Clone, Default)]
pub struct ProjectLock(Option<Arc<Held>>);

/// The lock is the system's, so one left by a crash does not count. It is not
/// on the project file, which a save may replace with another.
struct Held {
    project: PathBuf,
    lock_path: PathBuf,
    file: File,
}

impl Drop for Held {
    fn drop(&mut self) {
        // Still locked here: no other Venturi can be relying on this file.
        if is_lock_file(&self.file, &self.lock_path) {
            let _ = std::fs::remove_file(&self.lock_path);
        }
    }
}

impl ProjectLock {
    /// Both are the lock of one file.
    pub(crate) fn is_same(&self, other: &Self) -> bool {
        matches!((&self.0, &other.0), (Some(a), Some(b)) if Arc::ptr_eq(a, b))
    }

    /// `current` is returned again if it is already the lock of `path`.
    pub(crate) fn acquire(path: &Path, current: &Self) -> Result<Self, PersistenceError> {
        let Some(project) = real_path(path) else {
            return Ok(Self::default());
        };
        if current.0.as_ref().is_some_and(|h| h.project == project) {
            return Ok(current.clone());
        }
        let Some(name) = project.file_name() else {
            return Ok(Self::default());
        };
        // LibreOffice's naming, which Nextcloud does not sync.
        let lock_path = project.with_file_name(format!(".~lock.{}#", name.to_string_lossy()));
        // Bounded for filesystems whose file identities are not stable.
        for _ in 0..10 {
            // Never written to: it could be a symlink to some other file.
            let Ok(file) = OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(false)
                .open(&lock_path)
            else {
                return Ok(Self::default());
            };
            match file.try_lock() {
                Ok(()) => {}
                Err(TryLockError::WouldBlock) => return Err(PersistenceError::AlreadyOpen),
                Err(TryLockError::Error(_)) => return Ok(Self::default()),
            }
            // Its previous owner may have removed it before we locked it.
            if !is_file_at(&file, &lock_path) {
                continue;
            }
            return Ok(Self(Some(Arc::new(Held {
                project,
                lock_path,
                file,
            }))));
        }
        Ok(Self::default())
    }
}

/// Both lead to one file, whether or not it can be locked.
pub(crate) fn same_file(a: &Path, b: &Path) -> bool {
    a == b || real_path(a).is_some_and(|a| real_path(b) == Some(a))
}

/// `path` without symlinks, even if the file does not exist yet.
fn real_path(path: &Path) -> Option<PathBuf> {
    let path = vv_core::resolve_links(path);
    let dir = match path.parent()? {
        dir if dir.as_os_str().is_empty() => Path::new("."),
        dir => dir,
    };
    Some(dir.canonicalize().ok()?.join(path.file_name()?))
}

/// `path` is still `file` and not something else in its place. Ours are
/// empty: one with content was somebody's before we locked it.
fn is_lock_file(file: &File, path: &Path) -> bool {
    file.metadata().is_ok_and(|m| m.len() == 0)
        && std::fs::symlink_metadata(path).is_ok_and(|m| m.is_file())
        && is_file_at(file, path)
}

#[cfg(unix)]
fn is_file_at(file: &File, path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (file.metadata(), std::fs::metadata(path)) {
        (Ok(a), Ok(b)) => (a.dev(), a.ino()) == (b.dev(), b.ino()),
        _ => false,
    }
}

#[cfg(not(unix))]
fn is_file_at(_file: &File, _path: &Path) -> bool {
    true
}

#[cfg(test)]
#[path = "tests/project_lock.rs"]
mod tests;
