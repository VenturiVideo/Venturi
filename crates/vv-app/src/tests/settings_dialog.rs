use super::*;

fn dialog() -> SettingsDialog {
    SettingsDialog {
        mcp_forced: false,
        section: Section::Cache,
        capture: None,
        notice: None,
        confirm_remove: None,
        confirm_clear: None,
        input_devices: Vec::new(),
        recording_formats: Vec::new(),
    }
}

#[test]
fn a_cache_is_cleared_on_the_second_click_only() {
    let mut dialog = dialog();
    let mut request = CacheRequest::default();
    let proxies = ClearTarget::One("proxies");

    dialog.click_clear(proxies, vec!["proxies"], &mut request);
    assert!(request.clear.is_empty());

    // Another button disarms the first.
    dialog.click_clear(ClearTarget::All, vec!["proxies", "levels"], &mut request);
    dialog.click_clear(proxies, vec!["proxies"], &mut request);
    assert!(request.clear.is_empty());

    dialog.click_clear(proxies, vec!["proxies"], &mut request);
    assert_eq!(request.clear, ["proxies"]);
    assert_eq!(dialog.confirm_clear, None);
}

#[test]
fn the_clear_button_shows_the_size() {
    let mut dialog = dialog();
    let target = ClearTarget::One("waveforms");
    assert_eq!(
        dialog.clear_text(target, Some(2_500_000_000), false),
        "🗑 2.5 GB"
    );
    assert_eq!(dialog.clear_text(target, None, false), "🗑 …");
    dialog.confirm_clear = Some(target);
    assert!(
        dialog
            .clear_text(target, Some(2_500_000_000), false)
            .contains("2.5 GB")
    );
}
