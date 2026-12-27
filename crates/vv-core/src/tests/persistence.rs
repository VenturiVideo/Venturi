use super::*;
use crate::GradePreset;
use crate::model::*;
use crate::test_support::TempDir;

#[test]
fn save_then_load_round_trips_a_project_with_clips_and_keyframes() {
    let mut project = Project::default();
    let timeline_id = project.timelines.insert(Timeline {
        name: "Timeline 1".into(),
        fps: Rational::new(30, 1),
        resolution: (1920, 1080),
        tracks: vec![Track::new(TrackKind::Video), Track::new(TrackKind::Audio)],
        markers: Vec::new(),
        master: Default::default(),
    });
    let media_id = project.media_pool.insert(MediaItem {
        path: "/tmp/example.mp4".into(),
        meta: MediaMeta {
            duration_frames: 100,
            fps: Rational::new(30, 1),
            width: 1920,
            height: 1080,
            has_video: true,
            has_audio: true,
            sample_rate: 48000,
            channels: 2,
            audio_streams: 1,
            file: Default::default(),
        },
        content_hash: 42,
        compound: None,
        folder: None,
    });

    let clip_id = project.alloc_clip_id();
    let mut effects = EffectStack::default();
    effects.gain_db.upsert(10, -6.0, Interpolation::Linear);
    let mut clip = Clip::from_source_range(
        clip_id,
        ClipSource::Media(media_id),
        0,
        50,
        0,
        Rational::one(),
    );
    clip.effects = effects;
    project.timelines[timeline_id].tracks[0].clips.push(clip);

    let dir = TempDir::new("vv-core-persistence-test");
    let path = dir.join("project.vvproj");

    save_project(&project, &path).expect("save failed");
    let loaded = load_project(&path).expect("load failed");

    assert_eq!(loaded.timelines.len(), 1);
    let loaded_timeline = &loaded.timelines[timeline_id];
    assert_eq!(loaded_timeline.name, "Timeline 1");
    assert_eq!(loaded_timeline.fps, Rational::new(30, 1));
    assert_eq!(loaded_timeline.resolution, (1920, 1080));

    let loaded_clip = &loaded_timeline.tracks[0].clips[0];
    assert_eq!(loaded_clip.id, clip_id);
    assert_eq!(loaded_clip.source_out(), 50);
    assert_eq!(
        loaded_clip.effects.gain_db.keyframe_at(10),
        Some((-6.0, Interpolation::Linear))
    );

    let loaded_media = loaded.media_pool.get(media_id).unwrap();
    assert_eq!(
        loaded_media.path,
        std::path::PathBuf::from("/tmp/example.mp4")
    );
    assert_eq!(loaded_media.meta.sample_rate, 48000);
}

#[test]
fn load_project_from_malformed_ron_returns_an_error() {
    let dir = TempDir::new("vv-core-persistence-test");
    let path = dir.join("broken.vvproj");
    std::fs::write(&path, "this is not valid RON {{{").unwrap();

    assert!(load_project(&path).is_err());
}

#[test]
fn load_project_from_missing_file_returns_an_error() {
    let dir = TempDir::new("vv-core-persistence-test");
    let path = dir.join("does-not-exist.vvproj");
    let _ = std::fs::remove_file(&path);

    assert!(load_project(&path).is_err());
}

#[test]
fn title_params_survive_save_and_load() {
    let title = TitleParams {
        content: crate::Keyframed::constant("Riga 1\nRiga 2".into()),
        anchor: (HAnchor::Left, VAnchor::Bottom),
        case: FontCase::Upper,
        ..Default::default()
    };
    let text = ron::to_string(&title).unwrap();
    let back: TitleParams = ron::from_str(&text).unwrap();
    assert_eq!(back, title);
}

#[test]
fn unknown_clip_colors_load_as_no_color() {
    #[derive(serde::Deserialize)]
    struct Holder {
        #[serde(deserialize_with = "crate::model::lenient_clip_color")]
        color: Option<ClipColor>,
    }
    for (text, expected) in [
        ("(color: Some(Chocolate))", None),
        ("(color: Some(Slate))", Some(ClipColor::Slate)),
        ("(color: None)", None),
    ] {
        let holder: Holder = ron::from_str(text).unwrap();
        assert_eq!(holder.color, expected, "{text}");
    }
}

