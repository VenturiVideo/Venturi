//! Where to split the audio: the model attends over a whole piece at once,
//! so pieces are kept short, and split in pauses so no word is cut.

use crate::SAMPLE_RATE;

const HOP: usize = SAMPLE_RATE as usize / 100;
const PAUSE_DB: f32 = -45.0;
const MIN_PAUSE_HOPS: usize = 30;
/// A piece ends at the first pause past this length...
const TARGET_HOPS: usize = 1000;
/// ...or, with no pause, at the quietest hop before this one.
const MAX_HOPS: usize = 3000;
/// The recording's noise floor sits near this percentile of hop levels...
#[cfg(any(feature = "parakeet-webgpu", feature = "parakeet-cuda"))]
const FLOOR_PERCENT: usize = 10;
/// ...and speech is at least this far above the floor.
#[cfg(any(feature = "parakeet-webgpu", feature = "parakeet-cuda"))]
const MARGIN_DB: f32 = 12.0;
/// A hop above this is never silence, however loud the recording's floor is.
#[cfg(any(feature = "parakeet-webgpu", feature = "parakeet-cuda"))]
const MAX_QUIET_DB: f32 = -30.0;
/// Less speech than this is a click or a breath, not a piece of its own.
#[cfg(any(feature = "parakeet-webgpu", feature = "parakeet-cuda"))]
const MIN_SPEECH_HOPS: usize = 10;

fn hop_db(samples: &[f32]) -> Vec<f32> {
    samples
        .chunks(HOP)
        .map(|hop| {
            let mean = hop.iter().map(|s| s * s).sum::<f32>() / hop.len() as f32;
            10.0 * mean.max(1e-12).log10()
        })
        .collect()
}

/// `[start, end)` sample ranges covering `samples` without overlaps.
pub(crate) fn split(samples: &[f32]) -> Vec<(usize, usize)> {
    let db = hop_db(samples);
    let mut cuts = vec![0usize];
    let mut quiet_run = 0;
    let mut start = 0;
    for (hop, &level) in db.iter().enumerate() {
        quiet_run = if level < PAUSE_DB { quiet_run + 1 } else { 0 };
        // Cut in the middle of the pause found so far.
        if quiet_run >= MIN_PAUSE_HOPS && hop - start >= TARGET_HOPS {
            let cut = hop + 1 - quiet_run / 2;
            cuts.push(cut);
            start = cut;
            quiet_run = 0;
        } else if hop - start >= MAX_HOPS {
            let quietest = (start + TARGET_HOPS..hop)
                .min_by(|&a, &b| db[a].total_cmp(&db[b]))
                .unwrap_or(hop);
            cuts.push(quietest);
            start = quietest;
            quiet_run = 0;
        }
    }
    let mut ranges: Vec<(usize, usize)> =
        cuts.windows(2).map(|w| (w[0] * HOP, w[1] * HOP)).collect();
    let last = cuts.last().copied().unwrap_or(0) * HOP;
    if last < samples.len() {
        ranges.push((last, samples.len()));
    }
    ranges
}

/// `[start, end)` sample ranges, one per stretch of speech: cut in the middle
/// of every pause of at least `min_pause_hops` hops, pieces with no speech left out.
///
/// Unlike `split`, the quiet threshold is relative to the recording: the
/// `FLOOR_PERCENT`-th percentile of the hop levels is its noise floor, and a
/// hop is quiet below `(floor + MARGIN_DB).clamp(PAUSE_DB, MAX_QUIET_DB)`.
/// The pieces cover the file without overlaps: the leading and trailing quiet
/// audio goes to the first and the last piece. Audio with no speech run at all
/// but a hop at or above `PAUSE_DB` is not silent and falls back to `split`.
#[cfg(any(feature = "parakeet-webgpu", feature = "parakeet-cuda"))]
pub(crate) fn utterances(samples: &[f32], min_pause_hops: usize) -> Vec<(usize, usize)> {
    let db = hop_db(samples);
    if db.is_empty() {
        return vec![];
    }
    let mut sorted = db.clone();
    sorted.sort_by(f32::total_cmp);
    let floor = sorted[sorted.len() / FLOOR_PERCENT];
    let quiet_below = (floor + MARGIN_DB).clamp(PAUSE_DB, MAX_QUIET_DB);

    // Runs of consecutive speech hops.
    let mut speech: Vec<(usize, usize)> = vec![];
    let mut start: Option<usize> = None;
    for (hop, &level) in db.iter().enumerate() {
        match start {
            None if level >= quiet_below => start = Some(hop),
            Some(s) if level < quiet_below => {
                speech.push((s, hop));
                start = None;
            }
            _ => {}
        }
    }
    if let Some(s) = start {
        speech.push((s, db.len()));
    }

    // A quiet run shorter than `min_pause_hops` does not separate two
    // stretches of speech.
    let mut merged: Vec<(usize, usize)> = vec![];
    for (s, e) in speech {
        match merged.last_mut() {
            Some(last) if s - last.1 < min_pause_hops => last.1 = e,
            _ => merged.push((s, e)),
        }
    }
    if merged.is_empty() {
        // Quieter than the cap but not silence: fall back to `split` rather
        // than drop the file.
        if db.iter().any(|&level| level >= PAUSE_DB) {
            return split(samples);
        }
        return vec![];
    }

    // Cuts in hops: piece `i` covers `[cuts[i], cuts[i + 1])`, each piece
    // reaching half of the pause on either side of its speech.
    let mut cuts = vec![0usize];
    for i in 1..merged.len() {
        cuts.push(merged[i - 1].1 + (merged[i].0 - merged[i - 1].1) / 2);
    }
    cuts.push(merged[merged.len() - 1].1);

    // A piece whose speech is shorter than MIN_SPEECH_HOPS is a click or a
    // breath: it joins the previous piece, or the next one when it is first.
    let mut pieces: Vec<(usize, usize)> = vec![];
    let mut held: Option<usize> = None;
    for (i, &(s, e)) in merged.iter().enumerate() {
        if e - s < MIN_SPEECH_HOPS {
            match pieces.last_mut() {
                Some(last) => last.1 = cuts[i + 1],
                None => {
                    held.get_or_insert(cuts[i]);
                }
            }
            continue;
        }
        pieces.push((held.take().unwrap_or(cuts[i]), cuts[i + 1]));
    }
    if let Some(from) = held {
        pieces.push((from, cuts[merged.len()]));
    }

    // The trailing quiet audio joins the last piece, in hops, before it is
    // split; the partial last hop goes to it below.
    if let Some(last) = pieces.last_mut() {
        last.1 = db.len();
    }

    // A piece longer than MAX_HOPS is split at its quietest hop, as in
    // `split`.
    let mut ranges: Vec<(usize, usize)> = vec![];
    for (from, to) in pieces {
        let mut from = from;
        while to - from > MAX_HOPS {
            let quietest = (from + TARGET_HOPS..(from + MAX_HOPS).min(to))
                .min_by(|&a, &b| db[a].total_cmp(&db[b]))
                .unwrap_or(to);
            ranges.push((from * HOP, quietest * HOP));
            from = quietest;
        }
        ranges.push((from * HOP, to * HOP));
    }
    // The trailing partial hop goes to the last piece.
    if let Some(last) = ranges.last_mut() {
        last.1 = samples.len();
    }
    ranges
}

#[cfg(test)]
#[path = "tests/chunks.rs"]
mod tests;
