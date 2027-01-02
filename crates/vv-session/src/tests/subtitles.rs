use super::*;
use vv_core::ClipId;

const FPS: f64 = 25.0;

fn word(start_secs: f64, end_secs: f64, text: &str) -> TimelineWord {
    TimelineWord {
        start: start_secs * FPS,
        end: end_secs * FPS,
        text: text.into(),
        confidence: 1.0,
        clip: ClipId(1),
    }
}

/// Each cue's text, its lines joined by `|`.
fn texts(words: &[TimelineWord]) -> Vec<String> {
    cues(words, FPS)
        .iter()
        .map(|cue| {
            cue.lines()
                .map(|line| line.iter().map(|w| w.0).collect::<Vec<_>>().join(" "))
                .collect::<Vec<_>>()
                .join("|")
        })
        .collect()
}

#[test]
fn close_words_share_a_numbered_cue_timed_in_seconds() {
    let words = [word(1.0, 1.4, "Hello"), word(1.5, 2.25, "world.")];
    assert_eq!(
        srt(&words, FPS),
        "1\r\n00:00:01,000 --> 00:00:02,250\r\nHello world.\r\n\r\n"
    );
}

#[test]
fn a_pause_a_cut_or_a_sentence_end_starts_a_new_cue() {
    let mut cut = word(4.0, 4.3, "after");
    cut.clip = ClipId(2);
    let words = [
        word(0.0, 0.3, "one"),
        word(0.4, 0.7, "two"),
        word(1.4, 1.6, "paused"),
        word(1.7, 2.0, "Done!"),
        word(2.1, 2.4, "Next"),
        word(2.5, 2.8, "sentence"),
        word(3.3, 3.6, "before"),
        cut,
    ];
    assert_eq!(
        texts(&words),
        ["one two", "paused Done!", "Next sentence before", "after"]
    );
}

#[test]
fn speech_the_engine_could_not_transcribe_is_left_out() {
    let words = [
        word(0.0, 0.3, "[?]"),
        word(0.4, 0.7, "heard"),
        word(0.8, 1.0, "[?]"),
    ];
    assert_eq!(texts(&words), ["heard"]);
}

#[test]
fn long_text_breaks_into_two_balanced_lines_then_a_new_cue() {
    let words: Vec<_> = (0..16)
        .map(|i| word(i as f64 * 0.3, i as f64 * 0.3 + 0.2, "abcdefg"))
        .collect();
    let five = "abcdefg abcdefg abcdefg abcdefg abcdefg";
    let three = "abcdefg abcdefg abcdefg";
    assert_eq!(
        texts(&words),
        [format!("{five}|{five}"), format!("{three}|{three}")]
    );
    assert!(srt(&words, FPS).contains(&format!("\r\n{five}\r\n{five}\r\n\r\n2\r\n")));
}

#[test]
fn a_cue_lasts_at_most_seven_seconds() {
    let words: Vec<_> = (0..10)
        .map(|i| word(i as f64 * 0.9, i as f64 * 0.9 + 0.5, "w"))
        .collect();
    assert_eq!(texts(&words), ["w w w w w w w w", "w w"]);
}

#[test]
fn a_short_cue_lasts_a_second_without_overlapping_the_next() {
    let words = [
        word(0.0, 0.2, "Yes."),
        word(0.6, 0.8, "No."),
        word(5.0, 5.2, "Maybe."),
    ];
    assert!(srt(&words, FPS).contains(
        "00:00:00,000 --> 00:00:00,600\r\nYes.\r\n\r\n\
         2\r\n00:00:00,600 --> 00:00:01,600\r\nNo.\r\n\r\n\
         3\r\n00:00:05,000 --> 00:00:06,000\r\n"
    ));
}

#[test]
fn hours_minutes_and_milliseconds_are_padded() {
    assert_eq!(Timestamp(3723.0456).to_string(), "01:02:03,046");
}

#[test]
fn sentences_starting_together_share_a_cue() {
    let words = [word(1.0, 1.1, "Yes."), word(1.0, 1.4, "No.")];
    assert_eq!(
        srt(&words, FPS),
        "1\r\n00:00:01,000 --> 00:00:02,000\r\nYes. No.\r\n\r\n"
    );
}

#[test]
fn sentences_starting_together_stay_in_the_cue_already_open() {
    let words = [
        word(0.0, 0.1, "Hello"),
        word(0.2, 0.24, "Yes."),
        word(0.2, 0.5, "No."),
        word(0.6, 0.9, "Next"),
    ];
    assert_eq!(texts(&words), ["Hello Yes. No.", "Next"]);
}

#[test]
fn words_starting_together_share_a_cue_even_past_two_lines() {
    let long = "a".repeat(40);
    let words = [0.1, 0.2, 0.3].map(|end| word(1.0, 1.0 + end, &long));
    assert_eq!(cues(&words, FPS).len(), 1);
    assert_eq!(srt(&words, FPS).matches(&long).count(), 3);
}

/// Even too long for two lines, the text is not left on a single one.
#[test]
fn a_cue_past_two_lines_is_still_broken_in_two() {
    let long = "a".repeat(41);
    let words = [
        word(0.0, 0.5, &long),
        word(0.6, 0.9, &long),
        word(0.6, 1.0, "end"),
    ];
    assert_eq!(texts(&words), [format!("{long}|{long} end")]);
}

#[test]
fn a_word_slowed_past_seven_seconds_is_shown_for_seven() {
    assert!(srt(&[word(1.0, 11.0, "slow")], FPS).contains("00:00:01,000 --> 00:00:08,000"));
}

#[test]
fn a_word_longer_than_a_line_is_kept_whole() {
    let long = "a".repeat(50);
    let words = [word(0.0, 0.5, "before"), word(0.6, 1.0, &long)];
    assert_eq!(texts(&words), ["before", long.as_str()]);
}

#[test]
fn a_pause_of_exactly_the_threshold_always_starts_a_new_cue() {
    for i in 0..200 {
        let end = i as f64 * 0.02 + 0.2;
        let words = [word(end - 0.2, end, "a"), word(end + 0.6, end + 0.8, "b")];
        assert_eq!(texts(&words), ["a", "b"]);
    }
}

#[test]
fn a_cue_of_exactly_seven_seconds_stays_whole() {
    for i in 0..200 {
        let start = i as f64 * 0.02;
        let words: Vec<_> = (0..14)
            .map(|k| {
                word(
                    start + (k as f64) * 0.5,
                    start + ((k + 1) as f64) * 0.5,
                    "w",
                )
            })
            .collect();
        assert_eq!(texts(&words).len(), 1);
    }
}
