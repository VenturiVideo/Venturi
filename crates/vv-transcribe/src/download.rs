//! The weights, downloaded once from Hugging Face.

use std::fs;
use std::io::{Read, Write};
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

pub struct Weights {
    pub url: &'static str,
    pub file_name: &'static str,
    pub size: u64,
    pub sha256: &'static str,
}

/// refs/pr/1 of the model, the only revision with a safetensors file.
pub const WEIGHTS: Weights = Weights {
    url: "https://huggingface.co/jonatasgrosman/wav2vec2-large-xlsr-53-italian/resolve/de6aed5a086b6713798c76a93bc53c73ca1e02b6/model.safetensors",
    file_name: "wav2vec2-large-xlsr-53-italian.safetensors",
    size: 1_261_987_832,
    sha256: "775e0eb418da3cba91a0ba3b499b22448b784c604c571bfeefe2c2a73c6bd6f5",
};

/// Where the weights are, or go, in `dir`.
pub fn weights_path(dir: &Path) -> PathBuf {
    dir.join(WEIGHTS.file_name)
}

/// The file is only renamed into place once its hash checks out, so its
/// size is enough to tell it is complete.
pub fn weights_present(dir: &Path) -> bool {
    fs::metadata(weights_path(dir)).is_ok_and(|m| m.len() == WEIGHTS.size)
}

/// Downloads the weights into `dir` unless they are there;
/// `on_progress(bytes, total)` can stop the download.
pub fn ensure_weights(
    dir: &Path,
    mut on_progress: impl FnMut(u64, u64) -> ControlFlow<()>,
) -> Result<PathBuf, String> {
    let path = weights_path(dir);
    if weights_present(dir) {
        return Ok(path);
    }
    fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let partial = path.with_extension("part");
    let result = (|| {
        let response = ureq::get(WEIGHTS.url)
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
            if on_progress(done, WEIGHTS.size).is_break() {
                return Err("cancelled".to_string());
            }
        }
        file.sync_all().map_err(|e| e.to_string())?;
        let hash: String = hasher
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        if done != WEIGHTS.size || hash != WEIGHTS.sha256 {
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
