use super::*;

/// YUV420 frame owned by the test (the planes of `YuvFrame` are
/// borrowed references): chroma dimensions computed as
/// `vv_media::FrameYuv420` would compute them, rounded up.
struct OwnedYuvFrame {
    width: u32,
    height: u32,
    y: Vec<u8>,
    u: Vec<u8>,
    v: Vec<u8>,
    chroma_width: u32,
    chroma_height: u32,
    matrix: ColorMatrix,
    full_range: bool,
}

impl OwnedYuvFrame {
    fn as_yuv_frame(&self) -> YuvFrame<'_> {
        YuvFrame {
            y: &self.y,
            width: self.width,
            height: self.height,
            chroma: YuvChroma::Planar {
                u: &self.u,
                v: &self.v,
            },
            chroma_width: self.chroma_width,
            chroma_height: self.chroma_height,
            matrix: self.matrix,
            full_range: self.full_range,
            ten_bit: false,
            alpha: OPAQUE,
        }
    }
}

/// Uniform frame: same Y/U/V on every pixel.
fn solid_frame(
    w: u32,
    h: u32,
    y: u8,
    u: u8,
    v: u8,
    matrix: ColorMatrix,
    full_range: bool,
) -> OwnedYuvFrame {
    let cw = w.div_ceil(2);
    let ch = h.div_ceil(2);
    OwnedYuvFrame {
        width: w,
        height: h,
        y: vec![y; (w * h) as usize],
        u: vec![u; (cw * ch) as usize],
        v: vec![v; (cw * ch) as usize],
        chroma_width: cw,
        chroma_height: ch,
        matrix,
        full_range,
    }
}

/// 4x4 frame with four quadrants at different Y, neutral chroma
/// (U=V=128) and full range: with neutral chroma R=G=B=Y exactly
/// (see `yuv_to_rgb_reference`), useful to check *where* the
/// crop picks from by looking at the red channel alone, without the
/// color conversion adding another variable to the test.
fn quadrant_frame() -> OwnedYuvFrame {
    let w: u32 = 4;
    let h: u32 = 4;
    let mut y_plane = vec![0u8; (w * h) as usize];
    for y in 0..h {
        for x in 0..w {
            let level = match (x < w / 2, y < h / 2) {
                (true, true) => 40u8,    // top-left
                (false, true) => 100u8,  // top-right
                (true, false) => 160u8,  // bottom-left
                (false, false) => 220u8, // bottom-right
            };
            y_plane[(y * w + x) as usize] = level;
        }
    }
    let cw = w.div_ceil(2);
    let ch = h.div_ceil(2);
    OwnedYuvFrame {
        width: w,
        height: h,
        y: y_plane,
        u: vec![128; (cw * ch) as usize],
        v: vec![128; (cw * ch) as usize],
        chroma_width: cw,
        chroma_height: ch,
        matrix: ColorMatrix::Bt601,
        full_range: true,
    }
}

/// Even for a "neutral" chroma (128), 128/255 is not exactly
/// 0.5: a residue of a few levels in the 8 bits is expected
/// quantization of the YUV→RGB matrix (the same residue appears
/// in the f64 reference implementation, not just in the
/// f32 shader), not an error — hence a small tolerance instead
/// of an exact equality.
fn assert_close_rgba(got: [u8; 4], expected: [u8; 4]) {
    for i in 0..4 {
        assert!(
            (got[i] as i16 - expected[i] as i16).abs() <= 2,
            "got={got:?} expected={expected:?}"
        );
    }
}

/// Reference implementation (CPU, f64) of the same formula
/// used in the shader (`transform.wgsl`, `yuv_to_rgb`): it serves to
/// check that the computation on the GPU (f32) is effectively
/// that formula, not a silently different approximation
/// (plans/REFACTOR_PIPELINE.md §5, frame accuracy is non-negotiable).
fn yuv_to_rgb_reference(y: u8, u: u8, v: u8, matrix: ColorMatrix, full_range: bool) -> [u8; 3] {
    let (y_n, u_n, v_n) = if full_range {
        (
            y as f64 / 255.0,
            u as f64 / 255.0 - 0.5,
            v as f64 / 255.0 - 0.5,
        )
    } else {
        (
            (y as f64 - 16.0) / 219.0,
            (u as f64 - 128.0) / 224.0,
            (v as f64 - 128.0) / 224.0,
        )
    };
    let (kr, kb) = match matrix {
        ColorMatrix::Bt601 => (0.299, 0.114),
        ColorMatrix::Bt709 => (0.2126, 0.0722),
        ColorMatrix::Bt2020 => (0.2627, 0.0593),
    };
    let kg = 1.0 - kr - kb;
    let r = y_n + 2.0 * (1.0 - kr) * v_n;
    let b = y_n + 2.0 * (1.0 - kb) * u_n;
    let g = y_n - (2.0 * kr * (1.0 - kr) / kg) * v_n - (2.0 * kb * (1.0 - kb) / kg) * u_n;
    [r, g, b].map(|c| (c.clamp(0.0, 1.0) * 255.0).round() as u8)
}

#[test]
fn identity_transform_passes_through_solid_color() {
    let compositor = Compositor::new_headless();
    let input = solid_frame(8, 8, 128, 128, 128, ColorMatrix::Bt601, true);
    let out = compositor.render_frame(
        &input.as_yuv_frame(),
        &Transform::default(),
        OutputFrame::exact(8, 8),
    );

    assert_eq!(out.len(), 8 * 8 * 4);
    // Neutral chroma (128) and full range: Y=128 maps to R=G=B=128 within
    // a quantization residue (see assert_close_rgba).
    for px in out.as_chunks::<4>().0 {
        assert_close_rgba(*px, [128, 128, 128, 255]);
    }
}

/// Checks the conversion formula itself (not just that "a
/// color gets through"): for every matrix/range, the GPU output must
/// match the same formula computed on the CPU, within a
/// small f32-vs-f64 rounding difference.
#[test]
fn yuv_to_rgb_matches_the_reference_formula_across_matrices_and_ranges() {
    let compositor = Compositor::new_headless();
    let cases = [
        (ColorMatrix::Bt601, false),
        (ColorMatrix::Bt601, true),
        (ColorMatrix::Bt709, false),
        (ColorMatrix::Bt709, true),
        (ColorMatrix::Bt2020, false),
        (ColorMatrix::Bt2020, true),
    ];
    // Non-degenerate Y/U/V (not all at half scale): really exercises
    // the matrix instead of reducing to a neutral grey.
    let (y, u, v) = (100u8, 90u8, 180u8);

    for (matrix, full_range) in cases {
        let input = solid_frame(2, 2, y, u, v, matrix, full_range);
        let out = compositor.render_frame(
            &input.as_yuv_frame(),
            &Transform::default(),
            OutputFrame::exact(2, 2),
        );
        let expected = yuv_to_rgb_reference(y, u, v, matrix, full_range);
        let got = &out[0..3];
        for i in 0..3 {
            assert!(
                (got[i] as i16 - expected[i] as i16).abs() <= 2,
                "matrix={matrix:?} full_range={full_range}: got={got:?} expected={expected:?}"
            );
        }
    }
}

/// The crop just cuts: what is left keeps falling where it was
/// in the frame, it is not recentered nor enlarged to fill it (where it was
/// cut the layer below shows, here the black of the clear).
#[test]
fn crop_cuts_without_moving_what_is_left() {
    let compositor = Compositor::new_headless();
    let input = quadrant_frame();

    let transform = Transform {
        crop: [0.0, 0.0, 2.0, 2.0], // away with the right half and the bottom half (2 px of 4)
        zoom: [1.0, 1.0],
        position: [0.0, 0.0],
        ..Transform::default()
    };
    let out = compositor.render_frame(
        &input.as_yuv_frame(),
        &transform,
        OutputFrame::exact(16, 16),
    );
    let pixel = |x: usize, y: usize| {
        let i = (y * 16 + x) * 4;
        [out[i], out[i + 1], out[i + 2], out[i + 3]]
    };

    // Neutral chroma: R matches the quadrant's Y exactly (40).
    assert_close_rgba(pixel(4, 4), [40, 40, 40, 255]);
    assert_eq!(pixel(12, 4), [0, 0, 0, 255], "top-right: cut");
    assert_eq!(pixel(4, 12), [0, 0, 0, 255], "bottom-left: cut");
    assert_eq!(pixel(12, 12), [0, 0, 0, 255], "bottom-right: cut");
}

#[test]
fn crop_to_bottom_right_quadrant_leaves_it_in_the_bottom_right() {
    let compositor = Compositor::new_headless();
    let input = quadrant_frame();

    let transform = Transform {
        crop: [2.0, 2.0, 0.0, 0.0],
        zoom: [1.0, 1.0],
        position: [0.0, 0.0],
        ..Transform::default()
    };
    let out = compositor.render_frame(
        &input.as_yuv_frame(),
        &transform,
        OutputFrame::exact(16, 16),
    );
    let pixel = |x: usize, y: usize| {
        let i = (y * 16 + x) * 4;
        [out[i], out[i + 1], out[i + 2], out[i + 3]]
    };

    assert_close_rgba(pixel(12, 12), [220, 220, 220, 255]);
    assert_eq!(pixel(4, 4), [0, 0, 0, 255], "top-left: cut");
}

#[test]
fn taller_source_in_wider_output_gets_black_side_bars() {
    let compositor = Compositor::new_headless();
    let input = solid_frame(8, 16, 235, 128, 128, ColorMatrix::Bt709, false);
    let out = compositor.render_frame(
        &input.as_yuv_frame(),
        &Transform::default(),
        OutputFrame::exact(32, 16),
    );

    let pixel = |x: usize, y: usize| {
        let i = (y * 32 + x) * 4;
        [out[i], out[i + 1], out[i + 2], out[i + 3]]
    };
    // 8:16 into 32:16 -> content 8 px wide, centered: columns 12..20.
    assert_eq!(pixel(0, 8), [0, 0, 0, 255]);
    assert_eq!(pixel(31, 8), [0, 0, 0, 255]);
    assert_close_rgba(pixel(16, 8), [255, 255, 255, 255]);
}

#[test]
fn matching_aspect_ratio_leaves_no_bars() {
    let compositor = Compositor::new_headless();
    let input = solid_frame(8, 16, 235, 128, 128, ColorMatrix::Bt709, false);
    let out = compositor.render_frame(
        &input.as_yuv_frame(),
        &Transform::default(),
        OutputFrame::exact(16, 32),
    );

    for corner in [0usize, 15, 16 * 31, 16 * 32 - 1] {
        let i = corner * 4;
        assert_close_rgba(
            [out[i], out[i + 1], out[i + 2], out[i + 3]],
            [255, 255, 255, 255],
        );
    }
}

/// The zoom enlarges the clip *relative to the output frame*: a 9:16
/// zoomed enough comes to cover a whole 16:9 frame, bars
/// included (case reported by the user).
#[test]
fn zoom_enlarges_the_clip_until_it_covers_the_whole_output_frame() {
    let compositor = Compositor::new_headless();
    let input = solid_frame(8, 16, 235, 128, 128, ColorMatrix::Bt709, false);

    let bars = compositor.render_frame(
        &input.as_yuv_frame(),
        &Transform::default(),
        OutputFrame::exact(32, 16),
    );
    assert_eq!(&bars[0..4], &[0, 0, 0, 255], "at zoom 1 the bars remain");

    let transform = Transform {
        crop: [0.0; 4],
        zoom: [5.0, 5.0], // > 32/16 : 8/16, i.e. the factor covering the width
        position: [0.0, 0.0],
        ..Transform::default()
    };
    let zoomed = compositor.render_frame(
        &input.as_yuv_frame(),
        &transform,
        OutputFrame::exact(32, 16),
    );
    for px in zoomed.as_chunks::<4>().0 {
        assert_close_rgba(*px, [255, 255, 255, 255]);
    }
}

/// The position moves the clip *inside* the frame, not the content
/// inside the clip.
#[test]
fn position_moves_the_clip_inside_the_output_frame() {
    let compositor = Compositor::new_headless();
    let input = solid_frame(4, 4, 235, 128, 128, ColorMatrix::Bt709, false);

    let transform = Transform {
        crop: [0.0; 4],
        zoom: [1.0, 1.0],
        position: [8.0, 0.0], // half a frame to the right (output 16x16)
        ..Transform::default()
    };
    let out = compositor.render_frame(
        &input.as_yuv_frame(),
        &transform,
        OutputFrame::exact(16, 16),
    );
    let pixel = |x: usize, y: usize| {
        let i = (y * 16 + x) * 4;
        [out[i], out[i + 1], out[i + 2], out[i + 3]]
    };

    assert_eq!(pixel(2, 8), [0, 0, 0, 255], "left half: clip moved out");
    assert_close_rgba(pixel(14, 8), [255, 255, 255, 255]);
}

/// 90° rotation: the top-left quadrant ends up at the top
/// right (clockwise rotation), and on a square output it is not deformed.
#[test]
fn rotation_turns_the_clip_clockwise_around_its_center() {
    let compositor = Compositor::new_headless();
    let input = quadrant_frame();
    let transform = Transform {
        rotation: 90.0,
        ..Transform::default()
    };
    let out = compositor.render_frame(
        &input.as_yuv_frame(),
        &transform,
        OutputFrame::exact(16, 16),
    );
    let pixel = |x: usize, y: usize| {
        let i = (y * 16 + x) * 4;
        [out[i], out[i + 1], out[i + 2], out[i + 3]]
    };

    assert_close_rgba(pixel(12, 4), [40, 40, 40, 255]);
    assert_close_rgba(pixel(4, 4), [160, 160, 160, 255]);
}

/// The anchor point moves the zoom pivot: zooming around
/// the top-left corner of the clip, that corner stays put.
#[test]
fn zoom_scales_around_the_anchor_point() {
    let compositor = Compositor::new_headless();
    let input = quadrant_frame();
    let transform = Transform {
        zoom: [2.0, 2.0],
        anchor: [-8.0, 8.0], // top-left corner of the clip (output 16x16)
        ..Transform::default()
    };
    let out = compositor.render_frame(
        &input.as_yuv_frame(),
        &transform,
        OutputFrame::exact(16, 16),
    );
    let pixel = |x: usize, y: usize| {
        let i = (y * 16 + x) * 4;
        [out[i], out[i + 1], out[i + 2], out[i + 3]]
    };

    // With the pivot on the top-left corner of the clip, the top-left
    // quadrant widens until it covers the whole frame by itself:
    // with the pivot at the center, at (10, 10) one would instead see the
    // bottom-right quadrant.
    assert_close_rgba(pixel(2, 2), [40, 40, 40, 255]);
    assert_close_rgba(pixel(10, 10), [40, 40, 40, 255]);
}

/// Position and anchor are in *timeline* pixels: the preview composes
/// at reduced resolution (proxy), but a clip moved by half a frame
/// stays moved by half a frame.
#[test]
fn position_is_in_timeline_pixels_whatever_the_output_resolution() {
    let compositor = Compositor::new_headless();
    let input = solid_frame(4, 4, 235, 128, 128, ColorMatrix::Bt709, false);
    let transform = Transform {
        position: [960.0, 0.0], // half a frame on a 1920x1080 timeline
        ..Transform::default()
    };
    // Output at 1/120 of the timeline: the clip must still start from
    // half the frame.
    let out = compositor.render_frame(
        &input.as_yuv_frame(),
        &transform,
        OutputFrame::scaled(16, 9, (1920, 1080)),
    );
    let pixel = |x: usize, y: usize| {
        let i = (y * 16 + x) * 4;
        [out[i], out[i + 1], out[i + 2], out[i + 3]]
    };

    assert_eq!(pixel(2, 4), [0, 0, 0, 255], "left half: empty");
    assert_close_rgba(pixel(13, 4), [255, 255, 255, 255]);
}

