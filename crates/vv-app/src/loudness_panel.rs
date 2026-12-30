//! Window of the loudness meter: the loudness along the timeline, measured
//! in the background or drawn as it plays, next to the levels of now.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use vv_audio::loudness_meter::{LoudnessPoint, LoudnessReading, LoudnessTap, STEP_SECS};
use vv_audio::mixer::PROJECT_SAMPLE_RATE;
use vv_core::{
    AudioEffectKind, FrameIdx, LoudnessMeter, MixerChannel, NormalizeMode, Project, TimelineId,
};
use vv_session::analysis::TimelineLoudness;
use vv_session::audio_render::LevelCache;

use crate::compressor_panel::{GRID_COLOR, LABEL_COLOR};
use crate::properties_panel::drag_field;

const GRAPH_SIZE: egui::Vec2 = egui::vec2(560.0, 230.0);
const BARS_SIZE: egui::Vec2 = egui::vec2(180.0, GRAPH_SIZE.y);
const SCALE_WIDTH: f32 = 28.0;
const BAR_WIDTH: f32 = 18.0;
const BAR_LABEL_HEIGHT: f32 = 18.0;
const GAP: f32 = 8.0;
const WIDTH: f32 = GRAPH_SIZE.x + GAP + BARS_SIZE.x;
/// Of the graph and of the bars, in LUFS and dBTP alike.
const LEVEL_TOP: f32 = 3.0;
const LEVEL_BOTTOM: f32 = -42.0;
const LEVEL_GRID: f32 = 6.0;
/// Below it the scale is squeezed into what `KNEE_POSITION` leaves: the
/// targets and what is around them are all above.
const LEVEL_KNEE: f32 = -24.0;
const KNEE_POSITION: f32 = 0.82;
/// Around the target line, where it can be grabbed.
const TARGET_GRAB: f32 = 5.0;
const MOMENT_TOLERANCE_LU: f32 = 3.0;
const QUIET: egui::Color32 = egui::Color32::from_rgb(90, 160, 255);
const ON_TARGET: egui::Color32 = egui::Color32::from_rgb(110, 205, 120);
const LOUD: egui::Color32 = egui::Color32::from_rgb(235, 190, 70);
const REPAINT: std::time::Duration = std::time::Duration::from_millis(100);

pub(crate) struct Place<'a> {
    pub(crate) project: &'a Project,
    pub(crate) generation: u64,
    pub(crate) playhead: FrameIdx,
    pub(crate) timeline: TimelineId,
    pub(crate) channel: MixerChannel,
    pub(crate) index: usize,
    pub(crate) scanning: bool,
}

type Key = (TimelineId, MixerChannel, usize);

/// The last analysis asked for, running or done.
#[derive(Default)]
struct Analysis {
    of: Option<(Key, u64)>,
    job: Option<Job>,
    result: Option<Result<TimelineLoudness, String>>,
}

struct Job {
    rx: Receiver<Result<TimelineLoudness, String>>,
    cancel: Arc<AtomicBool>,
    /// Fraction done, as bits.
    progress: Arc<AtomicU32>,
}

impl Drop for Job {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl Analysis {
    fn start(&mut self, place: &Place, ctx: &egui::Context) {
        let (tx, rx) = channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(AtomicU32::new(0));
        let project = place.project.clone();
        let (timeline, at) = (place.timeline, (place.channel, place.index));
        let (stop, done, ctx) = (cancel.clone(), progress.clone(), ctx.clone());
        std::thread::spawn(move || {
            let mut levels = LevelCache::on_disk();
            levels.cancel = Some(stop);
            let end = project
                .timelines
                .get(timeline)
                .map_or(0, |t| t.total_frames());
            let loudness = vv_session::analysis::timeline_loudness(
                &project,
                timeline,
                Some(at),
                0..end,
                &mut levels,
                |fraction| done.store(fraction.to_bits(), Ordering::Relaxed),
            );
            let _ = tx.send(loudness.map_err(|e| e.to_string()));
            ctx.request_repaint();
        });
        self.of = Some(((timeline, place.channel, place.index), place.generation));
        self.result = None;
        self.job = Some(Job {
            rx,
            cancel,
            progress,
        });
    }

