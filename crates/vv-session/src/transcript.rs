//! Transcripts of media streams, word by word with their times. Cached per
//! file, stream and language: a request transcribes only what no earlier one
//! did.

use std::ops::{ControlFlow, Range};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use vv_core::{
    Clip, ClipId, ClipSource, FrameIdx, MediaId, Project, Timeline, TimelineId, TrackKind,
};
use vv_transcribe::SAMPLE_RATE;
pub use vv_transcribe::{LANGUAGES, Language, NOTICE, Word, language};

/// Audio transcribed beyond each side of a range, so the words at its
/// edges are heard whole; only the words inside are kept.
const MARGIN_SECS: f64 = 1.0;
/// Transcribed and saved at a time: a cancel or an error loses at most this.
const WINDOW_SECS: f64 = 120.0;

/// The engine writing the transcripts: the CTC model under tract, or
/// Parakeet on the GPU. Their caches never mix: file names and `model`
/// fields differ.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Engine {
    Ctc,
    Parakeet,
}

/// Parakeet transcribes, unless `VV_TRANSCRIBE_ENGINE=ctc` picks CTC;
/// without the feature the crate cannot run Parakeet, so always CTC.
fn use_parakeet() -> bool {
    #[cfg(feature = "parakeet-webgpu")]
    {
        !std::env::var("VV_TRANSCRIBE_ENGINE").is_ok_and(|engine| engine == "ctc")
    }
    #[cfg(not(feature = "parakeet-webgpu"))]
    {
        false
    }
}

fn engine() -> Engine {
    if use_parakeet() {
        Engine::Parakeet
    } else {
        Engine::Ctc
    }
}

/// The Parakeet model: its folder under `models_dir()`, and the name its
/// caches carry.
const PARAKEET_MODEL: &str = "parakeet-tdt-0.6b-v3";