/// The crop is in media pixels at its native resolution: on a
/// proxy (smaller decoded frame) it cuts the same portion.
#[test]
fn crop_is_in_native_source_pixels_even_on_a_proxy_frame() {
    let compositor = Compositor::new_headless();
    // 4x4 decoded frame for a 1920x1080 native media.
    let input = quadrant_frame();
    let transform = Transform {
        crop: [0.0, 0.0, 960.0, 540.0], // away with the right half and the bottom half
        ..Transform::default()
    };
    let out = compositor.render_layers(
        &[Layer::new(
            LayerContent::Video {
                frame: input.as_yuv_frame(),
                source_size: (1920, 1080),
            },
            transform,
        )],
        OutputFrame::scaled(16, 16, (1920, 1080)),
    );
    let pixel = |x: usize, y: usize| {
        let i = (y * 16 + x) * 4;
        [out[i], out[i + 1], out[i + 2], out[i + 3]]
    };

    assert_close_rgba(pixel(4, 4), [40, 40, 40, 255]);
    assert_eq!(pixel(12, 12), [0, 0, 0, 255]);
}

/// The Y axis is an NLE's, not the uv one: positive = up.
#[test]
fn a_positive_y_position_lifts_the_clip() {
    let compositor = Compositor::new_headless();
    let input = quadrant_frame();
    let transform = Transform {
        position: [0.0, 8.0], // half a frame up (output 16x16)
        ..Transform::default()
    };
    let out = compositor.render_frame(
        &input.as_yuv_frame(),
        &transform,
        OutputFrame::exact(16, 16),
    );
    let pixel = |x: usize, y: usize| {
        let i = (y * 16 + x) * 4;
        [out[i], out[i + 1], out[i + 2], out[i + 3]]
    };

    // Raised by half a frame: at the top the bottom half of the clip remains, at the
    // bottom there is nothing left.
    assert_close_rgba(pixel(4, 4), [160, 160, 160, 255]);
    assert_eq!(pixel(4, 12), [0, 0, 0, 255]);
}

#[test]
fn flip_mirrors_the_clip_on_each_axis() {
    let compositor = Compositor::new_headless();
    let input = quadrant_frame();
    let transform = Transform {
        flip: [true, false],
        ..Transform::default()
    };
    let out = compositor.render_frame(
        &input.as_yuv_frame(),
        &transform,
        OutputFrame::exact(16, 16),
    );
    let pixel = |x: usize, y: usize| {
        let i = (y * 16 + x) * 4;
        [out[i], out[i + 1], out[i + 2], out[i + 3]]
    };

    assert_close_rgba(pixel(12, 4), [40, 40, 40, 255]);
    assert_close_rgba(pixel(4, 4), [100, 100, 100, 255]);
}

/// The softness acts on the alpha: at the crop edge the layer becomes
/// progressively transparent instead of cutting sharply. Negative = towards
/// the inside of the crop.
#[test]
fn negative_crop_softness_fades_inward_from_the_edge() {
    let compositor = Compositor::new_headless();
    let input = solid_frame(16, 16, 235, 128, 128, ColorMatrix::Bt709, false);
    let transform = Transform {
        crop: [0.0, 0.0, 8.0, 0.0], // away with the right half (8 px of 16)
        crop_softness: -1.6,
        ..Transform::default()
    };
    let out = compositor.render_frame(
        &input.as_yuv_frame(),
        &transform,
        OutputFrame::exact(16, 16),
    );
    let luma = |x: usize, y: usize| out[(y * 16 + x) * 4] as i32;

    // Black clear below: the closer to the crop edge, the darker.
    assert!(luma(4, 8) > 200, "far from the edge: full");
    assert!(
        luma(7, 8) < luma(6, 8) && luma(6, 8) < luma(4, 8),
        "gradient towards the edge: {} {} {}",
        luma(4, 8),
        luma(6, 8),
        luma(7, 8)
    );
    assert_eq!(luma(9, 8), 0, "past the crop it is cut, not feathered");
}

/// Positive softness: the ramp falls *past* the crop edge, so
/// it shows only where something was cut.
#[test]
fn positive_crop_softness_fades_outward_past_the_edge() {
    let compositor = Compositor::new_headless();
    let input = solid_frame(16, 16, 235, 128, 128, ColorMatrix::Bt709, false);
    let transform = Transform {
        crop: [0.0, 0.0, 8.0, 0.0],
        crop_softness: 1.6,
        ..Transform::default()
    };
    let out = compositor.render_frame(
        &input.as_yuv_frame(),
        &transform,
        OutputFrame::exact(16, 16),
    );
    let luma = |x: usize, y: usize| out[(y * 16 + x) * 4] as i32;

    assert!(
        luma(7, 8) > 200,
        "inside the crop it stays full up to the edge"
    );
    assert!(
        luma(8, 8) > 0 && luma(8, 8) < luma(7, 8),
        "just past the edge it fades instead of vanishing: {} {}",
        luma(7, 8),
        luma(8, 8)
    );
    assert_eq!(luma(12, 8), 0, "past the ramp nothing is left");
}

/// The case reported by the user: a 9:16 clip on top of a 16:9 one in a
/// 16:9 timeline — on the side bars the clip below must show,
/// not black.
#[test]
fn side_bars_of_the_top_layer_show_the_layer_below() {
    let compositor = Compositor::new_headless();
    // White below (16:8 like the output), black above (8:16, narrow).
    let below = solid_frame(32, 16, 235, 128, 128, ColorMatrix::Bt709, false);
    let above = solid_frame(8, 16, 16, 128, 128, ColorMatrix::Bt709, false);
    let out = compositor.render_layers(
        &[
            Layer::new(
                LayerContent::Video {
                    frame: below.as_yuv_frame(),
                    source_size: (below.width, below.height),
                },
                Transform::default(),
            ),
            Layer::new(
                LayerContent::Video {
                    frame: above.as_yuv_frame(),
                    source_size: (above.width, above.height),
                },
                Transform::default(),
            ),
        ],
        OutputFrame::exact(32, 16),
    );

    let pixel = |x: usize, y: usize| {
        let i = (y * 32 + x) * 4;
        [out[i], out[i + 1], out[i + 2], out[i + 3]]
    };
    assert_close_rgba(pixel(1, 8), [255, 255, 255, 255]);
    assert_close_rgba(pixel(30, 8), [255, 255, 255, 255]);
    assert_close_rgba(pixel(16, 8), [0, 0, 0, 255]);
}

#[test]
fn a_solid_layer_covers_everything_below_it() {
    let compositor = Compositor::new_headless();
    let below = solid_frame(8, 16, 235, 128, 128, ColorMatrix::Bt709, false);
    let out = compositor.render_layers(
        &[
            Layer::new(
                LayerContent::Video {
                    frame: below.as_yuv_frame(),
                    source_size: (below.width, below.height),
                },
                Transform::default(),
            ),
            Layer::new(LayerContent::Solid(RED), Transform::default()),
        ],
        OutputFrame::exact(16, 16),
    );
    assert!(
        out.as_chunks::<4>()
            .0
            .iter()
            .all(|px| px == &[255, 0, 0, 255])
    );
}

/// The black and white preset converts any kind of layer to luma, not just
/// video.
#[test]
fn black_and_white_flattens_a_solid_layer_to_its_luma() {
    let compositor = Compositor::new_headless();
    let out = compositor.render_layers(
        &[Layer {
            content: LayerContent::Solid(RED),
            transform: Transform::default(),
            opacity: 1.0,
            filters: BLACK_AND_WHITE,
            blend: BlendMode::Normal,
            masks: &[],
        }],
        OutputFrame::exact(4, 4),
    );
    let pixel = out.as_chunks::<4>().0[0];
    assert_eq!(pixel[0], pixel[1], "grey: R=G=B");
    assert_eq!(pixel[1], pixel[2]);
    assert!(
        pixel[0] > 0 && pixel[0] < 255,
        "luma of red, neither black nor white"
    );
}

#[test]
fn exposure_scales_the_color_by_stops_in_linear_light() {
    let compositor = Compositor::new_headless();
    let grey = vv_core::Rgba {
        r: 0.5,
        g: 0.5,
        b: 0.5,
        a: 1.0,
    };
    let render = |stops: f32| {
        let filters = [vv_core::FilterValue {
            amount: stops,
            ..vv_core::FilterValue::new(vv_core::FilterKind::Exposure)
        }];
        let out = compositor.render_layers(
            &[Layer {
                filters: &filters,
                ..Layer::new(LayerContent::Solid(grey), Transform::default())
            }],
            OutputFrame::exact(4, 4),
        );
        out.as_chunks::<4>().0[0][0]
    };
    let expected = |stops: f32| (0.5f32.powf(2.2) * stops.exp2()).powf(1.0 / 2.2) * 255.0;
    assert!((render(0.0) as f32 - 127.5).abs() <= 2.0);
    assert!((render(-1.0) as f32 - expected(-1.0)).abs() <= 2.0);
    assert!((render(1.0) as f32 - expected(1.0)).abs() <= 2.0);
    assert_eq!(render(5.0), 255, "clipped to white");
}

#[test]
fn a_text_layer_paints_its_color_only_where_the_glyphs_are() {
    let compositor = Compositor::new_headless();
    let title = vv_core::TitleParams {
        content: vv_core::Keyframed::constant("II".into()),
        color: RED,
        size: 60.0,
        ..Default::default()
    };
    let out = compositor.render_layers(
        &[Layer::new(LayerContent::Text(&title), Transform::default())],
        OutputFrame::exact(160, 90),
    );
    let pixels = out.as_chunks::<4>().0;
    assert_eq!(pixels[0], [0, 0, 0, 255], "outside the text it stays black");
    assert!(
        pixels.iter().any(|px| px == &[255, 0, 0, 255]),
        "no text pixel"
    );
}

#[test]
fn a_text_shadow_darkens_the_layer_below() {
    let compositor = Compositor::new_headless();
    let title = vv_core::TitleParams {
        content: vv_core::Keyframed::constant("II".into()),
        size: 60.0,
        ..Default::default()
    };
    let shadow = [vv_core::FilterValue {
        radius: 0.0,
        amount: 100.0,
        ..vv_core::FilterValue::new(vv_core::FilterKind::DropShadow)
    }];
    let out = compositor.render_layers(
        &[
            Layer::new(LayerContent::Solid(RED), Transform::default()),
            Layer {
                filters: &shadow,
                ..Layer::new(LayerContent::Text(&title), Transform::default())
            },
        ],
        OutputFrame::exact(160, 90),
    );
    let pixels = out.as_chunks::<4>().0;
    assert!(
        pixels.iter().any(|px| px == &[0, 0, 0, 255]),
        "no shadow pixel"
    );
}

