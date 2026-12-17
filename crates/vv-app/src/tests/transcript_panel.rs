use super::*;
use vv_session::transcript::Word;

const HASH: u64 = 42;

/// 10 s of speech on A1 at 25 fps, its words already transcribed.
fn app_with_spoken_clip() -> VenturiApp {
    let word = |start, end, text: &str| Word {
        start,
        end,
        text: text.into(),
        confidence: 1.0,
    };
    app_with_words(
        10.0,
        vec![
            word(1.0, 1.4, "uno"),
            word(2.0, 2.4, "due"),
            word(3.0, 3.4, "tre"),
            word(5.0, 5.6, "quattro"),
        ],
    )
}

/// `secs` of speech on A1 at 25 fps, its words already transcribed.
fn app_with_words(secs: f64, words: Vec<Word>) -> VenturiApp {
    let frames = (secs * 25.0) as FrameIdx;
    let mut app = VenturiApp::default();
    let media = app.session.project.media_pool.insert(vv_core::MediaItem {
        path: "/tmp/vv-transcript-test.wav".into(),
        meta: vv_core::MediaMeta {
            duration_frames: frames,
            fps: vv_core::Rational::new(25, 1),
            width: 0,
            height: 0,
            has_video: false,
            has_audio: true,
            sample_rate: 48_000,
            channels: 1,
            audio_streams: 1,
            file: Default::default(),
        },
        content_hash: HASH,
        compound: None,
        folder: None,
    });
    let mut audio = Track::new(TrackKind::Audio);
    audio.clips.push(vv_core::Clip::from_source_range(
        app.session.project.alloc_clip_id(),
        vv_core::ClipSource::Media(media),
        0,
        frames,
        0,
        vv_core::Rational::one(),
    ));
    let timeline_id = app.session.project.timelines.insert(vv_core::Timeline {
        name: "T".into(),
        fps: vv_core::Rational::new(25, 1),
        resolution: (320, 240),
        tracks: vec![Track::new(TrackKind::Video), audio],
        markers: Vec::new(),
        master: Default::default(),
    });
    app.timeline_id = Some(timeline_id);
    app.transcript_panel.streams.insert(
        (HASH, 0),
        Cache {
            spans: vec![(0.0, secs)],
            words,
            ..Default::default()
        },
    );
    app.langpacks = crate::langpacks::Langpacks::with(vec![italian()]);
    app.transcript_panel.streams_language = Some("it");
    app.properties_tab = PropertiesTab::Transcript;
    app
}

fn italian() -> &'static Language {
    transcript::language("it").unwrap()
}

struct Driver {
    ctx: egui::Context,
    time: f64,
}

impl Driver {
    fn frame(
        &mut self,
        app: &mut VenturiApp,
        mut events: Vec<egui::Event>,
        modifiers: egui::Modifiers,
    ) -> (egui::FullOutput, Option<FrameIdx>) {
        events.insert(0, egui::Event::ModifiersChanged(modifiers));
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(800.0, 600.0),
            )),
            time: Some(self.time),
            events,
            ..Default::default()
        };
        self.time += 1.0 / 60.0;
        let mut seek = None;
        // In the order the app runs them.
        let mut output = self.ctx.run_ui(input, |ui| {
            app.handle_shortcuts(ui);
            seek = app.show_properties_panel(ui, &[], &[]).1;
        });
        output.textures_delta.clear();
        (output, seek)
    }

    /// A window is laid out, invisible, on its first frames.
    fn settle(&mut self, app: &mut VenturiApp) -> egui::FullOutput {
        for _ in 0..3 {
            self.frame(app, vec![], egui::Modifiers::NONE);
        }
        self.frame(app, vec![], egui::Modifiers::NONE).0
    }

    fn click(
        &mut self,
        app: &mut VenturiApp,
        pos: egui::Pos2,
        modifiers: egui::Modifiers,
    ) -> Option<FrameIdx> {
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers,
        };
        self.frame(app, vec![egui::Event::PointerMoved(pos)], modifiers);
        self.frame(app, vec![button(true)], modifiers);
        self.frame(app, vec![button(false)], modifiers).1
    }
}

