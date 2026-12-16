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

/// White noise at amplitude 0.01: a floor of about -45 dB, above the fixed
/// `PAUSE_DB`, so only the relative threshold calls it quiet.
#[cfg(any(feature = "parakeet-webgpu", feature = "parakeet-cuda"))]
fn noise(secs: f32) -> Vec<f32> {
    let mut state = 0x2545_f491u32;
    (0..(secs * RATE as f32) as usize)
        .map(|_| {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            0.01 * (2.0 * state as f32 / u32::MAX as f32 - 1.0)
        })
        .collect()
}

#[cfg(any(feature = "parakeet-webgpu", feature = "parakeet-cuda"))]
#[test]
fn utterances_cut_at_every_pause() {
    let audio = [tone(2.0), silence(0.5), tone(2.0), silence(0.5), tone(2.0)].concat();
    let ranges = utterances(&audio, 30);
    assert_covers(&ranges, audio.len());
    // Cuts in the middle of the two 0.5 s pauses: 2.25 s and 4.75 s.
    assert_eq!(
        ranges,
        [
            (0, 225 * HOP),
            (225 * HOP, 475 * HOP),
            (475 * HOP, audio.len())
        ]
    );
}

#[cfg(any(feature = "parakeet-webgpu", feature = "parakeet-cuda"))]
#[test]
fn utterances_keep_a_gap_below_the_minimum_pause_together() {
    let audio = [
        silence(1.0),
        tone(2.0),
        silence(0.1),
        tone(2.0),
        silence(1.0),
    ]
    .concat();
    // The 0.1 s gap (10 hops) does not separate, and the leading and
    // trailing silence goes to the one piece.
    let ranges = utterances(&audio, 30);
    assert_eq!(ranges, [(0, audio.len())], "{ranges:?}");
}

#[cfg(any(feature = "parakeet-webgpu", feature = "parakeet-cuda"))]
#[test]
fn utterances_split_at_pauses_above_a_noisy_floor() {
    let audio = [tone(2.0), noise(0.5), tone(2.0), noise(0.5), tone(2.0)].concat();
    let ranges = utterances(&audio, 30);
    assert_covers(&ranges, audio.len());
    assert_eq!(ranges.len(), 3, "{ranges:?}");
    let cut = ranges[0].1 as f32 / RATE as f32;
    assert!((2.2..2.3).contains(&cut), "{cut}");
}

#[cfg(any(feature = "parakeet-webgpu", feature = "parakeet-cuda"))]
#[test]
fn utterances_of_silence_are_none() {
    assert!(utterances(&silence(5.0), 30).is_empty());
}

/// A 40 s tone at about -35 dBFS: quieter than the cap, so no hop counts as
/// speech, but not silence: the fallback splits the file.
#[cfg(any(feature = "parakeet-webgpu", feature = "parakeet-cuda"))]
#[test]
fn utterances_fall_back_to_split_when_quiet_but_not_silent() {
    let audio: Vec<f32> = (0..(40 * RATE))
        .map(|i| 0.025 * (i as f32 * 0.05).sin())
        .collect();
    let ranges = utterances(&audio, 30);
    assert_covers(&ranges, audio.len());
    assert!(
        ranges.iter().all(|r| r.1 - r.0 <= MAX_HOPS * HOP),
        "{ranges:?}"
    );
}

#[cfg(any(feature = "parakeet-webgpu", feature = "parakeet-cuda"))]
#[test]
fn utterances_merge_a_click_into_the_previous_piece() {
    let click = vec![0.9; RATE / 200]; // 5 ms.
    let audio = [tone(2.0), silence(0.5), click, silence(0.5), tone(2.0)].concat();
    let ranges = utterances(&audio, 30);
    assert_covers(&ranges, audio.len());
    // The click joins the first tone: no piece of its own.
    assert_eq!(
        ranges,
        [(0, 275 * HOP), (275 * HOP, audio.len())],
        "{ranges:?}"
    );
}

#[cfg(any(feature = "parakeet-webgpu", feature = "parakeet-cuda"))]
#[test]
fn utterances_split_a_long_piece_at_its_quietest_hop() {
    let mut audio = [silence(5.0), tone(34.0), silence(1.0)].concat();
    let dip = 1500 * HOP;
    audio[dip..dip + HOP].fill(0.001);
    let ranges = utterances(&audio, 30);
    assert_covers(&ranges, audio.len());
    // 34 s of speech, cut once at the dip: two pieces below 30 s.
    assert_eq!(ranges, [(0, dip), (dip, audio.len())], "{ranges:?}");
    assert!(ranges.iter().all(|r| r.1 - r.0 <= 30 * RATE), "{ranges:?}");
}

/// A continuous tone sits above the relative threshold: with no quiet part
/// the floor would be the speech itself, so the cap keeps every hop speech.
#[cfg(any(feature = "parakeet-webgpu", feature = "parakeet-cuda"))]
#[test]
fn utterances_of_a_continuous_tone_cover_the_file() {
    let audio = tone(40.0);
    let ranges = utterances(&audio, 30);
    assert_covers(&ranges, audio.len());
    assert!(ranges.len() > 1, "{ranges:?}");
    assert!(
        ranges.iter().all(|r| r.1 - r.0 <= MAX_HOPS * HOP),
        "{ranges:?}"
    );
}

#[cfg(any(feature = "parakeet-webgpu", feature = "parakeet-cuda"))]
#[test]
fn utterances_split_before_a_quiet_hop_past_the_limit() {
    let mut audio = [silence(5.0), tone(32.0), silence(1.0)].concat();
    let dip = 3400 * HOP;
    audio[dip..dip + HOP].fill(0.001);
    let ranges = utterances(&audio, 30);
    assert_covers(&ranges, audio.len());
    // The uniquely quiet dip sits past `from + MAX_HOPS`: the search skips
    // it, or the first piece would be longer than MAX_HOPS.
    assert!(ranges[0].1 < dip, "{ranges:?}");
    assert!(
        ranges.iter().all(|r| r.1 - r.0 <= MAX_HOPS * HOP),
        "{ranges:?}"
    );
}

#[cfg(any(feature = "parakeet-webgpu", feature = "parakeet-cuda"))]
#[test]
fn utterances_split_the_trailing_silence_too() {
    let audio = [tone(2.0), silence(120.0)].concat();
    let ranges = utterances(&audio, 30);
    assert_covers(&ranges, audio.len());
    assert!(ranges.len() > 1, "{ranges:?}");
    assert!(
        ranges.iter().all(|r| r.1 - r.0 <= MAX_HOPS * HOP),
        "{ranges:?}"
    );
}
