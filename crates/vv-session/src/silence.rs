//! Silence removal: where a media stream has speech, by voice activity
//! detection, and the timeline ranges without it.

use std::collections::HashMap;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

use vv_core::{Clip, ClipId, ClipSource, FrameIdx, Project, TimelineId, TrackKind};
use vv_transcribe::Word;
use vv_vad::{SAMPLE_RATE, Vad, WINDOW_SECS};

use crate::transcript::clip_words;

/// `[start, end)` in timeline frames.
pub type FrameRange = (FrameIdx, FrameIdx);
/// `(content_hash, audio stream)`.
pub type StreamKey = (u64, usize);

/// Shorter detections are not speech: a cough, a knock.
const MIN_SPEECH_SECS: f64 = 0.1;
/// Speech, once started, lasts until the probability drops this far below
/// the threshold: a word fading out stays whole (as Silero's own
/// `get_speech_timestamps`).
const HYSTERESIS: f32 = 0.15;
/// The windows at the edges of a speech run this far below its median level
/// are not speech: Silero keeps mouth noises attached to a word, and its
/// probability falls slowly after it.
const EDGE_DROP_DB: f32 = 12.0;

/// Speech probability and RMS level (dBFS) of consecutive `WINDOW_SECS`
/// windows of a stream.
#[derive(Debug, Clone, PartialEq)]
pub struct SpeechAnalysis {
    pub probabilities: Vec<f32>,
    pub levels_db: Vec<f32>,
    /// Sign changes per sample of the same windows: high for breaths and
    /// fricatives, low for voiced sound (see `breaths`).
    pub crossing_rates: Vec<f32>,
}

fn to_db(sum_squares: f64, samples: usize) -> f32 {
    let rms = (sum_squares / samples.max(1) as f64).sqrt() as f32;
    (20.0 * rms.max(1e-9).log10()).max(crate::analysis::FLOOR_DB)
}