#[test]
fn filters_saved_without_a_radius_load_with_the_default_one() {
    let filter: ClipFilter = ron::from_str("(kind: Exposure, enabled: true)").unwrap();
    assert_eq!(filter, ClipFilter::new(FilterKind::Exposure));
}

#[test]
fn the_old_grayscale_filter_loads_as_a_black_and_white_color_correction() {
    let filter: ClipFilter = ron::from_str("(kind: Grayscale, enabled: false)").unwrap();
    assert_eq!(filter.kind, FilterKind::ColorCorrection);
    assert!(!filter.enabled);
    assert_eq!(filter.grade.value_at(0), GradePreset::BlackAndWhite.value());
}

#[test]
fn every_filter_kind_survives_save_and_load() {
    use FilterKind::*;
    for kind in [
        ColorCorrection,
        BoxBlur,
        GaussianBlur,
        Exposure,
        DropShadow,
        ChromaKey,
    ] {
        let filter = ClipFilter::new(kind);
        let text = ron::to_string(&filter).unwrap();
        assert_eq!(
            ron::from_str::<ClipFilter>(&text).unwrap(),
            filter,
            "{kind:?}"
        );
    }
}

#[test]
fn timelines_saved_without_markers_load_with_none() {
    let text = r#"(name: "T", fps: (num: 25, den: 1), resolution: (1920, 1080), tracks: [])"#;
    let timeline: Timeline = ron::from_str(text).unwrap();
    assert!(timeline.markers.is_empty());

    let text = r#"(name: "T", fps: (num: 25, den: 1), resolution: (1920, 1080), tracks: [],
        markers: [(id: (3), start: 12)])"#;
    let timeline: Timeline = ron::from_str(text).unwrap();
    assert_eq!(timeline.markers[0].color, Marker::default_color());
    assert_eq!(timeline.markers[0].duration, 0);
}

#[test]
fn media_folders_survive_save_and_load() {
    let mut project = Project::default();
    let outer = project.folders.insert(MediaFolder {
        name: "Footage".into(),
        parent: None,
    });
    let inner = project.folders.insert(MediaFolder {
        name: "Day 1".into(),
        parent: Some(outer),
    });
    let media = project.media_pool.insert(MediaItem {
        path: "/tmp/a.mp4".into(),
        meta: MediaMeta {
            duration_frames: 10,
            fps: Rational::new(25, 1),
            width: 64,
            height: 48,
            has_video: true,
            has_audio: false,
            sample_rate: 0,
            channels: 0,
            audio_streams: 0,
            file: Default::default(),
        },
        content_hash: 1,
        compound: None,
        folder: Some(inner),
    });
    let dir = TempDir::new("vv-core-folders-test");
    let path = dir.join("project.vvproj");
    save_project(&project, &path).unwrap();
    let loaded = load_project(&path).unwrap();

    assert_eq!(loaded.folders[inner].name, "Day 1");
    assert_eq!(loaded.folders[inner].parent, Some(outer));
    assert_eq!(loaded.media_pool[media].folder, Some(inner));
}

#[test]
fn projects_saved_without_a_precision_load_with_high() {
    let mut project = Project::default();
    project.precision = ProcessingPrecision::Standard;
    let text = ron::to_string(&project).unwrap();
    let old = text.replace(",precision:Standard", "");
    assert_ne!(old, text);
    let project: Project = ron::from_str(&old).unwrap();
    assert_eq!(project.precision, ProcessingPrecision::High);
}

#[test]
fn the_view_round_trips_and_an_older_file_without_it_still_loads() {
    let mut project = Project::default();
    project.view.active_timeline = Some(TimelineId::from_raw(3));
    project.view.playheads.insert(TimelineId::from_raw(3), 1234);

    let dir = TempDir::new("vv-core-persistence-view-test");
    let path = dir.join("project.vvproj");
    save_project(&project, &path).unwrap();
    assert_eq!(load_project(&path).unwrap().view, project.view);

    let contents = std::fs::read_to_string(&path).unwrap();
    let view = contents
        .find("    view:")
        .expect("the view is the last field");
    std::fs::write(&path, format!("{})", &contents[..view])).unwrap();
    assert_eq!(load_project(&path).unwrap().view, ProjectView::default());
}

