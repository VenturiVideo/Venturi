use super::*;
use crate::{
    AudioEffect, AudioEffectKind, Clip, ClipId, CrossTransition, Ease, EffectId, FrameIdx, History,
    InsertClip, MediaMeta, PluginState, PushDirection, Rational, Track, TrackKind, Transition,
    TransitionKind, Vst3Effect,
};

fn clip_at(timeline_start: FrameIdx, len: FrameIdx, id: u64) -> Clip {
    Clip::from_source_range(
        ClipId(id),
        ClipSource::SolidColor,
        0,
        len,
        timeline_start,
        Rational::one(),
    )
}

fn absorb_all(
    project: &mut Project,
    other: Project,
    reuse: &HashMap<MediaId, MediaId>,
    folder: Option<FolderId>,
) -> Vec<TimelineId> {
    let mut add = AddEntities::new(CommandLabel::ImportOtio);
    let (timelines, _) = absorb(project, &mut add, other, reuse, folder);
    History::default().do_command(project, Box::new(add));
    timelines
}

fn project_with_timeline_item() -> (Project, MediaId) {
    let mut project = Project::default();
    let a = project.alloc_clip_id();
    let b = project.alloc_clip_id();
    let group = project.alloc_link_group_id();
    let mut clip_a = clip_at(0, 10, a.0);
    clip_a.linked_group = Some(group);
    let mut track = Track::new(TrackKind::Video);
    track.clips = vec![clip_a, clip_at(10, 10, b.0)];
    track.crossings = vec![CrossTransition {
        left_clip: a,
        right_clip: b,
        transition: Transition {
            kind: TransitionKind::Push,
            duration: 4,
            direction: PushDirection::Right,
            ease: Ease::None,
            curve: 0.0,
        },
    }];
    let timeline = project.timelines.insert(Timeline {
        name: "Timeline 1".into(),
        fps: Rational::new(30, 1),
        resolution: (64, 48),
        tracks: vec![track],
        markers: Vec::new(),
        master: Default::default(),
    });
    let media_id = project.media_pool.insert(MediaItem {
        path: "Timeline 1".into(),
        meta: MediaMeta {
            duration_frames: 0,
            fps: Rational::new(30, 1),
            width: 64,
            height: 48,
            has_video: true,
            has_audio: false,
            sample_rate: 48_000,
            channels: 2,
            audio_streams: 1,
            file: Default::default(),
        },
        content_hash: 0,
        compound: Some(timeline),
        folder: None,
    });
    project.sync_compound_meta(media_id);
    (project, media_id)
}

#[test]
fn duplicate_timeline_copies_clips_with_fresh_ids() {
    let (mut project, source) = project_with_timeline_item();
    let (copy, add) =
        duplicate_timeline(&mut project, source, "Timeline 1 copy".into()).expect("a timeline");
    History::default().do_command(&mut project, Box::new(add));

    let source_tl = &project.timelines[project.media_pool[source].compound.unwrap()];
    let copy_tl = &project.timelines[project.media_pool[copy].compound.unwrap()];
    assert_eq!(copy_tl.name, "Timeline 1 copy");
    assert_eq!(
        project.media_pool[copy].path,
        std::path::Path::new("Timeline 1 copy")
    );
    assert_eq!(project.media_pool[copy].meta.duration_frames, 20);

    let (src, dup) = (&source_tl.tracks[0], &copy_tl.tracks[0]);
    assert_eq!(dup.clips.len(), 2);
    for (s, d) in src.clips.iter().zip(&dup.clips) {
        assert_ne!(s.id, d.id);
        assert_eq!(s.timeline_start, d.timeline_start);
    }
    assert!(dup.clips[0].linked_group.is_some());
    assert_ne!(dup.clips[0].linked_group, src.clips[0].linked_group);
    assert_eq!(dup.crossings[0].left_clip, dup.clips[0].id);
    assert_eq!(dup.crossings[0].right_clip, dup.clips[1].id);
}

fn vst3_effect(id: EffectId) -> AudioEffect {
    AudioEffect::new(AudioEffectKind::Vst3(Vst3Effect {
        id,
        class_id: "0123456789ABCDEF0123456789ABCDEF".into(),
        name: "Plugin".into(),
        vendor: "Vendor".into(),
        version: "1.0".into(),
        component_state: PluginState::new(vec![1, 2, 3]),
        controller_state: PluginState::new(vec![4]),
    }))
}

fn effect_id(effect: &AudioEffect) -> EffectId {
    match &effect.kind {
        AudioEffectKind::Vst3(v) => v.id,
        _ => unreachable!(),
    }
}

#[test]
fn duplicate_timeline_gives_plugin_effects_fresh_ids() {
    let (mut project, source) = project_with_timeline_item();
    let timeline = project.media_pool[source].compound.unwrap();
    let track_effect = vst3_effect(EffectId::fresh());
    let master_effect = vst3_effect(EffectId::fresh());
    let tl = &mut project.timelines[timeline];
    tl.tracks[0].mix.effects.push(track_effect.clone());
    tl.master.effects.push(master_effect.clone());

    let (copy, add) = duplicate_timeline(&mut project, source, "copy".into()).expect("a timeline");
    History::default().do_command(&mut project, Box::new(add));
    let copy_tl = &project.timelines[project.media_pool[copy].compound.unwrap()];

    let ids = |effect: &AudioEffect| match &effect.kind {
        AudioEffectKind::Vst3(v) => (v.id, v.class_id.clone(), v.component_state.clone()),
        _ => unreachable!(),
    };
    let (src_track, dup_track) = (ids(&track_effect), ids(&copy_tl.tracks[0].mix.effects[0]));
    let (src_master, dup_master) = (ids(&master_effect), ids(&copy_tl.master.effects[0]));
    assert_ne!(src_track.0, dup_track.0);
    assert_ne!(src_master.0, dup_master.0);
    assert_eq!(src_track.1, dup_track.1);
    assert_eq!(src_track.2, dup_track.2);
    assert_eq!(src_master.1, dup_master.1);
    assert_eq!(src_master.2, dup_master.2);
}

