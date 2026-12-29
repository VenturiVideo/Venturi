use super::*;
use crate::loudness::LevelMeter;
use vv_core::NormalizeMode;

const RATE: u32 = 48_000;

/// Interleaved stereo, the same sine on both channels.
fn sine(amplitude: f32, seconds: f64) -> Vec<f32> {
    (0..(RATE as f64 * seconds) as usize)
        .flat_map(|i| {
            let t = i as f64 / RATE as f64;
            [amplitude * (2.0 * std::f64::consts::PI * 997.0 * t).sin() as f32; 2]
        })
        .collect()
}

#[test]
fn a_steady_tone_reads_the_same_on_every_window() {
    let mut meter = LoudnessMeter::new(RATE, 2);
    for block in sine(0.1, 5.0).chunks(2 * MIX_BLOCK_FRAMES) {
        meter.push(block);
    }
    let reading = meter.reading();
    for value in [reading.momentary, reading.short_term, reading.integrated] {
        assert!((value + 20.0).abs() < 0.05, "{reading:?}");
    }
    assert!((reading.true_peak + 20.0).abs() < 0.1, "{reading:?}");
}

#[test]
fn the_windows_wait_for_enough_signal() {
    let mut meter = LoudnessMeter::new(RATE, 2);
    meter.push(&sine(0.1, 0.35));
    assert_eq!(meter.reading().momentary, f32::NEG_INFINITY);
    meter.push(&sine(0.1, 1.0));
    assert!(meter.reading().momentary.is_finite());
    assert_eq!(meter.reading().short_term, f32::NEG_INFINITY);
}

#[test]
fn the_integrated_loudness_agrees_with_the_one_of_a_normalization() {
    let signal = [
        vec![0.0; 2 * RATE as usize],
        sine(0.2, 4.0),
        sine(0.09, 3.0),
        sine(0.005, 3.0),
        sine(0.4, 1.3),
    ]
    .concat();
    let mut meter = LoudnessMeter::new(RATE, 2);
    meter.push(&signal);
    let mut reference = LevelMeter::new(NormalizeMode::Loudness, RATE, 2);
    reference.push(&signal);
    let reference = 20.0 * reference.finish().log10();
    let integrated = meter.reading().integrated;
    assert!(
        (integrated - reference).abs() < 0.05,
        "{integrated} vs {reference}"
    );
}

#[test]
fn a_jump_empties_the_windows_and_a_reset_everything() {
    let tap = LoudnessTap::new(RATE, 2);
    let tone = sine(0.1, 4.0);
    let frames = (tone.len() / 2) as u64;
    tap.stage(&tone, 0);
    tap.finish_buffer(true);
    let before = tap.reading();
    assert!(before.short_term.is_finite());

    tap.stage(&sine(0.1, 0.2), frames + 1000);
    tap.finish_buffer(true);
    let after = tap.reading();
    assert_eq!(after.short_term, f32::NEG_INFINITY);
    assert_eq!(after.integrated, before.integrated);

    tap.reset();
    assert_eq!(tap.reading(), LoudnessReading::NONE);
    tap.stage(&sine(0.01, 1.0), 0);
    tap.finish_buffer(true);
    assert!((tap.reading().integrated + 40.0).abs() < 0.1);
}

#[test]
fn nothing_from_before_a_reset_or_a_jump_is_measured_after_it() {
    let partial = sine(1.0, 0.0999);
    let frames = (partial.len() / 2) as u64;
    let silence = vec![0.0; 2 * RATE as usize];

    let tap = LoudnessTap::new(RATE, 2);
    tap.stage(&partial, 0);
    tap.finish_buffer(true);
    tap.reset();
    tap.stage(&silence, frames);
    tap.finish_buffer(true);
    assert_eq!(tap.reading(), LoudnessReading::NONE);

    let tap = LoudnessTap::new(RATE, 2);
    tap.stage(&partial, 0);
    tap.finish_buffer(true);
    tap.stage(&silence, frames + 1000);
    tap.finish_buffer(true);
    assert_eq!(tap.reading().integrated, f32::NEG_INFINITY);
    assert!(tap.reading().true_peak > -0.1, "the peak stays");
}

#[test]
fn the_true_peak_of_a_signal_that_ends_loud_is_not_missed() {
    let mut signal = vec![0.0; 2 * RATE as usize];
    let end = signal.len() - 4;
    signal[end..].fill(0.5);
    let mut meter = LoudnessMeter::new(RATE, 2);
    meter.push(&signal);
    let mut reference = LevelMeter::new(NormalizeMode::TruePeak, RATE, 2);
    reference.push(&signal);
    let running = meter.reading().true_peak;
    let finished = meter.finish().true_peak;
    assert_eq!(finished, 20.0 * reference.finish().log10());
    assert!(finished > running + 1.0);
}

#[test]
fn a_reading_measured_before_a_reset_stays_hidden_until_the_next_one() {
    let tap = LoudnessTap::new(RATE, 2);
    let tone = sine(0.5, 1.0);
    let frames = (tone.len() / 2) as u64;
    tap.stage(&tone, 0);
    tap.finish_buffer(true);
    let before = tap.reading();
    tap.reset();
    tap.reset();
    assert_eq!(tap.latest(), (LoudnessReading::NONE, frames));
    tap.stage(&tone, frames);
    tap.finish_buffer(true);
    assert_eq!(tap.latest(), (before, 2 * frames));
}

#[test]
fn a_rejected_multiblock_buffer_leaves_the_running_history_intact() {
    let tap = LoudnessTap::new(RATE, 2);
    let mut reference = LoudnessMeter::new(RATE, 2);
    let tone = sine(0.1, 1.0);
    let loud = sine(0.9, 0.1);
    let mut frame = 0;
    for chunk in tone.chunks(512) {
        tap.stage(chunk, frame);
        tap.finish_buffer(true);
        reference.push(chunk);
        frame += (chunk.len() / 2) as u64;
        assert_eq!(tap.latest(), (reference.reading(), frame));
    }
    let before = tap.latest();
    let mut pos = frame;
    for chunk in loud.chunks(512) {
        tap.stage(chunk, pos);
        pos += (chunk.len() / 2) as u64;
        assert_eq!(tap.latest(), before);
    }
    tap.finish_buffer(false);
    assert_eq!(tap.latest(), before);
    for chunk in tone.chunks(512) {
        tap.stage(chunk, frame);
        reference.push(chunk);
        frame += (chunk.len() / 2) as u64;
    }
    tap.finish_buffer(true);
    assert_eq!(tap.latest(), (reference.reading(), frame));
}

#[test]
fn resetting_a_staged_meter_never_revives_the_old_reading() {
    let tap = LoudnessTap::new(RATE, 2);
    let tone = sine(0.5, 0.1);
    tap.stage(&tone, 0);
    tap.reset();
    tap.finish_buffer(true);
    assert_eq!(tap.reading(), LoudnessReading::NONE);
    tap.stage(&tone, 0);
    tap.finish_buffer(false);
    assert_eq!(tap.reading(), LoudnessReading::NONE);
    tap.stage(&tone, 0);
    tap.finish_buffer(true);
    assert_ne!(tap.reading(), LoudnessReading::NONE);
}