#[test]
fn the_old_title_shadow_loads_as_a_drop_shadow_filter() {
    let stack = EffectStack {
        title: Some(TitleParams::default()),
        ..EffectStack::default()
    };
    let color = Rgba {
        r: 1.0,
        g: 0.0,
        b: 0.0,
        a: 1.0,
    };
    let old_shadow = |enabled: bool| {
        format!(
            "shadow: (enabled: {enabled}, color: {}, offset: {}, grow: 2.0, blur: 5.0, opacity: 50.0), background:",
            ron::to_string(&color).unwrap(),
            ron::to_string(&[3.0f32, -4.0]).unwrap(),
        )
    };
    let saved = ron::to_string(&stack).unwrap();
    assert!(!saved.contains("shadow"));

    let loaded: EffectStack =
        ron::from_str(&saved.replacen("background:", &old_shadow(true), 1)).unwrap();
    assert_eq!(loaded.title, Some(TitleParams::default()));
    let expected = ClipFilter {
        radius: Keyframed::constant(5.0),
        amount: Keyframed::constant(50.0),
        offset: [3.0, -4.0].map(Keyframed::constant),
        grow: Keyframed::constant(2.0),
        color,
        ..ClipFilter::new(FilterKind::DropShadow)
    };
    assert_eq!(loaded.filters, std::slice::from_ref(&expected));

    let disabled: EffectStack =
        ron::from_str(&saved.replacen("background:", &old_shadow(false), 1)).unwrap();
    assert!(disabled.filters.is_empty());

    // The OTIO metadata carry the effects as JSON.
    let mut json = serde_json::to_value(&stack).unwrap();
    json["title"]["shadow"] = serde_json::json!({
        "enabled": true, "color": color, "offset": [3.0, -4.0],
        "grow": 2.0, "blur": 5.0, "opacity": 50.0,
    });
    let from_json: EffectStack = serde_json::from_value(json).unwrap();
    assert_eq!(from_json.filters, [expected]);
}

