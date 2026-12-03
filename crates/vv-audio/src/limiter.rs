//! Lookahead true-peak limiter: the gain reaches what a peak needs by the
//! time the peak plays, so nothing past the ceiling is let through and
//! nothing is clipped.

use std::collections::VecDeque;

use vv_core::Limiter;

use crate::dynamics::BandActivity;
use crate::loudness::{LOOKAHEAD, TAPS, TruePeakPhases, true_peak_phases};
use crate::mixer::db_to_linear;

const LOOKAHEAD_MS: f32 = 1.5;

pub struct LimiterProcessor {
    channels: usize,
    ceiling: f32,
    release: f32,
    phases: TruePeakPhases,
    /// Per channel, the last `TAPS` input samples, oldest first.
    history: Vec<VecDeque<f32>>,
    /// Gain asked by each frame, smoothed by the release only.
    released: f32,
    /// The last `window` released gains, for their minimum and average.
    held: VecDeque<f32>,
    /// The last `window` minimums.
    smoothing: VecDeque<f32>,
    smoothing_sum: f64,
    window: usize,
    /// Input frames not yet played, interleaved.
    delay: VecDeque<f32>,
}

impl LimiterProcessor {
    pub fn new(params: &Limiter, sample_rate: u32, channels: u16) -> Self {
        let channels = channels.max(1) as usize;
        let rate = sample_rate as f32;
        let window = ((LOOKAHEAD_MS * 0.001 * rate) as usize).max(1);
        let latency = window - 1 + LOOKAHEAD;
        Self {
            channels,
            ceiling: db_to_linear(params.ceiling_db),
            release: (-1.0 / (params.release_ms.max(1.0) * 0.001 * rate)).exp(),
            phases: true_peak_phases(),
            history: vec![VecDeque::from(vec![0.0; TAPS]); channels],
            released: 1.0,
            held: VecDeque::from(vec![1.0; window]),
            smoothing: VecDeque::from(vec![1.0; window]),
            smoothing_sum: window as f64,
            window,
            delay: VecDeque::from(vec![0.0; latency * channels]),
        }
    }

    pub fn reset(&mut self) {
        self.history
            .iter_mut()
            .for_each(|h| h.iter_mut().for_each(|s| *s = 0.0));
        self.released = 1.0;
        self.held.iter_mut().for_each(|g| *g = 1.0);
        self.smoothing.iter_mut().for_each(|g| *g = 1.0);
        self.smoothing_sum = self.window as f64;
        self.delay.iter_mut().for_each(|s| *s = 0.0);
    }

    pub fn take_memory_from(&mut self, other: &Self) {
        if self.channels == other.channels && self.window == other.window {
            self.history.clone_from(&other.history);
            self.released = other.released;
            self.held.clone_from(&other.held);
            self.smoothing.clone_from(&other.smoothing);
            self.smoothing_sum = other.smoothing_sum;
            self.delay.clone_from(&other.delay);
        }
    }

    /// The peak of the frame `LOOKAHEAD - 1` frames back, between the
    /// samples too.
    fn true_peak(&self) -> f32 {
        let mut peak = 0.0f32;
        for history in &self.history {
            peak = peak.max(history[LOOKAHEAD - 1].abs());
            for phase in &self.phases {
                let value: f32 = phase.iter().zip(history).map(|(h, s)| h * s).sum();
                peak = peak.max(value.abs());
            }
        }
        peak
    }

    /// In place, interleaved; no allocations past the first block.
    pub fn process(&mut self, samples: &mut [f32]) -> BandActivity {
        let mut activity = BandActivity::default();
        let ch = self.channels;
        for frame in samples.chunks_exact_mut(ch) {
            for (history, &x) in self.history.iter_mut().zip(frame.iter()) {
                history.pop_front();
                history.push_back(x);
            }
            let peak = self.true_peak();
            let needed = if peak > self.ceiling {
                self.ceiling / peak
            } else {
                1.0
            };
            self.released = if needed < self.released {
                needed
            } else {
                needed + self.release * (self.released - needed)
            };
            self.held.pop_front();
            self.held.push_back(self.released);
            let minimum = self.held.iter().copied().fold(1.0f32, f32::min);
            self.smoothing_sum += minimum as f64 - self.smoothing.pop_front().unwrap_or(1.0) as f64;
            self.smoothing.push_back(minimum);
            let gain = (self.smoothing_sum / self.window as f64) as f32;

            for x in frame.iter_mut() {
                self.delay.push_back(*x);
                let played = self.delay.pop_front().unwrap_or(0.0) * gain;
                *x = played.clamp(-self.ceiling, self.ceiling);
                activity.level[0] = activity.level[0].max(x.abs());
            }
            let reduction_db = -20.0 * gain.max(1e-9).log10();
            activity.reduction_db[0] = activity.reduction_db[0].max(reduction_db);
        }
        activity
    }
}

impl crate::effect::Effect for LimiterProcessor {
    fn process(&mut self, samples: &mut [f32]) -> Option<BandActivity> {
        Some(LimiterProcessor::process(self, samples))
    }

    fn reset(&mut self) {
        LimiterProcessor::reset(self);
    }

    fn take_memory_from(&mut self, previous: &dyn crate::effect::Effect) {
        if let Some(previous) = previous.as_any().downcast_ref() {
            LimiterProcessor::take_memory_from(self, previous);
        }
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

#[cfg(test)]
#[path = "tests/limiter.rs"]
mod tests;