/// The middle of `word` in the transcript text, the first time it occurs.
fn center_of(output: &egui::FullOutput, word: &str) -> egui::Pos2 {
    center_in(output, word, word)
}

/// The middle of `word` where it occurs first in `context`.
fn center_in(output: &egui::FullOutput, context: &str, word: &str) -> egui::Pos2 {
    output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Text(t) => {
                let text = t.galley.text();
                let at = text.find(context)? + context.find(word)?;
                let first = text[..at].chars().count();
                let last = first + word.chars().count();
                let rect = |i| t.galley.pos_from_cursor(egui::text::CCursor::new(i));
                Some(t.pos + (rect(first).center().to_vec2() + rect(last).center().to_vec2()) / 2.0)
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("{word:?} is not visible"))
}

fn transcript_text(output: &egui::FullOutput) -> String {
    output
        .shapes
        .iter()
        .filter_map(|s| match &s.shape {
            egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("|")
}

const DELETE: egui::Event = egui::Event::Key {
    key: egui::Key::Delete,
    physical_key: None,
    pressed: true,
    repeat: false,
    modifiers: egui::Modifiers::NONE,
};

fn driver() -> Driver {
    Driver {
        ctx: egui::Context::default(),
        time: 0.0,
    }
}

fn clips(app: &VenturiApp) -> Vec<(FrameIdx, FrameIdx)> {
    let tl = &app.session.project.timelines[app.timeline_id.unwrap()];
    tl.tracks[1]
        .clips
        .iter()
        .map(|c| (c.timeline_start, c.timeline_end()))
        .collect()
}

#[test]
fn clicking_a_word_jumps_to_it_and_del_cuts_the_selected_words() {
    let mut app = app_with_spoken_clip();
    let mut driver = driver();
    let output = driver.settle(&mut app);
    let (due, tre) = (center_of(&output, "due"), center_of(&output, "tre"));

    let seek = driver.click(&mut app, due, egui::Modifiers::NONE);
    assert_eq!(seek, Some(50));
    driver.click(&mut app, tre, egui::Modifiers::SHIFT);
    driver.frame(&mut app, vec![DELETE], egui::Modifiers::NONE);

    // From the middle of the pause before "due" (1.7 s) to the middle of
    // the one after "tre" (4.2 s), closed up.
    assert_eq!(clips(&app), [(0, 43), (43, 188)]);
    let text = transcript_text(&driver.settle(&mut app));
    assert!(text.contains("quattro"), "{text}");
    assert!(!text.contains("due") && !text.contains("tre"), "{text}");

    app.undo();
    assert_eq!(clips(&app), [(0, 250)]);
}

#[test]
fn detached_transcript_cuts_once_after_the_text_widget_handles_delete() {
    let mut app = app_with_spoken_clip();
    let mut driver = driver();
    let output = driver.settle(&mut app);
    driver.click(&mut app, center_of(&output, "due"), egui::Modifiers::NONE);
    driver.click(&mut app, center_of(&output, "tre"), egui::Modifiers::SHIFT);
    let child = egui::RawInput {
        events: vec![DELETE],
        ..Default::default()
    };
    driver
        .ctx
        .run_ui(child, |ui| {
            app.show_properties_panel(ui, &[], &[]);
            crate::panel_window::record_input(ui, "properties");
        })
        .textures_delta
        .clear();
    assert!(app.transcript_panel.text_focused);
    app.settings.panels.inspector_window.detached = true;
    driver.ctx.set_embed_viewports(false);
    let mut input = egui::RawInput {
        focused: false,
        ..Default::default()
    };
    eframe::App::raw_input_hook(&mut app, &driver.ctx, &mut input);
    driver
        .ctx
        .run_ui(input, |ui| app.handle_shortcuts(ui))
        .textures_delta
        .clear();
    assert_eq!(clips(&app), [(0, 43), (43, 188)]);
    app.undo();
    assert_eq!(clips(&app), [(0, 250)]);
}

#[test]
fn a_selected_pause_is_cut_down_to_a_short_silence() {
    let mut app = app_with_spoken_clip();
    let mut driver = driver();
    let output = driver.settle(&mut app);
    // The 1.6 s pause between "tre" and "quattro", on a line of its own.
    assert!(transcript_text(&output).contains("tre\n····\nquattro"));
    let pause = center_in(&output, "\n····", "····");
    let left = pause - egui::vec2(5.0, 0.0);
    let right = pause + egui::vec2(5.0, 0.0);
    driver.click(&mut app, left, egui::Modifiers::NONE);
    driver.click(&mut app, right, egui::Modifiers::SHIFT);
    driver.frame(&mut app, vec![DELETE], egui::Modifiers::NONE);

    // 3.4 s + 0.15 s to 5.0 s - 0.15 s.
    assert_eq!(clips(&app), [(0, 89), (89, 218)]);
}

/// Selects "due" to "tre" and presses Del.
fn cut_due_to_tre(app: &mut VenturiApp) {
    let mut driver = driver();
    let output = driver.settle(app);
    let (due, tre) = (center_of(&output, "due"), center_of(&output, "tre"));
    driver.click(app, due, egui::Modifiers::NONE);
    driver.click(app, tre, egui::Modifiers::SHIFT);
    driver.frame(app, vec![DELETE], egui::Modifiers::NONE);
}

#[test]
fn a_locked_track_is_not_cut() {
    let mut app = app_with_spoken_clip();
    let timeline = app.timeline_id.unwrap();
    app.session.project.timelines[timeline].tracks[1].locked = true;
    cut_due_to_tre(&mut app);
    assert_eq!(clips(&app), [(0, 250)]);
}

#[test]
fn a_cut_spanning_audio_not_yet_transcribed_is_refused() {
    let mut app = app_with_spoken_clip();
    // Seconds 2.2..3.2 were never transcribed: speech may hide there.
    app.transcript_panel
        .streams
        .get_mut(&(HASH, 0))
        .unwrap()
        .spans = vec![(0.0, 2.2), (3.2, 10.0)];
    cut_due_to_tre(&mut app);
    assert_eq!(clips(&app), [(0, 250)]);
}

#[test]
fn another_project_drops_the_selection() {
    let mut app = app_with_spoken_clip();
    let mut driver = driver();
    let output = driver.settle(&mut app);
    driver.click(&mut app, center_of(&output, "due"), egui::Modifiers::NONE);
    driver.click(&mut app, center_of(&output, "tre"), egui::Modifiers::SHIFT);
    let selection = app.transcript_panel.selection.unwrap();
    let mut other = selection;
    other.key.0 += 1;
    app.transcript_panel.selection = Some(other);
    app.cut_transcript_selection();
    assert_eq!(clips(&app), [(0, 250)]);
}

#[test]
fn del_in_the_transcript_never_deletes_the_selected_clips() {
    let mut app = app_with_spoken_clip();
    let clip_id = app.session.project.timelines[app.timeline_id.unwrap()].tracks[1].clips[0].id;
    app.timeline_state.selected.insert((1, clip_id));
    let mut driver = driver();
    let output = driver.settle(&mut app);
    // A caret in the text, nothing selected.
    driver.click(&mut app, center_of(&output, "due"), egui::Modifiers::NONE);
    driver.frame(&mut app, vec![DELETE], egui::Modifiers::NONE);
    assert_eq!(clips(&app), [(0, 250)]);
}

#[test]
fn del_deletes_clips_once_the_transcript_loses_the_focus() {
    let mut app = app_with_spoken_clip();
    let clip_id = app.session.project.timelines[app.timeline_id.unwrap()].tracks[1].clips[0].id;
    let mut driver = driver();
    let output = driver.settle(&mut app);
    driver.click(&mut app, center_of(&output, "due"), egui::Modifiers::NONE);
    driver.click(&mut app, egui::pos2(10.0, 590.0), egui::Modifiers::NONE);
    app.timeline_state.selected.insert((1, clip_id));
    driver.frame(&mut app, vec![DELETE], egui::Modifiers::NONE);
    assert_eq!(clips(&app), []);
}

#[test]
fn ctrl_f_finds_and_enter_jumps_between_matches() {
    let mut app = app_with_spoken_clip();
    let mut driver = driver();
    let output = driver.settle(&mut app);
    driver.click(&mut app, center_of(&output, "uno"), egui::Modifiers::NONE);
    let key = |key, modifiers| egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    };
    driver.frame(
        &mut app,
        vec![key(egui::Key::F, egui::Modifiers::COMMAND)],
        egui::Modifiers::COMMAND,
    );
    driver.frame(&mut app, vec![], egui::Modifiers::NONE);
    driver.frame(
        &mut app,
        vec![egui::Event::Text("TR".into())],
        egui::Modifiers::NONE,
    );
    assert_eq!(app.transcript_panel.search, "TR");
    assert!(!app.viewer_fullscreen);

    // "tre", then "quattro", then back.
    let (_, seek) = driver.frame(
        &mut app,
        vec![key(egui::Key::Enter, egui::Modifiers::NONE)],
        egui::Modifiers::NONE,
    );
    assert_eq!(seek, Some(75));
    let (_, seek) = driver.frame(
        &mut app,
        vec![key(egui::Key::ArrowDown, egui::Modifiers::NONE)],
        egui::Modifiers::NONE,
    );
    assert_eq!(seek, Some(125));
    let (_, seek) = driver.frame(
        &mut app,
        vec![key(egui::Key::Enter, egui::Modifiers::SHIFT)],
        egui::Modifiers::SHIFT,
    );
    assert_eq!(seek, Some(75));
}

#[test]
fn clicking_elsewhere_takes_the_focus_from_the_transcript() {
    let mut app = app_with_spoken_clip();
    let mut driver = driver();
    let output = driver.settle(&mut app);
    let (due, tre) = (center_of(&output, "due"), center_of(&output, "tre"));
    driver.click(&mut app, due, egui::Modifiers::NONE);
    driver.click(&mut app, tre, egui::Modifiers::SHIFT);
    assert!(app.transcript_panel.text_focused && app.transcript_panel.selection.is_some());
    driver.click(&mut app, egui::pos2(10.0, 590.0), egui::Modifiers::NONE);
    assert!(!app.transcript_panel.text_focused);
}

#[test]
fn the_word_played_stays_lit_through_the_pause_after_it() {
    let mut app = app_with_spoken_clip();
    let mut driver = driver();
    driver.settle(&mut app);
    // 4.0 s: in the pause between "tre" (3.0-3.4 s) and "quattro".
    app.timeline_state.playhead = 100;
    let output = driver.settle(&mut app);
    let underlined: Vec<String> = output
        .shapes
        .iter()
        .filter_map(|s| match &s.shape {
            egui::Shape::Text(t) => Some(t),
            _ => None,
        })
        .flat_map(|t| {
            t.galley
                .job
                .sections
                .iter()
                .filter(|section| section.format.underline.width >= 2.0)
                .map(|section| {
                    t.galley.job.text[section.byte_range.start.0..section.byte_range.end.0]
                        .to_owned()
                })
        })
        .collect();
    assert_eq!(underlined, ["tre"]);
}

#[test]
fn ctrl_wheel_over_the_text_changes_its_size() {
    let mut app = app_with_spoken_clip();
    let mut driver = driver();
    let output = driver.settle(&mut app);
    let size = app.settings.panels.transcript_font_size;
    let pos = center_of(&output, "due");
    let wheel = egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Line,
        delta: egui::vec2(0.0, 1.0),
        modifiers: egui::Modifiers::COMMAND,
        phase: egui::TouchPhase::Move,
    };
    driver.frame(
        &mut app,
        vec![egui::Event::PointerMoved(pos)],
        egui::Modifiers::NONE,
    );
    driver.frame(&mut app, vec![wheel], egui::Modifiers::COMMAND);
    assert!(app.settings.panels.transcript_font_size > size);
}

