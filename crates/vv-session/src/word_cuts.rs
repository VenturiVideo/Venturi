//! Where the cuts go when the agent chose what to drop by words: each cut
//! edge at the quietest point of the audio near the boundary, and the
//! pauses between kept items shortened in the same pass. Pure planning —
//! items and levels in, cut ranges out, no media decoded.

use std::ops::Range;

use vv_core::FrameIdx;
use vv_vad::WINDOW_SECS;

use crate::silence::WORD_MARGIN_SECS;
use crate::transcript::TimelineWord;

/// The default `max_pause`: a pause between two kept items longer than this
/// shrinks to it.
pub const DEFAULT_MAX_PAUSE_SECS: f64 = 0.3;
/// An edge is refined within this many seconds of its planned place.
const SEARCH_SECS: f64 = 0.12;
/// The shortest excess over `max_pause` that earns a cut, and the distance
/// within which a cut edge snaps onto a clip edge or merges into a nearby
/// cut: slivers shorter than this are left alone.
const MIN_PAUSE_CUT_SECS: f64 = 0.15;
/// A window this many dB below the loudest window on each side is the dip
/// between two spoken items.
const DIP_DROP_DB: f32 = 6.0;

/// One clip's audio level over its timeline span: `levels_db[i]` is the RMS
/// (dBFS) of the media seconds `i * WINDOW_SECS` to `(i + 1) * WINDOW_SECS`.
pub struct ClipAudio<'a> {
    /// `[start, end)` timeline frames the clip plays.
    pub span: (FrameIdx, FrameIdx),
    /// Media seconds at `span.0`.
    pub media_at_start: f64,
    /// Timeline frames per media second (the timeline fps over the speed).
    pub frames_per_media_sec: f64,
    pub levels_db: &'a [f32],
}

/// What `plan_word_cuts` planned: the ranges to remove, the dropped items'
/// text and the items that stayed in the timeline, in order.
pub struct CutPlan {
    /// `[start, end)` timeline frames to remove, merged, none empty.
    pub cuts: Vec<(FrameIdx, FrameIdx)>,
    pub dropped: Vec<String>,
    /// Selected items still played after the cuts: their middle is inside
    /// no cut, or no cut covers at least half of them.
    pub not_removed: Vec<String>,
}

fn middle(item: &TimelineWord) -> f64 {
    (item.start + item.end) / 2.0
}

/// True when `items` is not empty and every item's middle falls inside one
/// of the `remove` ranges: a `cut_words` with them would keep nothing, which
/// `delete_ranges` removes whole.
pub fn remove_covers_all(items: &[TimelineWord], remove: &[[i64; 2]]) -> bool {
    !items.is_empty()
        && items.iter().all(|item| {
            let mid = middle(item);
            remove
                .iter()
                .any(|&[s, e]| (s as f64) <= mid && mid < (e as f64))
        })
}

