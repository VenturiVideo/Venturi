use super::*;

#[test]
fn effect_settings_belong_to_the_detached_mixer_viewport() {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    let child_has_settings = Arc::new(AtomicBool::new(false));
    let observed = child_has_settings.clone();
    egui::Context::set_immediate_viewport_renderer(move |ctx, mut viewport| {
        let mut input = egui::RawInput {
            viewport_id: viewport.ids.this,
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(800.0, 700.0),
            )),
            ..Default::default()
        };
        input
            .viewports
            .insert(viewport.ids.this, Default::default());
        let mut output = ctx.run_ui(input, |ui| {
            (viewport.viewport_ui_cb)(ui);
            observed.store(
                ui.memory(|m| {
                    m.area_rect(settings_window_id(&AudioEffectKind::Mono))
                        .is_some()
                }),
                Ordering::SeqCst,
            );
        });
        output.textures_delta.clear();
    });
    let ctx = egui::Context::default();
    ctx.set_embed_viewports(false);
    let mut project = Project::default();
    let mut timeline = plugin_timeline();
    timeline.tracks[0].mix.effects = vec![AudioEffect::new(AudioEffectKind::Mono)];
    let timeline_id = project.timelines.insert(timeline);
    let mut app = crate::VenturiApp::default();
    app.session.project = project;
    app.timeline_id = Some(timeline_id);
    app.mixer_panel.open_effect = Some((timeline_id, MixerChannel::Track(0), 0));
    app.settings.panels.mixer_open = true;
    app.settings.panels.floating_windows[1] = crate::panel_window::Placement {
        detached: true,
        size: [500.0, 600.0],
    };
    let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
        app.frame_ui(ui, &mut eframe::Frame::_new_kittest());
        assert!(ui.memory(|m| {
            m.area_rect(settings_window_id(&AudioEffectKind::Mono))
                .is_none()
        }));
    });
    output.textures_delta.clear();
    assert!(child_has_settings.load(Ordering::SeqCst));
}

#[test]
fn fader_curve_puts_unity_at_its_mark_and_spans_the_whole_gain_range() {
    assert_eq!(fader_position(0.0), 0.7);
    assert_eq!(fader_position(vv_core::GAIN_DB_MIN), 0.0);
    assert_eq!(fader_position(vv_core::GAIN_DB_MAX), 1.0);
    assert_eq!(fader_position(-1000.0), 0.0, "clamped");
}

#[test]
fn fader_db_inverts_fader_position() {
    for db in [-100.0, -73.5, -30.0, -7.2, 0.0, 4.5, 30.0] {
        assert!((fader_db(fader_position(db)) - db).abs() < 1e-3, "{db}");
    }
}

#[test]
fn pan_reads_as_centre_or_side_percent() {
    assert_eq!(format_pan(0.0), "C");
    assert_eq!(format_pan(0.001), "C");
    assert_eq!(format_pan(-0.3), "L30");
    assert_eq!(format_pan(1.0), "R100");
}

#[test]
fn the_settings_window_follows_the_removal_of_an_effect_above_it() {
    let timeline = <vv_core::TimelineId as vv_core::Id>::from_raw(1);
    let channel = MixerChannel::Track(2);
    let mut state = MixerPanelState::default();
    let remove = |index| StripEdit {
        remove_effect: Some(index),
        ..StripEdit::default()
    };

    state.follow_edit(
        &StripEdit {
            open_settings: Some(2),
            ..StripEdit::default()
        },
        timeline,
        channel,
    );
    state.follow_edit(&remove(3), timeline, channel);
    state.follow_edit(&remove(0), timeline, MixerChannel::Master);
    assert_eq!(state.open_effect, Some((timeline, channel, 2)));
    state.follow_edit(&remove(0), timeline, channel);
    assert_eq!(state.open_effect, Some((timeline, channel, 1)));
    state.follow_edit(&remove(1), timeline, channel);
    assert_eq!(state.open_effect, None);
}

#[test]
fn dropping_in_the_gaps_around_an_effect_leaves_it_where_it_is() {
    assert_eq!(moved_to(1, 1), None);
    assert_eq!(moved_to(1, 2), None);
    assert_eq!(moved_to(1, 0), Some(0));
    assert_eq!(moved_to(0, 3), Some(2), "to the end of three");
    assert_eq!(moved_to(2, 1), Some(1));
}

#[test]
fn the_other_effects_shift_around_a_moved_one() {
    // [a b c d], b to the end: [a c d b].
    let after: Vec<usize> = (0..4).map(|i| index_after_move(i, 1, 3)).collect();
    assert_eq!(after, [0, 3, 1, 2]);
    // [a b c d], d to the front: [d a b c].
    let after: Vec<usize> = (0..4).map(|i| index_after_move(i, 3, 0)).collect();
    assert_eq!(after, [1, 2, 3, 0]);
}

fn info(class: &str, vendor: &str, name: &str) -> vv_plugin::PluginInfo {
    vv_plugin::PluginInfo {
        class_id: class.into(),
        name: name.into(),
        vendor: vendor.into(),
        ..vv_plugin::testing::fixture_info()
    }
}

