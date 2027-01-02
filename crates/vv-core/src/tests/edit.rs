use super::*;
use crate::{InsertClip, MediaItem, MediaMeta, SetTrackFlag, Timeline, Track, TrackFlag};

fn project_with_tracks(kinds: &[TrackKind]) -> (Project, TimelineId) {
    let mut project = Project::default();
    let timeline = project.timelines.insert(Timeline {
        name: "Timeline 1".into(),
        fps: Rational::new(25, 1),
        resolution: (1920, 1080),
        tracks: kinds.iter().map(|&k| Track::new(k)).collect(),
        markers: Vec::new(),
        master: Default::default(),
    });
    (project, timeline)
}

fn media(project: &mut Project, audio_streams: u16) -> MediaId {
    project.media_pool.insert(MediaItem {
        path: "a.mp4".into(),
        meta: MediaMeta {
            duration_frames: 1000,
            fps: Rational::new(25, 1),
            width: 1920,
            height: 1080,
            has_video: true,
            has_audio: audio_streams > 0,
            sample_rate: 48000,
            channels: 2,
            audio_streams,
            file: Default::default(),
        },
        content_hash: 7,
        compound: None,
        folder: None,
    })
}

fn put(
    project: &mut Project,
    history: &mut History,
    timeline: TimelineId,
    track_index: usize,
    start: FrameIdx,
    len: FrameIdx,
) -> ClipId {
    let id = project.alloc_clip_id();
    let clip = Clip::from_source_range(id, ClipSource::SolidColor, 0, len, start, Rational::one());
    history.do_command(
        project,
        Box::new(InsertClip {
            timeline,
            track_index,
            clip,
        }),
    );
    id
}

/// A 0..100 video clip linked to a 0..100 audio clip.
fn linked_av(project: &mut Project, history: &mut History, timeline: TimelineId) -> [ClipId; 2] {
    let v = put(project, history, timeline, 0, 0, 100);
    let a = put(project, history, timeline, 1, 0, 100);
    history.do_command(
        project,
        Box::new(LinkClips::new(timeline, vec![(0, v), (1, a)])),
    );
    [v, a]
}

fn lock(project: &mut Project, history: &mut History, timeline: TimelineId, track: usize) {
    history.do_command(
        project,
        Box::new(SetTrackFlag::new(timeline, track, TrackFlag::Locked, true)),
    );
}

/// (timeline start, timeline end, source in) of every clip of a track.
fn spans(
    project: &Project,
    timeline: TimelineId,
    track: usize,
) -> Vec<(FrameIdx, FrameIdx, FrameIdx)> {
    project.timelines[timeline].tracks[track]
        .clips
        .iter()
        .map(|c| (c.timeline_start, c.timeline_end(), c.source_in()))
        .collect()
}

fn snapshot(project: &Project, timeline: TimelineId) -> Vec<Vec<(FrameIdx, FrameIdx, FrameIdx)>> {
    (0..project.timelines[timeline].tracks.len())
        .map(|t| spans(project, timeline, t))
        .collect()
}

#[test]
fn split_clips_relinks_the_right_halves_and_skips_locked_tracks() {
    let (mut project, tl) =
        project_with_tracks(&[TrackKind::Video, TrackKind::Audio, TrackKind::Audio]);
    let mut history = History::default();
    let [v, a] = linked_av(&mut project, &mut history, tl);
    put(&mut project, &mut history, tl, 2, 0, 100);
    lock(&mut project, &mut history, tl, 2);

    let split = split_clips(&mut project, &mut history, tl, 40, None);

    let lefts: Vec<ClipRef> = split.iter().map(|&(left, _)| left).collect();
    assert_eq!(lefts, vec![(0, v), (1, a)]);
    assert_eq!(spans(&project, tl, 0), vec![(0, 40, 0), (40, 100, 40)]);
    assert_eq!(spans(&project, tl, 2), vec![(0, 100, 0)]);
    let timeline = &project.timelines[tl];
    let right_v = timeline.tracks[0].clips[1].id;
    let right_a = timeline.tracks[1].clips[1].id;
    assert_eq!(timeline.linked_members(0, right_v), vec![(1, right_a)]);
    assert_eq!(timeline.linked_members(0, v), vec![(1, a)]);
}

#[test]
fn split_clips_moves_the_members_right_of_the_cut_to_the_right_half() {
    let (mut project, tl) = project_with_tracks(&[TrackKind::Video, TrackKind::Audio]);
    let mut history = History::default();
    let v = put(&mut project, &mut history, tl, 0, 0, 100);
    let left = put(&mut project, &mut history, tl, 1, 10, 10);
    let right = put(&mut project, &mut history, tl, 1, 60, 10);
    history.do_command(
        &mut project,
        Box::new(LinkClips::new(tl, vec![(0, v), (1, left), (1, right)])),
    );

    let split = split_clips(&mut project, &mut history, tl, 50, None);

    let timeline = &project.timelines[tl];
    assert_eq!(timeline.linked_members(0, v), [(1, left)]);
    assert_eq!(timeline.linked_members(0, split[0].1), [(1, right)]);
    history.undo(&mut project);
    let timeline = &project.timelines[tl];
    assert_eq!(timeline.linked_members(0, v), [(1, left), (1, right)]);
}

