//! The Parakeet model: five files downloaded once from Hugging Face, into
//! their own folder under the models dir.

use std::fs;
use std::ops::ControlFlow;
use std::path::Path;

use crate::download::{ensure_file, present, remove_abandoned_partials_of};

/// The folder the model goes in, next to the CTC weights.
pub const MODEL_DIR: &str = "parakeet-tdt-0.6b-v3";

/// Pinned to the revision the hashes below are of.
const REVISION: &str = "8f23f0c03c8761650bdb5b40aaf3e40d2c15f1ce";

const REPO: &str = "istupakov/parakeet-tdt-0.6b-v3-onnx";

/// `(file, size, sha256)`, in download order.
const FILES: [(&str, u64, &str); 5] = [
    (
        "nemo128.onnx",
        139_764,
        "a9fde1486ebfcc08f328d75ad4610c67835fea58c73ba57e3209a6f6cf019e9f",
    ),
    (
        "encoder-model.onnx",
        41_770_866,
        "98a74b21b4cc0017c1e7030319a4a96f4a9506e50f0708f3a516d02a77c96bb1",
    ),
    (
        "encoder-model.onnx.data",
        2_435_420_160,
        "9a22d372c51455c34f13405da2520baefb7125bd16981397561423ed32d24f36",
    ),
    (
        "decoder_joint-model.onnx",
        72_520_893,
        "e978ddf6688527182c10fde2eb4b83068421648985ef23f7a86be732be8706c1",
    ),
    (
        "vocab.txt",
        93_939,
        "d58544679ea4bc6ac563d1f545eb7d474bd6cfa467f0a6e2c1dc1c7d37e3c35d",
    ),
];

/// Every byte of the five files: what `install` reports progress over.
pub const TOTAL_SIZE: u64 = 2_549_945_622;

/// Whether all five files are there with their sizes.
pub fn installed(dir: &Path) -> bool {
    FILES
        .iter()
        .all(|(file, size, _)| present(dir, file, *size))
}

/// The partials of any of the five files.
fn remove_partials(dir: &Path) {
    for (file, _, _) in FILES {
        remove_abandoned_partials_of(dir, file);
    }
}

/// Downloads the missing files one after another into `dir`;
/// `on_progress(done, total)` runs over the total of all five and can stop
/// the download.
pub fn install(
    dir: &Path,
    mut on_progress: impl FnMut(u64, u64) -> ControlFlow<()>,
) -> Result<(), String> {
    remove_partials(dir);
    let mut before = 0u64;
    for (file, size, sha256) in FILES {
        let before_this = before;
        before += size;
        if present(dir, file, size) {
            continue;
        }
        let url = format!("https://huggingface.co/{REPO}/resolve/{REVISION}/{file}");
        ensure_file(dir, file, &url, size, sha256, |bytes, _| {
            on_progress(before_this + bytes, TOTAL_SIZE)
        })?;
    }
    Ok(())
}

/// Deletes the five files and their partials.
pub fn uninstall(dir: &Path) -> Result<(), String> {
    remove_partials(dir);
    for (file, _, _) in FILES {
        match fs::remove_file(dir.join(file)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                return Err(format!("{}: {e}", dir.join(file).display()));
            }
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "tests/parakeet_download.rs"]
mod tests;
