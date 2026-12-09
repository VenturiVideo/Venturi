use super::*;
use crate::languages::language;
use crate::lm::tests::build;

fn italian() -> Vocab {
    language("it").unwrap().vocab().unwrap()
}

fn token(vocab: &Vocab, c: char) -> usize {
    match c {
        '_' => vocab.blank,
        c => vocab
            .tokens
            .iter()
            .position(|v| *v == c.to_string())
            .unwrap(),
    }
}

/// One frame per entry: each character of the string with the logit after
/// it, `_` blank, `|` delimiter.
fn logits(frames: &[&[(char, f32)]]) -> Vec<Vec<f32>> {
    let vocab = italian();
    frames
        .iter()
        .map(|frame| {
            let mut row = vec![0.0; vocab.tokens.len()];
            for &(c, logit) in *frame {
                row[token(&vocab, c)] = logit;
            }
            row
        })
        .collect()
}

/// One sure frame per character.
fn clear(text: &str) -> Vec<Vec<f32>> {
    let frames: Vec<[(char, f32); 1]> = text.chars().map(|c| [(c, 12.0)]).collect();
    let frames: Vec<&[(char, f32)]> = frames.iter().map(|f| &f[..]).collect();
    logits(&frames)
}

fn model() -> LanguageModel {
    build(&[
        ("<unk>", -4.0, 0.0),
        ("<s>", -99.0, -0.3),
        ("</s>", -1.0, 0.0),
        ("ciao", -1.0, -0.2),
        ("a", -1.0, -0.2),
        ("tutti", -1.5, 0.0),
        ("progetto", -2.0, 0.0),
        ("<s> ciao", -0.3, 0.0),
        ("ciao a", -0.3, 0.0),
        ("a tutti", -0.2, 0.0),
    ])
}

fn texts(words: &[FrameWord]) -> Vec<&str> {
    words.iter().map(|w| w.text.as_str()).collect()
}

#[test]
fn clear_speech_comes_out_as_greedy_decoding_has_it() {
    let logits = clear("__cc_iaa_o_|_a__|_tuu_t_ti____");
    let vocab = italian();
    let greedy = crate::ctc::decode(&logits, &vocab);
    let beam = decode(&logits, &vocab, &model());
    assert_eq!(texts(&beam), ["ciao", "a", "tutti"]);
    for (b, g) in beam.iter().zip(&greedy) {
        assert_eq!((b.start, b.end, &b.text), (g.start, g.end, &g.text));
        assert!((b.confidence - g.confidence).abs() < 1e-4);
    }
}

#[test]
fn the_language_model_settles_an_unsure_character() {
    let unsure: &[(char, f32)] = &[('u', 5.0), ('o', 4.6)];
    let mut frames: Vec<&[(char, f32)]> = vec![&[('c', 9.0)], &[('i', 9.0)], &[('a', 9.0)]];
    frames.extend([unsure, &[('_', 9.0)]]);
    let logits = logits(&frames);
    let vocab = italian();
    assert_eq!(texts(&crate::ctc::decode(&logits, &vocab)), ["ciau"]);
    assert_eq!(texts(&decode(&logits, &vocab, &model())), ["ciao"]);
}

#[test]
fn a_clear_false_start_is_kept() {
    let logits = clear("_pp_r_o____________|_pp_r_o_g_ee_tt_t_o__");
    let words = decode(&logits, &italian(), &model());
    assert_eq!(texts(&words), ["pro", "progetto"]);
}

#[test]
fn a_long_pause_ends_a_word_without_a_delimiter() {
    let logits = clear("ciao____________tut_ti");
    let words = decode(&logits, &italian(), &model());
    assert_eq!(texts(&words), ["ciao", "tutti"]);
}
