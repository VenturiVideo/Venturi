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
    save_cache(&path, &stale).unwrap();
    assert!(load_cache(&path).spans.is_empty());
    let current = Cache {
        model: MODEL_ID.into(),
        ..stale
    };
    save_cache(&path, &current).unwrap();
    assert_eq!(load_cache(&path).spans, [(0.0, 1.0)]);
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

#[test]
fn a_cut_goes_from_the_middle_of_the_gap_before_to_the_middle_of_the_gap_after() {
    let words = [
        placed(0.0, 10.0),
        placed(20.0, 30.0),
        placed(31.0, 40.0),
        placed(60.0, 70.0),
    ];
    assert_eq!(words_cut(&words, 1, 2, FPS), (15, 50));
    assert_eq!(words_cut(&words, 2, 2, FPS), (31, 50));
}

#[test]
fn a_cut_with_no_word_on_a_side_keeps_a_short_edge() {
    let words = [placed(10.0, 20.0), placed(30.0, 40.0)];
    // 0.15 s at 25 fps is 3.75 frames.
    assert_eq!(words_cut(&words, 0, 0, FPS), (6, 25));
    assert_eq!(words_cut(&words, 1, 1, FPS), (25, 44));
    assert_eq!(words_cut(&[placed(1.0, 2.0)], 0, 0, FPS), (0, 6));
}
