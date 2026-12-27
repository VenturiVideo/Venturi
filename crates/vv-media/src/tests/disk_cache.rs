use super::*;
use crate::test_support::TempDir;

#[test]
fn adopts_an_empty_folder_and_marks_it() {
    let tmp = TempDir::new("vv-disk-cache");
    let dir = tmp.join("proxies-here");
    adopt("proxies", &dir).unwrap();
    assert_eq!(owner(&dir).as_deref(), Some("proxies"));
    // Picking it again is fine.
    adopt("proxies", &dir).unwrap();
}

#[test]
fn refuses_a_folder_with_other_files() {
    let tmp = TempDir::new("vv-disk-cache");
    std::fs::write(tmp.join("holiday.jpg"), b"x").unwrap();
    assert!(matches!(
        adopt("waveforms", &tmp),
        Err(AdoptError::NotEmpty)
    ));
    assert!(!tmp.join(MARKER).exists());
}

#[test]
fn refuses_the_folder_of_another_cache() {
    let tmp = TempDir::new("vv-disk-cache");
    adopt("proxies", &tmp).unwrap();
    assert!(matches!(
        adopt("waveforms", &tmp),
        Err(AdoptError::OtherCache(name)) if name == "proxies"
    ));
    assert!(matches!(
        adopt("waveforms", &default_dir("levels")),
        Err(AdoptError::OtherCache(name)) if name == "levels"
    ));
}

#[test]
fn refuses_a_folder_inside_or_around_another_cache() {
    let inside = default_dir("waveforms").join("vv-test-not-created");
    assert!(matches!(
        adopt("proxies", &inside),
        Err(AdoptError::OtherCache(name)) if name == "waveforms"
    ));
    assert!(!inside.exists());
    let around = default_dir("waveforms").parent().unwrap().to_path_buf();
    assert!(matches!(
        adopt("proxies", &around),
        Err(AdoptError::OtherCache(_))
    ));
}

#[test]
fn refuses_the_speech_models_folder_and_parent_components() {
    let models = default_dir("models").join("vv-test-not-created");
    assert!(matches!(
        adopt("proxies", &models),
        Err(AdoptError::OtherCache(name)) if name == "models"
    ));
    let tmp = TempDir::new("vv-disk-cache");
    assert!(matches!(
        adopt("proxies", &tmp.join("a").join("..").join("b")),
        Err(AdoptError::Io(_))
    ));
}

#[test]
fn clear_empties_the_folder_but_keeps_the_marker() {
    let tmp = TempDir::new("vv-disk-cache");
    adopt("transcripts", &tmp).unwrap();
    std::fs::write(tmp.join("weights.bin"), vec![0u8; 1000]).unwrap();
    std::fs::create_dir(tmp.join("model-dir")).unwrap();
    std::fs::write(tmp.join("model-dir").join("part"), vec![0u8; 500]).unwrap();
    let marker_len = std::fs::metadata(tmp.join(MARKER)).unwrap().len();
    assert_eq!(size_of(&tmp), 1000 + 500 + marker_len);

    clear("transcripts", &tmp).unwrap();

    let left: Vec<_> = std::fs::read_dir(&*tmp)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(left, [MARKER]);
}

#[test]
fn clear_never_touches_a_folder_the_cache_did_not_adopt() {
    let tmp = TempDir::new("vv-disk-cache");
    std::fs::write(tmp.join("document.txt"), b"keep me").unwrap();
    assert!(clear("proxies", &tmp).is_err());
    assert!(tmp.join("document.txt").exists());
}

#[test]
fn clearing_a_missing_folder_is_not_an_error() {
    let tmp = TempDir::new("vv-disk-cache");
    clear("levels", &tmp.join("never-made")).unwrap();
}

#[test]
fn custom_dir_overrides_the_default_until_reset() {
    let name = "test-only-cache";
    let tmp = TempDir::new("vv-disk-cache");
    set_dir(name, Some(tmp.to_path_buf()));
    assert_eq!(dir(name), tmp.to_path_buf());
    set_dir(name, None);
    assert_eq!(dir(name), default_dir(name));
}

#[cfg(unix)]
#[test]
fn clearing_a_default_cache_protects_linked_folders() {
    use std::os::unix::fs::symlink;

    // Isolate both the default paths and the active cache map from other tests.
    if let Some(root) = std::env::var_os("VV_CACHE_CHILD") {
        assert_eq!(std::env::var_os("XDG_CACHE_HOME"), Some(root));
    } else {
        let tmp = TempDir::new("vv-linked-cache");
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .env("XDG_CACHE_HOME", &*tmp)
            .env("VV_CACHE_CHILD", &*tmp)
            .args([
                "--exact",
                "disk_cache::tests::clearing_a_default_cache_protects_linked_folders",
            ])
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let models = default_dir("models");
    let proxies = default_dir("proxies");
    std::fs::create_dir(models.parent().unwrap()).unwrap();
    std::fs::create_dir(&models).unwrap();
    let weights = models.join("weights.bin");
    std::fs::write(&weights, b"keep").unwrap();
    symlink(&models, &proxies).unwrap();
    let result = clear("proxies", &proxies);
    assert!(weights.exists());
    assert!(result.is_err());

    std::fs::remove_file(&proxies).unwrap();
    let dedicated = default_dir("other-disk");
    std::fs::create_dir(&dedicated).unwrap();
    let proxy = dedicated.join("proxy.mp4");
    std::fs::write(&proxy, b"x").unwrap();
    symlink(&dedicated, &proxies).unwrap();
    clear("proxies", &proxies).unwrap();
    assert!(!proxy.exists());
    assert!(proxies.is_symlink());
    std::fs::remove_file(&proxies).unwrap();

    std::fs::create_dir(&proxies).unwrap();
    let nested = proxies.join("other");
    std::fs::create_dir(&nested).unwrap();
    symlink(&nested, default_dir("levels")).unwrap();
    assert!(clear("proxies", &proxies).is_err());
    assert!(nested.exists());
    std::fs::remove_file(default_dir("levels")).unwrap();
    std::fs::write(proxies.join(MARKER), "waveforms").unwrap();
    assert!(clear("proxies", &proxies).is_err());
    assert!(nested.exists());
    std::fs::remove_file(proxies.join(MARKER)).unwrap();
    clear("proxies", &proxies).unwrap();
    assert!(!nested.exists());
}
