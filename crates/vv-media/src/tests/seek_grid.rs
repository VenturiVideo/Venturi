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
    for ts in [-1024, 0, 1025, 2047, 3072, 4096, 5120, 6473, 7496] {
        assert!(c.observe(ts, 0, 0, 1024, 48000));
    }
    assert_eq!(c.offset(7496, 0, 1024), Some(7497.0));
    assert_eq!(c.offset(1025, 0, 1024), Some(1024.0));
    assert_eq!(c.offset(701, 0, 1024), None);
    assert_eq!(c.offset(8520, 0, 1024), None);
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
    for i in 0..=MAX_BREAKS + crate::audio::ORIGIN_FRAMES {
        assert!(c.observe(i as i64 * 2048, 0, 0, 1024, 48000));
    }
    assert!(c.breaks.len() <= MAX_BREAKS);
    let last = c.last.unwrap();
    assert_eq!(c.offset(16384, 0, 1024), None);
    assert_eq!(c.offset(last, 0, 1024), Some(last as f64));
}

#[test]
fn drift_just_above_five_ms_resets_placement_at_96_khz() {
    let mut c = Grid {
        tolerance: 480.0,
        ..Grid::default()
    };
    for ts in [0, 1024, 2048, 3072, 4096, 5120, 6623, 7649, 8672] {
        assert!(c.observe(ts, 0, 0, 1024, 96000));
    }
    assert_eq!(c.offset(6623, 0, 1024), Some(6144.0));
    assert_eq!(c.offset(7649, 0, 1024), Some(7649.0));
    assert_eq!(c.offset(8672, 0, 1024), Some(8673.0));
}

#[test]
fn startup_counts_frames_until_the_eighth_decoded_frame() {
    let mut c = grid();
    for i in 1..=60 {
        let ts = i * 1024
            + match i {
                1 => 0,
                2 => 300,
                _ => 100,
            };
        assert!(c.observe(ts, 1024, 1024, 1024, 48000));
    }
    assert_eq!(c.offset(61540, 1024, 1024), Some(60416.0));
    assert_eq!(c.offset(2348, 1024, 1024), Some(1024.0));
}
