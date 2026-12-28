//! Looking at many frames of a timeline at once: as one image, or only at
//! where they differ.

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::json;
use vv_core::{FrameIdx, Project, TimelineId};
use vv_session::Session;
use vv_session::export::FrameRenderer;

use crate::dispatch::Dispatch;
use crate::ids;
use crate::media_tools::{encode_png, export_error, fail, on_worker, with_compositor};
use crate::progress::{Meter, Progress};
use crate::tools::*;

const MAX_IMAGES: usize = 100;
const DEFAULT_IMAGE_WIDTH: u32 = 480;
const MAX_SHEET_SIDE: u32 = 8000;
const GAP: u32 = 4;

/// Width the pictures are compared at: a 1080p one has a point every 6 pixels.
const COMPARED_WIDTH: u32 = 320;
const MAX_COMPARED: i64 = 50_000;
const MAX_CHANGES: usize = 1000;
/// Each one decodes on several threads already.
const MAX_WORKERS: usize = 4;

type Result<T> = std::result::Result<T, ToolError>;

fn err<T>(message: impl Into<String>) -> Result<T> {
    Err(ToolError(message.into()))
}

/// A part of the frame, in timeline pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Crop {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
}

impl Crop {
    fn new(arg: Option<[u32; 4]>, (full_w, full_h): (u32, u32)) -> Result<Self> {
        let [x, y, width, height] = arg.unwrap_or([0, 0, full_w, full_h]);
        let fits =
            |at: u32, len: u32, full| len > 0 && at.checked_add(len).is_some_and(|e| e <= full);
        if !fits(x, width, full_w) || !fits(y, height, full_h) {
            return err(format!(
                "the crop must be inside the {full_w}x{full_h} frame"
            ));
        }
        Ok(Self {
            x,
            y,
            width,
            height,
        })
    }

    /// How to render a frame so that this part comes out about `width` wide.
    fn view(self, (full_w, full_h): (u32, u32), width: u32) -> CropView {
        let scale = width.clamp(1, self.width) as f64 / self.width as f64;
        let scaled = |v: u32| (v as f64 * scale).round() as u32;
        let frame = (scaled(full_w).max(1), scaled(full_h).max(1));
        let x = scaled(self.x).min(frame.0 - 1);
        let y = scaled(self.y).min(frame.1 - 1);
        CropView {
            frame,
            x,
            y,
            width: scaled(self.width).clamp(1, frame.0 - x),
            height: scaled(self.height).clamp(1, frame.1 - y),
        }
    }
}

/// A `Crop` in the pixels of a frame rendered at size `frame`.
#[derive(Debug, Clone, Copy, PartialEq)]
struct CropView {
    frame: (u32, u32),
    x: u32,
    y: u32,
    width: u32,
    height: u32,
}

impl CropView {
    fn rows<'a>(&self, rgba: &'a [u8]) -> impl Iterator<Item = &'a [u8]> + use<'a> {
        let stride = self.frame.0 as usize * 4;
        let (x, len) = (self.x as usize * 4, self.width as usize * 4);
        rgba.chunks_exact(stride)
            .skip(self.y as usize)
            .take(self.height as usize)
            .map(move |row| &row[x..x + len])
    }
}

fn range(start: Option<i64>, end: Option<i64>, length: i64) -> Result<(i64, i64)> {
    let (start, end) = (start.unwrap_or(0), end.unwrap_or(length));
    if start < 0 || end > length || start >= end {
        return err(format!(
            "invalid range {start}..{end}: the timeline goes from 0 to {length}"
        ));
    }
    Ok((start, end))
}

/// The frames asked, in increasing order.
fn asked_frames(args: &RenderFramesArgs, length: i64, fps: f64) -> Result<Vec<FrameIdx>> {
    let frames = if let Some(frames) = &args.frames {
        if args.start.is_some() || args.end.is_some() || args.step.is_some() {
            return err("give either `frames` or a range, not both");
        }
        let mut frames = frames.clone();
        frames.sort_unstable();
        frames.dedup();
        if let Some(frame) = frames.iter().find(|f| !(0..length).contains(*f)) {
            return err(format!(
                "frame {frame} is outside the timeline, 0 to {}",
                length - 1
            ));
        }
        frames
    } else {
        let (start, end) = range(args.start, args.end, length)?;
        let step = args.step.unwrap_or((fps.round() as i64).max(1));
        if step < 1 {
            return err("`step` must be at least one frame");
        }
        // One more than allowed is enough to refuse it.
        (start..end)
            .step_by(step as usize)
            .take(MAX_IMAGES + 1)
            .collect()
    };
    match frames.len() {
        0 => err("no frames given"),
        n if n > MAX_IMAGES => err(format!(
            "at most {MAX_IMAGES} images: use a larger `step` or a shorter range"
        )),
        _ => Ok(frames),
    }
}

