//! Forced alignment: places the words another engine heard on the audio,
//! with the CTC model's frame probabilities. The engine's own times only
//! bound the search.

use crate::languages::Vocab;
use crate::{Model, SAMPLE_RATE, Word, chunks, model, normalized};

/// A word is searched this far around the times its engine gave it.
const REACH_SECS: f64 = 1.0;
const SECS_PER_FRAME: f64 = model::SAMPLES_PER_FRAME as f64 / SAMPLE_RATE as f64;

/// Where a word's letters are, in seconds.
#[derive(Debug, Clone, PartialEq)]
pub struct Placed {
    pub start: f64,
    pub end: f64,
    /// Mean probability of its letters where they were placed.
    pub score: f32,
    /// No letter of the word is in the vocab (digits): placed on whatever
    /// sound lies between its neighbours.
    pub wild: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum State {
    /// Between words: blank or delimiter.
    Gap,
    /// Between two letters of a word.
    Blank,
    Letter(usize),
    Wild,
}

/// Log probabilities of one frame.
struct Frame {
    secs: f64,
    log_probs: Vec<f32>,
    loudest_letter: f32,
}

/// One entry per word, in order.
pub fn align(model: &Model, samples: &[f32], words: &[Word]) -> Result<Vec<Placed>, String> {
    let mut frames = Vec::new();
    for (from, to) in chunks::split(samples) {
        let offset = from as f64 / SAMPLE_RATE as f64;
        for (i, row) in model
            .logits(normalized(&samples[from..to]))?
            .iter()
            .enumerate()
        {
            frames.push(frame(offset + i as f64 * SECS_PER_FRAME, row, &model.vocab));
        }
    }
    place(&frames, words, &model.vocab)
}

fn frame(secs: f64, logits: &[f32], vocab: &Vocab) -> Frame {
    let max = logits.iter().copied().fold(f32::MIN, f32::max);
    let log_sum = logits.iter().map(|v| (v - max).exp()).sum::<f32>().ln() + max;
    let log_probs: Vec<f32> = logits.iter().map(|v| v - log_sum).collect();
    let loudest_letter = log_probs
        .iter()
        .zip(&vocab.tokens)
        .enumerate()
        .filter(|(id, (_, token))| {
            *id != vocab.blank && *id != vocab.delimiter && !token.is_empty()
        })
        .map(|(_, (&p, _))| p)
        .fold(f32::MIN, f32::max);
    Frame {
        secs,
        log_probs,
        loudest_letter,
    }
}

fn letters(text: &str, vocab: &Vocab) -> Vec<usize> {
    text.to_lowercase()
        .chars()
        .filter(|c| c.is_alphabetic())
        .filter_map(|c| vocab.tokens.iter().position(|t| t.chars().eq([c])))
        .collect()
}

/// The states in speaking order, each with the word it belongs to.
fn states(words: &[Word], vocab: &Vocab) -> Vec<(State, Option<usize>)> {
    let mut states = vec![(State::Gap, None)];
    for (w, word) in words.iter().enumerate() {
        let letters = letters(&word.text, vocab);
        if letters.is_empty() || word.text.chars().any(|c| c.is_ascii_digit()) {
            states.push((State::Wild, Some(w)));
        } else {
            for (i, &letter) in letters.iter().enumerate() {
                if i > 0 {
                    states.push((State::Blank, Some(w)));
                }
                states.push((State::Letter(letter), Some(w)));
            }
        }
        states.push((State::Gap, None));
    }
    states
}

fn place(frames: &[Frame], words: &[Word], vocab: &Vocab) -> Result<Vec<Placed>, String> {
    if words.is_empty() {
        return Ok(Vec::new());
    }
    let states = states(words, vocab);
    let emission = |frame: &Frame, (state, word): (State, Option<usize>)| {
        if let Some(word) = word.map(|w| &words[w])
            && !(word.start - REACH_SECS..word.end + REACH_SECS).contains(&frame.secs)
        {
            return f32::NEG_INFINITY;
        }
        match state {
            State::Gap => frame.log_probs[vocab.blank].max(frame.log_probs[vocab.delimiter]),
            State::Blank => frame.log_probs[vocab.blank],
            State::Letter(id) => frame.log_probs[id],
            State::Wild => frame.loudest_letter,
        }
    };
    // Gaps and blanks may be skipped, but for a doubled letter: without a
    // blank in between, CTC reads it as one.
    let skips = |s: usize| {
        s >= 2
            && matches!(states[s - 1].0, State::Gap | State::Blank)
            && states[s - 2].0 != states[s].0
    };
    let mut best = vec![f32::NEG_INFINITY; states.len()];
    // States stepped forward to reach each state at each frame: 0, 1 or 2.
    let mut steps: Vec<Vec<u8>> = Vec::with_capacity(frames.len());
    for (t, frame) in frames.iter().enumerate() {
        let mut next = vec![f32::NEG_INFINITY; states.len()];
        let mut step = vec![0u8; states.len()];
        for s in 0..states.len() {
            let mut from = best[s];
            if t == 0 {
                from = if s <= 1 { 0.0 } else { f32::NEG_INFINITY };
            } else {
                if s >= 1 && best[s - 1] > from {
                    (from, step[s]) = (best[s - 1], 1);
                }
                if skips(s) && best[s - 2] > from {
                    (from, step[s]) = (best[s - 2], 2);
                }
            }
            if from > f32::NEG_INFINITY {
                next[s] = from + emission(frame, states[s]);
            }
        }
        best = next;
        steps.push(step);
    }
    let last = states.len() - 1;
    let mut s = if best[last] >= best[last - 1] {
        last
    } else {
        last - 1
    };
    if best[s] == f32::NEG_INFINITY {
        return Err("the words do not fit the audio".into());
    }
    let mut spans: Vec<Option<(usize, usize, f32, usize)>> = vec![None; words.len()];
    for t in (0..frames.len()).rev() {
        if let (State::Letter(_) | State::Wild, Some(w)) = states[s] {
            let probability = emission(&frames[t], states[s]).exp();
            let span = spans[w].get_or_insert((t, t, 0.0, 0));
            span.0 = t;
            span.2 += probability;
            span.3 += 1;
        }
        s -= steps[t][s] as usize;
    }
    spans
        .into_iter()
        .zip(&states_wild(&states, words.len()))
        .map(|(span, &wild)| {
            let (first, last, sum, count) = span.ok_or("a word got no frame")?;
            Ok(Placed {
                start: frames[first].secs,
                end: frames[last].secs + SECS_PER_FRAME,
                score: sum / count as f32,
                wild,
            })
        })
        .collect()
}

fn states_wild(states: &[(State, Option<usize>)], words: usize) -> Vec<bool> {
    let mut wild = vec![false; words];
    for &(state, word) in states {
        if let (State::Wild, Some(w)) = (state, word) {
            wild[w] = true;
        }
    }
    wild
}

#[cfg(test)]
#[path = "tests/align.rs"]
mod tests;
