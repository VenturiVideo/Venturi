use super::*;
use vv_session::transcript::Word;

const HASH: u64 = 4242;

/// A 4 s audio clip on A1 at 25 fps, its dialog open with nothing to
/// analyze, and the sender of the dialog's analysis events.
fn app_with_dialog() -> (VenturiApp, mpsc::Sender<AnalysisEvent>) {
    let mut app = VenturiApp::default();
    let media = app.session.project.media_pool.insert(vv_core::MediaItem {
        path: "/tmp/vv-silence-dialog-test.wav".into(),
        meta: vv_core::MediaMeta {
            duration_frames: 100,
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
    let clip_id = app.session.project.alloc_clip_id();
    let mut audio = Track::new(TrackKind::Audio);
    audio.clips.push(vv_core::Clip::from_source_range(
        clip_id,
        vv_core::ClipSource::Media(media),
        0,
        100,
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
    let (tx, events) = mpsc::channel();
    app.silence_dialog = Some(SilenceDialog {
        timeline_id,
        targets: vec![(1, clip_id)],
        transcripts: HashMap::new(),
        transcripts_revision: app.transcript_panel.streams_revision(),
        analyzing: 0,
        total_secs: 0.0,
        done_secs: 0.0,
        current_secs: 0.0,
        events,
        error: None,
    });
    (app, tx)
}

fn show(app: &mut VenturiApp) {
    let ctx = egui::Context::default();
    ctx.run_ui(egui::RawInput::default(), |ui| {
        app.show_silence_dialog(ui.ctx())
    })
    .textures_delta
    .clear();
}

#[test]
fn a_transcription_finishing_with_the_dialog_open_protects_its_words() {
    let (mut app, _tx) = app_with_dialog();
    show(&mut app);
    let word = Word {
        start: 1.0,
        end: 1.5,
        text: "ciao".into(),
        confidence: 1.0,
    };
    app.transcript_panel.load_stream(
        (HASH, 0),
        transcript::Cache {
            spans: vec![(0.0, 4.0)],
            words: vec![word],
            ..Default::default()
        },
    );

    show(&mut app);

    let dialog = app.silence_dialog.as_ref().unwrap();
    assert_eq!(dialog.transcripts[&(HASH, 0)].words.len(), 1);
}

#[test]
fn an_analysis_finishing_after_its_timeline_is_gone_closes_the_dialog() {
    let (mut app, tx) = app_with_dialog();
    let timeline_id = app.timeline_id.unwrap();
    app.silence_dialog.as_mut().unwrap().analyzing = 1;
    app.session.project.timelines.remove(timeline_id);
    app.timeline_id = None;
    tx.send(AnalysisEvent::Done(Ok(()))).unwrap();

    show(&mut app);

    assert!(app.silence_dialog.is_none());
}
