use std::sync::atomic::{AtomicU64, Ordering};

use super::*;

/// A directory unique to this run, removed on drop: a panic leaves nothing
/// behind, and a name collision takes the next name rather than reusing a
/// stale directory.
struct TestDir(std::path::PathBuf);

impl TestDir {
    fn new() -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let parent = std::env::temp_dir();
        fs::create_dir_all(&parent).unwrap();
        let base = format!(
            "vv-parakeet-{}-{}-{}",
            std::process::id(),
            nanos,
            SEQ.fetch_add(1, Ordering::Relaxed)
        );
        // `create_dir_all` would accept an existing directory, and the drop
        // would then delete stale files: retry the next free name instead.
        let mut dir = parent.join(&base);
        let mut attempt = 0;
        loop {
            match fs::create_dir(&dir) {
                Ok(()) => return TestDir(dir),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    attempt += 1;
                    dir = parent.join(format!("{base}-{attempt}"));
                }
                Err(e) => panic!("{}: {e}", dir.display()),
            }
        }
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl std::ops::Deref for TestDir {
    type Target = std::path::Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

#[test]
fn the_sizes_add_up_to_the_total() {
    let sum: u64 = FILES.iter().map(|(_, size, _)| size).sum();
    assert_eq!(sum, TOTAL_SIZE);
}

#[test]
fn the_files_are_the_five_the_model_needs() {
    let names: Vec<_> = FILES.iter().map(|(file, _, _)| *file).collect();
    assert_eq!(
        names,
        [
            "nemo128.onnx",
            "encoder-model.onnx",
            "encoder-model.onnx.data",
            "decoder_joint-model.onnx",
            "vocab.txt",
        ]
    );
}

#[test]
fn installed_checks_the_five_files_and_sizes() {
    let dir = TestDir::new();
    assert!(!installed(&dir));
    for (n, (file, size, _)) in FILES.iter().enumerate() {
        // Sparse: only the length matters to `installed`.
        let file = fs::File::options()
            .write(true)
            .create_new(true)
            .open(dir.join(file))
            .unwrap();
        file.set_len(*size).unwrap();
        assert_eq!(
            installed(&dir),
            n + 1 == FILES.len(),
            "{file:?} after {} files",
            n + 1
        );
    }
    // A truncated file is not installed.
    fs::write(dir.join("vocab.txt"), vec![0u8; 10]).unwrap();
    assert!(!installed(&dir));
}