#[test]
fn a_title_saved_with_plain_text_loads_without_text_keyframes() {
    let mut title = TitleParams::default();
    let text = ron::to_string(&title).unwrap();
    let plain = text.replace(&ron::to_string(&title.content).unwrap(), r#""Old text""#);
    assert_ne!(plain, text, "the content was found and replaced");
    let back: TitleParams = ron::from_str(&plain).unwrap();
    assert_eq!(back.content, Keyframed::constant("Old text".to_string()));

    title
        .content
        .upsert(10, "Second".into(), Interpolation::Hold);
    let json = serde_json::to_string(&title).unwrap();
    assert_eq!(serde_json::from_str::<TitleParams>(&json).unwrap(), title);
    let text = ron::to_string(&title).unwrap();
    assert_eq!(ron::from_str::<TitleParams>(&text).unwrap(), title);
}

fn titled(name: &str) -> Project {
    let mut project = Project::default();
    project.timelines.insert(Timeline {
        name: name.into(),
        fps: Rational::new(30, 1),
        resolution: (1920, 1080),
        tracks: Vec::new(),
        markers: Vec::new(),
        master: Default::default(),
    });
    project
}

fn timeline_names(path: &std::path::Path) -> Vec<String> {
    let project = load_project(path).expect("load failed");
    project.timelines.values().map(|t| t.name.clone()).collect()
}

fn dir_entries(dir: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn saving_over_a_project_replaces_it_and_leaves_no_temp_file() {
    let dir = TempDir::new("vv-core-persistence-replace");
    let path = dir.join("project.vvproj");

    save_project(&titled("First"), &path).expect("first save failed");
    save_project(&titled("Second"), &path).expect("second save failed");

    assert_eq!(timeline_names(&path), ["Second"]);
    assert_eq!(dir_entries(&dir), ["project.vvproj"]);
}

#[test]
fn a_failed_save_keeps_the_previous_project_and_leaves_no_temp_file() {
    let dir = TempDir::new("vv-core-persistence-failure");
    let path = dir.join("project.vvproj");
    save_project(&titled("Kept"), &path).expect("save failed");
    // A non-empty directory in place of the destination makes the rename fail.
    let blocked = dir.join("blocked.vvproj");
    std::fs::create_dir(&blocked).unwrap();
    std::fs::write(blocked.join("inside"), "x").unwrap();

    assert!(save_project(&titled("Lost"), &blocked).is_err());

    assert_eq!(timeline_names(&path), ["Kept"]);
    assert_eq!(dir_entries(&dir), ["blocked.vvproj", "project.vvproj"]);
}

#[test]
fn a_failed_save_into_a_missing_folder_writes_nothing() {
    let dir = TempDir::new("vv-core-persistence-missing");
    let path = dir.join("missing").join("project.vvproj");

    assert!(save_project(&titled("Nowhere"), &path).is_err());
    assert!(dir_entries(&dir).is_empty());
}

#[cfg(unix)]
#[test]
fn saving_through_a_symlink_updates_its_target_and_keeps_the_link() {
    let dir = TempDir::new("vv-core-persistence-symlink");
    let real = dir.join("real.vvproj");
    let link = dir.join("link.vvproj");
    save_project(&titled("Before"), &real).expect("save failed");
    std::os::unix::fs::symlink(&real, &link).unwrap();

    save_project(&titled("After"), &link).expect("save through link failed");

    assert!(
        std::fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(timeline_names(&real), ["After"]);
}

#[cfg(unix)]
#[test]
fn saving_over_a_project_keeps_its_permissions() {
    use std::os::unix::fs::PermissionsExt;
    let dir = TempDir::new("vv-core-persistence-perms");
    let path = dir.join("project.vvproj");
    save_project(&titled("First"), &path).expect("save failed");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();

    save_project(&titled("Second"), &path).expect("save failed");

    let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o640);
}

#[cfg(unix)]
#[test]
fn saving_over_a_read_only_project_fails_and_keeps_it() {
    use std::os::unix::fs::PermissionsExt;
    let dir = TempDir::new("vv-core-persistence-read-only");
    let path = dir.join("project.vvproj");
    save_project(&titled("Kept"), &path).expect("save failed");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o400)).unwrap();
    if std::fs::OpenOptions::new().write(true).open(&path).is_ok() {
        eprintln!("skipped: privileges bypass the file mode");
        return;
    }

    assert!(save_project(&titled("Replaced"), &path).is_err());

    assert_eq!(timeline_names(&path), ["Kept"]);
    assert_eq!(dir_entries(&dir).len(), 1);
}

#[cfg(unix)]
#[test]
fn saving_over_a_write_only_project_replaces_it() {
    use std::os::unix::fs::PermissionsExt;
    let dir = TempDir::new("vv-core-persistence-write-only");
    let path = dir.join("project.vvproj");
    save_project(&titled("First"), &path).expect("save failed");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o200)).unwrap();

    save_project(&titled("Second"), &path).expect("save failed");

    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(timeline_names(&path), ["Second"]);
}