#[test]
fn rename_timeline_renames_pool_item_and_timeline() {
    let (mut project, media_id) = project_with_timeline_item();
    let mut history = History::default();
    history.do_command(
        &mut project,
        Box::new(RenameTimeline::new(media_id, "Edit".into())),
    );
    assert_eq!(
        project.media_pool[media_id].path,
        std::path::Path::new("Edit")
    );
    let timeline = project.media_pool[media_id].compound.unwrap();
    assert_eq!(project.timelines[timeline].name, "Edit");

    history.undo(&mut project);
    assert_eq!(project.timelines[timeline].name, "Timeline 1");
    assert_eq!(
        project.media_pool[media_id].path,
        std::path::Path::new("Timeline 1")
    );
}

fn media_item(path: &str) -> MediaItem {
    let (project, timeline_item) = project_with_timeline_item();
    MediaItem {
        path: path.into(),
        compound: None,
        ..project.media_pool[timeline_item].clone()
    }
}

/// What an OTIO import produces: media and a timeline using them, with
/// ids that collide with the destination's.
fn imported_project() -> (Project, MediaId, MediaId) {
    let (mut project, timeline_item) = project_with_timeline_item();
    project.media_pool.remove(timeline_item);
    let a = project.media_pool.insert(media_item("/otio/a.mp4"));
    let b = project.media_pool.insert(media_item("/otio/b.mp4"));
    let timeline = project.timelines.values_mut().next().unwrap();
    timeline.tracks[0].clips[0].source = ClipSource::Media(a);
    timeline.tracks[0].clips[1].source = ClipSource::Media(b);
    (project, a, b)
}

#[test]
fn absorb_adds_media_to_the_folder_and_a_timeline_item_at_the_root() {
    let (mut project, existing_item) = project_with_timeline_item();
    let existing_tl = project.media_pool[existing_item].compound.unwrap();
    let existing_ids: Vec<ClipId> = project.timelines[existing_tl].tracks[0]
        .clips
        .iter()
        .map(|c| c.id)
        .collect();
    let folder = project.folders.insert(MediaFolder {
        name: "otio".into(),
        parent: None,
    });
    let (imported, ..) = imported_project();

    let timelines = absorb_all(&mut project, imported, &Default::default(), Some(folder));

    assert_eq!(timelines.len(), 1);
    assert_eq!(project.timelines.len(), 2, "the existing timeline is kept");
    let new_tl = &project.timelines[timelines[0]];
    let track = &new_tl.tracks[0];
    for clip in &track.clips {
        assert!(!existing_ids.contains(&clip.id), "clip ids stay unique");
        let ClipSource::Media(media) = clip.source else {
            panic!("media clip expected");
        };
        assert_eq!(project.media_pool[media].folder, Some(folder));
    }
    assert_eq!(track.crossings[0].left_clip, track.clips[0].id);
    let item = project
        .media_pool
        .values()
        .find(|m| m.compound == Some(timelines[0]))
        .expect("timeline item");
    assert_eq!(item.folder, None);
    assert_eq!(item.meta.duration_frames, 20);
}

#[test]
fn absorb_reuses_the_mapped_media() {
    let (mut project, _) = project_with_timeline_item();
    let existing = project.media_pool.insert(media_item("/mine/a.mp4"));
    let (imported, a, _) = imported_project();
    let pool_before = project.media_pool.len();

    let timelines = absorb_all(&mut project, imported, &[(a, existing)].into(), None);

    assert_eq!(
        project.media_pool.len(),
        pool_before + 2,
        "b.mp4 and the timeline item"
    );
    let clips = &project.timelines[timelines[0]].tracks[0].clips;
    assert!(matches!(clips[0].source, ClipSource::Media(m) if m == existing));
}

#[test]
fn absorb_gives_plugin_effects_fresh_ids_on_every_import() {
    let (mut payload, ..) = imported_project();
    let source = EffectId::fresh();
    let timeline = payload.timelines.values_mut().next().unwrap();
    timeline.tracks[0].mix.effects.push(vst3_effect(source));

    let (mut project, ..) = project_with_timeline_item();
    let first = absorb_all(&mut project, payload.clone(), &Default::default(), None);
    let second = absorb_all(&mut project, payload, &Default::default(), None);

    let id_in = |project: &Project, tl: TimelineId| {
        effect_id(&project.timelines[tl].tracks[0].mix.effects[0])
    };
    let (first, second) = (id_in(&project, first[0]), id_in(&project, second[0]));
    assert_ne!(first, source);
    assert_ne!(second, source);
    assert_ne!(first, second);
}

#[test]
fn deleting_a_folder_moves_its_content_to_the_parent() {
    let mut project = Project::default();
    let outer = project.folders.insert(MediaFolder {
        name: "outer".into(),
        parent: None,
    });
    let inner = project.folders.insert(MediaFolder {
        name: "inner".into(),
        parent: Some(outer),
    });
    let nested = project.folders.insert(MediaFolder {
        name: "nested".into(),
        parent: Some(inner),
    });
    let media = project.media_pool.insert(MediaItem {
        folder: Some(inner),
        ..media_item("/a.mp4")
    });

    let mut history = History::default();
    history.do_command(&mut project, Box::new(DeleteFolder::new(inner)));

    assert!(!project.folders.contains_key(inner));
    assert_eq!(project.folders[nested].parent, Some(outer));
    assert_eq!(project.media_pool[media].folder, Some(outer));

    history.undo(&mut project);
    assert_eq!(project.folders[inner].parent, Some(outer));
    assert_eq!(project.folders[nested].parent, Some(inner));
    assert_eq!(project.media_pool[media].folder, Some(inner));
}

