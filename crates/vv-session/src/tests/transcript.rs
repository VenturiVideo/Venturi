use super::*;
use vv_core::{ClipSource, Id, MediaId, Rational};

const FPS: f64 = 25.0;

fn clip(timeline_start: FrameIdx, source_offset: FrameIdx, len: FrameIdx, speed: Rational) -> Clip {
    Clip::new(
        ClipId(1),
        ClipSource::Media(MediaId::from_raw(0)),
        source_offset,
        timeline_start,
        len,
        Rational::one(),
        speed,
    )
}

fn word(start: f64, end: f64, text: &str) -> Word {
    Word {
        start,
        end,
        text: text.into(),
        confidence: 1.0,
    }
}

fn placed(start: f64, end: f64) -> TimelineWord {
    TimelineWord {
        start,
        end,
        text: String::new(),
        confidence: 1.0,
        clip: ClipId(1),
    }
}

#[test]
fn gaps_are_the_parts_of_the_range_no_span_covers() {
    let spans = [(2.0, 4.0), (6.0, 8.0)];
    assert_eq!(
        gaps(&spans, 0.0..10.0),
        [(0.0, 2.0), (4.0, 6.0), (8.0, 10.0)]
    );
    assert_eq!(gaps(&spans, 3.0..7.0), [(4.0, 6.0)]);
    assert!(gaps(&spans, 2.5..3.5).is_empty());
    assert_eq!(gaps(&[], 1.0..2.0), [(1.0, 2.0)]);
}

#[test]
fn spans_merge_when_they_touch_or_overlap() {
    let mut spans = vec![(0.0, 2.0), (6.0, 8.0)];
    add_span(&mut spans, (2.0, 3.0));
    assert_eq!(spans, [(0.0, 3.0), (6.0, 8.0)]);
    add_span(&mut spans, (2.5, 7.0));
    assert_eq!(spans, [(0.0, 8.0)]);
    add_span(&mut spans, (9.0, 10.0));
    assert_eq!(spans, [(0.0, 8.0), (9.0, 10.0)]);
}

#[test]
fn a_cache_of_another_model_is_discarded() {
    let dir = vv_media::test_support::TempDir::new("transcript-cache");
    let path = dir.path().join("t.json");
    let stale = Cache {
        model: "another".into(),
        spans: vec![(0.0, 1.0)],
        words: Vec::new(),
    };
    let italian = language("it").unwrap();
    save_cache(&path, &stale).unwrap();
    assert!(load_cache(&path, italian).spans.is_empty());
    let current = Cache {
        model: italian.repo.into(),
        ..stale
    };
    save_cache(&path, &current).unwrap();
    assert_eq!(load_cache(&path, italian).spans, [(0.0, 1.0)]);
}

#[test]
fn clip_words_are_placed_where_the_clip_plays_them() {
    // Media seconds 2..6 at timeline frame 100.
    let clip = clip(100, 50, 100, Rational::one());
    let words = [
        word(1.0, 1.9, "before"),
        word(1.9, 2.3, "edge"),
        word(3.0, 3.4, "inside"),
        word(5.9, 6.3, "after"),
    ];
    let placed = clip_words(&clip, FPS, &words);
    let texts: Vec<_> = placed.iter().map(|w| w.text.as_str()).collect();
    assert_eq!(texts, ["edge", "inside"]);
    assert_eq!((placed[1].start, placed[1].end), (125.0, 135.0));
    // "edge" starts before the clip: it is clipped to its first frame.
    assert_eq!(placed[0].start, 100.0);
}

#[test]
fn clip_words_follow_the_speed() {
    let clip = clip(0, 0, 100, Rational::new(2, 1));
    let placed = clip_words(&clip, FPS, &[word(2.0, 2.4, "fast")]);
    assert_eq!((placed[0].start, placed[0].end), (25.0, 30.0));
}

#[test]
fn a_frozen_or_disabled_clip_says_nothing() {
    let mut frozen = clip(0, 0, 100, Rational::one());
    frozen.freeze = Some(0);
    assert!(clip_words(&frozen, FPS, &[word(1.0, 1.5, "x")]).is_empty());
    let mut disabled = clip(0, 0, 100, Rational::one());
    disabled.disabled = true;
    assert!(clip_words(&disabled, FPS, &[word(1.0, 1.5, "x")]).is_empty());
}

