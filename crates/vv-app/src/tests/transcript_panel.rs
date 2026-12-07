use super::*;
use vv_session::transcript::Word;

const HASH: u64 = 42;

/// 10 s of speech on A1 at 25 fps, its words already transcribed.
fn app_with_spoken_clip() -> VenturiApp {
    let mut app = VenturiApp::default();
    let media = app.session.project.media_pool.insert(vv_core::MediaItem {
        path: "/tmp/vv-transcript-test.wav".into(),
        meta: vv_core::MediaMeta {
            duration_frames: 250,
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
        250,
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
    let word = |start, end, text: &str| Word {
        start,
        end,
        text: text.into(),
        confidence: 1.0,
    };
    app.transcript_panel.streams.insert(
        (HASH, 0),
        Cache {
            spans: vec![(0.0, 10.0)],
            words: vec![
                word(1.0, 1.4, "uno"),
                word(2.0, 2.4, "due"),
                word(3.0, 3.4, "tre"),
                word(5.0, 5.6, "quattro"),
            ],
            ..Default::default()
        },
    );
    app.settings.panels.transcript_open = true;
    app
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
        let mut output = self.ctx.run_ui(input, |ui| {
            seek = app.show_transcript_panel(ui.ctx());
            app.handle_shortcuts(ui);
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

fn center_of(output: &egui::FullOutput, text: &str) -> egui::Pos2 {
    output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Text(t) if t.galley.text() == text => Some(t.pos + t.galley.size() / 2.0),
            _ => None,
        })
        .unwrap_or_else(|| panic!("{text:?} is not visible"))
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
    let mut driver = Driver {
        ctx: egui::Context::default(),
        time: 0.0,
    };
    let output = driver.settle(&mut app);
    let (due, tre) = (center_of(&output, "due"), center_of(&output, "tre"));

    let seek = driver.click(&mut app, due, egui::Modifiers::NONE);
    assert_eq!(seek, Some(50));
    driver.click(&mut app, tre, egui::Modifiers::SHIFT);

    let delete = egui::Event::Key {
        key: egui::Key::Delete,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    };
    driver.frame(&mut app, vec![delete], egui::Modifiers::NONE);

    // From the middle of the pause before "due" (1.7 s) to the middle of
    // the one after "tre" (4.2 s), closed up.
    assert_eq!(clips(&app), [(0, 43), (43, 188)]);
    let output = driver.settle(&mut app);
    let texts: Vec<_> = output
        .shapes
        .iter()
        .filter_map(|s| match &s.shape {
            egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
            _ => None,
        })
        .collect();
    assert!(texts.iter().any(|t| t == "quattro"));
    assert!(!texts.iter().any(|t| t == "due" || t == "tre"), "{texts:?}");

    app.undo();
    assert_eq!(clips(&app), [(0, 250)]);
}

#[test]
fn del_deletes_clips_when_the_transcript_did_not_get_the_last_click() {
    let mut app = app_with_spoken_clip();
    let mut driver = Driver {
        ctx: egui::Context::default(),
        time: 0.0,
    };
    let output = driver.settle(&mut app);
    driver.click(&mut app, center_of(&output, "due"), egui::Modifiers::NONE);
    assert!(app.transcript_panel.owns_delete());
    driver.click(&mut app, egui::pos2(790.0, 590.0), egui::Modifiers::NONE);
    assert!(!app.transcript_panel.owns_delete());
}
