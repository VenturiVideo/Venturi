use super::*;
use vv_core::ClipSource;
use vv_core::{Clip, Keyframed, Rgba, Track, TrackKind};
use vv_media::test_support::TempDir;

#[test]
fn export_sizes_above_the_old_fixed_caps_are_limited_by_the_device() {
    let mut settings = ExportSettings::new(PathBuf::new());
    for size in [(8192, 4320), (10000, 2000), (16384, 16384)] {
        for custom in [false, true] {
            settings.custom_size = custom.then_some(size);
            assert!(
                settings.valid_output_size(size),
                "{size:?}, custom={custom}"
            );
            assert!(settings.valid_render_size(size, 16384));
        }
    }
    settings.custom_size = Some((8192, 4320));
    assert!(!settings.valid_render_size((1920, 1080), 4096));
}

#[test]
fn custom_export_stretches_high_precision_color_without_an_extra_quantization() {
    let compositor =
        vv_render::Compositor::new_headless_with_precision(vv_core::ProcessingPrecision::High);
    let mut settings = ExportSettings::new(PathBuf::new());
    settings.custom_size = Some((16, 16));
    settings.aspect = AspectMode::Stretch;
    for value in [0.1234, 0.2003, 0.5011] {
        let layers = vec![OwnedLayer {
            content: crate::frame_provider::OwnedContent::Solid(Rgba::gray(value)),
            transform: Default::default(),
            opacity: 1.0,
            filters: Vec::new(),
            blend: Default::default(),
            masks: Vec::new(),
        }];
        assert_eq!(
            compose_export_frame(
                &compositor,
                &layers,
                vv_render::OutputFrame::scaled(16, 16, (16, 8)),
                &settings,
            ),
            compose_video_frame(&compositor, &layers, vv_render::OutputFrame::exact(16, 16)),
            "a uniform color must not change when the completed image is stretched: {value}",
        );
    }
}

#[test]
fn custom_export_dimensions_override_percent_and_reject_invalid_sizes() {
    let mut settings = ExportSettings::new(PathBuf::new());
    settings.scale_percent = 25;
    settings.custom_size = Some((1080, 1920));
    assert_eq!(settings.output_size((1920, 1080)), (1080, 1920));
    assert!(settings.valid_output_size((1920, 1080)));
    for size in [(0, 1080), (3, 1080), (1920, 1), (u32::MAX, 2)] {
        settings.custom_size = Some(size);
        assert!(!settings.valid_output_size((1920, 1080)), "{size:?}");
    }
    settings.custom_size = None;
    assert_eq!(settings.output_size((1920, 1080)), (480, 270));
}

#[test]
fn custom_export_rejects_oversized_intermediates_before_opening_output() {
    let dir = TempDir::new("vv-export-gpu-limit");
    let mut timeline = timeline_with(vec![Track {
        kind: TrackKind::Video,
        clips: vec![solid_color_clip(1, 0, 1, red())],
        ..Track::new(TrackKind::Video)
    }]);
    timeline.resolution = (8194, 8);
    let (project, id) = project_with(timeline);
    let mut settings = ExportSettings::new(dir.join("too-large.mp4"));
    settings.custom_size = Some((16, 16));
    settings.audio = None;
    let result = export_timeline(
        &project,
        id,
        &settings,
        0..1,
        &Mutex::new(ExportProgress::default()),
        &AtomicBool::new(false),
    );
    assert!(matches!(result, Err(ExportError::Failed(_))), "{result:?}");
    assert!(!settings.output_path.exists());
}

#[test]
fn custom_export_checks_output_and_required_intermediates_against_device_limits() {
    let mut settings = ExportSettings::new(PathBuf::new());
    settings.custom_size = Some((5000, 2000));
    assert!(!settings.valid_render_size((1920, 1080), 4096));
    settings.custom_size = Some((2000, 5000));
    assert!(!settings.valid_render_size((1920, 1080), 4096));
    settings.custom_size = Some((640, 360));
    assert!(!settings.valid_render_size((8192, 4096), 4096));
    assert!(!settings.valid_render_size((4096, 8192), 4096));
    assert!(settings.valid_render_size((8192, 4608), 4096));
    settings.custom_size = Some((4096, 2048));
    assert!(settings.valid_render_size((1920, 1080), 4096));
    for size in [(0, 2), (3, 2), (u32::MAX, 2)] {
        settings.custom_size = Some(size);
        assert!(!settings.valid_render_size((1920, 1080), 16384));
    }
    settings.custom_size = None;
    settings.scale_percent = 25;
    assert!(settings.valid_render_size((8192, 4096), 4096));
}

fn custom_export_layers() -> Vec<OwnedLayer> {
    let solid = |color, transform| OwnedLayer {
        content: crate::frame_provider::OwnedContent::Solid(color),
        transform,
        opacity: 1.0,
        filters: Vec::new(),
        blend: Default::default(),
        masks: Vec::new(),
    };
    vec![
        solid(red(), Default::default()),
        solid(
            blue(),
            vv_core::Transform {
                zoom: [0.25, 0.5],
                position: [4.0, 0.0],
                ..Default::default()
            },
        ),
    ]
}

#[test]
fn custom_export_preserves_composition_for_fit_fill_and_stretch() {
    let compositor = vv_render::Compositor::new_headless();
    let layers = custom_export_layers();
    let output = vv_render::OutputFrame::scaled(16, 16, (16, 8));
    let mut settings = ExportSettings::new(PathBuf::new());
    settings.custom_size = Some((16, 16));
    for mode in [AspectMode::Fit, AspectMode::Fill, AspectMode::Stretch] {
        settings.aspect = mode;
        let frame = compose_export_frame(&compositor, &layers, output, &settings);
        assert_eq!(frame.len(), 16 * 16 * 3 / 2);
        let expected = match mode {
            AspectMode::Fit => [(2, 0, 16), (2, 7, 63), (12, 7, 32), (14, 5, 63)],
            AspectMode::Fill => [(2, 0, 63), (2, 7, 63), (14, 7, 32), (14, 5, 32)],
            AspectMode::Stretch => [(2, 0, 63), (2, 7, 63), (12, 7, 32), (14, 5, 63)],
        };
        for (x, y, luma) in expected {
            assert!(
                frame[y * 16 + x].abs_diff(luma) <= 2,
                "{mode:?} at {x},{y}: {}",
                frame[y * 16 + x]
            );
        }
    }
}

#[test]
fn percentage_presets_ignore_the_remembered_custom_aspect_mode() {
    let compositor = vv_render::Compositor::new_headless();
    let layers = custom_export_layers();
    let mut settings = ExportSettings::new(PathBuf::new());
    settings.scale_percent = 75;
    let (width, height) = settings.output_size((18, 10));
    let output = vv_render::OutputFrame::scaled(width, height, (18, 10));
    assert_eq!((width, height), (12, 6));
    for aspect in [AspectMode::Fit, AspectMode::Fill, AspectMode::Stretch] {
        settings.aspect = aspect;
        assert_eq!(
            compose_export_frame(&compositor, &layers, output, &settings),
            compose_video_frame(&compositor, &layers, output),
            "returning to a rounded percentage preset must preserve its original composition"
        );
    }
}

#[test]
fn custom_export_encodes_the_requested_dimensions_and_black_bars() {
    let dir = TempDir::new("vv-custom-export");
    let mut project = Project::default();
    let mut timeline = timeline_with(vec![Track {
        id: vv_core::TrackId::fresh(),
        kind: TrackKind::Video,
        clips: vec![solid_color_clip(1, 0, 2, red())],
        muted: false,
        solo: false,
        locked: false,
        crossings: Vec::new(),
        mix: Default::default(),
        armed: Default::default(),
    }]);
    timeline.resolution = (16, 8);
    let id = project.timelines.insert(timeline);
    let mut settings = ExportSettings::new(dir.join("custom.mp4"));
    settings.custom_size = Some((16, 16));
    settings.audio = None;
    export_timeline(
        &project,
        id,
        &settings,
        0..2,
        &Mutex::new(ExportProgress::default()),
        &AtomicBool::new(false),
    )
    .unwrap();
    let meta = vv_media::probe_media(&settings.output_path).unwrap();
    assert_eq!((meta.width, meta.height), (16, 16));
    let mut decoder = vv_media::Decoder::open(&settings.output_path).unwrap();
    let (_, frame) = decoder.next_frame().unwrap().unwrap();
    assert!(frame.y[2 * 16 + 8] < 25, "top bar");
    assert!(frame.y[8 * 16 + 8] > 50, "picture");
    settings.custom_size = Some((15, 16));
    settings.output_path = dir.join("invalid.mp4");
    assert!(
        export_timeline(
            &project,
            id,
            &settings,
            0..2,
            &Mutex::new(ExportProgress::default()),
            &AtomicBool::new(false)
        )
        .is_err()
    );
    assert!(!settings.output_path.exists());
}

fn solid_color_clip(id: u64, start: FrameIdx, len: FrameIdx, color: Rgba) -> Clip {
    let mut clip = Clip::from_source_range(
        ClipId(id),
        ClipSource::SolidColor,
        0,
        len,
        start,
        vv_core::Rational::one(),
    );
    clip.effects.color = Some(Keyframed::constant(color));
    clip
}

