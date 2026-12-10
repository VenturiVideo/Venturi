use std::path::Path;
use std::process::Command;

fn git(args: &[&str]) -> Option<String> {
    let output = Command::new("git").args(args).output().ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn main() {
    let version = git(&["describe", "--tags", "--exact-match", "HEAD"])
        .or_else(|| git(&["rev-parse", "--short", "HEAD"]))
        .unwrap_or_else(|| "unknown".into());
    println!("cargo:rustc-env=VV_VERSION={version}");

    // Without these the build script doesn't rerun on every commit and the version goes stale.
    if let Some(git_dir) = git(&["rev-parse", "--absolute-git-dir"]) {
        let git_dir = Path::new(&git_dir);
        println!("cargo:rerun-if-changed={}", git_dir.join("HEAD").display());
        println!(
            "cargo:rerun-if-changed={}",
            git_dir.join("packed-refs").display()
        );
        // A missing path would make cargo rerun this on every build.
        let tags_dir = git_dir.join("refs/tags");
        if tags_dir.exists() {
            println!("cargo:rerun-if-changed={}", tags_dir.display());
        }
        if let Some(head_ref) = git(&["symbolic-ref", "-q", "HEAD"]) {
            println!(
                "cargo:rerun-if-changed={}",
                git_dir.join(head_ref).display()
            );
        }
    }

    // ort's copy-dylibs puts libwebgpu_dawn.so next to the binary, but
    // nothing points the loader there: $ORIGIN does, and $ORIGIN/../lib
    // for the installs that keep libraries apart from the binary
    // ($PREFIX/lib, the AppImage's usr/lib). The linker must get it
    // literally, for the dynamic linker to expand at run time.
    if std::env::var_os("CARGO_FEATURE_PARAKEET_WEBGPU").is_some() {
        println!("cargo:rustc-link-arg-bins=-Wl,-rpath,$ORIGIN:$ORIGIN/../lib");
    }
}