#[test]
fn keys_typed_into_the_text_leave_the_selection_alone() {
    let mut app = app_with_spoken_clip();
    let mut driver = driver();
    let output = driver.settle(&mut app);
    let (due, tre) = (center_of(&output, "due"), center_of(&output, "tre"));
    driver.click(&mut app, due, egui::Modifiers::NONE);
    driver.click(&mut app, tre, egui::Modifiers::SHIFT);
    let selected = app.transcript_panel.selection.map(|s| (s.first, s.last));
    driver.frame(
        &mut app,
        vec![egui::Event::Text(" ".into())],
        egui::Modifiers::NONE,
    );
    assert_eq!(
        app.transcript_panel.selection.map(|s| (s.first, s.last)),
        selected
    );
}

#[test]
fn the_cross_in_the_search_field_clears_it() {
    let mut app = app_with_spoken_clip();
    app.transcript_panel.search = "tre".into();
    let mut driver = driver();
    driver.settle(&mut app);
    let field = driver
        .ctx
        .read_response(egui::Id::new("transcript_search"))
        .unwrap()
        .rect;
    let cross = egui::pos2(field.right() - CLEAR_BUTTON_WIDTH / 2.0, field.center().y);
    driver.click(&mut app, cross, egui::Modifiers::NONE);
    assert_eq!(app.transcript_panel.search, "");
}