#[test]
fn lifting_a_range_keeps_a_partner_starting_inside_it_linked() {
    let (mut project, tl) = project_with_tracks(&[TrackKind::Video, TrackKind::Audio]);
    let mut history = History::default();
    let v = put(&mut project, &mut history, tl, 0, 0, 100);
    let a = put(&mut project, &mut history, tl, 1, 15, 100);
    history.do_command(
        &mut project,
        Box::new(LinkClips::new(tl, vec![(0, v), (1, a)])),
    );

    let mode = RangeDelete::Lift {
        tracks: Some(vec![0]),
    };
    delete_ranges(&mut project, &mut history, tl, &[(10, 20)], &mode);

    assert_eq!(spans(&project, tl, 0), [(0, 10, 0), (20, 100, 20)]);
    let timeline = &project.timelines[tl];
    let right = timeline.tracks[0].clips[1].id;
    assert_eq!(timeline.linked_members(0, v), [(1, a)]);
    assert!(timeline.linked_members(0, right).is_empty());
}

#[test]
fn split_clips_of_the_video_only_leaves_its_right_half_unlinked() {
    let (mut project, tl) = project_with_tracks(&[TrackKind::Video, TrackKind::Audio]);
    let mut history = History::default();
    let [v, a] = linked_av(&mut project, &mut history, tl);

    let only = BTreeSet::from([(0, v)]);
    let split = split_clips(&mut project, &mut history, tl, 50, Some(&only));

    // As in DaVinci Resolve: the uncut audio stays with the left half.
    let timeline = &project.timelines[tl];
    assert_eq!(timeline.linked_members(1, a), [(0, v)]);
    assert!(timeline.linked_members(0, split[0].1).is_empty());
}

#[test]
fn split_clips_restricted_to_only_leaves_the_others_whole() {
    let (mut project, tl) = project_with_tracks(&[TrackKind::Video, TrackKind::Audio]);
    let mut history = History::default();
    let v = put(&mut project, &mut history, tl, 0, 0, 100);
    put(&mut project, &mut history, tl, 1, 0, 100);

    let only = BTreeSet::from([(0, v)]);
    split_clips(&mut project, &mut history, tl, 40, Some(&only));

    assert_eq!(spans(&project, tl, 0).len(), 2);
    assert_eq!(spans(&project, tl, 1), vec![(0, 100, 0)]);
}

#[test]
fn delete_clips_keeps_the_clips_of_locked_tracks() {
    let (mut project, tl) = project_with_tracks(&[TrackKind::Video, TrackKind::Audio]);
    let mut history = History::default();
    let v = put(&mut project, &mut history, tl, 0, 0, 100);
    let a = put(&mut project, &mut history, tl, 1, 0, 100);
    lock(&mut project, &mut history, tl, 1);

    delete_clips(&mut project, &mut history, tl, &[(0, v), (1, a)]);

    assert!(spans(&project, tl, 0).is_empty());
    assert_eq!(spans(&project, tl, 1), vec![(0, 100, 0)]);
}

#[test]
fn ripple_delete_clips_takes_the_link_group_and_closes_merged_holes() {
    let (mut project, tl) = project_with_tracks(&[TrackKind::Video, TrackKind::Audio]);
    let mut history = History::default();
    let [v, _] = linked_av(&mut project, &mut history, tl);
    put(&mut project, &mut history, tl, 0, 100, 50);

    let leftmost = ripple_delete_clips(&mut project, &mut history, tl, &[(0, v)]);

    assert_eq!(leftmost, Some(0));
    assert_eq!(spans(&project, tl, 0), vec![(0, 50, 0)]);
    assert!(spans(&project, tl, 1).is_empty());
}

#[test]
fn delete_ranges_ripple_merges_ranges_and_keeps_av_in_sync() {
    let (mut project, tl) = project_with_tracks(&[TrackKind::Video, TrackKind::Audio]);
    let mut history = History::default();
    linked_av(&mut project, &mut history, tl);

    let mark = history.begin_group();
    delete_ranges(
        &mut project,
        &mut history,
        tl,
        &[(50, 60), (10, 20), (15, 30)],
        &RangeDelete::Ripple,
    );
    history.end_group(mark);

    let expected = vec![(0, 10, 0), (10, 30, 30), (30, 70, 60)];
    assert_eq!(spans(&project, tl, 0), expected);
    assert_eq!(spans(&project, tl, 1), expected);
    // Every video piece is still linked to the audio piece beside it.
    let timeline = &project.timelines[tl];
    for (video, audio) in timeline.tracks[0]
        .clips
        .iter()
        .zip(&timeline.tracks[1].clips)
    {
        assert_eq!(timeline.linked_members(0, video.id), vec![(1, audio.id)]);
    }
}

#[test]
fn delete_ranges_is_one_undo_step() {
    let (mut project, tl) = project_with_tracks(&[TrackKind::Video, TrackKind::Audio]);
    let mut history = History::default();
    linked_av(&mut project, &mut history, tl);
    let before = snapshot(&project, tl);
    let position = history.position();

    delete_ranges(
        &mut project,
        &mut history,
        tl,
        &[(10, 20), (50, 60)],
        &RangeDelete::Ripple,
    );
    assert_eq!(history.position(), position + 1);
    history.undo(&mut project);

    assert_eq!(snapshot(&project, tl), before);
}

