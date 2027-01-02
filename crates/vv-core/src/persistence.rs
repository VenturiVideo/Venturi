//! Saving and loading the project in RON, and the safe replacement of a file.

use crate::model::Project;
use std::fs::File;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Names each save's temp file, so two saves of one file never share it.
static SAVE: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, thiserror::Error)]
pub enum PersistenceError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("RON error: {0}")]
    Ron(#[from] ron::Error),
    #[error("RON error: {0}")]
    RonParse(#[from] ron::error::SpannedError),
    #[error("the project is already open in another Venturi")]
    AlreadyOpen,
}

pub fn save_project(project: &Project, path: &Path) -> Result<(), PersistenceError> {
    let contents = ron::ser::to_string_pretty(project, ron::ser::PrettyConfig::default())?;
    write_atomic(path, contents.as_bytes())?;
    Ok(())
}

/// Atomic: the file at `path` is either the previous one or the new one,
/// never a partial write, even if writing fails or the process dies midway.
pub fn write_atomic(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    let target = resolve_links(path);
    // The rename needs only the folder's permission: this keeps a file
    // that forbids writing from being replaced.
    let existing = match std::fs::OpenOptions::new().write(true).open(&target) {
        Ok(file) => Some(file),
        Err(e) if e.kind() == ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    let dir = match target.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    };
    let (tmp, file) = create_temp(dir, existing.is_some())?;
    #[cfg(unix)]
    if let Some(existing) = &existing {
        copy_access(existing, &file);
    }
    drop(existing);
    let written = write_synced(file, contents).and_then(|()| std::fs::rename(&tmp, &target));
    if let Err(e) = written {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    // Makes the rename itself survive a crash; best effort.
    #[cfg(unix)]
    if let Ok(dir) = File::open(dir) {
        let _ = dir.sync_all();
    }
    Ok(())
}

/// The file `path` leads to through its symlinks, existing or not: replacing
/// a symlink would detach it from its target.
pub fn resolve_links(path: &Path) -> PathBuf {
    let mut resolved = path.to_path_buf();
    // Past this many hops it is a loop: the OS gives up there too.
    for _ in 0..40 {
        let Ok(next) = std::fs::read_link(&resolved) else {
            break;
        };
        resolved = resolved.with_file_name("").join(next);
    }
    resolved
}

/// A new file in `dir`, readable only by the user if `private`.
fn create_temp(dir: &Path, private: bool) -> std::io::Result<(PathBuf, File)> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    if private {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    #[cfg(not(unix))]
    let _ = private;
    loop {
        // Bounded, whatever the length of the file's name.
        let tmp = dir.join(format!(
            ".venturi-save.{}.{}.tmp",
            std::process::id(),
            SAVE.fetch_add(1, Ordering::Relaxed)
        ));
        match options.open(&tmp) {
            // Left by a crashed process with the same id.
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            opened => return opened.map(|file| (tmp, file)),
        }
    }
}

/// Gives `to`, still private, the owner, group, ACL and mode of `from`. What
/// cannot be kept narrows who can access it, never widens it.
#[cfg(unix)]
fn copy_access(from: &File, to: &File) {
    use std::os::unix::fs::{MetadataExt, PermissionsExt, fchown};
    let Ok(wanted) = from.metadata() else {
        return;
    };
    // Apart: only root can give a file away, a user can change its group.
    let _ = fchown(to, None, Some(wanted.gid()));
    let _ = fchown(to, Some(wanted.uid()), None);
    let group_kept = to.metadata().is_ok_and(|m| m.gid() == wanted.gid());
    let acl_kept = match acl(from) {
        // The entry for the group would apply to another one.
        Ok(Some(_)) if !group_kept => false,
        Ok(wanted) => {
            set_acl(to, wanted.as_deref());
            acl(to).is_ok_and(|got| got == wanted)
        }
        Err(_) => false,
    };
    if !acl_kept {
        set_acl(to, None);
    }
    let mode = mode_to_give(wanted.mode(), group_kept, acl_kept);
    let _ = to.set_permissions(std::fs::Permissions::from_mode(mode));
}

#[cfg(unix)]
fn mode_to_give(mode: u32, group_kept: bool, acl_kept: bool) -> u32 {
    if !acl_kept {
        return mode & 0o700;
    }
    if group_kept {
        return mode;
    }
    // The old group now counts as others, and some others as the group.
    let both = (mode >> 3) & mode & 0o7;
    (mode & 0o700) | (both << 3) | both
}

#[cfg(target_os = "linux")]
const ACL: &str = "system.posix_acl_access";

#[cfg(target_os = "linux")]
fn acl(file: &File) -> std::io::Result<Option<Vec<u8>>> {
    match xattr::FileExt::get_xattr(file, ACL) {
        Err(e) if e.kind() == ErrorKind::Unsupported => Ok(None),
        acl => acl,
    }
}

/// Without an `acl`, removes the one inherited from the folder.
#[cfg(target_os = "linux")]
fn set_acl(file: &File, acl: Option<&[u8]>) {
    use xattr::FileExt;
    let _ = match acl {
        Some(acl) => file.set_xattr(ACL, acl),
        None => file.remove_xattr(ACL),
    };
}

#[cfg(all(unix, not(target_os = "linux")))]
fn acl(_file: &File) -> std::io::Result<Option<Vec<u8>>> {
    Ok(None)
}

#[cfg(all(unix, not(target_os = "linux")))]
fn set_acl(_file: &File, _acl: Option<&[u8]>) {}

fn write_synced(mut file: File, contents: &[u8]) -> std::io::Result<()> {
    file.write_all(contents)?;
    file.sync_all()
}

pub fn load_project(path: &Path) -> Result<Project, PersistenceError> {
    let contents = std::fs::read_to_string(path)?;
    let mut project: Project = ron::from_str(&contents)?;
    // `Clip::rate` is derived from the fps: recomputing it here fixes
    // projects saved before the field existed (clips at an fps different
    // from the timeline's, out of sync).
    project.refresh_clip_rates();
    Ok(project)
}

#[cfg(test)]
#[path = "tests/persistence.rs"]
mod tests;
