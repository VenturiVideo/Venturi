use super::*;

fn ids(n: usize) -> Vec<MediaId> {
    let mut project = vv_core::Project::default();
    (0..n)
        .map(|_| {
            project.media_pool.insert(vv_core::MediaItem {
                path: "/x".into(),
                meta: vv_core::MediaMeta {
                    duration_frames: 0,
                    fps: vv_core::Rational::new(25, 1),
                    width: 0,
                    height: 0,
                    has_video: true,
                    has_audio: false,
                    sample_rate: 0,
                    channels: 0,
                    audio_streams: 0,
                    file: Default::default(),
                },
                content_hash: 0,
                compound: None,
                folder: None,
            })
        })
        .collect()
}

fn plain() -> egui::Modifiers {
    egui::Modifiers::NONE
}

fn ctrl() -> egui::Modifiers {
    egui::Modifiers::COMMAND
}

fn shift() -> egui::Modifiers {
    egui::Modifiers::SHIFT
}

#[test]
fn plain_click_replaces_selection() {
    let order = ids(3);
    let mut state = MediaPoolState::default();
    state.click(order[0], plain(), &order);
    state.click(order[2], plain(), &order);
    assert_eq!(state.selected, BTreeSet::from([order[2]]));
}

#[test]
fn ctrl_click_toggles() {
    let order = ids(3);
    let mut state = MediaPoolState::default();
    state.click(order[0], plain(), &order);
    state.click(order[2], ctrl(), &order);
    assert_eq!(state.selected, BTreeSet::from([order[0], order[2]]));
    state.click(order[0], ctrl(), &order);
    assert_eq!(state.selected, BTreeSet::from([order[2]]));
}

#[test]
fn shift_click_selects_range_and_keeps_the_anchor() {
    let order = ids(4);
    let mut state = MediaPoolState::default();
    state.click(order[1], plain(), &order);
    state.click(order[3], shift(), &order);
    assert_eq!(
        state.selected,
        BTreeSet::from([order[1], order[2], order[3]])
    );
    // The anchor stayed the first one: a second shift+click still starts from there.
    state.click(order[0], shift(), &order);
    assert_eq!(state.selected, BTreeSet::from([order[0], order[1]]));
}

fn names(items: &[(&str, f64)]) -> Vec<(String, f64)> {
    items.iter().map(|(n, d)| ((*n).to_string(), *d)).collect()
}

fn sorted(items: &[(&str, f64)], sort: Sort) -> Vec<String> {
    let mut rows = names(items);
    // The audio uses follow the duration, the video uses go the other way.
    let uses = |r: &(String, f64)| vv_core::MediaUses {
        audio: r.1 as usize,
        video: 100 - r.1 as usize,
    };
    sort_items(&mut rows, sort, |r| r.0.as_str(), |r| r.1, uses);
    rows.into_iter().map(|r| r.0).collect()
}

#[test]
fn sorts_by_name_and_duration_in_both_directions() {
    let items = [("b.mp4", 5.0), ("a.mp4", 9.0), ("c.mp4", 1.0)];
    assert_eq!(
        sorted(
            &items,
            Sort {
                key: SortKey::Name,
                ascending: true
            }
        ),
        ["a.mp4", "b.mp4", "c.mp4"]
    );
    assert_eq!(
        sorted(
            &items,
            Sort {
                key: SortKey::Name,
                ascending: false
            }
        ),
        ["c.mp4", "b.mp4", "a.mp4"]
    );
    assert_eq!(
        sorted(
            &items,
            Sort {
                key: SortKey::Column(PoolColumn::Duration),
                ascending: true
            }
        ),
        ["c.mp4", "b.mp4", "a.mp4"]
    );
    assert_eq!(
        sorted(
            &items,
            Sort {
                key: SortKey::Column(PoolColumn::Duration),
                ascending: false
            }
        ),
        ["a.mp4", "b.mp4", "c.mp4"]
    );
}

#[test]
fn equal_durations_keep_the_name_order() {
    let items = [("b.mp4", 5.0), ("a.mp4", 5.0)];
    assert_eq!(
        sorted(
            &items,
            Sort {
                key: SortKey::Column(PoolColumn::Duration),
                ascending: true
            }
        ),
        ["a.mp4", "b.mp4"]
    );
}

#[test]
fn sorting_by_audio_or_video_uses_keeps_equal_ones_by_name() {
    let items = [("c.mp4", 2.0), ("b.mp4", 0.0), ("a.mp4", 0.0)];
    let by = |column| Sort {
        key: SortKey::Column(column),
        ascending: true,
    };
    assert_eq!(
        sorted(&items, by(PoolColumn::AudioUses)),
        ["a.mp4", "b.mp4", "c.mp4"]
    );
    assert_eq!(
        sorted(&items, by(PoolColumn::VideoUses)),
        ["c.mp4", "a.mp4", "b.mp4"]
    );
}

