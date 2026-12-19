//! Transcripts of media streams, word by word with their times. Cached per
//! file, stream and language — for Parakeet, which detects the language
//! itself, the one its words are placed on the audio with: a request
//! transcribes only what no earlier one did.

use std::collections::HashMap;
use std::ops::{ControlFlow, Range};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use vv_core::{
    Clip, ClipId, ClipSource, FrameIdx, MediaId, Project, Timeline, TimelineId, TrackKind,
};
use vv_transcribe::SAMPLE_RATE;
pub use vv_transcribe::{LANGUAGES, Language, NOTICE, Word, language};

use crate::silence::{SilenceParams, SpeechAnalysis, quiet_level, speech_runs, uncovered_speech};

/// Audio transcribed beyond each side of a range, so the words at its
/// edges are heard whole; only the words inside are kept.
const MARGIN_SECS: f64 = 1.0;
/// Transcribed and saved at a time: a cancel or an error loses at most this.
const WINDOW_SECS: f64 = 120.0;
/// Longer than any word, hesitations included: how far a transcription
/// reaches past a range's edges to hear the words at them whole.
pub const EDGE_WORD_SECS: f64 = 3.0;

/// The engine writing the transcripts: a per-language CTC model, or
/// Parakeet. Their caches never mix: file names and `model`
/// fields differ.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Engine {
    /// The per-language models.
    #[default]
    Ctc,
    /// Parakeet, which detects the language itself.
    Parakeet,
}

impl Engine {
    /// The name it is saved and overridden under.
    fn name(self) -> &'static str {
        match self {
            Self::Ctc => "ctc",
            Self::Parakeet => "parakeet",
        }
    }

    /// Whether this build can run it: only Parakeet needs a feature.
    fn available(self) -> bool {
        self == Self::Ctc || parakeet_available()
    }
}

/// The engine a saved value or `VV_TRANSCRIBE_ENGINE` names, if any.
fn parse_engine(value: &str) -> Option<Engine> {
    match value.trim() {
        "ctc" => Some(Engine::Ctc),
        "parakeet" => Some(Engine::Parakeet),
        _ => None,
    }
}

/// Next to the default language: an MCP server without the app follows
/// it, too.
fn engine_path() -> PathBuf {
    models_dir().join("engine")
}

/// The engine transcribing: `VV_TRANSCRIBE_ENGINE` overrides, then the
/// saved choice, then Parakeet when its model is installed, else CTC. An
/// unknown or unavailable choice is ignored, as if it were not set.
pub fn engine() -> Engine {
    let picked = std::env::var("VV_TRANSCRIBE_ENGINE")
        .ok()
        .and_then(|engine| parse_engine(&engine))
        .or_else(|| {
            std::fs::read_to_string(engine_path())
                .ok()
                .and_then(|engine| parse_engine(&engine))
        })
        .filter(|engine| engine.available());
    picked.unwrap_or_else(|| {
        if parakeet_available() && parakeet_installed() {
            Engine::Parakeet
        } else {
            Engine::Ctc
        }
    })
}

/// Saves `engine` as the choice, next to the models.
pub fn set_engine(engine: Engine) -> Result<(), String> {
    let path = engine_path();
    std::fs::create_dir_all(models_dir())
        .and_then(|()| std::fs::write(&path, engine.name()))
        .map_err(|e| format!("{}: {e}", path.display()))
}

/// The Parakeet model: its folder under `models_dir()`, and the name its
/// caches carry.
const PARAKEET_MODEL: &str = "parakeet-tdt-0.6b-v3";

#[cfg(feature = "parakeet-webgpu")]
fn parakeet_dir() -> PathBuf {
    models_dir().join(PARAKEET_MODEL)
}

/// Whether this build can run Parakeet: only with the `parakeet-webgpu`
/// feature.
pub fn parakeet_available() -> bool {
    cfg!(feature = "parakeet-webgpu")
}

/// Whether the Parakeet model is downloaded.
#[cfg(feature = "parakeet-webgpu")]
pub fn parakeet_installed() -> bool {
    vv_transcribe::parakeet_download::installed(&parakeet_dir())
}
#[cfg(not(feature = "parakeet-webgpu"))]
pub fn parakeet_installed() -> bool {
    false
}

