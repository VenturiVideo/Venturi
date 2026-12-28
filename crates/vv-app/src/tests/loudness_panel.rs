use super::*;

#[test]
fn the_color_tells_on_over_and_under_the_target() {
    let params = LoudnessMeter::DEFAULT;
    assert_eq!(integrated_color(-14.4, &params), ON_TARGET);
    assert_eq!(integrated_color(-12.0, &params), crate::theme::ERROR);
    assert_eq!(integrated_color(-22.9, &params), QUIET);
    assert_eq!(moment_color(-12.0, params.target_lufs), ON_TARGET);
    assert_eq!(moment_color(-10.0, params.target_lufs), LOUD);
    assert_eq!(peak_color(-1.0, &params), ON_TARGET);
    assert_eq!(peak_color(-0.4, &params), crate::theme::ERROR);
}

#[test]
fn a_level_not_there_yet_reads_as_a_dash() {
    assert_eq!(format_level(-14.36, "LUFS"), " -14.4 LUFS");
    assert_eq!(format_level(f32::NEG_INFINITY, "LUFS"), "     — LUFS");
}

fn point(level: f32) -> LoudnessPoint {
    LoudnessPoint {
        momentary: level,
        short_term: level,
    }
}

#[test]
fn a_column_shows_the_loudest_of_its_moments_and_silence_as_nothing() {
    let points = [-20.0, -14.0, -90.0, -90.0].map(point);
    let shown = columns(2, 4.0, |i| points.get(i).copied());
    assert_eq!(shown, [Some(point(-14.0)), None]);
    let stretched = columns(8, 4.0, |i| points.get(i).copied());
    assert_eq!(
        stretched[..4],
        [-20.0, -20.0, -14.0, -14.0].map(|l| Some(point(l)))
    );
}

#[test]
fn a_moment_gone_quiet_keeps_its_short_term_loudness() {
    let fading = LoudnessPoint {
        momentary: f32::NEG_INFINITY,
        short_term: -20.0,
    };
    assert_eq!(columns(1, 1.0, |_| Some(fading)), [Some(fading)]);
    let key = (
        <TimelineId as vv_core::Id>::from_raw(1),
        MixerChannel::Master,
        0,
    );
    let mut trace = Trace::default();
    trace.record((key, 0), 0, fading);
    assert_eq!(trace.points, [Some(fading)]);
}

#[test]
fn the_trace_joins_repaints_but_not_jumps() {
    let channel = MixerChannel::Master;
    let key = |raw| (<TimelineId as vv_core::Id>::from_raw(raw), channel, 0);
    let step = (PROJECT_SAMPLE_RATE as f64 * STEP_SECS) as u64;
    let mut trace = Trace::default();
    for at in [0, 3, 40] {
        trace.record((key(1), 0), at * step, point(-14.0));
    }
    let drawn: Vec<usize> = (0..trace.points.len())
        .filter(|&i| trace.points[i].is_some())
        .collect();
    assert_eq!(drawn, [0, 1, 2, 3, 40]);
    for of in [(key(2), 0), (key(2), 1)] {
        trace.record(of, 5 * step, point(-14.0));
        trace.record(of, 0, point(-14.0));
        let drawn = trace.points.iter().flatten().count();
        assert_eq!(drawn, 2, "another meter or tap starts its own");
    }
}

#[test]
fn the_scale_reads_back_what_it_places_on_both_sides_of_the_knee() {
    let rect = egui::Rect::from_min_size(egui::pos2(5.0, 7.0), GRAPH_SIZE);
    for level in [LEVEL_TOP, -1.0, -14.0, LEVEL_KNEE, -30.0, LEVEL_BOTTOM] {
        assert!((level_at(rect, y_of(rect, level)) - level).abs() < 1e-3);
    }
    assert_eq!(y_of(rect, -90.0), rect.bottom());
}

#[test]
fn dropping_an_analysis_stops_its_render() {
    let cancel = Arc::new(AtomicBool::new(false));
    let (_tx, rx) = channel();
    let analysis = Analysis {
        of: None,
        job: Some(Job {
            rx,
            cancel: cancel.clone(),
            progress: Arc::default(),
        }),
        result: None,
    };
    drop(analysis);
    assert!(cancel.load(Ordering::Relaxed));
}

#[test]
fn the_analysis_runs_in_the_background_and_its_window_shows_it() {
    let mut project = Project::default();
    let timeline = project.timelines.insert(vv_core::Timeline {
        name: "t".into(),
        fps: vv_core::Rational::new(25, 1),
        resolution: (4, 2),
        tracks: Vec::new(),
        markers: Vec::new(),
        master: Default::default(),
    });
    let place = |generation| Place {
        project: &project,
        generation,
        playhead: 0,
        timeline,
        channel: MixerChannel::Master,
        index: 0,
        scanning: false,
    };
    let ctx = egui::Context::default();
    let mut view = LoudnessView::default();
    let tap = LoudnessTap::new(48_000, 2);
    let draw = |view: &mut LoudnessView, generation| {
        let mut edited = None;
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            edited = show(
                ui,
                &LoudnessMeter::DEFAULT,
                Some(&tap),
                view,
                &mut None,
                place(generation),
            );
            assert!(ui.min_rect().width() <= WIDTH + 0.5, "{}", ui.min_rect());
        });
        output.textures_delta.clear();
        assert_eq!(edited, None, "drawing edits nothing");
    };

    draw(&mut view, 1);
    view.analysis.start(&place(1), &ctx);
    for _ in 0..500 {
        draw(&mut view, 1);
        if view.analysis.job.is_none() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let result = view.analysis.result.as_ref().unwrap().as_ref().unwrap();
    assert_eq!(result.reading, LoudnessReading::NONE);
    draw(&mut view, 2);
}
