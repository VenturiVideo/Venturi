//! Saving and loading the project in RON.

use crate::model::Project;
use std::fs::File;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

/// Names each save's temp file, so two saves of one project never share it.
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

/// Atomic: the file at `path` is either the previous project or the new one,
/// never a partial write, even if saving fails or the process dies midway.
/// Except where replacing the file is not allowed or would change who can
/// access it: there it is overwritten in place.
pub fn save_project(project: &Project, path: &Path) -> Result<(), PersistenceError> {
    save(project, path, overwrite)
}

/// Like `save_project`, but fails instead of overwriting in place: for
/// changes not worth putting the file at risk.
pub fn save_project_atomically(project: &Project, path: &Path) -> Result<(), PersistenceError> {
    save(
        project,
        path,
        |_, _| Err(ErrorKind::PermissionDenied.into()),
    )
}

/// `in_place` writes the file where it cannot be replaced.
fn save(
    project: &Project,
    path: &Path,
    in_place: fn(File, &[u8]) -> std::io::Result<()>,
) -> Result<(), PersistenceError> {
    let contents = ron::ser::to_string_pretty(project, ron::ser::PrettyConfig::default())?;
    let contents = contents.as_bytes();
    let target = resolve_links(path);
    // The rename needs only the folder's permission: this keeps a file
    // that forbids writing from being replaced.
    let existing = match std::fs::OpenOptions::new().write(true).open(&target) {
        Ok(file) => Some(file),
        Err(e) if e.kind() == ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
    };
    let dir = match target.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    };
    let (tmp, file) = match create_temp(dir, existing.is_some()) {
        Ok(created) => created,
        Err(e) => {
            return match existing {
                Some(existing) if e.kind() == ErrorKind::PermissionDenied => {
                    Ok(in_place(existing, contents)?)
                }
                _ => Err(e.into()),
            };
        }
    };
    if let Some(existing) = existing
        && !copy_access(&existing, &file)
    {
        drop(file);
        let _ = std::fs::remove_file(&tmp);
        return Ok(in_place(existing, contents)?);
    }
    let written = write_synced(file, contents).and_then(|()| std::fs::rename(&tmp, &target));
    if let Err(e) = written {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.into());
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
        // Bounded, whatever the length of the project's name.
        let tmp = dir.join(format!(
            ".vvproj-save.{}.{}.tmp",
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

/// Gives `to` the owner, group, ACL and mode of `from`; `false` if it could
/// not. Tells by the result: some filesystems refuse changes that would
/// change nothing.
#[cfg(unix)]
fn copy_access(from: &File, to: &File) -> bool {
    use std::os::unix::fs::{MetadataExt, fchown};
    let access = |file: &File| {
        let m = file.metadata()?;
        std::io::Result::Ok((m.uid(), m.gid(), m.mode(), acl(file)?))
    };
    let Ok(wanted) = access(from) else {
        return false;
    };
    let _ = fchown(to, Some(wanted.0), Some(wanted.1));
    set_acl(to, wanted.3.as_deref());
    if let Ok(metadata) = from.metadata() {
        let _ = to.set_permissions(metadata.permissions());
    }
    access(to).is_ok_and(|got| got == wanted)
}

#[cfg(not(unix))]
fn copy_access(_from: &File, _to: &File) -> bool {
    true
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

/// Writes over `file`, open at its start.
fn overwrite(mut file: File, contents: &[u8]) -> std::io::Result<()> {
    // The window and an agent can save at once: one after the other, or the
    // file would mix the two.
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
    let _guard = ONE_AT_A_TIME.lock();
    file.write_all(contents)?;
    file.set_len(contents.len() as u64)?;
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