#[test]
fn insert_media_creating_tracks_is_one_undo_step() {
    let (mut project, tl) = project_with_tracks(&[TrackKind::Video, TrackKind::Audio]);
    let mut history = History::default();
    let media = media(&mut project, 3);
    let insert = MediaInsert {
        media_id: media,
        source_in: 0,
        source_out: 50,
        video: true,
        audio: true,
    };
    let tracks = TargetTracks {
        video: Some(0),
        audio: None,
    };

    insert_media(&mut project, &mut history, tl, insert, 0, tracks).unwrap();
    assert_eq!(history.position(), 1);
    history.undo(&mut project);

    assert_eq!(project.timelines[tl].tracks.len(), 2);
    assert!(spans(&project, tl, 0).is_empty());
}

#[test]
fn an_enclosing_group_keeps_its_label_and_stays_one_step() {
    let (mut project, tl) = project_with_tracks(&[TrackKind::Video, TrackKind::Audio]);
    let mut history = History::default();
    linked_av(&mut project, &mut history, tl);
    let position = history.position();

    let mark = history.begin_group();
    split_clips(&mut project, &mut history, tl, 50, None);
    delete_ranges(
        &mut project,
        &mut history,
        tl,
        &[(10, 20), (70, 80)],
        &RangeDelete::Ripple,
    );
    history.end_group_as(mark, CommandLabel::RippleDelete);

    assert_eq!(history.position(), position + 1);
    assert_eq!(history.labels().last(), Some(CommandLabel::RippleDelete));
}

#[test]
fn delete_ranges_on_clip_edges_does_not_leave_empty_pieces() {
    let (mut project, tl) = project_with_tracks(&[TrackKind::Video]);
    let mut history = History::default();
    put(&mut project, &mut history, tl, 0, 0, 50);
    put(&mut project, &mut history, tl, 0, 50, 50);

    delete_ranges(
        &mut project,
        &mut history,
        tl,
        &[(50, 100)],
        &RangeDelete::Ripple,
    );

    assert_eq!(spans(&project, tl, 0), vec![(0, 50, 0)]);
}

#[test]
fn delete_ranges_ignores_empty_and_reversed_ranges() {
    let (mut project, tl) = project_with_tracks(&[TrackKind::Video]);
    let mut history = History::default();
    put(&mut project, &mut history, tl, 0, 0, 100);

    delete_ranges(
        &mut project,
        &mut history,
        tl,
        &[(20, 20), (40, 30)],
        &RangeDelete::Ripple,
    );

    assert_eq!(spans(&project, tl, 0), vec![(0, 100, 0)]);
}

#[test]
fn delete_ranges_lift_on_some_tracks_leaves_the_others_and_the_gap() {
    let (mut project, tl) = project_with_tracks(&[TrackKind::Video, TrackKind::Audio]);
    let mut history = History::default();
    put(&mut project, &mut history, tl, 0, 0, 100);
    put(&mut project, &mut history, tl, 1, 0, 100);

    delete_ranges(
        &mut project,
        &mut history,
        tl,
        &[(10, 20)],
        &RangeDelete::Lift {
            tracks: Some(vec![1]),
        },
    );

    assert_eq!(spans(&project, tl, 0), vec![(0, 100, 0)]);
    assert_eq!(spans(&project, tl, 1), vec![(0, 10, 0), (20, 100, 20)]);
}

#[test]
fn delete_ranges_does_not_touch_locked_tracks() {
    let (mut project, tl) = project_with_tracks(&[TrackKind::Video, TrackKind::Audio]);
    let mut history = History::default();
    put(&mut project, &mut history, tl, 0, 0, 100);
    put(&mut project, &mut history, tl, 1, 0, 100);
    lock(&mut project, &mut history, tl, 1);

    delete_ranges(
        &mut project,
        &mut history,
        tl,
        &[(10, 20)],
        &RangeDelete::Lift { tracks: None },
    );

    assert_eq!(spans(&project, tl, 0), vec![(0, 10, 0), (20, 100, 20)]);
    assert_eq!(spans(&project, tl, 1), vec![(0, 100, 0)]);
}

#[test]
fn insert_media_creates_an_audio_track_per_stream_and_links_everything() {
    let (mut project, tl) = project_with_tracks(&[TrackKind::Video, TrackKind::Audio]);
    let mut history = History::default();
    let media = media(&mut project, 2);

    let clips = insert_media(
        &mut project,
        &mut history,
        tl,
        MediaInsert {
            media_id: media,
            source_in: 0,
            source_out: 50,
            video: true,
            audio: true,
        },
        10,
        TargetTracks {
            video: Some(0),
            audio: None,
        },
    )
    .unwrap();

    assert_eq!(project.timelines[tl].tracks.len(), 3);
    assert_eq!(clips.len(), 3);
    let timeline = &project.timelines[tl];
    let (video_track, video_id) = clips[0];
    assert_eq!(timeline.linked_members(video_track, video_id).len(), 2);
    let streams: Vec<usize> = clips[1..]
        .iter()
        .map(|&(t, id)| timeline.clip(t, id).unwrap().audio_stream_index)
        .collect();
    assert_eq!(streams, vec![0, 1]);
}

/// Inserts a 50-frame media at 10 and returns the tracks of its clips,
/// video first.
fn insert_av(
    project: &mut Project,
    history: &mut History,
    tl: TimelineId,
    audio_streams: u16,
    video: bool,
    tracks: TargetTracks,
) -> Vec<usize> {
    let media_id = media(project, audio_streams);
    let insert = MediaInsert {
        media_id,
        source_in: 0,
        source_out: 50,
        video,
        audio: true,
    };
    insert_media(project, history, tl, insert, 10, tracks)
        .unwrap()
        .iter()
        .map(|&(track, _)| track)
        .collect()
}

