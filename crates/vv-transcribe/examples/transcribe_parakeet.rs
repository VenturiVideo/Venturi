//! `cargo run --release -p vv-transcribe --features parakeet-webgpu --example transcribe_parakeet -- speech.wav [model dir]`
//! with a 16-bit mono 16 kHz WAV: prints one word per line. `VV_DEVICE`
//! picks `cpu` or `gpu`, default `gpu`; `VV_PAUSE_MS` is the minimum pause
//! between pieces in ms, default 300, `0` the round 1 pieces.

#[cfg(any(feature = "parakeet-webgpu", feature = "parakeet-cuda"))]
use std::ops::ControlFlow;
#[cfg(any(feature = "parakeet-webgpu", feature = "parakeet-cuda"))]
use std::path::PathBuf;
#[cfg(any(feature = "parakeet-webgpu", feature = "parakeet-cuda"))]
use std::time::Instant;

#[cfg(not(any(feature = "parakeet-webgpu", feature = "parakeet-cuda")))]
fn main() -> Result<(), String> {
    Err("vv-transcribe was built without a Parakeet backend: use --features parakeet-webgpu or --features parakeet-cuda".into())
}

#[cfg(any(feature = "parakeet-webgpu", feature = "parakeet-cuda"))]
fn main() -> Result<(), String> {
    #[cfg(feature = "parakeet-webgpu")]
    eprintln!("backend: WebGPU");
    #[cfg(feature = "parakeet-cuda")]
    eprintln!("backend: CUDA");
    let mut args = std::env::args().skip(1);
    let wav = args
        .next()
        .ok_or("usage: transcribe_parakeet speech.wav [model dir]")?;
    let dir = match args.next() {
        Some(dir) => PathBuf::from(dir),
        None => {
            PathBuf::from(std::env::var("HOME").map_err(|_| "HOME is not set: pass the model dir")?)
                .join(".cache/venturi/models/parakeet-tdt-0.6b-v3")
        }
    };
    let bytes = std::fs::read(&wav).map_err(|e| e.to_string())?;
    let samples: Vec<f32> = wav_data(&bytes)?
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| i16::from_le_bytes(*b) as f32 / 32768.0)
        .collect();
    let started = Instant::now();
    let device = match std::env::var("VV_DEVICE")
        .unwrap_or_else(|_| "gpu".into())
        .as_str()
    {
        "cpu" => vv_transcribe::parakeet::Device::Cpu,
        "gpu" => vv_transcribe::parakeet::Device::Gpu,
        other => return Err(format!("unknown VV_DEVICE {other:?}")),
    };
    let model = vv_transcribe::parakeet::Model::load(&dir, device)?;
    eprintln!("model loaded in {:.1}s", started.elapsed().as_secs_f64());
    let pause_ms: f64 = std::env::var("VV_PAUSE_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(300.0);
    let options = vv_transcribe::parakeet::Options {
        min_pause: pause_ms / 1000.0,
    };
    let pieces = vv_transcribe::parakeet::piece_count(&samples, &options);
    let started = Instant::now();
    let words = vv_transcribe::parakeet::transcribe(&model, &samples, &options, |_| {
        ControlFlow::Continue(())
    })?;
    let secs = samples.len() as f64 / vv_transcribe::SAMPLE_RATE as f64;
    eprintln!(
        "{pieces} pieces, {secs:.0}s of audio in {:.1}s",
        started.elapsed().as_secs_f64()
    );
    for w in words {
        println!(
            "{:8.2} {:8.2} {:.2} {}",
            w.start, w.end, w.confidence, w.text
        );
    }
    Ok(())
}

/// The payload of the `data` chunk, walking the RIFF chunks.
#[cfg(any(feature = "parakeet-webgpu", feature = "parakeet-cuda"))]
fn wav_data(bytes: &[u8]) -> Result<&[u8], String> {
    if bytes.len() < 12 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err("not a WAV file".into());
    }
    let mut at = 12;
    while at + 8 <= bytes.len() {
        let len = u32::from_le_bytes(bytes[at + 4..at + 8].try_into().unwrap()) as usize;
        let body = at + 8..(at + 8 + len).min(bytes.len());
        if &bytes[at..at + 4] == b"data" {
            return Ok(&bytes[body]);
        }
        at = body.end + (len & 1);
    }
    Err("the WAV file has no data chunk".into())
}
