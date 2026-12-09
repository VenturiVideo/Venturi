//! `cargo run --release -p vv-transcribe --example transcribe_wav -- speech.wav [weights dir]`
//! with a 16-bit mono 16 kHz WAV: prints one word per line. `VV_LANGUAGE`
//! picks the model, default `it`; `VV_LM`, a language model to decode with.

use std::ops::ControlFlow;
use std::path::PathBuf;
use std::time::Instant;

fn main() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let wav = args
        .next()
        .ok_or("usage: transcribe_wav speech.wav [weights dir]")?;
    let dir = match args.next() {
        Some(dir) => PathBuf::from(dir),
        None => PathBuf::from(
            std::env::var("HOME").map_err(|_| "HOME is not set: pass the weights dir")?,
        )
        .join(".cache/venturi/models"),
    };
    let bytes = std::fs::read(&wav).map_err(|e| e.to_string())?;
    let samples: Vec<f32> = wav_data(&bytes)?
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| i16::from_le_bytes(*b) as f32 / 32768.0)
        .collect();
    let started = Instant::now();
    let language =
        vv_transcribe::language(&std::env::var("VV_LANGUAGE").unwrap_or_else(|_| "it".into()))
            .ok_or("unknown VV_LANGUAGE")?;
    let weights = vv_transcribe::download::ensure(&dir, &language.weights(), |done, total| {
        eprint!("\rdownloading {}/{} MB", done >> 20, total >> 20);
        ControlFlow::Continue(())
    })?;
    let model = vv_transcribe::Model::load(&weights, language)?;
    eprintln!("model loaded in {:.1}s", started.elapsed().as_secs_f64());
    let lm = std::env::var("VV_LM")
        .ok()
        .map(|path| vv_transcribe::lm::LanguageModel::open(path.as_ref()))
        .transpose()?;
    let started = Instant::now();
    let words =
        vv_transcribe::transcribe(&model, lm.as_ref(), &samples, |_| ControlFlow::Continue(()))?;
    let secs = samples.len() as f64 / vv_transcribe::SAMPLE_RATE as f64;
    eprintln!(
        "{secs:.0}s of audio in {:.1}s",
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