#[test]
fn a_folder_cannot_move_into_itself_or_its_descendants() {
    let mut project = Project::default();
    let outer = project.folders.insert(MediaFolder {
        name: "outer".into(),
        parent: None,
    });
    let inner = project.folders.insert(MediaFolder {
        name: "inner".into(),
        parent: Some(outer),
    });

    assert!(!project.can_move_folder(outer, Some(outer)));
    assert!(!project.can_move_folder(outer, Some(inner)));
    assert!(project.can_move_folder(inner, None));

    let mut history = History::default();
    history.do_command(&mut project, Box::new(MoveFolder::new(inner, None)));
    assert!(project.can_move_folder(outer, Some(inner)));
    history.undo(&mut project);
    assert_eq!(project.folders[inner].parent, Some(outer));
}

#[test]
fn undoing_added_entities_removes_them_and_redo_restores_their_ids() {
    let mut project = Project::default();
    let mut history = History::default();
    let mut add = AddEntities::new(CommandLabel::ImportMedia);
    let folder = add.folder(
        &mut project,
        MediaFolder {
            name: "f".into(),
            parent: None,
        },
    );
    let media = add.media(
        &mut project,
        MediaItem {
            folder: Some(folder),
            ..media_item("/a.mp4")
        },
    );
    history.do_command(&mut project, Box::new(add));
    assert_eq!(project.media_pool[media].folder, Some(folder));

    history.undo(&mut project);
    assert!(project.media_pool.is_empty() && project.folders.is_empty());
    history.redo(&mut project);
    assert_eq!(project.media_pool[media].folder, Some(folder));
    assert_eq!(project.folders[folder].name, "f");
}

#[test]
fn a_clip_added_after_an_import_finds_its_media_after_undo_and_redo() {
    let (mut project, timeline_item) = project_with_timeline_item();
    let timeline = project.media_pool[timeline_item].compound.unwrap();
    let mut history = History::default();
    let mut add = AddEntities::new(CommandLabel::ImportMedia);
    let media = add.media(&mut project, media_item("/a.mp4"));
    history.do_command(&mut project, Box::new(add));
    let mut clip = clip_at(100, 10, project.alloc_clip_id().0);
    clip.source = ClipSource::Media(media);
    history.do_command(
        &mut project,
        Box::new(InsertClip {
            timeline,
            track_index: 0,
            clip,
        }),
    );

    history.undo(&mut project);
    history.undo(&mut project);
    history.redo(&mut project);
    history.redo(&mut project);

    let clip = project.timelines[timeline].tracks[0].clips.last().unwrap();
    assert!(matches!(clip.source, ClipSource::Media(id) if project.media_pool.contains_key(id)));
}

#[test]
fn set_media_folder_undo_restores_each_media_folder() {
    let mut project = Project::default();
    let folder = project.folders.insert(MediaFolder {
        name: "f".into(),
        parent: None,
    });
    let a = project.media_pool.insert(media_item("/a.mp4"));
    let b = project.media_pool.insert(MediaItem {
        folder: Some(folder),
        ..media_item("/b.mp4")
    });
    let mut history = History::default();

    history.do_command(
        &mut project,
        Box::new(SetMediaFolder::new(vec![a, b], None)),
    );
    assert_eq!(project.media_pool[b].folder, None);
    history.undo(&mut project);

    assert_eq!(project.media_pool[a].folder, None);
    assert_eq!(project.media_pool[b].folder, Some(folder));
}

#[test]
fn rename_folder_undo_restores_the_name() {
    let mut project = Project::default();
    let folder = project.folders.insert(MediaFolder {
        name: "old".into(),
        parent: None,
    });
    let mut history = History::default();

    history.do_command(
        &mut project,
        Box::new(RenameFolder::new(folder, "new".into())),
    );
    assert_eq!(project.folders[folder].name, "new");
    history.undo(&mut project);

    assert_eq!(project.folders[folder].name, "old");
}

fn media_clip(media: MediaId, source_in: FrameIdx, source_out: FrameIdx, id: u64) -> Clip {
    Clip::from_source_range(
        ClipId(id),
        ClipSource::Media(media),
        source_in,
        source_out,
        0,
        Rational::one(),
    )
}

fn first_timeline(project: &Project) -> TimelineId {
    project.timelines.keys().next().unwrap()
}

fn shown_ranges(project: &Project, media: MediaId) -> Vec<(FrameIdx, FrameIdx)> {
    used_source_ranges(project, first_timeline(project), media)
}

#[test]
fn used_source_ranges_merges_the_clips_of_the_given_timeline_only() {
    let (mut project, timeline_item) = project_with_timeline_item();
    let media = project.media_pool.insert(media_item("/a.mp4"));
    let other = project.media_pool.insert(media_item("/b.mp4"));
    let first = project.media_pool[timeline_item].compound.unwrap();
    let mut track = Track::new(TrackKind::Video);
    track.clips = vec![
        media_clip(media, 50, 60, 100),
        media_clip(media, 0, 10, 101),
        media_clip(other, 10, 40, 102),
    ];
    project.timelines[first].tracks.push(track);
    let mut overlapping = Track::new(TrackKind::Audio);
    overlapping.clips = vec![
        media_clip(media, 5, 20, 103),
        media_clip(media, 20, 25, 104),
    ];
    project.timelines[first].tracks.push(overlapping);
    let mut other_timeline = project.timelines[first].clone();
    let mut track = Track::new(TrackKind::Video);
    track.clips = vec![media_clip(media, 80, 90, 105)];
    other_timeline.tracks = vec![track];
    let second = project.timelines.insert(other_timeline);

    assert_eq!(shown_ranges(&project, media), vec![(0, 25), (50, 60)]);
    assert_eq!(shown_ranges(&project, other), vec![(10, 40)]);
    assert_eq!(used_source_ranges(&project, second, media), vec![(80, 90)]);
    assert!(used_source_ranges(&project, second, other).is_empty());
}

