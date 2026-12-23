use super::*;
use vv_core::Track;

fn temp_dir(name: &str) -> vv_media::test_support::TempDir {
    vv_media::test_support::TempDir::new(&format!("vv-voiceover-{name}"))
}

/// A timeline at 25 fps with a video track and an armed audio track holding
/// a 4 s clip.
fn app_with_armed_track() -> (VenturiApp, TimelineId) {
    let mut app = VenturiApp::default();
    let mut audio = Track::new(TrackKind::Audio);
    audio.armed = true;
    audio.insert_sorted(Clip::from_source_range(
        app.session.project.alloc_clip_id(),
        ClipSource::SolidColor,
        0,
        100,
        0,
        Rational::one(),
    ));
    let timeline = app.session.project.timelines.insert(vv_core::Timeline {
        name: "T".into(),
        fps: Rational::new(25, 1),
        resolution: (320, 240),
        tracks: vec![Track::new(TrackKind::Video), audio],
        markers: Vec::new(),
        master: Default::default(),
    });
    app.timeline_id = Some(timeline);
    (app, timeline)
}

fn one_second_take() -> Take {
    Take {
        samples: (0..48_000).map(|i| (i as f32 * 0.03).sin() * 0.3).collect(),
        sample_rate: 48_000,
        channels: 1,
    }
}

#[test]
fn takes_are_numbered_past_the_ones_already_there_in_any_format() {
    let dir = temp_dir("names");
    let mp3 = AudioFileFormat::Mp3;
    assert_eq!(next_take_path(&dir, mp3), dir.join("Voiceover 001.mp3"));
    std::fs::write(dir.join("Voiceover 001.wav"), b"").unwrap();
    std::fs::write(dir.join("Voiceover 002.mp3"), b"").unwrap();
    std::fs::write(dir.join("Voiceover 004.flac"), b"").unwrap();
    assert_eq!(
        next_take_path(&dir, mp3),
        dir.join("Voiceover 003.mp3"),
        "001 is taken by a WAV"
    );
}

#[test]
fn an_armed_track_waits_for_a_saved_project() {
    let dir = temp_dir("guard");
    let (mut app, _) = app_with_armed_track();
    assert!(!app.prepare_take());
    assert!(app.timeline_state.record_needs_save);
    app.session.set_path(Some(dir.join("project.vvproj")));
    app.timeline_state.record_needs_save = false;
    assert!(app.prepare_take());
    assert!(!app.timeline_state.record_needs_save);

    app.session.set_path(None);
    app.settings.recording_dir = Some(dir.to_path_buf());
    assert!(
        app.prepare_take(),
        "a folder of its own needs no saved project"
    );
    app.settings.recording_dir = None;
    let audio = 1;
    app.session.project.timelines[app.timeline_id.unwrap()].tracks[audio].armed = false;
    assert!(app.prepare_take(), "nothing armed, nothing to save first");
}

#[test]
fn a_take_is_saved_next_to_the_project_and_overwrites_the_track_in_one_step() {
    let dir = temp_dir("place");
    let (mut app, timeline) = app_with_armed_track();
    app.session.set_path(Some(dir.join("project.vvproj")));
    let steps_before = app.session.history.labels().count();

    let recordings = app.recordings_dir().unwrap();
    app.place_take(&recordings, timeline, 25, &[1], &one_second_take())
        .unwrap();

    let format = AudioFileFormat::resolve(None);
    let file = format!("Voiceover 001.{}", format.extension());
    let take_file = dir.join(RECORDINGS_DIR).join(file);
    assert!(take_file.exists());
    let spans = |app: &VenturiApp| -> Vec<(FrameIdx, FrameIdx, bool)> {
        app.session.project.timelines[timeline].tracks[1]
            .clips
            .iter()
            .map(|c| {
                let recorded = matches!(c.source, ClipSource::Media(_));
                (
                    c.timeline_start,
                    c.timeline_start + c.timeline_len,
                    recorded,
                )
            })
            .collect()
    };
    assert_eq!(
        spans(&app),
        [(0, 25, false), (25, 50, true), (50, 100, false)],
        "the second of the take replaced what was under it"
    );
    assert!(
        !app.session.project.timelines[timeline].tracks[1].armed,
        "disarmed after the take"
    );
    assert_eq!(app.session.history.labels().count(), steps_before + 1);
    assert_eq!(
        app.session.history.labels().last(),
        Some(CommandLabel::RecordVoiceover)
    );

    app.session.history.undo(&mut app.session.project);
    assert_eq!(spans(&app), [(0, 100, false)]);
    assert!(app.session.project.timelines[timeline].tracks[1].armed);
    assert!(
        app.session
            .project
            .media_pool
            .values()
            .all(|m| m.path != take_file)
    );
}

