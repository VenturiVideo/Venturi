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
    let result = decode_tdt(frames, blank, |frame, previous, _| {
        calls.borrow_mut().push((frame, previous));
        let decision = script
            .borrow_mut()
            .pop_front()
            .ok_or_else(|| format!("no scripted decision for frame {frame}"))?;
        Ok((decision, (vec![0.0; STATE_VALUES], vec![0.0; STATE_VALUES])))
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

/// Ids: 0 blank, 1 `▁ca`, 2 `o`, 3 `▁b`, 4 a bare `▁`, 5 `▁ab`, 6 `cd`.
fn vocab() -> Vec<String> {
    ["<blk>", "▁ca", "o", "▁b", "▁", "▁ab", "cd"]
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
fn a_late_punctuation_token_does_not_stretch_the_word() {
    let vocab = vec![
        String::from("<blk>"),
        String::from("▁Proxmox"),
        String::from("."),
    ];
    // The "." comes 30 frames after the word's last letter token: the
    // voice paused before it.
    let tokens = [emitted(1, 0, 2), emitted(2, 32, 1)];
    let words = words(&tokens, &vocab);
    assert_eq!(words.len(), 1);
    assert_eq!(words[0].text, "Proxmox.");
    // The word keeps the end of its last letter token.
    assert_eq!((words[0].start, words[0].end), (0, 2));
}

#[test]
fn a_word_without_punctuation_is_unchanged() {
    let tokens = [emitted(1, 0, 2), emitted(2, 2, 4)];
    let words = words(&tokens, &vocab());
    assert_eq!(words[0].text, "cao");
    assert_eq!((words[0].start, words[0].end), (0, 6));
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

/// Two word starts on the same frame (a duration-0 token leaves the frame
/// where it is): the first word keeps a frame, not an empty span.
#[test]
fn words_starting_on_the_same_frame_each_keep_a_frame() {
    let tokens = [emitted(1, 0, 3), emitted(3, 0, 1)];
    let words = words(&tokens, &vocab());
    assert_eq!(words.len(), 2);
    assert_eq!(words[0].text, "ca");
    assert_eq!((words[0].start, words[0].end), (0, 1));
    assert_eq!(words[1].text, "b");
    assert_eq!((words[1].start, words[1].end), (0, 1));
}

#[test]
fn bare_boundaries_and_unknown_ids_add_nothing() {
    let tokens = [emitted(1, 0, 3), emitted(4, 1, 1), emitted(9, 2, 1)];
    let words = words(&tokens, &vocab());
    assert_eq!(words.len(), 1);
    assert_eq!(words[0].text, "ca");
    // The bare ▁ caps the word's end at its own frame.
    assert_eq!(words[0].end, 1);
}

#[test]
fn a_bare_boundary_closes_the_word_and_a_new_one_follows() {
    let tokens = [emitted(5, 0, 1), emitted(4, 1, 1), emitted(6, 2, 1)];
    let words = words(&tokens, &vocab());
    assert_eq!(words.len(), 2);
    assert_eq!(words[0].text, "ab");
    assert_eq!((words[0].start, words[0].end), (0, 1));
    assert_eq!(words[1].text, "cd");
    assert_eq!((words[1].start, words[1].end), (2, 3));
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
    let result = decode_tdt(5, 0, |_, _, _| Err("boom".into()));
    assert_eq!(result.unwrap_err(), "boom");
}

#[test]
fn the_states_advance_only_with_an_emitted_token() {
    // Each decision carries its own states: the blank one must not
    // reach the next call, the token one must.
    let tagged = |v: f32| (vec![v; STATE_VALUES], vec![v * 2.0; STATE_VALUES]);
    let received = RefCell::new(Vec::new());
    let script: RefCell<std::collections::VecDeque<Decision>> =
        RefCell::new([decision(0, 1), decision(5, 1), decision(0, 1)].into());
    let result = decode_tdt(3, 0, |frame, _, states| {
        received.borrow_mut().push(states.clone());
        let decision = script
            .borrow_mut()
            .pop_front()
            .ok_or_else(|| format!("no scripted decision for frame {frame}"))?;
        let new = if decision.token == 0 {
            tagged(1.0)
        } else {
            tagged(3.0)
        };
        Ok((decision, new))
    });
    assert!(result.is_ok());
    // The blank at frame 0 leaves the zeros for frame 1; the token at
    // frame 1 passes its states on to the blank at frame 2.
    assert_eq!(
        received.into_inner(),
        [
            (vec![0.0; STATE_VALUES], vec![0.0; STATE_VALUES]),
            (vec![0.0; STATE_VALUES], vec![0.0; STATE_VALUES]),
            tagged(3.0),
        ]
    );
}

#[test]
fn punctuation_only_words_join_the_previous() {
    let word = |text: &str| FrameWord {
        start: 0,
        end: 1,
        text: text.to_owned(),
        confidence: 0.5,
    };
    let mut words = vec![
        word("."),
        word("ciao"),
        word("."),
        word(".."),
        word("bello"),
        word("."),
    ];
    join_punctuation(&mut words);
    assert_eq!(
        words.iter().map(|w| w.text.as_str()).collect::<Vec<_>>(),
        ["ciao...", "bello."]
    );
}

/// Two loads in one process: ort allows a single environment, so the
/// second load used to fail. Run with:
/// `cargo test -p vv-transcribe --features parakeet-webgpu -- --ignored --nocapture`.
#[test]
#[ignore]
fn a_second_load_in_the_same_process_works() {
    let dir = std::env::var_os("HOME")
        .map(std::path::PathBuf::from)
        .unwrap()
        .join(".cache/venturi/models/parakeet-tdt-0.6b-v3");
    let silence = vec![0.0; SAMPLE_RATE as usize];
    let load_and_transcribe = || {
        let model = Model::load(&dir, Device::Gpu).unwrap();
        transcribe(&model, &silence, &Options::default(), |_| {
            ControlFlow::Continue(())
        })
        .unwrap();
        // `model` drops here, before the next load.
    };
    load_and_transcribe();
    load_and_transcribe();
}

fn heard(start: f64, end: f64, text: &str) -> crate::Word {
    crate::Word {
        start,
        end,
        text: text.into(),
        confidence: 1.0,
    }
}

#[test]
fn a_first_word_placed_early_stays_in_its_piece() {
    let last = heard(2.56, 2.96, "esempio.");
    let piece = 53_920..189_440;
    assert!(is_of_piece(53_280, "Ora,", piece.clone(), Some(&last)));
    assert!(is_of_piece(53_280, "esempio.", piece, Some(&last)));
}

#[test]
fn a_word_starting_where_the_piece_ends_is_of_the_next_one() {
    assert!(is_of_piece(35_519, "E", 8_000..35_520, None));
    assert!(!is_of_piece(35_520, "E", 8_000..35_520, None));
}

#[test]
fn a_word_both_pieces_hear_is_listed_once() {
    let piece = 53_920..189_440;
    for text in ["per", "per,", "Per"] {
        let last = heard(3.2, 3.44, text);
        assert!(!is_of_piece(52_480, "per", piece.clone(), Some(&last)));
    }
}

#[test]
fn a_word_repeated_right_after_itself_is_kept() {
    // 0.1 + 0.2 is just above 0.3, the second one's start.
    let last = heard(0.1, 0.1 + 0.2, "per.");
    assert!(is_of_piece(4_800, "per", 8_000..96_000, Some(&last)));
}
