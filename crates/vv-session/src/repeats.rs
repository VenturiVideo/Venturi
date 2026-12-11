//! Words heard twice close together: candidate false starts and second
//! takes for whoever cleans a recording. Hints only: some repetitions are
//! meant.

use crate::transcript::{is_unheard, unheard_guess};

/// The same word said again right after itself, at most this many seconds
/// later: a single word is often repeated on purpose ("lo stesso", "0 to"),
/// but not back to back.
const ONE_WORD_GAP_SECS: f64 = 2.0;
/// Two words repeated within this many seconds. On the reference recording
/// two-word repeats further apart were mostly wanted.
const TWO_WORD_GAP_SECS: f64 = 3.0;
/// Three or more words repeated within this many seconds: retakes of a
/// sentence came up to 7 s apart; past 10 s repeats were mostly wanted.
const LONG_GAP_SECS: f64 = 10.0;

/// One repetition, in the frames of the words it was found in.
#[derive(Debug, Clone, PartialEq)]
pub struct Repeat {
    pub earlier: (f64, f64),
    pub later: (f64, f64),
    /// The later occurrence's words.
    pub text: String,
}

/// The repetitions among `words` (`start`, `end` in frames at `fps`, text),
/// in order: maximal runs of equal words, case and punctuation ignored,
/// "[?]" never equal. The words guessed in unheard speech (`[? …]`) take
/// part, each with the frames of its whole item, but never match each other:
/// a guess repeating the words after it is the false start to flag, two
/// guesses alike are noise. Each later occurrence is reported once, with the
/// longest earlier run it repeats, the nearest on a tie.
pub fn find_repeats<'a>(
    words: impl IntoIterator<Item = (f64, f64, &'a str)>,
    fps: f64,
) -> Vec<Repeat> {
    // `(start, end, text, guessed)`, a guess split into its words.
    let words: Vec<(f64, f64, &str, bool)> = words
        .into_iter()
        .flat_map(|(start, end, text)| {
            let guess = unheard_guess(text);
            if guess.is_empty() {
                vec![(start, end, text, false)]
            } else {
                guess.into_iter().map(|w| (start, end, w, true)).collect()
            }
        })
        .collect();
    let keys: Vec<Option<String>> = words.iter().map(|w| key(w.2)).collect();
    let same =
        |a: usize, b: usize| keys[a].is_some() && keys[a] == keys[b] && !(words[a].3 && words[b].3);
    // Two listings of one sound (a word on both sides of a cut) overlap.
    let apart = |a: usize, b: usize| words[b].0 >= words[a].1 - 1.0;
    let mut best: Vec<Option<(usize, usize)>> = vec![None; words.len()];
    for earlier in 0..words.len() {
        for later in earlier + 1..words.len() {
            if (words[later].0 - words[earlier].1) / fps > LONG_GAP_SECS {
                break;
            }
            if !same(earlier, later) || !apart(earlier, later) {
                continue;
            }
            let extends_back = earlier > 0
                && earlier - 1 < later - 1
                && same(earlier - 1, later - 1)
                && apart(earlier - 1, later - 1);
            if extends_back {
                continue;
            }
            let mut length = 0;
            while earlier + length < later
                && later + length < words.len()
                && same(earlier + length, later + length)
            {
                length += 1;
            }
            let gap = (words[later].0 - words[earlier + length - 1].1) / fps;
            let limit = match length {
                1 => ONE_WORD_GAP_SECS,
                2 => TWO_WORD_GAP_SECS,
                _ => LONG_GAP_SECS,
            };
            if gap > limit || (length == 1 && later != earlier + 1) {
                continue;
            }
            if best[later].is_none_or(|(l, e)| (length, earlier) > (l, e)) {
                best[later] = Some((length, earlier));
            }
        }
    }
    // A later occurrence inside one already reported is part of it.
    let mut reported_to = 0;
    best.iter()
        .enumerate()
        .filter_map(|(later, found)| {
            let (length, earlier) = (*found)?;
            if later < reported_to {
                return None;
            }
            reported_to = later + length;
            let last = |first: usize| first + length - 1;
            Some(Repeat {
                earlier: (words[earlier].0, words[last(earlier)].1),
                later: (words[later].0, words[last(later)].1),
                text: words[later..=last(later)]
                    .iter()
                    .map(|w| w.2)
                    .collect::<Vec<_>>()
                    .join(" "),
            })
        })
        .collect()
}

/// What two words must share to be the same: lowercase letters, digits and
/// apostrophes. `None` for unheard speech and for punctuation alone.
fn key(text: &str) -> Option<String> {
    if is_unheard(text) {
        return None;
    }
    let key: String = text
        .chars()
        .filter(|c| c.is_alphanumeric() || *c == '\'')
        .flat_map(char::to_lowercase)
        .collect();
    (!key.is_empty()).then_some(key)
}

#[cfg(test)]
#[path = "tests/repeats.rs"]
mod tests;
