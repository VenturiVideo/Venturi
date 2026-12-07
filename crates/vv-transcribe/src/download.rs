//! The weights of each language, downloaded once from Hugging Face.

use std::fs;
use std::io::{Read, Write};
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use sha2::{Digest, Sha256};

use crate::languages::Language;

/// Where the weights of `language` are, or go, in `dir`.
pub fn weights_path(dir: &Path, language: &Language) -> PathBuf {
    dir.join(language.weights_file_name())
}

/// The file is only renamed into place once its hash checks out, so its
/// size is enough to tell it is complete.
pub fn weights_present(dir: &Path, language: &Language) -> bool {
    fs::metadata(weights_path(dir, language)).is_ok_and(|m| m.len() == language.size)
}

/// The partial files of downloads that a quit or a crash left behind: no
/// longer locked by their download, nor written for a while.
fn remove_abandoned_partials(dir: &Path, language: &Language) {
    let prefix = format!("{}.", language.repo);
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

pub fn remove_weights(dir: &Path, language: &Language) -> Result<(), String> {
    remove_abandoned_partials(dir, language);
    let path = weights_path(dir, language);
    match fs::remove_file(&path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(format!("{}: {e}", path.display()))
        }
        _ => Ok(()),
    }
}

/// Downloads the weights of `language` into `dir` unless they are there;
/// `on_progress(bytes, total)` can stop the download.
pub fn ensure_weights(
    dir: &Path,
    language: &Language,
    mut on_progress: impl FnMut(u64, u64) -> ControlFlow<()>,
) -> Result<PathBuf, String> {
    let path = weights_path(dir, language);
    remove_abandoned_partials(dir, language);
    if weights_present(dir, language) {
        return Ok(path);
    }
    fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    // Only this call writes it: another download of the same language (the
    // app and an MCP server, say) cannot change the bytes being checked.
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
            .get(&language.weights_url())
            .call()
            .map_err(|e| format!("downloading the transcription model: {e}"))?;
        let mut body = response.into_body().into_reader();
        let mut file = fs::File::create(&partial).map_err(|e| e.to_string())?;
        // Tells `remove_abandoned_partials` the file is not abandoned.
        file.lock().map_err(|e| e.to_string())?;
        let mut hasher = Sha256::new();
        let mut buffer = vec![0u8; 1 << 20];
        let mut done = 0u64;
        loop {
            let read = body.read(&mut buffer).map_err(|e| e.to_string())?;
            if read == 0 {
                break;
            }
            hasher.update(&buffer[..read]);
            file.write_all(&buffer[..read]).map_err(|e| e.to_string())?;
            done += read as u64;
            if on_progress(done, language.size).is_break() {
                return Err("cancelled".to_string());
            }
        }
        file.sync_all().map_err(|e| e.to_string())?;
        let hash: String = hasher
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        if done != language.size || hash != language.sha256 {
            return Err(format!(
                "the transcription model downloaded is corrupt ({done} bytes, sha256 {hash})"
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
