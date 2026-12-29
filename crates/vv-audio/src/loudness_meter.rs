//! Running loudness of a signal (EBU R128): momentary, short-term,
//! integrated and true peak, readable while it is still being pushed.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering, fence};

use crate::loudness::{
    ABSOLUTE_GATE_LUFS, RELATIVE_GATE_LU, SEGMENTS_PER_BLOCK, TruePeak, Weighted, loudness,
};
use crate::mixer::MIX_BLOCK_FRAMES;

/// 3 s of 100 ms segments.
const SHORT_TERM_SEGMENTS: usize = 30;
const BINS_PER_LU: f64 = 10.0;
/// From the absolute gate up to +10 LUFS.
const BINS: usize = 800;

/// LUFS, and dBTP for the peak; minus infinity before there is enough
/// signal to tell.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LoudnessReading {
    pub momentary: f32,
    pub short_term: f32,
    pub integrated: f32,
    pub max_momentary: f32,
    pub max_short_term: f32,
    pub true_peak: f32,
}

impl LoudnessReading {
    pub const NONE: Self = Self {
        momentary: f32::NEG_INFINITY,
        short_term: f32::NEG_INFINITY,
        integrated: f32::NEG_INFINITY,
        max_momentary: f32::NEG_INFINITY,
        max_short_term: f32::NEG_INFINITY,
        true_peak: f32::NEG_INFINITY,
    };

    fn to_array(self) -> [f32; 6] {
        [
            self.momentary,
            self.short_term,
            self.integrated,
            self.max_momentary,
            self.max_short_term,
            self.true_peak,
        ]
    }

    fn from_array(values: [f32; 6]) -> Self {
        let [
            momentary,
            short_term,
            integrated,
            max_momentary,
            max_short_term,
            true_peak,
        ] = values;
        Self {
            momentary,
            short_term,
            integrated,
            max_momentary,
            max_short_term,
            true_peak,
        }
    }
}

/// Momentary and short-term loudness every `STEP_SECS`, in LUFS.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LoudnessPoint {
    pub momentary: f32,
    pub short_term: f32,
}

pub const STEP_SECS: f64 = 0.1;

/// Fed interleaved samples in order. In constant memory: the gating blocks
/// are kept as a histogram, so the relative gate falls on its 0.1 LU grid.
pub struct LoudnessMeter {
    weighted: Weighted,
    true_peak: TruePeak,
    /// The last segments, as a ring.
    recent: [f64; SHORT_TERM_SEGMENTS],
    seen: usize,
    /// Blocks over the absolute gate, and the sum of their mean squares.
    bins: Box<[(u32, f64); BINS]>,
    reading: LoudnessReading,
}

impl LoudnessMeter {
    fn copy_state(&mut self, other: &Self) {
        self.weighted.copy_state(&other.weighted);
        self.true_peak.copy_state(&other.true_peak);
        self.recent = other.recent;
        self.seen = other.seen;
        self.bins.copy_from_slice(other.bins.as_ref());
        self.reading = other.reading;
    }

    pub fn new(sample_rate: u32, channels: u16) -> Self {
        let channels = channels.max(1) as usize;
        let mut true_peak = TruePeak::new(channels);
        true_peak.reserve(MIX_BLOCK_FRAMES);
        Self {
            weighted: Weighted::new(sample_rate, channels),
            true_peak,
            recent: [0.0; SHORT_TERM_SEGMENTS],
            seen: 0,
            bins: Box::new([(0, 0.0); BINS]),
            reading: LoudnessReading::NONE,
        }
    }

    pub fn reading(&self) -> LoudnessReading {
        self.reading
    }

    /// The reading of a signal that ends here.
    pub fn finish(self) -> LoudnessReading {
        LoudnessReading {
            true_peak: 20.0 * self.true_peak.finish().log10(),
            ..self.reading
        }
    }

    /// No allocations for blocks up to `MIX_BLOCK_FRAMES`.
    pub fn push(&mut self, samples: &[f32]) {
        self.push_each(samples, |_| {});
    }

    /// Like `push`; `step` gets the loudness at the end of every
    /// `STEP_SECS`.
    pub fn push_each(&mut self, samples: &[f32], mut step: impl FnMut(LoudnessPoint)) {
        self.true_peak.push(samples);
        self.reading.true_peak = 20.0 * self.true_peak.peak.log10();
        let segment_frames = self.weighted.segment_frames as f64;
        let Self {
            weighted,
            recent,
            seen,
            bins,
            reading,
            ..
        } = self;
        weighted.push(samples, |energy| {
            recent[*seen % SHORT_TERM_SEGMENTS] = energy / segment_frames;
            *seen += 1;
            let mean = |segments: usize| {
                let sum: f64 = (1..=segments)
                    .map(|back| recent[(*seen - back) % SHORT_TERM_SEGMENTS])
                    .sum();
                sum / segments as f64
            };
            if *seen >= SEGMENTS_PER_BLOCK {
                let block = mean(SEGMENTS_PER_BLOCK);
                let momentary = loudness(block);
                reading.momentary = momentary as f32;
                reading.max_momentary = reading.max_momentary.max(reading.momentary);
                if momentary > ABSOLUTE_GATE_LUFS {
                    let bin = ((momentary - ABSOLUTE_GATE_LUFS) * BINS_PER_LU) as usize;
                    let (count, sum) = &mut bins[bin.min(BINS - 1)];
                    *count += 1;
                    *sum += block;
                    reading.integrated = integrated(bins) as f32;
                }
            }
            if *seen >= SHORT_TERM_SEGMENTS {
                reading.short_term = loudness(mean(SHORT_TERM_SEGMENTS)) as f32;
                reading.max_short_term = reading.max_short_term.max(reading.short_term);
            }
            step(LoudnessPoint {
                momentary: reading.momentary,
                short_term: reading.short_term,
            });
        });
    }