#[test]
fn the_live_waveform_grows_by_whole_blocks_as_the_take_arrives() {
    let mut take = Take {
        samples: Vec::new(),
        sample_rate: 1000,
        channels: 2,
    };
    let (mut peaks, mut done) = (Vec::new(), 0);
    // 25 frames: two blocks of 10 and 5 frames still waiting.
    take.samples = (0..25)
        .flat_map(|i| [i as f32 / 100.0, -0.9 * (i == 3) as i32 as f32])
        .collect();
    extend_peaks(&mut peaks, &mut done, &take);
    assert_eq!(peaks, [0.9, 0.19]);
    assert_eq!(done, 20);

    take.samples.extend([0.5, 0.0].repeat(5));
    extend_peaks(&mut peaks, &mut done, &take);
    assert_eq!(peaks, [0.9, 0.19, 0.5]);
    assert_eq!(done, 30);
}

fn target(app: &mut VenturiApp, timeline: TimelineId, dir: &Path) -> TakeTarget {
    TakeTarget {
        epoch: app.session.epoch(),
        timeline,
        start: 25,
        id: mark_take(&mut app.session.project.timelines[timeline], &[1]),
        dir: dir.join(RECORDINGS_DIR),
    }
}

#[test]
fn a_take_lands_in_the_folder_it_started_with() {
    let dir = temp_dir("folder-changed");
    let (mut app, timeline) = app_with_armed_track();
    app.settings.recording_dir = Some(dir.join(RECORDINGS_DIR));
    let target = target(&mut app, timeline, &dir);

    app.settings.recording_dir = None;
    assert!(app.recordings_dir().is_none());
    app.save_take(&target, &one_second_take());

    assert!(app.project_error.is_none(), "{:?}", app.project_error);
    let clips = &app.session.project.timelines[timeline].tracks[1].clips;
    let recorded = clips
        .iter()
        .find_map(|c| match c.source {
            ClipSource::Media(id) => Some(&app.session.project.media_pool[id].path),
            _ => None,
        })
        .expect("the take is on its track");
    assert!(recorded.exists());
    assert_eq!(recorded.parent(), Some(target.dir.as_path()));
}

fn assert_kept_only_as_file(app: &VenturiApp, dir: &Path) {
    let files: Vec<_> = std::fs::read_dir(dir.join(RECORDINGS_DIR))
        .unwrap()
        .map(|f| f.unwrap().path())
        .collect();
    assert_eq!(files.len(), 1);
    let message = app.project_error.as_ref().unwrap();
    assert!(message.contains(&files[0].display().to_string()));
    assert!(
        app.session
            .project
            .media_pool
            .values()
            .all(|m| m.path != files[0])
    );
}

#[test]
fn a_take_whose_timeline_was_undone_is_kept_as_a_file_and_redo_still_works() {
    let dir = temp_dir("no-timeline");
    let mut app = VenturiApp::default();
    app.settings.recording_dir = Some(dir.join(RECORDINGS_DIR));
    let timeline = app.create_timeline("A".into(), Rational::new(25, 1), (64, 48));
    app.open_timeline(timeline);
    let target = target(&mut app, timeline, &dir);
    assert_eq!(app.remaining_tracks(&target), [1]);

    app.undo();
    app.save_take(&target, &one_second_take());

    assert_kept_only_as_file(&app, &dir);
    app.redo();
    assert!(app.session.project.timelines.contains_key(timeline));
}

#[test]
fn a_take_follows_its_track_when_others_are_removed() {
    let dir = temp_dir("track-shift");
    let (mut app, timeline) = app_with_armed_track();
    app.settings.recording_dir = Some(dir.join(RECORDINGS_DIR));
    let mut add_audio = || {
        vv_core::edit::add_track(
            &mut app.session.project,
            &mut app.session.history,
            timeline,
            TrackKind::Audio,
        )
    };
    let (recorded, last) = (add_audio(), add_audio());
    let mut target = target(&mut app, timeline, &dir);
    target.id = mark_take(&mut app.session.project.timelines[timeline], &[recorded]);
    let remove = |app: &mut VenturiApp, track| {
        app.session.history.do_command(
            &mut app.session.project,
            Box::new(vv_core::RemoveTrack::new(timeline, track)),
        );
    };

    remove(&mut app, last);
    remove(&mut app, 1);
    app.save_take(&target, &one_second_take());
    let tracks = &app.session.project.timelines[timeline].tracks;
    assert_eq!(tracks[recorded - 1].clips.len(), 1);
    assert_eq!(app.project_error, None);
    std::fs::remove_dir_all(&target.dir).unwrap();
    app.undo();
    app.undo();
    app.undo();
    assert_eq!(app.remaining_tracks(&target), [recorded]);

    remove(&mut app, recorded);
    app.save_take(&target, &one_second_take());
    assert_kept_only_as_file(&app, &dir);
    let tracks = &app.session.project.timelines[timeline].tracks;
    assert!(tracks[recorded].clips.is_empty(), "the track after it");
    app.undo();
    assert_eq!(app.remaining_tracks(&target), [recorded]);
}

#[test]
fn a_take_does_not_land_in_another_project_with_the_same_timeline_id() {
    let dir = temp_dir("other-project");
    let (mut app, timeline) = app_with_armed_track();
    let target = target(&mut app, timeline, &dir);
    let same_ids = app.session.project.clone();
    app.session.replace_project(same_ids, None);

    app.save_take(&target, &one_second_take());

    assert_kept_only_as_file(&app, &dir);
    let track = &app.session.project.timelines[timeline].tracks[1];
    assert_eq!(track.clips.len(), 1);
}