/// Decodes the whole stream, downmixed to mono at the model's rate;
/// `on_progress` gets the seconds analyzed so far and can stop the analysis.
pub fn media_speech(
    path: &Path,
    stream: usize,
    mut on_progress: impl FnMut(f64) -> ControlFlow<()>,
) -> Result<SpeechAnalysis, String> {
    let mut vad = Vad::new()?;
    let mut mono = Vec::new();
    let mut frames = 0usize;
    let mut levels_db = Vec::new();
    let mut crossing_rates = Vec::new();
    let (mut sum_squares, mut in_window) = (0.0_f64, 0usize);
    let (mut crossings, mut previous) = (0usize, 0.0_f32);
    let mut error = None;
    let mut cancelled = false;
    let formats = vv_media::decode_audio_streams_streaming(
        path,
        &[stream],
        Some(SAMPLE_RATE),
        |_, channels, chunk| {
            let channels = channels.max(1) as usize;
            mono.clear();
            mono.extend(
                chunk
                    .chunks_exact(channels)
                    .map(|frame| frame.iter().sum::<f32>() / channels as f32),
            );
            for &sample in &mono {
                sum_squares += (sample as f64) * (sample as f64);
                crossings += usize::from((sample >= 0.0) != (previous >= 0.0));
                previous = sample;
                in_window += 1;
                if in_window == vv_vad::CHUNK {
                    levels_db.push(to_db(sum_squares, in_window));
                    crossing_rates.push(crossings as f32 / in_window as f32);
                    (sum_squares, in_window, crossings) = (0.0, 0, 0);
                }
            }
            if let Err(e) = vad.push(&mono) {
                error = Some(e);
                return ControlFlow::Break(());
            }
            frames += mono.len();
            let flow = on_progress(frames as f64 / SAMPLE_RATE as f64);
            cancelled = flow.is_break();
            flow
        },
    )
    .map_err(|e| e.to_string())?;
    if let Some(e) = error {
        return Err(e);
    }
    if cancelled {
        return Err("cancelled".into());
    }
    if formats.first().copied().flatten().is_none() {
        return Err(format!("the media has no audio stream {stream}"));
    }
    if in_window > 0 {
        levels_db.push(to_db(sum_squares, in_window));
        crossing_rates.push(crossings as f32 / in_window as f32);
    }
    Ok(SpeechAnalysis {
        probabilities: vad.finish()?,
        levels_db,
        crossing_rates,
    })
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SilenceParams {
    /// Speech probability, in [0, 1], above which speech starts.
    pub threshold: f32,
    /// Pauses shorter than this (a breath) are kept.
    pub min_silence_secs: f64,
    /// Kept before the speech that ends a pause.
    pub head_secs: f64,
    /// Kept after the speech that precedes a pause.
    pub tail_secs: f64,
}

impl Default for SilenceParams {
    fn default() -> Self {
        Self {
            threshold: 0.5,
            min_silence_secs: 0.3,
            head_secs: 0.1,
            tail_secs: 0.1,
        }
    }
}

/// Shared by the editor and the agents for the whole process: an analysis
/// is the slow part.
static SPEECH: LazyLock<Mutex<HashMap<StreamKey, Arc<SpeechAnalysis>>>> =
    LazyLock::new(Default::default);

/// Bumped whenever an analysis enters the cache; see `speech_generation`.
static SPEECH_GENERATION: AtomicU64 = AtomicU64::new(0);

/// How many analyses the speech cache holds, process-wide: when it changes,
/// a doc built from cached speech without an edit is stale.
pub fn speech_generation() -> u64 {
    SPEECH_GENERATION.load(Ordering::Relaxed)
}

pub fn cached_speech(key: StreamKey) -> Option<Arc<SpeechAnalysis>> {
    SPEECH.lock().unwrap().get(&key).cloned()
}

/// Caches an analysis and bumps `SPEECH_GENERATION`.
fn cache_speech(key: StreamKey, speech: Arc<SpeechAnalysis>) {
    SPEECH.lock().unwrap().insert(key, speech);
    SPEECH_GENERATION.fetch_add(1, Ordering::Relaxed);
}

/// `media_speech`, unless already done.
pub fn stream_speech(
    path: &Path,
    key: StreamKey,
    on_progress: impl FnMut(f64) -> ControlFlow<()>,
) -> Result<Arc<SpeechAnalysis>, String> {
    if let Some(speech) = cached_speech(key) {
        return Ok(speech);
    }
    let speech = Arc::new(media_speech(path, key.1, on_progress)?);
    cache_speech(key, speech.clone());
    Ok(speech)
}

/// The audio clips with media among `picked`; a picked video clip stands
/// for the audio linked to it.
pub fn audio_targets(
    project: &Project,
    timeline: TimelineId,
    picked: &[(usize, ClipId)],
) -> Vec<(usize, ClipId)> {
    let tl = &project.timelines[timeline];
    let groups: Vec<_> = picked
        .iter()
        .filter_map(|&(track, id)| tl.clip(track, id)?.linked_group)
        .collect();
    let mut audio = Vec::new();
    for (track_index, track) in tl.tracks.iter().enumerate() {
        if track.kind != TrackKind::Audio {
            continue;
        }
        for c in &track.clips {
            let chosen = picked.contains(&(track_index, c.id))
                || c.linked_group.is_some_and(|g| groups.contains(&g));
            if chosen && matches!(c.source, ClipSource::Media(_)) {
                audio.push((track_index, c.id));
            }
        }
    }
    audio
}

/// A stream to analyze: its file and its duration in seconds.
pub struct Need {
    pub key: StreamKey,
    pub path: PathBuf,
    pub secs: f64,
}

/// The streams `targets` play that are not analyzed yet, each once.
pub fn missing_streams(
    project: &Project,
    timeline: TimelineId,
    targets: &[(usize, ClipId)],
) -> Vec<Need> {
    let tl = &project.timelines[timeline];
    let mut missing: Vec<Need> = Vec::new();
    for &(track, id) in targets {
        let Some(clip) = tl.clip(track, id) else {
            continue;
        };
        let ClipSource::Media(media) = clip.source else {
            continue;
        };
        let Some(item) = project.media_pool.get(media) else {
            continue;
        };
        let key = (item.content_hash, clip.audio_stream_index);
        if cached_speech(key).is_none() && !missing.iter().any(|m| m.key == key) {
            missing.push(Need {
                key,
                path: item.path.clone(),
                secs: item.meta.duration_frames as f64 / item.meta.fps.as_f64(),
            });
        }
    }
    missing
}

/// What a cached transcript has of a stream: its words, and the media
/// ranges already transcribed.
pub struct Transcript<'a> {
    pub words: &'a [Word],
    pub spans: &'a [(f64, f64)],
}