/// Where to cut to drop every item whose middle falls inside a `remove`
/// range (`[s, e)` timeline frames, as `transcribe` returned them) and
/// shorten pauses between kept items that exceed `max_pause_secs` to it.
/// `items` are in timeline order, as `transcript::track_words` returns them;
/// `length` is the timeline's length in frames; `clips` gives the audio
/// level around each cut edge. Items the cuts leave playing come back in
/// `CutPlan::not_removed` instead of `dropped`.
pub fn plan_word_cuts(
    items: &[TimelineWord],
    remove: &[[i64; 2]],
    max_pause_secs: f64,
    fps: f64,
    length: FrameIdx,
    clips: &[ClipAudio],
) -> CutPlan {
    let max_pause = max_pause_secs * fps;
    let half = max_pause / 2.0;
    let min_cut = MIN_PAUSE_CUT_SECS * fps;
    let mut kept: Vec<&TimelineWord> = Vec::new();
    let mut dropped: Vec<&TimelineWord> = Vec::new();
    for item in items {
        let mid = middle(item);
        if remove
            .iter()
            .any(|&[s, e]| (s as f64) <= mid && mid < (e as f64))
        {
            dropped.push(item);
        } else {
            kept.push(item);
        }
    }
    if kept.is_empty() {
        return CutPlan {
            cuts: Vec::new(),
            dropped: Vec::new(),
            not_removed: dropped.iter().map(|w| w.text.clone()).collect(),
        };
    }
    let margin = WORD_MARGIN_SECS * fps;
    let mut holes: Vec<(f64, f64)> = kept.iter().map(|k| protected_span(k, margin)).collect();
    // A dropped item whose protected span overlaps a kept one's: no cut
    // removes it without entering the kept core, so the audio dip between
    // the two spoken items, when there is one, is the boundary — and the
    // kept item is protected from the dip, not from its transcript bounds.
    // Without a dip the item is left uncut and answers as not removed.
    let mut bypassed: Vec<&TimelineWord> = Vec::new();
    let mut dips: Vec<(&TimelineWord, f64, bool)> = Vec::new();
    for d in &dropped {
        let Some(ki) = kept
            .iter()
            .position(|k| protected_spans_overlap(d, k, margin))
        else {
            continue;
        };
        bypassed.push(d);
        let k = kept[ki];
        let Some(dip) = find_dip(clips, d.start.min(k.start), d.end.max(k.end)) else {
            continue;
        };
        let dropped_before = middle(d) < middle(k);
        if dropped_before {
            holes[ki].0 = holes[ki].0.max(dip);
        } else {
            holes[ki].1 = holes[ki].1.min(dip);
        }
        dips.push((d, dip, dropped_before));
    }
    // The planned cuts, in fractional frames, each with the dropped items
    // it must contain whole.
    let mut planned: Vec<(f64, f64, Vec<&TimelineWord>)> = Vec::new();
    let mut last_end: Option<f64> = None;
    for item in &kept {
        match last_end {
            None => {
                let before: Vec<&TimelineWord> = dropped
                    .iter()
                    .filter(|d| middle(d) < item.start && !bypassed.contains(d))
                    .copied()
                    .collect();
                // A dropped item reaching into the kept half-pause still
                // goes whole: the cut extends to its end, not past the
                // kept item.
                let stop = (item.start - half)
                    .max(before.iter().map(|d| d.end).fold(f64::MIN, f64::max))
                    .min(item.start);
                if stop > 0.0 {
                    planned.push((0.0, stop, before));
                }
            }
            Some(end) => {
                let between: Vec<&TimelineWord> = dropped
                    .iter()
                    .filter(|d| (end..item.start).contains(&middle(d)) && !bypassed.contains(d))
                    .copied()
                    .collect();
                let (start, stop) = gap_cut(end, item.start, &between, half, max_pause, min_cut);
                if start < stop {
                    planned.push((start, stop, between));
                }
            }
        }
        last_end = Some(item.end);
    }
    if let Some(end) = last_end {
        let after: Vec<&TimelineWord> = dropped
            .iter()
            .filter(|d| middle(d) >= end && !bypassed.contains(d))
            .copied()
            .collect();
        let first = after.iter().map(|d| d.start).fold(f64::MAX, f64::min);
        let start = (end + half).min(first).max(end);
        if start < length as f64 {
            planned.push((start, length as f64, after));
        }
    }
    let mut cuts = Vec::new();
    for (planned_start, planned_end, dropped_in) in planned {
        // The dropped items bound each edge: refinement may shave at most
        // their outer margins, never move into the words themselves.
        let start_bound = dropped_in
            .iter()
            .map(|d| d.start + margin)
            .fold(f64::INFINITY, f64::min);
        let end_bound = dropped_in
            .iter()
            .map(|d| d.end - margin)
            .fold(f64::NEG_INFINITY, f64::max);
        // The timeline's own edges are the boundaries themselves: nothing
        // to refine around them.
        let start = if planned_start > 0.0 {
            refine_edge(
                planned_start,
                f64::NEG_INFINITY..start_bound,
                &holes,
                clips,
                fps,
            )
        } else {
            planned_start
        };
        let end = if planned_end < length as f64 {
            refine_edge(planned_end, end_bound..f64::INFINITY, &holes, clips, fps)
        } else {
            planned_end
        };
        // If refinement inverted them, keep the planned edges.
        let (start, end) = if start < end {
            (start, end)
        } else {
            (planned_start, planned_end)
        };
        let (start, end) = (
            snap(start.round() as FrameIdx, &holes, fps, clips),
            snap(end.round() as FrameIdx, &holes, fps, clips),
        );
        // Refinement and snapping keep the edges out of the kept words'
        // protected spans; if they ever still overlap one, the planned edges
        // do not.
        let (start, end) = if kept_protected_between(start as f64, end as f64, &holes) {
            (
                planned_start.round() as FrameIdx,
                planned_end.round() as FrameIdx,
            )
        } else {
            (start, end)
        };
        if start < end {
            cuts.push((start, end));
        }
    }
    // The overlapping pairs: the dropped side cut up to the dip, exact —
    // no refinement, the bounds around it are the ones that lie.
    for &(d, dip, dropped_before) in &dips {
        let (start, end) = if dropped_before {
            (d.start, dip)
        } else {
            (dip, d.end)
        };
        if start < end {
            cuts.push((start.round() as FrameIdx, end.round() as FrameIdx));
        }
    }
    merge(&mut cuts, &holes, fps);
    let mut dropped_text = Vec::new();
    let mut not_removed = Vec::new();
    for item in &dropped {
        if cut_removes(&cuts, item) {
            dropped_text.push(item.text.clone());
        } else {
            not_removed.push(item.text.clone());
        }
    }
    CutPlan {
        cuts,
        dropped: dropped_text,
        not_removed,
    }
}

