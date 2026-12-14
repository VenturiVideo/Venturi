use super::*;

fn word(start: f64, end: f64, text: &str) -> Word {
    Word {
        start,
        end,
        text: text.into(),
        confidence: 1.0,
    }
}

fn placed(start: f64, end: f64) -> Placed {
    Placed {
        start,
        end,
        score: 1.0,
        wild: false,
    }
}

fn bounds(words: &[Word]) -> Vec<(f64, f64)> {
    words.iter().map(|w| (w.start, w.end)).collect()
}

#[test]
fn a_word_marked_in_the_silence_moves_to_its_sound() {
    let words = vec![word(1.92, 2.32, "Ora,"), word(2.4, 2.56, "per")];
    let refined = refine(
        words,
        &[placed(2.3, 2.4), placed(2.46, 2.54)],
        &[(2.25, 3.2)],
    );
    assert_eq!(bounds(&refined), [(2.25, 2.4), (2.46, 2.56)]);
}

#[test]
fn a_held_vowel_goes_on_to_the_engines_end() {
    let words = vec![word(12.28, 12.92, "magari"), word(13.16, 13.3, "non")];
    let refined = refine(
        words,
        &[placed(12.24, 12.56), placed(13.12, 13.3)],
        &[(12.16, 13.7)],
    );
    assert_eq!(refined[0].end, 12.92);
}

#[test]
fn a_word_before_a_pause_ends_with_its_sound() {
    let words = vec![word(10.53, 11.73, "Debian"), word(12.28, 12.92, "magari")];
    let refined = refine(
        words,
        &[placed(10.72, 11.42), placed(12.24, 12.56)],
        &[(10.69, 11.58), (12.2, 12.6)],
    );
    assert_eq!(bounds(&refined)[0], (10.69, 11.58));
}

#[test]
fn an_end_never_reaches_into_the_next_word() {
    let words = vec![word(7.97, 8.61, "specificando"), word(8.61, 8.85, "un")];
    let refined = refine(
        words,
        &[placed(7.94, 8.48), placed(8.56, 8.64)],
        &[(6.8, 9.8)],
    );
    assert_eq!(bounds(&refined), [(7.94, 8.56), (8.56, 8.85)]);
}

#[test]
fn a_badly_placed_word_keeps_its_bounds_between_its_neighbours() {
    let words = vec![
        word(0.0, 0.5, "so"),
        word(1.0, 1.4, "E"),
        word(1.3, 1.9, "magari"),
    ];
    let mumbled = Placed {
        score: 0.01,
        ..placed(1.18, 1.2)
    };
    let refined = refine(words, &[placed(0.0, 0.4), mumbled, placed(1.24, 1.6)], &[]);
    assert_eq!(bounds(&refined)[1], (1.0, 1.24));
}

#[test]
fn audio_in_another_language_keeps_the_engines_bounds() {
    let words = vec![word(0.0, 0.5, "the"), word(0.5, 1.0, "thing")];
    let wrong = Placed {
        score: 0.1,
        ..placed(0.2, 0.3)
    };
    let refined = refine(words.clone(), &[wrong.clone(), wrong], &[(0.0, 1.0)]);
    assert_eq!(refined, words);
}

#[test]
fn an_end_stops_where_the_next_word_was_moved_to() {
    let words = vec![word(0.88, 1.44, "per"), word(1.52, 1.84, "esempio")];
    let refined = refine(
        words,
        &[placed(0.9, 1.2), placed(1.5, 1.7)],
        &[(1.312, 1.792)],
    );
    assert_eq!(bounds(&refined), [(0.9, 1.312), (1.312, 1.792)]);
}

#[test]
fn a_badly_placed_word_with_no_room_keeps_its_length_after_its_neighbour() {
    let words = vec![
        word(0.5, 1.0, "so"),
        word(1.0, 1.2, "E"),
        word(1.5, 1.9, "magari"),
    ];
    let mumbled = Placed {
        score: 0.01,
        ..placed(1.28, 1.3)
    };
    let refined = refine(words, &[placed(0.6, 1.26), mumbled, placed(1.5, 1.8)], &[]);
    let (start, end) = bounds(&refined)[1];
    assert_eq!(start, 1.28);
    assert!((end - 1.48).abs() < 1e-9);
}

#[test]
fn a_badly_placed_word_fits_before_where_the_next_one_was_moved_to() {
    let words = vec![
        word(0.5, 0.8, "so"),
        word(1.4, 1.6, "E"),
        word(1.7, 1.9, "magari"),
    ];
    let mumbled = Placed {
        score: 0.01,
        ..placed(1.0, 1.1)
    };
    let refined = refine(
        words,
        &[placed(0.5, 0.8), mumbled, placed(1.5, 1.6)],
        &[(1.3, 1.65)],
    );
    let (start, end) = bounds(&refined)[1];
    assert_eq!(start, 1.0);
    assert!((end - 1.2).abs() < 1e-9);
}

#[test]
fn bounds_are_never_reversed_nor_overlap() {
    let mut seed = 7u64;
    let mut up_to = |max: f64| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        (seed >> 33) as f64 / (1u64 << 31) as f64 * max
    };
    for _ in 0..20_000 {
        let (mut words, mut letters, mut sounds) = (Vec::new(), Vec::new(), Vec::new());
        let (mut heard, mut at, mut sound) = (0.0, 0.0, 0.0);
        for _ in 0..6 {
            let start = heard + up_to(0.4);
            heard = start + 0.08 + up_to(0.5);
            words.push(word(start, heard, "a"));
            let start = at + up_to(0.4);
            at = start + 0.02 + up_to(0.4);
            letters.push(Placed {
                score: if up_to(1.0) < 0.3 { 0.01 } else { 1.0 },
                ..placed(start, at)
            });
            let start = sound + 0.03 + up_to(0.5);
            sound = start + 0.03 + up_to(0.8);
            sounds.push((start, sound));
        }
        if letters.iter().filter(|p| p.score == 1.0).count() < 3 {
            continue;
        }
        let refined = bounds(&refine(words, &letters, &sounds));
        assert!(
            refined.iter().all(|(start, end)| start < end),
            "{refined:?}"
        );
        assert!(refined.windows(2).all(|w| w[0].1 <= w[1].0), "{refined:?}");
    }
}
