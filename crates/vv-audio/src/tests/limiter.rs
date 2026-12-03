use super::*;

const RATE: u32 = 48_000;

fn sine(freq: f32, amplitude: f32, frames: usize) -> Vec<f32> {
    (0..frames)
        .map(|i| amplitude * (2.0 * std::f32::consts::PI * freq * i as f32 / RATE as f32).sin())
        .collect()
}

fn run(params: &Limiter, mut samples: Vec<f32>) -> Vec<f32> {
    let mut limiter = LimiterProcessor::new(params, RATE, 1);
    for block in samples.chunks_mut(512) {
        limiter.process(block);
    }
    samples
}

fn latency() -> usize {
    (1.5e-3 * RATE as f32) as usize - 1 + LOOKAHEAD
}

#[test]
fn under_the_ceiling_the_signal_only_comes_late() {
    let input = sine(440.0, 0.5, 4800);
    let output = run(&Limiter::DEFAULT, input.clone());
    let delay = latency();
    for (out, x) in output[delay..].iter().zip(&input) {
        assert!((out - x).abs() < 1e-6);
    }
}

#[test]
fn a_peak_is_turned_down_to_the_ceiling_without_clipping_the_rest() {
    let mut input = sine(440.0, 0.25, 9600);
    for (i, x) in input[4800..4810].iter_mut().enumerate() {
        *x = if i % 2 == 0 { 1.5 } else { -1.5 };
    }
    let output = run(&Limiter::DEFAULT, input);
    let ceiling = db_to_linear(-1.0);
    let peak = output.iter().fold(0.0f32, |p, s| p.max(s.abs()));
    assert!(peak <= ceiling + 1e-6, "{peak}");
    assert!(
        output.iter().all(|s| (s.abs() - ceiling).abs() > 1e-4),
        "turned down by the gain, not clipped"
    );
    let delay = latency();
    let turned_down = output[4800 + delay - 2..4800 + delay + 12]
        .iter()
        .fold(0.0f32, |p, s| p.max(s.abs()));
    assert!(
        turned_down > 0.8 * ceiling,
        "the gain reaches the peak, not before: {turned_down}"
    );
    let before = output[1000 + delay..4000 + delay]
        .iter()
        .fold(0.0f32, |p, s| p.max(s.abs()));
    assert!((before - 0.25).abs() < 1e-3, "{before}");
}

#[test]
fn a_loud_tone_settles_at_the_ceiling() {
    let output = run(&Limiter::DEFAULT, sine(997.0, 2.0, 48_000));
    let tail = &output[36_000..];
    let peak = tail.iter().fold(0.0f32, |p, s| p.max(s.abs()));
    let ceiling = db_to_linear(-1.0);
    assert!(peak <= ceiling + 1e-6 && peak > 0.9 * ceiling, "{peak}");
}
