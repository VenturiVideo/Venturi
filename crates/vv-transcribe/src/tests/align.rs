use super::*;
use crate::languages::language;

/// One frame per character: `_` blank, `|` delimiter.
fn frames(text: &str, vocab: &Vocab) -> Vec<Frame> {
    text.chars()
        .enumerate()
        .map(|(i, c)| {
            let id = match c {
                '_' => vocab.blank,
                c => vocab.tokens.iter().position(|t| t.chars().eq([c])).unwrap(),
            };
            let mut logits = vec![0.0; vocab.tokens.len()];
            logits[id] = 10.0;
            frame(i as f64 * SECS_PER_FRAME, &logits, vocab)
        })
        .collect()
}

fn word(start: f64, end: f64, text: &str) -> Word {
    Word {
        start,
        end,
        text: text.into(),
        confidence: 1.0,
    }
}

fn go_on() -> ControlFlow<()> {
    ControlFlow::Continue(())
}

/// `[first, last]` frames of each word.
fn spans(audio: &str, words: &[Word]) -> Vec<(usize, usize)> {
    let vocab = language("it").unwrap().vocab().unwrap();
    place(&frames(audio, &vocab), words, &vocab, None, go_on)
        .unwrap()
        .iter()
        .map(|p| {
            let at = |secs: f64| (secs / SECS_PER_FRAME).round() as usize;
            (at(p.start), at(p.end) - 1)
        })
        .collect()
}

#[test]
fn a_word_placed_in_the_silence_moves_to_its_sound() {
    let words = [word(0.0, 0.1, "Ora,"), word(0.1, 0.2, "per")];
    assert_eq!(spans("__________o_ra|pe_r__", &words), [(10, 13), (15, 18)]);
}

#[test]
fn of_two_takes_each_word_gets_its_own() {
    let words = [word(0.0, 0.1, "per"), word(0.3, 0.4, "per")];
    assert_eq!(spans("per__|_____per", &words), [(0, 2), (11, 13)]);
}

#[test]
fn a_doubled_letter_needs_its_blank() {
    let words = [word(0.0, 0.2, "bello")];
    assert_eq!(spans("_bel_lo__", &words), [(1, 6)]);
}

#[test]
fn a_number_takes_the_sound_between_its_neighbours() {
    let words = [
        word(0.0, 0.1, "la"),
        word(0.1, 0.2, "2048"),
        word(0.2, 0.3, "e"),
    ];
    assert_eq!(
        spans("la|_duemila_|_e", &words),
        [(0, 1), (4, 10), (14, 14)]
    );
}

#[test]
fn a_word_out_of_reach_of_the_audio_is_an_error() {
    let vocab = language("it").unwrap().vocab().unwrap();
    let words = [word(9.0, 9.1, "la")];
    assert!(place(&frames("la___", &vocab), &words, &vocab, None, go_on).is_err());
}

#[test]
fn the_letters_of_a_word_with_digits_are_placed_as_letters() {
    let vocab = language("it").unwrap().vocab().unwrap();
    let words = [word(0.0, 0.4, "Debian03.")];
    let placed = place(
        &frames("___debian__zerotre__", &vocab),
        &words,
        &vocab,
        Some(italian),
        go_on,
    )
    .unwrap();
    assert!((placed[0].start - 3.0 * SECS_PER_FRAME).abs() < 1e-6);
    assert!((placed[0].end - 18.0 * SECS_PER_FRAME).abs() < 1e-6);
    assert!(!placed[0].wild);
}

#[test]
fn italian_numbers() {
    for (digits, said) in [
        ("0", "zero"),
        ("03", "zerotre"),
        ("21", "ventuno"),
        ("28", "ventotto"),
        ("2048", "duemilaquarantotto"),
        ("4096", "quattromilanovantasei"),
        ("1100", "millecento"),
    ] {
        assert_eq!(italian(digits), said);
    }
}

#[test]
fn a_cancel_while_placing_is_an_error() {
    let vocab = language("it").unwrap().vocab().unwrap();
    let words = [word(0.0, 0.1, "la")];
    let cancelled = place(&frames("la___", &vocab), &words, &vocab, None, || {
        ControlFlow::Break(())
    });
    assert_eq!(cancelled, Err("cancelled".into()));
}

#[test]
fn letters_written_otherwise_are_placed_as_the_vocabulary_has_them() {
    let greek = language("el").unwrap().vocab().unwrap();
    let spelled =
        |c: char| State::Letter(greek.tokens.iter().position(|t| t.chars().eq([c])).unwrap());
    assert_eq!(letters("ως", &greek), [spelled('ω'), spelled('σ')]);

    let german = language("de").unwrap().vocab().unwrap();
    assert_eq!(letters("ß", &german), letters("ss", &german));
}

#[test]
fn a_letter_the_language_does_not_write_leaves_the_word_wild() {
    let vocab = language("it").unwrap().vocab().unwrap();
    let words = [word(0.0, 0.2, "laжж")];
    let placed = place(&frames("_lae__", &vocab), &words, &vocab, None, go_on).unwrap();
    assert!(placed[0].wild);
    assert!((placed[0].end - 4.0 * SECS_PER_FRAME).abs() < 1e-6);
}