#[test]
fn vst3_menu_groups_by_vendor() {
    let list = [
        info("3", "Zed", "Alpha"),
        info("2", "Acme", "Zeta"),
        info("1", "Acme", "Beta"),
    ];
    let menu = vst3_menu(&list);
    let names: Vec<(&str, Vec<&str>)> = menu
        .iter()
        .map(|(v, p)| (v.as_str(), p.iter().map(|i| i.name.as_str()).collect()))
        .collect();
    assert_eq!(
        names,
        [("Acme", vec!["Beta", "Zeta"]), ("Zed", vec!["Alpha"])]
    );
}

#[test]
fn add_plugin_effect_has_fresh_id() {
    let plugin = info("ab", "Acme", "Comp");
    let (a, b) = (add_plugin_effect(&plugin), add_plugin_effect(&plugin));
    let (AudioEffectKind::Vst3(a), AudioEffectKind::Vst3(b)) = (a, b) else {
        panic!("not a plugin");
    };
    assert_ne!(a.id, b.id);
    assert_eq!((a.class_id.as_str(), a.name.as_str()), ("AB", "Comp"));
    assert_eq!(a.component_state, vv_core::PluginState::default());
}

#[test]
fn a_vst3_row_is_badged_when_missing_or_failed_to_load() {
    assert_eq!(vst3_badge(false, false), None);
    assert_eq!(vst3_badge(true, false), Some(Vst3Badge::Missing));
    assert_eq!(vst3_badge(false, true), Some(Vst3Badge::Failed));
    assert_eq!(vst3_badge(true, true), Some(Vst3Badge::Missing));
}

fn plugin(id: u64) -> AudioEffect {
    AudioEffect::new(AudioEffectKind::Vst3(Vst3Effect {
        id: vv_core::EffectId(id),
        name: "Fake".into(),
        ..vv_plugin::testing::fixture_effect_of(&"00".repeat(16), &[])
    }))
}

/// Draws the effects of every strip of `timeline` and returns the keys the
/// host was asked about.
fn keys_asked(timeline: &Timeline, known: bool) -> Vec<u64> {
    let asked = std::cell::RefCell::new(Vec::new());
    let latency = |key| {
        asked.borrow_mut().push(key);
        None
    };
    let known = |_: &Vst3Effect| known;
    draw_effects(
        timeline,
        &ChainView {
            known: &known,
            latency_ms: &latency,
            ..view()
        },
    );
    asked.into_inner()
}

fn view() -> ChainView<'static> {
    fn known(_: &Vst3Effect) -> bool {
        true
    }
    fn latency_ms(_: u64) -> Option<f32> {
        None
    }
    fn failed(_: u64) -> bool {
        false
    }
    fn normalize_failed(_: MixerChannel, _: usize) -> Option<String> {
        None
    }
    ChainView {
        installed: &[],
        scanning: false,
        generation: 0,
        playhead: 0,
        known: &known,
        latency_ms: &latency_ms,
        failed: &failed,
        normalize_failed: &normalize_failed,
    }
}

fn draw_effects(timeline: &Timeline, view: &ChainView) {
    let keys = vv_audio::plugin_keys_in(0, timeline);
    let ctx = egui::Context::default();
    let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
        let channels = (0..timeline.tracks.len())
            .map(MixerChannel::Track)
            .chain([MixerChannel::Master]);
        for channel in channels {
            let strip = channel_strip(timeline, channel).unwrap();
            effects(
                ui,
                &keys,
                channel,
                &strip.effects,
                0,
                view,
                ChainMenu {
                    presets: &[],
                    default_master: None,
                },
                &mut StripEdit::default(),
            );
        }
    });
    output.textures_delta.clear();
}

#[test]
fn an_enabled_normalization_asks_why_its_level_failed_at_its_place() {
    let normalize = |enabled| AudioEffect {
        enabled,
        ..AudioEffect::new(AudioEffectKind::Normalize {
            target_db: 0.0,
            mode: NormalizeMode::SamplePeak,
            set_level: vv_core::SetLevel::Relative,
            peak_ceiling_db: None,
        })
    };
    let mut timeline = plugin_timeline();
    timeline.tracks[1].mix.effects = vec![normalize(false), plugin(7), normalize(true)];
    timeline.master.effects = vec![normalize(true)];
    let asked = std::cell::RefCell::new(Vec::new());
    let failed = |channel, insert| {
        asked.borrow_mut().push((channel, insert));
        Some("boom".to_owned())
    };
    draw_effects(
        &timeline,
        &ChainView {
            normalize_failed: &failed,
            ..view()
        },
    );
    assert_eq!(
        asked.into_inner(),
        [(MixerChannel::Track(1), 2), (MixerChannel::Master, 0)]
    );
}

