use super::*;

#[derive(Debug)]
struct DroppedClip(std::path::PathBuf);

impl egui::DroppedFile for DroppedClip {
    fn path(&self) -> &std::path::Path {
        &self.0
    }

    fn bytes(&self) -> Result<Vec<u8>, String> {
        Err("Only the file handle is forwarded".into())
    }
}

#[test]
fn docked_panels_remain_visible_on_embedded_backends() {
    for dock in [Dock::Right(300.0), Dock::Bottom(250.0), Dock::Central] {
        let ctx = Context::default();
        let mut placement = Placement {
            detached: true,
            size: [640.0, 480.0],
        };
        let mut open = true;
        let mut drawn = false;
        let mut output = ctx.run_ui(RawInput::default(), |ui| {
            let rect = docked(
                ui,
                DockedPanel {
                    id: "viewer",
                    title: "Viewer",
                    size: [640.0, 480.0],
                    dock,
                },
                &mut open,
                &mut placement,
                |ui| {
                    ui.label("Shared content");
                    drawn = true;
                },
            );
            assert!(rect.is_some());
        });
        output.textures_delta.clear();
        assert!(drawn && open);
        assert!(placement.detached);
        assert_eq!(placement.size, [640.0, 480.0]);
        assert!(!placement.native(&ctx));
        ctx.set_embed_viewports(false);
        assert!(placement.native(&ctx));
    }
}

#[test]
fn child_file_drops_reach_the_root_once_even_without_keyboard_focus() {
    let ctx = Context::default();
    let file: egui::DroppedFileHandle =
        std::sync::Arc::new(DroppedClip("native-panel-clip.mp4".into()));
    let mut output = ctx.run_ui(
        RawInput {
            focused: false,
            events: vec![Event::PointerMoved(egui::pos2(32.0, 71.0))],
            dropped_files: vec![file.clone()],
            ..Default::default()
        },
        |ui| {
            record_input(ui, "media_pool");
            record_input(ui, "media_pool");
        },
    );
    output.textures_delta.clear();
    let mut child = RawInput {
        viewport_id: ViewportId::from_hash_of("child"),
        ..Default::default()
    };
    forward_to_root(&ctx, &mut child, &Default::default(), false);
    assert!(child.dropped_files.is_empty());
    let mut root = RawInput::default();
    forward_to_root(&ctx, &mut root, &Default::default(), false);
    assert!(root.dropped_files.is_empty());
    let drops = take_drops(&ctx);
    assert_eq!(drops.len(), 1);
    assert_eq!(drops[0].panel, "media_pool");
    assert_eq!(drops[0].pointer, Some(egui::pos2(32.0, 71.0)));
    assert!(std::sync::Arc::ptr_eq(&drops[0].files[0], &file));
    assert!(take_drops(&ctx).is_empty());
    let mut next = RawInput::default();
    forward_to_root(&ctx, &mut next, &Default::default(), false);
    assert!(next.dropped_files.is_empty());
}

#[test]
fn embedded_backends_keep_a_detached_panel_visible() {
    let ctx = Context::default();
    let mut placement = Placement {
        detached: true,
        size: [640.0, 480.0],
    };
    let mut open = true;
    let mut drawn = false;
    let mut input = RawInput::default();
    input.screen_rect = Some(Rect::from_min_size(
        egui::Pos2::ZERO,
        egui::vec2(1000.0, 800.0),
    ));
    let mut output = ctx.run_ui(input, |ui| {
        let rect = show(
            ui.ctx(),
            "audio_mixer",
            "Mixer",
            [420.0, 480.0],
            &mut open,
            &mut placement,
            |ui| {
                ui.label("Shared panel content");
                drawn = true;
            },
        );
        assert!(rect.is_some());
    });
    output.textures_delta.clear();
    assert!(drawn && open);
    assert!(placement.detached);
    assert_eq!(placement.size, [640.0, 480.0]);
    assert!(!placement.native(&ctx));
    ctx.set_embed_viewports(false);
    assert!(placement.native(&ctx));
}

#[test]
fn invalid_restored_sizes_fall_back_to_visible_defaults() {
    for size in [
        [f32::NAN, 640.0],
        [-10.0, 500.0],
        [100000.0, 500.0],
        [0.0, 0.0],
    ] {
        assert_eq!(
            Placement {
                detached: true,
                size
            }
            .size([720.0, 340.0]),
            [720.0, 340.0]
        );
    }
    assert_eq!(
        Placement {
            detached: true,
            size: [900.0, 600.0]
        }
        .size([720.0, 340.0]),
        [900.0, 600.0]
    );
}

