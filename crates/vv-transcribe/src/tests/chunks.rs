use super::*;

const RATE: usize = SAMPLE_RATE as usize;

fn tone(secs: f32) -> Vec<f32> {
    (0..(secs * RATE as f32) as usize)
        .map(|i| 0.3 * (i as f32 * 0.05).sin())
        .collect()
}

fn silence(secs: f32) -> Vec<f32> {
    vec![0.0; (secs * RATE as f32) as usize]
}

fn assert_covers(ranges: &[(usize, usize)], len: usize) {
    assert_eq!(ranges.first().map(|r| r.0), Some(0));
    assert_eq!(ranges.last().map(|r| r.1), Some(len));
    assert!(ranges.windows(2).all(|w| w[0].1 == w[1].0), "{ranges:?}");
}

#[test]
fn short_audio_is_one_piece() {
    let audio = [tone(3.0), silence(1.0), tone(3.0)].concat();
    assert_eq!(split(&audio), [(0, audio.len())]);
}

#[test]
fn pieces_end_in_the_middle_of_the_first_pause_past_the_target() {
    let audio = [tone(8.0), silence(0.5), tone(4.0), silence(1.0), tone(5.0)].concat();
    let ranges = split(&audio);
    assert_covers(&ranges, audio.len());
    assert_eq!(ranges.len(), 2, "{ranges:?}");
    let cut = ranges[0].1 as f32 / RATE as f32;
    assert!((12.5..13.5).contains(&cut), "{cut}");
}

#[test]
fn short_pauses_do_not_split() {
    let audio = [tone(12.0), silence(0.2), tone(5.0)].concat();
    assert_eq!(split(&audio).len(), 1);
}

#[test]
fn without_pauses_pieces_stop_at_the_maximum() {
    let mut audio = tone(70.0);
    let dip = 20 * RATE;
    audio[dip..dip + RATE / 100].fill(0.001);
    let ranges = split(&audio);
    assert_covers(&ranges, audio.len());
    assert!(ranges.iter().all(|r| r.1 - r.0 <= 30 * RATE), "{ranges:?}");
    assert_eq!(ranges[0].1, dip);
}
