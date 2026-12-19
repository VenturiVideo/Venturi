use super::webgpu::library_in;

#[test]
fn a_missing_library_is_an_error_that_names_it() {
    let dir = std::env::temp_dir().join(format!("vv-ort-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let error = library_in(&dir, "onnxruntime").unwrap_err();
    assert!(error.contains("onnxruntime"), "{error}");

    let file = format!(
        "{}onnxruntime{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX
    );
    std::fs::write(dir.join(&file), "").unwrap();
    let found = library_in(&dir, "onnxruntime");
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(found, Ok(dir.join(file)));
}
