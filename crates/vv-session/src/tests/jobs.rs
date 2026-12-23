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