fn on_video(track: usize) -> TargetTracks {
    TargetTracks {
        video: Some(track),
        audio: None,
    }
}

#[test]
fn the_audio_of_a_video_on_v2_goes_on_a2_overwriting_it() {
    use TrackKind::{Audio, Video};
    let (mut project, tl) = project_with_tracks(&[Video, Video, Audio, Audio]);
    let mut history = History::default();
    put(&mut project, &mut history, tl, 2, 0, 100);
    put(&mut project, &mut history, tl, 3, 0, 100);

    let tracks = insert_av(&mut project, &mut history, tl, 1, true, on_video(1));

    assert_eq!(tracks, vec![1, 3]);
    assert_eq!(spans(&project, tl, 2), vec![(0, 100, 0)]);
    assert_eq!(
        spans(&project, tl, 3),
        vec![(0, 10, 0), (10, 60, 0), (60, 100, 60)]
    );
}

#[test]
fn further_audio_streams_go_on_the_following_tracks_created_if_missing() {
    use TrackKind::{Audio, Video};
    let (mut project, tl) = project_with_tracks(&[Video, Video, Audio, Audio]);
    let mut history = History::default();

    let tracks = insert_av(&mut project, &mut history, tl, 2, true, on_video(1));

    assert_eq!(tracks, vec![1, 3, 4]);
    assert_eq!(project.timelines[tl].tracks[4].kind, Audio);
}

#[test]
fn a_video_on_v3_with_only_a1_creates_a2_empty_and_a3() {
    use TrackKind::{Audio, Video};
    let (mut project, tl) = project_with_tracks(&[Video, Video, Video, Audio]);
    let mut history = History::default();
    let position = history.position();

    let tracks = insert_av(&mut project, &mut history, tl, 1, true, on_video(2));

    assert_eq!(tracks, vec![2, 5]);
    assert_eq!(project.timelines[tl].tracks.len(), 6);
    assert!(spans(&project, tl, 4).is_empty());
    assert_eq!(history.position(), position + 1);
    history.undo(&mut project);
    assert_eq!(project.timelines[tl].tracks.len(), 4);
}

#[test]
fn a_locked_audio_destination_is_skipped_downwards() {
    use TrackKind::{Audio, Video};
    let (mut project, tl) = project_with_tracks(&[Video, Video, Audio, Audio, Audio]);
    let mut history = History::default();
    lock(&mut project, &mut history, tl, 3);

    let tracks = insert_av(&mut project, &mut history, tl, 1, true, on_video(1));

    assert_eq!(tracks, vec![1, 4]);
    assert!(spans(&project, tl, 3).is_empty());
}

#[test]
fn a_video_without_audio_tracks_drops_its_audio_even_on_v2() {
    use TrackKind::Video;
    let (mut project, tl) = project_with_tracks(&[Video, Video]);
    let mut history = History::default();

    let tracks = insert_av(&mut project, &mut history, tl, 1, true, on_video(1));

    assert_eq!(tracks, vec![1]);
    assert_eq!(project.timelines[tl].tracks.len(), 2);
}

#[test]
fn an_explicit_audio_track_takes_the_first_stream_and_the_next_ones_follow() {
    use TrackKind::{Audio, Video};
    let (mut project, tl) = project_with_tracks(&[Video, Audio, Audio]);
    let mut history = History::default();
    put(&mut project, &mut history, tl, 1, 0, 100);

    let tracks = insert_av(
        &mut project,
        &mut history,
        tl,
        2,
        false,
        TargetTracks {
            video: None,
            audio: Some(2),
        },
    );

    assert_eq!(tracks, vec![2, 3]);
    assert_eq!(spans(&project, tl, 1), vec![(0, 100, 0)]);
}

#[test]
fn insert_media_of_an_unknown_media_does_nothing() {
    let (mut project, tl) = project_with_tracks(&[TrackKind::Video]);
    let mut history = History::default();
    let media = media(&mut project, 0);
    project.media_pool.remove(media);

    let result = insert_media(
        &mut project,
        &mut history,
        tl,
        MediaInsert {
            media_id: media,
            source_in: 0,
            source_out: 50,
            video: true,
            audio: true,
        },
        0,
        TargetTracks {
            video: Some(0),
            audio: None,
        },
    );

    assert!(result.is_none());
    assert!(spans(&project, tl, 0).is_empty());
}

#[test]
fn insert_generator_overwrites_what_is_underneath() {
    let (mut project, tl) = project_with_tracks(&[TrackKind::Video]);
    let mut history = History::default();
    put(&mut project, &mut history, tl, 0, 0, 500);

    let id = insert_generator(
        &mut project,
        &mut history,
        tl,
        Generator::SolidColor,
        0,
        100,
        None,
    );

    assert_eq!(
        spans(&project, tl, 0),
        vec![(0, 100, 0), (100, 225, 0), (225, 500, 225)]
    );
    let clip = project.timelines[tl].clip(0, id).unwrap();
    assert_eq!(
        clip.effects.color.as_ref().map(|c| c.value_at(0)),
        Some(DEFAULT_SOLID_COLOR)
    );
}

fn place(
    project: &mut Project,
    history: &mut History,
    tl: TimelineId,
    media: MediaId,
    source: (FrameIdx, FrameIdx),
    at: FrameIdx,
    audio: bool,
) {
    insert_media(
        project,
        history,
        tl,
        MediaInsert {
            media_id: media,
            source_in: source.0,
            source_out: source.1,
            video: true,
            audio,
        },
        at,
        TargetTracks {
            video: Some(0),
            audio: None,
        },
    )
    .unwrap();
}

