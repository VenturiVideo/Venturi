use super::*;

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
    let dir = std::env::temp_dir().join(format!("vv-parakeet-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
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
    fs::remove_dir_all(&dir).unwrap();
}