    fn poll(&mut self) {
        let Some(job) = &self.job else {
            return;
        };
        match job.rx.try_recv() {
            Ok(result) => self.result = Some(result),
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {
                self.result = Some(Err("the analysis stopped unexpectedly".into()));
            }
        }
        self.job = None;
    }
}

#[derive(Default)]
pub(crate) struct LoudnessView {
    analysis: Analysis,
    trace: Trace,
}

/// The loudness played while the window is open, by `STEP_SECS`.
#[derive(Default)]
struct Trace {
    /// The meter and the tap it was read from: a new tap measures another
    /// signal.
    of: Option<(Key, u64)>,
    points: Vec<Option<LoudnessPoint>>,
    last: Option<usize>,
}

impl Trace {
    /// Steps between two repaints still joined: past them it is a jump.
    const MAX_GAP: usize = 10;

    fn record(&mut self, of: (Key, u64), position: u64, point: LoudnessPoint) {
        if self.of != Some(of) {
            *self = Self {
                of: Some(of),
                ..Self::default()
            };
        }
        if !point.momentary.is_finite() && !point.short_term.is_finite() {
            return;
        }
        let step = (position as f64 / (PROJECT_SAMPLE_RATE as f64 * STEP_SECS)) as usize;
        if self.points.len() <= step {
            self.points.resize(step + 1, None);
        }
        let from = self
            .last
            .filter(|&last| last < step && step - last <= Self::MAX_GAP)
            .map_or(step, |last| last + 1);
        self.points[from..=step].fill(Some(point));
        self.last = Some(step);
    }

    fn clear(&mut self) {
        self.points.clear();
        self.last = None;
    }
}

pub(crate) fn show(
    ui: &mut egui::Ui,
    params: &LoudnessMeter,
    tap: Option<&LoudnessTap>,
    view: &mut LoudnessView,
    seek: &mut Option<FrameIdx>,
    place: Place,
) -> Option<AudioEffectKind> {
    // Or the hint, on one line, would widen the window past the graph.
    ui.set_max_width(WIDTH);
    let LoudnessView { analysis, trace } = view;
    analysis.poll();
    let key = (place.timeline, place.channel, place.index);
    let mine = analysis.of.filter(|(of, _)| *of == key);
    let mut live = LoudnessReading::NONE;
    if let Some(tap) = tap {
        let (reading, position) = tap.latest();
        live = reading;
        let now = LoudnessPoint {
            momentary: live.momentary,
            short_term: live.short_term,
        };
        trace.record((key, tap.id()), position, now);
    } else if trace.of.is_some_and(|(of, _)| of != key) {
        *trace = Trace::default();
    }
    let whole = match (&analysis.result, mine) {
        (Some(Ok(whole)), Some(_)) => Some(whole),
        _ => None,
    };
    let outdated = mine.is_some_and(|(_, generation)| generation != place.generation);

    let mut params = *params;
    let mut changed = false;
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = GAP;
        changed |= graph(ui, &mut params, whole, outdated, trace, seek, &place);
        bars(ui, &params, &live, whole.map(|w| &w.reading));
    });
    ui.add_space(6.0);
    tiles(ui, &params, &live, whole.map(|w| &w.reading));
    ui.add_space(6.0);

    ui.horizontal(|ui| {
        if let (Some(job), Some(_)) = (&analysis.job, mine) {
            let done = f32::from_bits(job.progress.load(Ordering::Relaxed));
            ui.add(
                egui::ProgressBar::new(done)
                    .desired_width(120.0)
                    .show_percentage(),
            );
        } else {
            let analyze = egui::Button::new(t!("mixer.loudness_analyze"));
            if ui.add_enabled(!place.scanning, analyze).clicked() {
                analysis.start(&place, ui.ctx());
            }
        }
        let reset = ui.add_enabled(tap.is_some(), egui::Button::new(t!("mixer.loudness_reset")));
        if let (true, Some(tap)) = (reset.clicked(), tap) {
            tap.reset();
            trace.clear();
        }
        ui.separator();
        changed |= settings(ui, &mut params);
    });
    match (&analysis.result, mine) {
        (Some(Err(error)), Some(_)) => {
            ui.colored_label(
                crate::theme::ERROR,
                t!("mixer.loudness_failed", error = error),
            );
        }
        (Some(Ok(_)), Some(_)) if outdated => {
            ui.colored_label(LOUD, t!("mixer.loudness_outdated"));
        }
        _ => {}
    }
    ui.add(egui::Label::new(egui::RichText::new(t!("mixer.loudness_hint")).small()).wrap());
    ui.ctx().request_repaint_after(REPAINT);
    changed.then_some(AudioEffectKind::LoudnessMeter(params))
}

