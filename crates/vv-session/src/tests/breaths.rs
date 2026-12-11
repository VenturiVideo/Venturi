use super::*;

/// 30 windows: speech up to 5, room tone, a noisy stretch at 14..18, room
/// tone, speech from 26.
fn pause_with(level: f32, rate: f32, gap_before: usize) -> (Vec<bool>, Vec<f32>, Vec<f32>) {
    let start = 5 + gap_before;
    let mut loud = vec![false; 30];
    let mut levels = vec![-60.0; 30];
    let mut rates = vec![0.05; 30];
    for w in (0..5).chain(26..30) {
        loud[w] = true;
        levels[w] = -20.0;
    }
    for w in start..start + 4 {
        loud[w] = true;
        levels[w] = level;
        rates[w] = rate;
    }
    (loud, levels, rates)
}

#[test]
fn a_soft_noisy_stretch_alone_in_a_pause_is_a_breath() {
    let (loud, levels, rates) = pause_with(-40.0, 0.4, 9);
    let found = breaths(0..30, &loud, &loud, &[false; 30], &levels, &rates, -20.0);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0], 14..18);
}

#[test]
fn a_noisy_stretch_after_a_stop_closure_is_not_a_breath() {
    let (loud, levels, rates) = pause_with(-40.0, 0.4, 3);
    assert!(breaths(0..30, &loud, &loud, &[false; 30], &levels, &rates, -20.0).is_empty());
}

#[test]
fn a_voiced_stretch_is_not_a_breath() {
    let (loud, levels, rates) = pause_with(-40.0, 0.05, 9);
    assert!(breaths(0..30, &loud, &loud, &[false; 30], &levels, &rates, -20.0).is_empty());
}

#[test]
fn a_noisy_stretch_near_speech_level_is_not_a_breath() {
    let (loud, levels, rates) = pause_with(-25.0, 0.4, 9);
    assert!(breaths(0..30, &loud, &loud, &[false; 30], &levels, &rates, -20.0).is_empty());
}

#[test]
fn without_crossing_rates_there_are_no_breaths() {
    let (loud, levels, _) = pause_with(-40.0, 0.4, 9);
    assert!(breaths(0..30, &loud, &loud, &[false; 30], &levels, &[], -20.0).is_empty());
}

#[test]
fn a_long_noisy_stretch_right_after_speech_is_a_breath_only_under_no_word() {
    let long = |gap_before| {
        let (loud, mut levels, mut rates) = pause_with(-40.0, 0.4, gap_before);
        for w in 5 + gap_before + 4..5 + gap_before + 7 {
            levels[w] = -40.0;
            rates[w] = 0.4;
        }
        let audible: Vec<bool> = levels.iter().map(|&level| level > -60.0).collect();
        (loud, audible, levels, rates)
    };
    let (loud, audible, levels, rates) = long(2);
    let found = breaths(0..30, &loud, &audible, &[false; 30], &levels, &rates, -20.0);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0], 7..14);

    let mut under_item = [false; 30];
    under_item[7] = true;
    assert!(breaths(0..30, &loud, &audible, &under_item, &levels, &rates, -20.0).is_empty());

    let (loud, levels, rates) = pause_with(-40.0, 0.4, 2);
    let audible: Vec<bool> = levels.iter().map(|&level| level > -60.0).collect();
    assert!(breaths(0..30, &loud, &audible, &[false; 30], &levels, &rates, -20.0).is_empty());
}
