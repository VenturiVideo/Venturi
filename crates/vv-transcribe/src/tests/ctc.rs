use super::*;
use crate::languages::language;

fn italian() -> Vocab {
    language("it").unwrap().vocab().unwrap()
}

/// One frame per character of `frames`: `_` blank, `|` delimiter.
fn logits(frames: &str) -> Vec<Vec<f32>> {
    let vocab = italian();
    frames
        .chars()
        .map(|c| {
            let token = match c {
                '_' => vocab.blank,
                c => vocab
                    .tokens
                    .iter()
                    .position(|v| *v == c.to_string())
                    .unwrap(),
            };
            let mut row = vec![0.0; vocab.tokens.len()];
            row[token] = 10.0;
            row
        })
        .collect()
}

fn texts(words: &[FrameWord]) -> Vec<&str> {
    words.iter().map(|w| w.text.as_str()).collect()
}

#[test]
fn repeats_collapse_and_blanks_separate_doubled_letters() {
    let words = decode(&logits("__cc_iaa_o_|_bbel_la__"), &italian());
    assert_eq!(texts(&words), ["ciao", "bella"]);
}

#[test]
fn word_frames_span_from_first_to_last_character() {
    let words = decode(&logits("___ma__|__se___"), &italian());
    assert_eq!((words[0].start, words[0].end), (3, 5));
    assert_eq!((words[1].start, words[1].end), (10, 12));
}

#[test]
fn a_long_blank_run_ends_a_word_without_delimiter() {
    let words = decode(&logits("fos_se__________può"), &italian());
    assert_eq!(texts(&words), ["fosse", "può"]);
    assert_eq!(
        texts(&decode(&logits("fos_________se"), &italian())),
        ["fosse"]
    );
}

#[test]
fn confidence_is_the_mean_character_probability() {
    let words = decode(&logits("eh"), &italian());
    assert!(words[0].confidence > 0.99, "{}", words[0].confidence);
    let mut flat = logits("e");
    flat[0] = vec![0.0; italian().tokens.len()];
    flat[0][11] = 0.1;
    assert!(decode(&flat, &italian())[0].confidence < 0.1);
}

#[test]
fn repeated_special_tokens_do_not_stretch_a_word() {
    let vocab = italian();
    let unk = 3;
    assert!(vocab.tokens[unk].is_empty());
    let mut frames = logits("a");
    for _ in 0..15 {
        let mut row = vec![0.0; vocab.tokens.len()];
        row[unk] = 10.0;
        frames.push(row);
    }
    assert_eq!(decode(&frames, &vocab)[0].end, 1);
}
