use super::*;

fn draw(ctx: &egui::Context, events: Vec<egui::Event>, native_scale: f32) -> egui::FullOutput {
    let mut input = egui::RawInput {
        events,
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1000.0, 700.0) / ctx.zoom_factor(),
        )),
        ..Default::default()
    };
    input
        .viewports
        .get_mut(&egui::ViewportId::ROOT)
        .unwrap()
        .native_pixels_per_point = Some(native_scale);
    ctx.run_ui(input, show)
}

fn text_center(shapes: &[egui::epaint::ClippedShape], text: &str) -> egui::Pos2 {
    shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Text(shape) if shape.galley.job.text == text => {
                Some(shape.visual_bounding_rect().center())
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("missing control: {text}"))
}

fn click(ctx: &egui::Context, position: egui::Pos2, native_scale: f32) {
    for pressed in [true, false] {
        draw(
            ctx,
            vec![
                egui::Event::PointerMoved(position),
                egui::Event::PointerButton {
                    pos: position,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            native_scale,
        )
        .textures_delta
        .clear();
    }
}

#[test]
fn scale_presets_and_reset_work_at_native_and_high_dpi() {
    for native_scale in [1.0, 2.0] {
        let ctx = egui::Context::default();
        configure(&ctx);
        for preset in PRESETS {
            let mut output = draw(&ctx, vec![], native_scale);
            let position = text_center(&output.shapes, &format!("{preset}%"));
            output.textures_delta.clear();
            click(&ctx, position, native_scale);
            let mut output = draw(&ctx, vec![], native_scale);
            assert!((ctx.zoom_factor() - preset as f32 / 100.0).abs() < 0.001);
            assert!((output.pixels_per_point - native_scale * preset as f32 / 100.0).abs() < 0.001);
            output.textures_delta.clear();
        }
        let mut output = draw(&ctx, vec![], native_scale);
        let position = text_center(&output.shapes, &t!("settings.ui_scale_reset"));
        output.textures_delta.clear();
        click(&ctx, position, native_scale);
        draw(&ctx, vec![], native_scale).textures_delta.clear();
        assert_eq!(ctx.zoom_factor(), 1.0);
    }
}

#[test]
fn custom_scale_keeps_the_decimal_point_between_keystrokes() {
    let ctx = egui::Context::default();
    configure(&ctx);
    let mut output = draw(&ctx, vec![], 1.0);
    output.textures_delta.clear();
    click(&ctx, text_center(&output.shapes, "100"), 1.0);
    let frame = |events| draw(&ctx, events, 1.0).textures_delta.clear();
    frame(vec![]);
    for ch in "106.5".chars() {
        frame(vec![egui::Event::Text(ch.to_string())]);
    }
    frame(vec![egui::Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }]);
    frame(vec![]);
    assert!(
        (ctx.zoom_factor() - 1.065).abs() < 0.0001,
        "expected 106.5%, got {}%",
        ctx.zoom_factor() * 100.0
    );
}

#[test]
fn dragging_the_scale_keeps_pointer_coordinates_stable_until_release() {
    check_drag(1.0, false);
}

#[test]
fn reset_cancels_pending_drag_even_at_default_zoom() {
    check_drag(1.0, true);
    check_drag(1.5, true);
}

fn check_drag(zoom: f32, reset_during_drag: bool) {
    let ctx = egui::Context::default();
    configure(&ctx);
    ctx.set_zoom_factor(zoom);
    let mut output = draw(&ctx, vec![], 1.0);
    output.textures_delta.clear();
    let start = text_center(&output.shapes, &format!("{}", zoom * 100.0));
    let button = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    let frame = |events| draw(&ctx, events, 1.0).textures_delta.clear();
    frame(vec![egui::Event::PointerMoved(start), button(start, true)]);
    let end = start + egui::vec2(24.0, 0.0);
    for pos in [start + egui::vec2(12.0, 0.0), end] {
        frame(vec![egui::Event::PointerMoved(pos)]);
        assert_eq!(ctx.zoom_factor(), zoom);
    }
    if reset_during_drag {
        reset(&ctx);
        frame(vec![egui::Event::PointerMoved(end + egui::vec2(8.0, 0.0))]);
    }
    frame(vec![button(end, false)]);
    frame(vec![]);
    if reset_during_drag {
        assert_eq!(ctx.zoom_factor(), 1.0);
    } else {
        assert!(ctx.zoom_factor() > zoom);
    }
}

#[derive(Default)]
struct Storage(std::collections::HashMap<String, String>);

impl eframe::Storage for Storage {
    fn get_string(&self, key: &str) -> Option<String> {
        self.0.get(key).cloned()
    }

    fn set_string(&mut self, key: &str, value: String) {
        self.0.insert(key.to_owned(), value);
    }

    fn remove_string(&mut self, key: &str) {
        self.0.remove(key);
    }

    fn flush(&mut self) {}
}

#[test]
fn eframe_memory_keeps_custom_scale_without_another_preference() {
    let ctx = egui::Context::default();
    ctx.set_zoom_factor(1.37);
    draw(&ctx, vec![], 1.0).textures_delta.clear();
    let mut storage = Storage::default();
    ctx.memory(|memory| eframe::set_value(&mut storage, "egui", memory));
    let restored = egui::Context::default();
    restored.memory_mut(|memory| *memory = eframe::get_value(&storage, "egui").unwrap());
    configure(&restored);
    for _ in 0..3 {
        draw(&restored, vec![], 1.0).textures_delta.clear();
        assert_eq!(restored.zoom_factor(), 1.37);
    }
    assert!(!restored.options(|options| options.zoom_with_keyboard));
}

#[test]
fn old_egui_memory_keeps_the_default_scale() {
    let mut storage = Storage::default();
    eframe::Storage::set_string(&mut storage, "egui", "(options:())".to_owned());
    let ctx = egui::Context::default();
    ctx.memory_mut(|memory| *memory = eframe::get_value(&storage, "egui").unwrap());
    configure(&ctx);
    draw(&ctx, vec![], 1.0).textures_delta.clear();
    assert_eq!(ctx.zoom_factor(), 1.0);
}

#[test]
fn invalid_or_extreme_saved_scales_are_recoverable() {
    for (saved, expected) in [
        (0.0, 1.0),
        (-1.0, 1.0),
        (f32::NAN, 1.0),
        (f32::INFINITY, 1.0),
        (0.1, 0.2),
        (10.0, 5.0),
    ] {
        let ctx = egui::Context::default();
        ctx.options_mut(|options| options.zoom_factor = saved);
        configure(&ctx);
        draw(&ctx, vec![], 1.0).textures_delta.clear();
        assert_eq!(ctx.zoom_factor(), expected);
    }
}

#[test]
fn keyboard_reset_yields_to_custom_bindings_and_text_input() {
    let modifiers = egui::Modifiers::COMMAND;
    let key = egui::Key::Num0;
    for (bound, typing, expected) in [(false, false, 1.0), (true, false, 2.0), (false, true, 2.0)] {
        let ctx = egui::Context::default();
        configure(&ctx);
        ctx.set_zoom_factor(2.0);
        let mut app = crate::VenturiApp::default();
        if bound {
            app.settings.keymap.assign(
                crate::settings::Action::ZoomIn,
                Some(0),
                crate::settings::Shortcut::ctrl(key),
            );
        }
        let mut text = String::new();
        ctx.run_ui(Default::default(), |ui| {
            if typing {
                ui.text_edit_singleline(&mut text).request_focus();
            }
        })
        .textures_delta
        .clear();
        let input = egui::RawInput {
            events: vec![
                egui::Event::ModifiersChanged(modifiers),
                egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers,
                },
            ],
            ..Default::default()
        };
        ctx.run_ui(input, |ui| app.handle_shortcuts(ui))
            .textures_delta
            .clear();
        ctx.run_ui(Default::default(), |_| {})
            .textures_delta
            .clear();
        assert_eq!(ctx.zoom_factor(), expected);
    }
}

#[test]
fn appearance_controls_are_translated() {
    for locale in rust_i18n::available_locales!() {
        for key in [
            "settings.section_appearance",
            "settings.ui_scale",
            "settings.ui_scale_reset",
            "settings.ui_scale_hint",
        ] {
            assert!(
                crate::_rust_i18n_try_translate(&locale, key).is_some(),
                "{locale}: {key}"
            );
        }
    }
}