/// Downloads the Parakeet model unless it is there; `on_progress(bytes,
/// total)` can stop the download.
#[cfg(feature = "parakeet-webgpu")]
pub fn install_parakeet(
    on_progress: impl FnMut(u64, u64) -> ControlFlow<()>,
) -> Result<(), String> {
    vv_transcribe::parakeet_download::install(&parakeet_dir(), on_progress)
}
#[cfg(not(feature = "parakeet-webgpu"))]
pub fn install_parakeet(
    _on_progress: impl FnMut(u64, u64) -> ControlFlow<()>,
) -> Result<(), String> {
    Err("the Parakeet engine needs the parakeet-webgpu feature".into())
}

/// Deletes the Parakeet model; its transcripts stay cached.
#[cfg(feature = "parakeet-webgpu")]
pub fn uninstall_parakeet() -> Result<(), String> {
    vv_transcribe::parakeet_download::uninstall(&parakeet_dir())
}
#[cfg(not(feature = "parakeet-webgpu"))]
pub fn uninstall_parakeet() -> Result<(), String> {
    Err("the Parakeet engine needs the parakeet-webgpu feature".into())
}

/// The Parakeet model's size on disk; 0 where the feature is off.
pub fn parakeet_size() -> u64 {
    #[cfg(feature = "parakeet-webgpu")]
    {
        vv_transcribe::parakeet_download::TOTAL_SIZE
    }
    #[cfg(not(feature = "parakeet-webgpu"))]
    {
        0
    }
}

