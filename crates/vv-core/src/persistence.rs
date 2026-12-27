//! Saving and loading the project in RON, and the safe replacement of a file.

use crate::model::Project;
use std::io::Write;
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
    match std::fs::OpenOptions::new().write(true).open(&target) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let dir = match target.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    };
    // Bounded, whatever the length of the file's name.
    let tmp = dir.join(format!(
        ".venturi-save.{}.{}.tmp",
        std::process::id(),
        SAVE.fetch_add(1, Ordering::Relaxed)
    ));
    let written =
        write_synced(&tmp, contents, &target).and_then(|()| std::fs::rename(&tmp, &target));
    if let Err(e) = written {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    // Makes the rename itself survive a crash; best effort.
    #[cfg(unix)]
    if let Ok(dir) = std::fs::File::open(dir) {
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

/// Never readable by more than the file it replaces, even while written.
fn write_synced(tmp: &Path, contents: &[u8], target: &Path) -> std::io::Result<()> {
    let permissions = std::fs::metadata(target).map(|m| m.permissions()).ok();
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        options.mode(permissions.as_ref().map_or(0o666, |p| p.mode()));
    }
    let mut file = options.open(tmp)?;
    if let Some(permissions) = permissions {
        file.set_permissions(permissions)?;
    }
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