#[test]
fn with_no_language_installed_the_panel_sends_to_the_settings() {
    let mut app = app_with_spoken_clip();
    app.langpacks = crate::langpacks::Langpacks::with(Vec::new());
    let mut driver = driver();
    let output = driver.settle(&mut app);
    assert!(app.transcript_panel.streams.is_empty());
    let text = transcript_text(&output);
    assert!(!text.contains("due"), "{text}");
    driver.click(
        &mut app,
        center_of(&output, &t!("transcript.get_language")),
        egui::Modifiers::NONE,
    );
    assert!(app.settings_dialog.is_some());
}

#[test]
fn each_language_has_its_own_transcript() {
    let mut app = app_with_spoken_clip();
    let english = transcript::language("en").unwrap();
    app.langpacks = crate::langpacks::Langpacks::with(vec![italian(), english]);
    let mut driver = driver();
    let output = driver.settle(&mut app);
    assert!(transcript_text(&output).contains("Italiano"));
    app.transcript_panel.language = Some(english);
    driver.settle(&mut app);
    assert_eq!(app.transcript_panel.streams_language, Some("en"));
    assert!(
        app.transcript_panel
            .streams
            .values()
            .all(|c| c.model == english.repo)
    );
}

#[test]
fn parakeets_words_are_dropped_when_another_language_places_them() {
    let mut app = app_with_spoken_clip();
    let parakeet =
        |languages| crate::langpacks::Langpacks::with(languages).with_engine(Engine::Parakeet);
    app.langpacks = parakeet(Vec::new());
    app.poll_transcription();
    app.transcript_panel
        .load_stream((HASH, 0), Cache::default());

    app.poll_transcription();
    assert!(app.transcript_panel.loaded_cache(&(HASH, 0)).is_some());

    let revision = app.transcript_panel.streams_revision();
    app.langpacks = parakeet(vec![italian()]);
    app.poll_transcription();
    assert!(app.transcript_panel.loaded_cache(&(HASH, 0)).is_none());
    assert_ne!(app.transcript_panel.streams_revision(), revision);
}