#[test]
fn media_ranges_follow_the_material_after_earlier_cuts() {
    let (mut project, tl) = project_with_tracks(&[TrackKind::Video, TrackKind::Audio]);
    let mut history = History::default();
    let media = media(&mut project, 1);
    place(&mut project, &mut history, tl, media, (0, 100), 0, true);
    delete_ranges(
        &mut project,
        &mut history,
        tl,
        &[(10, 20)],
        &RangeDelete::Ripple,
    );

    let removed = delete_media_ranges(
        &mut project,
        &mut history,
        tl,
        media,
        &[(30, 40)],
        &RangeDelete::Ripple,
    );

    assert_eq!(removed, [(0, 20, 30), (1, 20, 30)]);
    let expected = vec![(0, 10, 0), (10, 20, 20), (20, 80, 40)];
    assert_eq!(spans(&project, tl, 0), expected);
    assert_eq!(spans(&project, tl, 1), expected);
}

#[test]
fn a_media_used_twice_loses_the_frames_in_both_places() {
    let (mut project, tl) = project_with_tracks(&[TrackKind::Video]);
    let mut history = History::default();
    let media = media(&mut project, 0);
    place(&mut project, &mut history, tl, media, (0, 50), 0, false);
    place(&mut project, &mut history, tl, media, (0, 50), 100, false);

    delete_media_ranges(
        &mut project,
        &mut history,
        tl,
        media,
        &[(10, 20)],
        &RangeDelete::Lift { tracks: None },
    );

    let starts: Vec<(FrameIdx, FrameIdx)> = spans(&project, tl, 0)
        .iter()
        .map(|&(s, e, _)| (s, e))
        .collect();
    assert_eq!(starts, [(0, 10), (20, 50), (100, 110), (120, 150)]);
}

#[test]
fn lifting_media_ranges_leaves_other_material_at_the_same_time() {
    let (mut project, tl) = project_with_tracks(&[TrackKind::Video, TrackKind::Video]);
    let mut history = History::default();
    let media = media(&mut project, 0);
    place(&mut project, &mut history, tl, media, (0, 100), 0, false);
    put(&mut project, &mut history, tl, 1, 0, 100);

    delete_media_ranges(
        &mut project,
        &mut history,
        tl,
        media,
        &[(10, 20)],
        &RangeDelete::Lift { tracks: None },
    );

    assert_eq!(spans(&project, tl, 0), [(0, 10, 0), (20, 100, 20)]);
    assert_eq!(spans(&project, tl, 1), [(0, 100, 0)]);
}

#[test]
fn lifting_media_ranges_on_several_tracks_is_one_undo_step() {
    let (mut project, tl) = project_with_tracks(&[TrackKind::Video, TrackKind::Audio]);
    let mut history = History::default();
    let media = media(&mut project, 1);
    place(&mut project, &mut history, tl, media, (0, 100), 0, true);
    let before = snapshot(&project, tl);
    let position = history.position();

    delete_media_ranges(
        &mut project,
        &mut history,
        tl,
        media,
        &[(10, 20)],
        &RangeDelete::Lift { tracks: None },
    );
    assert_eq!(spans(&project, tl, 1), [(0, 10, 0), (20, 100, 20)]);
    assert_eq!(history.position(), position + 1);
    history.undo(&mut project);

    assert_eq!(snapshot(&project, tl), before);
}

#[test]
fn media_ranges_map_through_a_conformed_frame_rate() {
    let (mut project, tl) = project_with_tracks(&[TrackKind::Video]);
    let mut history = History::default();
    let media = media(&mut project, 0);
    project.media_pool[media].meta.fps = Rational::new(30000, 1001);
    place(&mut project, &mut history, tl, media, (0, 300), 0, false);
    let clip = project.timelines[tl].tracks[0].clips[0].clone();

    let mapped = media_ranges_on_timeline(&project, tl, media, &[(100, 130)], None);

    assert_eq!(
        mapped,
        [(0, clip.timeline_frame_at(100), clip.timeline_frame_at(130))]
    );
    assert_ne!(mapped[0].1, 100, "25 fps timeline, 29.97 fps media");
}

#[test]
fn media_ranges_outside_the_used_portion_remove_nothing() {
    let (mut project, tl) = project_with_tracks(&[TrackKind::Video]);
    let mut history = History::default();
    let media = media(&mut project, 0);
    place(&mut project, &mut history, tl, media, (100, 200), 0, false);
    let before = history.position();

    let removed = delete_media_ranges(
        &mut project,
        &mut history,
        tl,
        media,
        &[(0, 50), (300, 400)],
        &RangeDelete::Ripple,
    );

    assert!(removed.is_empty());
    assert_eq!(history.position(), before);
}