fn y_of(rect: egui::Rect, level: f32) -> f32 {
    let t = if level >= LEVEL_KNEE {
        (LEVEL_TOP - level) / (LEVEL_TOP - LEVEL_KNEE) * KNEE_POSITION
    } else {
        let below = (LEVEL_KNEE - level) / (LEVEL_KNEE - LEVEL_BOTTOM);
        KNEE_POSITION + below * (1.0 - KNEE_POSITION)
    };
    rect.top() + rect.height() * t.clamp(0.0, 1.0)
}

fn level_at(rect: egui::Rect, y: f32) -> f32 {
    let t = (y - rect.top()) / rect.height();
    if t <= KNEE_POSITION {
        LEVEL_TOP - t / KNEE_POSITION * (LEVEL_TOP - LEVEL_KNEE)
    } else {
        let below = (t - KNEE_POSITION) / (1.0 - KNEE_POSITION);
        LEVEL_KNEE - below * (LEVEL_KNEE - LEVEL_BOTTOM)
    }
}

/// Of a moment, which strays from the target more than the whole does.
fn moment_color(level: f32, target: f32) -> egui::Color32 {
    let off = level - target;
    if off > 2.0 * MOMENT_TOLERANCE_LU {
        crate::theme::ERROR
    } else if off > MOMENT_TOLERANCE_LU {
        LOUD
    } else if off >= -MOMENT_TOLERANCE_LU {
        ON_TARGET
    } else {
        QUIET
    }
}

/// Red over the target, green on it, blue under it.
fn integrated_color(level: f32, params: &LoudnessMeter) -> egui::Color32 {
    let off = level - params.target_lufs;
    if !level.is_finite() {
        egui::Color32::GRAY
    } else if off > LoudnessMeter::TOLERANCE_LU {
        crate::theme::ERROR
    } else if off >= -LoudnessMeter::TOLERANCE_LU {
        ON_TARGET
    } else {
        QUIET
    }
}

fn peak_color(level: f32, params: &LoudnessMeter) -> egui::Color32 {
    if !level.is_finite() {
        egui::Color32::GRAY
    } else if level > params.peak_limit_db + 0.05 {
        crate::theme::ERROR
    } else {
        ON_TARGET
    }
}

fn paint_level_grid(painter: &egui::Painter, rect: egui::Rect, params: &LoudnessMeter) {
    painter.rect_filled(rect, 4.0, egui::Color32::from_gray(14));
    let mut level = 0.0;
    while level > LEVEL_BOTTOM {
        let line = egui::Stroke::new(1.0, GRID_COLOR);
        painter.hline(rect.x_range(), y_of(rect, level), line);
        level -= LEVEL_GRID;
    }
    let tolerance = LoudnessMeter::TOLERANCE_LU;
    let band = egui::Rect::from_x_y_ranges(
        rect.x_range(),
        y_of(rect, params.target_lufs + tolerance)..=y_of(rect, params.target_lufs - tolerance),
    );
    painter.rect_filled(band, 0.0, ON_TARGET.gamma_multiply(0.16));
}

/// The loudest moment in each column of the graph, `None` where silent or
/// not measured.
fn columns(
    count: usize,
    steps: f64,
    point: impl Fn(usize) -> Option<LoudnessPoint>,
) -> Vec<Option<LoudnessPoint>> {
    let at = |column: usize| (column as f64 * steps / count as f64) as usize;
    (0..count)
        .map(|column| {
            (at(column)..at(column + 1).max(at(column) + 1))
                .filter_map(&point)
                .filter(|p| p.momentary.max(p.short_term) > LEVEL_BOTTOM)
                .reduce(|a, b| LoudnessPoint {
                    momentary: a.momentary.max(b.momentary),
                    short_term: a.short_term.max(b.short_term),
                })
        })
        .collect()
}