#[test]
fn a_multiplied_title_blends_its_background_and_text_as_one_image() {
    let compositor = Compositor::new_headless();
    let title = vv_core::TitleParams {
        content: vv_core::Keyframed::constant("II".into()),
        color: WHITE,
        size: 60.0,
        background: vv_core::TitleBackground {
            enabled: true,
            color: vv_core::Rgba::BLACK,
            width: 1.0,
            height: 1.0,
            corner_radius: 0.0,
            opacity: 100.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let out = compositor.render_layers(
        &[
            Layer::new(LayerContent::Solid(RED), Transform::default()),
            Layer {
                blend: BlendMode::Multiply,
                ..Layer::new(LayerContent::Text(&title), Transform::default())
            },
        ],
        OutputFrame::exact(160, 90),
    );
    let pixels = out.as_chunks::<4>().0;
    // Off the edge: the box is centered on the text, a subpixel off the frame.
    assert_eq!(
        pixels[2 * 160 + 2],
        [0, 0, 0, 255],
        "outside the text: black"
    );
    assert!(
        pixels.iter().any(|px| px == &[255, 0, 0, 255]),
        "the layer below shows through the text"
    );
}

const BLUE: vv_core::Rgba = vv_core::Rgba {
    r: 0.0,
    g: 0.0,
    b: 1.0,
    a: 1.0,
};

const WHITE: vv_core::Rgba = vv_core::Rgba {
    r: 1.0,
    g: 1.0,
    b: 1.0,
    a: 1.0,
};

/// Composing into an intermediate (the nested timeline of a compound
/// clip) and reusing it as a `LayerContent::Texture` must give the same pixels
/// as composing its layers directly: alpha-over is associative,
/// and the round-trip through the texture must not introduce
/// differences.
#[test]
fn a_texture_layer_composites_like_the_layers_it_was_made_of() {
    let compositor = Compositor::new_headless();
    let output = OutputFrame::exact(16, 16);
    // Zoom < 1: around the red it stays uncovered, i.e. transparent
    // in the intermediate — it is the part that must let the blue show.
    let inner = Transform {
        zoom: [0.5, 0.5],
        ..Transform::default()
    };
    let below = || Layer::new(LayerContent::Solid(BLUE), Transform::default());
    let above = || Layer::new(LayerContent::Solid(RED), inner);

    let nested = compositor.render_layers_to_owned_texture_transparent(&[above()], output);
    let via_texture = compositor.render_layers(
        &[
            below(),
            Layer::new(
                LayerContent::Texture {
                    texture: &nested,
                    source_size: (16, 16),
                },
                Transform::default(),
            ),
        ],
        output,
    );
    let direct = compositor.render_layers(&[below(), above()], output);

    for (i, (a, b)) in via_texture.iter().zip(direct.iter()).enumerate() {
        assert!(
            (*a as i16 - *b as i16).abs() <= 2,
            "byte {i}: via texture {a}, direct {b}"
        );
    }
}

/// An intermediate is composed onto a transparent background with
/// `ALPHA_BLENDING`, so its color is already multiplied by the
/// alpha: reusing it as a layer without dividing it out would attenuate it a
/// second time (alpha squared on the edges and on the fades).
#[test]
fn a_semitransparent_texture_layer_is_not_faded_twice() {
    let compositor = Compositor::new_headless();
    let output = OutputFrame::exact(8, 8);
    let nested = compositor.render_layers_to_owned_texture_transparent(
        &[Layer {
            content: LayerContent::Solid(RED),
            transform: Transform::default(),
            opacity: 0.5,
            filters: &[],
            blend: BlendMode::Normal,
            masks: &[],
        }],
        output,
    );
    let out = compositor.render_layers(
        &[
            Layer::new(LayerContent::Solid(WHITE), Transform::default()),
            Layer::new(
                LayerContent::Texture {
                    texture: &nested,
                    source_size: (8, 8),
                },
                Transform::default(),
            ),
        ],
        output,
    );
    // Red at 50% over white. With the double multiplication the
    // red would drop to ~191.
    assert_close_rgba(out.as_chunks::<4>().0[0], [255, 128, 128, 255]);
}

/// The intermediate goes back to its pool as soon as whoever uses it lets it go,
/// and the next render finds it again instead of allocating.
#[test]
fn an_owned_texture_returns_to_the_pool_when_dropped() {
    let compositor = Compositor::new_headless();
    let output = OutputFrame::exact(8, 8);

    let texture = compositor.render_layers_to_owned_texture_transparent(&[], output);
    assert!(
        compositor.scratch.lock().unwrap().is_empty(),
        "in use, not in the pool"
    );
    drop(texture);
    assert_eq!(compositor.scratch.lock().unwrap().len(), 1);

    let _reused = compositor.render_layers_to_owned_texture_transparent(&[], output);
    assert!(
        compositor.scratch.lock().unwrap().is_empty(),
        "taken from the pool, not allocated"
    );
}

/// `render_layers_to_owned_texture_transparent` does not put the texture
/// back into the pool: a later render of the same size must not
/// draw over it, or the retained nested frame would be corrupted.
#[test]
fn an_owned_texture_is_not_recycled_by_the_next_render() {
    let compositor = Compositor::new_headless();
    let output = OutputFrame::exact(8, 8);
    let nested = compositor.render_layers_to_owned_texture_transparent(
        &[Layer::new(LayerContent::Solid(RED), Transform::default())],
        output,
    );
    compositor.render_layers(
        &[Layer::new(LayerContent::Solid(BLUE), Transform::default())],
        output,
    );
    let out = compositor.render_layers(
        &[Layer::new(
            LayerContent::Texture {
                texture: &nested,
                source_size: (8, 8),
            },
            Transform::default(),
        )],
        output,
    );
    assert_eq!(out.as_chunks::<4>().0[0], [255, 0, 0, 255]);
}

const RED: vv_core::Rgba = vv_core::Rgba {
    r: 1.0,
    g: 0.0,
    b: 0.0,
    a: 1.0,
};

#[test]
fn a_solid_layer_is_cropped_and_moved_like_a_video_layer() {
    let compositor = Compositor::new_headless();
    // Crop in timeline pixels: right half cut, then moved
    // a quarter to the right.
    let out = compositor.render_layers(
        &[Layer::new(
            LayerContent::Solid(RED),
            Transform {
                crop: [0.0, 0.0, 8.0, 0.0],
                position: [4.0, 0.0],
                ..Transform::default()
            },
        )],
        OutputFrame::scaled(8, 4, (16, 8)),
    );
    let px = |x: usize, y: usize| &out[(y * 8 + x) * 4..(y * 8 + x) * 4 + 4];
    assert_eq!(px(1, 2), &[0, 0, 0, 255], "the left stays uncovered");
    assert_eq!(px(3, 2), &[255, 0, 0, 255]);
    assert_eq!(px(6, 2), &[0, 0, 0, 255], "past the crop");
}

/// The layer opacity (clip fades) attenuates the alpha it composes with
/// onto the layer below, both for video and for a solid color.
#[test]
fn layer_opacity_blends_with_what_is_below() {
    let compositor = Compositor::new_headless();
    let below = solid_frame(4, 4, 235, 128, 128, ColorMatrix::Bt709, false); // white
    let out = compositor.render_layers(
        &[
            Layer::new(
                LayerContent::Video {
                    frame: below.as_yuv_frame(),
                    source_size: (below.width, below.height),
                },
                Transform::default(),
            ),
            Layer {
                content: LayerContent::Solid(RED),
                transform: Transform::default(),
                opacity: 0.5,
                filters: &[],
                blend: BlendMode::Normal,
                masks: &[],
            },
        ],
        OutputFrame::exact(4, 4),
    );
    let px = |out: &[u8], x: usize, y: usize| -> [u8; 4] {
        out[(y * 4 + x) * 4..(y * 4 + x) * 4 + 4]
            .try_into()
            .unwrap()
    };
    assert_close_rgba(px(&out, 2, 2), [255, 127, 127, 255]); // 50% red over white = pink

    // Opacity 0: the layer above is not visible at all.
    let out = compositor.render_layers(
        &[
            Layer::new(
                LayerContent::Video {
                    frame: below.as_yuv_frame(),
                    source_size: (below.width, below.height),
                },
                Transform::default(),
            ),
            Layer {
                content: LayerContent::Solid(RED),
                transform: Transform::default(),
                opacity: 0.0,
                filters: &[],
                blend: BlendMode::Normal,
                masks: &[],
            },
        ],
        OutputFrame::exact(4, 4),
    );
    assert_close_rgba(px(&out, 2, 2), [255, 255, 255, 255]);
}

#[test]
fn render_layers_i420_packs_dense_planes_for_odd_sizes() {
    let compositor = Compositor::new_headless();
    let out = compositor.render_layers_i420(
        &[Layer::new(LayerContent::Solid(RED), Transform::default())],
        OutputFrame::exact(5, 3),
    );
    // Chroma 3x2; 15 + 6 + 6 = 27 bytes, not a multiple of 4.
    let mut expected = vec![63u8; 15];
    expected.extend([102; 6]);
    expected.extend([240; 6]);
    assert_eq!(out.len(), expected.len());
    assert!(
        out.iter().zip(&expected).all(|(a, b)| a.abs_diff(*b) <= 1),
        "{out:?}"
    );
}

#[test]
fn render_layers_i420_reuses_its_buffers_across_frames_and_sizes() {
    let compositor = Compositor::new_headless();
    let solid = |color| [Layer::new(LayerContent::Solid(color), Transform::default())];
    let fresh = |color, w, h| {
        Compositor::new_headless().render_layers_i420(&solid(color), OutputFrame::exact(w, h))
    };
    let blue = vv_core::Rgba::from([0.0, 0.0, 1.0, 1.0]);
    for (color, w, h) in [(RED, 5, 3), (blue, 5, 3), (RED, 8, 6), (RED, 5, 3)] {
        let out = compositor.render_layers_i420(&solid(color), OutputFrame::exact(w, h));
        assert_eq!(out, fresh(color, w, h), "{w}x{h}");
    }
}

#[test]
fn no_layers_renders_a_black_frame() {
    let compositor = Compositor::new_headless();
    let out = compositor.render_layers(&[], OutputFrame::exact(4, 4));
    assert!(
        out.as_chunks::<4>()
            .0
            .iter()
            .all(|px| px == &[0, 0, 0, 255])
    );
}

/// `render_layers_rgba_transparent` is what composes the nested
/// timeline of a compound clip: the areas with nothing above must
/// stay transparent (alpha 0), not black as for the final video —
/// otherwise they would cover what is below when the compound clip
/// becomes a layer elsewhere in turn.
#[test]
fn no_layers_renders_fully_transparent_with_the_transparent_variant() {
    let compositor = Compositor::new_headless();
    let out = compositor.render_layers_rgba_transparent(&[], OutputFrame::exact(4, 4));
    assert!(out.as_chunks::<4>().0.iter().all(|px| px == &[0, 0, 0, 0]));
}

#[test]
fn render_layers_rgba_transparent_leaves_uncovered_areas_transparent_not_black() {
    let compositor = Compositor::new_headless();
    // Crop in timeline pixels: right half cut away.
    let out = compositor.render_layers_rgba_transparent(
        &[Layer::new(
            LayerContent::Solid(RED),
            Transform {
                crop: [0.0, 0.0, 8.0, 0.0],
                ..Transform::default()
            },
        )],
        OutputFrame::exact(16, 8),
    );
    let px = |x: usize, y: usize| &out[(y * 16 + x) * 4..(y * 16 + x) * 4 + 4];
    assert_eq!(
        px(2, 4),
        &[255, 0, 0, 255],
        "covered by the layer: opaque red"
    );
    assert_eq!(
        px(12, 4),
        &[0, 0, 0, 0],
        "uncovered: transparent, not black"
    );
}

/// The mechanism by which an already composed compound clip comes back as a
/// layer elsewhere: `YuvFrame::alpha` carries the real per-pixel coverage,
/// not just the uniform `opacity` multiplier — where it is 0 it must
/// let what is below show, exactly as a hole in the nested timeline
/// it comes from would.
#[test]
fn a_videos_own_alpha_plane_lets_the_layer_below_show_through() {
    let compositor = Compositor::new_headless();
    let frame = solid_frame(4, 4, 255, 128, 128, ColorMatrix::Bt709, true); // white
    // Left opaque, right transparent.
    let alpha: Vec<u8> = (0..16u32)
        .map(|i| if i % 4 < 2 { 255 } else { 0 })
        .collect();
    let out = compositor.render_layers(
        &[Layer::new(
            LayerContent::Video {
                frame: YuvFrame {
                    alpha: &alpha,
                    ..frame.as_yuv_frame()
                },
                source_size: (4, 4),
            },
            Transform::default(),
        )],
        OutputFrame::exact(4, 4),
    );
    let px = |x: usize, y: usize| &out[(y * 4 + x) * 4..(y * 4 + x) * 4 + 4];
    assert_close_rgba(px(0, 0).try_into().unwrap(), [255, 255, 255, 255]);
    assert_eq!(
        px(3, 0),
        &[0, 0, 0, 255],
        "right: alpha 0 in the plane lets the black below show"
    );
}

#[test]
fn fit_output_size_wraps_the_source_in_the_requested_aspect() {
    assert_eq!(fit_output_size((540, 960), (1920, 1080)), (1707, 960));
    assert_eq!(fit_output_size((1920, 1080), (1080, 1920)), (1920, 3413));
    assert_eq!(fit_output_size((1280, 720), (1920, 1080)), (1280, 720));
}

#[test]
fn a_reduced_output_fits_the_divided_timeline_with_its_aspect() {
    let full = OutputFrame::scaled(1920, 1080, (1920, 1080));
    assert_eq!(full.reduced(1), full);
    assert_eq!(full.reduced(2), OutputFrame::scaled(960, 540, (1920, 1080)));
    // A proxy already smaller than the limit is left alone.
    let proxy = OutputFrame::scaled(640, 360, (1920, 1080));
    assert_eq!(proxy.reduced(2), proxy);
    assert_eq!(
        proxy.reduced(4),
        OutputFrame::scaled(480, 270, (1920, 1080))
    );
    // Widened to a vertical timeline: the height is the limit.
    let vertical = OutputFrame::scaled(1080, 1920, (1080, 1920));
    assert_eq!(
        vertical.reduced(4),
        OutputFrame::scaled(270, 480, (1080, 1920))
    );
}

#[test]
fn output_size_can_differ_from_input_size() {
    let compositor = Compositor::new_headless();
    let input = solid_frame(4, 4, 1, 2, 3, ColorMatrix::Bt601, true);
    let out = compositor.render_frame(
        &input.as_yuv_frame(),
        &Transform::default(),
        OutputFrame::exact(37, 21),
    );
    assert_eq!(out.len(), 37 * 21 * 4);
}

/// Reads back a texture created by this same `Compositor`
/// (same device/queue) — it is not part of the public API, it only serves
/// to check in the test that the zero-copy path produces exactly
/// the same bytes as the readback path: a performance-only
/// change must not alter a single pixel of what is
/// shown (plans/REFACTOR_PIPELINE.md §5, frame accuracy is
/// non-negotiable).
fn read_back(compositor: &Compositor, texture: &wgpu::Texture, w: u32, h: u32) -> Vec<u8> {
    let unpadded_bytes_per_row = w * 4;
    let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let padded_bytes_per_row = unpadded_bytes_per_row.div_ceil(align) * align;

    let buffer = compositor.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("test readback buffer"),
        size: (padded_bytes_per_row * h) as wgpu::BufferAddress,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = compositor
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded_bytes_per_row),
                rows_per_image: Some(h),
            },
        },
        wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
    );
    compositor.queue.submit(Some(encoder.finish()));

    let slice = buffer.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |result| {
        let _ = tx.send(result);
    });
    compositor
        .device
        .poll(wgpu::PollType::wait_indefinitely())
        .unwrap();
    rx.recv().unwrap().unwrap();

    let mut out = Vec::with_capacity((unpadded_bytes_per_row * h) as usize);
    {
        let data = slice.get_mapped_range().unwrap();
        for row in 0..h {
            let start = (row * padded_bytes_per_row) as usize;
            out.extend_from_slice(&data[start..start + unpadded_bytes_per_row as usize]);
        }
    }
    buffer.unmap();
    out
}

#[test]
fn render_frame_to_texture_produces_the_same_pixels_as_render_frame() {
    let compositor = Compositor::new_headless();
    let input = quadrant_frame();
    let transform = Transform {
        crop: [0.0, 0.0, 0.5, 0.5],
        zoom: [1.0, 1.0],
        position: [0.0, 0.0],
        ..Transform::default()
    };

    let via_readback = compositor.render_frame(
        &input.as_yuv_frame(),
        &transform,
        OutputFrame::exact(16, 16),
    );
    let texture = compositor.render_frame_to_texture(
        &input.as_yuv_frame(),
        &transform,
        OutputFrame::exact(16, 16),
    );
    let via_texture = read_back(&compositor, &texture, 16, 16);

    assert_eq!(
        via_readback, via_texture,
        "the zero-copy path must produce exactly the same pixels as the readback path"
    );
}

/// The compositing methods other than Normal read the already composed
/// stack and apply their formula to it, channel by channel.
#[test]
fn a_blend_mode_combines_the_layer_with_what_is_below() {
    let compositor = Compositor::new_headless();
    let output = OutputFrame::exact(8, 8);
    let grey = vv_core::Rgba {
        r: 0.5,
        g: 0.5,
        b: 0.5,
        a: 1.0,
    };
    let blended = |mode| {
        let out = compositor.render_layers(
            &[
                Layer::new(LayerContent::Solid(grey), Transform::default()),
                Layer {
                    content: LayerContent::Solid(grey),
                    transform: Transform::default(),
                    opacity: 1.0,
                    filters: &[],
                    blend: mode,
                    masks: &[],
                },
            ],
            output,
        );
        out.as_chunks::<4>().0[0]
    };
    assert_close_rgba(blended(BlendMode::Normal), [128, 128, 128, 255]);
    assert_close_rgba(blended(BlendMode::Multiply), [64, 64, 64, 255]);
    assert_close_rgba(blended(BlendMode::Screen), [191, 191, 191, 255]);
    assert_close_rgba(blended(BlendMode::Add), [255, 255, 255, 255]);
    assert_close_rgba(blended(BlendMode::Difference), [0, 0, 0, 255]);
    assert_close_rgba(blended(BlendMode::Subtract), [0, 0, 0, 255]);
}

/// A blended layer does not erase the background where it does not cover: outside the
/// crop what was below remains (the REPLACE pipeline would write
/// zeros if the shader did not recompose the backdrop).
#[test]
fn a_blended_layer_leaves_the_backdrop_where_it_does_not_cover() {
    let compositor = Compositor::new_headless();
    let output = OutputFrame::exact(16, 16);
    let out = compositor.render_layers(
        &[
            Layer::new(LayerContent::Solid(BLUE), Transform::default()),
            Layer {
                content: LayerContent::Solid(WHITE),
                // Away with the right half: the blue must remain there.
                transform: Transform {
                    crop: [0.0, 0.0, 8.0, 0.0],
                    ..Transform::default()
                },
                opacity: 1.0,
                filters: &[],
                blend: BlendMode::Screen,
                masks: &[],
            },
        ],
        output,
    );
    let pixels = out.as_chunks::<4>().0;
    assert_close_rgba(pixels[0], [255, 255, 255, 255]);
    assert_close_rgba(pixels[12], [0, 0, 255, 255]);
}

/// The first layer of a stack can be blended: the clear must happen
/// first, or the backdrop it reads would be the previous frame.
#[test]
fn the_first_layer_can_be_blended_over_the_clear() {
    let compositor = Compositor::new_headless();
    let output = OutputFrame::exact(8, 8);
    let out = compositor.render_layers(
        &[Layer {
            content: LayerContent::Solid(RED),
            transform: Transform::default(),
            opacity: 1.0,
            filters: &[],
            blend: BlendMode::Screen,
            masks: &[],
        }],
        output,
    );
    // Screen over black (the clear) leaves the color as it is.
    assert_close_rgba(out.as_chunks::<4>().0[0], [255, 0, 0, 255]);
}

fn adjustment(transform: Transform, opacity: f32, filters: &[vv_core::FilterValue]) -> Layer<'_> {
    Layer {
        content: LayerContent::Adjustment,
        transform,
        opacity,
        filters,
        blend: BlendMode::Normal,
        masks: &[],
    }
}

const BLACK_AND_WHITE: &[vv_core::FilterValue] = &[vv_core::FilterValue {
    grade: vv_core::GradePreset::BlackAndWhite.value(),
    ..vv_core::FilterValue::new(vv_core::FilterKind::ColorCorrection)
}];

#[test]
fn an_adjustment_filters_the_layers_below_but_not_those_above() {
    let compositor = Compositor::new_headless();
    let out = compositor.render_layers(
        &[
            Layer::new(LayerContent::Solid(RED), Transform::default()),
            adjustment(Transform::default(), 1.0, BLACK_AND_WHITE),
            Layer::new(
                LayerContent::Solid(BLUE),
                Transform {
                    crop: [8.0, 0.0, 0.0, 0.0],
                    ..Transform::default()
                },
            ),
        ],
        OutputFrame::exact(16, 16),
    );
    let pixels = out.as_chunks::<4>().0;
    let left = pixels[16 * 8 + 2];
    assert_eq!(left[0], left[1], "grey: R=G=B");
    assert_eq!(left[1], left[2]);
    assert!(left[0] > 0 && left[0] < 255);
    assert_close_rgba(pixels[16 * 8 + 12], [0, 0, 255, 255]);
}

