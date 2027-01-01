use super::*;
use vv_core::clipboard::ClipboardOrigin;
use vv_core::{MediaId, MediaMeta, Project};

fn temp_root(name: &str) -> vv_media::test_support::TempDir {
    vv_media::test_support::TempDir::new(&format!("vv-app-library-test-{name}"))
}

/// As the next start of the app finds it, with the queued changes written.
fn reopen(library: Library) -> Library {
    let root = library.root().unwrap().to_owned();
    drop(library);
    Library::open(root)
}

fn project_with_file(path: &Path, hash: u64) -> (Project, MediaId) {
    std::fs::write(path, b"not really a video").unwrap();
    let mut project = Project::default();
    let id = project.media_pool.insert(MediaItem {
        path: path.to_owned(),
        meta: MediaMeta {
            duration_frames: 10,
            fps: Rational::new(30, 1),
            width: 16,
            height: 16,
            has_video: true,
            has_audio: false,
            sample_rate: 0,
            channels: 0,
            audio_streams: 0,
            file: Default::default(),
        },
        content_hash: hash,
        compound: None,
        folder: None,
    });
    (project, id)
}

fn payload(project: &Project, id: MediaId) -> ClipboardPayload {
    let origin = ClipboardOrigin {
        instance: 0,
        epoch: 0,
    };
    ClipboardPayload::new(origin, project, &[id], &[])
}

fn asset(id: &str, name: &str, payload: ClipboardPayload) -> Asset {
    Asset {
        id: id.into(),
        name: name.into(),
        folder: None,
        payload,
    }
}

fn store_asset(root: &Path, asset: Asset) -> Result<Asset, String> {
    let asset = copy_files(root, asset)?;
    asset.file(root).write()?;
    Ok(asset)
}

#[test]
fn an_asset_copies_its_file_and_survives_a_reopen() {
    let root = temp_root("asset");
    let original = root.join("clip.mp4");
    let (project, id) = project_with_file(&original, 0xab);

    let asset = store_asset(&root, asset("a", "Intro", payload(&project, id))).unwrap();

    let copied = &asset.item().unwrap().path;
    assert!(copied.starts_with(root.join("media")));
    assert_eq!(
        copied.file_name().unwrap(),
        "clip.mp4",
        "the name stays readable"
    );
    assert_eq!(std::fs::read(copied).unwrap(), b"not really a video");
    std::fs::remove_file(&original).unwrap();
    let library = Library::open(root.to_path_buf());
    assert_eq!(library.assets.len(), 1);
    assert_eq!(library.assets[0].name, "Intro");
    assert_eq!(&library.assets[0].item().unwrap().path, copied);
}

#[test]
fn removing_an_asset_keeps_the_files_other_assets_use() {
    let root = temp_root("remove");
    let (project, id) = project_with_file(&root.join("clip.mp4"), 0xcd);
    store_asset(&root, asset("a", "A", payload(&project, id))).unwrap();
    store_asset(&root, asset("b", "B", payload(&project, id))).unwrap();
    let mut library = Library::open(root.to_path_buf());
    let copied = library.assets[0].item().unwrap().path.clone();

    library.remove_asset("a").unwrap();
    assert!(copied.exists(), "still used by B");
    library.remove_asset("b").unwrap();
    assert!(!copied.exists());
    assert!(Library::open(root.to_path_buf()).assets.is_empty());
}

fn preset(name: &str, shortcut: Option<Shortcut>) -> AttributePreset {
    let format = TimelineFormat {
        fps: Rational::new(30, 1),
        resolution: (1920, 1080),
    };
    let mut preset = AttributePreset::new(name.into(), format, None, None);
    preset.attributes = vec![Attribute::Zoom];
    preset.shortcut = shortcut;
    preset
}

#[test]
fn a_shortcut_belongs_to_one_preset_only() {
    let root = temp_root("shortcut");
    let mut library = Library::open(root.to_path_buf());
    let key = Shortcut {
        shift: true,
        ..Shortcut::plain(egui::Key::Num1)
    };
    library.add_preset(preset("First", Some(key)));
    library.add_preset(preset("Second", Some(key)));

    let library = reopen(library);
    let with_shortcut: Vec<_> = library
        .presets
        .iter()
        .filter(|(_, p)| p.shortcut.is_some())
        .map(|(_, p)| (p.name.as_str(), p.shortcut))
        .collect();
    assert_eq!(library.presets.len(), 2);
    assert_eq!(with_shortcut, vec![("Second", Some(key))]);
}

