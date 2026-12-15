//! `align_words speech.wav transcript.json [weights dir]`: places the words of
//! a cached transcript on the audio and prints them as JSON, one
//! `[start, end, score, wild]` per word. The WAV is 16-bit mono 16 kHz;
//! `VV_LANGUAGE` picks the model, default `it`; `VV_DEVICE` `cpu` or `gpu`
//! (with a Parakeet feature), default `cpu`.

use std::path::PathBuf;
use std::time::Instant;

#[derive(serde::Deserialize)]
struct Transcript {
    words: Vec<vv_transcribe::Word>,
}

fn main() -> Result<(), String> {
    const USAGE: &str = "usage: align_words speech.wav transcript.json [weights dir]";
    let mut args = std::env::args().skip(1);
    let wav = args.next().ok_or(USAGE)?;
    let transcript = args.next().ok_or(USAGE)?;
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
    let json = std::fs::read_to_string(&transcript).map_err(|e| e.to_string())?;
    let transcript: Transcript = serde_json::from_str(&json).map_err(|e| e.to_string())?;
    let language =
        vv_transcribe::language(&std::env::var("VV_LANGUAGE").unwrap_or_else(|_| "it".into()))
            .ok_or("unknown VV_LANGUAGE")?;
    let started = Instant::now();
    let model =
        vv_transcribe::Model::load(&dir.join(language.weights_file_name()), language, device()?)?;
    eprintln!("model loaded in {:.1}s", started.elapsed().as_secs_f64());
    let started = Instant::now();
    let placed =
        vv_transcribe::align::align(&model, &samples, &transcript.words, language.code, |_| {
            std::ops::ControlFlow::Continue(())
        })?;
    eprintln!(
        "{} words, {:.0}s of audio in {:.1}s",
        placed.len(),
        samples.len() as f64 / vv_transcribe::SAMPLE_RATE as f64,
        started.elapsed().as_secs_f64()
    );
    let rows: Vec<_> = placed
        .iter()
        .map(|p| (p.start, p.end, p.score, p.wild))
        .collect();
    println!(
        "{}",
        serde_json::to_string(&rows).map_err(|e| e.to_string())?
    );
    Ok(())
}

/// `VV_DEVICE`: `cpu` (default) or `gpu`.
fn device() -> Result<vv_transcribe::Device, String> {
    match std::env::var("VV_DEVICE").as_deref().unwrap_or("cpu") {
        "cpu" => Ok(vv_transcribe::Device::Cpu),
        "gpu" => Ok(vv_transcribe::Device::Gpu),
        other => Err(format!("unknown VV_DEVICE {other:?}")),
    }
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
