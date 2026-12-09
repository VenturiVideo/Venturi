use super::*;
use std::cell::RefCell;

fn decision(token: usize, duration: usize) -> Decision {
    Decision {
        token,
        duration,
        probability: 0.5,
    }
}

/// Runs `decode_tdt` on `script`, one decision per call, and returns
/// what it emitted and the `(frame, previous)` it was called with.
fn scripted(
    frames: usize,
    blank: usize,
    script: Vec<Decision>,
) -> (Vec<Emitted>, Vec<(usize, usize)>) {
    let calls = RefCell::new(Vec::new());
    let script: RefCell<std::collections::VecDeque<Decision>> = RefCell::new(script.into());
    let result = decode_tdt(frames, blank, |frame, previous| {
        calls.borrow_mut().push((frame, previous));
        script
            .borrow_mut()
            .pop_front()
            .ok_or_else(|| format!("no scripted decision for frame {frame}"))
    });
    (result.unwrap(), calls.into_inner())
}

#[test]
fn vocab_lines_become_tokens_by_id() {
    let vocab = parse_vocab("<blk> 0\n▁ 1\nca 2\n").unwrap();
    assert_eq!(vocab, vec!["<blk>", "▁", "ca"]);
}

#[test]
fn a_malformed_vocab_is_an_error() {
    assert!(parse_vocab("").is_err());
    assert!(parse_vocab("no space here\n").is_err());
    assert!(parse_vocab("a x\n").is_err());
    assert!(parse_vocab("a 0\nb 5\n").is_err());
}

/// Ids: 0 blank, 1 `▁ca`, 2 `o`, 3 `▁b`, 4 a bare `▁`.
fn vocab() -> Vec<String> {
    ["<blk>", "▁ca", "o", "▁b", "▁"]
        .into_iter()
        .map(String::from)
        .collect()
}

fn emitted(token: usize, frame: usize, duration: usize) -> Emitted {
    Emitted {
        token,
        frame,
        duration,
        probability: 1.0,
    }
}

#[test]
fn continuations_join_their_word() {
    let tokens = [emitted(1, 0, 1), emitted(2, 1, 2)];
    let words = words(&tokens, &vocab());
    assert_eq!(words.len(), 1);
    assert_eq!((words[0].start, words[0].end), (0, 3));
    assert_eq!(words[0].text, "cao");
}

#[test]
fn confidence_is_the_mean_token_probability() {
    let mut tokens = vec![emitted(1, 0, 1), emitted(2, 1, 1)];
    tokens[0].probability = 0.4;
    tokens[1].probability = 0.8;
    let words = words(&tokens, &vocab());
    assert!(
        (words[0].confidence - 0.6).abs() < 1e-6,
        "{}",
        words[0].confidence
    );
}

#[test]
fn a_word_ends_before_the_next_starts() {
    let tokens = [emitted(1, 0, 3), emitted(3, 1, 1)];
    let words = words(&tokens, &vocab());
    assert_eq!(words.len(), 2);
    assert_eq!((words[0].start, words[0].end), (0, 1));
    assert_eq!((words[1].start, words[1].end), (1, 2));
}

#[test]
fn bare_boundaries_and_unknown_ids_add_nothing() {
    let tokens = [emitted(4, 0, 1), emitted(1, 1, 1), emitted(9, 2, 1)];
    let words = words(&tokens, &vocab());
    assert_eq!(words.len(), 1);
    assert_eq!(words[0].text, "ca");
}

#[test]
fn a_piece_starting_mid_word_opens_a_word() {
    let tokens = [emitted(2, 4, 0)];
    let words = words(&tokens, &vocab());
    assert_eq!(words.len(), 1);
    assert_eq!((words[0].start, words[0].end), (4, 5));
    assert_eq!(words[0].text, "o");
}

#[test]
fn tokens_advance_the_frame_only_with_their_duration() {
    let (emitted, calls) = scripted(
        5,
        0,
        vec![
            decision(0, 1),
            decision(5, 2),
            decision(0, 1),
            decision(6, 0),
            decision(0, 1),
        ],
    );
    assert_eq!(
        emitted
            .iter()
            .map(|e| (e.token, e.frame))
            .collect::<Vec<_>>(),
        [(5, 1), (6, 4)]
    );
    // The previous token only changes once one is emitted, and a
    // duration-0 token leaves the frame where it is.
    assert_eq!(calls, [(0, 0), (1, 0), (3, 5), (4, 5), (4, 6)]);
}

#[test]
fn a_run_of_duration_zero_tokens_advances_after_ten() {
    let script = std::iter::repeat_with(|| decision(7, 0)).take(20).collect();
    let (emitted, calls) = scripted(2, 0, script);
    assert_eq!(emitted.len(), 20);
    assert_eq!(calls.len(), 20);
    assert!(calls.iter().all(|&(frame, _)| frame < 2));
    assert_eq!(
        calls.iter().filter(|&&(_, previous)| previous == 0).count(),
        1
    );
}

#[test]
fn a_failing_step_stops_decoding() {
    let result = decode_tdt(5, 0, |_, _| Err("boom".into()));
    assert_eq!(result.unwrap_err(), "boom");
}