/// The model a cache was written by: the engine's, so the words of one
/// engine are never read as the other's.
fn model_name(engine: Engine, language: Option<&Language>) -> String {
    match engine {
        Engine::Ctc => language.map_or_else(String::new, |language| language.repo.into()),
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

/// The language whose CTC model `engine` uses: for Parakeet only to place
/// the words it heard, if one is installed. Not asked of the user: audio in
/// another language keeps Parakeet's own times.
fn model_language(
    engine: Engine,
    language: Option<&'static Language>,
) -> Option<&'static Language> {
    match engine {
        Engine::Parakeet => default_language(),
        Engine::Ctc => language,
    }
}

/// What `engine` has transcribed of a stream so far, without transcribing
/// anything: empty where it has none. `language` is the one the CTC engine
/// needs; Parakeet ignores it (see `model_language`).
pub fn cached(
    content_hash: u64,
    stream: usize,
    engine: Engine,
    language: Option<&'static Language>,
) -> Cache {
    let language = model_language(engine, language);
    let Some(cache_file) = cache_path(content_hash, stream, language, engine) else {
        return Cache::default();
    };
    load_cache(&cache_file, &model_name(engine, language))
}

pub(crate) fn models_dir() -> PathBuf {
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

/// The cache file's name: the stream, the engine and the language of the CTC
/// model, so words placed by different models keep apart.
/// `None` for the CTC engine without a language: it has no file to read.
fn cache_file_name(
    content_hash: u64,
    stream: usize,
    language: Option<&Language>,
    engine: Engine,
) -> Option<String> {
    match engine {
        // Bump the version suffix when Parakeet's word ends change, so stale caches are ignored.
        Engine::Parakeet => {
            let placed = language.map_or_else(String::new, |l| format!("_{}", l.code));
            Some(format!(
                "{content_hash:016x}_{stream}_parakeet3{placed}.json"
            ))
        }
        Engine::Ctc => Some(format!(
            "{content_hash:016x}_{stream}_{}.json",
            language?.code
        )),
    }
}

fn cache_path(
    content_hash: u64,
    stream: usize,
    language: Option<&Language>,
    engine: Engine,
) -> Option<PathBuf> {
    let name = cache_file_name(content_hash, stream, language, engine)?;
    Some(vv_media::cache_dir("transcripts").join(name))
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

/// What the engine reads, downloaded: the models load when used.
enum EngineFiles {
    Ctc(PathBuf, &'static Language),
    /// With the weights of the CTC model placing Parakeet's words, if any:
    /// its times are when its decoder wrote them, up to half a second off
    /// the sound.
    #[cfg(feature = "parakeet-webgpu")]
    Parakeet(Option<(PathBuf, &'static Language)>),
}

/// The files `engine` reads, downloaded if missing — the install skips
/// the files already there.
fn engine_files(
    engine: Engine,
    language: Option<&'static Language>,
    mut on_progress: impl FnMut(Progress) -> ControlFlow<()>,
) -> Result<EngineFiles, String> {
    let mut weights = |language| {
        vv_transcribe::download::ensure_weights(&models_dir(), language, |bytes, total| {
            on_progress(Progress::Downloading { bytes, total })
        })
    };
    match engine {
        Engine::Ctc => {
            let language = language.ok_or("the CTC engine transcribes one language at a time")?;
            Ok(EngineFiles::Ctc(weights(language)?, language))
        }
        #[cfg(feature = "parakeet-webgpu")]
        Engine::Parakeet => {
            let align = language
                .map(|language| weights(language).map(|w| (w, language)))
                .transpose()?;
            install_parakeet(|bytes, total| on_progress(Progress::Downloading { bytes, total }))?;
            Ok(EngineFiles::Parakeet(align))
        }
        #[cfg(not(feature = "parakeet-webgpu"))]
        Engine::Parakeet => Err("the Parakeet engine needs the parakeet-webgpu feature".into()),
    }
}

/// The CTC model of a batch. A window that fails on the GPU is tried
/// again on the CPU, which then does the rest.
struct Ctc {
    model: Arc<vv_transcribe::Model>,
    weights: PathBuf,
    language: &'static Language,
}

impl Ctc {
    fn load(weights: PathBuf, language: &'static Language) -> Result<Self, String> {
        Ok(Self {
            model: crate::transcript_models::ctc(&weights, language)?,
            weights,
            language,
        })
    }

    fn run<T>(
        &mut self,
        cancelled: &std::cell::Cell<bool>,
        mut work: impl FnMut(&vv_transcribe::Model) -> Result<T, String>,
    ) -> Result<T, String> {
        match work(&self.model) {
            Err(e)
                if !cancelled.get()
                    && self.model.device() == vv_transcribe::Device::Gpu
                    && vv_transcribe::inference_failed(&e) =>
            {
                eprintln!("[ctc] failed on the GPU ({e}); going on on the CPU");
                self.model = crate::transcript_models::ctc_on_cpu(&self.weights, self.language)?;
                work(&self.model)
            }
            result => result,
        }
    }
}

/// `words` heard in `samples`, placed on the audio by the CTC model; with
/// their own times if that fails, unless cancelled.
#[cfg(feature = "parakeet-webgpu")]
fn place_words(
    ctc: &mut Ctc,
    cancelled: &std::cell::Cell<bool>,
    samples: &[f32],
    words: Vec<Word>,
    mut on_progress: impl FnMut(f64) -> ControlFlow<()>,
) -> Result<Vec<Word>, String> {
    let code = ctc.language.code;
    let placed = ctc.run(cancelled, |model| {
        vv_transcribe::align::align(model, samples, &words, code, &mut on_progress)
    });
    match placed {
        Ok(placed) => {
            let sounds = crate::silence::speech_sounds(samples)?;
            Ok(crate::word_bounds::refine(words, &placed, &sounds))
        }
        Err(e) if cancelled.get() => Err(e),
        Err(e) => {
            eprintln!("[parakeet] words not aligned ({e}): keeping their times");
            Ok(words)
        }
    }
}

/// A window of the stream to transcribe, `[start, end)` seconds, and where
/// the audio read for it starts: a margin before, so the words at its
/// edges are heard whole.
#[derive(Clone, Copy)]
struct Window {
    start: f64,
    end: f64,
    from: f64,
}

impl Window {
    fn new(start: f64, end: f64) -> Self {
        Self {
            start,
            end,
            from: (start - MARGIN_SECS).max(0.0),
        }
    }

    fn samples(&self, path: &Path, stream: usize) -> Result<Vec<f32>, String> {
        decode(path, stream, self.from..self.end + MARGIN_SECS)
    }

    /// Seconds of the window done, from seconds of its samples done.
    fn done(&self, secs: f64) -> f64 {
        (secs - (self.start - self.from)).clamp(0.0, self.end - self.start)
    }

    fn secs(&self) -> f64 {
        self.end - self.start
    }
}

/// The words of `range` (seconds of the stream) `engine` transcribes, those
/// whose middle falls in it. The model is downloaded if needed; Parakeet
/// ignores `language`, detecting it itself.
pub fn media_transcript(
    path: &Path,
    content_hash: u64,
    stream: usize,
    engine: Engine,
    language: Option<&'static Language>,
    range: Range<f64>,
    on_progress: impl FnMut(Progress) -> ControlFlow<()>,
) -> Result<Vec<Word>, String> {
    let need = Need {
        key: (content_hash, stream),
        path: path.to_path_buf(),
        ranges: vec![range.clone()],
    };
    transcribe(std::slice::from_ref(&need), engine, language, on_progress)?;
    Ok(cached(content_hash, stream, engine, language)
        .words
        .into_iter()
        .filter(|w| range.contains(&midpoint(w)))
        .collect())
}

/// A stream's share of a batch: the windows its cache misses.
struct Todo {
    path: PathBuf,
    stream: usize,
    cache_file: PathBuf,
    windows: Vec<Window>,
}

impl Todo {
    fn samples(&self, window: Window) -> Result<Vec<f32>, String> {
        window.samples(&self.path, self.stream)
    }

    /// Commits the words heard in `window`, times from its samples' start.
    fn save(&self, model: &str, window: Window, words: Vec<Word>) -> Result<(), String> {
        let words = words
            .into_iter()
            .map(|w| Word {
                start: w.start + window.from,
                end: w.end + window.from,
                ..w
            })
            // Every word the window overlaps, not only those it holds whole:
            // `commit` keeps the ones crossing its edges out of the next
            // window's words, and dropping them here would lose them from
            // the cache.
            .filter(|w| w.end > window.start && w.start < window.end)
            .collect();
        commit(&self.cache_file, model, (window.start, window.end), words).map(|_| ())
    }
}

/// The parts of `ranges` the spans miss, merged: the ranges may overlap.
fn missing_in(spans: &[(f64, f64)], ranges: &[Range<f64>]) -> Vec<(f64, f64)> {
    let mut gaps: Vec<(f64, f64)> = ranges
        .iter()
        .flat_map(|range| missing(spans, range.clone()))
        .collect();
    gaps.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut merged: Vec<(f64, f64)> = Vec::with_capacity(gaps.len());
    for (start, end) in gaps {
        match merged.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(end),
            _ => merged.push((start, end)),
        }
    }
    merged
}

/// `gaps` in windows of at most `WINDOW_SECS`.
fn windows_of(gaps: &[(f64, f64)]) -> Vec<Window> {
    gaps.iter()
        .flat_map(|&(start, end)| {
            let count = ((end - start) / WINDOW_SECS).ceil().max(1.0) as usize;
            (0..count).map(move |i| {
                let from = start + i as f64 * WINDOW_SECS;
                Window::new(from, (from + WINDOW_SECS).min(end))
            })
        })
        .collect()
}

/// What `needs` miss, a todo per stream; `language` as `model_language`
/// gives it.
fn plan(
    needs: &[Need],
    engine: Engine,
    language: Option<&'static Language>,
) -> Result<Vec<Todo>, String> {
    let model = model_name(engine, language);
    let mut todos = Vec::new();
    for (i, need) in needs.iter().enumerate() {
        if needs[..i].iter().any(|n| n.key == need.key) {
            continue;
        }
        let Some(cache_file) = cache_path(need.key.0, need.key.1, language, engine) else {
            return Err("no transcription language: the CTC engine needs one".into());
        };
        let ranges: Vec<Range<f64>> = needs
            .iter()
            .filter(|n| n.key == need.key)
            .flat_map(|n| n.ranges.iter().cloned())
            .collect();
        let spans = load_cache(&cache_file, &model).spans;
        let windows = windows_of(&missing_in(&spans, &ranges));
        if !windows.is_empty() {
            todos.push(Todo {
                path: need.path.clone(),
                stream: need.key.1,
                cache_file,
                windows,
            });
        }
    }
    Ok(todos)
}

/// Seconds `transcribe` has to do for `needs`.
pub fn missing_secs(needs: &[Need], engine: Engine, language: Option<&'static Language>) -> f64 {
    plan(needs, engine, model_language(engine, language))
        .unwrap_or_default()
        .iter()
        .flat_map(|todo| &todo.windows)
        .map(Window::secs)
        .sum()
}

/// Transcribes what `needs` miss into the caches, every stream in one go:
/// each model loads once for the whole batch. A stream that fails does not
/// hold up the others: the first failure is returned at the end. Progress
/// counts the whole batch.
pub fn transcribe(
    needs: &[Need],
    engine: Engine,
    language: Option<&'static Language>,
    mut on_progress: impl FnMut(Progress) -> ControlFlow<()>,
) -> Result<(), String> {
    let language = model_language(engine, language);
    let model = model_name(engine, language);
    let todos = plan(needs, engine, language)?;
    let total: f64 = todos
        .iter()
        .flat_map(|todo| &todo.windows)
        .map(Window::secs)
        .sum();
    if todos.is_empty() {
        return Ok(());
    }
    let _in_use = crate::transcript_models::in_use();
    let files = engine_files(engine, language, &mut on_progress)?;
    let cancelled = std::cell::Cell::new(false);
    let mut report = |secs: f64| {
        let flow = on_progress(Progress::Transcribing { secs, total });
        cancelled.set(cancelled.get() || flow.is_break());
        flow
    };
    // A failure stops nothing but its window: the first one is kept, a
    // cancel stops everything.
    let mut first_error = None;
    let mut failed = |todo: &Todo, e: String| -> Result<(), String> {
        if cancelled.get() {
            return Err(e);
        }
        first_error.get_or_insert_with(|| format!("{}: {e}", todo.path.display()));
        Ok(())
    };
    match files {
        EngineFiles::Ctc(weights, language) => {
            let mut ctc = Ctc::load(weights, language)?;
            let mut done = 0.0;
            for todo in &todos {
                for window in todo.windows.clone() {
                    let words = todo.samples(window).and_then(|samples| {
                        ctc.run(&cancelled, |model| {
                            vv_transcribe::transcribe(model, &samples, |secs| {
                                report(done + window.done(secs))
                            })
                        })
                    });
                    done += window.secs();
                    if let Err(e) = words.and_then(|words| todo.save(&model, window, words)) {
                        failed(todo, e)?;
                    }
                }
            }
        }
        #[cfg(feature = "parakeet-webgpu")]
        EngineFiles::Parakeet(align) => {
            // Parakeet hears every window of the batch before the CTC model
            // places the words: with room on the GPU for one model at a
            // time, each loads once. Each half of the work is half the bar.
            let share = if align.is_some() { 0.5 } else { 1.0 };
            let parakeet = crate::transcript_models::parakeet(
                &parakeet_dir(),
                align.as_ref().map(|(w, l)| (w.as_path(), *l)),
            )?;
            let mut heard = Vec::new();
            let mut done = 0.0;
            for (i, todo) in todos.iter().enumerate() {
                for window in todo.windows.clone() {
                    let words = todo.samples(window).and_then(|samples| {
                        vv_transcribe::parakeet::transcribe(
                            &parakeet,
                            &samples,
                            &vv_transcribe::parakeet::Options::default(),
                            |secs| report((done + window.done(secs)) * share),
                        )
                    });
                    done += window.secs();
                    let saved = words.and_then(|words| match align {
                        Some(_) => {
                            heard.push((i, window, words));
                            Ok(())
                        }
                        None => todo.save(&model, window, words),
                    });
                    if let Err(e) = saved {
                        failed(todo, e)?;
                    }
                }
            }
            drop(parakeet);
            if let Some((weights, language)) = align {
                // Without the CTC model the words keep Parakeet's times.
                let mut ctc = Ctc::load(weights, language)
                    .inspect_err(|e| eprintln!("[parakeet] words not aligned ({e})"))
                    .ok();
                let mut done = 0.0;
                for (i, window, words) in heard {
                    let todo = &todos[i];
                    let words = match &mut ctc {
                        Some(ctc) => todo.samples(window).and_then(|samples| {
                            place_words(ctc, &cancelled, &samples, words, |secs| {
                                report((total + done + window.done(secs)) * share)
                            })
                        }),
                        None => Ok(words),
                    };
                    done += window.secs();
                    if let Err(e) = words.and_then(|words| todo.save(&model, window, words)) {
                        failed(todo, e)?;
                    }
                }
            }
        }
    }
    first_error.map_or(Ok(()), Err)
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

/// A word belongs to a clip when the clip plays at least this much of it
/// (media seconds); the middle also counts, keeping very short words.
pub(crate) const MIN_PLAYED_SECS: f64 = 0.1;

/// The words `clip` plays, in order, clamped to it: one belongs when the
/// clip plays `MIN_PLAYED_SECS` of it or its middle is inside.
pub fn clip_words(clip: &Clip, timeline_fps: f64, words: &[Word]) -> Vec<TimelineWord> {
    clip_words_with_index(clip, timeline_fps, words)
        .into_iter()
        .map(|(_, placed)| placed)
        .collect()
}

/// As `clip_words`, each word with its index in `words`, so `track_words`
/// can merge the word the clips of a plain split both play.
fn clip_words_with_index(
    clip: &Clip,
    timeline_fps: f64,
    words: &[Word],
) -> Vec<(usize, TimelineWord)> {
    if clip.freeze.is_some() || clip.disabled {
        return Vec::new();
    }
    let frames_per_media_sec = timeline_fps / clip.speed().as_f64();
    let origin = (clip.timeline_start - clip.source_offset) as f64;
    let (first, last) = (clip.timeline_start as f64, clip.timeline_end() as f64);
    let (media_from, media_to) = (
        clip.media_secs_at(clip.timeline_start, timeline_fps),
        clip.media_secs_at(clip.timeline_end(), timeline_fps),
    );
    words
        .iter()
        .enumerate()
        .filter_map(|(index, w)| {
            let start = origin + w.start * frames_per_media_sec;
            let end = origin + w.end * frames_per_media_sec;
            // The tolerance: exactly 0.1 s of overlap reads under 0.1 in f64.
            let played = (w.end.min(media_to) - w.start.max(media_from)).max(0.0);
            let belongs =
                played + 1e-9 >= MIN_PLAYED_SECS || (first..last).contains(&((start + end) / 2.0));
            belongs.then_some((
                index,
                TimelineWord {
                    start,
                    end,
                    text: w.text.clone(),
                    confidence: w.confidence,
                    clip: clip.id,
                },
            ))
        })
        // A word cut by the clip's edge ends there: a cut next to it must not
        // reach into the neighbouring clip.
        .map(|(index, w)| {
            (
                index,
                TimelineWord {
                    start: w.start.max(first),
                    end: w.end.min(last),
                    ..w
                },
            )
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

/// Whether `track` plays compound clips, which `track_needs` and
/// `track_words` leave out.
pub fn plays_compounds(project: &Project, timeline: TimelineId, track: usize) -> bool {
    media_clips(&project.timelines[timeline], track).any(|(clip, media)| {
        !clip.disabled
            && clip.freeze.is_none()
            && project
                .media_pool
                .get(media)
                .is_some_and(|item| item.compound.is_some())
    })
}

/// Whether `after` continues `before` as a plain split: the timeline picks
/// up where `before` ends, the source where `before`'s source ends, at the
/// same speed.
fn plain_split(before: &Clip, after: &Clip) -> bool {
    after.timeline_start == before.timeline_end()
        && after.source_offset == before.source_offset + before.timeline_len
        && after.speed() == before.speed()
}

/// The previous clip of `track_words`, with the slots of its words in
/// `placed`, to merge a plain split's duplicate listing.
struct PreviousClip<'a> {
    clip: &'a Clip,
    key: StreamKey,
    slots: Vec<(usize, usize)>,
}

/// The words `track` plays, in timeline order, from the transcripts
/// `words_of` has: a word the clips of a plain split both play is listed
/// once, spanning both. `speech_of` gives each stream's speech analysis, if
/// any: the speech of a clip that no word of that clip covers is marked
/// "[?]", or widens the word it is part of (see `uncovered_speech`). The
/// check is per clip, so a
/// word covers speech only inside the clips that list it and its widening
/// never crosses a clip edge: a cut right after a word's end cannot hide
/// the speech it left.
pub fn track_words<'a>(
    project: &Project,
    timeline: TimelineId,
    track: usize,
    words_of: impl Fn(StreamKey) -> Option<&'a [Word]>,
    speech_of: impl Fn(StreamKey) -> Option<Arc<SpeechAnalysis>>,
) -> Vec<TimelineWord> {
    let tl = &project.timelines[timeline];
    let fps = tl.fps.as_f64();
    let mut clips: Vec<_> = media_clips(tl, track).collect();
    clips.sort_by_key(|(c, _)| c.timeline_start);
    let mut placed: Vec<TimelineWord> = Vec::new();
    let mut unheard: Vec<TimelineWord> = Vec::new();
    // Each stream's speech runs, found once: the clips of a plain split
    // share one stream and would run the detection again per clip.
    let mut runs: HashMap<StreamKey, (Vec<(usize, usize)>, f32)> = HashMap::new();
    // A plain split lists the word across its edge twice: the second
    // listing extends the first instead of repeating it.
    let mut last: Option<PreviousClip> = None;
    for &(clip, media) in &clips {
        let Some(item) = project.media_pool.get(media) else {
            last = None;
            continue;
        };
        let key = (item.content_hash, clip.audio_stream_index);
        let Some(words) = words_of(key) else {
            last = None;
            continue;
        };
        let plain = last
            .as_ref()
            .is_some_and(|last| last.key == key && plain_split(last.clip, clip));
        let mut slots = Vec::new();
        let mut listed: Vec<&Word> = Vec::new();
        for (index, word) in clip_words_with_index(clip, fps, words) {
            listed.push(&words[index]);
            let slot = if plain {
                last.as_ref()
                    .and_then(|last| last.slots.iter().find(|&&(i, _)| i == index))
                    .map(|&(_, slot)| slot)
            } else {
                None
            };
            match slot {
                Some(slot) => {
                    placed[slot].end = placed[slot].end.max(word.end);
                    slots.push((index, slot));
                }
                None => {
                    placed.push(word);
                    slots.push((index, placed.len() - 1));
                }
            }
        }
        // A piece too short to list a word playing through it must not
        // forget the word: the next piece would list it again.
        if plain && clip.freeze.is_none() && !clip.disabled {
            let media_end = clip.media_secs_at(clip.timeline_end(), fps);
            let carried = last.as_ref().into_iter().flat_map(|last| &last.slots);
            let carried: Vec<_> = carried
                .filter(|&&(i, _)| words[i].end > media_end && !slots.iter().any(|&(j, _)| j == i))
                .copied()
                .collect();
            slots.extend(carried);
        }
        if clip.freeze.is_none()
            && !clip.disabled
            && let Some(analysis) = speech_of(key)
        {
            let runs = runs.entry(key).or_insert_with(|| {
                (
                    speech_runs(&analysis, SilenceParams::default().threshold),
                    quiet_level(&analysis.levels_db),
                )
            });
            for (start, end, owner) in unheard_words(clip, fps, runs, &analysis.levels_db, &listed)
            {
                match owner.and_then(|index| slots.get(index)) {
                    Some(&(_, slot)) => {
                        placed[slot].start = placed[slot].start.min(start);
                        placed[slot].end = placed[slot].end.max(end);
                    }
                    None => unheard.push(TimelineWord {
                        start,
                        end,
                        text: "[?]".into(),
                        confidence: 0.0,
                        clip: clip.id,
                    }),
                }
            }
        }
        last = Some(PreviousClip { clip, key, slots });
    }
    for word in unheard {
        let at = placed.partition_point(|w| w.start < word.start);
        placed.insert(at, word);
    }
    placed
}

/// The speech `clip` plays that no word of `listed` covers, in timeline
/// frames, each with the index in `listed` of the word it is part of, if
/// any. `runs` and `quiet_level` are the stream's.
fn unheard_words(
    clip: &Clip,
    timeline_fps: f64,
    (runs, quiet_level): &(Vec<(usize, usize)>, f32),
    levels_db: &[f32],
    listed: &[&Word],
) -> Vec<(f64, f64, Option<usize>)> {
    let bounds = (
        clip.media_secs_at(clip.timeline_start, timeline_fps),
        clip.media_secs_at(clip.timeline_end(), timeline_fps),
    );
    let frames_per_media_sec = timeline_fps / clip.speed().as_f64();
    let origin = (clip.timeline_start - clip.source_offset) as f64;
    let spans: Vec<(f64, f64)> = listed.iter().map(|w| (w.start, w.end)).collect();
    uncovered_speech(runs, bounds, &spans, levels_db, *quiet_level)
        .into_iter()
        .map(|stretch| {
            (
                origin + stretch.start * frames_per_media_sec,
                origin + stretch.end * frames_per_media_sec,
                stretch.owner,
            )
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
