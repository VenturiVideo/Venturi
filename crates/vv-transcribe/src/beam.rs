//! CTC prefix beam search scored by a word language model, after
//! pyctcdecode. Words missing from the model are penalized, not forbidden:
//! false starts and cut-off words still come out when the audio is clear.

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use crate::ctc::{FrameWord, SPLITTING_BLANKS};
use crate::languages::Vocab;
use crate::lm::{LanguageModel, UNKNOWN};

/// Weights of the language model's log probability and of each word. Lower
/// than its author's (1.5 and -10, for read speech), which turn noise into
/// strings of short words and bend jargon and false starts into other words.
const ALPHA: f32 = 0.5;
const BETA: f32 = 0.5;
/// Added to the log10 probability of a word out of the model's vocabulary.
const UNKNOWN_OFFSET: f32 = -7.0;
const BEAM_WIDTH: usize = 100;
/// Beams this far (natural log) below the best are dropped.
const BEAM_PRUNE: f32 = -10.0;
/// Tokens less likely than this in a frame are not tried.
const TOKEN_MIN_LOG_PROB: f32 = -5.0;
const MAX_CONTEXT: usize = 5;

struct Node {
    word: FrameWord,
    previous: Option<Rc<Node>>,
}

#[derive(Clone)]
struct Beam {
    /// Newest first.
    words: Option<Rc<Node>>,
    words_hash: u64,
    /// Language model ids of the last words, newest first.
    context: [u32; MAX_CONTEXT],
    context_len: usize,
    /// Of the words so far, weighted.
    lm_score: f32,
    part: String,
    part_start: usize,
    part_end: usize,
    part_probability: f32,
    /// None after a blank, so a repeated character writes again.
    last: Option<usize>,
    acoustic: f32,
}

struct Scorer<'a> {
    lm: &'a LanguageModel,
    scores: HashMap<(Vec<u32>, u32), f32>,
    prefixes: HashMap<String, bool>,
}

impl Scorer<'_> {
    /// The weighted score of `word` after `context`, and its id.
    fn word(&mut self, context: &[u32], word: &str) -> (f32, u32) {
        let id = self.lm.id(word);
        let lm = self.lm;
        let mut log10 = *self
            .scores
            .entry((context.to_vec(), id))
            .or_insert_with(|| lm.score(context, id));
        if id == UNKNOWN {
            log10 += UNKNOWN_OFFSET;
        }
        (ALPHA * log10 * std::f32::consts::LN_10 + BETA, id)
    }

    /// The penalty of a word being written that no known word starts with,
    /// growing past six characters as pyctcdecode does.
    fn partial(&mut self, part: &str) -> f32 {
        if part.is_empty() {
            return 0.0;
        }
        let lm = self.lm;
        let known = *self
            .prefixes
            .entry(part.to_string())
            .or_insert_with(|| lm.is_prefix(part));
        if known {
            return 0.0;
        }
        let length = part.chars().count() as f32;
        ALPHA * UNKNOWN_OFFSET * std::f32::consts::LN_10 * (length / 6.0).max(1.0)
    }
}

impl Beam {
    fn total(&self, scorer: &mut Scorer) -> f32 {
        self.acoustic + self.lm_score + scorer.partial(&self.part)
    }

    fn key(&self) -> (u64, &str, Option<usize>) {
        (self.words_hash, &self.part, self.last)
    }

    fn finish_word(&mut self, scorer: &mut Scorer, order: usize) {
        if self.part.is_empty() {
            return;
        }
        let text = std::mem::take(&mut self.part);
        let context = &self.context[..self.context_len];
        let (score, id) = scorer.word(context, &text);
        self.lm_score += score;
        self.context.copy_within(0..MAX_CONTEXT - 1, 1);
        self.context[0] = id;
        self.context_len = (self.context_len + 1).min(order - 1).min(MAX_CONTEXT);
        let mut hasher = DefaultHasher::new();
        (self.words_hash, &text).hash(&mut hasher);
        self.words_hash = hasher.finish();
        let chars = text.chars().count().max(1) as f32;
        self.words = Some(Rc::new(Node {
            word: FrameWord {
                start: self.part_start,
                end: self.part_end,
                text,
                confidence: self.part_probability / chars,
            },
            previous: self.words.take(),
        }));
        self.part_probability = 0.0;
    }
}

fn log_softmax(row: &[f32]) -> Vec<f32> {
    let max = row.iter().copied().fold(f32::MIN, f32::max);
    let log_sum = row.iter().map(|v| (v - max).exp()).sum::<f32>().ln() + max;
    row.iter().map(|v| v - log_sum).collect()
}