#[test]
fn an_adjustment_opacity_mixes_the_processed_stack_with_the_original() {
    let compositor = Compositor::new_headless();
    let render = |opacity| {
        let out = compositor.render_layers(
            &[
                Layer::new(LayerContent::Solid(RED), Transform::default()),
                adjustment(Transform::default(), opacity, BLACK_AND_WHITE),
            ],
            OutputFrame::exact(4, 4),
        );
        out.as_chunks::<4>().0[5]
    };
    let grey = render(1.0);
    let half = render(0.5);
    assert_close_rgba(render(0.0), [255, 0, 0, 255]);
    assert_close_rgba(
        half,
        [
            ((255 + grey[0] as u32) / 2) as u8,
            grey[1] / 2,
            grey[2] / 2,
            255,
        ],
    );
}

/// What the transform uncovers is the timeline background, not the
/// unprocessed stack.
#[test]
fn an_adjustment_zoomed_out_shows_black_around_the_stack() {
    let compositor = Compositor::new_headless();
    let out = compositor.render_layers(
        &[
            Layer::new(LayerContent::Solid(RED), Transform::default()),
            adjustment(
                Transform {
                    zoom: [0.5, 0.5],
                    ..Transform::default()
                },
                1.0,
                &[],
            ),
        ],
        OutputFrame::exact(16, 16),
    );
    let pixels = out.as_chunks::<4>().0;
    assert_close_rgba(pixels[0], [0, 0, 0, 255]);
    assert_close_rgba(pixels[16 * 8 + 8], [255, 0, 0, 255]);
}

#[test]
fn an_adjustment_crop_leaves_black_where_it_cuts() {
    let compositor = Compositor::new_headless();
    let out = compositor.render_layers(
        &[
            Layer::new(LayerContent::Solid(RED), Transform::default()),
            adjustment(
                Transform {
                    crop: [0.0, 0.0, 8.0, 0.0],
                    ..Transform::default()
                },
                1.0,
                &[],
            ),
        ],
        OutputFrame::scaled(8, 8, (16, 16)),
    );
    let pixels = out.as_chunks::<4>().0;
    assert_close_rgba(pixels[8 * 4 + 1], [255, 0, 0, 255]);
    assert_close_rgba(pixels[8 * 4 + 6], [0, 0, 0, 255]);
}

#[test]
fn an_adjustment_moves_the_whole_stack_below() {
    let compositor = Compositor::new_headless();
    let out = compositor.render_layers(
        &[
            Layer::new(
                LayerContent::Solid(RED),
                Transform {
                    crop: [0.0, 0.0, 8.0, 0.0],
                    ..Transform::default()
                },
            ),
            adjustment(
                Transform {
                    position: [8.0, 0.0],
                    ..Transform::default()
                },
                1.0,
                &[],
            ),
        ],
        OutputFrame::exact(16, 16),
    );
    let pixels = out.as_chunks::<4>().0;
    assert_close_rgba(pixels[16 * 8 + 4], [0, 0, 0, 255]);
    assert_close_rgba(pixels[16 * 8 + 12], [255, 0, 0, 255]);
}

#[test]
fn an_adjustment_blend_mode_combines_the_processed_stack_with_the_original() {
    let compositor = Compositor::new_headless();
    let grey = vv_core::Rgba {
        r: 0.5,
        g: 0.5,
        b: 0.5,
        a: 1.0,
    };
    let out = compositor.render_layers(
        &[
            Layer::new(LayerContent::Solid(grey), Transform::default()),
            Layer {
                blend: BlendMode::Multiply,
                ..adjustment(Transform::default(), 1.0, &[])
            },
        ],
        OutputFrame::exact(4, 4),
    );
    assert_close_rgba(out.as_chunks::<4>().0[0], [64, 64, 64, 255]);
}

/// Inside a compound clip there may be nothing below: the adjustment must not
/// turn the transparency into black.
#[test]
fn an_adjustment_over_nothing_stays_transparent_in_a_transparent_render() {
    let compositor = Compositor::new_headless();
    let out = compositor.render_layers_rgba_transparent(
        &[adjustment(
            Transform {
                zoom: [0.5, 0.5],
                ..Transform::default()
            },
            1.0,
            BLACK_AND_WHITE,
        )],
        OutputFrame::exact(8, 8),
    );
    assert!(out.iter().all(|&b| b == 0));
}

/// NV12 samples U/V from one `Rg8` texture: same filtering, same pixels as
/// the planar layout, also when scaling interpolates the chroma.
#[test]
fn an_interleaved_chroma_renders_like_the_planar_one() {
    let compositor = Compositor::new_headless();
    let (w, h, cw, ch) = (16u32, 12u32, 8u32, 6u32);
    let y: Vec<u8> = (0..w * h).map(|i| (i * 7 % 256) as u8).collect();
    let u: Vec<u8> = (0..cw * ch).map(|i| (40 + i * 5) as u8).collect();
    let v: Vec<u8> = (0..cw * ch).map(|i| (220 - i * 3) as u8).collect();
    let uv: Vec<u8> = u.iter().zip(&v).flat_map(|(u, v)| [*u, *v]).collect();
    let frame = |chroma| YuvFrame {
        y: &y,
        width: w,
        height: h,
        chroma,
        chroma_width: cw,
        chroma_height: ch,
        matrix: ColorMatrix::Bt709,
        full_range: false,
        ten_bit: false,
        alpha: OPAQUE,
    };
    let render = |chroma| {
        compositor.render_frame(
            &frame(chroma),
            &Transform::default(),
            OutputFrame::exact(37, 29),
        )
    };
    let planar = render(YuvChroma::Planar { u: &u, v: &v });
    let interleaved = render(YuvChroma::Interleaved(&uv));
    assert!(planar == interleaved);
}

fn blur(kind: vv_core::FilterKind, radius: f32) -> vv_core::FilterValue {
    vv_core::FilterValue {
        radius,
        ..vv_core::FilterValue::new(kind)
    }
}

/// 16x4, black on the left half and white on the right one (neutral chroma,
/// full range: R=G=B=Y).
fn split_frame() -> OwnedYuvFrame {
    let mut frame = solid_frame(16, 4, 0, 128, 128, ColorMatrix::Bt709, true);
    for row in frame.y.chunks_mut(16) {
        row[8..].fill(255);
    }
    frame
}

fn render_blurred(filters: &[vv_core::FilterValue]) -> Vec<u8> {
    let frame = split_frame();
    let out = Compositor::new_headless().render_layers(
        &[Layer {
            filters,
            ..Layer::new(
                LayerContent::Video {
                    frame: frame.as_yuv_frame(),
                    source_size: (16, 4),
                },
                Transform::default(),
            )
        }],
        OutputFrame::exact(16, 4),
    );
    out.as_chunks::<4>().0[16..32]
        .iter()
        .map(|px| px[0])
        .collect()
}

#[test]
fn filter_chain_splits_the_per_pixel_filters_at_the_blurs() {
    use vv_core::FilterKind::*;
    let filters = [
        vv_core::FilterValue::new(ColorCorrection),
        blur(BoxBlur, 3.0),
        vv_core::FilterValue::new(ColorCorrection),
        blur(GaussianBlur, 0.0),
        blur(GaussianBlur, 2.0),
    ];
    let chain = FilterChain::new(&filters, false);
    assert_eq!(chain.leading, [vv_core::FilterValue::new(ColorCorrection)]);
    assert_eq!(
        chain.blurs,
        [
            (
                Blur {
                    gaussian: false,
                    radius: 3.0,
                    direction: vv_core::BlurDirection::Both,
                },
                vec![vv_core::FilterValue::new(ColorCorrection)]
            ),
            (
                Blur {
                    gaussian: true,
                    radius: 2.0,
                    direction: vv_core::BlurDirection::Both,
                },
                vec![]
            ),
        ],
        "a zero radius is no blur"
    );

    let uniform = FilterChain::new(&filters, true);
    assert_eq!(
        uniform.leading,
        [vv_core::FilterValue::new(ColorCorrection); 2]
    );
    assert!(uniform.blurs.is_empty(), "nothing to blur on a solid color");
}

#[test]
fn box_blur_averages_the_pixels_within_the_radius() {
    let row = render_blurred(&[blur(vv_core::FilterKind::BoxBlur, 2.0)]);
    assert!(
        row[0] <= 2,
        "the edges repeat, nothing comes from outside: {row:?}"
    );
    assert!(row[15] >= 253, "{row:?}");
    assert!(
        row[5] <= 2,
        "farther than the radius from the edge: {row:?}"
    );
    // Pixel 7 averages 5..=9: three black, two white.
    assert!(row[7].abs_diff(102) <= 2, "{row:?}");
    assert!(row[8].abs_diff(153) <= 2, "{row:?}");
}

#[test]
fn a_blur_spreads_only_along_its_direction() {
    let along = |direction| {
        render_blurred(&[vv_core::FilterValue {
            direction,
            ..blur(vv_core::FilterKind::BoxBlur, 2.0)
        }])
    };
    assert!(along(vv_core::BlurDirection::Horizontal)[7].abs_diff(102) <= 2);
    let vertical = along(vv_core::BlurDirection::Vertical);
    assert!(
        vertical[7] <= 2 && vertical[8] >= 253,
        "the edge is vertical: {vertical:?}"
    );
}

#[test]
fn gaussian_blur_is_a_symmetric_ramp_across_the_edge() {
    let row = render_blurred(&[blur(vv_core::FilterKind::GaussianBlur, 4.0)]);
    assert!(
        row.windows(2).all(|w| w[0] <= w[1].saturating_add(1)),
        "{row:?}"
    );
    assert!(row[7] > 0 && row[7] < 128, "{row:?}");
    assert!((row[7] as i32 + row[8] as i32 - 255).abs() <= 2, "{row:?}");
}

#[test]
fn blur_radius_is_in_timeline_pixels_whatever_the_output_resolution() {
    let frame = split_frame();
    let render = |output| {
        let filters = [blur(vv_core::FilterKind::BoxBlur, 2.0)];
        let out = Compositor::new_headless().render_layers(
            &[Layer {
                filters: &filters,
                ..Layer::new(
                    LayerContent::Video {
                        frame: frame.as_yuv_frame(),
                        source_size: (16, 4),
                    },
                    Transform::default(),
                )
            }],
            output,
        );
        out.as_chunks::<4>()
            .0
            .iter()
            .map(|px| px[0])
            .collect::<Vec<_>>()
    };
    let full = render(OutputFrame::exact(32, 8));
    let half = render(OutputFrame::scaled(16, 4, (32, 8)));
    // Same position on screen: pixel 7 at half resolution, 14-15 at full.
    let full_at_7 = (full[32 * 4 + 14] as i32 + full[32 * 4 + 15] as i32) / 2;
    assert!(
        (half[16 * 2 + 7] as i32 - full_at_7).abs() <= 12,
        "{half:?} {full:?}"
    );
}

#[test]
fn an_adjustment_blurs_the_stack_below() {
    let compositor = Compositor::new_headless();
    let filters = [blur(vv_core::FilterKind::BoxBlur, 2.0)];
    let out = compositor.render_layers(
        &[
            Layer::new(
                LayerContent::Solid(WHITE),
                Transform {
                    crop: [8.0, 0.0, 0.0, 0.0],
                    ..Transform::default()
                },
            ),
            adjustment(Transform::default(), 1.0, &filters),
        ],
        OutputFrame::exact(16, 4),
    );
    let row: Vec<u8> = out.as_chunks::<4>().0[16..32]
        .iter()
        .map(|px| px[0])
        .collect();
    assert!(row[0] <= 2 && row[15] >= 253, "{row:?}");
    assert!(row[7] > 50 && row[8] < 205, "{row:?}");
}

fn rect_mask(center: [f32; 2], size: [f32; 2]) -> vv_core::MaskValue {
    vv_core::MaskValue {
        shape: vv_core::MaskShape::Rectangle,
        invert: false,
        mode: vv_core::MaskMode::Add,
        center,
        size,
        rotation: 0.0,
        roundness: 0.0,
        feather: 0.0,
        expansion: 0.0,
        opacity: 1.0,
        polygon: Vec::new(),
    }
}

/// A red solid over the black clear, masked; 32x16 so that pixel `(x, y)`
/// is the layer point `(x + 0.5 - 16, 8 - y - 0.5)`.
fn render_masked_red(masks: &[vv_core::MaskValue], transform: Transform) -> Vec<[u8; 4]> {
    let compositor = Compositor::new_headless();
    let out = compositor.render_layers(
        &[Layer {
            masks,
            ..Layer::new(LayerContent::Solid(RED), transform)
        }],
        OutputFrame::exact(32, 16),
    );
    out.as_chunks::<4>().0.to_vec()
}

fn at(pixels: &[[u8; 4]], x: usize, y: usize) -> [u8; 4] {
    pixels[y * 32 + x]
}

#[test]
fn a_rectangle_mask_shows_the_layer_only_inside_it() {
    let pixels = render_masked_red(&[rect_mask([0.0, 0.0], [16.0, 8.0])], Transform::default());
    assert_close_rgba(at(&pixels, 16, 8), [255, 0, 0, 255]);
    assert_close_rgba(at(&pixels, 9, 5), [255, 0, 0, 255]);
    assert_close_rgba(at(&pixels, 6, 8), [0, 0, 0, 255]);
    assert_close_rgba(at(&pixels, 16, 2), [0, 0, 0, 255]);
}

#[test]
fn the_mask_center_is_in_layer_pixels_with_y_up() {
    let pixels = render_masked_red(&[rect_mask([8.0, 4.0], [4.0, 4.0])], Transform::default());
    assert_close_rgba(at(&pixels, 24, 4), [255, 0, 0, 255]);
    assert_close_rgba(at(&pixels, 24, 12), [0, 0, 0, 255]);
    assert_close_rgba(at(&pixels, 8, 4), [0, 0, 0, 255]);
}

#[test]
fn the_mask_moves_with_the_layer() {
    let moved = Transform {
        position: [8.0, 0.0],
        ..Transform::default()
    };
    let pixels = render_masked_red(&[rect_mask([0.0, 0.0], [4.0, 4.0])], moved);
    assert_close_rgba(at(&pixels, 24, 8), [255, 0, 0, 255]);
    assert_close_rgba(at(&pixels, 16, 8), [0, 0, 0, 255]);
}

#[test]
fn an_inverted_mask_shows_the_layer_outside_it() {
    let mask = vv_core::MaskValue {
        invert: true,
        ..rect_mask([0.0, 0.0], [16.0, 8.0])
    };
    let pixels = render_masked_red(&[mask], Transform::default());
    assert_close_rgba(at(&pixels, 16, 8), [0, 0, 0, 255]);
    assert_close_rgba(at(&pixels, 2, 1), [255, 0, 0, 255]);
}

#[test]
fn an_ellipse_mask_leaves_out_the_corners_of_its_box() {
    let mask = vv_core::MaskValue {
        shape: vv_core::MaskShape::Ellipse,
        ..rect_mask([0.0, 0.0], [32.0, 16.0])
    };
    let pixels = render_masked_red(&[mask], Transform::default());
    assert_close_rgba(at(&pixels, 16, 8), [255, 0, 0, 255]);
    assert_close_rgba(at(&pixels, 2, 8), [255, 0, 0, 255]);
    assert_close_rgba(at(&pixels, 1, 1), [0, 0, 0, 255]);
}

#[test]
fn a_rotated_rectangle_mask_turns_clockwise() {
    let mask = vv_core::MaskValue {
        rotation: 90.0,
        ..rect_mask([0.0, 0.0], [24.0, 4.0])
    };
    let pixels = render_masked_red(&[mask], Transform::default());
    assert_close_rgba(at(&pixels, 16, 2), [255, 0, 0, 255]);
    assert_close_rgba(at(&pixels, 6, 8), [0, 0, 0, 255]);
}

