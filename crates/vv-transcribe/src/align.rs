//! Forced alignment: places the words another engine heard on the audio,
//! with the CTC model's frame probabilities. The engine's own times only
//! bound the search.

use std::ops::ControlFlow;

use crate::languages::Vocab;
use crate::{Model, SAMPLE_RATE, Word, each_piece, model};

/// A word is searched this far around the times its engine gave it.
const REACH_SECS: f64 = 1.0;
/// How often placing the words checks for a cancel.
const FRAMES_PER_CHECK: usize = 250;
const SECS_PER_FRAME: f64 = model::SAMPLES_PER_FRAME as f64 / SAMPLE_RATE as f64;

/// Where a word's letters are, in seconds.
#[derive(Debug, Clone, PartialEq)]
pub struct Placed {
    pub start: f64,
    pub end: f64,
    /// Mean probability of its letters where they were placed.
    pub score: f32,
    /// Some of the word could not be spelled (digits in most languages,
    /// letters the language does not write):
    /// that part is on whatever sound lies there.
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

/// How a language says a run of digits.
type Spell = fn(&str) -> String;

/// Log probabilities of one frame.
struct Frame {
    secs: f64,
    log_probs: Vec<f32>,
    loudest_letter: f32,
}

/// Where each of `words` is in mono 16 kHz `samples`, in order;
/// `on_progress` as in `crate::transcribe`. For minutes of audio, not hours:
/// memory grows with the square of their length.
pub fn align(
    model: &Model,
    samples: &[f32],
    words: &[Word],
    language: &str,
    mut on_progress: impl FnMut(f64) -> ControlFlow<()>,
) -> Result<Vec<Placed>, String> {
    let pieces = each_piece(model, samples, &mut on_progress, |offset, logits| {
        logits
            .iter()
            .enumerate()
            .map(|(i, row)| frame(offset + i as f64 * SECS_PER_FRAME, row, &model.vocab))
            .collect::<Vec<_>>()
    })?;
    let frames: Vec<Frame> = pieces.into_iter().flatten().collect();
    let spell = (language == "it").then_some(italian as Spell);
    let secs = samples.len() as f64 / SAMPLE_RATE as f64;
    place(&frames, words, &model.vocab, spell, || on_progress(secs))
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

/// The states that say `text`, a letter each: the ones the language does not
/// write are wild, a run of them as one.
fn letters(text: &str, vocab: &Vocab) -> Vec<State> {
    let token = |c: char| vocab.tokens.iter().position(|t| t.chars().eq([c]));
    let mut states = Vec::new();
    for c in text.chars() {
        let said = match (token(c), c) {
            (Some(id), _) => vec![State::Letter(id)],
            (None, 'ς') => token('σ').map(State::Letter).into_iter().collect(),
            (None, 'ß') => token('s').map_or(Vec::new(), |id| vec![State::Letter(id); 2]),
            (None, _) => Vec::new(),
        };
        if !said.is_empty() {
            states.extend(said);
        } else if states.last() != Some(&State::Wild) {
            states.push(State::Wild);
        }
    }
    states
}

/// The states in speaking order, each with the word it belongs to.
fn states(words: &[Word], vocab: &Vocab, spell: Option<Spell>) -> Vec<(State, Option<usize>)> {
    let mut states = vec![(State::Gap, None)];
    for (w, word) in words.iter().enumerate() {
        let before = states.len();
        for part in parts(&word.text) {
            let spelled = match (part.starts_with(|c: char| c.is_ascii_digit()), spell) {
                (false, _) => letters(&part, vocab),
                (true, Some(spell)) => letters(&spell(&part), vocab),
                (true, None) => vec![State::Wild],
            };
            if states.len() > before {
                states.push((State::Blank, Some(w)));
            }
            for (i, &state) in spelled.iter().enumerate() {
                if i > 0 {
                    states.push((State::Blank, Some(w)));
                }
                states.push((state, Some(w)));
            }
        }
        if states.len() == before {
            states.push((State::Wild, Some(w)));
        }
        states.push((State::Gap, None));
    }
    states
}

/// A word's runs of letters and of digits, the rest left out.
fn parts(text: &str) -> Vec<String> {
    let mut parts: Vec<String> = Vec::new();
    let mut last = None;
    for c in text.to_lowercase().chars() {
        let kind = match c {
            c if c.is_ascii_digit() => Some(true),
            c if c.is_alphabetic() => Some(false),
            _ => None,
        };
        match (kind, parts.last_mut()) {
            (None, _) => {}
            (kind, Some(part)) if kind == last => part.push(c),
            _ => parts.push(c.into()),
        }
        if kind.is_some() || c != '\'' {
            last = kind;
        }
    }
    parts
}

fn place(
    frames: &[Frame],
    words: &[Word],
    vocab: &Vocab,
    spell: Option<Spell>,
    mut check: impl FnMut() -> ControlFlow<()>,
) -> Result<Vec<Placed>, String> {
    if words.is_empty() {
        return Ok(Vec::new());
    }
    let states = states(words, vocab, spell);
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
        if t % FRAMES_PER_CHECK == 0 && check().is_break() {
            return Err("cancelled".into());
        }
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
    if check().is_break() {
        return Err("cancelled".into());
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

fn italian(digits: &str) -> String {
    let units = [
        "zero",
        "uno",
        "due",
        "tre",
        "quattro",
        "cinque",
        "sei",
        "sette",
        "otto",
        "nove",
        "dieci",
        "undici",
        "dodici",
        "tredici",
        "quattordici",
        "quindici",
        "sedici",
        "diciassette",
        "diciotto",
        "diciannove",
    ];
    let tens = [
        "venti",
        "trenta",
        "quaranta",
        "cinquanta",
        "sessanta",
        "settanta",
        "ottanta",
        "novanta",
    ];
    fn say(n: usize, units: &[&str], tens: &[&str]) -> String {
        let rest = |n: usize| match n {
            0 => String::new(),
            n => say(n, units, tens),
        };
        match n {
            0..20 => units[n].into(),
            20..100 => {
                let ten = tens[n / 10 - 2];
                // ventuno, ventotto
                let ten = if matches!(n % 10, 1 | 8) {
                    &ten[..ten.len() - 1]
                } else {
                    ten
                };
                format!("{ten}{}", rest(n % 10))
            }
            100..200 => format!("cento{}", rest(n % 100)),
            200..1000 => format!("{}cento{}", units[n / 100], rest(n % 100)),
            1000..2000 => format!("mille{}", rest(n % 1000)),
            _ => format!("{}mila{}", say(n / 1000, units, tens), rest(n % 1000)),
        }
    }
    match digits.parse::<usize>() {
        Ok(n) if n < 1_000_000 && (digits == "0" || !digits.starts_with('0')) => {
            say(n, &units, &tens)
        }
        _ => digits
            .chars()
            .filter_map(|c| c.to_digit(10))
            .map(|d| units[d as usize])
            .collect(),
    }
}

#[cfg(test)]
#[path = "tests/align.rs"]
mod tests;