fn words_cut(words: &[TimelineWord], first: usize, last: usize) -> (FrameIdx, FrameIdx) {
    let tokens: Vec<_> = (0..words.len()).map(Token::Word).collect();
    tokens_cut(words, &tokens, first, last, FPS)
}

#[test]
fn a_cut_goes_from_the_middle_of_the_gap_before_to_the_middle_of_the_gap_after() {
    let words = [
        placed(0.0, 10.0),
        placed(20.0, 30.0),
        placed(31.0, 40.0),
        placed(60.0, 70.0),
    ];
    assert_eq!(words_cut(&words, 1, 2), (15, 50));
    assert_eq!(words_cut(&words, 2, 2), (31, 50));
}

#[test]
fn a_cut_with_no_word_on_a_side_keeps_a_short_edge() {
    let words = [placed(10.0, 20.0), placed(30.0, 40.0)];
    // 0.15 s at 25 fps is 3.75 frames.
    assert_eq!(words_cut(&words, 0, 0), (6, 25));
    assert_eq!(words_cut(&words, 1, 1), (25, 44));
    assert_eq!(words_cut(&[placed(1.0, 2.0)], 0, 0), (0, 6));
}

#[test]
fn only_long_silences_are_pause_tokens() {
    // Gaps of 0.4 s and 0.8 s at 25 fps.
    let words = [placed(0.0, 10.0), placed(20.0, 30.0), placed(50.0, 60.0)];
    assert_eq!(
        tokens(&words, FPS),
        [
            Token::Word(0),
            Token::Word(1),
            Token::Pause(1),
            Token::Word(2)
        ]
    );
}

#[test]
fn a_cut_pause_keeps_a_short_silence_and_combines_with_words() {
    let words = [placed(0.0, 10.0), placed(20.0, 30.0), placed(80.0, 90.0)];
    let tokens = tokens(&words, FPS);
    // 0.3 s kept: 3.75 frames on each side.
    assert_eq!(tokens_cut(&words, &tokens, 2, 2, FPS), (34, 76));
    // A word and the pause after it.
    assert_eq!(tokens_cut(&words, &tokens, 1, 2, FPS), (15, 76));
    // The pause and the word after it.
    assert_eq!(tokens_cut(&words, &tokens, 2, 3, FPS), (34, 94));
}

#[test]
fn commits_of_two_workers_both_stay() {
    let dir = vv_media::test_support::TempDir::new("transcript-commit");
    let path = dir.path().join("t.json");
    let italian = language("it").unwrap();
    // Two workers loaded the empty cache; each commits its own span.
    commit(&path, italian, (0.0, 10.0), vec![word(1.0, 1.5, "uno")]).unwrap();
    let cache = commit(&path, italian, (20.0, 30.0), vec![word(21.0, 21.5, "due")]).unwrap();
    assert_eq!(cache.spans, [(0.0, 10.0), (20.0, 30.0)]);
    let texts: Vec<_> = cache.words.iter().map(|w| w.text.as_str()).collect();
    assert_eq!(texts, ["uno", "due"]);
    // Committing a span again replaces its words.
    let cache = commit(&path, italian, (0.0, 10.0), vec![word(2.0, 2.5, "tre")]).unwrap();
    let texts: Vec<_> = cache.words.iter().map(|w| w.text.as_str()).collect();
    assert_eq!(texts, ["tre", "due"]);
}

#[test]
fn a_gap_in_the_timestamps_stays_silent_in_the_samples() {
    let dir = vv_media::test_support::TempDir::new("transcript-gap");
    let path = dir.path().join("gap.mkv");
    // A tone, with 1 s missing from its timestamps at 2 s.
    vv_media::test_support::ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=16000:duration=4",
            "-af",
            "asetpts='if(gte(T,2),PTS+SR,PTS)'",
            "-c:a",
            "pcm_s16le",
        ],
        &path,
    );
    let samples = decode(&path, 0, 0.0..5.0).unwrap();
    let loud = |secs: f64| {
        let at = (secs * SAMPLE_RATE as f64) as usize;
        samples[at..at + 1600].iter().any(|s| s.abs() > 0.05)
    };
    assert!(loud(1.0) && !loud(2.4) && loud(3.5));
}