/// True when a cut plays none of an item's middle and covers at least half
/// of it: less, and the repetition stays in the recording.
fn cut_removes(cuts: &[(FrameIdx, FrameIdx)], item: &TimelineWord) -> bool {
    let mid = middle(item);
    cuts.iter().any(|&(s, e)| {
        (s as f64) <= mid
            && mid < (e as f64)
            && ((e as f64).min(item.end) - (s as f64).max(item.start))
                >= (item.end - item.start) / 2.0
    })
}

/// True when two items' protected spans overlap: a cut removing one lies
/// inside the other's core, so the two utterances share their boundary.
fn protected_spans_overlap(a: &TimelineWord, b: &TimelineWord, margin: f64) -> bool {
    let (a_start, a_end) = protected_span(a, margin);
    let (b_start, b_end) = protected_span(b, margin);
    a_start < b_end && b_start < a_end
}

/// The boundary between the two spoken items of an overlapping pair, in
/// timeline frames: the quietest window of their union at least
/// `DIP_DROP_DB` below the loudest window on each side. `None` without
/// audio for the union, or without such a window.
fn find_dip(clips: &[ClipAudio], from: f64, to: f64) -> Option<f64> {
    // One clip plays the union: the one holding its middle holds both
    // utterances.
    let clip = clips
        .iter()
        .find(|c| ((c.span.0 as f64)..(c.span.1 as f64)).contains(&((from + to) / 2.0)))?;
    let to_window = |frame: f64| {
        (clip.media_at_start + (frame - clip.span.0 as f64) / clip.frames_per_media_sec)
            / WINDOW_SECS
    };
    let to_frame =
        |media: f64| clip.span.0 as f64 + (media - clip.media_at_start) * clip.frames_per_media_sec;
    let first = to_window(from).floor().max(0.0) as usize;
    let last = to_window(to)
        .ceil()
        .max(0.0)
        .min((clip.levels_db.len().saturating_sub(1)) as f64) as usize;
    let mut best: Option<(f32, f64)> = None;
    for window in first..last {
        let Some(&level) = clip.levels_db.get(window) else {
            continue;
        };
        let left = clip.levels_db[first..window]
            .iter()
            .copied()
            .fold(f32::MIN, f32::max);
        let right = clip.levels_db[window + 1..=last]
            .iter()
            .copied()
            .fold(f32::MIN, f32::max);
        if left - level < DIP_DROP_DB || right - level < DIP_DROP_DB {
            continue;
        }
        let start = to_frame(window as f64 * WINDOW_SECS).max(from);
        let end = to_frame((window + 1) as f64 * WINDOW_SECS).min(to);
        if start >= end {
            continue;
        }
        let centre = (start + end) / 2.0;
        if best.is_none_or(|(best_level, _)| level < best_level) {
            best = Some((level, centre));
        }
    }
    best.map(|(_, centre)| centre)
}