pub(crate) fn render_frames(
    session: &Session,
    args: RenderFramesArgs,
    progress: Progress,
) -> Dispatch {
    match render_frames_request(session, &args) {
        Ok(request) => on_worker(session, move || request.run(progress)),
        Err(e) => fail(e.0),
    }
}

struct SheetRequest {
    project: Project,
    timeline: TimelineId,
    revision: String,
    frames: Vec<FrameIdx>,
    view: CropView,
    columns: u32,
}

fn render_frames_request(session: &Session, args: &RenderFramesArgs) -> Result<SheetRequest> {
    let project = &session.project;
    let timeline = ids::timeline_id(project, &args.timeline_id)?;
    let tl = &project.timelines[timeline];
    let frames = asked_frames(args, tl.total_frames(), tl.fps.as_f64())?;
    let view = Crop::new(args.crop, tl.resolution)?
        .view(tl.resolution, args.width.unwrap_or(DEFAULT_IMAGE_WIDTH));
    let count = frames.len() as u32;
    let columns = args
        .columns
        .unwrap_or_else(|| (count as f64).sqrt().ceil() as u32)
        .clamp(1, count);
    let request = SheetRequest {
        project: project.clone(),
        timeline,
        revision: session.timeline_revision(timeline),
        frames,
        view,
        columns,
    };
    let (width, height) = request.size();
    if width.max(height) > MAX_SHEET_SIDE {
        return err(format!(
            "the sheet would be {width}x{height}, at most {MAX_SHEET_SIDE} per side: ask fewer or narrower images"
        ));
    }
    Ok(request)
}

impl SheetRequest {
    fn size(&self) -> (u32, u32) {
        let rows = (self.frames.len() as u32).div_ceil(self.columns);
        let side = |count: u32, len: u32| count.saturating_mul(len + GAP) - GAP;
        (
            side(self.columns, self.view.width),
            side(rows, self.view.height),
        )
    }

    fn run(self, progress: Progress) -> ToolResult {
        let mut meter = Meter::new(progress, self.frames.len() as f64);
        let (width, height) = self.size();
        let mut sheet = Sheet::new(width, height);
        with_compositor(self.project.precision, |compositor| {
            let mut renderer = FrameRenderer::new(&self.project, self.timeline, compositor)?;
            for (i, &frame) in self.frames.iter().enumerate() {
                let rgba = renderer.render(frame, self.view.frame)?;
                let (column, row) = (i as u32 % self.columns, i as u32 / self.columns);
                let x = column * (self.view.width + GAP);
                let y = row * (self.view.height + GAP);
                sheet.draw(x, y, self.view.rows(&rgba));
                sheet.label(x, y, self.view.width, frame);
                let _ = meter.report((i + 1) as f64, || "Rendering the frames".into());
            }
            Ok(())
        })
        .map_err(export_error)?;
        Ok(ToolOutput {
            value: json!({
                "frames": self.frames,
                "columns": self.columns,
                "image_width": self.view.width,
                "image_height": self.view.height,
                "revision": self.revision,
            }),
            image_png: Some(encode_png(&sheet.rgba, (width, height))?),
        })
    }
}

/// 3x5 digits, a row per octal figure.
const DIGITS: [u16; 10] = [
    0o75557, 0o26227, 0o71747, 0o71717, 0o55711, 0o74717, 0o74757, 0o71111, 0o75757, 0o75717,
];

struct Sheet {
    width: u32,
    rgba: Vec<u8>,
}

