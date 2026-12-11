use super::*;

const FPS: f64 = 25.0;

/// Words at 25 fps, each 10 frames long; `None` marks a pause of 25 frames
/// (1 s).
fn spoken(texts: &[Option<&'static str>]) -> Vec<(f64, f64, &'static str)> {
    let mut at = 0.0;
    let mut words = Vec::new();
    for text in texts {
        match text {
            Some(text) => {
                words.push((at, at + 10.0, *text));
                at += 10.0;
            }
            None => at += 25.0,
        }
    }
    words
}

fn texts(found: &[Repeat]) -> Vec<&str> {
    found.iter().map(|r| r.text.as_str()).collect()
}

#[test]
fn a_word_repeated_across_a_pause_is_found() {
    let words = spoken(&[
        Some("we"),
        Some("got"),
        Some("there"),
        None,
        Some("there"),
        Some("lucky"),
    ]);
    let found = find_repeats(words, FPS);
    assert_eq!(texts(&found), ["there"]);
    assert_eq!(found[0].earlier, (20.0, 30.0));
    assert_eq!(found[0].later, (55.0, 65.0));
}

#[test]
fn a_repeated_opening_is_found_whole() {
    let words = spoken(&[
        Some("and"),
        Some("a"),
        Some("serial"),
        Some("that"),
        Some("counts"),
        None,
        Some("and"),
        Some("a"),
        Some("serial"),
        Some("that"),
        Some("grows"),
    ]);
    let found = find_repeats(words, FPS);
    assert_eq!(texts(&found), ["and a serial that"]);
    assert_eq!(found[0].earlier, (0.0, 40.0));
}

#[test]
fn unheard_speech_never_repeats() {
    let words = spoken(&[
        Some("[?]"),
        Some("[?]"),
        Some("go"),
        Some("[?]"),
        Some("go"),
    ]);
    assert!(find_repeats(words, FPS).is_empty());
}

#[test]
fn case_and_punctuation_do_not_matter() {
    let words = spoken(&[Some("Let's"), Some("open."), Some("let's"), Some("Open,")]);
    assert_eq!(texts(&find_repeats(words, FPS)), ["let's Open,"]);
}

#[test]
fn repeats_far_apart_are_not_reported() {
    // One word not back to back, two words more than 3 s apart, three words
    // more than 10 s apart.
    let mut texts_far = vec![Some("the"), Some("cat"), Some("the")];
    texts_far.extend([Some("same"), Some("name")]);
    texts_far.extend([None; 4]);
    texts_far.extend([Some("same"), Some("name")]);
    texts_far.extend([Some("a"), Some("new"), Some("machine")]);
    texts_far.extend([None; 11]);
    texts_far.extend([Some("a"), Some("new"), Some("machine")]);
    assert!(find_repeats(spoken(&texts_far), FPS).is_empty());
}

/// A word on both sides of a cut is listed twice, the listings overlapping:
/// not a repeat. A word said again right after a cut is.
#[test]
fn at_a_cut_only_a_word_said_twice_repeats() {
    let listed_twice = [(0.0, 12.0, "now"), (8.0, 20.0, "now")];
    assert!(find_repeats(listed_twice, FPS).is_empty());
    let said_twice = [(0.0, 10.0, "now"), (10.0, 20.0, "now")];
    assert_eq!(texts(&find_repeats(said_twice, FPS)), ["now"]);
}

#[test]
fn each_later_occurrence_is_reported_once_with_its_longest_match() {
    let words = spoken(&[
        Some("then"),
        Some("there"),
        Some("are"),
        Some("all"),
        Some("the"),
        None,
        Some("there"),
        Some("are"),
        Some("all"),
        None,
        Some("then"),
        Some("there"),
        Some("are"),
        Some("all"),
        Some("the"),
        Some("values"),
    ]);
    let found = find_repeats(words, FPS);
    assert_eq!(texts(&found), ["there are all", "then there are all the"]);
    assert_eq!(found[1].earlier, (0.0, 50.0));
}

/// A guess repeating the words after it is a false start: reported with
/// the frames of its whole item.
#[test]
fn a_guess_repeating_the_next_words_is_found() {
    let words = [
        (0.0, 12.0, "[? ciao a]"),
        (12.0, 20.0, "ciao"),
        (20.0, 25.0, "a"),
        (25.0, 35.0, "tutti"),
    ];
    let found = find_repeats(words, FPS);
    assert_eq!(texts(&found), ["ciao a"]);
    assert_eq!(found[0].earlier, (0.0, 12.0));
    assert_eq!(found[0].later, (12.0, 25.0));
}

#[test]
fn guesses_never_repeat_each_other() {
    let words = [
        (0.0, 10.0, "[? va va]"),
        (10.0, 20.0, "[? va]"),
        (20.0, 30.0, "bene"),
    ];
    assert!(find_repeats(words, FPS).is_empty());
}