fn timeline_with(tracks: Vec<Track>) -> Timeline {
    Timeline {
        name: "t".into(),
        fps: vv_core::Rational::new(25, 1),
        resolution: (4, 2),
        tracks,
        markers: Vec::new(),
        master: Default::default(),
    }
}

// BT.709 limited range, like `Compositor::render_layers_i420`.
const BLACK_I420: [u8; 3] = [16, 128, 128];
const RED_I420: [u8; 3] = [63, 102, 240];
const BLUE_I420: [u8; 3] = [32, 240, 118];

fn solid_i420(width: usize, height: usize, [y, u, v]: [u8; 3]) -> Vec<u8> {
    let chroma = width.div_ceil(2) * height.div_ceil(2);
    let mut data = vec![y; width * height];
    data.extend(std::iter::repeat_n(u, chroma));
    data.extend(std::iter::repeat_n(v, chroma));
    data
}

/// The I420 conversion dithers: a solid color off an 8-bit level comes out
/// one level up or down.
fn assert_i420_near(got: &[u8], expected: &[u8], context: &str) {
    assert_eq!(got.len(), expected.len(), "{context}");
    assert!(
        got.iter().zip(expected).all(|(a, b)| a.abs_diff(*b) <= 1),
        "{context}: {got:?} vs {expected:?}"
    );
}

fn red() -> Rgba {
    Rgba {
        r: 1.0,
        g: 0.0,
        b: 0.0,
        a: 1.0,
    }
}

fn blue() -> Rgba {
    Rgba {
        r: 0.0,
        g: 0.0,
        b: 1.0,
        a: 1.0,
    }
}

#[test]
fn render_video_frame_returns_black_in_a_gap() {
    let project = Project::default();
    let tl = timeline_with(vec![Track {
        id: vv_core::TrackId::fresh(),
        kind: TrackKind::Video,
        clips: vec![solid_color_clip(1, 10, 5, red())],
        muted: false,
        solo: false,
        locked: false,
        crossings: Vec::new(),
        mix: Default::default(),
        armed: Default::default(),
    }]);
    let compositor = vv_render::Compositor::new_headless();
    let mut active = StreamingFrameProvider::default();
    let frame = render_video_frame(&project, &tl, &compositor, &mut active, 0, (2, 2)).unwrap();
    assert_i420_near(&frame, &solid_i420(2, 2, BLACK_I420), "frame");
}

#[test]
fn render_video_frame_reads_solid_color_at_the_clips_source_frame() {
    let project = Project::default();
    let tl = timeline_with(vec![Track {
        id: vv_core::TrackId::fresh(),
        kind: TrackKind::Video,
        clips: vec![solid_color_clip(1, 10, 5, red())],
        muted: false,
        solo: false,
        locked: false,
        crossings: Vec::new(),
        mix: Default::default(),
        armed: Default::default(),
    }]);
    let compositor = vv_render::Compositor::new_headless();
    let mut active = StreamingFrameProvider::default();
    let frame = render_video_frame(&project, &tl, &compositor, &mut active, 12, (2, 2)).unwrap();
    assert_i420_near(&frame, &solid_i420(2, 2, RED_I420), "frame");
}

/// A video clip inside the nested timeline of a compound clip must
/// show up in the exported frame, at the position of the compound clip
/// in the outer timeline — not before/after, and not at the one it
/// would have in its nested timeline.
#[test]
fn render_video_frame_recurses_into_a_compound_clips_nested_timeline() {
    let mut project = Project::default();
    let nested_id = project.timelines.insert(Timeline {
        name: "Nested".into(),
        fps: vv_core::Rational::new(25, 1),
        resolution: (2, 2),
        tracks: vec![Track {
            id: vv_core::TrackId::fresh(),
            kind: TrackKind::Video,
            clips: vec![solid_color_clip(1, 0, 10, red())],
            muted: false,
            solo: false,
            locked: false,
            crossings: Vec::new(),
            mix: Default::default(),
            armed: Default::default(),
        }],
        markers: Vec::new(),
        master: Default::default(),
    });
    let compound_media = project.media_pool.insert(vv_core::MediaItem {
        path: "Compound Clip 1".into(),
        meta: vv_core::MediaMeta {
            duration_frames: 10,
            fps: vv_core::Rational::new(25, 1),
            width: 2,
            height: 2,
            has_video: true,
            has_audio: false,
            sample_rate: 0,
            channels: 0,
            audio_streams: 0,
            file: Default::default(),
        },
        content_hash: 1,
        compound: Some(nested_id),
        folder: None,
    });
    let compound_clip = Clip::from_source_range(
        ClipId(2),
        ClipSource::Media(compound_media),
        0,
        10,
        5,
        vv_core::Rational::one(),
    );
    let tl = timeline_with(vec![Track {
        id: vv_core::TrackId::fresh(),
        kind: TrackKind::Video,
        clips: vec![compound_clip],
        muted: false,
        solo: false,
        locked: false,
        crossings: Vec::new(),
        mix: Default::default(),
        armed: Default::default(),
    }]);
    let compositor = vv_render::Compositor::new_headless();
    let mut provider = StreamingFrameProvider::default();

    let before = render_video_frame(&project, &tl, &compositor, &mut provider, 0, (2, 2)).unwrap();
    assert_i420_near(
        &before,
        &solid_i420(2, 2, BLACK_I420),
        "before the compound clip: empty",
    );

    let during = render_video_frame(&project, &tl, &compositor, &mut provider, 7, (2, 2)).unwrap();
    assert_i420_near(
        &during,
        &solid_i420(2, 2, RED_I420),
        "inside: the content of the nested timeline",
    );
}

/// The decoder of a clip inside a compound clip stays open from one frame to
/// the next: reopening and seeking it cost about 90 ms a frame.
#[test]
fn the_decoders_of_nested_clips_stay_open_between_frames() {
    let dir = TempDir::new("vv-app-export-test");
    let path = dir.join("nested_decoder_source.mkv");
    vv_media::test_support::ffmpeg(
        &["-f", "lavfi", "-i", "color=c=red:size=4x2:rate=25:d=1"],
        &path,
    );
    let mut project = Project::default();
    let media = project.media_pool.insert(vv_core::MediaItem {
        path: path.clone(),
        meta: vv_media::probe::probe(&path).unwrap(),
        content_hash: 1,
        compound: None,
        folder: None,
    });
    let nested_clip = Clip::from_source_range(
        ClipId(1),
        ClipSource::Media(media),
        0,
        20,
        0,
        vv_core::Rational::one(),
    );
    let nested_id = project.timelines.insert(Timeline {
        name: "Nested".into(),
        fps: vv_core::Rational::new(25, 1),
        resolution: (4, 2),
        tracks: vec![Track {
            id: vv_core::TrackId::fresh(),
            kind: TrackKind::Video,
            clips: vec![nested_clip],
            muted: false,
            solo: false,
            locked: false,
            crossings: Vec::new(),
            mix: Default::default(),
            armed: Default::default(),
        }],
        markers: Vec::new(),
        master: Default::default(),
    });
    let compound_media = project.media_pool.insert(vv_core::MediaItem {
        path: "Compound Clip 1".into(),
        meta: vv_core::MediaMeta {
            duration_frames: 20,
            fps: vv_core::Rational::new(25, 1),
            width: 4,
            height: 2,
            has_video: true,
            has_audio: false,
            sample_rate: 0,
            channels: 0,
            audio_streams: 0,
            file: Default::default(),
        },
        content_hash: 2,
        compound: Some(nested_id),
        folder: None,
    });
    let compound_clip = Clip::from_source_range(
        ClipId(2),
        ClipSource::Media(compound_media),
        0,
        10,
        0,
        vv_core::Rational::one(),
    );
    let tl = timeline_with(vec![Track {
        id: vv_core::TrackId::fresh(),
        kind: TrackKind::Video,
        clips: vec![compound_clip],
        muted: false,
        solo: false,
        locked: false,
        crossings: Vec::new(),
        mix: Default::default(),
        armed: Default::default(),
    }]);
    let compositor = vv_render::Compositor::new_headless();
    let mut provider = StreamingFrameProvider::default();
    for frame in [3, 4] {
        render_video_frame(&project, &tl, &compositor, &mut provider, frame, (4, 2)).unwrap();
        assert!(provider.active.contains_key(&ClipId(1)), "frame {frame}");
    }
    render_video_frame(&project, &tl, &compositor, &mut provider, 15, (4, 2)).unwrap();
    assert!(provider.active.is_empty(), "past the compound clip: closed");
}