#[test]
fn used_source_ranges_follow_speed_and_freeze() {
    let (mut project, timeline_item) = project_with_timeline_item();
    let media = project.media_pool.insert(media_item("/a.mp4"));
    let timeline = project.media_pool[timeline_item].compound.unwrap();
    let fast = Clip::new(
        ClipId(100),
        ClipSource::Media(media),
        10,
        0,
        10,
        Rational::one(),
        Rational::new(2, 1),
    );
    let mut frozen = media_clip(media, 100, 200, 101);
    frozen.freeze = Some(150);
    let mut track = Track::new(TrackKind::Video);
    track.clips = vec![fast, frozen];
    project.timelines[timeline].tracks = vec![track];

    assert_eq!(shown_ranges(&project, media), vec![(20, 39), (150, 151)]);
}

/// Two adjacent clips of 20 frames at 2x, with a crossing of 8 on the cut:
/// left shows `20..59` of its media, right `100..139`.
fn project_with_crossing(
    kind: TransitionKind,
    duration_frames: FrameIdx,
) -> (Project, [MediaId; 2]) {
    let (mut project, timeline_item) = project_with_timeline_item();
    let timeline = project.media_pool[timeline_item].compound.unwrap();
    let media = ["/a.mp4", "/b.mp4"].map(|path| {
        let mut item = media_item(path);
        item.meta.duration_frames = duration_frames;
        project.media_pool.insert(item)
    });
    let clip = |id, media, source_offset, timeline_start| {
        Clip::new(
            ClipId(id),
            ClipSource::Media(media),
            source_offset,
            timeline_start,
            20,
            Rational::one(),
            Rational::new(2, 1),
        )
    };
    let track = &mut project.timelines[timeline].tracks[0];
    track.clips = vec![clip(100, media[0], 10, 0), clip(101, media[1], 50, 20)];
    track.crossings[0].left_clip = ClipId(100);
    track.crossings[0].right_clip = ClipId(101);
    track.crossings[0].transition.kind = kind;
    track.crossings[0].transition.duration = 8;
    (project, media)
}

fn first_track(project: &mut Project) -> &mut Track {
    &mut project.timelines.values_mut().next().unwrap().tracks[0]
}

#[test]
fn used_source_ranges_include_what_a_crossing_shows_past_the_trims() {
    let (project, [left, right]) = project_with_crossing(TransitionKind::CrossDissolve, 200);
    assert_eq!(shown_ranges(&project, left), vec![(20, 67)]);
    assert_eq!(shown_ranges(&project, right), vec![(92, 139)]);
    assert_eq!(
        used_source_ranges_by_media(&project, first_timeline(&project))[&left],
        vec![(20, 67)]
    );
}

#[test]
fn crossing_ranges_stay_within_the_media_and_the_pair() {
    let (project, [left, _]) = project_with_crossing(TransitionKind::Push, 62);
    assert_eq!(shown_ranges(&project, left), vec![(20, 62)]);

    let (mut project, [left, right]) = project_with_crossing(TransitionKind::Push, 200);
    let track = first_track(&mut project);
    track.crossings[0].transition.duration = 100;
    assert_eq!(shown_ranges(&project, left), vec![(20, 99)]);
    assert_eq!(shown_ranges(&project, right), vec![(60, 139)]);
}

#[test]
fn overlapping_crossings_count_only_the_one_on_screen() {
    let (mut project, [left, middle]) = project_with_crossing(TransitionKind::Push, 400);
    let mut item = media_item("/c.mp4");
    item.meta.duration_frames = 400;
    let last = project.media_pool.insert(item);
    let track = first_track(&mut project);
    // The middle clip is shorter than half of both windows together.
    track.clips[1].timeline_len = 4;
    let mut clip = track.clips[1].clone();
    clip.id = ClipId(102);
    clip.source = ClipSource::Media(last);
    (clip.source_offset, clip.timeline_start, clip.timeline_len) = (100, 24, 20);
    track.clips.push(clip);
    let mut second = track.crossings[0].clone();
    (second.left_clip, second.right_clip) = (ClipId(101), ClipId(102));
    track.crossings.push(second);

    assert_eq!(shown_ranges(&project, left), vec![(20, 67)]);
    assert_eq!(shown_ranges(&project, middle), vec![(92, 115)]);
    assert_eq!(shown_ranges(&project, last), vec![(200, 239)]);

    // Hidden in part.
    first_track(&mut project).crossings[0].transition.duration = 4;
    assert_eq!(shown_ranges(&project, left), vec![(20, 63)]);
    assert_eq!(shown_ranges(&project, last), vec![(196, 239)]);

    let track = first_track(&mut project);
    track.crossings[0].transition.duration = 8;
    track.crossings.reverse();
    assert_eq!(shown_ranges(&project, left), vec![(20, 59)]);
    assert_eq!(shown_ranges(&project, last), vec![(192, 239)]);
    assert_eq!(
        used_source_ranges_by_media(&project, first_timeline(&project))[&last],
        vec![(192, 239)]
    );
}

#[test]
fn crossings_that_show_nothing_past_the_trims_add_no_range() {
    let trimmed = |project: &Project, [left, right]: [MediaId; 2]| {
        assert_eq!(shown_ranges(project, left), vec![(20, 59)]);
        assert_eq!(shown_ranges(project, right), vec![(100, 139)]);
    };
    let (mut project, media) = project_with_crossing(TransitionKind::Push, 200);
    first_track(&mut project).clips[1].timeline_start += 1;
    trimmed(&project, media);

    let (mut project, media) = project_with_crossing(TransitionKind::Push, 200);
    first_track(&mut project).kind = TrackKind::Audio;
    assert_eq!(shown_ranges(&project, media[0]), vec![(20, 60)]);
    assert_eq!(shown_ranges(&project, media[1]), vec![(100, 140)]);

    let (mut project, [left, _]) = project_with_crossing(TransitionKind::Push, 200);
    first_track(&mut project).clips[0].freeze = Some(30);
    assert_eq!(shown_ranges(&project, left), vec![(30, 31)]);
}