#[test]
fn a_path_mask_fills_its_polygon() {
    // Triangle pointing up, base along the bottom half.
    let mask = vv_core::MaskValue {
        shape: vv_core::MaskShape::Path,
        polygon: vec![[-12.0, -6.0], [12.0, -6.0], [0.0, 6.0]],
        ..rect_mask([0.0, 0.0], [0.0, 0.0])
    };
    let pixels = render_masked_red(&[mask], Transform::default());
    assert_close_rgba(at(&pixels, 16, 10), [255, 0, 0, 255]);
    assert_close_rgba(at(&pixels, 6, 3), [0, 0, 0, 255]);
    assert_close_rgba(at(&pixels, 26, 3), [0, 0, 0, 255]);
}

#[test]
fn feather_ramps_the_coverage_across_the_outline() {
    let mask = vv_core::MaskValue {
        feather: 8.0,
        ..rect_mask([0.0, 0.0], [16.0, 64.0])
    };
    let pixels = render_masked_red(&[mask], Transform::default());
    let red = |x| at(&pixels, x, 8)[0] as i32;
    // Outline at x = 8 (pixel 24, center 24.5 → distance 0.5).
    assert!(
        (red(24) - 128).abs() < 40,
        "about half on the edge: {}",
        red(24)
    );
    assert!(red(18) > 250 && red(30) < 5);
    assert!(red(22) > red(24) && red(24) > red(26));
}

#[test]
fn a_subtract_mask_cuts_a_hole_in_the_one_above() {
    let hole = vv_core::MaskValue {
        mode: vv_core::MaskMode::Subtract,
        ..rect_mask([0.0, 0.0], [8.0, 4.0])
    };
    let pixels = render_masked_red(
        &[rect_mask([0.0, 0.0], [24.0, 12.0]), hole],
        Transform::default(),
    );
    assert_close_rgba(at(&pixels, 16, 8), [0, 0, 0, 255]);
    assert_close_rgba(at(&pixels, 8, 8), [255, 0, 0, 255]);
    assert_close_rgba(at(&pixels, 1, 1), [0, 0, 0, 255]);
}

#[test]
fn an_intersect_mask_keeps_only_the_overlap() {
    let second = vv_core::MaskValue {
        mode: vv_core::MaskMode::Intersect,
        ..rect_mask([8.0, 0.0], [16.0, 16.0])
    };
    let pixels = render_masked_red(
        &[rect_mask([0.0, 0.0], [16.0, 16.0]), second],
        Transform::default(),
    );
    assert_close_rgba(at(&pixels, 20, 8), [255, 0, 0, 255]);
    assert_close_rgba(at(&pixels, 12, 8), [0, 0, 0, 255]);
    assert_close_rgba(at(&pixels, 28, 8), [0, 0, 0, 255]);
}

#[test]
fn a_masked_adjustment_processes_only_inside_the_mask() {
    let compositor = Compositor::new_headless();
    let darken = [vv_core::FilterValue {
        amount: -5.0,
        ..vv_core::FilterValue::new(vv_core::FilterKind::Exposure)
    }];
    let render = |invert: bool| {
        let masks = [vv_core::MaskValue {
            invert,
            ..rect_mask([0.0, 0.0], [16.0, 8.0])
        }];
        let out = compositor.render_layers(
            &[
                Layer::new(LayerContent::Solid(WHITE), Transform::default()),
                Layer {
                    masks: &masks,
                    ..adjustment(Transform::default(), 1.0, &darken)
                },
            ],
            OutputFrame::exact(32, 16),
        );
        out.as_chunks::<4>().0.to_vec()
    };
    let inside = render(false);
    assert!(at(&inside, 16, 8)[0] < 128, "darkened inside");
    assert_close_rgba(at(&inside, 2, 1), [255, 255, 255, 255]);
    let outside = render(true);
    assert_close_rgba(at(&outside, 16, 8), [255, 255, 255, 255]);
    assert!(at(&outside, 2, 1)[0] < 128, "darkened outside");
}

#[test]
fn a_masked_adjustment_blurs_only_inside_the_mask() {
    let compositor = Compositor::new_headless();
    let blur = [vv_core::FilterValue {
        radius: 6.0,
        ..vv_core::FilterValue::new(vv_core::FilterKind::BoxBlur)
    }];
    let masks = [rect_mask([-8.0, 0.0], [16.0, 16.0])];
    // Left half red, right half blue: the blur would mix them at the seam.
    let out = compositor.render_layers(
        &[
            Layer::new(LayerContent::Solid(BLUE), Transform::default()),
            Layer::new(
                LayerContent::Solid(RED),
                Transform {
                    crop: [0.0, 0.0, 16.0, 0.0],
                    ..Transform::default()
                },
            ),
            Layer {
                masks: &masks,
                ..adjustment(Transform::default(), 1.0, &blur)
            },
        ],
        OutputFrame::exact(32, 16),
    );
    let pixels = out.as_chunks::<4>().0;
    let left_of_seam = at(pixels, 14, 8);
    assert!(left_of_seam[2] > 30, "blurred inside: {left_of_seam:?}");
    assert_close_rgba(at(pixels, 17, 8), [0, 0, 255, 255]);
}

fn exposure(stops: f32) -> [vv_core::FilterValue; 1] {
    [vv_core::FilterValue {
        amount: stops,
        ..vv_core::FilterValue::new(vv_core::FilterKind::Exposure)
    }]
}

/// 256x4, Y = x on every row (neutral chroma, full range).
fn gradient_frame() -> OwnedYuvFrame {
    let mut frame = solid_frame(256, 4, 0, 128, 128, ColorMatrix::Bt709, true);
    for row in frame.y.chunks_mut(256) {
        for (x, y) in row.iter_mut().enumerate() {
            *y = x as u8;
        }
    }
    frame
}

/// The green channel of the first row of the gradient, under
/// Exposure `down` then an adjustment with Exposure `up`.
fn render_pushed_gradient(compositor: &Compositor, down: f32, up: f32) -> Vec<u8> {
    let frame = gradient_frame();
    let (down, up) = (exposure(down), exposure(up));
    let out = compositor.render_layers(
        &[
            Layer {
                filters: &down,
                ..Layer::new(
                    LayerContent::Video {
                        frame: frame.as_yuv_frame(),
                        source_size: (256, 4),
                    },
                    Transform::default(),
                )
            },
            adjustment(Transform::default(), 1.0, &up),
        ],
        OutputFrame::exact(256, 4),
    );
    out.as_chunks::<4>().0[..256]
        .iter()
        .map(|px| px[1])
        .collect()
}

/// Exposure −6 then +6 squeezes the gradient into about 40 levels in
/// between: with 8-bit intermediates it would come back banded, each pixel
/// up to 3 levels off.
#[test]
fn a_chain_of_passes_keeps_the_precision_of_the_gradient() {
    let compositor = Compositor::new_headless();
    let reference = render_pushed_gradient(&compositor, 0.0, 0.0);
    let pushed = render_pushed_gradient(&compositor, -6.0, 6.0);
    let levels = |row: &[u8]| row.iter().collect::<std::collections::BTreeSet<_>>().len();
    assert!(
        levels(&pushed) + 10 >= levels(&reference),
        "{} levels out of {}",
        levels(&pushed),
        levels(&reference)
    );
    let worst = reference
        .iter()
        .zip(&pushed)
        .map(|(a, b)| a.abs_diff(*b))
        .max()
        .unwrap();
    assert!(worst <= 2, "{reference:?}\n{pushed:?}");
}

#[test]
fn the_dither_is_the_same_on_every_render() {
    let compositor = Compositor::new_headless();
    assert_eq!(
        render_pushed_gradient(&compositor, -6.0, 6.0),
        render_pushed_gradient(&compositor, -6.0, 6.0)
    );
    let frame = gradient_frame();
    let i420 = || {
        compositor.render_layers_i420(
            &[Layer::new(
                LayerContent::Video {
                    frame: frame.as_yuv_frame(),
                    source_size: (256, 4),
                },
                Transform::default(),
            )],
            OutputFrame::exact(256, 4),
        )
    };
    assert_eq!(i420(), i420());
}

/// Between two levels the dither spreads the pixels over both, in the
/// proportion that keeps the mean; on a level it leaves them alone.
#[test]
fn the_dither_keeps_the_mean_of_a_flat_color() {
    let compositor = Compositor::new_headless();
    // Exact in f16, but not on an 8-bit level; then one on a level.
    for v in [0.5f32, 0.25, 0.3125, 0.78125, 64.0 / 255.0] {
        let level = v * 255.0;
        let out = compositor.render_layers(
            &[Layer::new(
                LayerContent::Solid(vv_core::Rgba::from([v, v, v, 1.0])),
                Transform::default(),
            )],
            OutputFrame::exact(64, 64),
        );
        let pixels = out.as_chunks::<4>().0;
        let mean = pixels.iter().map(|px| px[0] as f32).sum::<f32>() / pixels.len() as f32;
        assert!((mean - level).abs() < 0.05, "{level}: mean {mean}");
        assert!(
            pixels.iter().all(|px| (px[0] as f32 - level).abs() <= 1.5),
            "{level}: no wider than the triangular noise"
        );
        assert!(
            pixels.iter().all(|px| px[3] == 255),
            "alpha is not dithered"
        );
    }
}

#[test]
fn float_work_needs_rendering_blending_and_filtering() {
    use wgpu::{TextureFormatFeatureFlags as Flags, TextureUsages as Usages};
    let features = |allowed_usages, flags| wgpu::TextureFormatFeatures {
        allowed_usages,
        flags,
    };
    let all = Flags::BLENDABLE | Flags::FILTERABLE;
    let usages = Usages::RENDER_ATTACHMENT | Usages::TEXTURE_BINDING;
    assert!(float_work_supported(features(usages, all)));
    assert!(!float_work_supported(features(
        Usages::TEXTURE_BINDING,
        all
    )));
    assert!(!float_work_supported(features(usages, Flags::FILTERABLE)));
    assert!(!float_work_supported(features(usages, Flags::BLENDABLE)));
}

#[test]
fn the_work_format_follows_the_precision_and_falls_back_to_8_bits() {
    use ProcessingPrecision::*;
    assert_eq!(work_format(High, true), PRECISE_WORK_FORMAT);
    assert_eq!(work_format(High, false), OUTPUT_FORMAT);
    assert_eq!(work_format(Standard, true), OUTPUT_FORMAT);
}

#[test]
fn standard_precision_bands_the_chain_that_high_keeps_smooth() {
    let mut compositor = Compositor::new_headless_with_precision(ProcessingPrecision::Standard);
    let reference = render_pushed_gradient(&compositor, 0.0, 0.0);
    let levels = |row: &[u8]| row.iter().collect::<std::collections::BTreeSet<_>>().len();
    assert!(levels(&render_pushed_gradient(&compositor, -6.0, 6.0)) < levels(&reference) / 2);

    compositor.set_precision(ProcessingPrecision::High);
    let reference = render_pushed_gradient(&compositor, 0.0, 0.0);
    assert!(levels(&render_pushed_gradient(&compositor, -6.0, 6.0)) + 10 >= levels(&reference));
}

/// The basic paths in 8 bits too: clear, solid, blend, adjustment, I420.
#[test]
fn standard_precision_composes_like_high() {
    let mut compositor = Compositor::new_headless_with_precision(ProcessingPrecision::Standard);
    let layers = [
        Layer::new(LayerContent::Solid(RED), Transform::default()),
        Layer {
            blend: BlendMode::Screen,
            ..Layer::new(
                LayerContent::Solid(BLUE),
                Transform {
                    crop: [8.0, 0.0, 0.0, 0.0],
                    ..Transform::default()
                },
            )
        },
        adjustment(Transform::default(), 0.5, BLACK_AND_WHITE),
    ];
    let output = OutputFrame::exact(16, 16);
    let standard = (
        compositor.render_layers(&layers, output),
        compositor.render_layers_i420(&layers, output),
    );
    compositor.set_precision(ProcessingPrecision::High);
    let high = (
        compositor.render_layers(&layers, output),
        compositor.render_layers_i420(&layers, output),
    );
    for (a, b) in [(&standard.0, &high.0), (&standard.1, &high.1)] {
        assert_eq!(a.len(), b.len());
        assert!(
            a.iter().zip(b).all(|(a, b)| a.abs_diff(*b) <= 2),
            "{a:?}\n{b:?}"
        );
    }
}

fn render_graded(compositor: &Compositor, color: [f32; 3], grade: vv_core::GradeValue) -> [u8; 4] {
    let filters = [vv_core::FilterValue {
        grade,
        ..vv_core::FilterValue::new(vv_core::FilterKind::ColorCorrection)
    }];
    let out = compositor.render_layers(
        &[Layer {
            filters: &filters,
            ..Layer::new(
                LayerContent::Solid(vv_core::Rgba::from([color[0], color[1], color[2], 1.0])),
                Transform::default(),
            )
        }],
        OutputFrame::exact(4, 4),
    );
    out.as_chunks::<4>().0[0]
}

fn grade_with(params: &[(vv_core::GradeParam, f32)]) -> vv_core::GradeValue {
    let mut grade = vv_core::GradeValue::NEUTRAL;
    for (param, value) in params {
        grade.set(*param, *value);
    }
    grade
}

#[test]
fn the_color_correction_matches_its_reference_in_both_precisions() {
    use vv_core::GradeParam::*;
    let grades = [
        grade_with(&[]),
        grade_with(&[(ShadowsX, 0.7), (ShadowsY, -0.3), (ShadowsLuma, 0.2)]),
        grade_with(&[(MidtonesY, 0.8), (MidtonesSat, 1.6), (LowRange, 0.2)]),
        grade_with(&[
            (HighlightsX, -0.5),
            (HighlightsLuma, -0.3),
            (HighRange, 0.8),
        ]),
        grade_with(&[(OffsetX, 0.3), (OffsetLuma, -0.1), (Saturation, 0.4)]),
        // The range edges: no midtones, the full span, crossed ranges.
        grade_with(&[
            (LowRange, 0.5),
            (HighRange, 0.5),
            (ShadowsLuma, 0.2),
            (HighlightsX, 0.5),
        ]),
        grade_with(&[
            (LowRange, 0.0),
            (HighRange, 1.0),
            (MidtonesLuma, 0.2),
            (ShadowsX, 0.5),
        ]),
        grade_with(&[
            (LowRange, 0.7),
            (HighRange, 0.3),
            (ShadowsY, 0.6),
            (HighlightsLuma, -0.2),
        ]),
    ];
    let colors = [
        [0.05, 0.08, 0.1],
        [0.5, 0.25, 0.75],
        [0.9, 0.85, 0.7],
        [0.3, 0.6, 0.2],
        [0.5, 0.5, 0.5],
        [0.7, 0.7, 0.7],
    ];
    for precision in [
        vv_core::ProcessingPrecision::Standard,
        vv_core::ProcessingPrecision::High,
    ] {
        let compositor = Compositor::new_headless_with_precision(precision);
        for grade in &grades {
            for color in colors {
                let got = render_graded(&compositor, color, *grade);
                let expected =
                    vv_core::apply_grade(color, grade).map(|c| (c * 255.0).round() as u8);
                assert!(
                    (0..3).all(|i| got[i].abs_diff(expected[i]) <= 2),
                    "{precision:?} {color:?} {grade:?}: {got:?} vs {expected:?}"
                );
            }
        }
    }
}

#[test]
fn a_neutral_color_correction_changes_nothing() {
    let compositor = Compositor::new_headless();
    for color in [[0.0, 0.0, 0.0], [1.0, 1.0, 1.0], [0.2, 0.5, 0.9]] {
        let got = render_graded(&compositor, color, vv_core::GradeValue::NEUTRAL);
        let expected = color.map(|c| (c * 255.0).round() as u8);
        assert!((0..3).all(|i| got[i].abs_diff(expected[i]) <= 1), "{got:?}");
    }
}