/// The timeline ranges to remove from `targets`; `None` while one of their
/// streams is not analyzed. `words_of` gives the transcript a cached one has
/// of each stream: a word a clip plays is speech, never cut, and a speech
/// stretch too short to be marked "[?]" at a clip edge with no word on it —
/// what a cut left of a word — is not speech either, but only where the
/// transcript covers it: speech never transcribed is kept. Streams without
/// a transcript cut as the analysis alone says.
pub fn target_cuts<'w>(
    project: &Project,
    timeline: TimelineId,
    targets: &[(usize, ClipId)],
    params: &SilenceParams,
    words_of: impl Fn(StreamKey) -> Option<Transcript<'w>>,
) -> Option<Vec<FrameRange>> {
    let tl = project.timelines.get(timeline)?;
    let fps = tl.fps.as_f64();
    let mut clips = Vec::new();
    for &(track, id) in targets {
        let Some(clip) = tl.clip(track, id) else {
            continue;
        };
        let ClipSource::Media(media) = clip.source else {
            continue;
        };
        let Some(item) = project.media_pool.get(media) else {
            continue;
        };
        let key = (item.content_hash, clip.audio_stream_index);
        let speech = cached_speech(key)?;
        let spans = non_speech_spans(&speech, params.threshold);
        let mut ranges = clip_ranges(clip, fps, &spans);
        if let Some(transcript) = words_of(key) {
            let words = clip_words(clip, fps, transcript.words)
                .iter()
                .map(|w| (w.start.floor() as FrameIdx, w.end.ceil() as FrameIdx))
                .collect::<Vec<_>>();
            ranges = subtract(&ranges, &words);
            let span = (clip.timeline_start, clip.timeline_end());
            let covered = clip_ranges(clip, fps, transcript.spans);
            let slivers: Vec<FrameRange> = subtract(&[span], &union(ranges.iter().copied()))
                .into_iter()
                .filter(|&(start, end)| {
                    (end - start) as f64 / fps * clip.speed().as_f64() < MIN_UNHEARD_SECS
                        && (start == span.0 || end == span.1)
                        && !words.iter().any(|&(ws, we)| ws < end && start < we)
                        && covered.iter().any(|&(cs, ce)| cs <= start && end <= ce)
                })
                .collect();
            ranges.extend(slivers);
        }
        clips.push(((clip.timeline_start, clip.timeline_end()), ranges));
    }
    Some(timeline_cuts(&clips, fps, params))
}

/// Windows `[start, end)` with speech.
pub(crate) fn speech_runs(analysis: &SpeechAnalysis, threshold: f32) -> Vec<(usize, usize)> {
    let probabilities = &analysis.probabilities;
    let release = (threshold - HYSTERESIS).max(0.01);
    let min_windows = (MIN_SPEECH_SECS / WINDOW_SECS).ceil() as usize;
    let mut runs = Vec::new();
    let mut start = None;
    for (i, &p) in probabilities.iter().enumerate() {
        match start {
            None if p >= threshold => start = Some(i),
            Some(s) if p < release => {
                runs.push((s, i));
                start = None;
            }
            _ => {}
        }
    }
    if let Some(s) = start {
        runs.push((s, probabilities.len()));
    }
    runs.into_iter()
        .map(|run| trim_quiet_edges(run, &analysis.levels_db))
        .filter(|&(s, e)| e >= s + min_windows)
        .collect()
}

