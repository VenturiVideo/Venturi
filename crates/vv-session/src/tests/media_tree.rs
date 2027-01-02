use super::*;
use vv_media::test_support::{TempDir, ffmpeg};

fn touch(path: &Path) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, b"").unwrap();
}

#[test]
fn a_folder_becomes_a_tree_of_its_media_only() {
    let root = TempDir::new("vv-session-media-tree");
    let shots = root.join("Shots");
    for file in [
        "a.mp4",
        "notes.txt",
        ".hidden.mp4",
        "Day 1/b.MOV",
        "Day 1/Audio/c.wav",
        "Empty/readme.md",
    ] {
        touch(&shots.join(file));
    }
    let loose = root.join("loose.txt");
    touch(&loose);

    let tree = MediaTree::scan(&[shots.clone(), loose.clone()]);

    assert_eq!(
        tree.folders,
        [
            ("Shots".to_string(), None),
            ("Day 1".to_string(), Some(0)),
            ("Audio".to_string(), Some(1)),
        ]
    );
    assert_eq!(
        tree.files,
        [
            (shots.join("Day 1/Audio/c.wav"), Some(2)),
            (shots.join("Day 1/b.MOV"), Some(1)),
            (shots.join("a.mp4"), Some(0)),
            (loose, None),
        ],
        "a dropped file goes in whatever it is, the rest by extension"
    );
}

#[test]
fn a_folder_without_media_brings_nothing() {
    let root = TempDir::new("vv-session-media-tree-empty");
    touch(&root.join("Docs/a.txt"));
    assert_eq!(MediaTree::scan(&[root.join("Docs")]), MediaTree::default());
}

#[test]
fn avchd_camera_clips_are_discovered_and_probed() {
    let root = TempDir::new("vv-session-media-tree-avchd");
    let shots = root.join("Camera");
    std::fs::create_dir(&shots).unwrap();
    let original = shots.join("camera.m2ts");
    ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=160x96:rate=25:duration=1",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-mpegts_m2ts_mode",
            "1",
            "-f",
            "mpegts",
        ],
        &original,
    );
    let avchd = shots.join("camera.MTS");
    let alternate = shots.join("camera.mts2");
    std::fs::copy(&original, &avchd).unwrap();
    std::fs::copy(&original, &alternate).unwrap();

    let tree = MediaTree::scan(&[shots]);
    assert_eq!(
        tree.files,
        [(avchd, Some(0)), (original, Some(0)), (alternate, Some(0))]
    );
    for (path, _) in tree.files {
        let media = vv_media::probe_media(&path).unwrap();
        assert_eq!((media.width, media.height), (160, 96));
    }
}