#[test]
fn detached_keys_reach_the_root_and_release_when_the_panel_loses_focus() {
    let ctx = Context::default();
    let modifiers = Modifiers {
        ctrl: true,
        ..Default::default()
    };
    let press = Event::Key {
        key: Key::Z,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    };
    ctx.data_mut(|d| {
        d.insert_temp(
            Id::new("panel-forwarded"),
            Forwarded {
                events: vec![press],
                editing: Vec::new(),
                keys: vec![Key::Z],
                modifiers,
                source: Some("audio_mixer"),
            },
        )
    });
    let mut input = RawInput {
        focused: false,
        ..Default::default()
    };
    assert_eq!(
        forward_to_root(&ctx, &mut input, &Default::default(), false),
        (true, Some("audio_mixer"))
    );
    assert!(input.focused);
    assert!(
        input
            .events
            .iter()
            .any(|e| matches!(e, Event::ModifiersChanged(m) if m.ctrl))
    );
    assert_eq!(
        input
            .events
            .iter()
            .filter(|e| matches!(
                e,
                Event::Key {
                    key: Key::Z,
                    pressed: true,
                    ..
                }
            ))
            .count(),
        1
    );
    let mut next = RawInput {
        focused: false,
        ..Default::default()
    };
    assert_eq!(
        forward_to_root(&ctx, &mut next, &Default::default(), false),
        (true, None)
    );
    assert!(next.events.iter().any(|e| matches!(
        e,
        Event::Key {
            key: Key::Z,
            pressed: false,
            ..
        }
    )));
}

#[test]
fn a_child_hook_does_not_consume_another_panels_forwarded_input() {
    let ctx = Context::default();
    ctx.data_mut(|d| {
        d.insert_temp(
            Id::new("panel-forwarded"),
            Forwarded {
                source: Some("color_window"),
                ..Default::default()
            },
        )
    });
    let mut child = RawInput {
        viewport_id: ViewportId::from_hash_of("child"),
        ..Default::default()
    };
    assert_eq!(
        forward_to_root(&ctx, &mut child, &Default::default(), false),
        (false, None)
    );
    let mut root = RawInput::default();
    assert_eq!(
        forward_to_root(&ctx, &mut root, &Default::default(), false),
        (true, Some("color_window"))
    );
    assert_eq!(
        forward_to_root(&ctx, &mut root, &Default::default(), false),
        (true, None)
    );
    assert_eq!(
        forward_to_root(&ctx, &mut root, &Default::default(), false),
        (false, None)
    );
}

#[test]
fn editing_panel_text_does_not_forward_delete_to_the_timeline() {
    let ctx = Context::default();
    let mut text = String::from("12");
    let field = Id::new("panel-text");
    let mut output = ctx.run_ui(RawInput::default(), |ui| {
        ui.add(egui::TextEdit::singleline(&mut text).id(field))
            .request_focus();
    });
    output.textures_delta.clear();
    let mut input = RawInput::default();
    input.events.push(Event::Key {
        key: Key::Delete,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    });
    let mut output = ctx.run_ui(input, |ui| {
        ui.add(egui::TextEdit::singleline(&mut text).id(field));
        record_input(ui, "audio_mixer");
    });
    output.textures_delta.clear();
    let forwarded = ctx
        .data_mut(|d| d.remove_temp::<Forwarded>(Id::new("panel-forwarded")))
        .unwrap();
    assert_eq!(forwarded.source, Some("audio_mixer"));
    assert!(forwarded.events.is_empty() && forwarded.keys.is_empty());
}