fn trim_quiet_edges((mut start, mut end): (usize, usize), levels_db: &[f32]) -> (usize, usize) {
    let end_level = end.min(levels_db.len());
    let mut levels = levels_db[start.min(end_level)..end_level].to_vec();
    if levels.is_empty() {
        return (start, end);
    }
    levels.sort_by(f32::total_cmp);
    let floor = levels[levels.len() / 2] - EDGE_DROP_DB;
    let quiet = |i: usize| levels_db.get(i).is_some_and(|&db| db < floor);
    while start < end && quiet(start) {
        start += 1;
    }
    while end > start && quiet(end - 1) {
        end -= 1;
    }
    (start, end)
}

/// Spans `[start, end)` of media seconds without speech; the last one runs
/// to infinity, past the end of the audio.
pub fn non_speech_spans(analysis: &SpeechAnalysis, threshold: f32) -> Vec<(f64, f64)> {
    let mut spans = Vec::new();
    let mut previous_end = 0;
    for (start, end) in speech_runs(analysis, threshold) {
        if start > previous_end {
            spans.push((
                previous_end as f64 * WINDOW_SECS,
                start as f64 * WINDOW_SECS,
            ));
        }
        previous_end = end;
    }
    spans.push((previous_end as f64 * WINDOW_SECS, f64::INFINITY));
    spans
}

/// Speech left uncovered by the transcript for at least this long.
pub const MIN_UNHEARD_SECS: f64 = 0.25;
/// Word bounds are that loose: a word is marked late at its start and early
/// at its end.
pub(crate) const WORD_MARGIN_SECS: f64 = 0.1;
/// Uncovered speech this long or longer is never part of a word: on the
/// reference recording a word's missed end lasted 0.30–0.32 s, a stumble
/// next to a word 0.62 s or more.
const MAX_WORD_PART_SECS: f64 = 0.45;
/// The noise floor is this percentile of a stream's levels.
const NOISE_FLOOR_PERCENTILE: f64 = 0.1;
/// Up to this much over the noise floor a window is quiet.
const QUIET_MARGIN_DB: f32 = 8.0;

/// `words`, plus a pseudo-word (text `[?]`, confidence 0) over each stretch
/// of at least `MIN_UNHEARD_SECS` of speech — found at the default threshold,
/// as `find_silences` — that no word covers within `WORD_MARGIN_SECS` of its
/// bounds: speech the engine did not transcribe, often a mumble or a false
/// start. One pseudo-word per uncovered stretch, unless it is part of the
/// word next to it, which then spans it (see `uncovered_speech`). Sorted by
/// start.
pub fn with_unheard_words(words: &[Word], analysis: &SpeechAnalysis) -> Vec<Word> {
    let runs = speech_runs(analysis, SilenceParams::default().threshold);
    let spans: Vec<(f64, f64)> = words.iter().map(|w| (w.start, w.end)).collect();
    let mut out = words.to_vec();
    for stretch in uncovered_speech(
        &runs,
        (f64::NEG_INFINITY, f64::INFINITY),
        &spans,
        &analysis.levels_db,
        quiet_level(&analysis.levels_db),
    ) {
        match stretch.owner {
            Some(index) => {
                out[index].start = out[index].start.min(stretch.start);
                out[index].end = out[index].end.max(stretch.end);
            }
            None => out.push(Word {
                start: stretch.start,
                end: stretch.end,
                text: "[?]".into(),
                confidence: 0.0,
            }),
        }
    }
    out.sort_by(|a, b| a.start.total_cmp(&b.start));
    out
}

/// A stretch of speech no word covers, in media seconds; `owner` is the
/// index of the word it is part of, if any.
pub(crate) struct Uncovered {
    pub(crate) start: f64,
    pub(crate) end: f64,
    pub(crate) owner: Option<usize>,
}