#[test]
fn entries_of_a_newer_version_are_skipped() {
    let root = temp_root("version");
    let mut library = Library::open(root.to_path_buf());
    let id = library.add_preset(preset("Old", None));
    drop(library);
    let path = root.join("presets").join(format!("{id}.json"));
    let text = std::fs::read_to_string(&path)
        .unwrap()
        .replace("\"version\": 1", "\"version\": 99");
    std::fs::write(&path, text).unwrap();

    assert!(Library::open(root.to_path_buf()).presets.is_empty());
}

#[test]
fn removing_a_folder_moves_its_content_up_and_survives_a_reopen() {
    let root = temp_root("folders");
    let (project, id) = project_with_file(&root.join("clip.mp4"), 0xef);
    store_asset(&root, asset("a", "A", payload(&project, id))).unwrap();
    let mut library = Library::open(root.to_path_buf());
    let outer = library.add_folder("Outer".into(), None);
    let inner = library.add_folder("Inner".into(), Some(outer.clone()));
    let deepest = library.add_folder("Deepest".into(), Some(inner.clone()));
    library.move_assets(&["a".into()], Some(inner.clone()));

    library.remove_folder(&inner);

    let library = reopen(library);
    assert_eq!(library.assets[0].folder, Some(outer.clone()));
    assert_eq!(library.folder(&deepest).unwrap().parent, Some(outer));
    assert!(library.folder(&inner).is_none());
}

#[test]
fn an_asset_with_a_missing_file_is_refused() {
    let root = temp_root("missing");
    let original = root.join("gone.mp4");
    let (project, id) = project_with_file(&original, 0x12);
    std::fs::remove_file(&original).unwrap();

    assert!(store_asset(&root, asset("a", "A", payload(&project, id))).is_err());
    assert!(Library::open(root.to_path_buf()).assets.is_empty());
}

#[test]
fn relinking_finds_the_missing_files_by_name_and_copies_them_in() {
    let root = temp_root("relink");
    let (project, id) = project_with_file(&root.join("music.mp3"), 0x34);
    store_asset(&root, asset("a", "A", payload(&project, id))).unwrap();
    let mut library = Library::open(root.to_path_buf());
    let copied = library.assets[0].item().unwrap().path.clone();
    std::fs::remove_file(&copied).unwrap();
    assert!(library.assets[0].is_offline());
    let found = root.join("elsewhere").join("deep");
    std::fs::create_dir_all(&found).unwrap();
    std::fs::rename(root.join("music.mp3"), found.join("music.mp3")).unwrap();

    assert_eq!(library.relink_asset("a", &root.join("elsewhere")), Ok(0));

    let library = reopen(library);
    assert!(!library.assets[0].is_offline());
    assert_eq!(library.assets[0].item().unwrap().path, copied);
}

#[test]
fn project_copies_reuse_an_identical_file_and_never_overwrite_another() {
    let root = temp_root("project-copy");
    let src = root.join("0123456789abcdef-logo.png");
    std::fs::write(&src, b"logo").unwrap();
    let dir = root.join("project").join("library");

    let first = copy_for_project(&src, &dir, &|_| true).unwrap();
    assert_eq!(first, dir.join("logo.png"), "without the hash prefix");
    assert_eq!(copy_for_project(&src, &dir, &|_| true).unwrap(), first);

    let other = root.join("logo.png");
    std::fs::write(&other, b"another logo").unwrap();
    assert_eq!(
        copy_for_project(&other, &dir, &|_| true).unwrap(),
        dir.join("logo (2).png")
    );
    assert_eq!(std::fs::read(&first).unwrap(), b"logo");

    std::fs::write(&other, b"icon").unwrap();
    assert_eq!(
        copy_for_project(&other, &dir, &|_| true).unwrap(),
        dir.join("logo (3).png"),
        "same size, other content"
    );

    std::fs::write(&other, b"home").unwrap();
    let asked = std::cell::Cell::new(0);
    let stop_at_second = |_| {
        asked.set(asked.get() + 1);
        asked.get() < 2
    };
    assert!(copy_for_project(&other, &dir, &stop_at_second).is_err());
    assert_eq!(asked.get(), 2, "asked again after a mismatch");
}

#[test]
fn a_project_copy_skips_a_name_it_cannot_read() {
    let root = vv_media::test_support::TempDir::new("vv-app-library-unreadable-copy");
    let dir = root.join("project");
    // A folder opens like a file of its size, but reading it fails.
    let unreadable = dir.join("logo.png");
    std::fs::create_dir_all(&unreadable).unwrap();
    let size = std::fs::metadata(&unreadable).unwrap().len();
    let src = root.join("logo.png");
    std::fs::write(&src, vec![7; size as usize]).unwrap();

    assert_eq!(
        copy_for_project(&src, &dir, &|_| true).unwrap(),
        dir.join("logo (2).png")
    );
}