#[test]
fn detached_media_drop_hits_the_library_in_child_coordinates() {
    let dir = vv_media::test_support::TempDir::new("panel-drop");
    let path = dir.join("sample.wav");
    vv_media::test_support::ffmpeg(&["-f", "lavfi", "-i", "sine=duration=0.1"], &path);
    let ctx = Context::default();
    let mut app = crate::VenturiApp::default();
    app.library = crate::library::Library::open(dir.join("library"));
    app.library_ui.tab = crate::library_ui::PoolTab::Library;
    app.settings.panels.docked_windows[0].detached = true;
    app.library_ui.area = Some(Rect::from_min_max(
        egui::pos2(10.0, 10.0),
        egui::pos2(210.0, 210.0),
    ));
    let child = RawInput {
        events: vec![Event::PointerMoved(egui::pos2(80.0, 90.0))],
        dropped_files: vec![std::sync::Arc::new(DroppedClip(path))],
        ..Default::default()
    };
    ctx.run_ui(child, |ui| record_input(ui, "media_pool"))
        .textures_delta
        .clear();
    let mut root = RawInput {
        events: vec![Event::PointerMoved(egui::pos2(500.0, 500.0))],
        ..Default::default()
    };
    forward_to_root(&ctx, &mut root, &Default::default(), false);
    ctx.run_ui(root, |ui| app.poll_dropped_files(ui.ctx()))
        .textures_delta
        .clear();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while app.library.pending().next().is_some() {
        assert!(app.library.poll().is_empty());
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(app.library.assets.len(), 1);
    assert!(app.session.project.media_pool.is_empty());
}

fn detached_key(
    app: &mut crate::VenturiApp,
    key: Key,
    modifiers: Modifiers,
    editing: bool,
) -> RawInput {
    let ctx = Context::default();
    ctx.set_embed_viewports(false);
    let id = Id::new("editor");
    let mut text = String::new();
    if editing {
        ctx.run_ui(RawInput::default(), |ui| {
            ui.add(egui::TextEdit::singleline(&mut text).id(id))
                .request_focus();
        })
        .textures_delta
        .clear();
    }
    let event = Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    };
    let child = RawInput {
        events: vec![Event::ModifiersChanged(modifiers), event],
        ..Default::default()
    };
    ctx.run_ui(child, |ui| {
        if editing {
            ui.add(egui::TextEdit::singleline(&mut text).id(id));
        }
        record_input(ui, "properties");
    })
    .textures_delta
    .clear();
    let mut root = RawInput {
        focused: false,
        ..Default::default()
    };
    eframe::App::raw_input_hook(app, &ctx, &mut root);
    root
}

#[test]
fn forwarded_properties_focus_keeps_transcript_search() {
    let mut app = crate::VenturiApp::default();
    app.settings.panels.inspector_window.detached = true;
    app.transcript_panel.focused = true;
    let input = detached_key(&mut app, Key::F, Modifiers::COMMAND, false);
    Context::default()
        .run_ui(input, |ui| app.handle_shortcuts(ui))
        .textures_delta
        .clear();
    assert!(app.transcript_panel.find_requested);
    assert!(!app.viewer_fullscreen);
}

#[test]
fn detached_text_forwards_only_configured_save_commands() {
    use crate::settings::{Action, Shortcut};
    let mut app = crate::VenturiApp::default();
    app.settings
        .keymap
        .assign(Action::SaveProject, Some(0), Shortcut::ctrl(Key::J));
    for (key, modifiers, expected) in [
        (Key::J, Modifiers::COMMAND, true),
        (Key::S, Modifiers::COMMAND, false),
        (Key::S, Modifiers::COMMAND | Modifiers::SHIFT, true),
        (Key::Z, Modifiers::COMMAND, false),
        (Key::Delete, Modifiers::NONE, false),
    ] {
        let input = detached_key(&mut app, key, modifiers, true);
        assert_eq!(
            input
                .events
                .iter()
                .filter(|e| matches!(e, Event::Key { pressed: true, .. }))
                .count(),
            usize::from(expected),
            "{key:?}"
        );
    }
}

#[test]
fn returning_to_the_root_does_not_redirect_a_queued_transcript_delete() {
    let ctx = Context::default();
    ctx.set_embed_viewports(false);
    let mut app = crate::VenturiApp::default();
    app.settings.panels.inspector_window.detached = true;
    app.transcript_panel.text_focused = true;
    ctx.data_mut(|d| {
        d.insert_temp(
            Id::new("panel-forwarded"),
            Forwarded {
                editing: vec![Event::Key {
                    key: Key::Delete,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                }],
                source: Some("properties"),
                ..Default::default()
            },
        )
    });
    let mut root = RawInput {
        focused: true,
        ..Default::default()
    };
    eframe::App::raw_input_hook(&mut app, &ctx, &mut root);
    assert!(!app.transcript_panel.text_focused);
    assert!(!root.events.iter().any(|e| matches!(
        e,
        Event::Key {
            key: Key::Delete,
            pressed: true,
            ..
        }
    )));
}