impl Sheet {
    fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            rgba: [0, 0, 0, 255].repeat(width as usize * height as usize),
        }
    }

    fn offset(&self, x: u32, y: u32) -> usize {
        (y as usize * self.width as usize + x as usize) * 4
    }

    fn draw<'a>(&mut self, x: u32, y: u32, rows: impl Iterator<Item = &'a [u8]>) {
        for (row, y) in rows.zip(y..) {
            let at = self.offset(x, y);
            self.rgba[at..at + row.len()].copy_from_slice(row);
        }
    }

    fn fill(&mut self, x: u32, y: u32, width: u32, height: u32, color: [u8; 4]) {
        for y in y..y + height {
            let at = self.offset(x, y);
            let (pixels, _) = self.rgba[at..at + width as usize * 4].as_chunks_mut::<4>();
            for pixel in pixels {
                pixel.copy_from_slice(&color);
            }
        }
    }

    /// The frame number in the corner of an image `width` wide, if it fits.
    fn label(&mut self, x: u32, y: u32, width: u32, frame: FrameIdx) {
        let text = frame.to_string();
        let columns = text.len() as u32 * 4 + 1;
        let dot = (width / 160).clamp(2, 5);
        let height = self.rgba.len() as u32 / 4 / self.width;
        if columns * dot > width || y + 7 * dot > height {
            return;
        }
        self.fill(x, y, columns * dot, 7 * dot, [0, 0, 0, 255]);
        for (i, digit) in text.bytes().enumerate() {
            let bits = DIGITS[(digit - b'0') as usize];
            for cell in (0..15).filter(|cell| bits >> (14 - cell) & 1 == 1) {
                let left = x + (i as u32 * 4 + 1 + cell % 3) * dot;
                let top = y + (1 + cell / 3) * dot;
                self.fill(left, top, dot, dot, [255, 255, 0, 255]);
            }
        }
    }
}

struct ChangesRequest {
    project: Project,
    timeline: TimelineId,
    revision: String,
    start: i64,
    end: i64,
    step: i64,
    min_percent: f32,
    threshold: u8,
    crop: Crop,
    view: CropView,
}

#[derive(Debug, Clone, PartialEq)]
struct Change {
    frame: FrameIdx,
    percent: f32,
    /// x0, y0, x1, y1 in timeline pixels.
    bounds: [u32; 4],
}

pub(crate) fn find_visual_changes(
    session: &Session,
    args: FindVisualChangesArgs,
    progress: Progress,
) -> Dispatch {
    match changes_request(session, &args) {
        Ok(request) => on_worker(session, move || request.run(progress)),
        Err(e) => fail(e.0),
    }
}

fn changes_request(session: &Session, args: &FindVisualChangesArgs) -> Result<ChangesRequest> {
    let project = &session.project;
    let timeline = ids::timeline_id(project, &args.timeline_id)?;
    let tl = &project.timelines[timeline];
    let (start, end) = range(args.start, args.end, tl.total_frames())?;
    let step = args
        .step
        .unwrap_or((tl.fps.as_f64() / 5.0).round().max(1.0) as i64);
    if step < 1 {
        return err("`step` must be at least one frame");
    }
    if (end - start) / step > MAX_COMPARED {
        return err(format!(
            "at most {MAX_COMPARED} frames compared per call: use a larger `step` or a shorter range"
        ));
    }
    let min_percent = args.min_percent.unwrap_or(1.0);
    if !(0.0..=100.0).contains(&min_percent) {
        return err("`min_percent` goes from 0 to 100");
    }
    let threshold = args.threshold.unwrap_or(14);
    if threshold == 0 {
        return err("`threshold` goes from 1 to 255");
    }
    let crop = Crop::new(args.crop, tl.resolution)?;
    Ok(ChangesRequest {
        project: project.clone(),
        timeline,
        revision: session.timeline_revision(timeline),
        start,
        end,
        step,
        min_percent,
        threshold,
        crop,
        view: crop.view(tl.resolution, COMPARED_WIDTH),
    })
}