/// Bug reported by the user: a compound clip is a timeline like any
/// other, so where its nested timeline has nothing to show it must
/// stay transparent and let the track below show through —
/// not cover it with black.
#[test]
fn render_video_frame_lets_the_track_below_show_through_the_compound_clips_empty_area() {
    let mut project = Project::default();
    let mut nested_clip = solid_color_clip(1, 0, 10, red());
    // Cuts away the right half (crop in timeline pixels, nested 4x2).
    nested_clip.effects.transform = vv_core::TransformTracks::constant(vv_core::Transform {
        crop: [0.0, 0.0, 2.0, 0.0],
        ..Default::default()
    });
    let nested_id = project.timelines.insert(Timeline {
        name: "Nested".into(),
        fps: vv_core::Rational::new(25, 1),
        resolution: (4, 2),
        tracks: vec![Track {
            id: vv_core::TrackId::fresh(),
            kind: TrackKind::Video,
            clips: vec![nested_clip],
            muted: false,
            solo: false,
            locked: false,
            crossings: Vec::new(),
            mix: Default::default(),
            armed: Default::default(),
        }],
        markers: Vec::new(),
        master: Default::default(),
    });
    let compound_media = project.media_pool.insert(vv_core::MediaItem {
        path: "Compound Clip 1".into(),
        meta: vv_core::MediaMeta {
            duration_frames: 10,
            fps: vv_core::Rational::new(25, 1),
            width: 4,
            height: 2,
            has_video: true,
            has_audio: false,
            sample_rate: 0,
            channels: 0,
            audio_streams: 0,
            file: Default::default(),
        },
        content_hash: 1,
        compound: Some(nested_id),
        folder: None,
    });
    let compound_clip = Clip::from_source_range(
        ClipId(2),
        ClipSource::Media(compound_media),
        0,
        10,
        0,
        vv_core::Rational::one(),
    );
    let tl = timeline_with(vec![
        Track {
            id: vv_core::TrackId::fresh(),
            kind: TrackKind::Video,
            clips: vec![solid_color_clip(3, 0, 10, blue())],
            muted: false,
            solo: false,
            locked: false,
            crossings: Vec::new(),
            mix: Default::default(),
            armed: Default::default(),
        },
        Track {
            id: vv_core::TrackId::fresh(),
            kind: TrackKind::Video,
            clips: vec![compound_clip],
            muted: false,
            solo: false,
            locked: false,
            crossings: Vec::new(),
            mix: Default::default(),
            armed: Default::default(),
        },
    ]);
    let compositor = vv_render::Compositor::new_headless();
    let mut provider = StreamingFrameProvider::default();

    let frame = render_video_frame(&project, &tl, &compositor, &mut provider, 0, (4, 2)).unwrap();
    // Y plane, one byte per pixel: left covered by the red of the
    // compound clip, right uncovered (the blue below must show).
    assert_i420_near(
        &frame[0..1],
        &RED_I420[..1],
        "left: the red of the compound clip",
    );
    assert_i420_near(
        &frame[3..4],
        &BLUE_I420[..1],
        "right: the blue of the track below, not black",
    );
}

/// A PNG with transparency imported into the pool must let the track
/// below show through where it is transparent, not cover it: its alpha must
/// be preserved from decode all the way to compositing.
#[test]
fn render_video_frame_lets_the_track_below_show_through_a_transparent_png() {
    let dir = TempDir::new("vv-app-export-test");
    let path = dir.join("half_transparent.png");
    // Left half opaque red, right half fully transparent.
    vv_media::test_support::ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "color=c=red:size=4x2:d=1",
            "-vf",
            "format=rgba,geq=r='255':g='0':b='0':a='if(lt(X,2),255,0)'",
            "-frames:v",
            "1",
            "-update",
            "1",
        ],
        &path,
    );

    let mut project = Project::default();
    let meta = vv_media::probe::probe_image(&path).expect("PNG probe failed");
    let png_media = project.media_pool.insert(vv_core::MediaItem {
        path: path.clone(),
        meta,
        content_hash: 1,
        compound: None,
        folder: None,
    });
    let png_clip = Clip::from_source_range(
        ClipId(2),
        ClipSource::Media(png_media),
        0,
        10,
        0,
        vv_core::Rational::one(),
    );
    let tl = timeline_with(vec![
        Track {
            id: vv_core::TrackId::fresh(),
            kind: TrackKind::Video,
            clips: vec![solid_color_clip(3, 0, 10, blue())],
            muted: false,
            solo: false,
            locked: false,
            crossings: Vec::new(),
            mix: Default::default(),
            armed: Default::default(),
        },
        Track {
            id: vv_core::TrackId::fresh(),
            kind: TrackKind::Video,
            clips: vec![png_clip],
            muted: false,
            solo: false,
            locked: false,
            crossings: Vec::new(),
            mix: Default::default(),
            armed: Default::default(),
        },
    ]);
    let compositor = vv_render::Compositor::new_headless();
    let mut provider = StreamingFrameProvider::default();

    let frame = render_video_frame(&project, &tl, &compositor, &mut provider, 0, (4, 2)).unwrap();
    assert!(
        (frame[0] as i16 - RED_I420[0] as i16).abs() <= 4,
        "left: the opaque red of the PNG, not the blue ({})",
        frame[0]
    );
    assert!(
        (frame[3] as i16 - BLUE_I420[0] as i16).abs() <= 4,
        "right: transparent, the blue below must show ({})",
        frame[3]
    );
}

#[test]
fn render_video_frame_applies_the_transform_to_a_solid_color_clip() {
    let project = Project::default();
    let mut clip = solid_color_clip(1, 0, 5, red());
    // Crop in timeline pixels (4x2): away with the right half.
    clip.effects.transform = vv_core::TransformTracks::constant(vv_core::Transform {
        crop: [0.0, 0.0, 2.0, 0.0],
        ..Default::default()
    });
    let tl = timeline_with(vec![Track {
        id: vv_core::TrackId::fresh(),
        kind: TrackKind::Video,
        clips: vec![clip],
        muted: false,
        solo: false,
        locked: false,
        crossings: Vec::new(),
        mix: Default::default(),
        armed: Default::default(),
    }]);
    let compositor = vv_render::Compositor::new_headless();
    let mut active = StreamingFrameProvider::default();
    let frame = render_video_frame(&project, &tl, &compositor, &mut active, 0, (4, 2)).unwrap();
    // First row of the Y plane.
    assert_i420_near(&frame[0..=0], &RED_I420[..1], "pixel 0");
    assert_i420_near(&frame[3..=3], &BLACK_I420[..1], "pixel 3");
}

/// A media missing from the pool is an `Err`, not a black frame.
#[test]
fn render_video_frame_fails_loudly_when_the_clip_references_a_missing_media() {
    let missing_media_id = {
        let mut other_project = Project::default();
        other_project.media_pool.insert(vv_core::MediaItem {
            path: "dummy.mp4".into(),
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
    };
    let project = Project::default();
    let tl = timeline_with(vec![Track {
        id: vv_core::TrackId::fresh(),
        kind: TrackKind::Video,
        clips: vec![Clip::from_source_range(
            ClipId(1),
            ClipSource::Media(missing_media_id),
            0,
            10,
            0,
            vv_core::Rational::one(),
        )],
        muted: false,
        solo: false,
        locked: false,
        crossings: Vec::new(),
        mix: Default::default(),
        armed: Default::default(),
    }]);
    let compositor = vv_render::Compositor::new_headless();
    let mut provider = StreamingFrameProvider::default();
    let err = render_video_frame(&project, &tl, &compositor, &mut provider, 0, (2, 2))
        .expect_err("a media missing from the pool must fail, not produce a black frame");
    assert_eq!(err, ExportError::MediaNotFound);
}

/// Where the top track has no clip, the one below shows.
#[test]
fn render_video_frame_prefers_the_topmost_video_track() {
    let project = Project::default();
    let tl = timeline_with(vec![
        Track {
            id: vv_core::TrackId::fresh(),
            kind: TrackKind::Video,
            clips: vec![solid_color_clip(1, 0, 30, red())],
            muted: false,
            solo: false,
            locked: false,
            crossings: Vec::new(),
            mix: Default::default(),
            armed: Default::default(),
        },
        Track {
            id: vv_core::TrackId::fresh(),
            kind: TrackKind::Video,
            clips: vec![solid_color_clip(2, 10, 10, blue())],
            muted: false,
            solo: false,
            locked: false,
            crossings: Vec::new(),
            mix: Default::default(),
            armed: Default::default(),
        },
    ]);
    let compositor = vv_render::Compositor::new_headless();
    let mut provider = StreamingFrameProvider::default();

    let below = render_video_frame(&project, &tl, &compositor, &mut provider, 5, (2, 2)).unwrap();
    assert_i420_near(
        &below,
        &solid_i420(2, 2, RED_I420),
        "below the top track: the bottom one shows",
    );

    let above = render_video_frame(&project, &tl, &compositor, &mut provider, 15, (2, 2)).unwrap();
    assert_i420_near(
        &above,
        &solid_i420(2, 2, BLUE_I420),
        "the top track has a clip here: it wins",
    );
}

#[test]
fn mix_audio_track_is_silence_when_no_audio_track_has_clips() {
    let project = Project::default();
    let tl = timeline_with(vec![
        Track {
            id: vv_core::TrackId::fresh(),
            kind: TrackKind::Video,
            clips: vec![solid_color_clip(1, 0, 25, red())],
            muted: false,
            solo: false,
            locked: false,
            crossings: Vec::new(),
            mix: Default::default(),
            armed: Default::default(),
        },
        Track {
            id: vv_core::TrackId::fresh(),
            kind: TrackKind::Audio,
            clips: vec![],
            muted: false,
            solo: false,
            locked: false,
            crossings: Vec::new(),
            mix: Default::default(),
            armed: Default::default(),
        },
    ]);
    let mixed = mix_audio_track(&project, &tl, 0..25).unwrap();
    assert_eq!(
        mixed.len(),
        (PROJECT_SAMPLE_RATE as usize) * PROJECT_CHANNELS as usize
    );
    assert!(mixed.iter().all(|&s| s == 0.0));
}

/// A real audio file inside the nested timeline of a compound clip
/// must reach the export mix, at the position of the compound
/// clip in the outer timeline — not at the one it would have in its
/// nested timeline.
#[test]
fn mix_audio_track_recurses_into_a_compound_clips_nested_timeline() {
    let dir = TempDir::new("vv-app-export-test");
    let path = dir.join("compound_audio_source.wav");
    vv_media::test_support::ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000:duration=1",
        ],
        &path,
    );

    let mut project = Project::default();
    let real_media = project.media_pool.insert(vv_core::MediaItem {
        path: path.clone(),
        meta: vv_core::MediaMeta {
            duration_frames: 25,
            fps: vv_core::Rational::new(25, 1),
            width: 0,
            height: 0,
            has_video: false,
            has_audio: true,
            sample_rate: 48_000,
            channels: 1,
            audio_streams: 1,
            file: Default::default(),
        },
        content_hash: 1,
        compound: None,
        folder: None,
    });
    let real_clip = Clip::from_source_range(
        ClipId(100),
        ClipSource::Media(real_media),
        0,
        25,
        0,
        vv_core::Rational::one(),
    );
    let nested_id = project.timelines.insert(Timeline {
        name: "Nested".into(),
        fps: vv_core::Rational::new(25, 1),
        resolution: (1, 1),
        tracks: vec![Track {
            id: vv_core::TrackId::fresh(),
            kind: TrackKind::Audio,
            clips: vec![real_clip],
            muted: false,
            solo: false,
            locked: false,
            crossings: Vec::new(),
            mix: Default::default(),
            armed: Default::default(),
        }],
        markers: Vec::new(),
        master: Default::default(),
    });
    let compound_media = project.media_pool.insert(vv_core::MediaItem {
        path: "Compound Clip 1".into(),
        meta: vv_core::MediaMeta {
            duration_frames: 25,
            fps: vv_core::Rational::new(25, 1),
            width: 0,
            height: 0,
            has_video: false,
            has_audio: true,
            sample_rate: 48_000,
            channels: 1,
            audio_streams: 1,
            file: Default::default(),
        },
        content_hash: 2,
        compound: Some(nested_id),
        folder: None,
    });
    // At 25 (1s after the start): silence before, sine wave during.
    let compound_clip = Clip::from_source_range(
        ClipId(1),
        ClipSource::Media(compound_media),
        0,
        25,
        25,
        vv_core::Rational::one(),
    );
    let tl = timeline_with(vec![Track {
        id: vv_core::TrackId::fresh(),
        kind: TrackKind::Audio,
        clips: vec![compound_clip],
        muted: false,
        solo: false,
        locked: false,
        crossings: Vec::new(),
        mix: Default::default(),
        armed: Default::default(),
    }]);

    let mixed = mix_audio_track(&project, &tl, 0..50).unwrap();
    let per_second = PROJECT_SAMPLE_RATE as usize * PROJECT_CHANNELS as usize;
    assert!(
        mixed[..per_second].iter().all(|&s| s == 0.0),
        "silence before the compound clip"
    );
    assert!(
        mixed[per_second..].iter().any(|&s| s.abs() > 0.01),
        "the nested timeline content reaches the mix at the compound clip position"
    );
}

