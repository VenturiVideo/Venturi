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

#[test]
fn appearance_uses_egui_scale_without_changing_other_preferences() {
    let ctx = egui::Context::default();
    crate::ui_scale::configure(&ctx);
    ctx.set_zoom_factor(1.37);
    let mut settings = Settings::default();
    settings.language = Language::Italian;
    settings.lookahead_secs = 7.5;
    let before = settings.clone();
    let mut dialog = dialog();
    dialog.section = Section::Appearance;
    let mut caches = DiskCaches::default();
    let mut langpacks = Langpacks::with(Vec::new());
    for _ in 0..3 {
        ctx.run_ui(egui::RawInput::default(), |_| {
            let response = dialog.show(&ctx, &mut settings, &mut langpacks, &mut caches);
            assert!(response.open);
            assert!(!response.changed);
        })
        .textures_delta
        .clear();
    }
    assert_eq!(settings, before);
    assert_eq!(ctx.zoom_factor(), 1.37);
}

#[test]
fn appearance_help_can_be_scrolled_into_a_small_window_at_double_scale() {
    let ctx = egui::Context::default();
    crate::ui_scale::configure(&ctx);
    ctx.set_zoom_factor(2.0);
    let mut settings = Settings::default();
    let mut dialog = dialog();
    dialog.section = Section::Appearance;
    let mut caches = DiskCaches::default();
    let mut langpacks = Langpacks::with(Vec::new());
    let mut hint = None;
    for frame in 0..12 {
        let mut input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(640.0, 480.0) / ctx.zoom_factor(),
            )),
            time: Some(frame as f64 / 30.0),
            ..Default::default()
        };
        if frame >= 3 {
            input
                .events
                .push(egui::Event::PointerMoved(egui::pos2(260.0, 160.0)));
            input.events.push(egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0.0, -120.0),
                phase: egui::TouchPhase::Move,
                modifiers: egui::Modifiers::NONE,
            });
        }
        let mut output = ctx.run_ui(input, |_| {
            dialog.show(&ctx, &mut settings, &mut langpacks, &mut caches);
        });
        hint = output.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.job.text == t!("settings.ui_scale_hint") => {
                Some((text.visual_bounding_rect(), shape.clip_rect))
            }
            _ => None,
        });
        output.textures_delta.clear();
    }
    let (hint, clip) = hint.expect("appearance help was drawn");
    assert!(
        hint.bottom() <= clip.bottom() + 1.0,
        "help {hint:?} is clipped by {clip:?}"
    );
    assert!(clip.intersects(ctx.content_rect()));
}

#[test]
fn leaving_appearance_commits_the_typed_scale() {
    let ctx = egui::Context::default();
    crate::ui_scale::configure(&ctx);
    let mut settings = Settings::default();
    let mut dialog = dialog();
    dialog.section = Section::Appearance;
    let mut caches = DiskCaches::default();
    let mut langpacks = Langpacks::with(Vec::new());
    let mut frame = |events| {
        let input = egui::RawInput {
            events,
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 900.0),
            )),
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |_| {
            dialog.show(&ctx, &mut settings, &mut langpacks, &mut caches);
        });
        output.textures_delta.clear();
        output
    };
    let click = |output: &egui::FullOutput, text: &str| {
        let pos = output
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.job.text == text => {
                    Some(t.visual_bounding_rect().center())
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing {text}"));
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        vec![egui::Event::PointerMoved(pos), button(true), button(false)]
    };
    for _ in 0..3 {
        frame(vec![]);
    }
    let output = frame(vec![]);
    frame(click(&output, "100"));
    frame(vec![]);
    let output = frame(vec![egui::Event::Text("137".into())]);
    assert_eq!(ctx.zoom_factor(), 1.0);
    frame(click(&output, &Section::General.title()));
    for _ in 0..3 {
        frame(vec![]);
    }
    assert_eq!(dialog.section, Section::General);
    assert_eq!(ctx.zoom_factor(), 1.37);
}