#[test]
fn used_source_ranges_by_media_matches_the_single_media_query() {
    let (mut project, timeline_item) = project_with_timeline_item();
    let media = project.media_pool.insert(media_item("/a.mp4"));
    let other = project.media_pool.insert(media_item("/b.mp4"));
    let unused = project.media_pool.insert(media_item("/c.mp4"));
    let timeline = project.media_pool[timeline_item].compound.unwrap();
    let mut track = Track::new(TrackKind::Video);
    track.clips = vec![
        media_clip(media, 30, 40, 100),
        media_clip(media, 0, 35, 101),
        media_clip(other, 5, 6, 102),
    ];
    project.timelines[timeline].tracks = vec![track];

    let by_media = used_source_ranges_by_media(&project, first_timeline(&project));

    assert_eq!(by_media[&media], shown_ranges(&project, media));
    assert_eq!(by_media[&media], vec![(0, 40)]);
    assert_eq!(by_media[&other], vec![(5, 6)]);
    assert!(!by_media.contains_key(&unused));
}

#[test]
fn media_uses_count_the_audio_and_video_clips_of_the_given_timeline_only() {
    let (mut project, timeline_item) = project_with_timeline_item();
    let media = project.media_pool.insert(media_item("/a.mp4"));
    let unused = project.media_pool.insert(media_item("/b.mp4"));
    let first = project.media_pool[timeline_item].compound.unwrap();
    let mut video = Track::new(TrackKind::Video);
    video.clips = vec![
        media_clip(media, 0, 10, 100),
        media_clip(media, 20, 30, 101),
    ];
    let mut audio = Track::new(TrackKind::Audio);
    audio.clips = vec![media_clip(media, 0, 10, 102)];
    project.timelines[first].tracks = vec![video, audio];
    let mut second = project.timelines[first].clone();
    second.tracks.truncate(1);
    second.tracks[0].clips.truncate(1);
    let second = project.timelines.insert(second);

    let uses = media_uses(&project, first);

    assert_eq!(uses[&media], MediaUses { audio: 1, video: 2 });
    assert!(!uses.contains_key(&unused));
    let uses = media_uses(&project, second);
    assert_eq!(uses[&media], MediaUses { audio: 0, video: 1 });
}

/// `inner` holds 100 frames of a media on a video and on an audio track;
/// `outer` is empty.
struct Nested {
    project: Project,
    media: MediaId,
    inner: TimelineId,
    inner_item: MediaId,
    outer: TimelineId,
}

fn nested() -> Nested {
    let (mut project, inner_item) = project_with_timeline_item();
    let media = project.media_pool.insert(media_item("/a.mp4"));
    let inner = project.media_pool[inner_item].compound.unwrap();
    let mut empty = project.timelines[inner].clone();
    empty.tracks = Vec::new();
    let outer = project.timelines.insert(empty);
    let mut video = Track::new(TrackKind::Video);
    video.clips = vec![media_clip(media, 200, 300, 100)];
    let mut audio = Track::new(TrackKind::Audio);
    audio.clips = vec![media_clip(media, 500, 600, 101)];
    project.timelines[inner].tracks = vec![video, audio];
    Nested {
        project,
        media,
        inner,
        inner_item,
        outer,
    }
}

fn place(project: &mut Project, timeline: TimelineId, kind: TrackKind, clips: Vec<Clip>) {
    let mut track = Track::new(kind);
    track.clips = clips;
    project.timelines[timeline].tracks.push(track);
}

#[test]
fn a_compound_never_placed_uses_nothing() {
    let n = nested();
    assert!(used_source_ranges_by_media(&n.project, n.outer).is_empty());
    assert!(media_uses(&n.project, n.outer).is_empty());
}

#[test]
fn a_placed_compound_uses_the_media_it_shows() {
    let mut n = nested();
    let whole = media_clip(n.inner_item, 0, 100, 110);
    place(&mut n.project, n.outer, TrackKind::Video, vec![whole]);
    let by_media = used_source_ranges_by_media(&n.project, n.outer);
    assert_eq!(by_media[&n.media], vec![(200, 300)]);
    assert_eq!(by_media[&n.inner_item], vec![(0, 100)]);
    let uses = media_uses(&n.project, n.outer);
    assert_eq!(uses[&n.media], MediaUses { audio: 0, video: 1 });

    let trimmed = media_clip(n.inner_item, 10, 30, 111);
    place(&mut n.project, n.outer, TrackKind::Audio, vec![trimmed]);
    assert_eq!(
        used_source_ranges(&n.project, n.outer, n.media),
        vec![(200, 300), (510, 530)]
    );
    let uses = media_uses(&n.project, n.outer);
    assert_eq!(uses[&n.media], MediaUses { audio: 1, video: 1 });
}

#[test]
fn media_trimmed_out_of_a_compound_is_not_used() {
    let mut n = nested();
    let other = n.project.media_pool.insert(media_item("/b.mp4"));
    let mut late = media_clip(other, 0, 50, 102);
    late.timeline_start = 100;
    n.project.timelines[n.inner].tracks[0].clips.push(late);
    let trimmed = media_clip(n.inner_item, 20, 100, 110);
    place(&mut n.project, n.outer, TrackKind::Video, vec![trimmed]);

    assert_eq!(
        used_source_ranges(&n.project, n.outer, n.media),
        vec![(220, 300)]
    );
    assert!(!media_uses(&n.project, n.outer).contains_key(&other));
}

#[test]
fn compounds_count_their_media_at_any_depth_and_for_each_placement() {
    let mut n = nested();
    let mut empty = n.project.timelines[n.outer].clone();
    empty.name = "Middle".into();
    let middle = n.project.timelines.insert(empty.clone());
    let middle_item = n.project.timeline_item(middle, &empty, None);
    let middle_item = n.project.media_pool.insert(middle_item);
    let inner_clip = media_clip(n.inner_item, 10, 90, 110);
    place(&mut n.project, middle, TrackKind::Video, vec![inner_clip]);
    let first = media_clip(middle_item, 0, 5, 111);
    let mut second = media_clip(middle_item, 20, 30, 112);
    second.timeline_start = 5;
    place(
        &mut n.project,
        n.outer,
        TrackKind::Video,
        vec![first, second],
    );

    assert_eq!(
        used_source_ranges(&n.project, n.outer, n.media),
        vec![(210, 215), (230, 240)]
    );
    let uses = media_uses(&n.project, n.outer);
    assert_eq!(uses[&n.media], MediaUses { audio: 0, video: 2 });
}

