//! Speech to text with word times, verbatim: a CTC model (wav2vec2 XLSR-53
//! fine-tuned on one language) writes what it hears, false starts and
//! cut-off words included, and places each word within a frame (20 ms). Run
//! by tract on the CPU, like the VAD, or by ONNX Runtime on the GPU.

pub mod align;
mod chunks;
mod ctc;
pub mod download;
pub mod languages;
mod model;

#[cfg(all(feature = "parakeet-webgpu", feature = "parakeet-cuda"))]
compile_error!(
    "`parakeet-webgpu` and `parakeet-cuda` are mutually exclusive: \
     the ONNX Runtime build carries one GPU backend"
);

#[cfg(any(feature = "parakeet-webgpu", feature = "parakeet-cuda"))]
pub mod parakeet;

#[cfg(any(feature = "parakeet-webgpu", feature = "parakeet-cuda"))]
pub mod parakeet_download;

#[cfg(any(feature = "parakeet-webgpu", feature = "parakeet-cuda"))]
mod runtime;

#[cfg(any(feature = "parakeet-webgpu", feature = "parakeet-cuda"))]
pub mod vram;

use std::ops::ControlFlow;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, mpsc};

use serde::{Deserialize, Serialize};

pub use languages::{LANGUAGES, Language, language};
pub use model::{Model, inference_failed};

pub const SAMPLE_RATE: u32 = 16_000;

/// Where a model runs. `Gpu` is WebGPU or CUDA, whichever feature the
/// crate was built with; without one, loading on it fails.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Device {
    Cpu,
    Gpu,
}
/// The model's graph and vocabs are built in: their notice and Apache-2.0
/// license go to everyone who gets the app. With a Parakeet feature, the
/// downloaded model's notice and ONNX Runtime's go too.
#[cfg(any(feature = "parakeet-webgpu", feature = "parakeet-cuda"))]
pub const NOTICE: &str = concat!(
    include_str!("../model/NOTICE"),
    "\n",
    include_str!("../model/LICENSE-APACHE"),
    "\n",
    include_str!("../model/NOTICE-parakeet"),
    "\n",
    include_str!("../model/LICENSE-onnxruntime"),
);

#[cfg(not(any(feature = "parakeet-webgpu", feature = "parakeet-cuda")))]
pub const NOTICE: &str = concat!(
    include_str!("../model/NOTICE"),
    "\n",
    include_str!("../model/LICENSE-APACHE")
);
/// Pieces run at once: past a few, they slow each other down (memory
/// bandwidth), and each holds its activations.
const MAX_THREADS: usize = 6;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Word {
    /// Seconds from the first sample given.
    pub start: f64,
    pub end: f64,
    pub text: String,
    /// Mean probability of its characters, in [0, 1]: low on mumbled or
    /// cut-off words.
    pub confidence: f32,
}

fn normalized(samples: &[f32]) -> Vec<f32> {
    let n = samples.len().max(1) as f32;
    let mean = samples.iter().sum::<f32>() / n;
    let variance = samples.iter().map(|s| (s - mean).powi(2)).sum::<f32>() / n;
    let scale = 1.0 / (variance + 1e-7).sqrt();
    samples.iter().map(|s| (s - mean) * scale).collect()
}

/// Words of mono 16 kHz `samples`. `on_progress` gets the seconds done so
/// far, in no particular order of the pieces, and can stop the work.
pub fn transcribe(
    model: &Model,
    samples: &[f32],
    on_progress: impl FnMut(f64) -> ControlFlow<()>,
) -> Result<Vec<Word>, String> {
    let pieces = each_piece(model, samples, on_progress, |offset, logits| {
        let secs_per_frame = model::SAMPLES_PER_FRAME as f64 / SAMPLE_RATE as f64;
        ctc::decode(&logits, &model.vocab)
            .into_iter()
            .map(|w| Word {
                start: offset + w.start as f64 * secs_per_frame,
                end: offset + w.end as f64 * secs_per_frame,
                text: w.text,
                confidence: w.confidence,
            })
            .collect::<Vec<_>>()
    })?;
    Ok(pieces.into_iter().flatten().collect())
}

/// What `read` makes of the logits of each piece of `samples` and the
/// seconds it starts at, in order; `on_progress` as in `transcribe`.
fn each_piece<T: Send>(
    model: &Model,
    samples: &[f32],
    mut on_progress: impl FnMut(f64) -> ControlFlow<()>,
    read: impl Fn(f64, Vec<Vec<f32>>) -> T + Sync,
) -> Result<Vec<T>, String> {
    let pieces = chunks::split(samples);
    let results: Vec<Mutex<Option<T>>> = pieces.iter().map(|_| Mutex::new(None)).collect();
    let next = AtomicUsize::new(0);
    let stop = AtomicBool::new(false);
    // A GPU runs one piece at a time anyway.
    let threads = if model.device() == Device::Gpu {
        1
    } else {
        std::thread::available_parallelism()
            .map_or(1, |n| n.get())
            .min(MAX_THREADS)
            .min(pieces.len().max(1))
    };
    let (done_tx, done_rx) = mpsc::channel::<Result<usize, String>>();
    std::thread::scope(|scope| {
        for _ in 0..threads {
            let done_tx = done_tx.clone();
            let (pieces, results, next, stop, read) = (&pieces, &results, &next, &stop, &read);
            scope.spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(&(from, to)) = pieces.get(i) else {
                        break;
                    };
                    let report = model.logits(normalized(&samples[from..to])).map(|logits| {
                        let offset = from as f64 / SAMPLE_RATE as f64;
                        *results[i].lock().unwrap() = Some(read(offset, logits));
                        to - from
                    });
                    if done_tx.send(report).is_err() {
                        break;
                    }
                }
            });
        }
        drop(done_tx);
        let mut done = 0usize;
        let mut outcome = Ok(());
        for report in done_rx {
            match report {
                Ok(samples_done) => {
                    done += samples_done;
                    if on_progress(done as f64 / SAMPLE_RATE as f64).is_break() {
                        outcome = Err("cancelled".to_string());
                    }
                }
                Err(e) => outcome = Err(e),
            }
            if outcome.is_err() {
                stop.store(true, Ordering::Relaxed);
                break;
            }
        }
        outcome
    })?;
    Ok(results
        .into_iter()
        .filter_map(|r| r.into_inner().unwrap())
        .collect())
}
