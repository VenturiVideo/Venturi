//! Saving and loading the project in RON.

use crate::model::Project;
use std::io::Write;
use std::path::{Path, PathBuf};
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
}

/// Atomic: the file at `path` is either the previous project or the new one,
/// never a partial write, even if saving fails or the process dies midway.
pub fn save_project(project: &Project, path: &Path) -> Result<(), PersistenceError> {
    let contents = ron::ser::to_string_pretty(project, ron::ser::PrettyConfig::default())?;
    // Never replace a loadable project with one that would not load.
    ron::from_str::<Project>(&contents)?;
    // Replacing a symlink would detach it from the file it points to.
    let target = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let tmp = temp_path(&target);
    let written = write_synced(&tmp, contents.as_bytes(), &target)
        .and_then(|()| std::fs::rename(&tmp, &target));
    if let Err(e) = written {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.into());
    }
    // Makes the rename itself survive a crash; best effort.
    #[cfg(unix)]
    if let Some(dir) = target
        .parent()
        .and_then(|dir| std::fs::File::open(dir).ok())
    {
        let _ = dir.sync_all();
    }
    Ok(())
}

/// Next to `target`, so the rename stays on one filesystem.
fn temp_path(target: &Path) -> PathBuf {
    let name = target.file_name().unwrap_or_default().to_string_lossy();
    target.with_file_name(format!(
        ".{name}.{}.{}.tmp",
        std::process::id(),
        SAVE.fetch_add(1, Ordering::Relaxed)
    ))
}

fn write_synced(tmp: &Path, contents: &[u8], target: &Path) -> std::io::Result<()> {
    let mut file = std::fs::File::create_new(tmp)?;
    file.write_all(contents)?;
    if let Ok(meta) = std::fs::metadata(target) {
        file.set_permissions(meta.permissions())?;
    }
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
