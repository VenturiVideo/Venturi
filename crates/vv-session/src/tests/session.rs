use super::*;
use crate::export::{ExportError, ExportSettings};
use crate::relink_job::RelinkRequest;
use crate::{RelinkEnd, SessionEvent, Waker};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use vv_core::edit::{self, MediaInsert, RangeDelete, TargetTracks};
use vv_core::{AddEntities, CommandLabel, FrameIdx, MediaId, Rational, Timeline, Track, TrackKind};
use vv_media::test_support::TempDir;

fn test_dir(name: &str) -> TempDir {
    TempDir::new(&format!("vv-session-{name}"))
}

/// 2 s of 64x48 video at 25 fps with a sine track.
fn clip_file(dir: &Path, name: &str) -> PathBuf {
    let path = dir.join(name);
    vv_media::test_support::ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc=size=64x48:rate=25:duration=2",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000:duration=2",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
        ],
        &path,
    );
    path
}

/// Ticks until no job is left, returning every event.
fn run_jobs(session: &mut Session) -> Vec<SessionEvent> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let mut events = Vec::new();
    loop {
        events.extend(session.tick());
        if !session.has_running_jobs() {
            return events;
        }
        assert!(std::time::Instant::now() < deadline, "jobs never finished");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

fn timeline() -> Timeline {
    Timeline {
        name: "Timeline 1".into(),
        fps: Rational::new(25, 1),
        resolution: (64, 48),
        tracks: vec![Track::new(TrackKind::Video), Track::new(TrackKind::Audio)],
        markers: Vec::new(),
        master: Default::default(),
    }
}

fn add_timeline(session: &mut Session) -> TimelineId {
    let mut add = AddEntities::new(CommandLabel::NewTimeline);
    let (id, _) = add.timeline(&mut session.project, timeline(), None);
    session
        .history
        .do_command(&mut session.project, Box::new(add));
    id
}

fn insert_whole(session: &mut Session, timeline: TimelineId, media: MediaId, start: FrameIdx) {
    let len = session.project.media_pool[media].meta.duration_frames;
    edit::insert_media(
        &mut session.project,
        &mut session.history,
        timeline,
        MediaInsert {
            media_id: media,
            source_in: 0,
            source_out: len,
            video: true,
            audio: true,
        },
        start,
        TargetTracks {
            video: Some(0),
            audio: None,
        },
    )
    .unwrap();
}

#[cfg(unix)]
#[test]
fn an_import_does_not_report_the_media_it_added_to_a_replaced_project() {
    let dir = test_dir("import-replaced");
    let a = clip_file(&dir, "a.mp4");
    // Probing a pipe waits for a writer: the import is still running after `a`.
    let pipe = dir.join("pipe.mp4");
    let made = std::process::Command::new("mkfifo").arg(&pipe).status();
    assert!(made.unwrap().success());
    let mut session = Session::default();
    session.import_media(vec![a, pipe.clone()]);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while session.project.media_pool.is_empty() {
        assert!(std::time::Instant::now() < deadline, "`a` never imported");
        session.tick();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(session.is_importing());

    session.new_project();
    drop(std::fs::OpenOptions::new().write(true).open(&pipe).unwrap());

    let events = run_jobs(&mut session);
    let Some(SessionEvent::ImportFinished {
        imported, errors, ..
    }) = events.last()
    else {
        panic!("{events:?}");
    };
    assert!(imported.is_empty());
    assert_eq!(errors.len(), 1);
}

#[test]
fn import_adds_the_media_in_order_and_reports_the_failures() {
    let dir = test_dir("import");
    let a = clip_file(&dir, "a.mp4");
    let b = clip_file(&dir, "b.mp4");
    let wakes = Arc::new(AtomicUsize::new(0));
    let mut session = Session::default();
    session.set_waker(Waker::new({
        let wakes = wakes.clone();
        move || {
            wakes.fetch_add(1, Ordering::Relaxed);
        }
    }));

    let job = session.import_media(vec![a.clone(), dir.join("missing.mp4"), b, a]);
    let events = run_jobs(&mut session);

    assert!(matches!(events[0], SessionEvent::ImportStarted { job: j } if j == job));
    let added: Vec<MediaId> = events
        .iter()
        .filter_map(|e| match e {
            SessionEvent::MediaAdded { media_id, .. } => Some(*media_id),
            _ => None,
        })
        .collect();
    let names: Vec<String> = added
        .iter()
        .map(|&id| crate::file_label(&session.project.media_pool[id].path))
        .collect();
    assert_eq!(names, ["a.mp4", "b.mp4"]);
    let Some(SessionEvent::ImportFinished {
        imported, errors, ..
    }) = events.last()
    else {
        panic!("the import must finish last");
    };
    assert_eq!(imported, &added);
    assert_eq!(errors.len(), 1);
    assert!(errors[0].starts_with("missing.mp4: "), "{errors:?}");
    assert!(session.has_unsaved_changes());
    assert!(wakes.load(Ordering::Relaxed) > 0);
}

#[test]
fn an_import_is_one_undo_step_with_what_the_host_joins_to_it() {
    let dir = test_dir("import-undo");
    let files = vec![clip_file(&dir, "a.mp4"), clip_file(&dir, "b.mp4")];
    let mut session = Session::default();
    let job = session.import_media(files);
    let events = run_jobs(&mut session);
    assert!(
        events
            .iter()
            .any(|e| matches!(e, SessionEvent::MediaAdded { .. }))
    );

    let mut add = AddEntities::new(CommandLabel::NewTimeline);
    let (timeline, _) = add.timeline(&mut session.project, timeline(), None);
    session.join_import(job, Box::new(add));
    let media: Vec<MediaId> = session.project.media_pool.keys().collect();

    assert_eq!(
        session.history.labels().collect::<Vec<_>>(),
        vec![CommandLabel::ImportMedia]
    );
    session.history.undo(&mut session.project);
    assert!(session.project.media_pool.is_empty());
    assert!(session.project.timelines.is_empty());
    session.history.redo(&mut session.project);
    assert_eq!(session.project.media_pool.keys().collect::<Vec<_>>(), media);
    assert!(session.project.timelines.contains_key(timeline));
}

#[test]
fn an_edit_or_another_import_in_between_starts_a_new_step() {
    let mut session = Session::default();
    let new_timeline = |session: &mut Session| {
        let mut add = AddEntities::new(CommandLabel::NewTimeline);
        add.timeline(&mut session.project, timeline(), None);
        Box::new(add)
    };

    let add = new_timeline(&mut session);
    session.join_import(1, add);
    let add = new_timeline(&mut session);
    session.history.do_command(&mut session.project, add);
    let add = new_timeline(&mut session);
    session.join_import(1, add);
    let add = new_timeline(&mut session);
    session.join_import(2, add);
    let add = new_timeline(&mut session);
    session.join_import(1, add);

    assert_eq!(session.history.position(), 5);
}

#[test]
fn importing_media_already_in_the_pool_finishes_without_starting() {
    let dir = test_dir("reimport");
    let a = clip_file(&dir, "a.mp4");
    let mut session = Session::default();
    session.import_media(vec![a.clone()]);
    run_jobs(&mut session);

    let job = session.import_media(vec![a]);
    let events = run_jobs(&mut session);

    assert_eq!(events.len(), 1);
    assert!(matches!(
        &events[0],
        SessionEvent::ImportFinished { job: j, imported, errors }
            if *j == job && imported.is_empty() && errors.is_empty()
    ));
}

#[test]
fn saving_and_opening_follow_the_unsaved_state() {
    let dir = test_dir("save");
    let mut session = Session::default();
    assert!(!session.has_unsaved_changes());
    let timeline = add_timeline(&mut session);
    edit::insert_generator(
        &mut session.project,
        &mut session.history,
        timeline,
        edit::Generator::Text,
        0,
        0,
        None,
    );

    let path = dir.join("p.vvproj");
    session.save_to(&path).unwrap();
    assert!(!session.has_unsaved_changes());
    assert_eq!(session.path(), Some(path.as_path()));

    let mut reopened = Session::default();
    reopened.open(&path).unwrap();
    assert!(!reopened.has_unsaved_changes());
    assert_eq!(reopened.path(), Some(path.as_path()));
    assert_eq!(reopened.project.timelines.len(), 1);
    assert!(reopened.open(&dir.join("nope.vvproj")).is_err());
    assert_eq!(
        reopened.path(),
        Some(path.as_path()),
        "a failed open keeps the project"
    );

    reopened.new_project();
    assert!(reopened.project.timelines.is_empty());
    assert_eq!(reopened.path(), None);
}

#[test]
fn import_edit_and_export_without_a_ui() {
    let dir = test_dir("end-to-end");
    let a = clip_file(&dir, "a.mp4");
    let mut session = Session::default();
    session.import_media(vec![a]);
    let media = match run_jobs(&mut session).pop() {
        Some(SessionEvent::ImportFinished { imported, .. }) => imported[0],
        _ => panic!("import expected"),
    };
    let timeline = add_timeline(&mut session);
    insert_whole(&mut session, timeline, media, 0);
    edit::delete_ranges(
        &mut session.project,
        &mut session.history,
        timeline,
        &[(10, 20), (30, 40)],
        &RangeDelete::Ripple,
    );
    session.sync_timeline_media(timeline);
    let total = session.project.timelines[timeline].total_frames();
    assert_eq!(total, 30);
    let item = session
        .project
        .media_pool
        .values()
        .find(|item| item.compound == Some(timeline))
        .unwrap();
    assert_eq!(item.meta.duration_frames, 30);

    let output = dir.join("out.mp4");
    let (job, progress) = session
        .export(timeline, ExportSettings::new(output.clone()), 0..total)
        .unwrap();
    let events = run_jobs(&mut session);

    assert!(matches!(
        events.as_slice(),
        [SessionEvent::ExportFinished { job: j, result: Ok(()) }] if *j == job
    ));
    assert!(progress.lock().unwrap().done);
    let frames = vv_media::probe(&output).unwrap().duration_frames;
    assert!((29..=30).contains(&frames), "frames={frames}");
}

#[test]
fn a_new_project_resyncs_its_timeline_media_from_the_first_edit() {
    let mut session = Session::default();
    let insert_solid = |session: &mut Session, timeline| {
        edit::insert_generator(
            &mut session.project,
            &mut session.history,
            timeline,
            edit::Generator::SolidColor,
            0,
            0,
            None,
        );
        session.sync_timeline_media(timeline);
    };
    let timeline = add_timeline(&mut session);
    insert_solid(&mut session, timeline);

    session.new_project();
    let timeline = add_timeline(&mut session);
    insert_solid(&mut session, timeline);

    let item = session
        .project
        .media_pool
        .values()
        .find(|item| item.compound == Some(timeline))
        .unwrap();
    assert_eq!(item.meta.duration_frames, 125);
}

#[test]
fn a_cancelled_export_reports_it() {
    let dir = test_dir("export-cancel");
    let mut session = Session::default();
    let timeline = add_timeline(&mut session);
    edit::insert_generator(
        &mut session.project,
        &mut session.history,
        timeline,
        edit::Generator::SolidColor,
        0,
        0,
        None,
    );
    let (job, progress) = session
        .export(timeline, ExportSettings::new(dir.join("out.mp4")), 0..125)
        .unwrap();
    assert!(
        session
            .export(timeline, ExportSettings::new(dir.join("other.mp4")), 0..125)
            .is_none(),
        "one export at a time"
    );
    assert!(session.cancel_export(job));
    let events = run_jobs(&mut session);

    // A very fast machine may finish before seeing the flag.
    match events.as_slice() {
        [SessionEvent::ExportFinished { result: Err(e), .. }] => {
            assert_eq!(*e, ExportError::Cancelled);
            assert_eq!(progress.lock().unwrap().error, Some(ExportError::Cancelled));
        }
        [SessionEvent::ExportFinished { result: Ok(()), .. }] => {}
        _ => panic!("one ExportFinished expected"),
    }
}

#[test]
fn relink_by_name_is_one_undo_step() {
    let dir = test_dir("relink");
    let moved = dir.join("moved");
    std::fs::create_dir_all(&moved).unwrap();
    let a = clip_file(&dir, "a.mp4");
    let mut session = Session::default();
    session.import_media(vec![a.clone()]);
    run_jobs(&mut session);
    let media = session.media_with_path(&a).unwrap();
    std::fs::rename(&a, moved.join("a.mp4")).unwrap();

    let job = session
        .relink(RelinkRequest::ByName {
            base_dir: dir.to_path_buf(),
            targets: vec![(media, a.clone())],
        })
        .unwrap();
    let events = run_jobs(&mut session);

    let [
        SessionEvent::RelinkFinished {
            job: j,
            end:
                RelinkEnd::Done {
                    relinked,
                    not_found,
                },
        },
    ] = events.as_slice()
    else {
        panic!("one finished relink expected");
    };
    assert_eq!(*j, job);
    assert_eq!(relinked, &[media]);
    assert!(not_found.is_none());
    assert_eq!(session.project.media_pool[media].path, moved.join("a.mp4"));
    session.history.undo(&mut session.project);
    assert_eq!(session.project.media_pool[media].path, a);
}

#[test]
fn otio_import_asks_before_reusing_media_with_the_same_name() {
    let dir = test_dir("otio");
    let a = clip_file(&dir, "a.mp4");
    let mut source = Session::default();
    source.import_media(vec![a]);
    let media = match run_jobs(&mut source).pop() {
        Some(SessionEvent::ImportFinished { imported, .. }) => imported[0],
        _ => panic!("import expected"),
    };
    let timeline = add_timeline(&mut source);
    insert_whole(&mut source, timeline, media, 0);
    let otio = dir.join("edit.otio");
    vv_core::export_otio(&source.project, timeline, &otio, None).unwrap();

    let mut fresh = Session::default();
    fresh.import_otio(&otio).unwrap();
    let events = run_jobs(&mut fresh);
    let [SessionEvent::OtioImported { result, .. }] = events.as_slice() else {
        panic!("no media to share: imported right away");
    };
    assert_eq!(result.timelines.len(), 1);
    assert_eq!(fresh.project.timelines[result.timelines[0]].name, "edit");
    assert!(result.folder.is_some());

    let pool_len = source.project.media_pool.len();
    source.import_otio(&otio).unwrap();
    assert!(
        source.import_otio(&otio).is_none(),
        "one OTIO import at a time"
    );
    let events = run_jobs(&mut source);
    assert!(matches!(
        events.as_slice(),
        [SessionEvent::OtioNeedsDecision { .. }]
    ));
    assert_eq!(source.otio_awaiting_decision(), Some(("edit", 1)));
    source.finish_otio_import(Some(true));
    let Some(SessionEvent::OtioImported { result, .. }) = source.tick().pop() else {
        panic!("the import ends at the next tick");
    };
    assert!(result.added_media.len() == 1, "only the timeline item");
    assert_eq!(source.project.media_pool.len(), pool_len + 1);
    assert!(source.otio_awaiting_decision().is_none());
}

#[test]
fn otio_import_renames_and_opens_only_the_top_level_timeline() {
    let dir = test_dir("otio_compound");
    let time = |value: f64| serde_json::json!({ "OTIO_SCHEMA": "RationalTime.1", "rate": 24.0, "value": value });
    let range = |start: f64, duration: f64| serde_json::json!({ "OTIO_SCHEMA": "TimeRange.1", "start_time": time(start), "duration": time(duration) });
    let otio = serde_json::json!({
        "OTIO_SCHEMA": "Timeline.1",
        "name": "Timeline 1",
        "tracks": { "OTIO_SCHEMA": "Stack.1", "children": [{
            "OTIO_SCHEMA": "Track.1",
            "kind": "Video",
            "children": [{
                "OTIO_SCHEMA": "Stack.1",
                "name": "Fusion Clip 1",
                "source_range": range(0.0, 48.0),
                "metadata": { "Resolve_OTIO": { "Sequence ID": "{a}" } },
                "children": [{
                    "OTIO_SCHEMA": "Track.1",
                    "kind": "Video",
                    "children": [{ "OTIO_SCHEMA": "Gap.1", "source_range": range(0.0, 48.0) }],
                }],
            }],
        }]},
    });
    let path = dir.join("edit.otio");
    std::fs::write(&path, otio.to_string()).unwrap();

    let mut session = Session::default();
    session.import_otio(&path).unwrap();
    let events = run_jobs(&mut session);
    let [SessionEvent::OtioImported { result, .. }] = events.as_slice() else {
        panic!("imported right away");
    };
    assert_eq!(result.timelines.len(), 1);
    assert_eq!(session.project.timelines[result.timelines[0]].name, "edit");
    let names: Vec<&str> = session
        .project
        .timelines
        .values()
        .map(|t| t.name.as_str())
        .collect();
    assert!(names.contains(&"Fusion Clip 1"), "{names:?}");
}

#[test]
fn a_session_can_move_to_another_thread() {
    fn send<T: Send>() {}
    send::<Session>();
}

#[test]
fn timeline_revisions_follow_edits_undo_and_outside_changes() {
    let mut session = Session::default();
    let timeline = add_timeline(&mut session);
    let other = add_timeline(&mut session);
    let first = session.timeline_revision(timeline);
    assert_eq!(session.timeline_revision(timeline), first, "stable");

    edit::insert_generator(
        &mut session.project,
        &mut session.history,
        other,
        edit::Generator::Text,
        0,
        0,
        None,
    );
    assert_eq!(session.timeline_revision(timeline), first, "other timeline");

    edit::insert_generator(
        &mut session.project,
        &mut session.history,
        timeline,
        edit::Generator::Text,
        0,
        0,
        None,
    );
    let edited = session.timeline_revision(timeline);
    assert_ne!(edited, first);
    session.history.undo(&mut session.project);
    assert_eq!(
        session.timeline_revision(timeline),
        first,
        "undo restores it"
    );

    let item = session
        .project
        .media_pool
        .iter()
        .find(|(_, item)| item.compound == Some(timeline))
        .map(|(id, _)| id)
        .unwrap();
    session.apply(Box::new(vv_core::RenameTimeline::new(
        item,
        "Renamed".into(),
    )));
    assert_ne!(session.timeline_revision(timeline), first, "renamed");
}

#[test]
fn save_view_writes_the_file_only_when_nothing_else_is_unsaved() {
    let dir = test_dir("save-view");
    let path = dir.join("project.vvproj");
    let mut session = Session::default();
    let timeline_id = add_timeline(&mut session);
    session.save_to(&path).unwrap();
    let written = || vv_core::load_project(&path).unwrap().view;

    session.project.view.playheads.insert(timeline_id, 40);
    assert!(!session.has_unsaved_changes(), "the view is not an edit");
    session.save_view().unwrap();
    assert_eq!(written().playheads.get(&timeline_id), Some(&40));

    add_timeline(&mut session);
    session.project.view.playheads.insert(timeline_id, 80);
    session.save_view().unwrap();
    assert_eq!(
        written().playheads.get(&timeline_id),
        Some(&40),
        "saving the view would save the edit too"
    );
    assert!(session.has_unsaved_changes());
}

/// Folder of the media named `name`, and the folder's parent.
fn folder_of(session: &Session, name: &str) -> (String, Option<String>) {
    let (_, item) = session
        .project
        .media_pool
        .iter()
        .find(|(_, item)| crate::file_label(&item.path) == name)
        .unwrap();
    let folder = &session.project.folders[item.folder.unwrap()];
    let parent = folder
        .parent
        .map(|p| session.project.folders[p].name.clone());
    (folder.name.clone(), parent)
}

#[test]
fn a_dropped_folder_is_imported_into_matching_pool_folders() {
    let dir = test_dir("import-tree");
    let shots = dir.join("Shots");
    std::fs::create_dir_all(shots.join("Day 1")).unwrap();
    clip_file(&shots, "a.mp4");
    clip_file(&shots.join("Day 1"), "b.mp4");
    let mut session = Session::default();

    session.import_media_tree(crate::MediaTree::scan(std::slice::from_ref(&shots)), None);
    run_jobs(&mut session);

    assert_eq!(folder_of(&session, "a.mp4"), ("Shots".into(), None));
    assert_eq!(
        folder_of(&session, "b.mp4"),
        ("Day 1".into(), Some("Shots".into()))
    );

    // Dropped again, it fills the same folders instead of new ones.
    clip_file(&shots, "c.mp4");
    session.import_media_tree(crate::MediaTree::scan(&[shots]), None);
    run_jobs(&mut session);
    assert_eq!(session.project.folders.len(), 2);
    assert_eq!(folder_of(&session, "c.mp4"), ("Shots".into(), None));

    session.history.undo(&mut session.project);
    session.history.undo(&mut session.project);
    assert!(session.project.folders.is_empty(), "undone with the import");
}

fn import_one(session: &mut Session, path: PathBuf) -> MediaId {
    session.import_media(vec![path]);
    run_jobs(session);
    session.project.media_pool.keys().next().unwrap()
}

fn relink_across_a_replacement(wait_for_outcome: bool) {
    let dir = test_dir("relink-replaced");
    let mut session = Session::default();
    let media = import_one(&mut session, clip_file(&dir, "a.mp4"));
    let moved = clip_file(&dir, "moved.mp4");
    let mut other = Session::default();
    let unrelated = import_one(&mut other, clip_file(&dir, "unrelated.mp4"));
    assert_eq!(media, unrelated, "the ids must collide");

    let (outcome_ready, ready) = std::sync::mpsc::channel();
    session.set_waker(Waker::new(move || {
        let _ = outcome_ready.send(());
    }));
    session
        .relink(RelinkRequest::Chosen(vec![(media, moved, None)]))
        .unwrap();
    if wait_for_outcome {
        ready
            .recv_timeout(std::time::Duration::from_secs(60))
            .unwrap();
    }
    session.install_project(other.project, None);
    let events = run_jobs(&mut session);

    let path = &session.project.media_pool[unrelated].path;
    assert_eq!(path, &dir.join("unrelated.mp4"));
    assert!(!session.has_unsaved_changes());
    assert!(matches!(
        events.as_slice(),
        [SessionEvent::RelinkFinished {
            end: RelinkEnd::Cancelled,
            ..
        }]
    ));
}

#[test]
fn a_running_relink_does_not_touch_a_replacement_project() {
    relink_across_a_replacement(false);
}

#[test]
fn a_relink_done_but_not_applied_does_not_touch_a_replacement_project() {
    relink_across_a_replacement(true);
}

#[test]
fn imports_going_on_in_a_replacement_project_do_not_use_its_folders() {
    let dir = test_dir("folders-replaced");
    let trees = ["Running", "Queued"].map(|name| {
        let folder = dir.join(name);
        std::fs::create_dir(&folder).unwrap();
        clip_file(&folder, &format!("{name}.mp4"));
        crate::MediaTree::scan(&[folder])
    });
    let mut replacement = Project::default();
    let mut add = AddEntities::new(CommandLabel::ImportMedia);
    for name in ["Unrelated 1", "Unrelated 2"] {
        let name = name.into();
        add.folder(
            &mut replacement,
            vv_core::MediaFolder { name, parent: None },
        );
    }
    History::default().do_command(&mut replacement, Box::new(add));

    let mut session = Session::default();
    for tree in trees {
        session.import_media_tree(tree, None);
    }
    let folders = |project: &Project| project.folders.keys().collect::<Vec<_>>();
    assert_eq!(folders(&session.project), folders(&replacement));
    session.install_project(replacement, None);
    run_jobs(&mut session);

    let pool = &session.project.media_pool;
    assert_eq!(pool.len(), 2);
    assert!(pool.values().all(|item| item.folder.is_none()));
}

/// A session asking whether to reuse its `a.mp4` for an `.otio`.
fn awaiting_otio_decision(dir: &Path) -> Session {
    let mut session = Session::default();
    let media = import_one(&mut session, clip_file(dir, "a.mp4"));
    let timeline = add_timeline(&mut session);
    insert_whole(&mut session, timeline, media, 0);
    let otio = dir.join("edit.otio");
    vv_core::export_otio(&session.project, timeline, &otio, None).unwrap();
    session.import_otio(&otio).unwrap();
    run_jobs(&mut session);
    assert_eq!(session.otio_awaiting_decision(), Some(("edit", 1)));
    session
}

#[test]
fn an_otio_import_does_not_reuse_unrelated_media_of_a_replacement_project() {
    let dir = test_dir("otio-replaced");
    let mut session = awaiting_otio_decision(&dir);
    let mut other = Session::default();
    import_one(&mut other, clip_file(&dir, "unrelated.mp4"));

    session.install_project(other.project, None);
    assert!(!session.has_unsaved_changes(), "nothing imported unasked");
    assert_eq!(session.otio_awaiting_decision(), Some(("edit", 0)));
    session.finish_otio_import(Some(true));
    session.tick();

    let a = dir.join("a.mp4");
    assert!(
        session.media_with_path(&a).is_some(),
        "imported, not reused"
    );
    assert!(session.otio_awaiting_decision().is_none());
}

#[test]
fn an_otio_import_asks_again_about_the_media_of_a_replacement_project() {
    let dir = test_dir("otio-replaced-match");
    let mut session = awaiting_otio_decision(&dir);
    let mut other = Session::default();
    import_one(&mut other, clip_file(&dir, "unrelated.mp4"));
    other.import_media(vec![dir.join("a.mp4")]);
    run_jobs(&mut other);
    let reused = other.media_with_path(&dir.join("a.mp4")).unwrap();

    session.install_project(other.project, None);
    assert_eq!(session.otio_awaiting_decision(), Some(("edit", 1)));
    session.finish_otio_import(Some(true));
    let Some(SessionEvent::OtioImported { result, .. }) = session.tick().pop() else {
        panic!("the import ends at the next tick");
    };

    let clip = &session.project.timelines[result.timelines[0]].tracks[0].clips[0];
    assert!(matches!(clip.source, vv_core::ClipSource::Media(id) if id == reused));
}

#[test]
fn an_otio_import_can_still_be_declined_in_a_replacement_project() {
    let dir = test_dir("otio-replaced-cancel");
    let mut session = awaiting_otio_decision(&dir);

    session.new_project();
    session.finish_otio_import(None);

    assert!(matches!(
        session.tick().as_slice(),
        [SessionEvent::OtioCancelled { .. }]
    ));
    assert!(!session.has_unsaved_changes());
    assert!(session.project.timelines.is_empty());
}

#[test]
fn an_otio_import_into_a_replaced_project_is_not_reported_as_done() {
    let dir = test_dir("otio-replaced-done");
    let mut session = awaiting_otio_decision(&dir);

    session.finish_otio_import(Some(false));
    session.new_project();

    assert!(matches!(
        session.tick().as_slice(),
        [SessionEvent::OtioCancelled { .. }]
    ));
}
