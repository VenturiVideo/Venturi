use super::*;

fn grid() -> Grid {
    Grid {
        tolerance: 240.0,
        ..Grid::default()
    }
}

#[test]
fn a_gap_starts_a_new_grid() {
    let mut c = grid();
    for ts in [-1024, 0, 1025, 2047, 3401, 4424] {
        assert!(c.observe(ts, 0, 0, 1024, 48000));
    }
    assert_eq!(c.offset(4424, 0, 1024), Some(4425.0));
    assert_eq!(c.offset(1025, 0, 1024), Some(1024.0));
    assert_eq!(c.offset(701, 0, 1024), None);
    assert_eq!(c.offset(5448, 0, 1024), None);
}

#[test]
fn reject_missing_anchor_and_non_monotonic_timestamps() {
    for invalid in [0, -1] {
        let mut c = grid();
        assert!(c.observe(0, 0, 0, 1024, 48000));
        assert!(!c.observe(invalid, 0, 0, 1024, 48000));
    }
    assert!(!grid().observe(1, 0, 0, 1024, 48000));
}

#[test]
fn only_the_oldest_discontinuities_are_evicted() {
    let mut c = grid();
    for i in 0..=MAX_BREAKS {
        assert!(c.observe(i as i64 * 2048, 0, 0, 1024, 48000));
    }
    assert!(c.breaks.len() <= MAX_BREAKS);
    let last = c.last.unwrap();
    assert_eq!(c.offset(0, 0, 1024), None);
    assert_eq!(c.offset(last, 0, 1024), Some(last as f64));
}

#[test]
fn drift_just_above_five_ms_resets_placement_at_96_khz() {
    let mut c = Grid {
        tolerance: 480.0,
        ..Grid::default()
    };
    for ts in [0, 1503, 2529, 3552] {
        assert!(c.observe(ts, 0, 0, 1024, 96000));
    }
    assert_eq!(c.offset(1503, 0, 1024), Some(1024.0));
    assert_eq!(c.offset(2529, 0, 1024), Some(2529.0));
    assert_eq!(c.offset(3552, 0, 1024), Some(3553.0));
}
