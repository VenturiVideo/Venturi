//! The weights of each language, downloaded once from Hugging Face.

use std::fs;
use std::io::{Read, Write};
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};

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

pub fn remove_weights(dir: &Path, language: &Language) -> Result<(), String> {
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
    if weights_present(dir, language) {
        return Ok(path);
    }
    fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let partial = path.with_extension("part");
    let result = (|| {
        let response = ureq::get(&language.weights_url())
            .call()
            .map_err(|e| format!("downloading the transcription model: {e}"))?;
        let mut body = response.into_body().into_reader();
        let mut file = fs::File::create(&partial).map_err(|e| e.to_string())?;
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
