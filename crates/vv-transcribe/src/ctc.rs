//! Greedy CTC decoding: the most likely token of each frame, repeats
//! collapsed, blanks dropped.

use crate::languages::Vocab;

/// A word in output frames, `[start, end)`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct FrameWord {
    pub start: usize,
    pub end: usize,
    pub text: String,
    /// Mean probability of its characters.
    pub confidence: f32,
}

/// The model often emits no delimiter across a pause: this many blank
/// frames (0.2 s) end a word too.
pub(crate) const SPLITTING_BLANKS: usize = 10;

fn softmax_max(logits: &[f32]) -> (usize, f32) {
    let (best, max) = logits
        .iter()
        .copied()
        .enumerate()
        .fold((0, f32::MIN), |a, (i, v)| if v > a.1 { (i, v) } else { a });
    let sum: f32 = logits.iter().map(|v| (v - max).exp()).sum();
    (best, 1.0 / sum)
}

pub(crate) fn decode(logits: &[Vec<f32>], vocab: &Vocab) -> Vec<FrameWord> {
    let (blank, delimiter) = (vocab.blank, vocab.delimiter);
    let mut words = Vec::new();
    let mut current: Option<(FrameWord, Vec<f32>)> = None;
    let mut finish = |current: &mut Option<(FrameWord, Vec<f32>)>| {
        if let Some((mut word, probabilities)) = current.take() {
            word.confidence = probabilities.iter().sum::<f32>() / probabilities.len() as f32;
            words.push(word);
        }
    };
    let mut previous = None;
    for (frame, row) in logits.iter().enumerate() {
        let (token, probability) = softmax_max(row);
        if previous == Some(token) {
            let writes = token != blank
                && token != delimiter
                && vocab.tokens.get(token).is_some_and(|t| !t.is_empty());
            if let Some((word, _)) = current.as_mut().filter(|_| writes) {
                word.end = frame + 1;
            }
            continue;
        }
        previous = Some(token);
        match token {
            _ if token == blank => {}
            _ if token == delimiter => finish(&mut current),
            _ if vocab.tokens.get(token).is_none_or(String::is_empty) => {}
            _ => {
                if current
                    .as_ref()
                    .is_some_and(|(w, _)| frame - w.end >= SPLITTING_BLANKS)
                {
                    finish(&mut current);
                }
                let (word, probabilities) = current.get_or_insert_with(|| {
                    let word = FrameWord {
                        start: frame,
                        end: frame,
                        text: String::new(),
                        confidence: 0.0,
                    };
                    (word, Vec::new())
                });
                word.text.push_str(&vocab.tokens[token]);
                word.end = frame + 1;
                probabilities.push(probability);
            }
        }
    }
    finish(&mut current);
    words
}

#[cfg(test)]
#[path = "tests/ctc.rs"]
mod tests;