#[test]
fn a_sorted_column_no_longer_shown_goes_back_to_the_name() {
    let mut state = MediaPoolState::default();
    let mut columns = PoolColumns::default();
    columns.get_mut(PoolColumn::AudioUses).shown = true;
    state.toggle_sort(SortKey::Column(PoolColumn::AudioUses));
    state.sort_by_shown_only(|c| columns.shown(c));
    assert_eq!(state.sort.key, SortKey::Column(PoolColumn::AudioUses));

    columns.get_mut(PoolColumn::AudioUses).shown = false;
    state.sort_by_shown_only(|c| columns.shown(c));
    assert_eq!(state.sort, Sort::default());
}

#[test]
fn clicking_the_same_column_inverts_the_order() {
    let mut state = MediaPoolState::default();
    assert_eq!(
        state.sort,
        Sort {
            key: SortKey::Name,
            ascending: true
        }
    );
    state.toggle_sort(SortKey::Name);
    assert_eq!(
        state.sort,
        Sort {
            key: SortKey::Name,
            ascending: false
        }
    );
    state.toggle_sort(SortKey::Column(PoolColumn::Duration));
    assert_eq!(
        state.sort,
        Sort {
            key: SortKey::Column(PoolColumn::Duration),
            ascending: true
        }
    );
    state.toggle_sort(SortKey::Column(PoolColumn::Duration));
    assert_eq!(
        state.sort,
        Sort {
            key: SortKey::Column(PoolColumn::Duration),
            ascending: false
        }
    );
    state.toggle_sort(SortKey::Name);
    assert_eq!(
        state.sort,
        Sort {
            key: SortKey::Name,
            ascending: true
        }
    );
}

#[test]
fn shift_click_without_anchor_selects_only_the_clicked_one() {
    let order = ids(3);
    let mut state = MediaPoolState::default();
    state.click(order[2], shift(), &order);
    assert_eq!(state.selected, BTreeSet::from([order[2]]));
}

fn folder_ids(n: usize) -> Vec<FolderId> {
    let mut project = vv_core::Project::default();
    (0..n)
        .map(|_| {
            project.folders.insert(vv_core::MediaFolder {
                name: String::new(),
                parent: None,
            })
        })
        .collect()
}

fn describe(rows: &[PoolRow<&str, FolderId>], names: &[(FolderId, &str)]) -> Vec<String> {
    rows.iter()
        .map(|row| match row {
            PoolRow::Folder { id, depth } => {
                let name = names.iter().find(|(f, _)| f == id).unwrap().1;
                format!("{depth}:[{name}]")
            }
            PoolRow::Item { item, depth } => format!("{depth}:{item}"),
        })
        .collect()
}

#[test]
fn tree_rows_list_folders_first_and_hide_collapsed_content() {
    let f = folder_ids(3);
    let folders = [
        (f[0], "b-footage", None),
        (f[1], "a-audio", None),
        (f[2], "day1", Some(f[0])),
    ];
    let names: Vec<(FolderId, &str)> = folders.iter().map(|(id, n, _)| (*id, *n)).collect();
    let items = vec![
        ("root.mp4", None),
        ("clip.mp4", Some(f[2])),
        ("music.wav", Some(f[1])),
        ("take.mp4", Some(f[0])),
    ];

    let collapsed = tree_rows(&folders, items.clone(), &HashSet::new());
    assert_eq!(
        describe(&collapsed, &names),
        ["0:[a-audio]", "0:[b-footage]", "0:root.mp4"]
    );

    let expanded = tree_rows(&folders, items, &HashSet::from([f[0], f[2]]));
    assert_eq!(
        describe(&expanded, &names),
        [
            "0:[a-audio]",
            "0:[b-footage]",
            "1:[day1]",
            "2:clip.mp4",
            "1:take.mp4",
            "0:root.mp4"
        ]
    );
}

#[test]
fn tree_rows_put_items_of_a_missing_folder_at_the_root() {
    let f = folder_ids(2);
    let folders = [(f[0], "kept", None)];
    let rows = tree_rows(&folders, vec![("orphan.mp4", Some(f[1]))], &HashSet::new());
    assert_eq!(
        describe(&rows, &[(f[0], "kept")]),
        ["0:[kept]", "0:orphan.mp4"]
    );
}

#[test]
fn search_rows_open_only_the_folders_leading_to_a_match() {
    let f = folder_ids(4);
    let folders = [
        (f[0], "footage", None),
        (f[1], "day1", Some(f[0])),
        (f[2], "audio", None),
        (f[3], "empty", Some(f[0])),
    ];
    let names: Vec<(FolderId, &str)> = folders.iter().map(|(id, n, _)| (*id, *n)).collect();
    let items = vec![("take.mp4", Some(f[1])), ("intro.mp4", None)];

    let rows = search_rows(&folders, items);
    assert_eq!(
        describe(&rows, &names),
        ["0:[footage]", "1:[day1]", "2:take.mp4", "0:intro.mp4"]
    );
}