#[test]
fn the_shadows_wheel_lifts_the_shadows_and_leaves_the_highlights() {
    use vv_core::GradeParam::ShadowsLuma;
    let compositor = Compositor::new_headless();
    let lift = grade_with(&[(ShadowsLuma, 0.3)]);
    let dark = [0.1, 0.1, 0.1];
    let bright = [0.9, 0.9, 0.9];
    assert!(render_graded(&compositor, dark, lift)[1] > 26 + 30);
    assert!(render_graded(&compositor, bright, lift)[1].abs_diff(230) <= 1);
}

/// The range weights sum to 1: the same luminance on the three ranges is the
/// same as on the offset wheel.
#[test]
fn the_three_ranges_together_act_like_the_offset() {
    use vv_core::GradeParam::*;
    let compositor = Compositor::new_headless();
    let ranges = grade_with(&[
        (ShadowsLuma, 0.1),
        (MidtonesLuma, 0.1),
        (HighlightsLuma, 0.1),
    ]);
    let offset = grade_with(&[(OffsetLuma, 0.1)]);
    for color in [[0.1, 0.2, 0.15], [0.45, 0.5, 0.4], [0.7, 0.75, 0.8]] {
        let a = render_graded(&compositor, color, ranges);
        let b = render_graded(&compositor, color, offset);
        assert!((0..3).all(|i| a[i].abs_diff(b[i]) <= 1), "{a:?} vs {b:?}");
    }
}

#[test]
fn a_wheel_push_changes_the_hue_but_not_the_luma() {
    use vv_core::GradeParam::{MidtonesX, MidtonesY};
    let compositor = Compositor::new_headless();
    let grey = [0.5, 0.5, 0.5];
    let pushed = render_graded(
        &compositor,
        grey,
        grade_with(&[(MidtonesX, -0.3), (MidtonesY, 0.9)]),
    );
    let luma = vv_core::luma([0, 1, 2].map(|i| pushed[i] as f32));
    assert!((luma - 127.5).abs() <= 1.5, "{pushed:?}");
    assert!(pushed[0] > pushed[2] + 20, "towards red: {pushed:?}");
}

/// A blue cast over a whole gradient: once balanced, every range's mean
/// color is grey.
#[test]
fn auto_balance_removes_a_cast_from_the_render() {
    let compositor = Compositor::new_headless();
    let mut frame = gradient_frame();
    frame.u.fill(140);
    frame.v.fill(122);
    let render = |grade: vv_core::GradeValue| {
        let filters = [vv_core::FilterValue {
            grade,
            ..vv_core::FilterValue::new(vv_core::FilterKind::ColorCorrection)
        }];
        let out = compositor.render_layers(
            &[Layer {
                filters: &filters,
                ..Layer::new(
                    LayerContent::Video {
                        frame: frame.as_yuv_frame(),
                        source_size: (256, 4),
                    },
                    Transform::default(),
                )
            }],
            OutputFrame::exact(256, 4),
        );
        out.as_chunks::<4>()
            .0
            .iter()
            .map(|p| [p[0], p[1], p[2]].map(|c| c as f32 / 255.0))
            .collect::<Vec<_>>()
    };
    // Mean |Cb| + |Cr| of the unclipped pixels.
    let cast = |pixels: &[[f32; 3]]| {
        let chroma: Vec<f32> = pixels
            .iter()
            .filter(|p| p.iter().all(|c| *c > 0.02 && *c < 0.98))
            .map(|p| {
                let [cb, cr] = vv_core::cb_cr(*p);
                cb.abs() + cr.abs()
            })
            .collect();
        chroma.iter().sum::<f32>() / chroma.len() as f32
    };
    let before = render(vv_core::GradeValue::NEUTRAL);
    let mut grade = vv_core::auto_balance(&vv_core::GradeValue::NEUTRAL, before.iter().copied());
    grade = vv_core::auto_balance(&grade, render(grade).into_iter());
    let after = render(grade);
    assert!(cast(&before) > 0.04, "a visible cast: {}", cast(&before));
    assert!(
        cast(&after) < cast(&before) * 0.25,
        "{} -> {}",
        cast(&before),
        cast(&after)
    );
}

#[test]
fn a_drop_shadow_is_cast_under_the_layer_by_its_offset() {
    let compositor = Compositor::new_headless();
    let shadow = |radius| {
        [vv_core::FilterValue {
            radius,
            amount: 100.0,
            offset: [4.0, -4.0],
            ..vv_core::FilterValue::new(vv_core::FilterKind::DropShadow)
        }]
    };
    let render = |filters: &[vv_core::FilterValue]| {
        let out = compositor.render_layers(
            &[
                Layer::new(LayerContent::Solid(WHITE), Transform::default()),
                Layer {
                    filters,
                    ..Layer::new(
                        LayerContent::Solid(RED),
                        Transform {
                            zoom: [0.25, 0.25],
                            ..Transform::default()
                        },
                    )
                },
            ],
            OutputFrame::exact(32, 16),
        );
        out.as_chunks::<4>().0.to_vec()
    };
    // The red square covers x 12..20, y 6..10.
    let sharp = render(&shadow(0.0));
    assert_close_rgba(at(&sharp, 18, 9), [255, 0, 0, 255]);
    assert_close_rgba(at(&sharp, 22, 12), [0, 0, 0, 255]);
    assert_close_rgba(at(&sharp, 10, 12), [255, 255, 255, 255]);
    assert_close_rgba(at(&sharp, 25, 12), [255, 255, 255, 255]);

    let soft = render(&shadow(6.0));
    let edge = at(&soft, 25, 12);
    assert!(edge[0] < 250, "the blur spreads past the edge: {edge:?}");
}

#[test]
fn a_wide_blur_halves_its_texture_along_its_direction_only() {
    let compositor = Compositor::new_headless();
    let mut rec = compositor.recording();
    let source = compositor.scratch_texture(256, 64);
    let (blurred, space) = compositor.blurred(
        &mut rec,
        &source,
        WorkSpace::of_output(OutputFrame::exact(256, 64)),
        Blur {
            gaussian: true,
            radius: 100.0,
            direction: vv_core::BlurDirection::Horizontal,
        },
    );
    assert_eq!(space.size, [64, 64]);
    assert_eq!(space.texels(100.0, 0), 25.0);
    assert_eq!(space.texels(100.0, 1), 100.0);
    assert_eq!((blurred.width(), blurred.height()), (64, 64));
    compositor.submit(rec);
}

#[test]
fn a_wide_gaussian_blur_stays_a_symmetric_ramp() {
    let mut frame = solid_frame(256, 4, 0, 128, 128, ColorMatrix::Bt709, true);
    for row in frame.y.chunks_mut(256) {
        row[128..].fill(255);
    }
    let filters = [blur(vv_core::FilterKind::GaussianBlur, 90.0)];
    let out = Compositor::new_headless().render_layers(
        &[Layer {
            filters: &filters,
            ..Layer::new(
                LayerContent::Video {
                    frame: frame.as_yuv_frame(),
                    source_size: (256, 4),
                },
                Transform::default(),
            )
        }],
        OutputFrame::exact(256, 4),
    );
    let row: Vec<u8> = out.as_chunks::<4>().0[256..512]
        .iter()
        .map(|px| px[0])
        .collect();
    assert!(
        row.windows(2).all(|w| w[0] <= w[1].saturating_add(1)),
        "{row:?}"
    );
    assert!(row[100] > 10 && row[155] < 245, "the ramp is wide: {row:?}");
    assert!(
        (row[127] as i32 + row[128] as i32 - 255).abs() <= 6,
        "{row:?}"
    );
}

#[test]
fn a_shadowed_layer_keeps_its_blend_mode() {
    let filters = [vv_core::FilterValue {
        radius: 0.0,
        amount: 100.0,
        offset: [4.0, -4.0],
        ..vv_core::FilterValue::new(vv_core::FilterKind::DropShadow)
    }];
    let out = Compositor::new_headless().render_layers(
        &[
            Layer::new(LayerContent::Solid(WHITE), Transform::default()),
            Layer {
                filters: &filters,
                blend: BlendMode::Difference,
                ..Layer::new(
                    LayerContent::Solid(RED),
                    Transform {
                        zoom: [0.25, 0.25],
                        ..Transform::default()
                    },
                )
            },
        ],
        OutputFrame::exact(32, 16),
    );
    let pixels = out.as_chunks::<4>().0.to_vec();
    // The red square covers x 12..20, y 6..10; its shadow x 16..24, y 10..14.
    assert_close_rgba(at(&pixels, 13, 7), [0, 255, 255, 255]);
    assert_close_rgba(at(&pixels, 22, 12), [0, 0, 0, 255]);
    assert_close_rgba(at(&pixels, 5, 5), [255, 255, 255, 255]);
}

/// A red square of a quarter of a `size`x`size` frame, centered, over white,
/// casting a sharp shadow with no offset grown by `grow`.
fn render_grown_shadow(size: u32, grow: f32) -> Vec<[u8; 4]> {
    let filters = [vv_core::FilterValue {
        radius: 0.0,
        amount: 100.0,
        offset: [0.0, 0.0],
        grow,
        ..vv_core::FilterValue::new(vv_core::FilterKind::DropShadow)
    }];
    let out = Compositor::new_headless().render_layers(
        &[
            Layer::new(LayerContent::Solid(WHITE), Transform::default()),
            Layer {
                filters: &filters,
                ..Layer::new(
                    LayerContent::Solid(RED),
                    Transform {
                        zoom: [0.25, 0.25],
                        ..Transform::default()
                    },
                )
            },
        ],
        OutputFrame::exact(size, size),
    );
    out.as_chunks::<4>().0.to_vec()
}

fn at_in(pixels: &[[u8; 4]], width: usize, x: usize, y: usize) -> [u8; 4] {
    pixels[y * width + x]
}

#[test]
fn grow_thickens_the_shadow_by_its_radius_with_round_corners() {
    let pixels = render_grown_shadow(64, 4.0);
    let at = |x, y| at_in(&pixels, 64, x, y);
    // The square covers 24..40.
    assert_close_rgba(at(32, 32), [255, 0, 0, 255]);
    assert_close_rgba(at(43, 32), [0, 0, 0, 255]);
    assert_close_rgba(at(32, 20), [0, 0, 0, 255]);
    assert_close_rgba(at(45, 32), [255, 255, 255, 255]);
    assert_close_rgba(at(43, 43), [255, 255, 255, 255]);
}

#[test]
fn a_wide_grow_reaches_as_far_at_a_lower_resolution() {
    let pixels = render_grown_shadow(256, 40.0);
    let at = |x| at_in(&pixels, 256, x, 128)[0];
    // The square covers 96..160.
    assert!(at(190) < 30, "{}", at(190));
    assert!(at(210) > 225, "{}", at(210));
}

/// Full-range gray frame with blobs of several sizes, shifted right by `shift` pixels.
fn textured_frame(w: u32, h: u32, shift: f32) -> OwnedYuvFrame {
    let mut frame = solid_frame(w, h, 0, 128, 128, ColorMatrix::Bt709, true);
    let mut seed = 12345u32;
    let mut random = || {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        (seed >> 8) as f32 / (1u32 << 24) as f32
    };
    let blobs: Vec<[f32; 4]> = (0..60)
        .map(|_| {
            [
                random() * w as f32,
                random() * h as f32,
                3.0 + random() * w as f32 / 12.0,
                random() * 2.0 - 1.0,
            ]
        })
        .collect();
    for y in 0..h {
        for x in 0..w {
            let (fx, fy) = (x as f32 - shift, y as f32);
            let mut value = 128.0;
            for [bx, by, r, sign] in &blobs {
                value += 70.0 * sign * (-((fx - bx).powi(2) + (fy - by).powi(2)) / (r * r)).exp();
            }
            frame.y[(y * w + x) as usize] = value.clamp(0.0, 255.0) as u8;
        }
    }
    frame
}

fn video(frame: &OwnedYuvFrame) -> Layer<'_> {
    Layer::new(
        LayerContent::Video {
            frame: frame.as_yuv_frame(),
            source_size: (frame.width, frame.height),
        },
        Transform::default(),
    )
}

fn mean_red_error(a: &[u8], b: &[u8], w: usize, margin: usize) -> f32 {
    let h = a.len() / 4 / w;
    let mut sum = 0.0;
    let mut n = 0.0;
    for y in margin..h - margin {
        for x in margin..w - margin {
            let i = (y * w + x) * 4;
            sum += (a[i] as f32 - b[i] as f32).abs();
            n += 1.0;
        }
    }
    sum / n
}

/// Halfway through a Smooth Cut between a frame and the same frame shifted,
/// the picture sits at half the shift: much closer to it than a dissolve.
#[test]
fn a_smooth_cut_halfway_shows_the_motion_halfway() {
    let compositor = Compositor::new_headless();
    let (w, h) = (320, 192);
    let output = OutputFrame::exact(w, h);
    let (from, to, halfway) = (
        textured_frame(w, h, 0.0),
        textured_frame(w, h, 30.0),
        textured_frame(w, h, 15.0),
    );

    let morph =
        compositor.render_smooth_cut_to_owned_texture(&video(&from), &video(&to), 0.5, output);
    let morphed = compositor.render_layers(
        &[Layer::new(
            LayerContent::Texture {
                texture: &morph,
                source_size: (w, h),
            },
            Transform::default(),
        )],
        output,
    );
    let expected = compositor.render_layers(&[video(&halfway)], output);
    let dissolved = compositor.render_layers(
        &[
            video(&from),
            Layer {
                opacity: 0.5,
                ..video(&to)
            },
        ],
        output,
    );

    // Past the shift at the left edge the content exists in only one frame.
    const MARGIN: usize = 30;
    let morph_error = mean_red_error(&morphed, &expected, w as usize, MARGIN);
    let dissolve_error = mean_red_error(&dissolved, &expected, w as usize, MARGIN);
    assert!(
        morph_error < 1.0 && morph_error * 4.0 < dissolve_error,
        "morph error {morph_error}, dissolve error {dissolve_error}"
    );
}

/// RGBA of the center and of the corner of a 16x16 frame: blue below,
/// red cut out by `matte` above.
fn matted_red_over_blue(matte: &[Layer], mode: vv_core::MatteMode) -> ([u8; 4], [u8; 4]) {
    let compositor = Compositor::new_headless();
    let output = OutputFrame::exact(16, 16);
    let red = [Layer::new(LayerContent::Solid(RED), Transform::default())];
    let matted = compositor.render_matted_to_owned_texture(&red, matte, mode, output);
    let out = compositor.render_layers(
        &[
            Layer::new(LayerContent::Solid(BLUE), Transform::default()),
            Layer::new(
                LayerContent::Texture {
                    texture: &matted,
                    source_size: (16, 16),
                },
                Transform::default(),
            ),
        ],
        output,
    );
    let pixels = out.as_chunks::<4>().0;
    (pixels[8 * 16 + 8], pixels[0])
}

#[test]
fn an_alpha_matte_shows_the_layer_only_where_the_matte_is() {
    let half = Transform {
        zoom: [0.5, 0.5],
        ..Transform::default()
    };
    // Black: the alpha matte ignores the color.
    let matte = [Layer::new(LayerContent::Solid(vv_core::Rgba::BLACK), half)];
    let (center, corner) = matted_red_over_blue(&matte, vv_core::MatteMode::Alpha);
    assert_close_rgba(center, [255, 0, 0, 255]);
    assert_close_rgba(corner, [0, 0, 255, 255]);
    let (center, corner) = matted_red_over_blue(&matte, vv_core::MatteMode::AlphaInverted);
    assert_close_rgba(center, [0, 0, 255, 255]);
    assert_close_rgba(corner, [255, 0, 0, 255]);
}