/// Regression for a user report of audio running ahead of the
/// video on export (perceived with mpv, 2-3 frames): a black->white
/// flash (`ClipSource::SolidColor`, no video encode/decode
/// involved in its position) and a beep (a real audio clip) that
/// start at the same timeline frame, at a fractional NTSC fps
/// (30000/1001) on purpose so that `PROJECT_SAMPLE_RATE / fps` is not an
/// integer (at 24fps it is exactly 2000, which would hide a
/// rounding bug) — the real case isolated from the report
/// was already at an integer fps, and here it comes out perfectly in
/// sync anyway: if this test breaks, the bug is in the
/// frame<->sample rounding of `export.rs`/`encode.rs`/`vv_audio::mixer`, not
/// in the original cause of the report (probably on the
/// player side, not in this export).
#[test]
fn export_keeps_video_and_audio_frame_accurate_at_a_fractional_ntsc_fps() {
    let dir = TempDir::new("vv-app-diag-avsync-frac");
    let beep_path = dir.join("beep.wav");
    vv_media::test_support::ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=1000:sample_rate=48000:duration=1",
        ],
        &beep_path,
    );

    let mut project = Project::default();
    let beep_media = project.media_pool.insert(vv_core::MediaItem {
        path: beep_path,
        meta: vv_core::MediaMeta {
            duration_frames: 30,
            fps: vv_core::Rational::new(30000, 1001),
            width: 0,
            height: 0,
            has_video: false,
            has_audio: true,
            sample_rate: 48_000,
            channels: 1,
            audio_streams: 1,
            file: Default::default(),
        },
        content_hash: 1,
        compound: None,
        folder: None,
    });
    const FLASH_FRAME: FrameIdx = 20;
    let beep_clip = Clip::from_source_range(
        ClipId(1),
        ClipSource::Media(beep_media),
        0,
        25,
        FLASH_FRAME,
        vv_core::Rational::one(),
    );
    let tl = Timeline {
        name: "diag".into(),
        fps: vv_core::Rational::new(30000, 1001),
        resolution: (64, 48),
        tracks: vec![
            Track {
                id: vv_core::TrackId::fresh(),
                kind: TrackKind::Video,
                clips: vec![
                    solid_color_clip(10, 0, FLASH_FRAME, black()),
                    solid_color_clip(11, FLASH_FRAME, 15, white()),
                ],
                muted: false,
                solo: false,
                locked: false,
                crossings: Vec::new(),
                mix: Default::default(),
                armed: Default::default(),
            },
            Track {
                id: vv_core::TrackId::fresh(),
                kind: TrackKind::Audio,
                clips: vec![beep_clip],
                muted: false,
                solo: false,
                locked: false,
                crossings: Vec::new(),
                mix: Default::default(),
                armed: Default::default(),
            },
        ],
        markers: Vec::new(),
        master: Default::default(),
    };
    let timeline_id = project.timelines.insert(tl);

    let output_path = dir.join("out.mp4");
    let progress = Mutex::new(ExportProgress::default());
    let cancel = AtomicBool::new(false);
    let total = project.timelines[timeline_id].total_frames();
    let settings = ExportSettings::new(output_path.clone());
    export_timeline(
        &project,
        timeline_id,
        &settings,
        0..total,
        &progress,
        &cancel,
    )
    .expect("export failed");

    let fps = 30000.0_f64 / 1001.0;

    let mut decoder = vv_media::Decoder::open(&output_path).unwrap();
    let mut white_frame_idx = None;
    let mut idx = 0i64;
    while let Some((_, frame)) = decoder.next_frame().unwrap() {
        let avg_y = frame.y.iter().map(|&b| b as u64).sum::<u64>() / frame.y.len() as u64;
        if avg_y > 128 && white_frame_idx.is_none() {
            white_frame_idx = Some(idx);
        }
        idx += 1;
    }
    let white_frame_idx = white_frame_idx.expect("no white frame found in the export");

    let audio = vv_media::decode_audio_track(&output_path, 0)
        .unwrap()
        .expect("audio expected");
    let mut onset_sample = None;
    for (i, &s) in audio.samples.iter().enumerate() {
        if s.abs() > 0.05 {
            onset_sample = Some(i as u64 / audio.channels as u64);
            break;
        }
    }
    let onset_sample = onset_sample.expect("no audio onset found in the export");
    let onset_secs = onset_sample as f64 / audio.sample_rate as f64;
    let onset_frame = (onset_secs * fps).floor() as i64;

    assert_eq!(
        white_frame_idx, FLASH_FRAME,
        "the video flash is not at the expected frame"
    );
    assert_eq!(
        onset_frame,
        FLASH_FRAME,
        "the audio onset ({onset_secs:.6}s) falls in frame {onset_frame} instead of the video flash frame {FLASH_FRAME}: {} frame offset",
        FLASH_FRAME - onset_frame
    );
}

fn black() -> Rgba {
    Rgba {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: 1.0,
    }
}

fn white() -> Rgba {
    Rgba {
        r: 1.0,
        g: 1.0,
        b: 1.0,
        a: 1.0,
    }
}

#[test]
fn preferred_settings_pick_the_faster_encoders_only_when_available() {
    let settings = ExportSettings::preferred(PathBuf::from("out.mp4"));
    let expected = vv_media::VideoCodec::preferred()
        .iter()
        .copied()
        .find(|codec| codec.is_available())
        .unwrap_or(vv_media::VideoCodec::X264);
    assert_eq!(settings.video.codec, expected);
    assert_eq!(settings.video.preset, settings.video.codec.default_preset());
    let fdk = vv_media::AudioCodec::FdkAac.is_available();
    let audio = settings.audio.expect("audio included by default");
    assert_eq!(audio.codec == vv_media::AudioCodec::FdkAac, fdk);
}