#[test]
fn search_matches_substrings_ignoring_case() {
    assert!(matches_search("Interview_A.MOV", "view_a"));
    assert!(matches_search("clip.mp4", "  "));
    assert!(!matches_search("clip.mp4", "take"));
}

#[test]
fn offline_media_are_rechecked_when_their_path_changes() {
    let mut project = vv_core::Project::default();
    let item = |path: &str| vv_core::MediaItem {
        path: path.into(),
        meta: vv_core::MediaMeta {
            duration_frames: 0,
            fps: vv_core::Rational::new(25, 1),
            width: 0,
            height: 0,
            has_video: true,
            has_audio: false,
            sample_rate: 0,
            channels: 0,
            audio_streams: 0,
            file: Default::default(),
        },
        content_hash: 0,
        compound: None,
        folder: None,
    };
    let present = project.media_pool.insert(item(env!("CARGO_MANIFEST_PATH")));
    let missing = project.media_pool.insert(item("/missing/clip.mov"));
    let mut state = MediaPoolState::default();

    state.refresh_offline(&project);
    assert!(!state.is_offline(&present));
    assert!(state.is_offline(&missing));

    project.media_pool[missing].path = env!("CARGO_MANIFEST_PATH").into();
    state.refresh_offline(&project);
    assert!(!state.is_offline(&missing));
}

#[test]
fn a_removed_folder_is_no_longer_the_file_drop_target() {
    let folder = folder_ids(1)[0];
    let mut state = MediaPoolState {
        file_drop_folder: Some(folder),
        ..Default::default()
    };

    state.forget(|_| true, |_| true);
    assert_eq!(state.file_drop_folder, Some(folder));

    state.forget_removed(&vv_core::Project::default());
    assert_eq!(state.file_drop_folder, None);
}

#[test]
fn a_folder_cannot_move_into_itself_or_its_descendants() {
    let folders = [
        ("a".to_string(), "A", None),
        ("b".to_string(), "B", Some("a".to_string())),
        ("c".to_string(), "C", None),
    ];
    let a = "a".to_string();
    assert!(!can_move_folder(&folders, &a, Some(&a)));
    assert!(!can_move_folder(&folders, &a, Some(&"b".to_string())));
    assert!(can_move_folder(&folders, &a, Some(&"c".to_string())));
    assert!(can_move_folder(&folders, &"b".to_string(), None));
}

#[test]
fn grid_rows_show_one_level_folders_first() {
    let folders = [
        ("b", "B", None),
        ("a", "A", None),
        ("sub", "Sub", Some("a")),
    ];
    let items = vec![
        ("root", None),
        ("in a", Some("a")),
        ("in sub", Some("sub")),
        ("lost", Some("gone")),
    ];
    let names = |rows: Vec<PoolRow<&str, &str>>| -> Vec<String> {
        rows.into_iter()
            .map(|row| match row {
                PoolRow::Folder { id, .. } => format!("[{id}]"),
                PoolRow::Item { item, .. } => item.to_string(),
            })
            .collect()
    };
    assert_eq!(
        names(grid_rows(&folders, items.clone(), None)),
        ["[a]", "[b]", "root", "lost"]
    );
    assert_eq!(
        names(grid_rows(&folders, items, Some(&"a"))),
        ["[sub]", "in a"]
    );
    assert_eq!(folder_path(&folders, &"sub"), ["a", "sub"]);
}

fn meta(duration_frames: vv_core::FrameIdx, has_audio: bool) -> vv_core::MediaMeta {
    vv_core::MediaMeta {
        duration_frames,
        fps: vv_core::Rational::new(25, 1),
        width: 0,
        height: 0,
        has_video: true,
        has_audio,
        sample_rate: 0,
        channels: 0,
        audio_streams: 0,
        file: Default::default(),
    }
}

#[test]
fn displayed_usage_clamps_to_the_media_length() {
    let video = meta(100, true);
    assert_eq!(
        displayed_usage(&video, &[(10, 20), (90, 120), (150, 160)]),
        vec![(10, 20), (90, 100)]
    );
    assert!(displayed_usage(&video, &[]).is_empty());
}

#[test]
fn an_image_is_used_whole_or_not_at_all() {
    let image = meta(vv_core::IMAGE_DURATION_FRAMES, false);
    assert_eq!(
        displayed_usage(&image, &[(3, 4)]),
        vec![(0, vv_core::IMAGE_DURATION_FRAMES)]
    );
    assert!(displayed_usage(&image, &[]).is_empty());
}