#[test]
fn a_generator_grows_before_its_first_frame_and_keeps_its_keyframes() {
    let (mut project, tl) = project_with_tracks(&[TrackKind::Video]);
    let mut history = History::default();
    let id = put(&mut project, &mut history, tl, 0, 50, 100);
    let clip = project.timelines[tl].clip_mut(0, id).unwrap();
    clip.effects
        .transform
        .track_mut(crate::TransformParam::Opacity)
        .upsert(10, 40.0, crate::Interpolation::Linear);
    let clip = project.timelines[tl].clip(0, id).unwrap();
    assert_eq!(trim_range(&project, clip, TrimEdge::Start).0, 0);

    trim_clip(&mut project, &mut history, tl, (0, id), TrimEdge::Start, 20);
    let clip = project.timelines[tl].clip(0, id).unwrap();
    assert_eq!(
        (clip.timeline_start, clip.source_offset, clip.timeline_len),
        (20, 0, 130)
    );
    let opacity = clip.effects.transform.track(crate::TransformParam::Opacity);
    assert_eq!(opacity.keyframes()[0].0, 40, "still at timeline frame 60");

    history.undo(&mut project);
    let clip = project.timelines[tl].clip(0, id).unwrap();
    assert_eq!((clip.timeline_start, clip.source_offset), (50, 0));
    let opacity = clip.effects.transform.track(crate::TransformParam::Opacity);
    assert_eq!(opacity.keyframes()[0].0, 10);
}

#[test]
fn a_media_clip_still_stops_at_its_first_frame() {
    let (mut project, _) = project_with_tracks(&[TrackKind::Video]);
    let media_id = media(&mut project, 0);
    let clip = Clip::from_source_range(
        ClipId(1),
        ClipSource::Media(media_id),
        10,
        100,
        50,
        Rational::one(),
    );
    assert_eq!(trim_range(&project, &clip, TrimEdge::Start).0, 40);
}

fn put_media(
    project: &mut Project,
    history: &mut History,
    timeline: TimelineId,
    track_index: usize,
    media_id: MediaId,
    source: (FrameIdx, FrameIdx),
    start: FrameIdx,
) -> ClipId {
    let id = project.alloc_clip_id();
    let clip = Clip::from_source_range(
        id,
        ClipSource::Media(media_id),
        source.0,
        source.1,
        start,
        Rational::one(),
    );
    history.do_command(
        project,
        Box::new(InsertClip {
            timeline,
            track_index,
            clip,
        }),
    );
    id
}

#[test]
fn slip_range_is_the_media_left_on_each_side() {
    let (mut project, tl) = project_with_tracks(&[TrackKind::Video]);
    let mut history = History::default();
    let media_id = media(&mut project, 0);
    let id = put_media(&mut project, &mut history, tl, 0, media_id, (100, 300), 50);
    let clip = project.timelines[tl].clip(0, id).unwrap();
    assert_eq!(slip_range(&project, clip), Some((-100, 700)));

    let generator = put(&mut project, &mut history, tl, 0, 400, 10);
    let clip = project.timelines[tl].clip(0, generator).unwrap();
    assert_eq!(slip_range(&project, clip), None);
}

#[test]
fn moving_several_clips_over_a_long_one_cuts_it_under_each() {
    let (mut project, tl) = project_with_tracks(&[TrackKind::Video, TrackKind::Video]);
    let mut history = History::default();
    put(&mut project, &mut history, tl, 0, 0, 100);
    // Out of order: the later stretch is cut first.
    let b = put(&mut project, &mut history, tl, 1, 50, 10);
    let a = put(&mut project, &mut history, tl, 1, 10, 10);
    let before = snapshot(&project, tl);

    move_clips(
        &mut project,
        &mut history,
        tl,
        vec![(b, 1, 0, 50), (a, 1, 0, 10)],
    );

    assert_eq!(
        spans(&project, tl, 0),
        [
            (0, 10, 0),
            (10, 20, 0),
            (20, 50, 20),
            (50, 60, 0),
            (60, 100, 60)
        ]
    );
    history.undo(&mut project);
    assert_eq!(snapshot(&project, tl), before);
}

#[test]
fn every_cut_of_a_linked_pair_relinks_its_right_halves() {
    let (mut project, tl) = project_with_tracks(&[TrackKind::Video, TrackKind::Audio]);
    let mut history = History::default();
    linked_av(&mut project, &mut history, tl);
    let ranges = [(0, 10, 20), (1, 10, 20), (0, 50, 60), (1, 50, 60)];

    let mut commands = Vec::new();
    crate::make_room_for_ranges(&mut project, tl, &ranges, &[], &mut commands);
    history.do_command(
        &mut project,
        Box::new(CompositeCommand::new(CommandLabel::MoveClips, commands)),
    );

    let left = [(0, 10, 0), (20, 50, 20), (60, 100, 60)];
    assert_eq!(snapshot(&project, tl), [left, left]);
    let timeline = &project.timelines[tl];
    for (v, a) in timeline.tracks[0]
        .clips
        .iter()
        .zip(&timeline.tracks[1].clips)
    {
        assert_eq!(timeline.linked_members(0, v.id), [(1, a.id)]);
    }
}

#[test]
fn overlapping_ranges_of_different_lengths_keep_the_right_halves_linked() {
    let (mut project, tl) = project_with_tracks(&[TrackKind::Video, TrackKind::Audio]);
    let mut history = History::default();
    linked_av(&mut project, &mut history, tl);

    let ranges = [(0, 10, 20), (1, 10, 25)];
    let mut commands = Vec::new();
    crate::make_room_for_ranges(&mut project, tl, &ranges, &[], &mut commands);
    history.do_command(
        &mut project,
        Box::new(CompositeCommand::new(CommandLabel::MoveClips, commands)),
    );

    assert_eq!(spans(&project, tl, 0), [(0, 10, 0), (20, 100, 20)]);
    assert_eq!(spans(&project, tl, 1), [(0, 10, 0), (25, 100, 25)]);
    let timeline = &project.timelines[tl];
    for (v, a) in timeline.tracks[0]
        .clips
        .iter()
        .zip(&timeline.tracks[1].clips)
    {
        assert_eq!(timeline.linked_members(0, v.id), [(1, a.id)]);
    }
}

