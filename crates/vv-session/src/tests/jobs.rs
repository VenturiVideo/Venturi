use super::*;
use vv_media::test_support::TempDir;

#[test]
fn a_cancelled_otio_import_probes_nothing() {
    let dir = TempDir::new("vv-session-otio-cancelled");
    let time = |value: f64| serde_json::json!({ "OTIO_SCHEMA": "RationalTime.1", "rate": 24.0, "value": value });
    let range = serde_json::json!({ "OTIO_SCHEMA": "TimeRange.1", "start_time": time(0.0), "duration": time(48.0) });
    let otio = serde_json::json!({
        "OTIO_SCHEMA": "Timeline.1",
        "tracks": { "OTIO_SCHEMA": "Stack.1", "children": [{
            "OTIO_SCHEMA": "Track.1",
            "kind": "Video",
            "children": [{
                "OTIO_SCHEMA": "Clip.1",
                "source_range": range,
                "media_reference": {
                    "OTIO_SCHEMA": "ExternalReference.1",
                    "target_url": "a.mp4",
                    "available_range": range,
                },
            }],
        }]},
    });
    let path = dir.join("edit.otio");
    std::fs::write(&path, otio.to_string()).unwrap();
    let probes = |cancel: bool| {
        let probed = AtomicUsize::new(0);
        let _ = read_otio(
            &path,
            &probed,
            &AtomicUsize::new(0),
            &AtomicBool::new(cancel),
        );
        probed.into_inner()
    };

    assert_eq!(probes(false), 1);
    assert_eq!(probes(true), 0);
}

fn wait_until(what: &str, mut condition: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !condition() {
        assert!(std::time::Instant::now() < deadline, "{what}");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// Keeps a thread of `pool` busy until dropped.
fn occupy(pool: &JobPool, limit: usize) -> mpsc::Sender<()> {
    let (release, held) = mpsc::channel();
    pool.run(limit, move || {
        let _ = held.recv();
    });
    release
}

const SETTLE: std::time::Duration = std::time::Duration::from_millis(100);

#[test]
fn an_import_waits_for_the_probes_of_a_replaced_project() {
    let mut session = Session::default();
    let limit = crate::import_worker::max_probes();
    let mut retiring: Vec<_> = (0..limit)
        .map(|_| occupy(&session.jobs.import_pool, limit))
        .collect();
    session.import_media(vec!["/missing/old.mp4".into()]);
    session.new_project();
    let job = session.import_media(vec!["/missing/new.mp4".into()]);
    session.tick();

    std::thread::sleep(SETTLE);
    session.tick();
    assert_eq!(session.import_progress(), Some((0, 1)));

    // One thread is enough: the rest may be stuck for long.
    retiring.pop();
    let mut events = Vec::new();
    wait_until("the import never ran", || {
        events.extend(session.tick());
        !session.is_importing()
    });
    assert!(matches!(
        &events[..],
        [SessionEvent::ImportFinished { job: done, errors, .. }]
            if *done == job && errors.len() == 1
    ));
}

#[test]
fn a_relink_waits_for_the_one_of_a_replaced_project() {
    let mut session = Session::default();
    let retiring = occupy(&session.jobs.relink_pool, 1);
    session.relink(RelinkRequest::Chosen(Vec::new()));
    session.new_project();
    let job = session.relink(RelinkRequest::Chosen(Vec::new())).unwrap();
    session.tick();

    std::thread::sleep(SETTLE);
    assert!(session.tick().is_empty());

    drop(retiring);
    let mut events = Vec::new();
    wait_until("the relink never ran", || {
        events.extend(session.tick());
        !session.has_running_jobs()
    });
    assert!(matches!(
        events[..],
        [SessionEvent::RelinkFinished { job: done, end: RelinkEnd::Done { .. } }] if done == job
    ));
}

#[test]
fn an_otio_import_waits_for_the_one_of_a_replaced_project() {
    let mut session = Session::default();
    let retiring = occupy(&session.jobs.otio_pool, 1);
    session.import_otio(Path::new("/missing/old.otio"));
    session.new_project();
    let job = session.import_otio(Path::new("/missing/new.otio")).unwrap();
    session.tick();

    std::thread::sleep(SETTLE);
    assert!(session.tick().is_empty());

    drop(retiring);
    let mut events = Vec::new();
    wait_until("the import never ran", || {
        events.extend(session.tick());
        !session.has_running_jobs()
    });
    assert!(matches!(events[..], [SessionEvent::OtioFailed { job: failed, .. }] if failed == job));
}

#[test]
fn work_queued_for_replaced_projects_does_not_pile_up() {
    let mut session = Session::default();
    let limit = crate::import_worker::max_probes();
    let _probes: Vec<_> = (0..limit)
        .map(|_| occupy(&session.jobs.import_pool, limit))
        .collect();
    let _otio = occupy(&session.jobs.otio_pool, 1);
    let _relink = occupy(&session.jobs.relink_pool, 1);
    let idle = Arc::strong_count(&session.waker.0);

    for _ in 0..20 {
        session.import_media(vec!["/missing/a.mp4".into()]);
        session.import_otio(Path::new("/missing/a.otio")).unwrap();
        session.relink(RelinkRequest::Chosen(Vec::new())).unwrap();
        assert_eq!(Arc::strong_count(&session.waker.0), idle + 3);
        session.new_project();
        assert_eq!(Arc::strong_count(&session.waker.0), idle);
    }
}
