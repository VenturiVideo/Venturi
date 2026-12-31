use super::*;

#[test]
fn sizes_read_in_decimal_units() {
    assert_eq!(format_size(0), "0 KB");
    assert_eq!(format_size(12_345), "12 KB");
    assert_eq!(format_size(450_000_000), "450 MB");
    assert_eq!(format_size(6_040_000_000), "6.0 GB");
}

#[test]
fn the_total_waits_for_every_size() {
    let mut caches = DiskCaches::default();
    assert_eq!(caches.total(), None);
    caches.sizes = NAMES.iter().map(|&name| (name, 10)).collect();
    assert_eq!(caches.total(), Some(10 * NAMES.len() as u64));
}

#[test]
fn moving_a_cache_invalidates_the_displayed_sizes() {
    let mut caches = DiskCaches::default();
    caches.sizes = NAMES.iter().map(|&name| (name, 10)).collect();
    caches.invalidate();
    assert_eq!(caches.size("proxies"), None);
    assert_eq!(caches.total(), None);
}

#[test]
fn resetting_a_rejected_cache_override_persists_the_default() {
    let tmp = vv_media::test_support::TempDir::new("vv-cache-reset");
    let path = tmp.join("settings.json");
    let mut app = crate::VenturiApp::default();
    app.settings_path = Some(path.clone());
    let name = "test-rejected-cache";
    app.settings
        .cache_dirs
        .insert(name.to_owned(), tmp.join("invalid"));
    app.persist_settings();
    assert!(
        crate::settings::Settings::load(&path)
            .cache_dirs
            .contains_key(name)
    );

    app.set_cache_dir(name, None);
    assert!(
        !crate::settings::Settings::load(&path)
            .cache_dirs
            .contains_key(name)
    );
}