/// The loudness along the timeline: the short-term one coloured by its
/// distance from the target, the momentary one as a shade behind it.
/// Returns whether the target was dragged.
fn graph(
    ui: &mut egui::Ui,
    params: &mut LoudnessMeter,
    whole: Option<&TimelineLoudness>,
    outdated: bool,
    trace: &Trace,
    seek: &mut Option<FrameIdx>,
    place: &Place,
) -> bool {
    let (rect, response) = ui.allocate_exact_size(GRAPH_SIZE, egui::Sense::click_and_drag());
    let Some(timeline) = place.project.timelines.get(place.timeline) else {
        return false;
    };
    let fps = timeline.fps.as_f64().max(1e-9);
    let total = timeline.total_frames().max(1);
    let secs = total as f64 / fps;
    let frame_at = |x: f32| {
        let t = ((x - rect.left()) / rect.width()).clamp(0.0, 1.0);
        ((t as f64 * total as f64) as FrameIdx).min(total - 1)
    };
    let x_of = |at_secs: f64| rect.left() + rect.width() * (at_secs / secs) as f32;

    let target_line = egui::Rect::from_x_y_ranges(
        rect.x_range(),
        y_of(rect, params.target_lufs) - TARGET_GRAB..=y_of(rect, params.target_lufs) + TARGET_GRAB,
    );
    let target = ui.interact(
        target_line,
        response.id.with("target"),
        egui::Sense::click_and_drag(),
    );
    let mut changed = false;
    if target.hovered() || target.dragged() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
    }
    if target.dragged()
        && let Some(pointer) = target.interact_pointer_pos()
    {
        let range = NormalizeMode::Loudness.target_range();
        let level = level_at(rect, pointer.y).clamp(*range.start(), *range.end());
        let level = (level * 2.0).round() / 2.0;
        changed = level != params.target_lufs;
        params.target_lufs = level;
    }
    // Not while the target is dragged: its line is on top of the graph.
    let pressed = (response.clicked() || response.dragged()).then_some(&response);
    let pressed = pressed.or(target.clicked().then_some(&target));
    if let Some(pointer) = pressed.and_then(|r| r.interact_pointer_pos()) {
        *seek = Some(frame_at(pointer.x));
    }

    let painter = ui.painter_at(rect);
    paint_level_grid(&painter, rect, params);
    let font = egui::FontId::proportional(9.0);
    let step = time_step(secs);
    let mut at = step;
    while at < secs {
        let x = x_of(at);
        painter.vline(x, rect.y_range(), egui::Stroke::new(1.0, GRID_COLOR));
        painter.text(
            egui::pos2(x, rect.bottom() - 3.0),
            egui::Align2::CENTER_BOTTOM,
            format_time(at),
            font.clone(),
            LABEL_COLOR,
        );
        at += step;
    }

    let count = rect.width() as usize;
    let steps = secs / STEP_SECS;
    let played = columns(count, steps, |i| trace.points.get(i).copied().flatten());
    let measured = whole.map(|w| columns(count, steps, |i| w.points.get(i).copied()));
    let shown = measured.as_ref().unwrap_or(&played);
    let strength = if outdated && measured.is_some() {
        0.4
    } else {
        1.0
    };
    paint_columns(&painter, rect, shown, params.target_lufs, strength);
    if shown.iter().all(Option::is_none) {
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            t!("mixer.loudness_empty"),
            egui::FontId::proportional(11.0),
            LABEL_COLOR,
        );
    }

    let y = y_of(rect, params.target_lufs);
    let line = if target.hovered() || target.dragged() {
        2.0
    } else {
        1.0
    };
    painter.hline(rect.x_range(), y, egui::Stroke::new(line, ON_TARGET));
    let label = painter.layout_no_wrap(
        format!("{:.1} LUFS", params.target_lufs),
        egui::FontId::proportional(10.0),
        egui::Color32::BLACK,
    );
    let tag = egui::Rect::from_min_size(
        egui::pos2(rect.left(), y - label.size().y / 2.0 - 1.0),
        label.size() + egui::vec2(8.0, 2.0),
    );
    painter.rect_filled(tag, 2.0, ON_TARGET);
    painter.galley(tag.min + egui::vec2(4.0, 1.0), label, egui::Color32::BLACK);
    painter.vline(
        x_of(place.playhead as f64 / fps),
        rect.y_range(),
        egui::Stroke::new(1.0, crate::theme::PLAYHEAD),
    );

    if let Some(pointer) = response.hover_pos().or(target.hover_pos())
        && !target.dragged()
    {
        let column = ((pointer.x - rect.left()) as usize).min(count.saturating_sub(1));
        let time = frame_at(pointer.x) as f64 / fps;
        let mut text = crate::timeline_ui::format_timecode(time, fps);
        if let Some(point) = shown.get(column).copied().flatten() {
            text += &format!(
                "\nS {}\nM {}",
                format_level(point.short_term, "LUFS"),
                format_level(point.momentary, "LUFS")
            );
        }
        painter.vline(
            pointer.x,
            rect.y_range(),
            egui::Stroke::new(1.0, egui::Color32::from_white_alpha(60)),
        );
        response.on_hover_text_at_pointer(egui::RichText::new(text).monospace());
    }
    changed
}

