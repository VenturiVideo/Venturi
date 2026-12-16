use super::*;
use vv_core::FilterKind::{BoxBlur, ChromaKey, DropShadow, Exposure};

fn project_with_stacks(
    stacks: &[&[vv_core::FilterKind]],
) -> (vv_core::Project, vv_core::TimelineId, Vec<PanelTarget>) {
    let mut project = vv_core::Project::default();
    let mut track = vv_core::Track::new(vv_core::TrackKind::Video);
    for (i, stack) in stacks.iter().enumerate() {
        let mut clip = vv_core::Clip::from_source_range(
            vv_core::ClipId(i as u64),
            vv_core::ClipSource::SolidColor,
            0,
            10,
            i as FrameIdx * 10,
            vv_core::Rational::one(),
        );
        clip.effects.filters = stack.iter().map(|&k| vv_core::ClipFilter::new(k)).collect();
        track.clips.push(clip);
    }
    let timeline = project.timelines.insert(vv_core::Timeline {
        name: "T".into(),
        fps: vv_core::Rational::new(25, 1),
        resolution: (64, 36),
        tracks: vec![track],
        markers: Vec::new(),
        master: Default::default(),
    });
    let targets = (0..stacks.len())
        .map(|i| PanelTarget {
            timeline,
            track_index: 0,
            clip_id: vv_core::ClipId(i as u64),
            source_frame: 4,
            timeline_start: i as FrameIdx * 10,
            is_solid_color: true,
            is_text: false,
        })
        .collect();
    (project, timeline, targets)
}

fn apply(project: &mut vv_core::Project, commands: Vec<BoxedCommand>) {
    let mut history = vv_core::History::default();
    for command in commands {
        history.do_command(project, command);
    }
}

fn kinds(
    project: &vv_core::Project,
    timeline: vv_core::TimelineId,
    clip: u64,
) -> Vec<vv_core::FilterKind> {
    project.timelines[timeline]
        .clip(0, vv_core::ClipId(clip))
        .unwrap()
        .effects
        .filters
        .iter()
        .map(|f| f.kind)
        .collect()
}

fn drag(index: usize, kind: vv_core::FilterKind) -> FilterDrag {
    FilterDrag { index, kind }
}

#[test]
fn a_filter_is_found_at_its_place_or_by_kind() {
    let stack = || [Exposure, BoxBlur].into_iter();
    assert_eq!(filter_position(stack(), 1, BoxBlur), Some(1));
    assert_eq!(filter_position(stack(), 0, BoxBlur), Some(1));
    assert_eq!(filter_position(stack(), 5, Exposure), Some(0));
    assert_eq!(filter_position(stack(), 0, ChromaKey), None);
}

#[test]
fn a_dragged_filter_lands_before_the_slot_it_is_dropped_on() {
    let (mut project, tl, targets) = project_with_stacks(&[&[Exposure, BoxBlur, DropShadow]]);
    let commands = move_filter_commands(
        Some(&project.timelines[tl]),
        &targets,
        drag(0, Exposure),
        Some((2, DropShadow)),
    );
    apply(&mut project, commands);
    assert_eq!(kinds(&project, tl, 0), [BoxBlur, Exposure, DropShadow]);

    let commands = move_filter_commands(
        Some(&project.timelines[tl]),
        &targets,
        drag(2, DropShadow),
        Some((0, BoxBlur)),
    );
    apply(&mut project, commands);
    assert_eq!(kinds(&project, tl, 0), [DropShadow, BoxBlur, Exposure]);
}

#[test]
fn the_last_slot_moves_a_filter_to_the_end() {
    let (mut project, tl, targets) = project_with_stacks(&[&[Exposure, BoxBlur, DropShadow]]);
    let commands = move_filter_commands(
        Some(&project.timelines[tl]),
        &targets,
        drag(0, Exposure),
        None,
    );
    apply(&mut project, commands);
    assert_eq!(kinds(&project, tl, 0), [BoxBlur, DropShadow, Exposure]);
}

#[test]
fn a_drop_next_to_the_dragged_filter_sends_no_command() {
    let (project, tl, targets) = project_with_stacks(&[&[Exposure, BoxBlur]]);
    let tl = Some(&project.timelines[tl]);
    assert!(move_filter_commands(tl, &targets, drag(0, Exposure), Some((0, Exposure))).is_empty());
    assert!(move_filter_commands(tl, &targets, drag(0, Exposure), Some((1, BoxBlur))).is_empty());
    assert!(move_filter_commands(tl, &targets, drag(1, BoxBlur), None).is_empty());
}

#[test]
fn a_move_on_several_clips_follows_the_kinds_of_each_stack() {
    let (mut project, tl, targets) = project_with_stacks(&[
        &[Exposure, BoxBlur, DropShadow],
        &[DropShadow, Exposure],
        &[BoxBlur],
    ]);
    let commands = move_filter_commands(
        Some(&project.timelines[tl]),
        &targets,
        drag(2, DropShadow),
        Some((0, Exposure)),
    );
    apply(&mut project, commands);
    assert_eq!(kinds(&project, tl, 0), [DropShadow, Exposure, BoxBlur]);
    assert_eq!(
        kinds(&project, tl, 1),
        [DropShadow, Exposure],
        "already in place"
    );
    assert_eq!(kinds(&project, tl, 2), [BoxBlur], "no shadow to move");
}

#[test]
fn remove_takes_the_filter_off_every_clip_that_has_it() {
    let (mut project, tl, targets) =
        project_with_stacks(&[&[Exposure, BoxBlur], &[BoxBlur, Exposure], &[DropShadow]]);
    let commands = remove_filter_commands(Some(&project.timelines[tl]), &targets, 1, BoxBlur);
    assert_eq!(commands.len(), 2);
    apply(&mut project, commands);
    assert_eq!(kinds(&project, tl, 0), [Exposure]);
    assert_eq!(kinds(&project, tl, 1), [Exposure]);
    assert_eq!(kinds(&project, tl, 2), [DropShadow]);
}

#[test]
fn a_filter_drag_scrolls_only_near_an_edge_and_faster_past_it() {
    let view = egui::Rangef::new(100.0, 500.0);
    assert_eq!(edge_scroll_speed(300.0, view), 0.0);
    assert_eq!(edge_scroll_speed(140.0, view), 0.0, "band edge");
    assert!(
        edge_scroll_speed(120.0, view) > 0.0,
        "reveals what is above"
    );
    assert!(
        edge_scroll_speed(480.0, view) < 0.0,
        "reveals what is below"
    );
    assert!(edge_scroll_speed(101.0, view) > edge_scroll_speed(130.0, view));
    assert_eq!(
        edge_scroll_speed(0.0, view),
        edge_scroll_speed(100.0, view),
        "capped past the edge"
    );
    assert_eq!(
        edge_scroll_speed(600.0, view),
        -edge_scroll_speed(0.0, view),
        "symmetric"
    );
}

#[test]
fn a_short_panel_keeps_a_still_middle() {
    let view = egui::Rangef::new(0.0, 60.0);
    assert_eq!(edge_scroll_speed(30.0, view), 0.0);
    assert_eq!(edge_scroll_speed(0.0, egui::Rangef::new(0.0, 0.0)), 0.0);
}
