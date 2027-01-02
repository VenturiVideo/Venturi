//! Where the cuts go when the agent chose what to drop by words: each cut
//! edge at quiet audio near the boundary, and the pauses between kept items
//! shortened in the same pass, measured on the audio where there is any.
//! Pure planning — items and levels in, cut ranges out, no media decoded.

use std::ops::Range;

use vv_core::FrameIdx;
use vv_vad::WINDOW_SECS;

use crate::silence::WORD_MARGIN_SECS;
use crate::transcript::{MIN_PLAYED_SECS, TimelineWord};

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
/// A clip's noise floor is this percentile of its levels.
const NOISE_FLOOR_PERCENTILE: f64 = 0.1;
/// Room tone wobbles a few dB over its floor; a breath is louder.
const QUIET_MARGIN_DB: f32 = 8.0;
/// A clip has quiet only when its speech is this far over its floor: in a
/// clip with almost no silence the floor percentile is speech. A gate, not
/// a cap per window: real room tone sits only ~20 dB under the speech.
const MIN_SPEECH_OVER_FLOOR_DB: f32 = 12.0;
/// Where Remove Silences ends speech (its 0.5 threshold minus hysteresis):
/// a whisper near the floor is not quiet.
const QUIET_MAX_SPEECH_PROB: f32 = 0.35;
/// Silero's probability stays high this long after speech ends: a window
/// counts as without speech when any window this close after it is.
const VAD_LAG_SECS: f64 = 0.3;
/// Windows at least this probable are speech, for the clip's speech level.
const SPEECH_PROB: f32 = 0.5;
/// The speech level without speech probabilities: the loud end of the clip.
const SPEECH_LEVEL_PERCENTILE: f64 = 0.9;
/// A sound alone in a pause, under no item, is a stray when it lasts at
/// most this long: a longer one could be speech.
const STRAY_MAX_SECS: f64 = 0.25;
/// And when this much quiet surrounds it: a word's tail, or a consonant
/// after a stop closure, is closer to its word.
const STRAY_GAP_SECS: f64 = 0.2;
/// A removed item's cut edge moves to quiet audio within this many seconds:
/// about the error of the transcript's word bounds.
const QUIET_EDGE_SECS: f64 = 0.25;