/// The cut emptying the gap between two kept items: the gap as it is when
/// nothing was dropped in it and it is no longer than `max_pause + min_cut`
/// (a pause only slightly over `max_pause` stays whole), else shrunk so
/// `max_pause` of pause remains, always containing the dropped items whole.
fn gap_cut(
    end: f64,
    start: f64,
    dropped: &[&TimelineWord],
    half: f64,
    max_pause: f64,
    min_cut: f64,
) -> (f64, f64) {
    let gap = (start - end).max(0.0);
    if dropped.is_empty() {
        return if gap >= max_pause + min_cut {
            (end + half, start - half)
        } else {
            (end, end)
        };
    }
    let spans: Vec<(f64, f64)> = dropped
        .iter()
        .map(|d| (d.start.max(end), d.end.min(start)))
        .collect();
    let covered: f64 = spans.iter().map(|&(s, e)| e - s).sum();
    let kept_side = half.min((gap - covered) / 2.0).max(0.0);
    let first = spans.iter().map(|&(s, _)| s).fold(f64::MAX, f64::min);
    let last = spans.iter().map(|&(_, e)| e).fold(f64::MIN, f64::max);
    ((end + kept_side).min(first), (start - kept_side).max(last))
}

/// Moves `edge` to the centre of the quietest audio window near it: within
/// `SEARCH_SECS` around it and inside `allowed`, never crossing a kept item's
/// protected span — the outer `WORD_MARGIN_SECS` of a word may be silence —
/// and never across a clip edge. The edge itself when no window qualifies.
fn refine_edge(
    edge: f64,
    allowed: Range<f64>,
    kept_holes: &[(f64, f64)],
    clips: &[ClipAudio],
    fps: f64,
) -> f64 {
    let search =
        (edge - SEARCH_SECS * fps).max(allowed.start)..(edge + SEARCH_SECS * fps).min(allowed.end);
    let holes: Vec<(f64, f64)> = kept_holes.iter().copied().filter(|&(s, e)| s < e).collect();
    // The connected stretch of `allowed` containing `edge`: a cut spans from
    // its edge across everything between, so moving past a hole would put
    // the hole's word inside the cut.
    let mut lo = allowed.start;
    let mut hi = allowed.end;
    for &(hole_start, hole_end) in &holes {
        if hole_start < edge && edge < hole_end {
            return edge;
        }
        if hole_end <= edge {
            lo = lo.max(hole_end);
        }
        if hole_start >= edge {
            hi = hi.min(hole_start);
        }
    }
    let mut best: Option<(f32, f64)> = None;
    for clip in clips {
        // Only the clip the edge is in: the search never crosses a clip edge.
        if !(clip.span.0 as f64..clip.span.1 as f64).contains(&edge) {
            continue;
        }
        let to_media = |frame: f64| {
            clip.media_at_start + (frame - clip.span.0 as f64) / clip.frames_per_media_sec
        };
        let to_frame = |media: f64| {
            clip.span.0 as f64 + (media - clip.media_at_start) * clip.frames_per_media_sec
        };
        let first = (to_media(search.start) / WINDOW_SECS).floor().max(0.0) as usize;
        let last = ((to_media(search.end) / WINDOW_SECS).ceil() as usize)
            .min(clip.levels_db.len().saturating_sub(1));
        for window in first..=last {
            let Some(&level) = clip.levels_db.get(window) else {
                continue;
            };
            let from = to_frame(window as f64 * WINDOW_SECS)
                .max(search.start)
                .max(clip.span.0 as f64);
            let to = to_frame((window + 1) as f64 * WINDOW_SECS)
                .min(search.end)
                .min(clip.span.1 as f64);
            if from >= to {
                continue;
            }
            for (part_start, part_end) in subtract(from, to, &holes) {
                // A part wholly outside the edge's stretch would move it
                // across a hole's word.
                if part_start < lo || part_end > hi {
                    continue;
                }
                let centre = (part_start + part_end) / 2.0;
                if best.is_none_or(|(best_level, _)| level < best_level) {
                    best = Some((level, centre));
                }
            }
        }
    }
    best.map(|(_, centre)| centre).unwrap_or(edge)
}

