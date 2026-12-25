use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use crate::bundle::ARCH_DIRS;

const BUNDLE: &str = "VvFixture";

/// The fixture plugins as a `.ofx.bundle`, built once per process.
pub fn fixture_bundle() -> PathBuf {
    static BUNDLE_PATH: OnceLock<PathBuf> = OnceLock::new();
    BUNDLE_PATH.get_or_init(build_bundle).clone()
}

/// Where the fixture is built: the cargo target dir.
fn target_dir() -> PathBuf {
    std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target"))
}

fn build_bundle() -> PathBuf {
    let target = target_dir();
    // Own target dir: the outer cargo holds the lock on the shared one while tests run.
    let output = Command::new(env!("CARGO"))
        .args(["build", "-p", "vv-ofx-fixture", "--message-format=json"])
        .arg("--target-dir")
        .arg(target.join("fixture"))
        .output()
        .expect("failed to run cargo");
    assert!(
        output.status.success(),
        "building vv-ofx-fixture failed:\n{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let cdylib = cdylib_path(&String::from_utf8_lossy(&output.stdout)).unwrap_or_else(|| {
        panic!(
            "no cdylib in cargo output:\n{}",
            String::from_utf8_lossy(&output.stdout)
        )
    });

    // Cargo re-uplifts target/<profile>/ on every build, briefly removing the file a concurrent copy reads.
    let cdylib = deps_artifact(&cdylib);

    // One bundle per target dir (removed by `cargo clean`). Every process writes the same
    // bytes to its own temp file and renames it over the binary, so readers never see a
    // partial file and a library already loaded keeps its old inode.
    let root = target.join("fixture").join("bundle");
    let bundle = root.join(format!("{BUNDLE}.ofx.bundle"));
    let arch = ARCH_DIRS.first().copied().expect("host has an arch dir");
    let bin_dir = bundle.join("Contents").join(arch);
    std::fs::create_dir_all(&bin_dir).expect("create bundle dir");
    let file = bin_dir.join(format!("{BUNDLE}.ofx"));

    // Windows refuses to rename over a library that is already loaded, so an install that
    // already holds the same bytes is left alone.
    let built = std::fs::read(&cdylib).expect("read fixture binary");
    let same = |path: &Path| std::fs::read(path).is_ok_and(|installed| installed == built);
    if same(&file) {
        return bundle;
    }

    let tmp = root.join(format!(".{BUNDLE}-{}.tmp", std::process::id()));
    std::fs::copy(&cdylib, &tmp).expect("copy fixture binary");
    // Another test process may install and load the same bytes between the check and the rename.
    match std::fs::rename(&tmp, &file) {
        Ok(()) => {}
        Err(_) if same(&file) => {
            let _ = std::fs::remove_file(&tmp);
        }
        Err(e) => panic!("install fixture binary: {e}"),
    }
    bundle
}

/// The copy of `uplifted` that cargo keeps in `deps/`, or `uplifted` if that is missing.
fn deps_artifact(uplifted: &Path) -> PathBuf {
    let deps = uplifted
        .parent()
        .expect("artifact has a parent")
        .join("deps")
        .join(uplifted.file_name().expect("artifact has a name"));
    if deps.exists() {
        deps
    } else {
        uplifted.to_path_buf()
    }
}

fn cdylib_path(cargo_json: &str) -> Option<PathBuf> {
    cargo_json
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .filter(|m| m["reason"] == "compiler-artifact" && m["target"]["name"] == "vv_ofx_fixture")
        .flat_map(|m| m["filenames"].as_array().cloned().unwrap_or_default())
        .filter_map(|f| f.as_str().map(PathBuf::from))
        .find(|p| {
            p.extension()
                .is_some_and(|e| e == std::env::consts::DLL_EXTENSION)
        })
}