/// The stretches of at least `MIN_UNHEARD_SECS` of the speech `runs` within
/// `bounds` (media seconds) that no word of `words` (spans sorted by start)
/// covers within `WORD_MARGIN_SECS`. A short one sounding on from an
/// adjacent word, with no window at or under `quiet_level` between them, is
/// that word's: Parakeet's bounds can miss a word's end ("yes" as "Yeah"
/// plus an uncovered "-ss").
pub(crate) fn uncovered_speech(
    runs: &[(usize, usize)],
    bounds: (f64, f64),
    words: &[(f64, f64)],
    levels_db: &[f32],
    quiet_level: f32,
) -> Vec<Uncovered> {
    // `(start, end, word before, word after)`.
    let mut stretches: Vec<(f64, f64, Option<usize>, Option<usize>)> = Vec::new();
    for &(first, last) in runs {
        let (run_start, run_end) = (
            (first as f64 * WINDOW_SECS).max(bounds.0),
            (last as f64 * WINDOW_SECS).min(bounds.1),
        );
        if run_end <= run_start {
            continue;
        }
        let mut covered = run_start;
        let mut before = None;
        for (index, &(start, end)) in words.iter().enumerate() {
            let (from, to) = (
                (start - WORD_MARGIN_SECS).max(bounds.0),
                (end + WORD_MARGIN_SECS).min(bounds.1),
            );
            if to <= covered || from >= run_end {
                continue;
            }
            if from > covered {
                stretches.push((covered, from, before, Some(index)));
            }
            covered = to;
            before = Some(index);
        }
        if covered < run_end {
            stretches.push((covered, run_end, before, None));
        }
    }
    let sounds_on = |from: f64, to: f64| {
        let windows =
            (from / WINDOW_SECS).floor().max(0.0) as usize..(to / WINDOW_SECS).ceil() as usize;
        windows
            .clone()
            .all(|w| levels_db.get(w).is_some_and(|&db| db > quiet_level))
    };
    stretches
        .into_iter()
        .filter(|&(start, end, ..)| end - start >= MIN_UNHEARD_SECS)
        .map(|(start, end, before, after)| {
            let owner = (end - start <= MAX_WORD_PART_SECS)
                .then(|| {
                    before
                        .filter(|&b| sounds_on(words[b].1, start))
                        .or(after.filter(|&a| sounds_on(end, words[a].0)))
                })
                .flatten();
            Uncovered { start, end, owner }
        })
        .collect()
}

/// The level at or under which a window of a stream with `levels_db` is
/// quiet: its noise floor plus a margin, as `word_cuts` finds pauses.
pub(crate) fn quiet_level(levels_db: &[f32]) -> f32 {
    let mut sorted = levels_db.to_vec();
    sorted.sort_by(f32::total_cmp);
    let floor = sorted
        .get((sorted.len() as f64 * NOISE_FLOOR_PERCENTILE) as usize)
        .copied()
        .unwrap_or(f32::NEG_INFINITY);
    floor + QUIET_MARGIN_DB
}

/// Windows this close to speech sound as part of it: the VAD is late on weak
/// onsets.
#[cfg(feature = "parakeet-webgpu")]
const NEAR_SPEECH_WINDOWS: usize = 3;

/// The stretches of mono 16 kHz `samples` where someone speaks, in seconds:
/// over the noise floor, with speech to the VAD nearby.
#[cfg(feature = "parakeet-webgpu")]
pub(crate) fn speech_sounds(samples: &[f32]) -> Result<Vec<(f64, f64)>, String> {
    const MIN_PROBABILITY: f32 = 0.35;
    let mut vad = Vad::new()?;
    vad.push(samples)?;
    let probabilities = vad.finish()?;
    let levels: Vec<f32> = samples
        .chunks(vv_vad::CHUNK)
        .map(|window| {
            to_db(
                window.iter().map(|&s| (s as f64).powi(2)).sum(),
                window.len(),
            )
        })
        .collect();
    let quiet = quiet_level(&levels);
    let mut sounds: Vec<(f64, f64)> = Vec::new();
    for window in 0..levels.len() {
        let near = window.saturating_sub(NEAR_SPEECH_WINDOWS)
            ..(window + NEAR_SPEECH_WINDOWS + 1).min(probabilities.len());
        let speech = probabilities
            .get(near)
            .is_some_and(|near| near.iter().any(|&p| p > MIN_PROBABILITY));
        if !speech || crate::word_cuts::smoothed_level(&levels, window) <= quiet {
            continue;
        }
        let (start, end) = (
            window as f64 * WINDOW_SECS,
            (window + 1) as f64 * WINDOW_SECS,
        );
        match sounds.last_mut() {
            Some(last) if start - last.1 < WINDOW_SECS / 2.0 => last.1 = end,
            _ => sounds.push((start, end)),
        }
    }
    Ok(sounds)
}

