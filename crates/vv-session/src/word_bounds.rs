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
    let starts: Vec<f64> = (0..words.len())
        .map(|i| {
            let before = i.checked_sub(1).map(|b| &placed[b]);
            let after = placed.get(i + 1);
            if placed[i].score < MIN_SCORE {
                badly_placed_start(&words[i], &placed[i], before, after)
            } else {
                well_placed_start(&placed[i], before, sounds)
            }
        })
        .collect();
    let ends: Vec<f64> = (0..words.len())
        .map(|i| {
            let following = starts.get(i + 1).copied().unwrap_or(f64::INFINITY);
            if placed[i].score < MIN_SCORE {
                badly_placed_end(&words[i], starts[i], following)
            } else {
                well_placed_end(&words[i], &placed[i], following, sounds)
            }
        })
        .collect();
    words
        .into_iter()
        .zip(starts.into_iter().zip(ends))
        .map(|(word, (start, end))| Word { start, end, ..word })
        .collect()
}

/// The engine's own, kept between the neighbours' letters. With no room for
/// the word there, where it was placed: that is always between them.
fn badly_placed_start(
    word: &Word,
    placed: &Placed,
    before: Option<&Placed>,
    after: Option<&Placed>,
) -> f64 {
    let start = before.map_or(word.start, |b| word.start.max(b.end));
    let end = after.map_or(word.end, |a| word.end.min(a.start));
    if start < end { start } else { placed.start }
}

fn badly_placed_end(word: &Word, start: f64, following: f64) -> f64 {
    let end = if word.end > start {
        word.end
    } else {
        start + (word.end - word.start)
    };
    end.min(following)
}

fn sound_at(placed: &Placed, sounds: &[(f64, f64)]) -> Option<(f64, f64)> {
    sounds
        .iter()
        .copied()
        .find(|&(from, to)| from <= placed.end && placed.start <= to)
}

/// A first word's letters are marked after its onset.
fn well_placed_start(placed: &Placed, before: Option<&Placed>, sounds: &[(f64, f64)]) -> f64 {
    match sound_at(placed, sounds) {
        Some((onset, _))
            if before.is_none_or(|b| b.end < onset) && placed.start - onset < HELD_START_SECS =>
        {
            placed.start.min(onset)
        }
        _ => placed.start,
    }
}

/// CTC marks a letter when it recognizes it, short of a held vowel or of a
/// final stop's release: its last letter only says where a word's end can
/// be at the earliest.
fn well_placed_end(word: &Word, placed: &Placed, following: f64, sounds: &[(f64, f64)]) -> f64 {
    let end = placed.end;
    let sound_end = sound_at(placed, sounds)
        .and_then(|_| sounds.iter().rev().find(|&&(from, _)| from <= end))
        .map_or(end, |&(_, to)| to);
    if end < sound_end && sound_end < following.min(end + HELD_END_SECS) {
        sound_end
    } else {
        end.max(word.end.min(following))
    }
}

#[cfg(test)]
#[path = "tests/word_bounds.rs"]
mod tests;