fn paint_columns(
    painter: &egui::Painter,
    rect: egui::Rect,
    shown: &[Option<LoudnessPoint>],
    target: f32,
    strength: f32,
) {
    let x = |column: usize| rect.left() + column as f32 + 0.5;
    let mut fill = egui::Mesh::default();
    let mut previous: Option<egui::Pos2> = None;
    let mut lines = Vec::new();
    for (i, point) in shown.iter().enumerate() {
        let Some(point) = point else {
            previous = None;
            continue;
        };
        let shade = egui::Color32::from_white_alpha(30).gamma_multiply(strength);
        let momentary = y_of(rect, point.momentary);
        let floor = y_of(rect, point.short_term.max(LEVEL_BOTTOM));
        if momentary < floor {
            painter.vline(x(i), momentary..=floor, egui::Stroke::new(1.0, shade));
        }
        if point.short_term <= LEVEL_BOTTOM {
            previous = None;
            continue;
        }
        let color = moment_color(point.short_term, target).gamma_multiply(strength);
        let (top, bottom) = (color.gamma_multiply(0.5), color.gamma_multiply(0.06));
        let first = fill.vertices.len() as u32;
        for (dx, y, color) in [
            (-0.5, floor, top),
            (0.5, floor, top),
            (0.5, rect.bottom(), bottom),
            (-0.5, rect.bottom(), bottom),
        ] {
            fill.colored_vertex(egui::pos2(x(i) + dx, y), color);
        }
        fill.add_triangle(first, first + 1, first + 2);
        fill.add_triangle(first, first + 2, first + 3);
        let here = egui::pos2(x(i), floor);
        if let Some(previous) = previous {
            lines.push(egui::Shape::line_segment(
                [previous, here],
                egui::Stroke::new(1.5, color),
            ));
        }
        previous = Some(here);
    }
    painter.add(fill);
    painter.extend(lines);
}

/// Seconds between the time marks, for about eight of them.
fn time_step(secs: f64) -> f64 {
    const STEPS: [f64; 11] = [
        1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0, 600.0, 1800.0,
    ];
    STEPS
        .into_iter()
        .find(|step| secs / step <= 9.0)
        .unwrap_or(3600.0)
}

