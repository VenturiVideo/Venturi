use super::*;
use crate::dispatch::tests::{create, error, ok, run_deferred};
use serde_json::Value;

/// 100 frames at 25 fps, 1920x1080: black, with a white box over its middle
/// third from frame 40 on.
fn box_from_frame_40(session: &mut Session) -> String {
    let timeline = ok(session, ToolCall::CreateTimeline(create("T")))["id"]
        .as_str()
        .unwrap()
        .to_owned();
    ok(
        session,
        ToolCall::AddTrack(AddTrackArgs {
            timeline_id: timeline.clone(),
            if_revision: None,
            kind: TrackKindArg::Video,
        }),
    );
    let mut solid = |track: &str, at, duration, color| {
        let added = ok(
            session,
            ToolCall::AddSolidColor(AddSolidColorArgs {
                timeline_id: timeline.clone(),
                if_revision: None,
                at,
                duration: Some(duration),
                track: Some(track.into()),
                color: Some(color),
            }),
        );
        added["clips"][0]["id"].as_str().unwrap().to_owned()
    };
    solid("V1", 0, 100, [0.0, 0.0, 0.0, 1.0]);
    let clip = solid("V2", 40, 60, [1.0, 1.0, 1.0, 1.0]);
    let still = |param, value| ParamKeyframesArg {
        param,
        keyframes: vec![KeyframeArg {
            frame: 40,
            value,
            interpolation: InterpolationArg::Hold,
        }],
    };
    ok(
        session,
        ToolCall::SetKeyframes(SetKeyframesArgs {
            timeline_id: timeline.clone(),
            if_revision: None,
            clip_id: clip,
            params: vec![still(KeyframeParamArg::Scale, 1.0 / 3.0)],
        }),
    );
    timeline
}

fn decode(png: &[u8]) -> (u32, u32, Vec<u8>) {
    let mut reader = png::Decoder::new(std::io::Cursor::new(png))
        .read_info()
        .unwrap();
    let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut pixels).unwrap();
    (info.width, info.height, pixels)
}

#[test]
fn render_frames_lays_the_frames_out_in_order() {
    let mut session = Session::default();
    let timeline = box_from_frame_40(&mut session);
    let output = run_deferred(
        &mut session,
        ToolCall::RenderFrames(RenderFramesArgs {
            timeline_id: timeline.clone(),
            frames: Some(vec![50, 0, 39, 50]),
            width: Some(192),
            columns: Some(2),
            ..Default::default()
        }),
    )
    .unwrap();
    assert_eq!(output.value["frames"], json!([0, 39, 50]));
    assert_eq!(output.value["image_height"], 108);

    let (width, height, pixels) = decode(&output.image_png.unwrap());
    assert_eq!((width, height), (2 * 192 + GAP, 2 * 108 + GAP));
    let red = |x: u32, y: u32| pixels[((y * width + x) * 4) as usize];
    assert_eq!(red(96, 54), 0);
    assert_eq!(red(192 + GAP + 96, 54), 0);
    assert_eq!(red(96, 108 + GAP + 54), 255);
    // The label of frame 0: the top left cell of its digit.
    assert_eq!(red(2, 2), 255);
}

#[test]
fn render_frames_crops_and_does_not_enlarge() {
    let mut session = Session::default();
    let timeline = box_from_frame_40(&mut session);
    let output = run_deferred(
        &mut session,
        ToolCall::RenderFrames(RenderFramesArgs {
            timeline_id: timeline,
            start: Some(50),
            end: Some(51),
            crop: Some([640, 360, 320, 180]),
            width: Some(1000),
            ..Default::default()
        }),
    )
    .unwrap();
    let (width, height, pixels) = decode(&output.image_png.unwrap());
    assert_eq!((width, height), (320, 180));
    // Only the box is in the crop: all white, but its edge and the label.
    let white = pixels
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|p| p[0] == 255)
        .count();
    assert!(white > 320 * 180 * 95 / 100, "white={white}");
}

#[test]
fn render_frames_refuses_what_it_cannot_show() {
    let mut session = Session::default();
    let timeline = box_from_frame_40(&mut session);
    let mut refused = |args: RenderFramesArgs| {
        error(
            &mut session,
            ToolCall::RenderFrames(RenderFramesArgs {
                timeline_id: timeline.clone(),
                ..args
            }),
        )
    };
    let default = RenderFramesArgs::default;
    assert_eq!(
        refused(RenderFramesArgs {
            frames: Some(vec![100]),
            ..default()
        }),
        "frame 100 is outside the timeline, 0 to 99"
    );
    assert_eq!(
        refused(RenderFramesArgs {
            frames: Some(vec![1]),
            step: Some(2),
            ..default()
        }),
        "give either `frames` or a range, not both"
    );
    assert_eq!(
        refused(RenderFramesArgs {
            crop: Some([1900, 0, 100, 100]),
            ..default()
        }),
        "the crop must be inside the 1920x1080 frame"
    );
    assert!(
        refused(RenderFramesArgs {
            step: Some(1),
            width: Some(1920),
            ..default()
        })
        .starts_with("the sheet would be")
    );
}

fn changes(session: &mut Session, args: FindVisualChangesArgs) -> Value {
    run_deferred(session, ToolCall::FindVisualChanges(args))
        .unwrap()
        .value
}

#[test]
fn find_visual_changes_tells_when_and_where() {
    let mut session = Session::default();
    let timeline = box_from_frame_40(&mut session);
    // One frame per step: enough comparisons for more than one worker.
    let all = changes(
        &mut session,
        FindVisualChangesArgs {
            timeline_id: timeline.clone(),
            step: Some(1),
            ..Default::default()
        },
    );
    let found = all["changes"].as_array().unwrap();
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0][0], 40);
    assert!((found[0][1].as_f64().unwrap() - 11.1).abs() < 0.5);
    for (at, expected) in [640.0, 360.0, 1280.0, 720.0].into_iter().enumerate() {
        let value = found[0][2][at].as_f64().unwrap();
        assert!((value - expected).abs() <= 24.0, "{:?}", found[0][2]);
    }

    let elsewhere = changes(
        &mut session,
        FindVisualChangesArgs {
            timeline_id: timeline,
            crop: Some([0, 0, 600, 300]),
            min_percent: Some(0.0),
            ..Default::default()
        },
    );
    assert_eq!(elsewhere["step"], 5);
    assert_eq!(elsewhere["changes"], json!([]));
}

#[test]
fn a_few_points_far_away_do_not_stretch_the_box() {
    let (width, height) = (100u32, 100u32);
    let before = vec![0u8; (width * height) as usize];
    let mut now = before.clone();
    for y in 20..40 {
        for x in 50..70 {
            now[(y * width + x) as usize] = 200;
        }
    }
    now[(95 * width + 2) as usize] = 200;
    let (percent, bounds) = difference(&before, &now, width, 14).unwrap();
    assert!((percent - 4.01).abs() < 1e-3);
    assert_eq!(bounds, [50, 20, 70, 40]);
    assert_eq!(difference(&before, &before, width, 14), None);
}