/// The timeline frames of `clip` that play `spans`, rounded inwards: a
/// frame partly in the speech is kept.
pub fn clip_ranges(clip: &Clip, timeline_fps: f64, spans: &[(f64, f64)]) -> Vec<FrameRange> {
    let frames_per_media_sec = timeline_fps / clip.speed().as_f64();
    let frame_at =
        |secs: f64| (clip.timeline_start - clip.source_offset) as f64 + secs * frames_per_media_sec;
    spans
        .iter()
        .filter_map(|&(start, end)| {
            // `as` saturates the infinite end, then clamped to the clip.
            let start = (frame_at(start).ceil() as FrameIdx).max(clip.timeline_start);
            let end = (frame_at(end).floor() as FrameIdx).min(clip.timeline_end());
            (start < end).then_some((start, end))
        })
        .collect()
}

/// The timeline ranges to remove, from the analyzed clips (their span and
/// their ranges without speech). A pause counts where every clip covering it
/// is without speech, and as a whole even across the cut between two clips;
/// head and tail are kept only next to speech, never where all the speech
/// there stops at its clip's edge: there they would keep the neighbouring
/// clip's material.
pub fn timeline_cuts(
    clips: &[(FrameRange, Vec<FrameRange>)],
    timeline_fps: f64,
    params: &SilenceParams,
) -> Vec<FrameRange> {
    let without_speech = union(clips.iter().flat_map(|(_, ranges)| ranges.iter().copied()));
    let clip_speech: Vec<(FrameRange, Vec<FrameRange>)> = clips
        .iter()
        .map(|&(span, ref ranges)| (span, subtract(&[span], &union(ranges.iter().copied()))))
        .collect();
    let speech = union(
        clip_speech
            .iter()
            .flat_map(|(_, speech)| speech.iter().copied()),
    );
    let frames = |secs: f64| (secs * timeline_fps - 1e-6).ceil().max(0.0) as FrameIdx;
    subtract(&without_speech, &speech)
        .into_iter()
        .filter(|&(start, end)| {
            (end - start) as f64 / timeline_fps + 1e-9 >= params.min_silence_secs
        })
        .filter_map(|(mut start, mut end)| {
            let tail = clip_speech
                .iter()
                .any(|(span, speech)| span.1 > start && speech.iter().any(|&(_, e)| e == start));
            if tail {
                start = start.saturating_add(frames(params.tail_secs));
            }
            let head = clip_speech
                .iter()
                .any(|(span, speech)| span.0 < end && speech.iter().any(|&(s, _)| s == end));
            if head {
                end = end.saturating_sub(frames(params.head_secs));
            }
            (start < end).then_some((start, end))
        })
        .collect()
}

fn union(ranges: impl Iterator<Item = (FrameIdx, FrameIdx)>) -> Vec<(FrameIdx, FrameIdx)> {
    let mut ranges: Vec<_> = ranges.filter(|&(s, e)| e > s).collect();
    ranges.sort();
    let mut merged: Vec<(FrameIdx, FrameIdx)> = Vec::new();
    for (start, end) in ranges {
        match merged.last_mut() {
            Some((_, last_end)) if start <= *last_end => *last_end = (*last_end).max(end),
            _ => merged.push((start, end)),
        }
    }
    merged
}

/// Both sorted and disjoint.
fn subtract(
    from: &[(FrameIdx, FrameIdx)],
    holes: &[(FrameIdx, FrameIdx)],
) -> Vec<(FrameIdx, FrameIdx)> {
    let mut out = Vec::new();
    for &(start, end) in from {
        let mut cursor = start;
        for &(hole_start, hole_end) in holes {
            if hole_end <= cursor || hole_start >= end {
                continue;
            }
            if hole_start > cursor {
                out.push((cursor, hole_start));
            }
            cursor = cursor.max(hole_end);
        }
        if cursor < end {
            out.push((cursor, end));
        }
    }
    out
}

#[cfg(test)]
#[path = "tests/silence.rs"]
mod tests;