#[test]
fn a_crossing_in_a_compound_counts_only_where_the_compound_shows_it() {
    let (mut project, [left, right]) = project_with_crossing(TransitionKind::Push, 200);
    let inner = first_timeline(&project);
    let inner_item = project
        .media_pool
        .iter()
        .find(|(_, m)| m.compound == Some(inner))
        .unwrap()
        .0;
    let mut empty = project.timelines[inner].clone();
    empty.tracks = Vec::new();
    let outer = project.timelines.insert(empty);
    let up_to_22 = media_clip(inner_item, 0, 22, 110);
    place(&mut project, outer, TrackKind::Video, vec![up_to_22]);

    assert_eq!(used_source_ranges(&project, outer, left), vec![(20, 63)]);
    assert_eq!(used_source_ranges(&project, outer, right), vec![(92, 103)]);
}

/// The window is `16..24`: it holds frame 16 of the left clip and 23 of the
/// right one.
#[test]
fn a_smooth_cut_shows_only_the_frames_it_holds() {
    let (mut project, [left, right]) = project_with_crossing(TransitionKind::SmoothCut, 200);
    assert_eq!(shown_ranges(&project, left), vec![(20, 51), (52, 53)]);
    assert_eq!(shown_ranges(&project, right), vec![(106, 107), (108, 139)]);

    let inner = first_timeline(&project);
    let inner_item = project
        .media_pool
        .iter()
        .find(|(_, m)| m.compound == Some(inner))
        .unwrap()
        .0;
    let mut empty = project.timelines[inner].clone();
    empty.tracks = Vec::new();
    for (seen, left_shown, right_shown) in [
        ((18, 19), vec![(52, 53)], vec![(106, 107)]),
        ((0, 16), vec![(20, 51)], vec![]),
        ((24, 40), vec![], vec![(108, 139)]),
    ] {
        let outer = project.timelines.insert(empty.clone());
        let part = media_clip(inner_item, seen.0, seen.1, 110);
        place(&mut project, outer, TrackKind::Video, vec![part]);
        assert_eq!(used_source_ranges(&project, outer, left), left_shown);
        assert_eq!(used_source_ranges(&project, outer, right), right_shown);
    }
}

#[test]
fn a_smooth_cut_hidden_by_an_earlier_crossing_holds_nothing_there() {
    let (mut project, [left, right]) = project_with_crossing(TransitionKind::Push, 200);
    let track = first_track(&mut project);
    let mut hidden = track.crossings[0].clone();
    hidden.transition.kind = TransitionKind::SmoothCut;
    track.crossings.push(hidden);
    assert_eq!(shown_ranges(&project, left), vec![(20, 67)]);
    assert_eq!(shown_ranges(&project, right), vec![(92, 139)]);
}

#[test]
fn a_cycle_of_compounds_ends() {
    let mut n = nested();
    let itself = media_clip(n.inner_item, 0, 100, 110);
    place(&mut n.project, n.inner, TrackKind::Video, vec![itself]);
    assert_eq!(
        media_uses(&n.project, n.inner)[&n.media],
        MediaUses { audio: 1, video: 1 }
    );
}

/// `levels` timelines around `nested().inner`, each placing the previous one
/// in full on four tracks. Returns the outermost.
fn placed_four_times_per_level(n: &mut Nested, levels: usize) -> TimelineId {
    let empty = n.project.timelines[n.outer].clone();
    let mut item = n.inner_item;
    let mut outermost = n.inner;
    for _ in 0..levels {
        outermost = n.project.timelines.insert(empty.clone());
        for id in 110..114 {
            let whole = media_clip(item, 0, 100, id);
            place(&mut n.project, outermost, TrackKind::Video, vec![whole]);
        }
        let outer_item = n.project.timeline_item(outermost, &empty, None);
        item = n.project.media_pool.insert(outer_item);
    }
    outermost
}

#[test]
fn deeply_shared_compounds_are_counted_without_walking_every_placement() {
    let deepest = MAX_COMPOUND_DEPTH as usize;
    let mut n = nested();
    let outermost = placed_four_times_per_level(&mut n, deepest);
    assert_eq!(
        used_source_ranges(&n.project, outermost, n.media),
        vec![(200, 300)]
    );
    assert_eq!(
        media_uses(&n.project, outermost)[&n.media],
        MediaUses {
            audio: 0,
            video: 4usize.pow(deepest as u32),
        }
    );

    let mut n = nested();
    let too_deep = placed_four_times_per_level(&mut n, deepest + 1);
    assert!(!media_uses(&n.project, too_deep).contains_key(&n.media));
}

/// `levels` timelines around `item`, each placing the previous one in full.
fn wrapped(n: &mut Nested, mut item: MediaId, levels: usize) -> MediaId {
    let empty = n.project.timelines[n.outer].clone();
    for _ in 0..levels {
        let timeline = n.project.timelines.insert(empty.clone());
        let whole = media_clip(item, 0, 100, 110);
        place(&mut n.project, timeline, TrackKind::Video, vec![whole]);
        let outer_item = n.project.timeline_item(timeline, &empty, None);
        item = n.project.media_pool.insert(outer_item);
    }
    item
}

/// `last` is placed twice at the same depth, but only once inside `inner`,
/// which it places in turn: the depth limit hides the cycle from the other.
#[test]
fn a_cycle_cut_by_the_depth_limit_does_not_share_its_usage() {
    let last_depth = MAX_COMPOUND_DEPTH as usize - 1;
    let mut n = nested();
    let inner_item = n.inner_item;
    let last = wrapped(&mut n, inner_item, 1);
    let middle = wrapped(&mut n, last, 1);
    let closing = media_clip(middle, 0, 100, 111);
    place(&mut n.project, n.inner, TrackKind::Video, vec![closing]);

    let outside = wrapped(&mut n, last, last_depth - 1);
    let inside = wrapped(&mut n, inner_item, last_depth - 3);
    for (item, id) in [(outside, 112), (inside, 113)] {
        let whole = media_clip(item, 0, 100, id);
        place(&mut n.project, n.outer, TrackKind::Video, vec![whole]);
    }
    assert_eq!(
        media_uses(&n.project, n.outer)[&n.media],
        MediaUses { audio: 0, video: 2 }
    );
}