#[test]
fn the_left_piece_of_a_partner_split_by_its_own_range_stays_left() {
    let (mut project, tl) = project_with_tracks(&[TrackKind::Video, TrackKind::Audio]);
    let mut history = History::default();
    let v = put(&mut project, &mut history, tl, 0, 0, 100);
    let a = put(&mut project, &mut history, tl, 1, 20, 80);
    history.do_command(
        &mut project,
        Box::new(LinkClips::new(tl, vec![(0, v), (1, a)])),
    );

    let ranges = [(0, 10, 30), (1, 25, 35)];
    let mut commands = Vec::new();
    crate::make_room_for_ranges(&mut project, tl, &ranges, &[], &mut commands);
    history.do_command(
        &mut project,
        Box::new(CompositeCommand::new(CommandLabel::MoveClips, commands)),
    );

    assert_eq!(spans(&project, tl, 0), [(0, 10, 0), (30, 100, 30)]);
    assert_eq!(spans(&project, tl, 1), [(20, 25, 0), (35, 100, 15)]);
    let timeline = &project.timelines[tl];
    assert_eq!(timeline.linked_members(0, v), [(1, a)]);
    let [right_v, right_a] = [0, 1].map(|t| timeline.tracks[t].clips[1].id);
    assert_eq!(timeline.linked_members(0, right_v), [(1, right_a)]);
}

#[test]
fn a_video_only_overwrite_leaves_the_right_half_unlinked() {
    let (mut project, tl) = project_with_tracks(&[TrackKind::Video, TrackKind::Audio]);
    let mut history = History::default();
    let [v, a] = linked_av(&mut project, &mut history, tl);

    let ranges = [(0, 40, 60), (1, 200, 210)];
    let mut commands = Vec::new();
    crate::make_room_for_ranges(&mut project, tl, &ranges, &[], &mut commands);
    history.do_command(
        &mut project,
        Box::new(CompositeCommand::new(CommandLabel::MoveClips, commands)),
    );

    // As in DaVinci Resolve: the uncut audio stays with the left half.
    assert_eq!(spans(&project, tl, 0), [(0, 40, 0), (60, 100, 60)]);
    let timeline = &project.timelines[tl];
    let right = timeline.tracks[0].clips[1].id;
    assert_eq!(timeline.linked_members(1, a), [(0, v)]);
    assert!(timeline.linked_members(0, right).is_empty());
}

#[test]
fn members_follow_the_right_half_from_the_actual_cut_in_any_range_order() {
    for ranges in [[(0, 10, 30), (1, 25, 35)], [(1, 25, 35), (0, 10, 30)]] {
        let (mut project, tl) =
            project_with_tracks(&[TrackKind::Video, TrackKind::Audio, TrackKind::Audio]);
        let mut history = History::default();
        let v = put(&mut project, &mut history, tl, 0, 20, 80);
        let a = put(&mut project, &mut history, tl, 1, 0, 100);
        let b = put(&mut project, &mut history, tl, 2, 15, 5);
        history.do_command(
            &mut project,
            Box::new(LinkClips::new(tl, vec![(0, v), (1, a), (2, b)])),
        );

        let mut commands = Vec::new();
        crate::make_room_for_ranges(&mut project, tl, &ranges, &[], &mut commands);
        history.do_command(
            &mut project,
            Box::new(CompositeCommand::new(CommandLabel::MoveClips, commands)),
        );

        assert_eq!(spans(&project, tl, 0), [(30, 100, 10)]);
        assert_eq!(spans(&project, tl, 1), [(0, 25, 0), (35, 100, 35)]);
        let timeline = &project.timelines[tl];
        let right_a = timeline.tracks[1].clips[1].id;
        assert_eq!(timeline.linked_members(1, a), [(2, b)]);
        assert_eq!(timeline.linked_members(0, v), [(1, right_a)]);
    }
}

#[test]
fn touching_ranges_do_not_strand_a_member_on_a_removed_right_half() {
    let (mut project, tl) = project_with_tracks(&[TrackKind::Video, TrackKind::Audio]);
    let mut history = History::default();
    let v = put(&mut project, &mut history, tl, 0, 0, 100);
    let a = put(&mut project, &mut history, tl, 1, 60, 100);
    history.do_command(
        &mut project,
        Box::new(LinkClips::new(tl, vec![(0, v), (1, a)])),
    );

    let ranges = [(0, 40, 50), (0, 50, 100)];
    let mut commands = Vec::new();
    crate::make_room_for_ranges(&mut project, tl, &ranges, &[], &mut commands);
    history.do_command(
        &mut project,
        Box::new(CompositeCommand::new(CommandLabel::MoveClips, commands)),
    );

    assert_eq!(spans(&project, tl, 0), [(0, 40, 0)]);
    assert_eq!(project.timelines[tl].linked_members(0, v), [(1, a)]);
}