#[test]
fn a_luma_matte_shows_the_layer_by_the_brightness_of_the_matte() {
    let solid = |color| [Layer::new(LayerContent::Solid(color), Transform::default())];
    let (white, _) = matted_red_over_blue(&solid(WHITE), vv_core::MatteMode::Luma);
    assert_close_rgba(white, [255, 0, 0, 255]);
    let (black, _) = matted_red_over_blue(&solid(vv_core::Rgba::BLACK), vv_core::MatteMode::Luma);
    assert_close_rgba(black, [0, 0, 255, 255]);
    let (inverted, _) = matted_red_over_blue(
        &solid(vv_core::Rgba::BLACK),
        vv_core::MatteMode::LumaInverted,
    );
    assert_close_rgba(inverted, [255, 0, 0, 255]);
    let gray = vv_core::Rgba {
        r: 0.5,
        g: 0.5,
        b: 0.5,
        a: 1.0,
    };
    let (half, _) = matted_red_over_blue(&solid(gray), vv_core::MatteMode::Luma);
    assert!(
        (40..215).contains(&half[0]) && (40..215).contains(&half[2]),
        "gray mixes the two: {half:?}"
    );
}

#[test]
fn an_empty_matte_hides_the_layer() {
    let (center, _) = matted_red_over_blue(&[], vv_core::MatteMode::Alpha);
    assert_close_rgba(center, [0, 0, 255, 255]);
}

/// `layer` keyed with `key` over an opaque blue layer: the first pixel.
fn keyed_over_blue(
    compositor: &Compositor,
    layer: vv_core::Rgba,
    key: vv_core::FilterValue,
) -> [u8; 4] {
    let filters = [key];
    let out = compositor.render_layers(
        &[
            Layer::new(LayerContent::Solid(BLUE), Transform::default()),
            Layer {
                filters: &filters,
                ..Layer::new(LayerContent::Solid(layer), Transform::default())
            },
        ],
        OutputFrame::exact(4, 4),
    );
    out.as_chunks::<4>().0[0]
}

fn chroma_key(key: vv_core::Rgba) -> vv_core::FilterValue {
    vv_core::FilterValue {
        color: key,
        ..vv_core::FilterValue::new(vv_core::FilterKind::ChromaKey)
    }
}

#[test]
fn the_chroma_key_removes_its_color_and_keeps_the_others() {
    let compositor = Compositor::new_headless();
    let screen = vv_core::Rgba::from_hex("#00B140").unwrap();
    let darker_screen = vv_core::Rgba::from_hex("#008A32").unwrap();
    let key = chroma_key(screen);
    assert_close_rgba(keyed_over_blue(&compositor, screen, key), [0, 0, 255, 255]);
    assert_close_rgba(
        keyed_over_blue(&compositor, darker_screen, key),
        [0, 0, 255, 255],
    );
    assert_close_rgba(keyed_over_blue(&compositor, RED, key), [255, 0, 0, 255]);
    let skin = vv_core::Rgba::from_hex("#E0B090").unwrap();
    assert_close_rgba(
        keyed_over_blue(&compositor, skin, key),
        [0xE0, 0xB0, 0x90, 255],
    );
}

/// Each pass picks its pipeline from its own filters: the key works on both
/// sides of a blur, and between two of them.
#[test]
fn the_chroma_key_is_applied_wherever_it_sits_around_blurs() {
    let compositor = Compositor::new_headless();
    let green = vv_core::Rgba::from_hex("#00FF00").unwrap();
    let frame = solid_frame(16, 16, 182, 30, 12, ColorMatrix::Bt709, false);
    let soften = blur(vv_core::FilterKind::GaussianBlur, 2.0);
    let key = chroma_key(green);
    for filters in [
        vec![key, soften],
        vec![soften, key],
        vec![soften, key, soften],
    ] {
        let out = compositor.render_layers(
            &[
                Layer::new(LayerContent::Solid(BLUE), Transform::default()),
                Layer {
                    filters: &filters,
                    ..Layer::new(
                        LayerContent::Video {
                            frame: frame.as_yuv_frame(),
                            source_size: (16, 16),
                        },
                        Transform::default(),
                    )
                },
            ],
            OutputFrame::exact(16, 16),
        );
        // The middle pixel, away from the soft edges of the blur.
        assert_close_rgba(out.as_chunks::<4>().0[8 * 16 + 8], [0, 0, 255, 255]);
    }
}

#[test]
fn the_chroma_key_softness_leaves_a_partial_alpha_near_the_tolerance() {
    let compositor = Compositor::new_headless();
    let green = vv_core::Rgba::from_hex("#00FF00").unwrap();
    // Halfway between the key and grey, in chroma.
    let near = vv_core::Rgba::from_hex("#40C040").unwrap();
    let hard = vv_core::FilterValue {
        amount: 30.0,
        radius: 0.0,
        grow: 0.0,
        ..chroma_key(green)
    };
    let soft = vv_core::FilterValue {
        radius: 60.0,
        ..hard
    };
    let hard_pixel = keyed_over_blue(&compositor, near, hard);
    let soft_pixel = keyed_over_blue(&compositor, near, soft);
    assert_close_rgba(hard_pixel, [0x40, 0xC0, 0x40, 255]);
    assert!(
        soft_pixel[2] > 40 && soft_pixel[2] < 215,
        "partly see-through: {soft_pixel:?}"
    );
}

#[test]
fn the_chroma_key_spill_suppression_takes_the_key_hue_out_of_what_stays() {
    let compositor = Compositor::new_headless();
    let green = vv_core::Rgba::from_hex("#00FF00").unwrap();
    // Grey with a green cast, outside the tolerance.
    let tinted = vv_core::Rgba::from_hex("#80A080").unwrap();
    let key = |spill: f32| vv_core::FilterValue {
        amount: 10.0,
        radius: 0.0,
        grow: spill,
        ..chroma_key(green)
    };
    let kept = keyed_over_blue(&compositor, tinted, key(0.0));
    assert_close_rgba(kept, [0x80, 0xA0, 0x80, 255]);
    let despilled = keyed_over_blue(&compositor, tinted, key(100.0));
    assert!(
        despilled[0].abs_diff(despilled[1]) <= 3 && despilled[1].abs_diff(despilled[2]) <= 3,
        "neutral once the green is gone: {despilled:?}"
    );
}

#[test]
fn the_chroma_key_spill_suppression_reaches_a_green_cast_on_another_hue() {
    let compositor = Compositor::new_headless();
    let screen = vv_core::Rgba::from_hex("#00B140").unwrap();
    let key = |spill: f32| vv_core::FilterValue {
        grow: spill,
        ..chroma_key(screen)
    };
    // Skin with green spill: still orange, but green above red and blue's mean.
    let cast = vv_core::Rgba::from_hex("#C8C090").unwrap();
    let kept = keyed_over_blue(&compositor, cast, key(0.0));
    assert_close_rgba(kept, [0xC8, 0xC0, 0x90, 255]);
    let despilled = keyed_over_blue(&compositor, cast, key(100.0));
    assert!(
        despilled[0] as i16 - despilled[1] as i16 > 0x18 && despilled[1] < kept[1],
        "green pulled under red: {despilled:?}"
    );
    // Clean skin has no green to spare: untouched.
    let skin = vv_core::Rgba::from_hex("#E0B090").unwrap();
    assert_close_rgba(
        keyed_over_blue(&compositor, skin, key(100.0)),
        [0xE0, 0xB0, 0x90, 255],
    );
}

/// One-texel columns, black and white: detail only the native resolution keeps.
fn stripes_frame(w: u32, h: u32) -> OwnedYuvFrame {
    OwnedYuvFrame {
        y: (0..w * h)
            .map(|i| if (i % w).is_multiple_of(2) { 0 } else { 255 })
            .collect(),
        ..solid_frame(w, h, 0, 128, 128, ColorMatrix::Bt601, true)
    }
}

#[test]
fn a_zoomed_adjustment_keeps_the_detail_of_a_larger_source() {
    let compositor = Compositor::new_headless();
    let stripes = stripes_frame(64, 64);
    let video = |zoom: f32| {
        Layer::new(
            LayerContent::Video {
                frame: stripes.as_yuv_frame(),
                source_size: (64, 64),
            },
            Transform {
                zoom: [zoom, zoom],
                ..Transform::default()
            },
        )
    };
    let twice = Transform {
        zoom: [2.0, 2.0],
        ..Transform::default()
    };
    let output = OutputFrame::exact(16, 16);
    let direct = compositor.render_layers(&[video(4.0)], output);
    let nested = compositor.render_layers(
        &[
            video(1.0),
            adjustment(twice, 1.0, &[]),
            adjustment(twice, 1.0, &[]),
        ],
        output,
    );
    let (direct, nested) = (direct.as_chunks::<4>().0, nested.as_chunks::<4>().0);
    let row = 16 * 8;
    assert!(
        direct[row + 7][0].abs_diff(direct[row + 8][0]) > 200,
        "the stripes show"
    );
    for x in 0..16 {
        assert_close_rgba(nested[row + x], direct[row + x]);
    }
}

/// Folding the adjustment into the layers below must look like what it
/// replaces: the stack flattened at the output resolution, then drawn as a
/// plain layer with the adjustment's transform over the clear. Compared
/// where that reference changes by at most `smooth` between neighbours,
/// since sharp edges resample.
fn assert_folds_like_flattened(
    stack: &[Layer],
    transform: Transform,
    opacity: f32,
    filters: &[vv_core::FilterValue],
    tolerance: u8,
    smooth: u8,
) {
    let compositor = Compositor::new_headless();
    let output = OutputFrame::exact(64, 64);
    let texture = |texture| LayerContent::Texture {
        texture,
        source_size: (64, 64),
    };
    let flat = compositor.render_layers_to_owned_texture_transparent(stack, output);
    let black = vv_core::Rgba {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: 1.0,
    };
    let transformed = compositor.render_layers_to_owned_texture_transparent(
        &[
            Layer::new(LayerContent::Solid(black), Transform::default()),
            Layer {
                filters,
                ..Layer::new(texture(&flat), transform)
            },
        ],
        output,
    );
    let reference = compositor.render_layers(
        &[
            Layer::new(texture(&flat), Transform::default()),
            Layer {
                opacity,
                ..Layer::new(texture(&transformed), Transform::default())
            },
        ],
        output,
    );
    let mut layers: Vec<Layer> = stack.iter().map(|l| Layer { ..*l }).collect();
    layers.push(adjustment(transform, opacity, filters));
    let folded = compositor.render_layers(&layers, output);
    let (reference, folded) = (reference.as_chunks::<4>().0, folded.as_chunks::<4>().0);
    let within = |a: [u8; 4], b: [u8; 4], by: u8| a.iter().zip(b).all(|(x, y)| x.abs_diff(y) <= by);
    let mut compared = 0;
    for y in 1..63 {
        for x in 1..63 {
            let at = |dx: i32, dy: i32| reference[((y + dy) * 64 + x + dx) as usize];
            if (-1..=1).all(|dy| (-1..=1).all(|dx| within(at(dx, dy), at(0, 0), smooth))) {
                compared += 1;
                let (r, f) = (at(0, 0), folded[(y * 64 + x) as usize]);
                assert!(
                    within(r, f, tolerance),
                    "({x}, {y}): flattened {r:?}, folded {f:?}"
                );
            }
        }
    }
    assert!(compared > 64 * 64 / 3, "only {compared} smooth pixels");
}

fn red_box(crop: [f32; 4]) -> Layer<'static> {
    Layer::new(
        LayerContent::Solid(RED),
        Transform {
            crop,
            ..Transform::default()
        },
    )
}

const TILTED: Transform = Transform {
    crop: [0.0; 4],
    crop_softness: 0.0,
    zoom: [1.5, 1.2],
    position: [5.0, -3.0],
    rotation: 30.0,
    anchor: [4.0, 2.0],
    flip: [true, false],
    opacity: 100.0,
};

#[test]
fn a_folded_adjustment_moves_scales_rotates_and_flips_like_the_flattened_stack() {
    let masks = [rect_mask([-4.0, 4.0], [20.0, 12.0])];
    assert_folds_like_flattened(
        &[
            Layer::new(LayerContent::Solid(BLUE), Transform::default()),
            Layer {
                masks: &masks,
                ..red_box([8.0, 8.0, 24.0, 24.0])
            },
            Layer {
                blend: BlendMode::Multiply,
                ..Layer::new(
                    LayerContent::Solid(WHITE),
                    Transform {
                        crop: [30.0, 30.0, 4.0, 4.0],
                        ..Transform::default()
                    },
                )
            },
        ],
        TILTED,
        1.0,
        &[],
        3,
        3,
    );
}

#[test]
fn a_folded_adjustment_hides_what_lies_outside_the_frame() {
    assert_folds_like_flattened(
        &[Layer::new(
            LayerContent::Solid(RED),
            Transform {
                position: [40.0, 0.0],
                ..Transform::default()
            },
        )],
        Transform {
            zoom: [0.5, 0.5],
            crop: [4.0, 0.0, 0.0, 6.0],
            crop_softness: -6.0,
            ..Transform::default()
        },
        1.0,
        &[],
        3,
        3,
    );
}

#[test]
fn a_folded_adjustment_turns_the_shadows_below_with_it() {
    let shadow = [vv_core::FilterValue {
        radius: 0.0,
        amount: 100.0,
        offset: [6.0, -4.0],
        ..vv_core::FilterValue::new(vv_core::FilterKind::DropShadow)
    }];
    assert_folds_like_flattened(
        &[
            Layer::new(LayerContent::Solid(BLUE), Transform::default()),
            Layer {
                filters: &shadow,
                ..red_box([20.0, 20.0, 20.0, 20.0])
            },
        ],
        TILTED,
        1.0,
        &[],
        3,
        3,
    );
}

#[test]
fn a_zoomed_adjustment_blurs_and_mixes_like_the_flattened_stack() {
    let blur = [vv_core::FilterValue {
        radius: 3.0,
        ..vv_core::FilterValue::new(vv_core::FilterKind::GaussianBlur)
    }];
    let zoom = Transform {
        zoom: [2.0, 2.0],
        ..Transform::default()
    };
    let stack = [
        Layer::new(LayerContent::Solid(BLUE), Transform::default()),
        red_box([16.0, 16.0, 16.0, 16.0]),
    ];
    assert_folds_like_flattened(&stack, zoom, 1.0, &blur, 6, 60);
    assert_folds_like_flattened(&stack, zoom, 0.5, BLACK_AND_WHITE, 3, 3);
}

#[test]
fn a_folded_adjustment_shows_shadows_cast_from_outside_the_frame() {
    let shadow = [vv_core::FilterValue {
        radius: 0.0,
        amount: 100.0,
        offset: [20.0, -20.0],
        ..vv_core::FilterValue::new(vv_core::FilterKind::DropShadow)
    }];
    assert_folds_like_flattened(
        &[
            Layer::new(LayerContent::Solid(BLUE), Transform::default()),
            Layer {
                filters: &shadow,
                ..red_box([0.0, 0.0, 52.0, 52.0])
            },
        ],
        Transform {
            zoom: [2.0, 2.0],
            ..Transform::default()
        },
        1.0,
        &[],
        3,
        3,
    );
}

#[test]
fn a_blurring_adjustment_below_a_folded_one_blurs_its_whole_frame() {
    let blur = [vv_core::FilterValue {
        radius: 4.0,
        ..vv_core::FilterValue::new(vv_core::FilterKind::GaussianBlur)
    }];
    assert_folds_like_flattened(
        &[
            Layer::new(LayerContent::Solid(BLUE), Transform::default()),
            red_box([0.0, 0.0, 40.0, 40.0]),
            adjustment(Transform::default(), 1.0, &blur),
        ],
        Transform {
            zoom: [2.0, 2.0],
            ..Transform::default()
        },
        1.0,
        &[],
        6,
        60,
    );
}