/// One clip's audio over its timeline span: `levels_db[i]` is the RMS
/// (dBFS) of the media seconds `i * WINDOW_SECS` to `(i + 1) * WINDOW_SECS`.
pub struct ClipAudio<'a> {
    /// `[start, end)` timeline frames the clip plays.
    pub span: (FrameIdx, FrameIdx),
    /// Media seconds at `span.0`.
    pub media_at_start: f64,
    /// Timeline frames per media second (the timeline fps over the speed).
    pub frames_per_media_sec: f64,
    pub levels_db: &'a [f32],
    /// Speech probability of the same windows; empty when unknown.
    pub speech_probs: &'a [f32],
    /// Zero-crossing rate of the same windows, for `breaths`; empty when
    /// unknown.
    pub crossing_rates: &'a [f32],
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
/// around each cut edge. Where a clip has levels, a pause is its quiet
/// audio, not the gap between transcript bounds; elsewhere the gap.
/// Items the cuts leave playing come back in `CutPlan::not_removed` instead
/// of `dropped`.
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
    let audio = AudioMap::new(clips, items);
    let mut holes: Vec<(f64, f64)> = kept
        .iter()
        .map(|k| audible_core(k, margin, &audio))
        .collect();
    // A dropped item whose protected span overlaps a kept one's: no cut
    // removes it without entering the kept core, so the audio dip between
    // the two spoken items, when there is one, is the boundary — and the
    // kept item is protected from the dip, not from its transcript bounds.
    // Without a dip, or with the cut up to it entering another kept core or
    // leaving the paired one nothing, the item is left uncut and answers as
    // not removed.
    let mut bypassed: Vec<&TimelineWord> = Vec::new();
    let mut dips: Vec<(f64, f64)> = Vec::new();
    // Per kept item, the rounded edges its dip cuts reach to from each side.
    let mut dip_reach = vec![(f64::NEG_INFINITY, f64::INFINITY); kept.len()];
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
        let before = middle(d) < middle(k);
        let cut = if before { (d.start, dip) } else { (dip, d.end) };
        // The item may overlap other kept items too, and the dip of this pair
        // lie in one of their cores.
        let mut others = holes.clone();
        others.remove(ki);
        if kept_protected_between(cut.0.round(), cut.1.round(), &others) {
            continue;
        }
        // Dips from both sides must leave the kept item something to play.
        let (mut core, mut reach) = (holes[ki], dip_reach[ki]);
        if before {
            core.0 = core.0.max(dip);
            reach.0 = reach.0.max(cut.1.round());
        } else {
            core.1 = core.1.min(dip);
            reach.1 = reach.1.min(cut.0.round());
        }
        if core.0 >= core.1 || reach.0 >= reach.1 {
            continue;
        }
        holes[ki] = core;
        dip_reach[ki] = reach;
        dips.push(cut);
    }
    // The planned cuts, in fractional frames, each with the dropped items
    // it must contain whole. Pauses with nothing dropped in them are left
    // to `trim_pauses` where there is audio.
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
                if stop > 0.0 && (!before.is_empty() || !audio.covers(item.start / 2.0)) {
                    planned.push((0.0, stop, before));
                }
            }
            Some(end) => {
                let between: Vec<&TimelineWord> = dropped
                    .iter()
                    .filter(|d| (end..item.start).contains(&middle(d)) && !bypassed.contains(d))
                    .copied()
                    .collect();
                if between.is_empty() && audio.covers((end + item.start) / 2.0) {
                    last_end = Some(item.end);
                    continue;
                }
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
        if start < length as f64
            && (!after.is_empty() || !audio.covers((end + length as f64) / 2.0))
        {
            planned.push((start, length as f64, after));
        }
    }
    let mut placed: Vec<(f64, f64, f64, f64)> = Vec::new();
    // Per placed cut, the span of the dropped items it must contain.
    let mut needed: Vec<(f64, f64)> = Vec::new();
    for (planned_start, planned_end, dropped_in) in planned {
        needed.push(
            dropped_in
                .iter()
                .fold((f64::INFINITY, f64::NEG_INFINITY), |(s, e), d| {
                    (s.min(d.start), e.max(d.end))
                }),
        );
        // The dropped items bound each edge: placement may shave at most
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
        // to place around them.
        let start = if planned_start > 0.0 {
            place_edge(
                planned_start,
                f64::NEG_INFINITY..start_bound,
                &holes,
                &audio,
                clips,
                fps,
            )
        } else {
            planned_start
        };
        let end = if planned_end < length as f64 {
            place_edge(
                planned_end,
                end_bound..f64::INFINITY,
                &holes,
                &audio,
                clips,
                fps,
            )
        } else {
            planned_end
        };
        // If placement inverted them, keep the planned edges.
        let (start, end) = if start < end {
            (start, end)
        } else {
            (planned_start, planned_end)
        };
        placed.push((planned_start, planned_end, start, end));
    }
    let removals: Vec<Removal> = placed
        .iter()
        .zip(&needed)
        .map(|(&(_, _, start, end), &needed)| ((start, end), needed))
        .chain(dips.iter().map(|&dip| (dip, dip)))
        .collect();
    let Trimmed {
        cuts: pauses,
        listed,
    } = trim_pauses(
        &audio,
        &holes,
        &kept,
        &removals,
        half,
        min_cut,
        length as f64,
    );
    // Snapping and merging never cross a kept core, nor sound outside the
    // dropped items: a pause trim must not take a breath or a word's tail.
    let dropped_spans: Vec<(f64, f64)> = dropped.iter().map(|d| (d.start, d.end)).collect();
    let mut guards = holes.clone();
    guards.extend(listed);
    for &(start, end) in &audio.sound {
        guards.extend(subtract(start, end, &dropped_spans));
    }
    let pause_cut = |(start, end): Span| {
        let rounded = (start.round() as FrameIdx, end.round() as FrameIdx);
        let snapped = (
            snap(rounded.0, &guards, fps, clips),
            snap(rounded.1, &guards, fps, clips),
        );
        [snapped, rounded]
            .into_iter()
            .find(|&(s, e)| s < e && !kept_protected_between(s as f64, e as f64, &holes))
    };
    let mut cuts = Vec::new();
    // Runs whose moved cut stands for their removals, less the quiet given
    // back; only once it survives the check above.
    let mut replaced: Vec<Span> = Vec::new();
    for pause in pauses {
        if let Some(cut) = pause_cut(pause.cut) {
            cuts.push(cut);
            replaced.extend(pause.replaces);
        } else if let Some(cut) = pause.default.and_then(pause_cut) {
            cuts.push(cut);
        }
    }
    for (planned_start, planned_end, start, end) in placed {
        if replaced
            .iter()
            .any(|&(run_start, run_end)| run_start <= start && end <= run_end)
        {
            continue;
        }
        let (start, end) = (
            snap(start.round() as FrameIdx, &guards, fps, clips),
            snap(end.round() as FrameIdx, &guards, fps, clips),
        );
        // Placement and snapping keep the edges out of the kept words'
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
    // no placement, the bounds around it are the ones that lie.
    for &(start, end) in &dips {
        if start < end {
            cuts.push((start.round() as FrameIdx, end.round() as FrameIdx));
        }
    }
    merge(&mut cuts, &guards, fps);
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

/// Which audio of the clips with levels is quiet and which sounds, in
/// timeline frames, each list sorted and merged.
#[derive(Default)]
struct AudioMap {
    quiet: Vec<(f64, f64)>,
    sound: Vec<(f64, f64)>,
    /// The spans of the clips with levels.
    spans: Vec<(f64, f64)>,
    /// Each span's timeline frames per media second.
    rates: Vec<f64>,
}

impl AudioMap {
    fn new(clips: &[ClipAudio], items: &[TimelineWord]) -> Self {
        let mut map = Self::default();
        for clip in clips {
            let Some((windows, threshold, speech_level)) = quiet_threshold(clip) else {
                continue;
            };
            let loud: Vec<bool> = windows
                .clone()
                .map(|w| smoothed_level(clip.levels_db, w) > threshold)
                .collect();
            let audible: Vec<bool> = windows
                .clone()
                .map(|w| {
                    smoothed_level(clip.levels_db, w)
                        > threshold - crate::breaths::AUDIBLE_UNDER_QUIET_DB
                })
                .collect();
            let under_item: Vec<bool> = windows
                .clone()
                .map(|w| {
                    let middle = timeline_frame(clip, (w as f64 + 0.5) * WINDOW_SECS);
                    items
                        .iter()
                        .any(|item| item.start <= middle && middle < item.end)
                })
                .collect();
            let breaths = crate::breaths::breaths(
                windows.clone(),
                &loud,
                &audible,
                &under_item,
                clip.levels_db,
                clip.crossing_rates,
                speech_level,
            );
            let (span_start, span_end) = (clip.span.0 as f64, clip.span.1 as f64);
            map.spans.push((span_start, span_end));
            map.rates.push(clip.frames_per_media_sec);
            let lag = (VAD_LAG_SECS / WINDOW_SECS).round() as usize;
            let mut played: Vec<Played> = Vec::new();
            for window in windows {
                let from = timeline_frame(clip, window as f64 * WINDOW_SECS).max(span_start);
                let mut to = timeline_frame(clip, (window + 1) as f64 * WINDOW_SECS).min(span_end);
                // Past the stream's last window the clip plays no audio: the
                // pause runs on into the next clip.
                if window + 1 == clip.levels_db.len() {
                    to = span_end;
                }
                if from >= to {
                    continue;
                }
                let probs = clip
                    .speech_probs
                    .get(window..(window + lag + 1).min(clip.speech_probs.len()))
                    .unwrap_or(&[]);
                let quiet = (smoothed_level(clip.levels_db, window) <= threshold
                    && (probs.is_empty()
                        || probs.iter().any(|&prob| prob < QUIET_MAX_SPEECH_PROB)))
                    || breaths.iter().any(|breath| breath.contains(&window));
                let prob = clip.speech_probs.get(window).copied().unwrap_or(1.0);
                played.push(Played {
                    from,
                    to,
                    quiet,
                    prob,
                });
            }
            // After the breaths: a stray is judged by the quiet around it as
            // the pause trim will see it, breaths included.
            absorb_strays(&mut played, items);
            for Played {
                from, to, quiet, ..
            } in played
            {
                if quiet {
                    map.quiet.push((from, to));
                } else {
                    map.sound.push((from, to));
                }
            }
        }
        join(&mut map.quiet);
        join(&mut map.sound);
        map
    }

    fn covers(&self, frame: f64) -> bool {
        self.spans
            .iter()
            .any(|&(start, end)| start <= frame && frame < end)
    }

    /// The end of the quiet stretch `frame` is in, else `frame`.
    fn quiet_end(&self, frame: f64) -> f64 {
        self.quiet
            .iter()
            .find(|&&(start, end)| start <= frame + 1e-6 && frame < end)
            .map_or(frame, |&(_, end)| end)
    }

    /// The start of the quiet stretch ending at or after `frame`, else
    /// `frame`.
    fn quiet_start(&self, frame: f64) -> f64 {
        self.quiet
            .iter()
            .find(|&&(start, end)| start < frame && frame <= end + 1e-6)
            .map_or(frame, |&(start, _)| start)
    }

    /// The timeline frames of `MIN_PLAYED_SECS` at `frame`.
    fn min_played(&self, frame: f64) -> f64 {
        let rate = self
            .spans
            .iter()
            .position(|&(start, end)| start <= frame && frame < end)
            .map_or(0.0, |i| self.rates[i]);
        MIN_PLAYED_SECS * rate
    }

    fn quiet_within(&self, from: f64, to: f64) -> &[(f64, f64)] {
        let first = self.quiet.partition_point(|&(_, end)| end <= from);
        let last = self.quiet.partition_point(|&(start, _)| start < to);
        &self.quiet[first..last.max(first)]
    }
}

/// A window a clip plays, in timeline frames.
struct Played {
    from: f64,
    to: f64,
    quiet: bool,
    prob: f32,
}

/// Marks quiet the stray sounds among a clip's `played` windows: short,
/// with quiet on both sides, under no item and not speech to the VAD, however
/// loud: key presses and clicks are as loud as speech. One alone in a pause
/// would otherwise split it in two pauses, each keeping its quiet next to
/// the click: a clip of nothing between two cuts.
fn absorb_strays(played: &mut [Played], items: &[TimelineWord]) {
    let gap = (STRAY_GAP_SECS / WINDOW_SECS).ceil() as usize;
    let longest = (STRAY_MAX_SECS / WINDOW_SECS).floor() as usize;
    let mut at = 0;
    while at < played.len() {
        if played[at].quiet {
            at += 1;
            continue;
        }
        let end = (at..played.len())
            .find(|&i| played[i].quiet)
            .unwrap_or(played.len());
        // `take(gap)`: absorbed clicks turn quiet, and a pause full of them
        // would be walked over again for each.
        let quiet_before = played[..at]
            .iter()
            .rev()
            .take(gap)
            .take_while(|w| w.quiet)
            .count();
        let quiet_after = played[end..]
            .iter()
            .take(gap)
            .take_while(|w| w.quiet)
            .count();
        let (from, to) = (played[at].from, played[end - 1].to);
        let stray = end - at <= longest
            && quiet_before >= gap
            && quiet_after >= gap
            && played[at..end].iter().all(|w| w.prob < SPEECH_PROB)
            && !items.iter().any(|item| item.start < to && from < item.end);
        if stray {
            for window in &mut played[at..end] {
                window.quiet = true;
            }
        }
        at = end;
    }
}

/// The windows a clip plays, the level at or under which they are quiet,
/// and the clip's speech level; `None` without levels.
fn quiet_threshold(clip: &ClipAudio) -> Option<(Range<usize>, f32, f32)> {
    let to_window = |frame: FrameIdx| media_secs(clip, frame as f64) / WINDOW_SECS;
    let first = to_window(clip.span.0).floor().max(0.0) as usize;
    let end = (to_window(clip.span.1).ceil().max(0.0) as usize).min(clip.levels_db.len());
    if first >= end {
        return None;
    }
    let levels = &clip.levels_db[first..end];
    let mut sorted = levels.to_vec();
    sorted.sort_by(f32::total_cmp);
    let floor = percentile(&sorted, NOISE_FLOOR_PERCENTILE);
    let probs = clip
        .speech_probs
        .get(first..end.min(clip.speech_probs.len()))
        .unwrap_or(&[]);
    let mut speech: Vec<f32> = levels
        .iter()
        .zip(probs)
        .filter(|&(_, &prob)| prob >= SPEECH_PROB)
        .map(|(&level, _)| level)
        .collect();
    let speech_level = if speech.is_empty() {
        percentile(&sorted, SPEECH_LEVEL_PERCENTILE)
    } else {
        speech.sort_by(f32::total_cmp);
        percentile(&speech, 0.5)
    };
    let threshold = if speech_level - floor >= MIN_SPEECH_OVER_FLOOR_DB {
        floor + QUIET_MARGIN_DB
    } else {
        f32::NEG_INFINITY
    };
    Some((first..end, threshold, speech_level))
}

/// The median of the window and its neighbours: room tone has one-window
/// spikes that would split a pause.
pub(crate) fn smoothed_level(levels_db: &[f32], window: usize) -> f32 {
    let mut near = [
        levels_db[window.saturating_sub(1)],
        levels_db[window],
        levels_db[(window + 1).min(levels_db.len() - 1)],
    ];
    near.sort_by(f32::total_cmp);
    near[1]
}

/// `sorted` must not be empty.
fn percentile(sorted: &[f32], fraction: f64) -> f32 {
    sorted[((sorted.len() - 1) as f64 * fraction).round() as usize]
}

fn media_secs(clip: &ClipAudio, frame: f64) -> f64 {
    clip.media_at_start + (frame - clip.span.0 as f64) / clip.frames_per_media_sec
}

fn timeline_frame(clip: &ClipAudio, media: f64) -> f64 {
    clip.span.0 as f64 + (media - clip.media_at_start) * clip.frames_per_media_sec
}

/// Sorts the ranges and joins those overlapping or touching.
fn join(ranges: &mut Vec<(f64, f64)>) {
    ranges.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut joined: Vec<(f64, f64)> = Vec::with_capacity(ranges.len());
    for &(start, end) in ranges.iter() {
        match joined.last_mut() {
            Some((_, last_end)) if start <= *last_end + 1e-6 => *last_end = last_end.max(end),
            _ => joined.push((start, end)),
        }
    }
    *ranges = joined;
}

/// A kept item's protected span without the quiet audio at its ends: the
/// transcript bounds often reach over silence, and only silence is given
/// up. All of it when it is quiet in pieces — the transcript heard a word
/// there; none when one quiet stretch holds all of it: the transcript
/// misplaced the word next to its sound.
fn audible_core(item: &TimelineWord, margin: f64, audio: &AudioMap) -> (f64, f64) {
    let span = protected_span(item, margin);
    let quiet = audio.quiet_within(span.0, span.1);
    if let [(start, end)] = *quiet
        && start <= span.0
        && span.1 <= end
    {
        return (middle(item), middle(item));
    }
    let audible = subtract(span.0, span.1, quiet);
    match (audible.first(), audible.last()) {
        (Some(&(start, _)), Some(&(_, end))) => (start, end),
        _ => span,
    }
}

type Span = (f64, f64);
/// A removal's cut and the span of the dropped items it must contain.
type Removal = (Span, Span);

/// What `trim_pauses` gives.
struct Trimmed {
    cuts: Vec<PauseCut>,
    /// The kept items shown by moving the quiet kept (`listing_keeps`).
    listed: Vec<Span>,
}

struct PauseCut {
    cut: Span,
    /// When `cut` was moved to show kept items: the cut it was moved from.
    default: Option<Span>,
    /// When the moved run held removals: the run, whose cut replaces theirs.
    replaces: Option<Span>,
}

/// The cuts shortening the pauses measured on the audio: every quiet
/// stretch outside the kept cores, joined with the removals it touches,
/// keeps half of `max_pause` next to the sound on each side (none at the
/// timeline's ends). Only quiet audio is added to the removals.
fn trim_pauses(
    audio: &AudioMap,
    holes: &[(f64, f64)],
    kept: &[&TimelineWord],
    removals: &[Removal],
    half: f64,
    min_cut: f64,
    length: f64,
) -> Trimmed {
    let mut pieces: Vec<(f64, f64, Option<Span>)> = audio
        .quiet
        .iter()
        .flat_map(|&(start, end)| subtract(start, end, holes))
        .map(|(start, end)| (start, end, None))
        .collect();
    let mut trimmed = Trimmed {
        cuts: Vec::new(),
        listed: Vec::new(),
    };
    if pieces.is_empty() {
        return trimmed;
    }
    pieces.extend(
        removals
            .iter()
            .map(|&((start, end), needed)| (start, end, Some(needed))),
    );
    pieces.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut next = 0;
    while next < pieces.len() {
        let run_start = pieces[next].0;
        let mut run_end = run_start;
        let mut removed: Option<(f64, f64)> = None;
        let mut needed = (f64::INFINITY, f64::NEG_INFINITY);
        while let Some(&(start, end, removal)) = pieces.get(next) {
            if start > run_end + 1e-6 {
                break;
            }
            run_end = run_end.max(end);
            if let Some((needed_start, needed_end)) = removal {
                removed = Some(removed.map_or((start, end), |(s, e)| (s.min(start), e.max(end))));
                needed = (needed.0.min(needed_start), needed.1.max(needed_end));
            }
            next += 1;
        }
        let run = (run_start, run_end);
        let keeps = (
            if run_start <= 0.0 { 0.0 } else { half },
            if run_end >= length { 0.0 } else { half },
        );
        let cut_with = |(keep_start, keep_end): (f64, f64), give_back: bool| {
            let (from, to) = (run_start + keep_start, run_end - keep_end);
            let cut = match removed {
                None => (to - from >= min_cut).then_some((from, to)),
                // Giving back a removal's end: only quiet, never its items.
                Some((first, last)) => Some((
                    if first - from >= min_cut {
                        from
                    } else if give_back && from > first {
                        from.min(needed.0).min(audio.quiet_end(first)).max(first)
                    } else {
                        first
                    },
                    if to - last >= min_cut {
                        to
                    } else if give_back && to < last {
                        to.max(needed.1).max(audio.quiet_start(last)).min(last)
                    } else {
                        last
                    },
                )),
            };
            cut.filter(|&(start, end)| start < end)
        };
        let Some(default) = cut_with(keeps, false) else {
            continue;
        };
        let mut cut = PauseCut {
            cut: default,
            default: None,
            replaces: None,
        };
        let hidden: Vec<&TimelineWord> = kept
            .iter()
            .copied()
            .filter(|&item| hides(default, item, audio))
            .collect();
        if !hidden.is_empty()
            && let Some(moved) = listing_keeps(&hidden, run, keeps, 2.0 * half, audio)
            && let Some(moved_cut) = cut_with(moved, true)
        {
            let shown: Vec<(f64, f64)> = hidden
                .iter()
                .filter(|item| !hides(moved_cut, item, audio))
                .map(|item| (item.start, item.end))
                .collect();
            // Against the cuts already placed too: two moves, each fine alone,
            // could together hide a word.
            let with = |cut: Span| {
                let mut cuts: Vec<Span> = trimmed.cuts.iter().map(|placed| placed.cut).collect();
                cuts.push(cut);
                cuts
            };
            let (with_default, with_moved) = (with(default), with(moved_cut));
            let trades = kept.iter().any(|item| {
                !hidden_by(&with_default, item, audio) && hidden_by(&with_moved, item, audio)
            });
            if !shown.is_empty() && !trades {
                cut = PauseCut {
                    cut: moved_cut,
                    default: Some(default),
                    replaces: removed.map(|_| run),
                };
                trimmed.listed.extend(shown);
            }
        }
        trimmed.cuts.push(cut);
    }
    trimmed
}

/// True when `cut` leaves `item` unlisted by `track_words`: its middle cut
/// and less than `MIN_PLAYED_SECS` of it played on either side.
fn hides(cut: (f64, f64), item: &TimelineWord, audio: &AudioMap) -> bool {
    let need = audio.min_played(middle(item)) - 1e-6;
    let (start, end) = (cut.0.round(), cut.1.round());
    (start..end).contains(&middle(item))
        && start.min(item.end) - item.start < need
        && item.end - end.max(item.start) < need
}

/// `hides` for several cuts: every piece of `item` they leave plays too
/// little of it.
fn hidden_by(cuts: &[Span], item: &TimelineWord, audio: &AudioMap) -> bool {
    let need = audio.min_played(middle(item)) - 1e-6;
    let mut rounded: Vec<Span> = cuts
        .iter()
        .map(|&(start, end)| (start.round(), end.round()))
        .collect();
    rounded.sort_by(|a, b| a.0.total_cmp(&b.0));
    if !rounded
        .iter()
        .any(|&(start, end)| (start..end).contains(&middle(item)))
    {
        return false;
    }
    let mut at = item.start;
    for (start, end) in rounded {
        if start.min(item.end) - at >= need {
            return false;
        }
        at = at.max(end);
    }
    item.end - at < need
}

/// The quiet to keep at each end of `run` so `track_words` still lists the
/// `hidden` items, each from its nearer end, the other end keeping less to
/// stay within `budget`; `None` when not one of them fits. When not all fit,
/// the cheapest are listed: the costlier lie further into the quiet, where
/// Parakeet misplaced them. Parakeet often puts a short word in the quiet
/// next to its sound, which the default `keeps` would cut away.
fn listing_keeps(
    hidden: &[&TimelineWord],
    run: (f64, f64),
    keeps: (f64, f64),
    budget: f64,
    audio: &AudioMap,
) -> Option<(f64, f64)> {
    // `(keep from the start, keep from the end)`, one of them 0.
    let mut needs: Vec<(f64, f64)> = hidden
        .iter()
        .map(|item| {
            let need = audio.min_played(middle(item));
            // Whole frames: the cut edges are rounded. Only the middle has
            // to lie strictly before the cut.
            let from_start =
                (middle(item).floor() + 1.0).min((item.start + need - 1e-6).ceil()) - run.0;
            let from_end = run.1 - middle(item).max(item.end - need).floor();
            if from_start <= from_end {
                (from_start, 0.0)
            } else {
                (0.0, from_end)
            }
        })
        .collect();
    needs.sort_by(|a, b| (a.0 + a.1).total_cmp(&(b.0 + b.1)));
    let (mut need_start, mut need_end) = (0.0_f64, 0.0_f64);
    for (start, end) in needs {
        let (with_start, with_end) = (need_start.max(start), need_end.max(end));
        if with_start + with_end <= budget {
            (need_start, need_end) = (with_start, with_end);
        }
    }
    if need_start == 0.0 && need_end == 0.0 {
        return None;
    }
    let start = need_start.max(keeps.0.min(budget - need_end));
    let end = need_end.max(keeps.1.min(budget - need_start));
    Some((start.max(0.0), end.max(0.0)))
}

/// A removal's edge: the nearest quiet audio within `QUIET_EDGE_SECS`, else
/// the quietest window near it (`refine_edge`).
fn place_edge(
    edge: f64,
    allowed: Range<f64>,
    holes: &[(f64, f64)],
    audio: &AudioMap,
    clips: &[ClipAudio],
    fps: f64,
) -> f64 {
    quiet_edge(edge, allowed.clone(), holes, audio, fps)
        .unwrap_or_else(|| refine_edge(edge, allowed, holes, clips, fps))
}

/// The quiet point nearest `edge` within `QUIET_EDGE_SECS`, inside
/// `allowed`, crossing no kept core; at least half a window into the quiet
/// so the cut misses the decay of the sound next to it.
fn quiet_edge(
    edge: f64,
    allowed: Range<f64>,
    holes: &[(f64, f64)],
    audio: &AudioMap,
    fps: f64,
) -> Option<f64> {
    let (lo, hi) = free_stretch(edge, holes)?;
    let reach = QUIET_EDGE_SECS * fps;
    let lo = lo.max(allowed.start).max(edge - reach);
    let hi = hi.min(allowed.end).min(edge + reach);
    let half_window = WINDOW_SECS * fps / 2.0;
    audio
        .quiet_within(lo, hi)
        .iter()
        .filter_map(|&(start, end)| {
            let inset = half_window.min((end - start) / 2.0);
            let (from, to) = ((start + inset).max(lo), (end - inset).min(hi));
            (from <= to).then(|| edge.clamp(from, to))
        })
        .min_by(|a, b| (a - edge).abs().total_cmp(&(b - edge).abs()))
}

/// The stretch between the kept cores around `edge`: a cut spans from its
/// edge across everything between, so moving past a core would put its
/// word inside the cut. `None` when `edge` is inside a core.
fn free_stretch(edge: f64, holes: &[(f64, f64)]) -> Option<(f64, f64)> {
    let mut lo = f64::NEG_INFINITY;
    let mut hi = f64::INFINITY;
    for &(hole_start, hole_end) in holes.iter().filter(|&&(s, e)| s < e) {
        if hole_start < edge && edge < hole_end {
            return None;
        }
        if hole_end <= edge {
            lo = lo.max(hole_end);
        }
        if hole_start >= edge {
            hi = hi.min(hole_start);
        }
    }
    Some((lo, hi))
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
    let Some((lo, hi)) = free_stretch(edge, &holes) else {
        return edge;
    };
    let (lo, hi) = (lo.max(allowed.start), hi.min(allowed.end));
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
/// none of `holes` lies between: a cut leaves no sliver clips.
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

/// True when one of `holes` reaches into `(from, to)`.
fn kept_protected_between(from: f64, to: f64, holes: &[(f64, f64)]) -> bool {
    from < to
        && holes
            .iter()
            .any(|&(start, end)| start < end && start < to && end > from)
}

/// `[from, to)` minus the holes, in order.
fn subtract(from: f64, to: f64, holes: &[(f64, f64)]) -> Vec<(f64, f64)> {
    let mut parts = vec![(from, to)];
    for &(hole_start, hole_end) in holes
        .iter()
        .filter(|&&(start, end)| start < to && end > from)
    {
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

/// Overlapping, touching, or within `MIN_PAUSE_CUT_SECS` with none of
/// `holes` between: one range.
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