fn wait_for_pending(library: &mut Library) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while library.pending().next().is_some() {
        assert!(library.poll().is_empty());
        assert!(
            std::time::Instant::now() < deadline,
            "copies never finished"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

#[test]
fn a_dropped_folder_becomes_library_folders_with_its_media() {
    let root = temp_root("import-tree");
    let shots = root.join("drop").join("Shots");
    std::fs::create_dir_all(shots.join("Day 1")).unwrap();
    for file in [shots.join("a.png"), shots.join("Day 1").join("b.png")] {
        vv_media::test_support::ffmpeg(
            &[
                "-f",
                "lavfi",
                "-i",
                "color=red:size=16x16",
                "-frames:v",
                "1",
            ],
            &file,
        );
    }
    let origin = ClipboardOrigin {
        instance: 0,
        epoch: 0,
    };
    let mut library = Library::open(root.join("library"));

    let tree = vv_session::MediaTree::scan(std::slice::from_ref(&shots));
    library.import_tree(tree, None, origin).unwrap();
    wait_for_pending(&mut library);

    let folder_name = |library: &Library, asset: &str| {
        let asset = library.assets.iter().find(|a| a.name == asset).unwrap();
        let folder = library.folder(asset.folder.as_deref().unwrap()).unwrap();
        let parent = folder
            .parent
            .as_deref()
            .map(|p| library.folder(p).unwrap().name.clone());
        (folder.name.clone(), parent)
    };
    assert_eq!(folder_name(&library, "a.png"), ("Shots".into(), None));
    assert_eq!(
        folder_name(&library, "b.png"),
        ("Day 1".into(), Some("Shots".into()))
    );

    // Dropped again: same folders, nothing duplicated.
    let tree = vv_session::MediaTree::scan(std::slice::from_ref(&shots));
    library.import_tree(tree, None, origin).unwrap();
    wait_for_pending(&mut library);
    assert_eq!(library.folders.len(), 2);
    assert_eq!(library.assets.len(), 2);
    let library = reopen(library);
    assert_eq!(library.folders.len(), 2);
    assert_eq!(library.assets.len(), 2);
}

/// Makes writing `path` fail: a folder in the way cannot be replaced.
fn block(path: &Path) {
    let _ = std::fs::remove_file(path);
    std::fs::create_dir(path).unwrap();
}

fn library_with_assets(root: &Path, count: usize) -> Library {
    let (project, id) = project_with_file(&root.join("clip.mp4"), 1);
    for i in 0..count {
        store_asset(root, asset(&i.to_string(), "Clip", payload(&project, id))).unwrap();
    }
    Library::open(root.to_owned())
}

/// The errors of all the queued writes.
fn wait_for_writes(library: &mut Library) -> Vec<String> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let mut errors = library.poll();
    while library.is_saving() {
        assert!(
            std::time::Instant::now() < deadline,
            "writes never finished"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
        errors.extend(library.poll());
    }
    errors
}

#[test]
fn saving_an_asset_replaces_its_file_instead_of_writing_over_it() {
    let root = temp_root("asset_replace");
    let mut library = library_with_assets(&root, 1);
    let path = asset_path(&root, "0");
    let old = root.join("old");
    std::fs::hard_link(&path, &old).unwrap();

    library.rename_asset("0", "Renamed".into());

    assert!(wait_for_writes(&mut library).is_empty());
    assert!(!std::fs::read_to_string(&old).unwrap().contains("Renamed"));
    assert!(std::fs::read_to_string(&path).unwrap().contains("Renamed"));
}

#[test]
fn the_last_of_many_moves_is_the_one_on_disk() {
    let root = temp_root("move_order");
    let mut library = library_with_assets(&root, 20);
    let ids: Vec<String> = library.assets.iter().map(|a| a.id.clone()).collect();
    let folder = library.add_folder("Folder".into(), None);

    for _ in 0..5 {
        library.move_assets(&ids, None);
        library.move_assets(&ids, Some(folder.clone()));
    }

    let library = reopen(library);
    assert_eq!(library.assets.len(), ids.len());
    assert!(
        library
            .assets
            .iter()
            .all(|a| a.folder.as_ref() == Some(&folder))
    );
}

#[test]
fn an_asset_removed_while_its_move_is_queued_stays_removed() {
    let root = temp_root("move_remove");
    let mut library = library_with_assets(&root, 20);
    let ids: Vec<String> = library.assets.iter().map(|a| a.id.clone()).collect();

    library.move_assets(&ids, Some("folder".into()));
    library.remove_asset("0").unwrap();

    let library = reopen(library);
    assert_eq!(library.assets.len(), ids.len() - 1);
    assert!(library.assets.iter().all(|a| a.id != "0"));
}

#[test]
fn a_failed_move_is_reported_and_does_not_stop_the_others() {
    let root = temp_root("move_error");
    let mut library = library_with_assets(&root, 3);
    let ids: Vec<String> = library.assets.iter().map(|a| a.id.clone()).collect();
    block(&asset_path(&root, "1"));

    library.move_assets(&ids, Some("folder".into()));

    let errors = wait_for_writes(&mut library);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].contains("1.json"), "{errors:?}");
    let library = reopen(library);
    assert_eq!(library.assets.len(), 2);
    assert!(
        library
            .assets
            .iter()
            .all(|a| a.folder.as_deref() == Some("folder"))
    );
}