#[test]
fn only_timelines_that_lead_back_to_each_other_share_a_cycle_group() {
    let mut n = nested();
    let inner_item = n.inner_item;
    let middle_item = wrapped(&mut n, inner_item, 1);
    let middle = n.project.media_pool[middle_item].compound.unwrap();
    let whole = media_clip(middle_item, 0, 100, 111);
    place(&mut n.project, n.outer, TrackKind::Video, vec![whole]);
    let groups = cycle_groups(&n.project, n.outer);
    assert_eq!(groups.len(), 3);
    assert_ne!(groups[&middle], groups[&n.inner]);
    assert_ne!(groups[&middle], groups[&n.outer]);

    let closing = media_clip(middle_item, 0, 100, 112);
    place(&mut n.project, n.inner, TrackKind::Video, vec![closing]);
    let groups = cycle_groups(&n.project, n.outer);
    assert_eq!(groups[&middle], groups[&n.inner]);
    assert_ne!(groups[&middle], groups[&n.outer]);
}

#[test]
fn muted_tracks_and_disabled_clips_use_nothing_at_any_depth() {
    let mut n = nested();
    for (kind, id) in [(TrackKind::Video, 110), (TrackKind::Audio, 111)] {
        let whole = media_clip(n.inner_item, 0, 100, id);
        place(&mut n.project, n.outer, kind, vec![whole]);
    }
    let audio_only = (MediaUses { audio: 1, video: 0 }, vec![(500, 600)]);
    let video_only = (MediaUses { audio: 0, video: 1 }, vec![(200, 300)]);
    for timeline in [n.inner, n.outer] {
        for (track, left) in [(0, &audio_only), (1, &video_only)] {
            let original = n.project.timelines[timeline].clone();
            for mute in [true, false] {
                let changed = &mut n.project.timelines[timeline].tracks[track];
                changed.muted = mute;
                changed.clips[0].disabled = !mute;
                assert_eq!(media_uses(&n.project, n.outer)[&n.media], left.0);
                assert_eq!(used_source_ranges(&n.project, n.outer, n.media), left.1);
            }
            n.project.timelines[timeline] = original;
        }
    }
}

#[test]
fn a_crossing_shows_nothing_over_a_disabled_clip() {
    for kind in [TransitionKind::CrossDissolve, TransitionKind::SmoothCut] {
        let (mut project, [left, right]) = project_with_crossing(kind, 200);
        let enabled = shown_ranges(&project, left);
        first_track(&mut project).clips[1].disabled = true;
        assert!(shown_ranges(&project, right).is_empty());
        if kind == TransitionKind::CrossDissolve {
            assert_eq!(shown_ranges(&project, left), vec![(20, 59)]);
        } else {
            assert_eq!(shown_ranges(&project, left), enabled);
        }
        first_track(&mut project).clips[1].disabled = false;
        first_track(&mut project).clips[0].disabled = true;
        assert!(shown_ranges(&project, left).is_empty());
        if kind == TransitionKind::CrossDissolve {
            assert_eq!(shown_ranges(&project, right), vec![(100, 139)]);
        }
    }
}

#[test]
fn placements_with_different_trims_do_not_share_their_ranges() {
    let mut n = nested();
    let mut clips = vec![
        media_clip(n.inner_item, 0, 10, 110),
        media_clip(n.inner_item, 50, 60, 111),
        media_clip(n.inner_item, 0, 10, 112),
    ];
    for (clip, start) in clips.iter_mut().zip([0, 10, 20]) {
        clip.timeline_start = start;
    }
    place(&mut n.project, n.outer, TrackKind::Video, clips);
    let audio = media_clip(n.inner_item, 0, 10, 113);
    place(&mut n.project, n.outer, TrackKind::Audio, vec![audio]);

    assert_eq!(
        used_source_ranges(&n.project, n.outer, n.media),
        vec![(200, 210), (250, 260), (500, 510)]
    );
    assert_eq!(
        media_uses(&n.project, n.outer)[&n.media],
        MediaUses { audio: 1, video: 3 }
    );
}

#[test]
fn solo_filters_audio_usage_inside_a_compound_and_on_its_parent() {
    let mut n = nested();
    let other = n.project.media_pool.insert(media_item("/solo.wav"));
    place(
        &mut n.project,
        n.inner,
        TrackKind::Audio,
        vec![media_clip(other, 50, 90, 201)],
    );
    n.project.timelines[n.inner].tracks[2].solo = true;
    place(
        &mut n.project,
        n.outer,
        TrackKind::Audio,
        vec![media_clip(n.inner_item, 0, 100, 202)],
    );
    place(
        &mut n.project,
        n.outer,
        TrackKind::Audio,
        vec![media_clip(n.media, 10, 20, 203)],
    );
    n.project.timelines[n.outer].tracks[0].solo = true;
    let uses = media_uses(&n.project, n.outer);
    assert_eq!(uses[&other].audio, 1);
    assert!(!uses.contains_key(&n.media));
    assert!(used_source_ranges(&n.project, n.outer, n.media).is_empty());
    assert_eq!(
        used_source_ranges(&n.project, n.outer, other),
        vec![(50, 90)]
    );
    assert_eq!(media_uses(&n.project, n.inner)[&n.media].video, 1);
}

#[test]
fn a_frozen_audio_clip_is_silent_but_a_frozen_picture_is_used() {
    let mut n = nested();
    n.project.timelines[n.inner].tracks[0].clips[0].freeze = Some(210);
    n.project.timelines[n.inner].tracks[1].clips[0].freeze = Some(550);
    let uses = media_uses(&n.project, n.inner);
    assert_eq!(uses[&n.media], MediaUses { audio: 0, video: 1 });
    assert_eq!(
        used_source_ranges(&n.project, n.inner, n.media),
        vec![(210, 211)]
    );
}

