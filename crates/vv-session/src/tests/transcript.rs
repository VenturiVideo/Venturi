use super::*;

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
