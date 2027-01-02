use super::*;
use std::time::{Duration, Instant};

fn wait_until(mut cond: impl FnMut() -> bool, what: &str) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !cond() {
        assert!(Instant::now() < deadline, "timeout: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn pause_holds_the_queue_and_resume_completes_it() {
    let dir = vv_media::test_support::TempDir::new("vv-app-proxy-worker-test");
    let path = dir.join("clip.mp4");
    vv_media::test_support::ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc=size=320x240:rate=25:duration=1",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
        ],
        &path,
    );
    let content_hash = 0x5EED_0001;
    let _ = std::fs::remove_file(vv_media::proxy::proxy_path_for(
        content_hash,
        ProxyQuality::Low,
    ));

    let worker = ProxyWorker::spawn(ProxyQuality::Low);
    worker.set_paused(true);
    worker.enqueue(path.clone(), content_hash, 25);
    worker.enqueue(path, content_hash, 25);
    assert_eq!(
        worker.progress().total,
        1,
        "a requeued media does not count twice"
    );

    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(worker.state(content_hash), Some(ProxyState::Queued));
    assert_eq!(worker.progress().finished, 0);

    worker.set_paused(false);
    wait_until(
        || worker.state(content_hash) == Some(ProxyState::Ready),
        "proxy never ready after resuming",
    );
    let progress = worker.progress();
    assert_eq!((progress.finished, progress.total), (1, 1));
    assert_eq!(progress.fraction, 1.0);
}

/// An outdated proxy goes out of use while the queue is paused, also when it
/// arrives after another media is already waiting to be generated.
#[test]
fn an_outdated_hdr_proxy_is_not_used_and_made_again() {
    let _proxies = vv_media::test_support::ProxyDir::new();
    let dir = vv_media::test_support::TempDir::new("vv-app-proxy-worker-test");
    let hdr = vv_media::test_support::bt2020_clip(&dir, "arib-std-b67");
    let sdr = vv_media::test_support::bt2020_clip(&dir, "bt709");
    let (first, outdated) = (0x5EED_0002, 0x5EED_0003);
    let quality = ProxyQuality::Low;
    let exists = |hash| vv_media::proxy::proxy_exists(hash, quality);
    vv_media::proxy::generate_proxy(&sdr, outdated, quality, &[], |_| true).unwrap();

    let worker = ProxyWorker::spawn(quality);
    worker.set_paused(true);
    worker.enqueue(hdr.clone(), first, 25);
    std::thread::sleep(Duration::from_millis(300));
    // Unreadable source: still usable, and checked again the next time.
    worker.enqueue(dir.join("missing.mp4"), outdated, 25);
    wait_until(
        || worker.shared.unchecked.lock().unwrap().contains(&outdated),
        "unreadable source never noticed",
    );
    assert!(exists(outdated));
    worker.enqueue(hdr, outdated, 25);
    wait_until(|| !exists(outdated), "outdated proxy still in use");
    wait_until(
        || worker.state(outdated) == Some(ProxyState::Queued),
        "outdated proxy never queued again",
    );

    worker.set_paused(false);
    for hash in [first, outdated] {
        wait_until(
            || worker.state(hash) == Some(ProxyState::Ready),
            "proxy never made",
        );
        assert!(exists(hash));
    }
}
