use super::*;

/// A directory removed when the test ends.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> TempDir {
        let dir = std::env::temp_dir().join(format!("vv-ofx-{}-{name}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        TempDir(dir)
    }

    fn dir(&self, path: &str) -> PathBuf {
        let dir = self.0.join(path);
        fs::create_dir_all(&dir).unwrap();
        dir
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn bundles_are_found_in_nested_folders_and_sorted() {
    let temp = TempDir::new("nested");
    let last = temp.dir("vendor/deep/Zoom.ofx.bundle");
    let first = temp.dir("Blur.OFX.Bundle");
    temp.dir("vendor/not-a-plugin");
    assert_eq!(
        find_bundles(&[temp.0.clone(), temp.0.join("missing")]),
        [first, last]
    );
}

#[test]
fn hidden_folders_and_the_inside_of_a_bundle_are_skipped() {
    let temp = TempDir::new("skipped");
    temp.dir("@old/Hidden.ofx.bundle");
    let outer = temp.dir("Outer.ofx.bundle");
    temp.dir("Outer.ofx.bundle/Contents/Inner.ofx.bundle");
    assert_eq!(find_bundles(std::slice::from_ref(&temp.0)), [outer]);
}

#[test]
fn a_bundle_without_a_binary_is_an_error() {
    let temp = TempDir::new("no-binary");
    assert!(module(&temp.dir("Empty.ofx.bundle")).is_err());
}

#[test]
fn a_binary_that_is_not_a_library_is_an_error() {
    let temp = TempDir::new("not-a-library");
    let bundle = temp.dir("Broken.ofx.bundle");
    let dir = temp.dir(&format!("Broken.ofx.bundle/Contents/{}", ARCH_DIRS[0]));
    fs::write(dir.join("Broken.ofx"), "text").unwrap();
    assert!(module(&bundle).is_err());
}