fn log_add(a: f32, b: f32) -> f32 {
    let (high, low) = if a > b { (a, b) } else { (b, a) };
    high + (low - high).exp().ln_1p()
}

pub(crate) fn decode(logits: &[Vec<f32>], vocab: &Vocab, lm: &LanguageModel) -> Vec<FrameWord> {
    let order = lm.order();
    let mut scorer = Scorer {
        lm,
        scores: HashMap::new(),
        prefixes: HashMap::new(),
    };
    let start_id = lm.id("<s>");
    let mut beams = vec![Beam {
        words: None,
        words_hash: 0,
        context: [start_id; MAX_CONTEXT],
        context_len: 1,
        lm_score: 0.0,
        part: String::new(),
        part_start: 0,
        part_end: 0,
        part_probability: 0.0,
        last: None,
        acoustic: 0.0,
    }];
    for (frame, row) in logits.iter().enumerate() {
        let log_probs = log_softmax(row);
        let best_token = (0..log_probs.len())
            .max_by(|&a, &b| log_probs[a].total_cmp(&log_probs[b]))
            .unwrap_or(vocab.blank);
        let tokens: Vec<usize> = (0..log_probs.len())
            .filter(|&t| t == best_token || log_probs[t] >= TOKEN_MIN_LOG_PROB)
            .collect();
        let mut next: Vec<Beam> = Vec::with_capacity(beams.len() * tokens.len());
        for beam in &beams {
            for &token in &tokens {
                let log_prob = log_probs[token];
                let mut new = beam.clone();
                new.acoustic += log_prob;
                let writes = vocab.tokens.get(token).is_some_and(|t| !t.is_empty())
                    && token != vocab.delimiter;
                if token == vocab.blank {
                    new.last = None;
                } else if beam.last == Some(token) {
                    if writes && !new.part.is_empty() {
                        new.part_end = frame + 1;
                    }
                } else if token == vocab.delimiter {
                    new.finish_word(&mut scorer, order);
                    new.last = Some(token);
                } else if !writes {
                    new.last = Some(token);
                } else {
                    if !new.part.is_empty() && frame - new.part_end >= SPLITTING_BLANKS {
                        new.finish_word(&mut scorer, order);
                    }
                    if new.part.is_empty() {
                        new.part_start = frame;
                    }
                    new.part.push_str(&vocab.tokens[token]);
                    new.part_end = frame + 1;
                    new.part_probability += log_prob.exp();
                    new.last = Some(token);
                }
                next.push(new);
            }
        }
        beams = merge(next);
        prune(&mut beams, &mut scorer);
    }
    for beam in &mut beams {
        beam.finish_word(&mut scorer, order);
    }
    let best = beams
        .into_iter()
        .max_by(|a, b| (a.acoustic + a.lm_score).total_cmp(&(b.acoustic + b.lm_score)));
    let mut words = Vec::new();
    let mut node = best.and_then(|b| b.words);
    while let Some(n) = node {
        words.push(n.word.clone());
        node = n.previous.clone();
    }
    words.reverse();
    words
}

/// Beams writing the same: their acoustic probabilities add up, the other
/// fields kept from the likeliest.
fn merge(beams: Vec<Beam>) -> Vec<Beam> {
    let mut merged: Vec<Beam> = Vec::with_capacity(beams.len());
    let mut index: HashMap<(u64, String, Option<usize>), usize> = HashMap::new();
    for beam in beams {
        let (hash, part, last) = beam.key();
        match index.get(&(hash, part.to_string(), last)) {
            Some(&i) => {
                let kept = &mut merged[i];
                let sum = log_add(kept.acoustic, beam.acoustic);
                if beam.acoustic > kept.acoustic {
                    *kept = beam;
                }
                kept.acoustic = sum;
            }
            None => {
                index.insert((hash, part.to_string(), last), merged.len());
                merged.push(beam);
            }
        }
    }
    merged
}

fn prune(beams: &mut Vec<Beam>, scorer: &mut Scorer) {
    let mut scored: Vec<(f32, Beam)> = beams.drain(..).map(|b| (b.total(scorer), b)).collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    let best = scored.first().map_or(0.0, |s| s.0);
    beams.extend(
        scored
            .into_iter()
            .take(BEAM_WIDTH)
            .take_while(|(score, _)| *score >= best + BEAM_PRUNE)
            .map(|(_, b)| b),
    );
}

#[cfg(test)]
#[path = "tests/beam.rs"]
mod tests;