    /// The signal jumped: the windows start over, what is measured stays,
    /// short of the peak between the last few samples before the jump.
    fn jump(&mut self) {
        self.weighted.restart();
        self.true_peak.restart();
        self.seen = 0;
        self.reading.momentary = f32::NEG_INFINITY;
        self.reading.short_term = f32::NEG_INFINITY;
    }

    fn reset(&mut self) {
        self.jump();
        self.bins.fill((0, 0.0));
        self.true_peak.peak = 0.0;
        self.reading = LoudnessReading::NONE;
    }
}

fn integrated(bins: &[(u32, f64); BINS]) -> f64 {
    let mean = |from: usize| {
        let (count, sum) = bins[from..]
            .iter()
            .fold((0u64, 0.0), |(n, sum), bin| (n + bin.0 as u64, sum + bin.1));
        sum / count as f64
    };
    let gate = loudness(mean(0)) + RELATIVE_GATE_LU;
    let from = ((gate - ABSOLUTE_GATE_LUFS) * BINS_PER_LU).round() as usize;
    loudness(mean(from.min(BINS - 1)))
}

// One output buffer can span several mix blocks. Keep its accumulated
// measurements separate until the playback clock accepts the whole buffer.
struct TapState {
    accepted: LoudnessMeter,
    staged: LoudnessMeter,
    pending: Option<(u64, u64)>,
}

/// A meter fed by the realtime callback and read by the UI.
pub struct LoudnessTap {
    /// Locked by the callback only, so never contended.
    meter: Mutex<TapState>,
    channels: usize,
    id: u64,
    /// Odd while the callback writes `reading`, `position` and
    /// `resets_done`, which are read together.
    version: AtomicU64,
    reading: [AtomicU32; 6],
    position: AtomicU64,
    resets: AtomicU64,
    /// `resets` when `reading` was measured: behind it, the reading is old.
    resets_done: AtomicU64,
}

impl LoudnessTap {
    pub fn new(sample_rate: u32, channels: u16) -> Self {
        static NEXT_ID: AtomicU64 = AtomicU64::new(0);
        Self {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            version: AtomicU64::new(0),
            meter: Mutex::new(TapState {
                accepted: LoudnessMeter::new(sample_rate, channels),
                staged: LoudnessMeter::new(sample_rate, channels),
                pending: None,
            }),
            channels: channels.max(1) as usize,
            reading: LoudnessReading::NONE
                .to_array()
                .map(|value| AtomicU32::new(value.to_bits())),
            position: AtomicU64::new(0),
            resets: AtomicU64::new(0),
            resets_done: AtomicU64::new(0),
        }
    }

    /// `samples` start at timeline audio frame `time`.
    pub(crate) fn stage(&self, samples: &[f32], time: u64) {
        let Ok(mut guard) = self.meter.try_lock() else {
            return;
        };
        let TapState {
            accepted,
            staged,
            pending,
        } = &mut *guard;
        let resets = self.resets.load(Ordering::Relaxed);
        let (next, previous_resets) = pending.unwrap_or_else(|| {
            staged.copy_state(accepted);
            (
                self.position.load(Ordering::Relaxed),
                self.resets_done.load(Ordering::Relaxed),
            )
        });
        if resets != previous_resets {
            staged.reset();
        } else if next != time {
            staged.jump();
        }
        staged.push(samples);
        *pending = Some((time + (samples.len() / self.channels) as u64, resets));
    }

    pub(crate) fn finish_buffer(&self, played: bool) {
        let Ok(mut guard) = self.meter.try_lock() else {
            return;
        };
        let TapState {
            accepted,
            staged,
            pending,
        } = &mut *guard;
        let Some((next, resets)) = pending.take() else {
            return;
        };
        if !played {
            return;
        }
        std::mem::swap(accepted, staged);
        let version = self.version.load(Ordering::Relaxed);
        self.version.store(version + 1, Ordering::Relaxed);
        fence(Ordering::Release);
        self.resets_done.store(resets, Ordering::Relaxed);
        self.position.store(next, Ordering::Relaxed);
        for (slot, value) in self.reading.iter().zip(accepted.reading().to_array()) {
            slot.store(value.to_bits(), Ordering::Relaxed);
        }
        self.version.store(version + 2, Ordering::Release);
    }

    /// Tells a tap from the one that took its place.
    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn reading(&self) -> LoudnessReading {
        self.latest().0
    }

    /// The reading, and the timeline audio frame it is at.
    pub fn latest(&self) -> (LoudnessReading, u64) {
        loop {
            let version = self.version.load(Ordering::Acquire);
            let reading = self
                .reading
                .each_ref()
                .map(|slot| f32::from_bits(slot.load(Ordering::Relaxed)));
            let position = self.position.load(Ordering::Relaxed);
            let resets_done = self.resets_done.load(Ordering::Relaxed);
            fence(Ordering::Acquire);
            if version.is_multiple_of(2) && self.version.load(Ordering::Relaxed) == version {
                let reading = if resets_done != self.resets.load(Ordering::Relaxed) {
                    LoudnessReading::NONE
                } else {
                    LoudnessReading::from_array(reading)
                };
                return (reading, position);
            }
            std::hint::spin_loop();
        }
    }

    /// Starts the measure over, also while nothing plays.
    pub fn reset(&self) {
        self.resets.fetch_add(1, Ordering::Relaxed);
    }
}

impl std::fmt::Debug for LoudnessTap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("LoudnessTap").field(&self.reading()).finish()
    }
}

#[cfg(test)]
#[path = "tests/loudness_meter.rs"]
mod tests;
