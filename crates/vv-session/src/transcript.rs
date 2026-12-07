//! Transcripts of media streams, word by word with their times. Cached per
//! file and stream: a request transcribes only what no earlier one did.

use std::ops::{ControlFlow, Range};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use vv_transcribe::{MODEL_ID, SAMPLE_RATE, Word};

/// Audio transcribed beyond each side of a range, so the words at its
/// edges are heard whole; only the words inside are kept.
const MARGIN_SECS: f64 = 1.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Progress {
    Downloading { bytes: u64, total: u64 },
    Transcribing { secs: f64, total: f64 },
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Cache {
    model: String,
    /// `[start, end)` seconds already transcribed, sorted and disjoint.
    spans: Vec<(f64, f64)>,
    words: Vec<Word>,
}

fn cache_path(content_hash: u64, stream: usize) -> PathBuf {
    vv_media::cache_dir("transcripts").join(format!("{content_hash:016x}_{stream}.json"))
}

fn load_cache(path: &Path) -> Cache {
    std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Cache>(&bytes).ok())
        .filter(|cache| cache.model == MODEL_ID)
        .unwrap_or_else(|| Cache {
            model: MODEL_ID.into(),
            ..Cache::default()
        })
}

fn save_cache(path: &Path, cache: &Cache) -> Result<(), String> {
    let dir = path.parent().ok_or("no cache directory")?;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let partial = path.with_extension("part");
    let json = serde_json::to_vec(cache).map_err(|e| e.to_string())?;
    std::fs::write(&partial, json)
        .and_then(|()| std::fs::rename(&partial, path))
        .map_err(|e| e.to_string())
}

/// The parts of `range` outside every span.
fn gaps(spans: &[(f64, f64)], range: Range<f64>) -> Vec<(f64, f64)> {
    let mut gaps = Vec::new();
    let mut from = range.start;
    for &(start, end) in spans {
        if end <= from {
            continue;
        }
        if start >= range.end {
            break;
        }
        if start > from {
            gaps.push((from, start));
        }
        from = from.max(end);
    }
    if from < range.end {
        gaps.push((from, range.end));
    }
    gaps
}

fn add_span(spans: &mut Vec<(f64, f64)>, span: (f64, f64)) {
    spans.push(span);
    spans.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut merged: Vec<(f64, f64)> = Vec::with_capacity(spans.len());
    for &(start, end) in spans.iter() {
        match merged.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(end),
            _ => merged.push((start, end)),
        }
    }
    *spans = merged;
}

fn midpoint(word: &Word) -> f64 {
    (word.start + word.end) / 2.0
}

/// Mono samples at the model's rate from `range.start`, up to `range.end`.
fn decode(path: &Path, stream: usize, range: Range<f64>) -> Result<Vec<f32>, String> {
    let first = (range.start * SAMPLE_RATE as f64) as usize;
    let last = (range.end * SAMPLE_RATE as f64).ceil() as usize;
    let mut samples = Vec::with_capacity(last - first);
    let mut seen = 0usize;
    let formats = vv_media::decode_audio_streams_streaming(
        path,
        &[stream],
        Some(SAMPLE_RATE),
        |_, channels, chunk| {
            let channels = channels.max(1) as usize;
            for frame in chunk.chunks_exact(channels) {
                if (first..last).contains(&seen) {
                    samples.push(frame.iter().sum::<f32>() / channels as f32);
                }
                seen += 1;
            }
            if seen >= last {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        },
    )
    .map_err(|e| e.to_string())?;
    if formats.first().copied().flatten().is_none() {
        return Err(format!("the media has no audio stream {stream}"));
    }
    Ok(samples)
}

/// The words of `range` (seconds of the stream), those whose middle falls in
/// it. Downloads the model on first use.
pub fn media_transcript(
    path: &Path,
    content_hash: u64,
    stream: usize,
    range: Range<f64>,
    mut on_progress: impl FnMut(Progress) -> ControlFlow<()>,
) -> Result<Vec<Word>, String> {
    let cache_file = cache_path(content_hash, stream);
    let mut cache = load_cache(&cache_file);
    let todo = gaps(&cache.spans, range.clone());
    if !todo.is_empty() {
        let weights = vv_transcribe::download::ensure_weights(
            &vv_media::cache_dir("models"),
            |bytes, total| on_progress(Progress::Downloading { bytes, total }),
        )?;
        let model = vv_transcribe::Model::shared(&weights)?;
        let total: f64 = todo.iter().map(|(start, end)| end - start).sum();
        let mut done = 0.0;
        for &(start, end) in &todo {
            let from = (start - MARGIN_SECS).max(0.0);
            let samples = decode(path, stream, from..end + MARGIN_SECS)?;
            let words = vv_transcribe::transcribe(&model, &samples, |secs| {
                let secs = (secs - (start - from)).clamp(0.0, end - start);
                on_progress(Progress::Transcribing {
                    secs: done + secs,
                    total,
                })
            })?;
            done += end - start;
            cache.words.extend(
                words
                    .into_iter()
                    .map(|w| Word {
                        start: w.start + from,
                        end: w.end + from,
                        ..w
                    })
                    .filter(|w| (start..end).contains(&midpoint(w))),
            );
            add_span(&mut cache.spans, (start, end));
        }
        cache.words.sort_by(|a, b| a.start.total_cmp(&b.start));
        save_cache(&cache_file, &cache)?;
    }
    Ok(cache
        .words
        .into_iter()
        .filter(|w| range.contains(&midpoint(w)))
        .collect())
}

#[cfg(test)]
#[path = "tests/transcript.rs"]
mod tests;