/// An edge within `MIN_PAUSE_CUT_SECS` of a clip edge snaps onto it, when
/// no kept item's protected span lies between: a cut leaves no sliver clips.
fn snap(edge: FrameIdx, holes: &[(f64, f64)], fps: f64, clips: &[ClipAudio]) -> FrameIdx {
    let reach = MIN_PAUSE_CUT_SECS * fps;
    clips
        .iter()
        .flat_map(|clip| [clip.span.0, clip.span.1])
        .find(|&clip_edge| {
            ((edge - clip_edge).unsigned_abs() as f64) < reach
                && !kept_protected_between(
                    (edge.min(clip_edge)) as f64,
                    (edge.max(clip_edge)) as f64,
                    holes,
                )
        })
        .unwrap_or(edge)
}

/// The span of a kept item cuts must stay out of: its inner span, or for a
/// word too short for one its middle third — never empty, so short kept
/// words ("e", "Si") are never cut.
fn protected_span(item: &TimelineWord, margin: f64) -> (f64, f64) {
    let (start, end) = (item.start + margin, item.end - margin);
    if start < end {
        (start, end)
    } else {
        let third = (item.end - item.start) / 3.0;
        (item.start + third, item.end - third)
    }
}

/// True when a kept item's protected span reaches into `(from, to)`.
fn kept_protected_between(from: f64, to: f64, holes: &[(f64, f64)]) -> bool {
    from < to
        && holes
            .iter()
            .any(|&(start, end)| start < end && start < to && end > from)
}

/// `[from, to)` minus the holes, in order.
fn subtract(from: f64, to: f64, holes: &[(f64, f64)]) -> Vec<(f64, f64)> {
    let mut parts = vec![(from, to)];
    for &(hole_start, hole_end) in holes {
        let mut out = Vec::new();
        for (start, end) in parts {
            if hole_end <= start || hole_start >= end {
                out.push((start, end));
                continue;
            }
            if hole_start > start {
                out.push((start, hole_start));
            }
            if hole_end < end {
                out.push((hole_end, end));
            }
        }
        parts = out;
    }
    parts.retain(|&(start, end)| start < end);
    parts
}

/// Overlapping, touching, or within `MIN_PAUSE_CUT_SECS` with no kept item's
/// protected span between: one range.
fn merge(cuts: &mut Vec<(FrameIdx, FrameIdx)>, holes: &[(f64, f64)], fps: f64) {
    cuts.sort();
    let mut merged: Vec<(FrameIdx, FrameIdx)> = Vec::with_capacity(cuts.len());
    for (start, end) in cuts.drain(..) {
        match merged.last_mut() {
            Some((_, last_end))
                if ((start - *last_end) as f64) < MIN_PAUSE_CUT_SECS * fps
                    && !kept_protected_between(*last_end as f64, start as f64, holes) =>
            {
                *last_end = (*last_end).max(end);
            }
            _ => merged.push((start, end)),
        }
    }
    *cuts = merged;
}

#[cfg(test)]
#[path = "tests/word_cuts.rs"]
mod tests;
