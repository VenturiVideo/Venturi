//! Experimental: breaths and sighs count as part of a pause, so a pause trim
//! can take them. Off with `ENABLED`; the planner's only hook is
//! `word_cuts::AudioMap::new`.
//!
//! A breath is a stretch louder than room tone that is noise-like in every
//! window and stands alone: quiet for `MIN_GAP_SECS` on both sides and well
//! under the speech. Fricatives are as noisy as breaths, but they touch
//! their word's sound or follow a stop closure (≤ ~0.12 s), so the gap is
//! what tells them apart; voiced sounds, weak final syllables included, are
//! not noise-like at all. A breath taken right after a word has no such gap:
//! it is told apart by lasting longer than any fricative and lying under no
//! word.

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
/// A breath's extent is measured down to this far under the quiet
/// threshold: its level sits right around it.
pub(crate) const AUDIBLE_UNDER_QUIET_DB: f32 = 4.0;
/// A noise-like stretch under no word is a breath, whatever its gap, when it
/// lasts this long. On the reference recording breaths after a word lasted
/// 0.22–0.32 s, fricatives and other noise within speech at most 0.16 s.
const MIN_ATTACHED_SECS: f64 = 0.2;

/// The breaths among `windows`, as window ranges. Indexed like `windows`:
/// `loud` tells which are louder than the quiet threshold, `audible` which
/// are clearly over room tone, `under_item` which lie under a transcript
/// item. `levels_db` and `crossing_rates` are the clip's.
pub(crate) fn breaths(
    windows: Range<usize>,
    loud: &[bool],
    audible: &[bool],
    under_item: &[bool],
    levels_db: &[f32],
    crossing_rates: &[f32],
    speech_level: f32,
) -> Vec<Range<usize>> {
    if !ENABLED || crossing_rates.is_empty() {
        return Vec::new();
    }
    let breath_like = |window: usize| {
        crossing_rates
            .get(window)
            .is_some_and(|&rate| rate >= MIN_CROSSING_RATE)
            && levels_db
                .get(window)
                .is_some_and(|&level| level <= speech_level - UNDER_SPEECH_DB)
    };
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
        if quiet_before >= gap && quiet_after >= gap && absolute.clone().all(breath_like) {
            found.push(absolute);
        }
    }
    let longest_fricative = (MIN_ATTACHED_SECS / WINDOW_SECS).ceil() as usize;
    let mut at = 0;
    while at < audible.len() {
        let attached = |i: usize| audible[i] && !under_item[i] && breath_like(windows.start + i);
        let end = (at..audible.len())
            .find(|&i| !attached(i))
            .unwrap_or(audible.len());
        if end - at >= longest_fricative {
            found.push((windows.start + at)..(windows.start + end));
        }
        at = end.max(at + 1);
    }
    found
}

#[cfg(test)]
#[path = "tests/breaths.rs"]
mod tests;
