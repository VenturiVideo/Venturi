//! Word bounds for an engine that hears words well but times them loosely:
//! each word starts where forced alignment places it and ends with its
//! sound, or where the engine ended it.

use vv_transcribe::Word;
use vv_transcribe::align::Placed;

/// Under this score the letters are not in the audio there: a mumble or a
/// made-up word.
const MIN_SCORE: f32 = 0.3;
/// Below this share of words placed well, the audio is not in the
/// aligner's language.
const MIN_PLACED: f64 = 0.5;
/// A first word's onset is at most this far before its first letter.
const HELD_START_SECS: f64 = 0.25;
/// A last word's sound lasts at most this long after its last letter:
/// longer, it is something else.
const HELD_END_SECS: f64 = 0.45;

/// `words` with the bounds `placed` (one per word) and `sounds` (seconds
/// where someone speaks, sorted and disjoint) give them.
pub(crate) fn refine(words: Vec<Word>, placed: &[Placed], sounds: &[(f64, f64)]) -> Vec<Word> {
    let well_placed = placed.iter().filter(|p| p.score >= MIN_SCORE).count();
    if (well_placed as f64) < words.len() as f64 * MIN_PLACED {
        return words;
    }
    let bounds: Vec<(f64, f64)> = (0..words.len())
        .map(|i| {
            let before = i.checked_sub(1).map(|b| &placed[b]);
            let after = placed.get(i + 1);
            if placed[i].score < MIN_SCORE {
                badly_placed(&words[i], &placed[i], before, after)
            } else {
                well_placed_bounds(&words[i], &placed[i], before, after, sounds)
            }
        })
        .collect();
    words
        .into_iter()
        .zip(bounds)
        .map(|(word, (start, end))| Word { start, end, ..word })
        .collect()
}

/// The engine's own bounds, kept between the neighbours' letters.
fn badly_placed(
    word: &Word,
    placed: &Placed,
    before: Option<&Placed>,
    after: Option<&Placed>,
) -> (f64, f64) {
    let start = before.map_or(word.start, |b| word.start.max(b.end));
    let end = after.map_or(word.end, |a| word.end.min(a.start));
    if start < end {
        (start, end)
    } else {
        (placed.start, placed.end)
    }
}

/// CTC marks a letter when it recognizes it, short of a held vowel or of a
/// final stop's release: its last letter only says where a word's end can
/// be at the earliest.
fn well_placed_bounds(
    word: &Word,
    placed: &Placed,
    before: Option<&Placed>,
    after: Option<&Placed>,
    sounds: &[(f64, f64)],
) -> (f64, f64) {
    let (mut start, end) = (placed.start, placed.end);
    let following = after.map_or(f64::INFINITY, |a| a.start);
    let engine_end = end.max(word.end.min(following));
    let Some(&(onset, _)) = sounds.iter().find(|&&(a, b)| a <= end && start <= b) else {
        return (start, engine_end);
    };
    let first = before.is_none_or(|b| b.end < onset);
    if first && start - onset < HELD_START_SECS {
        start = start.min(onset);
    }
    let sound_end = sounds
        .iter()
        .rev()
        .find(|&&(from, _)| from <= end)
        .map_or(end, |&(_, to)| to);
    if end < sound_end && sound_end < following.min(end + HELD_END_SECS) {
        (start, sound_end)
    } else {
        (start, engine_end)
    }
}

#[cfg(test)]
#[path = "tests/word_bounds.rs"]
mod tests;