#[test]
fn a_sped_up_audio_compound_uses_the_media_heard_between_its_last_pictures() {
    let mut n = nested();
    let sound = n.project.media_pool.insert(media_item("/b.wav"));
    let mut last = media_clip(sound, 0, 1, 201);
    last.timeline_start = 19;
    n.project.timelines[n.inner].tracks[1].clips = vec![last.clone()];
    n.project.timelines[n.inner].tracks[0].clips = vec![last];
    let fast = |id| {
        Clip::new(
            ClipId(id),
            ClipSource::Media(n.inner_item),
            0,
            0,
            10,
            Rational::one(),
            Rational::new(2, 1),
        )
    };
    let (picture, audio) = (fast(202), fast(203));
    place(&mut n.project, n.outer, TrackKind::Video, vec![picture]);
    assert!(!media_uses(&n.project, n.outer).contains_key(&sound));

    place(&mut n.project, n.outer, TrackKind::Audio, vec![audio]);
    let uses = media_uses(&n.project, n.outer);
    assert_eq!(uses[&sound], MediaUses { audio: 1, video: 0 });
    let ranges = used_source_ranges_by_media(&n.project, n.outer);
    assert_eq!(ranges[&sound], vec![(0, 1)]);
    assert_eq!(ranges[&n.inner_item], vec![(0, 20)]);
}

#[test]
fn audio_usage_covers_the_source_frames_heard_in_part_only() {
    let mut n = nested();
    let clip = |speed, source_offset, len| {
        Clip::new(
            ClipId(201),
            ClipSource::Media(n.media),
            source_offset,
            7,
            len,
            Rational::one(),
            speed,
        )
    };
    let slow = clip(Rational::new(1, 2), 3, 5);
    let fast = clip(Rational::new(3, 2), 41, 4);
    place(&mut n.project, n.outer, TrackKind::Audio, vec![slow]);
    place(&mut n.project, n.outer, TrackKind::Audio, vec![fast]);
    assert_eq!(
        used_source_ranges(&n.project, n.outer, n.media),
        vec![(1, 4), (61, 68)]
    );
}

fn sped_up(item: MediaId, speed: i32, len: FrameIdx, id: u64) -> Clip {
    Clip::new(
        ClipId(id),
        ClipSource::Media(item),
        0,
        0,
        len,
        Rational::one(),
        Rational::new(speed, 1),
    )
}

#[test]
fn a_sped_up_compound_does_not_use_what_falls_on_its_skipped_frames() {
    let mut n = nested();
    let skipped = n.project.media_pool.insert(media_item("/b.mp4"));
    let mut clips = vec![
        media_clip(n.media, 200, 201, 201),
        media_clip(skipped, 0, 1, 202),
        media_clip(n.media, 202, 210, 203),
    ];
    clips[1].timeline_start = 1;
    clips[2].timeline_start = 2;
    n.project.timelines[n.inner].tracks[0].clips = clips;
    let fast = sped_up(n.inner_item, 2, 5, 210);
    place(&mut n.project, n.outer, TrackKind::Video, vec![fast]);

    let uses = media_uses(&n.project, n.outer);
    assert!(!uses.contains_key(&skipped));
    assert_eq!(uses[&n.media], MediaUses { audio: 0, video: 2 });
    let ranges = used_source_ranges_by_media(&n.project, n.outer);
    assert_eq!(ranges[&n.media], vec![(200, 201), (202, 209)]);
    assert_eq!(ranges[&n.inner_item], vec![(0, 9)]);
}

#[test]
fn frames_skipped_by_a_compound_stay_skipped_at_any_depth() {
    let mut n = nested();
    let mut clip = media_clip(n.media, 0, 1, 201);
    clip.timeline_start = 2;
    n.project.timelines[n.inner].tracks[0].clips = vec![clip];
    let empty = n.project.timelines[n.outer].clone();
    let middle = n.project.timelines.insert(empty.clone());
    let middle_item = n.project.timeline_item(middle, &empty, None);
    let middle_item = n.project.media_pool.insert(middle_item);
    let inner = sped_up(n.inner_item, 2, 10, 210);
    place(&mut n.project, middle, TrackKind::Video, vec![inner]);
    // The middle shows frames 0, 2, 4…: the inner one 0, 4, 8…
    let outer = sped_up(middle_item, 2, 5, 211);
    place(&mut n.project, n.outer, TrackKind::Video, vec![outer]);

    assert!(media_uses(&n.project, middle).contains_key(&n.media));
    assert!(!media_uses(&n.project, n.outer).contains_key(&n.media));
    n.project.timelines[n.inner].tracks[0].clips[0].timeline_start = 4;
    assert!(media_uses(&n.project, n.outer).contains_key(&n.media));
}

#[test]
fn a_crossing_on_the_skipped_frames_of_a_compound_shows_nothing() {
    for kind in [TransitionKind::CrossDissolve, TransitionKind::SmoothCut] {
        let (mut project, media) = project_with_crossing(kind, 200);
        let inner = first_timeline(&project);
        first_track(&mut project).crossings[0].transition.duration = 2;
        let crossed = media.map(|m| used_source_ranges(&project, inner, m));
        let mut empty = project.timelines[inner].clone();
        empty.tracks = Vec::new();
        let outer = project.timelines.insert(empty);
        let item = project
            .media_pool
            .iter()
            .find(|(_, item)| item.compound == Some(inner))
            .unwrap()
            .0;
        // The window is 19..21: at 6x the frames shown are 18, 24…
        let clip = sped_up(item, 6, 5, 210);
        place(&mut project, outer, TrackKind::Video, vec![clip]);
        let through = media.map(|m| used_source_ranges(&project, outer, m));
        assert_ne!(through, crossed, "{kind:?}");
        assert_eq!(through[1][0].0, 100, "{kind:?}");
    }
}