#[test]
fn a_title_under_a_zoomed_adjustment_is_rasterized_larger() {
    let compositor = Compositor::new_headless();
    let output = OutputFrame::exact(160, 90);
    let zoomed = |zoom: f32| {
        output.through(&Transform {
            zoom: [zoom, zoom],
            ..Transform::default()
        })
    };
    assert_eq!(compositor.title_raster_size(output), (160, 90));
    assert_eq!(compositor.title_raster_size(zoomed(1.9)), (320, 180));
    assert_eq!(compositor.title_raster_size(zoomed(0.5)), (160, 90));
    assert_eq!(compositor.title_raster_size(zoomed(10.0)), (640, 360));
    let stretched = output.through(&Transform {
        zoom: [4.0, 0.25],
        ..Transform::default()
    });
    assert_eq!(compositor.title_raster_size(stretched), (640, 360));
    let squash = |output: OutputFrame, x: f32| {
        output.through(&Transform {
            zoom: [x, 0.125],
            ..Transform::default()
        })
    };
    let nested = squash(squash(squash(squash(output, 2.0), 1.0), 1.0), 1.0);
    assert_eq!(compositor.title_raster_size(nested), (320, 180));
}

#[test]
fn a_blur_below_folded_adjustments_charges_each_fold_once() {
    let compositor = Compositor::new_headless();
    let output = OutputFrame::exact(64, 64);
    let blur = [vv_core::FilterValue {
        radius: 4.0,
        ..vv_core::FilterValue::new(vv_core::FilterKind::GaussianBlur)
    }];
    let zoom = Transform {
        zoom: [1.2, 1.2],
        ..Transform::default()
    };
    let layers = [
        Layer::new(LayerContent::Solid(BLUE), Transform::default()),
        red_box([16.0, 16.0, 16.0, 16.0]),
        adjustment(Transform::default(), 1.0, &blur),
        adjustment(zoom, 1.0, &[]),
        adjustment(zoom, 1.0, &[]),
        adjustment(zoom, 1.0, &[]),
    ];
    let render = |limit| {
        FOLD_LIMIT.set(limit);
        FOLDS_DONE.set(0);
        let frame = compositor.render_layers(&layers, output);
        FOLD_LIMIT.set(MAX_FOLDS);
        (frame, FOLDS_DONE.get())
    };
    let (unbounded, folds) = render(u32::MAX);
    assert_eq!(folds, 3);
    let (exact, _) = render(3);
    assert!(exact == unbounded, "a budget of 3 folds all 3");
}

#[test]
fn a_blurred_title_under_a_zoomed_adjustment_is_rasterized_larger_too() {
    let compositor = Compositor::new_headless();
    let title = vv_core::TitleParams {
        content: vv_core::Keyframed::constant("II".into()),
        color: RED,
        size: 20.0,
        ..Default::default()
    };
    let faint_blur = [vv_core::FilterValue {
        radius: 0.5,
        ..vv_core::FilterValue::new(vv_core::FilterKind::GaussianBlur)
    }];
    let zoom = Transform {
        zoom: [3.0, 3.0],
        ..Transform::default()
    };
    let render = |filters| {
        compositor.render_layers(
            &[
                Layer {
                    filters,
                    ..Layer::new(LayerContent::Text(&title), Transform::default())
                },
                adjustment(zoom, 1.0, &[]),
            ],
            OutputFrame::exact(160, 90),
        )
    };
    let (sharp, blurred) = (render(&[]), render(&faint_blur));
    let error = sharp
        .iter()
        .zip(&blurred)
        .map(|(a, b)| u32::from(a.abs_diff(*b)))
        .sum::<u32>() as f64
        / sharp.len() as f64;
    // 0.77 from a raster at the output size.
    assert!(error < 0.4, "mean difference {error}");
}

#[test]
fn partial_adjustments_past_the_fold_budget_look_as_if_folded() {
    let compositor = Compositor::new_headless();
    let output = OutputFrame::exact(64, 64);
    let tilted = |i: u8| Transform {
        zoom: [1.1, 1.1],
        rotation: 5.0 * f32::from(i),
        ..Transform::default()
    };
    let mut layers = vec![
        Layer::new(LayerContent::Solid(BLUE), Transform::default()),
        red_box([16.0, 16.0, 16.0, 16.0]),
    ];
    layers.extend((0..6).map(|i| adjustment(tilted(i), 0.5, &[])));
    let render = |limit| {
        FOLD_LIMIT.set(limit);
        FOLDS_DONE.set(0);
        let frame = compositor.render_layers(&layers, output);
        FOLD_LIMIT.set(MAX_FOLDS);
        (frame, FOLDS_DONE.get())
    };
    let (unbounded, all_folds) = render(u32::MAX);
    let (bounded, folds) = render(4);
    assert_eq!(all_folds, 63, "each partial one recomposes all below it");
    assert!(folds <= 4, "{folds} folds");
    let (unbounded, bounded) = (unbounded.as_chunks::<4>().0, bounded.as_chunks::<4>().0);
    let within = |a: [u8; 4], b: [u8; 4], by: u8| a.iter().zip(b).all(|(x, y)| x.abs_diff(y) <= by);
    let mut compared = 0;
    for y in 1..63 {
        for x in 1..63 {
            let at = |dx: i32, dy: i32| unbounded[((y + dy) * 64 + x + dx) as usize];
            if (-1..=1).all(|dy| (-1..=1).all(|dx| within(at(dx, dy), at(0, 0), 3))) {
                compared += 1;
                let (u, b) = (at(0, 0), bounded[(y * 64 + x) as usize]);
                assert!(
                    within(u, b, 4),
                    "({x}, {y}): folded {u:?}, past the budget {b:?}"
                );
            }
        }
    }
    // The rotated copies leave many edges.
    assert!(compared > 64 * 64 / 5, "only {compared} smooth pixels");
}

/// Quality (PSNR against the same zoom on the clip) and cost of zoomed
/// adjustments: `cargo test --release -p vv-render --lib bench_adjustment_variants -- --ignored
/// --nocapture`.
#[test]
#[ignore]
fn bench_adjustment_variants() {
    let compositor = Compositor::new_headless();
    // Deterministic noise with fine detail, neutral chroma.
    let noise = |w: u32, h: u32| {
        let mut x: u32 = 12345;
        let y: Vec<u8> = (0..w * h)
            .map(|_| {
                x = x.wrapping_mul(1664525).wrapping_add(1013904223);
                (x >> 24) as u8
            })
            .collect();
        OwnedYuvFrame {
            y,
            ..solid_frame(w, h, 0, 128, 128, ColorMatrix::Bt601, true)
        }
    };
    let psnr = |a: &[u8], b: &[u8]| {
        let mse: f64 = a
            .iter()
            .zip(b)
            .map(|(x, y)| (*x as f64 - *y as f64).powi(2))
            .sum::<f64>()
            / a.len() as f64;
        if mse == 0.0 {
            f64::INFINITY
        } else {
            10.0 * (255.0f64 * 255.0 / mse).log10()
        }
    };
    let zoom = |z: f32, rot: f32| Transform {
        zoom: [z, z],
        rotation: rot,
        ..Transform::default()
    };
    let adj = |t: Transform, opacity: f32| Layer {
        opacity,
        ..Layer::new(LayerContent::Adjustment, t)
    };
    let img_1080 = noise(4548, 1860);
    let img_4k = noise(7680, 4320);
    let title = vv_core::TitleParams {
        content: vv_core::Keyframed::constant("Venturi".into()),
        size: 120.0,
        ..Default::default()
    };
    struct Case<'a> {
        name: &'a str,
        out: (u32, u32),
        img: &'a OwnedYuvFrame,
        title: bool,
        layers: Vec<(Transform, f32)>,
        reference: Vec<(Transform, f32)>,
    }
    let cases = [
        Case {
            name: "1080p zoom 2",
            out: (1920, 1080),
            img: &img_1080,
            title: false,
            layers: vec![(zoom(2.0, 0.0), 1.0)],
            reference: vec![(zoom(2.0, 0.0), 1.0)],
        },
        Case {
            name: "1080p zoom 4",
            out: (1920, 1080),
            img: &img_1080,
            title: false,
            layers: vec![(zoom(4.0, 0.0), 1.0)],
            reference: vec![(zoom(4.0, 0.0), 1.0)],
        },
        Case {
            name: "1080p zoom 8",
            out: (1920, 1080),
            img: &img_1080,
            title: false,
            layers: vec![(zoom(8.0, 0.0), 1.0)],
            reference: vec![(zoom(8.0, 0.0), 1.0)],
        },
        Case {
            name: "1080p rot 15 zoom 1.5",
            out: (1920, 1080),
            img: &img_1080,
            title: false,
            layers: vec![(zoom(1.5, 15.0), 1.0)],
            reference: vec![(zoom(1.5, 15.0), 1.0)],
        },
        Case {
            name: "1080p zoom 2 opacity 50%",
            out: (1920, 1080),
            img: &img_1080,
            title: false,
            layers: vec![(zoom(2.0, 0.0), 0.5)],
            reference: vec![(Transform::default(), 1.0), (zoom(2.0, 0.0), 0.5)],
        },
        Case {
            name: "1080p nested 2x*2x",
            out: (1920, 1080),
            img: &img_1080,
            title: false,
            layers: vec![(zoom(2.0, 0.0), 1.0), (zoom(2.0, 0.0), 1.0)],
            reference: vec![(zoom(4.0, 0.0), 1.0)],
        },
        Case {
            name: "4K zoom 2",
            out: (3840, 2160),
            img: &img_4k,
            title: false,
            layers: vec![(zoom(2.0, 0.0), 1.0)],
            reference: vec![(zoom(2.0, 0.0), 1.0)],
        },
        Case {
            name: "4K zoom 3",
            out: (3840, 2160),
            img: &img_4k,
            title: false,
            layers: vec![(zoom(3.0, 0.0), 1.0)],
            reference: vec![(zoom(3.0, 0.0), 1.0)],
        },
        // A title zoomed on the clip is rasterized at the output size: there the
        // reference is the softer one.
        Case {
            name: "1080p title zoom 3",
            out: (1920, 1080),
            img: &img_1080,
            title: true,
            layers: vec![(zoom(3.0, 0.0), 1.0)],
            reference: vec![(zoom(3.0, 0.0), 1.0)],
        },
    ];
    for case in &cases {
        let output = OutputFrame::exact(case.out.0, case.out.1);
        let src = (case.img.width, case.img.height);
        let base = |t: Transform, opacity: f32| -> Vec<Layer> {
            let mut v = vec![Layer {
                opacity,
                ..Layer::new(
                    LayerContent::Video {
                        frame: case.img.as_yuv_frame(),
                        source_size: src,
                    },
                    t,
                )
            }];
            if case.title {
                v.push(Layer {
                    opacity,
                    ..Layer::new(LayerContent::Text(&title), t)
                });
            }
            v
        };
        let mut layers = base(Transform::default(), 1.0);
        for (t, o) in &case.layers {
            layers.push(adj(*t, *o));
        }
        let reference: Vec<Layer> = case
            .reference
            .iter()
            .flat_map(|(t, o)| base(*t, *o))
            .collect();
        let want = compositor.render_layers_i420(&reference, output);
        let got = compositor.render_layers_i420(&layers, output);
        let quality = psnr(&want, &got);
        for _ in 0..3 {
            let _ = compositor.render_layers_to_texture(&layers, output);
        }
        compositor
            .device()
            .poll(wgpu::PollType::wait_indefinitely())
            .unwrap();
        let n = 20;
        let t0 = std::time::Instant::now();
        for _ in 0..n {
            let _ = compositor.render_layers_to_texture(&layers, output);
            compositor
                .device()
                .poll(wgpu::PollType::wait_indefinitely())
                .unwrap();
        }
        let ms = t0.elapsed().as_secs_f64() * 1000.0 / n as f64;
        let t0 = std::time::Instant::now();
        for _ in 0..n {
            let _ = compositor.render_layers_to_texture(&reference, output);
            compositor
                .device()
                .poll(wgpu::PollType::wait_indefinitely())
                .unwrap();
        }
        let ref_ms = t0.elapsed().as_secs_f64() * 1000.0 / n as f64;
        println!(
            "{}: {quality:.1} dB, {ms:.2} ms (on the clip: {ref_ms:.2} ms)",
            case.name
        );
    }
}

/// Uniform P010 frame of these 10-bit codes, rendered to one RGBA pixel.
fn render_ten_bit(compositor: &Compositor, [y, u, v]: [u16; 3], full_range: bool) -> [u8; 4] {
    let words =
        |codes: &[u16]| -> Vec<u8> { codes.iter().flat_map(|c| (c << 6).to_le_bytes()).collect() };
    let frame = YuvFrame {
        y: &words(&[y; 4]),
        width: 2,
        height: 2,
        chroma: YuvChroma::Interleaved(&words(&[u, v])),
        chroma_width: 1,
        chroma_height: 1,
        matrix: ColorMatrix::Bt709,
        full_range,
        ten_bit: true,
        alpha: OPAQUE,
    };
    let out = compositor.render_frame(&frame, &Transform::default(), OutputFrame::exact(2, 2));
    out.as_chunks::<4>().0[0]
}

/// Read as they are, P010 words would come out 0.4% dark in limited range:
/// red and blue of white at 253.
#[test]
fn ten_bit_planes_show_the_colors_of_the_8_bit_ones() {
    let compositor = Compositor::new_headless();
    if !compositor.takes_ten_bit() {
        eprintln!("no 16-bit textures here: skipped");
        return;
    }
    for code in [
        [16, 128, 128],
        [126, 128, 128],
        [235, 128, 128],
        [100, 90, 180],
    ] {
        let [y, u, v] = code;
        let eight = compositor.render_frame(
            &solid_frame(2, 2, y, u, v, ColorMatrix::Bt709, false).as_yuv_frame(),
            &Transform::default(),
            OutputFrame::exact(2, 2),
        );
        let ten = render_ten_bit(&compositor, code.map(|c| c as u16 * 4), false);
        for (ten, eight) in ten.iter().zip(&eight[..4]) {
            assert!(
                ten.abs_diff(*eight) <= 1,
                "limited {code:?}: {ten} and {eight}"
            );
        }
    }
    let [r, g, b, _] = render_ten_bit(&compositor, [1023, 512, 512], true);
    assert!(
        [r, g, b].iter().all(|c| *c >= 254),
        "full white: {r} {g} {b}"
    );
}

/// Two stops of exposure on a slow luma ramp: 8-bit steps grow visible, the
/// 10-bit ones stay a quarter of them.
#[test]
fn a_brightened_ten_bit_ramp_has_smaller_steps_than_the_8_bit_one() {
    let compositor = Compositor::new_headless();
    if !compositor.takes_ten_bit() {
        eprintln!("no 16-bit textures here: skipped");
        return;
    }
    let filters = [vv_core::FilterValue {
        amount: 2.0,
        ..vv_core::FilterValue::new(vv_core::FilterKind::Exposure)
    }];
    let largest_step = |ten_bit: bool| {
        let codes = 160..224u16;
        let (y, uv): (Vec<u8>, Vec<u8>) = if ten_bit {
            let neutral = (512u16 << 6).to_le_bytes();
            (
                codes.flat_map(|c| (c << 6).to_le_bytes()).collect(),
                neutral.repeat(64),
            )
        } else {
            (codes.map(|c| (c / 4) as u8).collect(), vec![128; 64])
        };
        let frame = YuvFrame {
            y: &y,
            width: 64,
            height: 1,
            chroma: YuvChroma::Interleaved(&uv),
            chroma_width: 32,
            chroma_height: 1,
            matrix: ColorMatrix::Bt709,
            full_range: false,
            ten_bit,
            alpha: OPAQUE,
        };
        let layer = Layer {
            filters: &filters,
            ..Layer::new(
                LayerContent::Video {
                    frame,
                    source_size: (64, 1),
                },
                Transform::default(),
            )
        };
        let out = compositor.render_layers(&[layer], OutputFrame::exact(64, 1));
        let greens: Vec<u8> = out.as_chunks::<4>().0.iter().map(|px| px[1]).collect();
        greens
            .windows(2)
            .map(|w| w[0].abs_diff(w[1]))
            .max()
            .unwrap()
    };
    let (ten, eight) = (largest_step(true), largest_step(false));
    assert!(2 * ten <= eight, "steps of {ten} and {eight}");
}