#[cfg(unix)]
#[test]
fn saving_through_a_dangling_symlink_creates_its_target_and_keeps_the_link() {
    let dir = TempDir::new("vv-core-persistence-dangling");
    let real = dir.join("real.vvproj");
    let link = dir.join("link.vvproj");
    std::os::unix::fs::symlink(&real, &link).unwrap();

    save_project(&titled("Created"), &link).expect("save through link failed");

    assert!(
        std::fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(timeline_names(&real), ["Created"]);
}

#[test]
fn a_name_as_long_as_the_filesystem_allows_still_saves() {
    let dir = TempDir::new("vv-core-persistence-long");
    let path = dir.join(format!("{}.vvproj", "p".repeat(248)));

    save_project(&titled("Long"), &path).expect("save failed");

    assert_eq!(timeline_names(&path), ["Long"]);
}

#[test]
fn a_file_with_the_name_of_a_temp_file_is_left_alone() {
    let dir = TempDir::new("vv-core-persistence-taken");
    let path = dir.join("project.vvproj");
    let taken = dir.join(format!(
        ".vvproj-save.{}.{}.tmp",
        std::process::id(),
        SAVE.load(Ordering::Relaxed)
    ));
    std::fs::write(&taken, "precious").unwrap();

    save_project(&titled("Saved"), &path).expect("save failed");

    assert_eq!(timeline_names(&path), ["Saved"]);
    assert_eq!(std::fs::read_to_string(&taken).unwrap(), "precious");
}

#[cfg(unix)]
#[test]
fn a_project_in_a_folder_that_forbids_new_files_still_saves() {
    use std::os::unix::fs::PermissionsExt;
    let dir = TempDir::new("vv-core-persistence-closed-folder");
    let path = dir.join("project.vvproj");
    save_project(&titled(&"Long".repeat(100)), &path).expect("save failed");
    let set_mode = |mode| {
        std::fs::set_permissions(&*dir, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    set_mode(0o555);

    let saved = save_project(&titled("Short"), &path);

    set_mode(0o755);
    saved.expect("save failed");
    assert_eq!(timeline_names(&path), ["Short"]);
}

#[cfg(unix)]
#[test]
fn saving_over_a_project_keeps_its_group() {
    use std::os::unix::fs::{MetadataExt, chown};
    let dir = TempDir::new("vv-core-persistence-group");
    let path = dir.join("project.vvproj");
    save_project(&titled("First"), &path).expect("save failed");
    let own = std::fs::metadata(&path).unwrap().gid();
    let groups = std::process::Command::new("id").arg("-G").output().unwrap();
    let changed = String::from_utf8(groups.stdout)
        .unwrap()
        .split_whitespace()
        .map(|gid| gid.parse().unwrap())
        .find(|&gid: &u32| gid != own && chown(&path, None, Some(gid)).is_ok());
    let Some(gid) = changed else {
        eprintln!("skipped: the user has one group");
        return;
    };

    save_project(&titled("Second"), &path).expect("save failed");

    assert_eq!(timeline_names(&path), ["Second"]);
    assert_eq!(std::fs::metadata(&path).unwrap().gid(), gid);
}

/// `user::rw-`, `user:<uid>:rw-`, `group::---`, `mask::rw-`, `other::---`.
#[cfg(target_os = "linux")]
fn acl_for(uid: u32) -> Vec<u8> {
    const NO_ID: u32 = u32::MAX;
    let mut acl = 2u32.to_le_bytes().to_vec();
    for (tag, perm, id) in [
        (0x01u16, 6u16, NO_ID),
        (0x02, 6, uid),
        (0x04, 0, NO_ID),
        (0x10, 6, NO_ID),
        (0x20, 0, NO_ID),
    ] {
        acl.extend(tag.to_le_bytes());
        acl.extend(perm.to_le_bytes());
        acl.extend(id.to_le_bytes());
    }
    acl
}

#[cfg(target_os = "linux")]
#[test]
fn saving_over_a_project_keeps_its_acl_and_not_the_one_of_the_folder() {
    use std::os::unix::fs::MetadataExt;
    let dir = TempDir::new("vv-core-persistence-acl");
    let (shared, private) = (dir.join("shared.vvproj"), dir.join("private.vvproj"));
    save_project(&titled("First"), &shared).expect("save failed");
    save_project(&titled("First"), &private).expect("save failed");
    let of_file = acl_for(12345);
    if xattr::set(&shared, ACL, &of_file).is_err()
        || xattr::set(&*dir, "system.posix_acl_default", &acl_for(54321)).is_err()
    {
        eprintln!("skipped: no ACLs on this filesystem");
        return;
    }
    let inode = |path| std::fs::metadata(path).unwrap().ino();
    let before = (inode(&shared), inode(&private));
    let mode = std::fs::metadata(&private).unwrap().mode();

    save_project(&titled("Second"), &shared).expect("save failed");
    save_project(&titled("Second"), &private).expect("save failed");

    assert_eq!(xattr::get(&shared, ACL).unwrap(), Some(of_file));
    assert_eq!(xattr::get(&private, ACL).unwrap(), None);
    assert_eq!(std::fs::metadata(&private).unwrap().mode(), mode);
    assert_ne!(inode(&shared), before.0, "replaced, not overwritten");
    assert_ne!(inode(&private), before.1, "replaced, not overwritten");
}
