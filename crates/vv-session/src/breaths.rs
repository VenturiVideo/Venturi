//! Experimental: breaths and sighs count as part of a pause, so a pause trim
//! can take them. Off with `ENABLED`; the planner's only hook is
//! `word_cuts::AudioMap::new`.
//!
//! A breath is a stretch louder than room tone that is noise-like in every
//! window and stands alone: quiet for `MIN_GAP_SECS` on both sides and well
//! under the speech. Fricatives are as noisy as breaths, but they touch
//! their word's sound or follow a stop closure (≤ ~0.12 s), so the gap is
//! what tells them apart; voiced sounds, weak final syllables included, are
//! not noise-like at all.

use std::ops::Range;

use vv_vad::WINDOW_SECS;

pub(crate) const ENABLED: bool = true;
/// Quiet on each side of a breath; stop closures inside a word are shorter.
/// On the reference recording the sigh had 0.256 s, word-edge noises at most
/// 0.16 s.
const MIN_GAP_SECS: f64 = 0.2;
/// A breath peaks at least this far under the clip's speech level: louder
/// noise-like stretches can be speech the transcript missed.
const UNDER_SPEECH_DB: f32 = 10.0;
/// Sign changes per sample every window of a breath reaches: voiced sound
/// sits under 0.1, breaths and fricatives over 0.25.
const MIN_CROSSING_RATE: f32 = 0.25;

/// The breaths among `windows`, as window ranges: `loud` tells which of
/// them are louder than room tone; `levels_db` and `crossing_rates` are the
/// clip's, indexed like `windows`.
pub(crate) fn breaths(
    windows: Range<usize>,
    loud: &[bool],
    levels_db: &[f32],
    crossing_rates: &[f32],
    speech_level: f32,
) -> Vec<Range<usize>> {
    if !ENABLED || crossing_rates.is_empty() {
        return Vec::new();
    }
    let gap = (MIN_GAP_SECS / WINDOW_SECS).ceil() as usize;
    let mut runs: Vec<Range<usize>> = Vec::new();
    let mut at = 0;
    while at < loud.len() {
        let end = (at..loud.len())
            .find(|&i| loud[i] != loud[at])
            .unwrap_or(loud.len());
        if loud[at] {
            runs.push(at..end);
        }
        at = end;
    }
    let mut found = Vec::new();
    for (i, run) in runs.iter().enumerate() {
        let quiet_before = run.start - i.checked_sub(1).map_or(0, |p| runs[p].end);
        let quiet_after = runs.get(i + 1).map_or(loud.len(), |n| n.start) - run.end;
        let absolute = (windows.start + run.start)..(windows.start + run.end);
        let noisy = absolute.clone().all(|w| {
            crossing_rates
                .get(w)
                .is_some_and(|&rate| rate >= MIN_CROSSING_RATE)
        });
        let soft = absolute.clone().all(|w| {
            levels_db
                .get(w)
                .is_some_and(|&level| level <= speech_level - UNDER_SPEECH_DB)
        });
        if quiet_before >= gap && quiet_after >= gap && noisy && soft {
            found.push(absolute);
        }
    }
    found
}

#[cfg(test)]
#[path = "tests/breaths.rs"]
mod tests;