impl ChangesRequest {
    fn run(self, progress: Progress) -> ToolResult {
        let frames: Vec<FrameIdx> = (self.start..self.end).step_by(self.step as usize).collect();
        let comparisons = frames.len() - 1;
        // Short ranges are not worth more decoders.
        let workers = (comparisons / 50).clamp(1, MAX_WORKERS);
        let meter = Mutex::new(Meter::new(progress, frames.len() as f64));
        let compared = AtomicUsize::new(0);
        let on_frame = || {
            let done = compared.fetch_add(1, Ordering::Relaxed) + 1;
            let _ = meter
                .lock()
                .unwrap()
                .report(done as f64, || "Comparing the frames".into());
        };
        let parts = with_compositor(self.project.precision, |compositor| {
            std::thread::scope(|scope| {
                let handles: Vec<_> = (0..workers)
                    .map(|i| {
                        // Each part starts on the last frame of the one before.
                        let first = comparisons * i / workers;
                        let last = comparisons * (i + 1) / workers;
                        let (part, request, on_frame) = (&frames[first..=last], &self, &on_frame);
                        scope.spawn(move || {
                            let mut renderer =
                                FrameRenderer::new(&request.project, request.timeline, compositor)?;
                            request.changes(part, &mut renderer, on_frame)
                        })
                    })
                    .collect();
                handles
                    .into_iter()
                    .map(|h| h.join().expect("comparing worker panicked"))
                    .collect::<std::result::Result<Vec<_>, _>>()
            })
        })
        .map_err(export_error)?;
        let changes: Vec<Change> = parts.into_iter().flatten().collect();
        // From the frame before, or its change would be missed.
        let next_start = changes
            .get(MAX_CHANGES)
            .map(|change| change.frame - self.step);
        let listed: Vec<_> = changes
            .iter()
            .take(MAX_CHANGES)
            .map(|c| json!([c.frame, round_percent(c.percent), c.bounds]))
            .collect();
        let mut value = json!({
            "fields": ["frame", "percent", "box"],
            "changes": listed,
            "start": self.start,
            "end": self.end,
            "step": self.step,
            "min_percent": round_percent(self.min_percent),
            "threshold": self.threshold,
            "revision": self.revision,
        });
        if let Some(next) = next_start {
            value["next_start"] = json!(next);
        }
        Ok(ToolOutput::json(value))
    }

    fn changes(
        &self,
        frames: &[FrameIdx],
        renderer: &mut FrameRenderer,
        on_frame: impl Fn(),
    ) -> std::result::Result<Vec<Change>, vv_session::export::ExportError> {
        let mut changes = Vec::new();
        let mut before: Option<Vec<u8>> = None;
        for &frame in frames {
            let rgba = renderer.render(frame, self.view.frame)?;
            let now: Vec<u8> = self.view.rows(&rgba).flat_map(luma).collect();
            if let Some(before) = &before
                && let Some((percent, bounds)) =
                    difference(before, &now, self.view.width, self.threshold)
                && percent >= self.min_percent
            {
                changes.push(Change {
                    frame,
                    percent,
                    bounds: self.to_timeline(bounds),
                });
            }
            before = Some(now);
            on_frame();
        }
        Ok(changes)
    }

    fn to_timeline(&self, [x0, y0, x1, y1]: [u32; 4]) -> [u32; 4] {
        let (crop, view) = (self.crop, self.view);
        let x = |v: u32| crop.x + (v as u64 * crop.width as u64 / view.width as u64) as u32;
        let y = |v: u32| crop.y + (v as u64 * crop.height as u64 / view.height as u64) as u32;
        [x(x0), y(y0), x(x1), y(y1)]
    }
}

fn round_percent(value: f32) -> f64 {
    (value as f64 * 100.0).round() / 100.0
}

fn luma(row: &[u8]) -> impl Iterator<Item = u8> + '_ {
    row.as_chunks::<4>()
        .0
        .iter()
        .map(|p| ((p[0] as u32 * 54 + p[1] as u32 * 183 + p[2] as u32 * 19) >> 8) as u8)
}

/// Percent of the points differing by at least `threshold`, and the bounds
/// (end exclusive) of all but the outermost 2% per side: a cursor moving far
/// from the change would stretch them. `None` if nothing differs.
fn difference(before: &[u8], now: &[u8], width: u32, threshold: u8) -> Option<(f32, [u32; 4])> {
    let width = width as usize;
    let mut columns = vec![0usize; width];
    let mut rows = vec![0usize; now.len() / width];
    for (i, (a, b)) in before.iter().zip(now).enumerate() {
        if a.abs_diff(*b) >= threshold {
            columns[i % width] += 1;
            rows[i / width] += 1;
        }
    }
    let changed: usize = rows.iter().sum();
    if changed == 0 {
        return None;
    }
    let (x0, x1) = bounds(&columns, changed);
    let (y0, y1) = bounds(&rows, changed);
    Some((changed as f32 * 100.0 / now.len() as f32, [x0, y0, x1, y1]))
}

fn bounds(counts: &[usize], total: usize) -> (u32, u32) {
    (
        inner_edge(counts.iter(), total),
        counts.len() as u32 - inner_edge(counts.iter().rev(), total),
    )
}

/// Where the counts exceed 2% of `total`.
fn inner_edge<'a>(mut counts: impl Iterator<Item = &'a usize>, total: usize) -> u32 {
    let mut seen = 0;
    counts
        .position(|count| {
            seen += count;
            seen > total / 50
        })
        .unwrap_or(0) as u32
}

#[cfg(test)]
#[path = "tests/frame_tools.rs"]
mod tests;