fn plugin_timeline() -> Timeline {
    let strip = |effects| {
        let mut track = vv_core::Track::new(TrackKind::Audio);
        track.mix.effects = effects;
        track
    };
    let mut timeline = Timeline {
        name: "T".into(),
        fps: vv_core::Rational::new(25, 1),
        resolution: (64, 36),
        tracks: vec![strip(vec![plugin(7), plugin(7)]), strip(vec![plugin(7)])],
        markers: Vec::new(),
        master: Default::default(),
    };
    timeline.master.effects = vec![plugin(9), plugin(7)];
    timeline
}

#[test]
fn the_rows_ask_the_host_with_the_keys_of_plugin_key_in() {
    let timeline = plugin_timeline();
    let expected: Vec<u64> = [
        (MixerChannel::Track(0), 0),
        (MixerChannel::Track(0), 1),
        (MixerChannel::Track(1), 0),
        (MixerChannel::Master, 0),
        (MixerChannel::Master, 1),
    ]
    .into_iter()
    .map(|(channel, index)| plugin_key_of(&timeline, channel, index))
    .collect();
    assert_eq!(keys_asked(&timeline, true), expected);
    assert_eq!(
        expected
            .iter()
            .collect::<std::collections::HashSet<_>>()
            .len(),
        5
    );
}

#[test]
fn the_not_installed_badge_follows_the_pools_known() {
    let timeline = plugin_timeline();
    assert!(keys_asked(&timeline, false).is_empty());
}

#[test]
fn chain_presets_are_saved_from_a_strip_and_applied_in_one_step() {
    let mut project = vv_core::Project::default();
    let mut timeline = plugin_timeline();
    timeline.master.effects = vec![AudioEffect::new(AudioEffectKind::Mono)];
    let id = project.timelines.insert(timeline);
    let timeline = &project.timelines[id];
    let mut chain = Vec::new();
    let mut default = None;
    let mut commands = Vec::new();
    let mut presets = |edit: StripEdit, commands: &mut Vec<_>| {
        let mut compressor = Vec::new();
        let mut eq = Vec::new();
        let mut presets = EffectPresets {
            compressor: &mut compressor,
            eq: &mut eq,
            chain: &mut chain,
            default_master_chain: &mut default,
        };
        apply_chain_edit(
            &edit,
            id,
            timeline,
            MixerChannel::Master,
            &mut presets,
            commands,
        );
    };

    presets(
        StripEdit {
            save_chain: Some("Voice".into()),
            default_master_chain: Some(Some("Voice".into())),
            ..StripEdit::default()
        },
        &mut commands,
    );
    presets(
        StripEdit {
            apply_chain: Some(0),
            ..StripEdit::default()
        },
        &mut commands,
    );
    assert_eq!(commands.len(), 1);
    presets(
        StripEdit {
            delete_chain: Some(0),
            ..StripEdit::default()
        },
        &mut commands,
    );
    drop(presets);
    assert!(chain.is_empty());
    assert_eq!(default, None, "deleting the default preset forgets it");
}

#[test]
fn applying_a_chain_closes_the_settings_of_that_strip() {
    let timeline = <vv_core::TimelineId as vv_core::Id>::from_raw(1);
    let mut state = MixerPanelState::default();
    state.open_effect = Some((timeline, MixerChannel::Master, 0));
    let apply = StripEdit {
        apply_chain: Some(0),
        ..StripEdit::default()
    };
    state.follow_edit(&apply, timeline, MixerChannel::Track(0));
    assert!(state.open_effect.is_some());
    state.follow_edit(&apply, timeline, MixerChannel::Master);
    assert_eq!(state.open_effect, None);
}

#[test]
fn a_settings_window_is_not_left_as_wide_as_the_one_opened_before_it() {
    let compressor = AudioEffectKind::MultibandCompressor(vv_core::MultibandCompressor::DEFAULT);
    let meter = AudioEffectKind::LoudnessMeter(vv_core::LoudnessMeter::DEFAULT);
    let mut timeline = plugin_timeline();
    timeline.master.effects = [&compressor, &meter]
        .map(|kind| AudioEffect::new(kind.clone()))
        .into();
    let mut project = Project::default();
    let id = project.timelines.insert(timeline);
    let width_after = |opened: &[usize]| {
        let ctx = egui::Context::default();
        let mut state = MixerPanelState::default();
        for &index in opened {
            state.open_effect = Some((id, MixerChannel::Master, index));
            for _ in 0..4 {
                let input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1600.0, 900.0),
                    )),
                    ..Default::default()
                };
                let mut output = ctx.run_ui(input, |ui| {
                    let mut presets = EffectPresets {
                        compressor: &mut Vec::new(),
                        eq: &mut Vec::new(),
                        chain: &mut Vec::new(),
                        default_master_chain: &mut None,
                    };
                    let timeline = &project.timelines[id];
                    effect_window(
                        ui.ctx(),
                        &mut state,
                        &project,
                        id,
                        timeline,
                        None,
                        &mut presets,
                        &view(),
                    );
                });
                output.textures_delta.clear();
            }
        }
        let rect = ctx.memory(|m| m.area_rect(settings_window_id(&meter)));
        rect.unwrap().width()
    };

    let alone = width_after(&[1]);
    assert!(alone < 790.0, "{alone}");
    assert_eq!(width_after(&[0, 1]), alone);
}
