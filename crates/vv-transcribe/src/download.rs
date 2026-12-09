//! The weights and language model of each language, downloaded once from
//! Hugging Face.

use std::fs;
use std::io::{Read, Write};
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use sha2::{Digest, Sha256};

/// A file downloaded once and checked against its hash.
pub struct Remote {
    pub url: String,
    pub file_name: String,
    pub size: u64,
    pub sha256: &'static str,
}

/// Where `file` is, or goes, in `dir`.
pub fn path(dir: &Path, file: &Remote) -> PathBuf {
    dir.join(&file.file_name)
}

/// The file is only renamed into place once its hash checks out, so its
/// size is enough to tell it is complete.
pub fn present(dir: &Path, file: &Remote) -> bool {
    fs::metadata(path(dir, file)).is_ok_and(|m| m.len() == file.size)
}

/// The partial files of downloads that a quit or a crash left behind: no
/// longer locked by their download, nor written for a while.
fn remove_abandoned_partials(dir: &Path, file: &Remote) {
    let stem = Path::new(&file.file_name).file_stem().unwrap_or_default();
    let prefix = format!("{}.", stem.to_string_lossy());
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !(name.starts_with(&prefix) && name.ends_with(".part")) {
            continue;
        }
        let idle = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|at| at.elapsed().ok())
            .is_some_and(|idle| idle > Duration::from_secs(300));
        let unlocked = fs::File::open(entry.path()).is_ok_and(|f| f.try_lock().is_ok());
        if idle && unlocked {
            let _ = fs::remove_file(entry.path());
        }
    }
}

pub fn remove(dir: &Path, file: &Remote) -> Result<(), String> {
    remove_abandoned_partials(dir, file);
    let path = path(dir, file);
    match fs::remove_file(&path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(format!("{}: {e}", path.display()))
        }
        _ => Ok(()),
    }
}

/// Downloads `file` into `dir` unless it is there; `on_progress(bytes,
/// total)` can stop the download.
pub fn ensure(
    dir: &Path,
    file: &Remote,
    mut on_progress: impl FnMut(u64, u64) -> ControlFlow<()>,
) -> Result<PathBuf, String> {
    let path = path(dir, file);
    remove_abandoned_partials(dir, file);
    if present(dir, file) {
        return Ok(path);
    }
    fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    // Only this call writes it: another download of the same file (the app
    // and an MCP server, say) cannot change the bytes being checked.
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let partial = path.with_extension(format!(
        "{}-{}.part",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let result = (|| {
        // Bounds a stalled transfer, not a slow one: no total limit.
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_connect(Some(Duration::from_secs(30)))
            .timeout_per_read(Some(Duration::from_secs(60)))
            .build()
            .into();
        let response = agent
            .get(&file.url)
            .call()
            .map_err(|e| format!("downloading {}: {e}", file.file_name))?;
        let mut body = response.into_body().into_reader();
        let mut out = fs::File::create(&partial).map_err(|e| e.to_string())?;
        // Tells `remove_abandoned_partials` the file is not abandoned.
        out.lock().map_err(|e| e.to_string())?;
        let mut hasher = Sha256::new();
        let mut buffer = vec![0u8; 1 << 20];
        let mut done = 0u64;
        loop {
            let read = body.read(&mut buffer).map_err(|e| e.to_string())?;
            if read == 0 {
                break;
            }
            hasher.update(&buffer[..read]);
            out.write_all(&buffer[..read]).map_err(|e| e.to_string())?;
            done += read as u64;
            if on_progress(done, file.size).is_break() {
                return Err("cancelled".to_string());
            }
        }
        out.sync_all().map_err(|e| e.to_string())?;
        let hash: String = hasher
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        if done != file.size || hash != file.sha256 {
            return Err(format!(
                "{} downloaded is corrupt ({done} bytes, sha256 {hash})",
                file.file_name
            ));
        }
        fs::rename(&partial, &path).map_err(|e| e.to_string())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&partial);
    }
    result.map(|()| path)
}

#[cfg(test)]
#[path = "tests/download.rs"]
mod tests;