#[test]
fn a_folder_stays_on_disk_when_its_content_cannot_move_out() {
    let root = temp_root("folder_error");
    let mut library = library_with_assets(&root, 2);
    let folder = library.add_folder("Folder".into(), None);
    library.move_assets(&["0".into(), "1".into()], Some(folder.clone()));
    assert!(library.finish_writes().is_empty());
    block(&asset_path(&root, "1"));

    library.remove_folder(&folder);

    let errors = library.finish_writes();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(!library.is_saving());
    let library = reopen(library);
    assert!(library.folder(&folder).is_some());
    assert_eq!(library.assets[0].folder, None, "the other one moved");
}

#[test]
fn an_asset_copied_into_a_folder_removed_meanwhile_moves_up() {
    let root = temp_root("pending_folder");
    let (project, id) = project_with_file(&root.join("clip.mp4"), 1);
    let mut library = Library::open(root.to_path_buf());
    let outer = library.add_folder("Outer".into(), None);
    let inner = library.add_folder("Inner".into(), Some(outer.clone()));
    let mut copied = copy_files(&root, asset("a", "A", payload(&project, id))).unwrap();
    copied.folder = Some(inner.clone());
    let (tx, done) = mpsc::channel();
    library.pending.push(PendingAsset {
        name: copied.name.clone(),
        folder: copied.folder.clone(),
        done,
    });
    tx.send(Ok(Some(copied))).unwrap();

    library.remove_folder(&inner);

    assert!(library.finish_writes().is_empty());
    let library = reopen(library);
    assert!(library.folder(&inner).is_none());
    assert_eq!(library.assets[0].folder, Some(outer));
}

#[test]
fn a_copied_asset_is_saved_after_its_folder() {
    let root = temp_root("asset_order");
    let (project, id) = project_with_file(&root.join("clip.mp4"), 1);
    let mut library = Library::open(root.to_path_buf());
    let (tx, queued) = mpsc::channel();
    library.disk.as_mut().unwrap().worker = Worker::spawn(move |changes| {
        for (change, _) in changes {
            tx.send(change).unwrap();
        }
    });

    let folder = library.add_folder("Folder".into(), None);
    library.add_asset("A".into(), Some(folder), payload(&project, id));
    wait_for_pending(&mut library);

    let asset = asset_path(&root, &library.assets[0].id);
    assert!(!asset.exists(), "written outside the queue");
    drop(library);
    let written: Vec<PathBuf> = queued
        .iter()
        .flat_map(|change| match change {
            Change::Write(files) => files,
            Change::Remove(_) => unreachable!(),
        })
        .map(|file| file.path)
        .collect();
    assert_eq!(written, [root.join("folders.json"), asset]);
}

#[test]
fn a_shortcut_stays_with_its_preset_when_the_new_one_cannot_be_saved() {
    let root = temp_root("shortcut_error");
    let mut library = Library::open(root.to_path_buf());
    let key = Shortcut::plain(egui::Key::Num1);
    library.add_preset(preset("First", Some(key)));
    let second = library.add_preset(preset("Second", None));
    assert!(library.finish_writes().is_empty());
    block(&preset_path(&root, &second));

    library.update_preset(&second, |p| p.shortcut = Some(key));

    let errors = library.finish_writes();
    assert_eq!(errors.len(), 1, "{errors:?}");
    let library = reopen(library);
    assert_eq!(library.presets.len(), 1);
    assert_eq!(library.presets[0].1.shortcut, Some(key));
}

#[test]
fn an_import_whose_folders_cannot_be_saved_adds_nothing() {
    let root = temp_root("import_error");
    let shots = root.join("Shots");
    std::fs::create_dir_all(&shots).unwrap();
    std::fs::write(shots.join("a.png"), b"never read").unwrap();
    std::fs::create_dir(root.join("library")).unwrap();
    let mut library = Library::open(root.join("library"));
    block(&root.join("library").join("folders.json"));
    let origin = ClipboardOrigin {
        instance: 0,
        epoch: 0,
    };

    let tree = vv_session::MediaTree::scan(std::slice::from_ref(&shots));
    assert!(library.import_tree(tree, None, origin).is_err());

    assert!(library.folders.is_empty());
    assert!(library.pending().next().is_none());
}