/// `cargo test --release -p vv-app transcript_frame_cost -- --ignored --nocapture`
#[test]
#[ignore = "benchmark"]
fn transcript_frame_cost() {
    const SYLLABLES: [&str; 12] = [
        "ra", "to", "ve", "chi", "an", "do", "per", "si", "lo", "men", "ta", "re",
    ];
    for minutes in [10.0, 30.0, 60.0, 120.0] {
        let secs: f64 = minutes * 60.0;
        let mut seed = 7u64;
        let mut next = move || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            (seed >> 33) as usize
        };
        let (mut words, mut at) = (Vec::new(), 0.5);
        while at < secs - 3.0 {
            let text: String = (0..1 + next() % 3)
                .map(|_| SYLLABLES[next() % 12])
                .collect();
            words.push(Word {
                start: at,
                end: at + 0.3,
                text,
                confidence: if next() % 10 == 0 { 0.4 } else { 0.95 },
            });
            at += 0.3 + [0.08, 0.08, 0.1, 0.12, 0.08, 0.8, 0.1, 2.0][next() % 8];
        }
        let count = words.len();
        let mut app = app_with_words(secs, words);
        let mut driver = driver();
        let measure = |driver: &mut Driver,
                       app: &mut VenturiApp,
                       name: &str,
                       step: &mut dyn FnMut(&mut VenturiApp)| {
            let (mut ui_ms, mut tess_ms) = (Vec::new(), Vec::new());
            for _ in 0..40 {
                step(app);
                let started = std::time::Instant::now();
                let (output, _) = driver.frame(app, vec![], egui::Modifiers::NONE);
                ui_ms.push(started.elapsed().as_secs_f64() * 1e3);
                let started = std::time::Instant::now();
                driver.ctx.tessellate(output.shapes, 1.0);
                tess_ms.push(started.elapsed().as_secs_f64() * 1e3);
            }
            let stats = |v: &mut Vec<f64>| {
                v.sort_by(f64::total_cmp);
                (v.iter().sum::<f64>() / v.len() as f64, v[v.len() - 1])
            };
            let (ui, ui_max) = stats(&mut ui_ms);
            let (tess, tess_max) = stats(&mut tess_ms);
            println!(
                "{minutes:>4} min {count:>6} words | {name:<26} ui {ui:7.2} ms (max {ui_max:7.2}) | tessellate {tess:6.2} ms (max {tess_max:6.2})"
            );
        };
        app.properties_tab = PropertiesTab::Audio;
        driver.settle(&mut app);
        measure(&mut driver, &mut app, "tab hidden", &mut |_| {});
        app.properties_tab = PropertiesTab::Transcript;
        driver.settle(&mut app);
        measure(&mut driver, &mut app, "static", &mut |_| {});
        measure(
            &mut driver,
            &mut app,
            "playing (word changes)",
            &mut |app| {
                app.timeline_state.playhead += 3;
            },
        );
        measure(
            &mut driver,
            &mut app,
            "doc rebuilt every frame",
            &mut |app| {
                app.transcript_panel.streams_revision += 1;
            },
        );
        app.transcript_panel.search = "ra".into();
        measure(&mut driver, &mut app, "search \"ra\", static", &mut |_| {});
        app.transcript_panel.search.clear();
        let text_id = egui::Id::new("transcript_text");
        let mut state = egui::TextEdit::load_state(&driver.ctx, text_id).unwrap_or_default();
        state
            .cursor
            .set_char_range(Some(egui::text::CCursorRange::two(
                egui::text::CCursor::new(10),
                egui::text::CCursor::new(400),
            )));
        state.store(&driver.ctx, text_id);
        driver.ctx.memory_mut(|m| m.request_focus(text_id));
        measure(&mut driver, &mut app, "selection, static", &mut |_| {});
        println!();
    }
}