#[test]
fn a_partner_that_followed_a_right_half_is_spared_by_a_later_range() {
    let (mut project, tl) = project_with_tracks(&[TrackKind::Video, TrackKind::Audio]);
    let mut history = History::default();
    let v = put(&mut project, &mut history, tl, 0, 0, 100);
    let a = put(&mut project, &mut history, tl, 1, 15, 85);
    history.do_command(
        &mut project,
        Box::new(LinkClips::new(tl, vec![(0, v), (1, a)])),
    );
    let before = snapshot(&project, tl);

    // The first range splits the video but only trims the audio.
    let ranges = [(0, 10, 20), (1, 10, 20), (0, 50, 60)];
    let mut commands = Vec::new();
    crate::make_room_for_ranges(&mut project, tl, &ranges, &[], &mut commands);
    history.do_command(
        &mut project,
        Box::new(CompositeCommand::new(CommandLabel::MoveClips, commands)),
    );

    assert_eq!(
        spans(&project, tl, 0),
        [(0, 10, 0), (20, 50, 20), (60, 100, 60)]
    );
    assert_eq!(spans(&project, tl, 1), [(20, 100, 5)]);
    let timeline = &project.timelines[tl];
    let middle = timeline.tracks[0].clips[1].id;
    assert_eq!(timeline.linked_members(1, a), [(0, middle)]);
    assert!(timeline.linked_members(0, v).is_empty());
    history.undo(&mut project);
    assert_eq!(snapshot(&project, tl), before);
    assert_eq!(project.timelines[tl].linked_members(0, v), [(1, a)]);
}

#[test]
fn a_partner_right_of_a_cut_follows_the_right_half() {
    let (mut project, tl) =
        project_with_tracks(&[TrackKind::Video, TrackKind::Audio, TrackKind::Audio]);
    let mut history = History::default();
    let v = put(&mut project, &mut history, tl, 0, 0, 100);
    let trimmed = put(&mut project, &mut history, tl, 1, 45, 15);
    let untouched = put(&mut project, &mut history, tl, 2, 60, 10);
    history.do_command(
        &mut project,
        Box::new(LinkClips::new(
            tl,
            vec![(0, v), (1, trimmed), (2, untouched)],
        )),
    );

    let ranges = [(0, 40, 50), (1, 40, 50)];
    let mut commands = Vec::new();
    crate::make_room_for_ranges(&mut project, tl, &ranges, &[], &mut commands);
    history.do_command(
        &mut project,
        Box::new(CompositeCommand::new(CommandLabel::MoveClips, commands)),
    );

    assert_eq!(spans(&project, tl, 0), [(0, 40, 0), (50, 100, 50)]);
    assert_eq!(spans(&project, tl, 1), [(50, 60, 5)]);
    assert_eq!(spans(&project, tl, 2), [(60, 70, 0)]);
    let timeline = &project.timelines[tl];
    let right = timeline.tracks[0].clips[1].id;
    assert_eq!(
        timeline.linked_members(0, right),
        [(1, trimmed), (2, untouched)]
    );
    assert!(timeline.linked_members(0, v).is_empty());
}

#[test]
fn a_linked_clip_away_from_the_range_is_not_touched() {
    let (mut project, tl) = project_with_tracks(&[TrackKind::Video, TrackKind::Audio]);
    let mut history = History::default();
    let v = put(&mut project, &mut history, tl, 0, 0, 100);
    let a = put(&mut project, &mut history, tl, 1, 200, 100);
    history.do_command(
        &mut project,
        Box::new(LinkClips::new(tl, vec![(0, v), (1, a)])),
    );

    let mut commands = Vec::new();
    let ranges = [(0, 10, 20), (1, 10, 20)];
    crate::make_room_for_ranges(&mut project, tl, &ranges, &[], &mut commands);
    history.do_command(
        &mut project,
        Box::new(CompositeCommand::new(CommandLabel::MoveClips, commands)),
    );

    assert_eq!(spans(&project, tl, 0), [(0, 10, 0), (20, 100, 20)]);
    assert_eq!(spans(&project, tl, 1), [(200, 300, 0)]);
}

#[test]
fn a_range_does_not_cut_a_linked_clip_on_another_track() {
    let (mut project, tl) = project_with_tracks(&[TrackKind::Video, TrackKind::Audio]);
    let mut history = History::default();
    let v = put(&mut project, &mut history, tl, 0, 0, 100);
    let a = put(&mut project, &mut history, tl, 1, 0, 100);
    history.do_command(
        &mut project,
        Box::new(LinkClips::new(tl, vec![(0, v), (1, a)])),
    );

    let mut commands = Vec::new();
    let ranges = [(0, 10, 20), (1, 50, 60)];
    crate::make_room_for_ranges(&mut project, tl, &ranges, &[], &mut commands);
    history.do_command(
        &mut project,
        Box::new(CompositeCommand::new(CommandLabel::MoveClips, commands)),
    );

    assert_eq!(spans(&project, tl, 0), [(0, 10, 0), (20, 100, 20)]);
    assert_eq!(spans(&project, tl, 1), [(0, 50, 0), (60, 100, 60)]);
}

#[test]
fn slip_clips_moves_the_content_of_the_whole_group_and_undoes() {
    let (mut project, tl) = project_with_tracks(&[TrackKind::Video, TrackKind::Audio]);
    let mut history = History::default();
    let media_id = media(&mut project, 1);
    let v = put_media(&mut project, &mut history, tl, 0, media_id, (100, 300), 50);
    let a = put_media(&mut project, &mut history, tl, 1, media_id, (100, 300), 50);
    let before = snapshot(&project, tl);

    slip_clips(&mut project, &mut history, tl, &[(0, v), (1, a)], -40);

    assert_eq!(spans(&project, tl, 0), vec![(50, 250, 60)]);
    assert_eq!(spans(&project, tl, 1), vec![(50, 250, 60)]);
    history.undo(&mut project);
    assert_eq!(snapshot(&project, tl), before);
}