/// 2 s of a 440 Hz sine at 200%: 1 s on the timeline, at 440 Hz with pitch
/// correction and at 880 Hz without.
#[test]
fn mix_audio_track_plays_a_faster_clip_with_or_without_its_pitch() {
    if vv_audio::stretch::skip_without_rubberband() {
        return;
    }
    let dir = TempDir::new("vv-app-export-test");
    let path = dir.join("speed_source.wav");
    vv_media::test_support::ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000:duration=2",
        ],
        &path,
    );
    let mut project = Project::default();
    let media = project.media_pool.insert(vv_core::MediaItem {
        path,
        meta: vv_core::MediaMeta {
            duration_frames: 50,
            fps: vv_core::Rational::new(25, 1),
            width: 0,
            height: 0,
            has_video: false,
            has_audio: true,
            sample_rate: 48_000,
            channels: 1,
            audio_streams: 1,
            file: Default::default(),
        },
        content_hash: 1,
        compound: None,
        folder: None,
    });
    let frequency = |pitch_correction: bool| {
        let mut clip = Clip::new(
            ClipId(1),
            ClipSource::Media(media),
            0,
            0,
            25,
            vv_core::Rational::one(),
            vv_core::Rational::new(2, 1),
        );
        clip.pitch_correction = pitch_correction;
        let tl = timeline_with(vec![Track {
            id: vv_core::TrackId::fresh(),
            kind: TrackKind::Audio,
            clips: vec![clip],
            muted: false,
            solo: false,
            locked: false,
            crossings: Vec::new(),
            mix: Default::default(),
            armed: Default::default(),
        }]);
        let mixed = mix_audio_track(&project, &tl, 0..25).unwrap();
        // First channel, the middle half second: away from the stretch's edges.
        let mono: Vec<f32> = mixed
            .iter()
            .step_by(PROJECT_CHANNELS as usize)
            .copied()
            .collect();
        let window = &mono[12_000..36_000];
        let crossings = window
            .windows(2)
            .filter(|w| (w[0] < 0.0) != (w[1] < 0.0))
            .count();
        crossings as f64 / 2.0 / 0.5
    };
    let corrected = frequency(true);
    let varispeed = frequency(false);
    assert!(
        (corrected - 440.0).abs() < 20.0,
        "pitch kept: {corrected} Hz"
    );
    assert!(
        (varispeed - 880.0).abs() < 20.0,
        "pitch follows: {varispeed} Hz"
    );
}

/// A range is resampled like the whole file.
#[test]
fn mix_audio_track_of_a_range_is_the_same_part_of_the_whole_mix() {
    let dir = TempDir::new("vv-app-export-test");
    let path = dir.join("range_source.wav");
    vv_media::test_support::ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "aevalsrc=sin(40*t*t):sample_rate=44100:duration=4",
        ],
        &path,
    );
    let mut project = Project::default();
    let media = project.media_pool.insert(vv_core::MediaItem {
        path,
        meta: vv_core::MediaMeta {
            duration_frames: 100,
            fps: vv_core::Rational::new(25, 1),
            width: 0,
            height: 0,
            has_video: false,
            has_audio: true,
            sample_rate: 44_100,
            channels: 1,
            audio_streams: 1,
            file: Default::default(),
        },
        content_hash: 1,
        compound: None,
        folder: None,
    });
    let clip = |id, source_in, start| {
        Clip::from_source_range(
            ClipId(id),
            ClipSource::Media(media),
            source_in,
            source_in + 40,
            start,
            vv_core::Rational::one(),
        )
    };
    let faster = Clip::new(
        ClipId(2),
        ClipSource::Media(media),
        10,
        20,
        30,
        vv_core::Rational::one(),
        vv_core::Rational::new(3, 2),
    );
    let track = |clips| Track {
        id: vv_core::TrackId::fresh(),
        kind: TrackKind::Audio,
        clips,
        muted: false,
        solo: false,
        locked: false,
        crossings: Vec::new(),
        mix: Default::default(),
        armed: Default::default(),
    };
    let tl = timeline_with(vec![track(vec![clip(1, 30, 5)]), track(vec![faster])]);

    let whole = mix_audio_track(&project, &tl, 0..75).unwrap();
    let part = mix_audio_track(&project, &tl, 30..40).unwrap();
    let per_frame = (PROJECT_SAMPLE_RATE / 25) as usize * PROJECT_CHANNELS as usize;
    assert_eq!(part, whole[30 * per_frame..40 * per_frame]);
    assert!(part.iter().any(|&s| s.abs() > 0.1));
}

const PRECISION_BENCH_SCENES: [&str; 4] = ["plain", "blur", "chain", "compound"];

fn bench_filter(kind: vv_core::FilterKind, radius: f32, amount: f32) -> vv_core::ClipFilter {
    vv_core::ClipFilter {
        radius: Keyframed::constant(radius),
        amount: Keyframed::constant(amount),
        ..vv_core::ClipFilter::new(kind)
    }
}

fn bench_video_track(clips: Vec<Clip>) -> Track {
    Track {
        clips,
        ..Track::new(TrackKind::Video)
    }
}

/// The scenes of plans/FLOAT_INTERMEDIATES.md §4, `frames` long, on `clips`
/// (the second one only for the blur picture-in-picture).
fn precision_bench_project(
    scene: &str,
    clips: &[std::path::PathBuf],
    resolution: (u32, u32),
    frames: FrameIdx,
) -> (Project, TimelineId) {
    use vv_core::FilterKind::{BoxBlur, Exposure, GaussianBlur};
    let mut project = Project::default();
    let media: Vec<_> = clips
        .iter()
        .map(|path| {
            let meta = vv_media::probe::probe_media(path).expect("probe failed");
            project.media_pool.insert(vv_core::MediaItem {
                path: path.clone(),
                meta,
                content_hash: 1,
                compound: None,
                folder: None,
            })
        })
        .collect();
    let fps = project.media_pool[media[0]].meta.fps;
    let clip = |id, source| {
        Clip::from_source_range(ClipId(id), source, 0, frames, 0, vv_core::Rational::one())
    };
    let adjustment = |id, stops| {
        let mut adjustment = clip(id, ClipSource::Adjustment);
        adjustment
            .effects
            .filters
            .push(bench_filter(Exposure, 0.0, stops));
        adjustment
    };
    let timeline = |name: &str, tracks| Timeline {
        name: name.into(),
        fps,
        resolution,
        tracks,
        markers: Vec::new(),
        master: Default::default(),
    };
    let chain = || {
        let mut graded = clip(1, ClipSource::Media(media[0]));
        graded.effects.filters.extend([
            bench_filter(Exposure, 0.0, -3.0),
            bench_filter(GaussianBlur, 20.0, 0.0),
        ]);
        vec![
            bench_video_track(vec![graded]),
            bench_video_track(vec![adjustment(2, 3.0)]),
        ]
    };
    let tracks = match scene {
        "plain" => vec![bench_video_track(vec![clip(
            1,
            ClipSource::Media(media[0]),
        )])],
        "blur" => {
            let mut full = clip(1, ClipSource::Media(media[0]));
            full.effects
                .filters
                .push(bench_filter(GaussianBlur, 250.0, 0.0));
            let mut inset = clip(2, ClipSource::Media(*media.last().unwrap()));
            inset.effects.filters.push(bench_filter(BoxBlur, 40.0, 0.0));
            inset.effects.transform = vv_core::TransformTracks::constant(vv_core::Transform {
                zoom: [0.5, 0.5],
                ..Default::default()
            });
            vec![
                bench_video_track(vec![full]),
                bench_video_track(vec![inset]),
            ]
        }
        "chain" => chain(),
        "compound" => {
            let nested = project.timelines.insert(timeline("Nested", chain()));
            let meta = vv_core::MediaMeta {
                duration_frames: frames,
                fps,
                width: resolution.0,
                height: resolution.1,
                has_video: true,
                has_audio: false,
                sample_rate: 0,
                channels: 0,
                audio_streams: 0,
                file: Default::default(),
            };
            let compound = project.media_pool.insert(vv_core::MediaItem {
                path: "Compound Clip 1".into(),
                meta,
                content_hash: 2,
                compound: Some(nested),
                folder: None,
            });
            vec![
                bench_video_track(vec![clip(3, ClipSource::Media(compound))]),
                bench_video_track(vec![adjustment(4, 0.5)]),
            ]
        }
        other => panic!("unknown scene {other}"),
    };
    let id = project.timelines.insert(timeline("Bench", tracks));
    (project, id)
}

/// Peak of `VmHWM`-like fields of /proc/self/status, in MiB.
fn proc_status_mib(field: &str) -> Option<f64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find(|l| l.starts_with(field))?;
    let kib: f64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some(kib / 1024.0)
}

/// This process's GPU memory and the GPU's memory-controller load, from
/// `nvidia-smi` (absent elsewhere): `(MiB, percent)`.
fn nvidia_sample() -> Option<(Option<f64>, f64)> {
    let pid = std::process::id().to_string();
    let run = |args: &[&str]| {
        let out = std::process::Command::new("nvidia-smi")
            .args(args)
            .output()
            .ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
    };
    let util: f64 = run(&[
        "--query-gpu=utilization.memory",
        "--format=csv,noheader,nounits",
    ])?
    .trim()
    .lines()
    .next()?
    .trim()
    .parse()
    .ok()?;
    let table = run(&[])?;
    let vram = table
        .lines()
        .find(|l| l.split_whitespace().any(|w| w == pid))
        .and_then(|l| {
            l.split_whitespace()
                .find_map(|w| w.strip_suffix("MiB"))?
                .parse()
                .ok()
        });
    Some((vram, util))
}