/// The model a cache was written by: the engine's, so the words of one
/// engine are never read as the other's.
fn model_name(engine: Engine, language: &Language) -> String {
    match engine {
        Engine::Ctc => language.repo.into(),
        Engine::Parakeet => PARAKEET_MODEL.into(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Progress {
    Downloading { bytes: u64, total: u64 },
    Transcribing { secs: f64, total: f64 },
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Cache {
    pub model: String,
    /// `[start, end)` seconds already transcribed, sorted and disjoint.
    pub spans: Vec<(f64, f64)>,
    /// Sorted by start.
    pub words: Vec<Word>,
}

/// What is transcribed of a stream so far in `language`, without
/// transcribing anything.
pub fn cached(content_hash: u64, stream: usize, language: &Language) -> Cache {
    let engine = engine();
    load_cache(
        &cache_path(content_hash, stream, language, engine),
        &model_name(engine, language),
    )
}

fn models_dir() -> PathBuf {
    vv_media::cache_dir("models")
}

/// Whether the weights of `language` are downloaded: transcribing in it
/// needs no network.
pub fn installed(language: &Language) -> bool {
    vv_transcribe::download::weights_present(&models_dir(), language)
}

pub fn installed_languages() -> Vec<&'static Language> {
    LANGUAGES.iter().filter(|l| installed(l)).collect()
}

/// Downloads the weights of `language` unless they are there;
/// `on_progress(bytes, total)` can stop the download.
pub fn install(
    language: &Language,
    on_progress: impl FnMut(u64, u64) -> ControlFlow<()>,
) -> Result<(), String> {
    vv_transcribe::download::ensure_weights(&models_dir(), language, on_progress).map(drop)
}

/// Next to the weights rather than in the app's settings: an MCP server
/// without the app transcribes in it too.
fn default_language_path() -> PathBuf {
    models_dir().join("default-language")
}

/// The language picked as default if installed, else the first installed.
pub fn default_language() -> Option<&'static Language> {
    let picked = std::fs::read_to_string(default_language_path())
        .ok()
        .and_then(|code| language(code.trim()))
        .filter(|l| installed(l));
    picked.or_else(|| installed_languages().first().copied())
}

pub fn set_default_language(language: &Language) -> Result<(), String> {
    let path = default_language_path();
    std::fs::create_dir_all(models_dir())
        .and_then(|()| std::fs::write(&path, language.code))
        .map_err(|e| format!("{}: {e}", path.display()))
}

/// Deletes the weights of `language`; its transcripts stay cached.
pub fn uninstall(language: &Language) -> Result<(), String> {
    vv_transcribe::download::remove_weights(&models_dir(), language)
}

/// The cache file's name: the stream, the language, and a `_parakeet`
/// suffix when Parakeet wrote it, so the two engines keep apart.
fn cache_file_name(
    content_hash: u64,
    stream: usize,
    language: &Language,
    engine: Engine,
) -> String {
    let suffix = match engine {
        Engine::Ctc => "",
        Engine::Parakeet => "_parakeet",
    };
    format!(
        "{content_hash:016x}_{stream}_{}{suffix}.json",
        language.code
    )
}

fn cache_path(content_hash: u64, stream: usize, language: &Language, engine: Engine) -> PathBuf {
    vv_media::cache_dir("transcripts").join(cache_file_name(content_hash, stream, language, engine))
}

fn load_cache(path: &Path, model: &str) -> Cache {
    std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Cache>(&bytes).ok())
        .filter(|cache| cache.model == model)
        .unwrap_or_else(|| Cache {
            model: model.into(),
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

/// Less than this left to transcribe next to a transcribed span is rounding.
const MIN_MISSING_SECS: f64 = 0.05;

/// The gaps of `range` worth transcribing: a short one next to what is
/// transcribed is rounding, a range with nothing transcribed is not.
pub fn missing(spans: &[(f64, f64)], range: Range<f64>) -> Vec<(f64, f64)> {
    let mut gaps = gaps(spans, range.clone());
    if gaps != [(range.start, range.end)] {
        gaps.retain(|(start, end)| end - start > MIN_MISSING_SECS);
    }
    gaps
}

/// The parts of `range` outside every span.
pub fn gaps(spans: &[(f64, f64)], range: Range<f64>) -> Vec<(f64, f64)> {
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

/// Mono samples at the model's rate from `range.start`, up to `range.end`,
/// where playback puts them: silence where the timestamps jump.
fn decode(path: &Path, stream: usize, range: Range<f64>) -> Result<Vec<f32>, String> {
    let first = (range.start * SAMPLE_RATE as f64) as u64;
    let last = (range.end * SAMPLE_RATE as f64).ceil() as u64;
    let mut samples = vec![0.0; last.saturating_sub(first) as usize];
    let formats = vv_media::decode_audio_streams_from(
        path,
        &[stream],
        SAMPLE_RATE,
        first,
        |_, channels, at, chunk| {
            let channels = channels.max(1) as usize;
            for (i, frame) in chunk.chunks_exact(channels).enumerate() {
                let position = at + i as u64;
                if (first..last).contains(&position) {
                    samples[(position - first) as usize] =
                        frame.iter().sum::<f32>() / channels as f32;
                }
            }
            if at + (chunk.len() / channels) as u64 >= last {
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

/// Adds the words of `span` to the cache on disk, under a lock: an MCP
/// server may be transcribing other parts of the same stream meanwhile.
fn commit(path: &Path, model: &str, span: (f64, f64), words: Vec<Word>) -> Result<Cache, String> {
    let dir = path.parent().ok_or("no cache directory")?;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let lock = std::fs::File::create(path.with_extension("lock")).map_err(|e| e.to_string())?;
    lock.lock().map_err(|e| e.to_string())?;
    let mut cache = load_cache(path, model);
    cache
        .words
        .retain(|w| !(span.0..span.1).contains(&midpoint(w)));
    cache.words.extend(words);
    cache.words.sort_by(|a, b| a.start.total_cmp(&b.start));
    add_span(&mut cache.spans, span);
    save_cache(path, &cache)?;
    Ok(cache)
}

/// The engine's model, ready to transcribe.
enum EngineModel {
    Ctc(Arc<vv_transcribe::Model>),
    #[cfg(feature = "parakeet-webgpu")]
    Parakeet(Arc<vv_transcribe::parakeet::Model>),
}

impl EngineModel {
    /// The words of `samples`, `on_progress` in seconds done.
    fn transcribe(
        &self,
        samples: &[f32],
        on_progress: impl FnMut(f64) -> ControlFlow<()>,
    ) -> Result<Vec<Word>, String> {
        match self {
            Self::Ctc(model) => vv_transcribe::transcribe(model, samples, on_progress),
            #[cfg(feature = "parakeet-webgpu")]
            Self::Parakeet(model) => vv_transcribe::parakeet::transcribe(
                model,
                samples,
                &vv_transcribe::parakeet::Options::default(),
                on_progress,
            ),
        }
    }
}

/// The model `engine` transcribes with: the CTC weights are downloaded if
/// missing, the Parakeet model is only read, never downloaded.
fn engine_model(
    engine: Engine,
    language: &'static Language,
    mut on_progress: impl FnMut(Progress) -> ControlFlow<()>,
) -> Result<EngineModel, String> {
    match engine {
        Engine::Ctc => {
            let weights = vv_transcribe::download::ensure_weights(
                &models_dir(),
                language,
                |bytes, total| on_progress(Progress::Downloading { bytes, total }),
            )?;
            Ok(EngineModel::Ctc(vv_transcribe::Model::shared(
                &weights, language,
            )?))
        }
        #[cfg(feature = "parakeet-webgpu")]
        Engine::Parakeet => Ok(EngineModel::Parakeet(parakeet_shared()?)),
        #[cfg(not(feature = "parakeet-webgpu"))]
        Engine::Parakeet => Err("the Parakeet engine needs the parakeet-webgpu feature".into()),
    }
}

/// The Parakeet model: loaded on first use and kept for the rest of the
/// process, since loading takes ~4 s. A failed load is not kept: the next
/// call retries.
#[cfg(feature = "parakeet-webgpu")]
fn parakeet_shared() -> Result<Arc<vv_transcribe::parakeet::Model>, String> {
    use std::sync::Mutex;
    static SHARED: Mutex<Option<Arc<vv_transcribe::parakeet::Model>>> = Mutex::new(None);
    // The lock is held across the load, so concurrent callers wait rather
    // than load a second model.
    let mut shared = SHARED.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(model) = shared.as_ref() {
        return Ok(model.clone());
    }
    let dir = models_dir().join(PARAKEET_MODEL);
    let encoder = dir.join("encoder-model.onnx");
    if !encoder.is_file() {
        return Err(format!(
            "the Parakeet model is not installed: {} is missing",
            encoder.display()
        ));
    }
    let model = Arc::new(vv_transcribe::parakeet::Model::load(
        &dir,
        vv_transcribe::parakeet::Device::Gpu,
    )?);
    *shared = Some(model.clone());
    Ok(model)
}

/// The words of `range` (seconds of the stream) in `language`, those whose
/// middle falls in it. The CTC model is downloaded if needed; Parakeet
/// must be installed already.
pub fn media_transcript(
    path: &Path,
    content_hash: u64,
    stream: usize,
    language: &'static Language,
    range: Range<f64>,
    mut on_progress: impl FnMut(Progress) -> ControlFlow<()>,
) -> Result<Vec<Word>, String> {
    let engine = engine();
    let cache_file = cache_path(content_hash, stream, language, engine);
    let cache_model = model_name(engine, language);
    let mut cache = load_cache(&cache_file, &cache_model);
    let todo = missing(&cache.spans, range.clone());
    if !todo.is_empty() {
        let model = engine_model(engine, language, &mut on_progress)?;
        let windows = todo.iter().flat_map(|&(start, end)| {
            let count = ((end - start) / WINDOW_SECS).ceil().max(1.0) as usize;
            (0..count).map(move |i| {
                let from = start + i as f64 * WINDOW_SECS;
                (from, (from + WINDOW_SECS).min(end))
            })
        });
        let total: f64 = todo.iter().map(|(start, end)| end - start).sum();
        let mut done = 0.0;
        for (start, end) in windows {
            let from = (start - MARGIN_SECS).max(0.0);
            let samples = decode(path, stream, from..end + MARGIN_SECS)?;
            let words = model.transcribe(&samples, |secs| {
                let secs = (secs - (start - from)).clamp(0.0, end - start);
                on_progress(Progress::Transcribing {
                    secs: done + secs,
                    total,
                })
            })?;
            done += end - start;
            let words = words
                .into_iter()
                .map(|w| Word {
                    start: w.start + from,
                    end: w.end + from,
                    ..w
                })
                .filter(|w| (start..end).contains(&midpoint(w)))
                .collect();
            cache = commit(&cache_file, &cache_model, (start, end), words)?;
        }
    }
    Ok(cache
        .words
        .into_iter()
        .filter(|w| range.contains(&midpoint(w)))
        .collect())
}

/// A word where the timeline plays it, in fractional timeline frames.
#[derive(Debug, Clone, PartialEq)]
pub struct TimelineWord {
    pub start: f64,
    pub end: f64,
    pub text: String,
    pub confidence: f32,
    pub clip: ClipId,
}

/// The words `clip` plays, those whose middle is inside it, in order.
pub fn clip_words(clip: &Clip, timeline_fps: f64, words: &[Word]) -> Vec<TimelineWord> {
    if clip.freeze.is_some() || clip.disabled {
        return Vec::new();
    }
    let frames_per_media_sec = timeline_fps / clip.speed().as_f64();
    let origin = (clip.timeline_start - clip.source_offset) as f64;
    let (first, last) = (clip.timeline_start as f64, clip.timeline_end() as f64);
    words
        .iter()
        .map(|w| TimelineWord {
            start: origin + w.start * frames_per_media_sec,
            end: origin + w.end * frames_per_media_sec,
            text: w.text.clone(),
            confidence: w.confidence,
            clip: clip.id,
        })
        .filter(|w| (first..last).contains(&((w.start + w.end) / 2.0)))
        // A word cut by the clip's edge ends there: a cut next to it must not
        // reach into the neighbouring clip.
        .map(|w| TimelineWord {
            start: w.start.max(first),
            end: w.end.min(last),
            ..w
        })
        .collect()
}

/// `(content_hash, audio stream)`.
pub type StreamKey = (u64, usize);

/// What a stream must have transcribed: the media seconds clips play of it.
#[derive(Debug, Clone, PartialEq)]
pub struct Need {
    pub key: StreamKey,
    pub path: PathBuf,
    pub ranges: Vec<Range<f64>>,
}

pub fn media_clips(tl: &Timeline, track: usize) -> impl Iterator<Item = (&Clip, MediaId)> {
    tl.tracks[track]
        .clips
        .iter()
        .filter_map(|c| match c.source {
            ClipSource::Media(media) => Some((c, media)),
            _ => None,
        })
}

/// The first audio track with media on it, else the first audio track.
pub fn spoken_track(tl: &Timeline) -> Option<usize> {
    let audio: Vec<usize> = (0..tl.tracks.len())
        .filter(|&i| tl.tracks[i].kind == TrackKind::Audio)
        .collect();
    audio
        .iter()
        .copied()
        .find(|&t| media_clips(tl, t).next().is_some())
        .or(audio.first().copied())
}

/// What the clips of `track` crossing `window` play within it, widened by
/// `margin` frames inside each clip.
pub fn track_needs(
    project: &Project,
    timeline: TimelineId,
    track: usize,
    window: Range<FrameIdx>,
    margin: FrameIdx,
) -> Vec<Need> {
    let tl = &project.timelines[timeline];
    let fps = tl.fps.as_f64();
    let mut needs: Vec<Need> = Vec::new();
    for (clip, media) in media_clips(tl, track) {
        let Some(item) = project.media_pool.get(media) else {
            continue;
        };
        let (start, end) = (clip.timeline_start, clip.timeline_end());
        let crosses = start < window.end && window.start < end;
        if item.compound.is_some() || clip.freeze.is_some() || clip.disabled || !crosses {
            continue;
        }
        let from = start.max(window.start - margin);
        let to = end.min(window.end + margin);
        let key = (item.content_hash, clip.audio_stream_index);
        let range = clip.media_secs_at(from, fps)..clip.media_secs_at(to, fps);
        match needs.iter_mut().find(|n| n.key == key) {
            Some(need) => need.ranges.push(range),
            None => needs.push(Need {
                key,
                path: item.path.clone(),
                ranges: vec![range],
            }),
        }
    }
    needs
}

/// The words `track` plays, in timeline order, from the transcripts
/// `words_of` has.
pub fn track_words<'a>(
    project: &Project,
    timeline: TimelineId,
    track: usize,
    words_of: impl Fn(StreamKey) -> Option<&'a [Word]>,
) -> Vec<TimelineWord> {
    let tl = &project.timelines[timeline];
    let fps = tl.fps.as_f64();
    let mut clips: Vec<_> = media_clips(tl, track).collect();
    clips.sort_by_key(|(c, _)| c.timeline_start);
    clips
        .into_iter()
        .flat_map(|(clip, media)| {
            project
                .media_pool
                .get(media)
                .and_then(|item| words_of((item.content_hash, clip.audio_stream_index)))
                .map(|words| clip_words(clip, fps, words))
                .unwrap_or_default()
        })
        .collect()
}

/// Kept around a cut with no word on that side.
const EDGE_SECS: f64 = 0.15;
/// A silence at least this long between two words is a token of its own.
pub const PAUSE_SECS: f64 = 0.6;
/// What cutting a pause leaves of it, so the words around it do not collide.
const KEPT_PAUSE_SECS: f64 = 0.3;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Token {
    Word(usize),
    /// The silence between `words[i]` and `words[i + 1]`.
    Pause(usize),
}

pub fn tokens(words: &[TimelineWord], timeline_fps: f64) -> Vec<Token> {
    let pause = PAUSE_SECS * timeline_fps;
    let mut tokens = Vec::with_capacity(words.len());
    for (i, word) in words.iter().enumerate() {
        tokens.push(Token::Word(i));
        if words
            .get(i + 1)
            .is_some_and(|next| next.start - word.end >= pause)
        {
            tokens.push(Token::Pause(i));
        }
    }
    tokens
}

/// The timeline range that deletes `tokens[first..=last]`. A word side ends
/// in the middle of the gap next to it, so what is left keeps a natural
/// pause (a word's end tends to be marked early, its start late); a pause
/// side keeps half of [`KEPT_PAUSE_SECS`].
pub fn tokens_cut(
    words: &[TimelineWord],
    tokens: &[Token],
    first: usize,
    last: usize,
    timeline_fps: f64,
) -> (FrameIdx, FrameIdx) {
    let edge = EDGE_SECS * timeline_fps;
    let kept = KEPT_PAUSE_SECS * timeline_fps / 2.0;
    let start = match tokens[first] {
        Token::Word(i) => match i.checked_sub(1).map(|b| &words[b]) {
            Some(before) => (before.end + words[i].start) / 2.0,
            None => words[i].start - edge,
        },
        Token::Pause(i) => words[i].end + kept,
    };
    let end = match tokens[last] {
        Token::Word(i) => match words.get(i + 1) {
            Some(after) => (words[i].end + after.start) / 2.0,
            None => words[i].end + edge,
        },
        Token::Pause(i) => words[i + 1].start - kept,
    };
    let start = start.round().max(0.0) as FrameIdx;
    (start, (end.round() as FrameIdx).max(start + 1))
}

#[cfg(test)]
#[path = "tests/transcript.rs"]
mod tests;
