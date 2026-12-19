use std::path::Path;

use super::webgpu::{default_dir, library_in};

#[test]
fn installs_and_cargo_builds_find_the_libraries() {
    for (exe, dir) in [
        ("/usr/bin/venturi", "/usr/bin/../lib/venturi"),
        ("/t/release/vv-app", "/t/release/../lib/venturi"),
        ("/t/release/examples/e", "/t/release/../lib/venturi"),
        ("/t/debug/deps/test-1", "/t/debug/../lib/venturi"),
    ] {
        assert_eq!(default_dir(Path::new(exe)), Path::new(dir), "{exe}");
    }
}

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