/// `VV_BENCH_CLIPS` (a PATH-style list), or a synthetic 1080p clip.
fn bench_clips() -> Vec<std::path::PathBuf> {
    let clips: Vec<std::path::PathBuf> = std::env::var("VV_BENCH_CLIPS")
        .map(|v| std::env::split_paths(&v).collect())
        .unwrap_or_default();
    if clips.is_empty() {
        let path = std::env::temp_dir().join("vv-precision-bench-1080p.mkv");
        if !path.exists() {
            // Renamed when complete: tests running at once must not read it half-written.
            let partial = std::env::temp_dir().join(format!(
                "vv-precision-bench-1080p-{}-{:?}.mkv",
                std::process::id(),
                std::thread::current().id(),
            ));
            vv_media::test_support::ffmpeg(
                &[
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc2=size=1920x1080:rate=30:duration=10",
                    "-c:v",
                    "libx264",
                    "-pix_fmt",
                    "yuv420p",
                ],
                &partial,
            );
            std::fs::rename(&partial, &path).unwrap();
        }
        vec![path]
    } else {
        clips
    }
}

/// One scene at one precision and resolution, in this process: decode and
/// compose `VV_BENCH_FRAMES` frames as the export does, then print a
/// `RESULT` line for `bench_processing_precision`.
fn run_precision_bench(scene: &str, precision: vv_core::ProcessingPrecision, height: u32) {
    let frames: FrameIdx = std::env::var("VV_BENCH_FRAMES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(120);
    let clips = bench_clips();
    let resolution = (height * 16 / 9, height);
    let (project, timeline_id) = precision_bench_project(scene, &clips, resolution, frames);
    let timeline = &project.timelines[timeline_id];

    let compositor = vv_render::Compositor::new_headless_with_precision(precision);
    let baseline = nvidia_sample().and_then(|(vram, _)| vram);
    let stop = std::sync::atomic::AtomicBool::new(false);
    let composing = std::sync::atomic::AtomicBool::new(false);
    let (decode, compose, samples) = std::thread::scope(|scope| {
        let sampler = scope.spawn(|| {
            let mut samples = Vec::new();
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                if let Some(sample) = nvidia_sample() {
                    samples.push((sample, composing.load(std::sync::atomic::Ordering::Relaxed)));
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            samples
        });
        let output = vv_render::OutputFrame::exact(resolution.0, resolution.1);
        let mut provider = StreamingFrameProvider::default();
        let (mut decode, mut compose) = (std::time::Duration::ZERO, std::time::Duration::ZERO);
        // The first frames allocate the pools and the decoders.
        const WARMUP: FrameIdx = 5;
        for frame in 0..frames {
            let start = std::time::Instant::now();
            let layers = decode_video_frame(
                &project,
                timeline,
                &mut provider,
                &compositor,
                frame,
                resolution,
            )
            .unwrap();
            let decoded = std::time::Instant::now();
            composing.store(true, std::sync::atomic::Ordering::Relaxed);
            compose_video_frame(&compositor, &layers, output);
            composing.store(false, std::sync::atomic::Ordering::Relaxed);
            if frame >= WARMUP {
                decode += decoded - start;
                compose += decoded.elapsed();
            }
        }
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        (decode, compose, sampler.join().unwrap())
    });
    let timed = (frames - 5).max(1) as f64;
    let peak_vram = samples
        .iter()
        .filter_map(|((v, _), _)| *v)
        .fold(None, |a: Option<f64>, v| Some(a.map_or(v, |a| a.max(v))));
    let utils: Vec<f64> = samples.iter().map(|((_, u), _)| *u).collect();
    let mean_util = (!utils.is_empty()).then(|| utils.iter().sum::<f64>() / utils.len() as f64);
    let fmt = |v: Option<f64>| v.map_or("-".to_owned(), |v| format!("{v:.0}"));
    println!(
        "RESULT {scene} {precision:?} {height}p | decode {:.1} ms | compose {:.1} ms | pools {:.0} MiB | VRAM {} MiB (+{}) | RSS peak {} MiB | mem ctrl {}% | {}",
        decode.as_secs_f64() * 1000.0 / timed,
        compose.as_secs_f64() * 1000.0 / timed,
        compositor.pooled_texture_bytes() as f64 / (1024.0 * 1024.0),
        fmt(peak_vram),
        fmt(peak_vram.zip(baseline).map(|(p, b)| p - b)),
        fmt(proc_status_mib("VmHWM")),
        fmt(mean_util),
        compositor.adapter_name(),
    );
}

/// Processing precision cost, one child process per scene x precision x
/// resolution so the peaks do not mix. Clips: `VV_BENCH_CLIPS` (a PATH-style
/// list; a synthetic 1080p clip without it), frames: `VV_BENCH_FRAMES`.
/// `cargo test --release -p vv-session bench_processing_precision -- --ignored --nocapture`.
#[test]
#[ignore = "manual measurement, not a correctness assertion"]
fn bench_processing_precision() {
    if let Ok(config) = std::env::var("VV_BENCH_CONFIG") {
        let mut parts = config.split(',');
        let (scene, precision, height) = (
            parts.next().unwrap(),
            parts.next().unwrap(),
            parts.next().unwrap().parse().unwrap(),
        );
        let precision = match precision {
            "High" => vv_core::ProcessingPrecision::High,
            _ => vv_core::ProcessingPrecision::Standard,
        };
        run_precision_bench(scene, precision, height);
        return;
    }
    let exe = std::env::current_exe().unwrap();
    for height in [1080, 2160] {
        for scene in PRECISION_BENCH_SCENES {
            for precision in ["Standard", "High"] {
                let out = std::process::Command::new(&exe)
                    .args([
                        "--exact",
                        "export::tests::bench_processing_precision",
                        "--ignored",
                        "--nocapture",
                    ])
                    .env("VV_BENCH_CONFIG", format!("{scene},{precision},{height}"))
                    .output()
                    .unwrap();
                let stdout = String::from_utf8_lossy(&out.stdout);
                // libtest prints it on the line of the test name.
                match stdout.lines().find_map(|l| l.split_once("RESULT ")) {
                    Some((_, result)) => println!("{result}"),
                    None => println!(
                        "{scene} {precision} {height}p failed:\n{}",
                        String::from_utf8_lossy(&out.stderr)
                    ),
                }
            }
        }
    }
}

/// Export of the first `VV_BENCH_CLIPS` clip (`VV_BENCH_FRAMES` frames) for
/// each available decoder and encoder: per stage, its fps and the share of
/// it spent copying frames between system and GPU memory (issue #124).
/// Encoders with wrong colors are measured too (ANV's experimental encode
/// on Gen9): only their speed matters here.
/// `cargo test --release -p vv-session bench_export_copies -- --ignored --nocapture`.
#[test]
#[ignore = "manual measurement, not a correctness assertion"]
fn bench_export_copies() {
    let frames: FrameIdx = std::env::var("VV_BENCH_FRAMES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(300);
    let clips = &bench_clips()[..1];
    let meta = vv_media::probe::probe_media(&clips[0]).expect("probe failed");
    let resolution = (meta.width, meta.height);
    let frames = frames.min(meta.duration_frames);
    let (project, timeline_id) = precision_bench_project("plain", clips, resolution, frames);
    let dir = TempDir::new("vv-bench-export-copies");

    let decoders = [
        None,
        Some(vv_media::HwDevice::Cuda),
        Some(vv_media::HwDevice::Vulkan(None)),
        Some(vv_media::HwDevice::VideoToolbox),
    ];
    let decoders = decoders
        .into_iter()
        .filter(|d| d.as_ref().is_none_or(vv_media::hw::available));
    let runs = decoders.flat_map(|decoder| {
        let zero_copy: &[bool] = match decoder {
            Some(vv_media::HwDevice::Vulkan(_)) => &[false, true],
            _ => &[false],
        };
        zero_copy.iter().map(move |&z| (decoder.clone(), z))
    });
    for (decoder, zero_copy) in runs {
        for &codec in vv_media::VideoCodec::choices() {
            let mut settings = ExportSettings::new(dir.join("out.mp4"));
            settings.audio = None;
            settings.video = vv_media::VideoSettings::for_codec(codec);
            settings.hw_decode = decoder.clone().into_iter().collect();
            settings.zero_copy = zero_copy;
            let progress = Mutex::new(ExportProgress::default());
            let exported = export_timeline(
                &project,
                timeline_id,
                &settings,
                0..frames,
                &progress,
                &AtomicBool::new(false),
            );
            if let Err(e) = exported {
                println!("SKIP decode {decoder:?} encode {codec:?}: {e}");
                continue;
            }
            let p = progress.into_inner().unwrap();
            let fmt = |v: Option<f64>| v.map_or("-".to_owned(), |v| format!("{v:.0}"));
            let stage = |stats: &StageStats| {
                let copy_ms = stats.copy.as_secs_f64() * 1000.0 / stats.frames.max(1) as f64;
                format!(
                    "{} fps, copy {}% ({copy_ms:.2} ms/frame)",
                    fmt(stats.fps()),
                    fmt(stats.copy_share().map(|s| s * 100.0)),
                )
            };
            println!(
                "RESULT {}x{} on {} | decode {:?} encode {codec:?} | out {} fps | decode {} | compose {} | encode {}",
                resolution.0,
                resolution.1,
                p.compositor.as_deref().unwrap_or("-"),
                p.decoders,
                fmt(p.fps()),
                stage(&p.decode),
                stage(&p.compose),
                stage(&p.encode),
            );
        }
    }
}

/// Vulkan frames composed straight from the GPU match the same frames
/// downloaded and uploaded. Skipped where the device allows no zero-copy
/// (no Vulkan video decode; on Intel it needs `ANV_DEBUG=video-decode`).
#[test]
fn zero_copy_decode_composes_the_same_pixels_as_the_download() {
    let (project, timeline_id) =
        precision_bench_project("plain", &bench_clips()[..1], (1920, 1080), 12);
    let timeline = &project.timelines[timeline_id];
    let vulkan = [vv_media::HwDevice::Vulkan(None)];
    let Some((compositor, importer, hw)) =
        zero_copy_setup(&vulkan, vv_core::ProcessingPrecision::Standard)
    else {
        eprintln!("no zero-copy decode here: skipped");
        return;
    };
    let output = vv_render::OutputFrame::exact(1920, 1080);
    let render = |provider: &mut StreamingFrameProvider| -> Vec<Vec<u8>> {
        (0..12)
            .map(|frame| {
                let layers = decode_video_frame(
                    &project,
                    timeline,
                    provider,
                    &compositor,
                    frame,
                    (1920, 1080),
                )
                .unwrap();
                compose_video_frame(&compositor, &layers, output)
            })
            .collect()
    };
    let mut downloaded = StreamingFrameProvider {
        hw: hw.clone(),
        ..Default::default()
    };
    let mut zero_copy = StreamingFrameProvider {
        hw,
        importer: Some(importer),
        ..Default::default()
    };
    let expected = render(&mut downloaded);
    assert!(downloaded.take_transfer_time() > std::time::Duration::ZERO);
    let got = render(&mut zero_copy);
    assert_eq!(zero_copy.take_transfer_time(), std::time::Duration::ZERO);
    for (i, (got, expected)) in got.iter().zip(&expected).enumerate() {
        assert!(got == expected, "frame {i} differs");
    }
}

/// A shared decoder of another device already in the list is dropped: its
/// frames are not this importer's to copy.
#[test]
fn zero_copy_setup_drops_another_devices_shared_decoder() {
    let Some(other) = open_zero_copy(None) else {
        eprintln!("no zero-copy decode here: skipped");
        return;
    };
    let foreign = other.decoder.clone();
    let hw = [foreign.clone(), vv_media::HwDevice::Vulkan(None)];
    let (_, _, hw) = zero_copy_setup(&hw, vv_core::ProcessingPrecision::Standard).unwrap();
    assert_eq!(hw.len(), 1);
    assert!(matches!(hw[0], vv_media::HwDevice::VulkanShared(_)));
    assert_ne!(hw[0], foreign);
}

/// eframe uses wgpu's queue without its lock, so decoding must never need it.
/// Skipped where the GPU has no other queue for compute or for video decode.
#[test]
fn preview_decode_stays_off_the_ui_queue() {
    let separate = vv_render::video_interop::open(None).is_some_and(|v| {
        ![v.handles.compute_family, v.handles.decode_family].contains(&v.handles.graphics_family)
    });
    if !separate {
        eprintln!("no zero-copy decode off the UI's queue here: skipped");
        return;
    }
    let Some(shared) = open_zero_copy(None) else {
        eprintln!("zero-copy decode unavailable here: skipped");
        return;
    };
    let clip = bench_clips().remove(0);
    let device = shared.decoder.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    // wgpu's queue is always the first of family 0.
    shared.importer.queue_locks.lock(0, 0);
    let decoding = std::thread::spawn(move || {
        let mut decoder =
            vv_media::Decoder::open_with(&clip, &[device], vv_media::HwPriority::Normal).unwrap();
        decoder.set_keep_on_gpu(true);
        let on_gpu = (0..10).all(|_| {
            matches!(
                decoder.next_any_frame(),
                Ok(Some((_, vv_media::DecodedFrame::Gpu(_))))
            )
        });
        let _ = tx.send(on_gpu);
    });
    let decoded = rx.recv_timeout(std::time::Duration::from_secs(10));
    shared.importer.queue_locks.unlock(0, 0);
    // Before the join, which would hang on a stalled decoder.
    assert_eq!(decoded, Ok(true));
    decoding.join().unwrap();
}

/// The whole export, its threads included, writes the same video with
/// zero-copy decode as without. Skipped as the test above.
#[test]
fn zero_copy_export_writes_the_same_video() {
    let vulkan = vec![vv_media::HwDevice::Vulkan(None)];
    if zero_copy_setup(&vulkan, vv_core::ProcessingPrecision::Standard).is_none() {
        eprintln!("no zero-copy decode here: skipped");
        return;
    }
    let (project, timeline_id) =
        precision_bench_project("plain", &bench_clips()[..1], (1920, 1080), 60);
    let dir = TempDir::new("vv-zero-copy-export");
    let export = |zero_copy: bool| {
        let mut settings = ExportSettings::new(dir.join(format!("zero-copy-{zero_copy}.mp4")));
        settings.audio = None;
        settings.hw_decode = vulkan.clone();
        settings.zero_copy = zero_copy;
        let progress = Mutex::new(ExportProgress::default());
        export_timeline(
            &project,
            timeline_id,
            &settings,
            0..60,
            &progress,
            &AtomicBool::new(false),
        )
        .unwrap();
        let used = progress.into_inner().unwrap().decoders;
        assert_eq!(
            matches!(used.as_slice(), [Some(vv_media::HwDevice::VulkanShared(_))]),
            zero_copy
        );
        let mut decoder = vv_media::Decoder::open(&settings.output_path).unwrap();
        std::iter::from_fn(|| decoder.next_frame().unwrap())
            .map(|(_, frame)| frame.y.clone())
            .collect::<Vec<_>>()
    };
    let expected = export(false);
    let got = export(true);
    assert!(expected.len() >= 59);
    assert_eq!(got.len(), expected.len());
    assert!(got == expected, "the videos differ");
}

/// With the Vulkan encoder on the decoder's device, the composed frame
/// reaches it without a readback or an upload, and the video is the same.
/// Skipped where the device cannot do both.
#[test]
fn zero_copy_export_to_the_vulkan_encoder_writes_the_same_video() {
    let vulkan = vec![vv_media::HwDevice::Vulkan(None)];
    let shares_encoder = zero_copy_setup(&vulkan, vv_core::ProcessingPrecision::Standard)
        .is_some_and(|(_, _, hw)| {
            hw.iter().any(|device| match device {
                vv_media::HwDevice::VulkanShared(shared) => shared.encodes_h264(),
                _ => false,
            })
        });
    if !shares_encoder || !vv_media::VideoCodec::Vulkan.is_available() {
        eprintln!("no Vulkan decode and encode on one device here: skipped");
        return;
    }
    let (project, timeline_id) =
        precision_bench_project("plain", &bench_clips()[..1], (1920, 1080), 60);
    let dir = TempDir::new("vv-zero-copy-encode");
    let export = |zero_copy: bool| {
        let mut settings = ExportSettings::new(dir.join(format!("zero-copy-{zero_copy}.mp4")));
        settings.audio = None;
        settings.video = vv_media::VideoSettings::for_codec(vv_media::VideoCodec::Vulkan);
        settings.hw_decode = vulkan.clone();
        settings.zero_copy = zero_copy;
        let progress = Mutex::new(ExportProgress::default());
        export_timeline(
            &project,
            timeline_id,
            &settings,
            0..60,
            &progress,
            &AtomicBool::new(false),
        )
        .unwrap();
        let progress = progress.into_inner().unwrap();
        // The encoder uploads only the frames that were read back.
        assert_eq!(progress.encode.copy.is_zero(), zero_copy);
        let mut decoder = vv_media::Decoder::open(&settings.output_path).unwrap();
        std::iter::from_fn(|| decoder.next_frame().unwrap())
            .map(|(_, frame)| {
                let chroma = match &frame.chroma {
                    vv_media::Chroma::Planar { u, v } => [u.clone(), v.clone()],
                    vv_media::Chroma::Interleaved(uv) => [uv.clone(), Vec::new()],
                };
                (frame.y.clone(), chroma)
            })
            .collect::<Vec<_>>()
    };
    let expected = export(false);
    let got = export(true);
    assert!(expected.len() >= 59);
    assert_eq!(got.len(), expected.len());
    assert!(got == expected, "the videos differ");
}

fn timeline_with_plugin(enabled: bool, audio_clip: bool) -> Timeline {
    let mut audio = Track::new(TrackKind::Audio);
    if audio_clip {
        audio.clips.push(solid_color_clip(1, 0, 10, Rgba::BLACK));
    }
    let mut timeline = timeline_with(vec![audio]);
    let mut effect = vv_core::AudioEffect::new(vv_core::AudioEffectKind::Vst3(
        vv_plugin::testing::fixture_effect_of("0123456789ABCDEF0123456789ABCDEF", &[]),
    ));
    effect.enabled = enabled;
    timeline.master.effects.push(effect);
    timeline
}

fn project_with(timeline: Timeline) -> (Project, TimelineId) {
    let mut project = Project::default();
    let id = project.timelines.insert(timeline);
    (project, id)
}

#[test]
fn a_scan_blocks_only_an_audio_export_that_plays_an_enabled_plugin() {
    let blocks = |timeline, audio| {
        let (project, id) = project_with(timeline);
        scan_blocks_export(true, &project, id, audio)
    };
    let (playing, id) = project_with(timeline_with_plugin(true, true));
    assert!(scan_blocks_export(true, &playing, id, true));
    assert!(!scan_blocks_export(false, &playing, id, true));
    assert!(!blocks(timeline_with_plugin(true, true), false));
    assert!(!blocks(timeline_with_plugin(false, true), true));
    assert!(!blocks(timeline_with_plugin(true, false), true));
    assert!(!blocks(timeline_with(vec![]), true));
}

#[test]
fn a_scan_blocks_an_export_whose_compound_holds_an_enabled_plugin() {
    let (mut project, inner) = project_with(timeline_with_plugin(true, true));
    let item = project.timeline_item(inner, &project.timelines[inner].clone(), None);
    let media = project.media_pool.insert(item);
    let mut audio = Track::new(TrackKind::Audio);
    audio.clips.push(Clip::from_source_range(
        ClipId(2),
        ClipSource::Media(media),
        0,
        10,
        0,
        vv_core::Rational::one(),
    ));
    let outer = project.timelines.insert(timeline_with(vec![audio]));

    assert!(scan_blocks_export(true, &project, outer, true));
    assert!(!scan_blocks_export(false, &project, outer, true));
}

/// A second of audio per 25 frames of video, longer than the queues between
/// the export threads.
fn long_audio_project(dir: &TempDir, missing: bool) -> (Project, TimelineId) {
    const FRAMES: FrameIdx = 25 * 40;
    let path = dir.join("tone.wav");
    if !missing {
        let source = "sine=frequency=440:sample_rate=48000:duration=40";
        vv_media::test_support::ffmpeg(&["-f", "lavfi", "-i", source], &path);
    }
    let mut project = Project::default();
    let media = project.media_pool.insert(vv_core::MediaItem {
        path,
        meta: vv_core::MediaMeta {
            duration_frames: FRAMES,
            fps: vv_core::Rational::new(25, 1),
            width: 0,
            height: 0,
            has_video: false,
            has_audio: true,
            sample_rate: 48_000,
            channels: 1,
            audio_streams: 1,
            file: Default::default(),
        },
        content_hash: 1,
        compound: None,
        folder: None,
    });
    let tone = Clip::from_source_range(
        ClipId(1),
        ClipSource::Media(media),
        0,
        FRAMES,
        0,
        vv_core::Rational::one(),
    );
    let timeline = Timeline {
        fps: vv_core::Rational::new(25, 1),
        ..timeline_with(vec![
            bench_video_track(vec![solid_color_clip(2, 0, FRAMES, red())]),
            Track {
                clips: vec![tone],
                ..Track::new(TrackKind::Audio)
            },
        ])
    };
    let id = project.timelines.insert(timeline);
    (project, id)
}

#[test]
fn export_of_a_range_has_all_its_audio() {
    let dir = TempDir::new("vv-export-range-audio");
    let (project, id) = long_audio_project(&dir, false);
    let settings = ExportSettings::new(dir.join("out.mp4"));
    let progress = Mutex::new(ExportProgress::default());
    let cancel = AtomicBool::new(false);
    export_timeline(&project, id, &settings, 100..975, &progress, &cancel).unwrap();

    let audio = vv_media::decode_audio_track(&settings.output_path, 0)
        .unwrap()
        .expect("audio expected");
    let channels = audio.channels as usize;
    let expected = 35 * audio.sample_rate as usize;
    let got = audio.samples.len() / channels;
    assert!(
        (expected..expected + 4096).contains(&got),
        "{got} samples instead of {expected}"
    );
    let loud = |second: usize| {
        let start = second * audio.sample_rate as usize * channels;
        audio.samples[start..start + 9600]
            .iter()
            .any(|s| s.abs() > 0.05)
    };
    assert!((0..35).all(loud));
}

#[test]
fn export_fails_when_the_audio_cannot_be_mixed() {
    let dir = TempDir::new("vv-export-missing-audio");
    let (project, id) = long_audio_project(&dir, true);
    let settings = ExportSettings::new(dir.join("out.mp4"));
    let progress = Mutex::new(ExportProgress::default());
    let cancel = AtomicBool::new(false);
    let exported = export_timeline(&project, id, &settings, 0..1000, &progress, &cancel);
    assert!(
        matches!(exported, Err(ExportError::Failed(_))),
        "{exported:?}"
    );
    assert!(progress.lock().unwrap().current_frame < 1000);
}

#[test]
fn a_cancelled_export_stops_its_audio_threads() {
    let dir = TempDir::new("vv-export-cancel-audio");
    let (project, id) = long_audio_project(&dir, false);
    let settings = ExportSettings::new(dir.join("out.mp4"));
    let progress = Mutex::new(ExportProgress::default());
    // Cancelled from the start: the audio threads run anyway, with more audio
    // than their queues hold.
    let cancel = AtomicBool::new(true);
    let exported = export_timeline(&project, id, &settings, 0..1000, &progress, &cancel);
    assert!(
        matches!(exported, Err(ExportError::Cancelled)),
        "{exported:?}"
    );
}

fn encoder_with_audio(dir: &TempDir) -> vv_media::Encoder {
    let audio = vv_media::AudioSettings::default();
    vv_media::Encoder::new(
        &dir.join("out.mp4"),
        16,
        16,
        vv_core::Rational::new(25, 1),
        &vv_media::VideoSettings::default(),
        Some((PROJECT_SAMPLE_RATE, PROJECT_CHANNELS, &audio)),
    )
    .unwrap()
}

#[test]
fn cancelling_stops_the_wait_for_the_last_audio() {
    let dir = TempDir::new("vv-export-cancel-tail");
    let mut encoder = encoder_with_audio(&dir);
    let cancel = AtomicBool::new(false);
    // Open and silent, like an audio encoder still at work.
    let (_batches_tx, batches_rx) = std::sync::mpsc::sync_channel(1);
    let mut audio = AudioInterleaver::new(batches_rx, &cancel);
    let written = std::thread::scope(|scope| {
        let tail = scope.spawn(|| audio.write_until(&mut encoder, f64::INFINITY));
        cancel.store(true, Ordering::Relaxed);
        tail.join().unwrap()
    });
    assert!(
        matches!(written, Err(ExportError::Cancelled)),
        "{written:?}"
    );
}

#[test]
fn audio_that_stops_before_its_last_batch_is_an_error() {
    let dir = TempDir::new("vv-export-lost-audio");
    let write_all = |last: bool| {
        let mut encoder = encoder_with_audio(&dir);
        let mut audio_encoder = encoder.take_audio().unwrap();
        let packets = audio_encoder.encode(&[0.0; 48_000]).unwrap();
        let (batches_tx, batches_rx) = std::sync::mpsc::sync_channel(1);
        assert!(batches_tx.send(Ok(AudioBatch { packets, last })).is_ok());
        drop(batches_tx);
        let cancel = AtomicBool::new(false);
        AudioInterleaver::new(batches_rx, &cancel).write_until(&mut encoder, f64::INFINITY)
    };
    assert!(write_all(true).is_ok());
    let lost = write_all(false);
    assert!(matches!(lost, Err(ExportError::Failed(_))), "{lost:?}");
}

#[test]
fn a_panic_of_the_audio_mix_is_an_error() {
    let dir = TempDir::new("vv-export-mix-panic");
    let mut encoder = encoder_with_audio(&dir);
    let audio_encoder = encoder.take_audio().unwrap();
    let (batches_tx, batches_rx) = std::sync::mpsc::sync_channel(1);
    let cancel = AtomicBool::new(false);
    let written = std::thread::scope(|scope| {
        let (mix_tx, mix_rx) = std::sync::mpsc::sync_channel(1);
        let mix = scope.spawn(move || {
            let _mix_tx = mix_tx;
            panic!("mix panic of the test")
        });
        scope.spawn(move || encode_audio(audio_encoder, mix_rx, || join_mix(mix), &batches_tx));
        AudioInterleaver::new(batches_rx, &cancel).write_until(&mut encoder, f64::INFINITY)
    });
    assert!(
        matches!(&written, Err(ExportError::Failed(e)) if e.contains("mix thread panicked")),
        "{written:?}"
    );
}

#[test]
fn a_panic_of_the_audio_mix_after_the_encoding_stopped_is_contained() {
    let dir = TempDir::new("vv-export-late-mix-panic");
    let mut encoder = encoder_with_audio(&dir);
    let audio_encoder = encoder.take_audio().unwrap();
    let (batches_tx, batches_rx) = std::sync::mpsc::sync_channel(1);
    drop(batches_rx);
    std::thread::scope(|scope| {
        let (mix_tx, mix_rx) = std::sync::mpsc::sync_channel(1);
        let mix = scope.spawn(move || {
            while mix_tx.send(vec![0.0; 2048]).is_ok() {}
            panic!("mix panic of the test")
        });
        scope.spawn(move || encode_audio(audio_encoder, mix_rx, || join_mix(mix), &batches_tx));
    });
}
