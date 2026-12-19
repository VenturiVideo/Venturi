//! The caches on disk: `$XDG_CACHE_HOME/venturi/<name>` unless the user
//! moved one to a folder of their choice. The speech models live there too,
//! but are managed with the transcription languages.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::RwLock;

pub const NAMES: [&str; 4] = ["proxies", "waveforms", "levels", "transcripts"];

/// Owns a custom folder: clearing never empties one a cache did not adopt.
const MARKER: &str = ".venturi-cache";

static CUSTOM_DIRS: RwLock<BTreeMap<String, PathBuf>> = RwLock::new(BTreeMap::new());

/// `$XDG_CACHE_HOME/venturi/<name>` (or `~/.cache/...`, or the system temp
/// dir without `HOME`).
pub fn default_dir(name: &str) -> PathBuf {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
        .unwrap_or_else(std::env::temp_dir);
    base.join("venturi").join(name)
}

pub fn dir(name: &str) -> PathBuf {
    CUSTOM_DIRS
        .read()
        .unwrap()
        .get(name)
        .cloned()
        .unwrap_or_else(|| default_dir(name))
}

/// `None` goes back to the default folder.
pub fn set_dir(name: &str, dir: Option<PathBuf>) {
    let mut dirs = CUSTOM_DIRS.write().unwrap();
    match dir.filter(|d| *d != default_dir(name)) {
        Some(dir) => dirs.insert(name.to_owned(), dir),
        None => dirs.remove(name),
    };
}

#[derive(Debug, thiserror::Error)]
pub enum AdoptError {
    #[error("the folder is not empty")]
    NotEmpty,
    /// Is, holds or is inside the folder of that cache: clearing one would
    /// delete the other.
    #[error("the folder overlaps the {0} cache")]
    OtherCache(String),
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// Makes `dir` fit to hold cache `name`: it must be empty, or already be
/// that cache's.
pub fn adopt(name: &str, dir: &Path) -> Result<(), AdoptError> {
    if dir == default_dir(name) {
        return Ok(());
    }
    // `..` under a folder not made yet would escape the overlap check.
    if dir
        .components()
        .any(|c| c == std::path::Component::ParentDir)
    {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "the path contains ..").into());
    }
    check_overlap(name, dir)?;
    std::fs::create_dir_all(dir)?;
    if let Some(owner) = owner(dir) {
        return if owner == name {
            Ok(())
        } else {
            Err(AdoptError::OtherCache(owner))
        };
    }
    if std::fs::read_dir(dir)?.next().is_some() {
        return Err(AdoptError::NotEmpty);
    }
    std::fs::write(dir.join(MARKER), name)?;
    Ok(())
}

fn check_overlap(name: &str, dir: &Path) -> Result<(), AdoptError> {
    let resolved = resolve(dir);
    let overlaps = |other: &Path| {
        let other = resolve(other);
        resolved.starts_with(&other) || other.starts_with(&resolved)
    };
    // The speech models are not cleared here, but clearing a cache must not
    // reach them either.
    if let Some(other) = NAMES.into_iter().chain(["models"]).find(|&other| {
        other != name && (overlaps(&default_dir(other)) || overlaps(&self::dir(other)))
    }) {
        return Err(AdoptError::OtherCache(other.to_owned()));
    }
    Ok(())
}

/// Symlinks followed up to the deepest part that exists, so a folder not
/// made yet compares like the others.
fn resolve(path: &Path) -> PathBuf {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let mut existing = absolute.as_path();
    let mut missing = Vec::new();
    loop {
        if let Ok(real) = existing.canonicalize() {
            return missing.iter().rev().fold(real, |p, part| p.join(part));
        }
        match (existing.parent(), existing.file_name()) {
            (Some(parent), Some(part)) => {
                missing.push(part);
                existing = parent;
            }
            _ => return absolute,
        }
    }
}

fn owner(dir: &Path) -> Option<String> {
    std::fs::read_to_string(dir.join(MARKER))
        .ok()
        .map(|s| s.trim().to_owned())
}

/// Bytes of the files under `dir`, symlinks not followed.
pub fn size_of(dir: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .map(|entry| match entry.metadata() {
            Ok(meta) if meta.is_dir() => size_of(&entry.path()),
            Ok(meta) => meta.len(),
            Err(_) => 0,
        })
        .sum()
}

/// Deletes what cache `name` holds in `dir`; the folder itself stays.
pub fn clear(name: &str, dir: &Path) -> io::Result<()> {
    let entries = match std::fs::read_dir(dir) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        entries => entries?,
    };
    // A folder or its neighbours may have been redirected since adoption.
    check_overlap(name, dir).map_err(io::Error::other)?;
    let owned = match std::fs::read_to_string(dir.join(MARKER)) {
        Ok(marker) => marker.trim() == name,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            dir == default_dir(name) && !dir.symlink_metadata()?.is_symlink()
        }
        Err(e) => return Err(e),
    };
    if !owned {
        return Err(io::Error::other(format!(
            "{} is not the {name} cache",
            dir.display()
        )));
    }
    // Goes on past a failure: the rest is still freed.
    let mut first_error = None;
    for entry in entries {
        let result = entry.and_then(|entry| {
            if entry.file_name() == MARKER {
                return Ok(());
            }
            if entry.file_type()?.is_dir() {
                std::fs::remove_dir_all(entry.path())
            } else {
                std::fs::remove_file(entry.path())
            }
        });
        if let Err(e) = result {
            first_error.get_or_insert(e);
        }
    }
    first_error.map_or(Ok(()), Err)
}

#[cfg(test)]
#[path = "tests/disk_cache.rs"]
mod tests;