fn format_time(secs: f64) -> String {
    let secs = secs.round() as u64;
    let (hours, minutes, seconds) = (secs / 3600, secs / 60 % 60, secs % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

/// The levels playing now, on the scale of the graph, each with a notch at
/// its highest; the one of `I` is the whole timeline's.
fn bars(
    ui: &mut egui::Ui,
    params: &LoudnessMeter,
    live: &LoudnessReading,
    whole: Option<&LoudnessReading>,
) {
    let (rect, _) = ui.allocate_exact_size(BARS_SIZE, egui::Sense::hover());
    let painter = ui.painter_at(rect);
    paint_level_grid(&painter, rect, params);
    let font = egui::FontId::proportional(9.0);
    let mut level = 0.0;
    while level > LEVEL_BOTTOM {
        painter.text(
            egui::pos2(rect.left() + SCALE_WIDTH - 4.0, y_of(rect, level)),
            egui::Align2::RIGHT_CENTER,
            format!("{level:.0}"),
            font.clone(),
            LABEL_COLOR,
        );
        level -= LEVEL_GRID;
    }
    let target = params.target_lufs;
    let levels = [
        (
            "M",
            live.momentary,
            live.max_momentary,
            moment_color(live.momentary, target),
        ),
        (
            "S",
            live.short_term,
            live.max_short_term,
            moment_color(live.short_term, target),
        ),
        (
            "I",
            live.integrated,
            whole.map_or(f32::NEG_INFINITY, |w| w.integrated),
            integrated_color(live.integrated, params),
        ),
        (
            "TP",
            live.true_peak,
            whole.map_or(f32::NEG_INFINITY, |w| w.true_peak),
            peak_color(live.true_peak, params),
        ),
    ];
    let cell = (rect.width() - SCALE_WIDTH) / levels.len() as f32;
    let floor = rect.bottom() - BAR_LABEL_HEIGHT;
    for (i, (name, value, notch, color)) in levels.into_iter().enumerate() {
        let center = rect.left() + SCALE_WIDTH + cell * (i as f32 + 0.5);
        let x = center - BAR_WIDTH / 2.0..=center + BAR_WIDTH / 2.0;
        let track = egui::Rect::from_x_y_ranges(x.clone(), rect.top() + 4.0..=floor);
        painter.rect_filled(track, 1.0, egui::Color32::from_gray(26));
        if value > LEVEL_BOTTOM {
            let bar = egui::Rect::from_x_y_ranges(x.clone(), y_of(rect, value).min(floor)..=floor);
            painter.rect_filled(bar, 1.0, color);
        }
        if notch > LEVEL_BOTTOM {
            let y = y_of(rect, notch).min(floor);
            painter.hline(x.clone(), y, egui::Stroke::new(2.0, egui::Color32::WHITE));
        }
        let limit = if name == "TP" {
            (params.peak_limit_db, crate::theme::ERROR)
        } else {
            (target, ON_TARGET)
        };
        painter.hline(
            center - cell / 2.0 + 2.0..=center + cell / 2.0 - 2.0,
            y_of(rect, limit.0),
            egui::Stroke::new(1.0, limit.1),
        );
        painter.text(
            egui::pos2(center, rect.bottom() - 2.0),
            egui::Align2::CENTER_BOTTOM,
            name,
            egui::FontId::proportional(10.0),
            egui::Color32::from_gray(170),
        );
    }
}

/// The numbers: of the whole timeline once analyzed, of the playback until
/// then.
fn tiles(
    ui: &mut egui::Ui,
    params: &LoudnessMeter,
    live: &LoudnessReading,
    whole: Option<&LoudnessReading>,
) {
    let main = whole.unwrap_or(live);
    let gray = egui::Color32::from_gray(210);
    let levels = [
        (
            t!("mixer.loudness_integrated"),
            main.integrated,
            live.integrated,
            "LUFS",
            integrated_color(main.integrated, params),
        ),
        (
            t!("mixer.loudness_true_peak"),
            main.true_peak,
            live.true_peak,
            "dBTP",
            peak_color(main.true_peak, params),
        ),
        (
            t!("mixer.loudness_short_term"),
            main.max_short_term,
            live.max_short_term,
            "LUFS",
            gray,
        ),
        (
            t!("mixer.loudness_momentary"),
            main.max_momentary,
            live.max_momentary,
            "LUFS",
            gray,
        ),
    ];
    let width = (WIDTH - 3.0 * GAP) / 4.0;
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = GAP;
        for (name, value, playing, unit, color) in levels {
            let (rect, _) = ui.allocate_exact_size(egui::vec2(width, 62.0), egui::Sense::hover());
            let painter = ui.painter_at(rect);
            painter.rect_filled(rect, 4.0, egui::Color32::from_gray(22));
            let line = |y: f32, size: f32, color, text: String| {
                painter.text(
                    rect.left_top() + egui::vec2(8.0, y),
                    egui::Align2::LEFT_TOP,
                    text,
                    egui::FontId::proportional(size),
                    color,
                )
            };
            line(5.0, 10.0, LABEL_COLOR, name.into_owned());
            let number = line(17.0, 22.0, color, format_number(value));
            painter.text(
                number.right_bottom() + egui::vec2(4.0, -4.0),
                egui::Align2::LEFT_BOTTOM,
                unit,
                egui::FontId::proportional(10.0),
                LABEL_COLOR,
            );
            if whole.is_some() {
                let text = t!("mixer.loudness_playing", value = format_number(playing));
                line(45.0, 10.0, LABEL_COLOR, text.into_owned());
            }
        }
    });
}

fn format_number(value: f32) -> String {
    if value.is_finite() {
        format!("{value:.1}")
    } else {
        "—".into()
    }
}

fn format_level(value: f32, unit: &str) -> String {
    format!("{:>6} {unit}", format_number(value))
}

fn settings(ui: &mut egui::Ui, params: &mut LoudnessMeter) -> bool {
    let mut target = params.target_lufs as f64;
    let mut limit = params.peak_limit_db as f64;
    let range = |mode: NormalizeMode| {
        let range = mode.target_range();
        *range.start() as f64..=*range.end() as f64
    };
    ui.label(t!("mixer.loudness_target"));
    let targets = range(NormalizeMode::Loudness);
    let mut changed = drag_field(ui, &mut target, 0.1, targets, 1, " LUFS");
    ui.label(t!("mixer.loudness_peak_limit"));
    let limits = range(NormalizeMode::TruePeak);
    changed |= drag_field(ui, &mut limit, 0.1, limits, 1, " dBTP");
    if changed {
        (params.target_lufs, params.peak_limit_db) = (target as f32, limit as f32);
    }
    changed
}

#[cfg(test)]
#[path = "tests/loudness_panel.rs"]
mod tests;
