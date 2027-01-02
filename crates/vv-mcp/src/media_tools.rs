//! Tools that decode or encode media: they run on a worker thread over a
//! snapshot of the project, so the host keeps answering meanwhile.

use std::collections::HashMap;
use std::ops::{ControlFlow, Range};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock, RwLock, mpsc};

use serde_json::json;
use vv_core::edit::ClipRef;
use vv_core::{Clip, ClipSource, FrameIdx, MediaId, ProcessingPrecision, Project, TimelineId};
use vv_session::Session;
use vv_session::analysis::{FLOOR_DB, Level};
use vv_session::export::{ExportError, ExportSettings};
use vv_session::silence::{self, SilenceParams, StreamKey};
use vv_session::transcript::{self, Word};
use vv_session::word_cuts;

use crate::dispatch::{Dispatch, Pending, SessionStep};
use crate::ids;
use crate::progress::{Meter, Progress};
use crate::tools::*;

const MAX_WINDOWS: i64 = 20_000;
const DEFAULT_RENDER_WIDTH: u32 = 960;

fn fail(message: impl Into<String>) -> Dispatch {
    Dispatch::Handled(Err(ToolError(message.into())))
}

/// Runs `work` on its own thread; the result comes back through `Pending`.
fn on_worker(session: &Session, work: impl FnOnce() -> ToolResult + Send + 'static) -> Dispatch {
    let (tx, rx) = mpsc::channel();
    let waker = session.waker();
    std::thread::spawn(move || {
        let _ = tx.send(work());
        waker.wake();
    });
    Dispatch::Deferred(Pending::Worker(rx))
}

/// Analyzes the speech of `missing` on a thread of its own, then `finish`
/// runs on the session.
fn analyze_then(
    session: &Session,
    missing: Vec<silence::Need>,
    finish: SessionStep,
    progress: Progress,
) -> Dispatch {
    let (tx, rx) = mpsc::channel();
    let waker = session.waker();
    std::thread::spawn(move || {
        let total = missing.iter().map(|need| need.secs).sum();
        let mut meter = Meter::new(progress, total);
        let analyzed = missing.iter().try_for_each(|need| {
            silence::stream_speech(&need.path, need.key, |secs| report_speech(&mut meter, secs))
                .map(|_| meter.finish_stage(need.secs))
                .map_err(|e| ToolError(format!("{}: {e}", need.path.display())))
        });
        let _ = tx.send(analyzed.map(|()| finish));
        waker.wake();
    });
    Dispatch::Deferred(Pending::ThenSession(rx))
}

fn report_speech(meter: &mut Meter, secs: f64) -> ControlFlow<()> {
    meter.report(secs, || "Analyzing the speech".into())
}

fn report_transcript(meter: &mut Meter, progress: transcript::Progress) -> ControlFlow<()> {
    match progress {
        transcript::Progress::Downloading { bytes, total } => meter.report(0.0, || {
            let percent = bytes * 100 / total.max(1);
            format!("Downloading the transcription model: {percent}%")
        }),
        transcript::Progress::Transcribing { secs, .. } => {
            meter.report(secs, || "Transcribing".into())
        }
    }
}

fn media_secs(item: &vv_core::MediaItem) -> f64 {
    item.meta.duration_frames as f64 / item.meta.fps.as_f64()
}

/// Loading the model takes seconds and has no progress of its own.
fn report_loading(meter: &mut Meter, to_transcribe: f64) {
    if to_transcribe > 0.0 {
        let _ = meter.report(0.0, || "Loading the transcription model".into());
    }
}

/// The seconds of `range` still to transcribe.
fn missing_secs(
    key: StreamKey,
    engine: transcript::Engine,
    language: Option<&'static transcript::Language>,
    range: &Range<f64>,
) -> f64 {
    let cache = transcript::cached(key.0, key.1, engine, language);
    transcript::missing(&cache.spans, range.clone())
        .iter()
        .map(|(start, end)| end - start)
        .sum()
}

/// What analyzing the speech takes next to transcribing the same audio, about:
/// counted alike, a transcription would stand at half when nearly done.
const ANALYSIS_COST: f64 = 0.01;

/// The speech analysis still to do of a stream of `secs`, in seconds of
/// transcription.
fn analysis_cost(key: StreamKey, secs: f64) -> f64 {
    match silence::cached_speech(key) {
        Some(_) => 0.0,
        None => secs * ANALYSIS_COST,
    }
}

/// Runs `render` on the one compositor, set to `precision`: creating a GPU
/// device takes long, so it is not one per render nor per precision.
fn with_compositor<R>(
    precision: ProcessingPrecision,
    render: impl FnOnce(&vv_render::Compositor) -> R,
) -> R {
    static COMPOSITOR: OnceLock<RwLock<vv_render::Compositor>> = OnceLock::new();
    let lock = COMPOSITOR.get_or_init(|| {
        RwLock::new(vv_render::Compositor::new_headless_with_precision(
            precision,
        ))
    });
    loop {
        let compositor = lock.read().unwrap();
        if compositor.precision() == precision {
            return render(&compositor);
        }
        drop(compositor);
        lock.write().unwrap().set_precision(precision);
    }
}

fn export_error(e: ExportError) -> ToolError {
    ToolError(e.to_string())
}

pub fn encode_png(rgba: &[u8], (width, height): (u32, u32)) -> Result<Vec<u8>, ToolError> {
    let mut png = Vec::new();
    let mut encoder = png::Encoder::new(&mut png, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder
        .write_header()
        .and_then(|mut writer| writer.write_image_data(rgba))
        .map_err(|e| ToolError(format!("cannot encode the PNG: {e}")))?;
    Ok(png)
}

pub(crate) fn render_frame(session: &Session, args: RenderFrameArgs) -> Dispatch {
    let project = &session.project;
    let timeline = match ids::timeline_id(project, &args.timeline_id) {
        Ok(id) => id,
        Err(e) => return Dispatch::Handled(Err(e)),
    };
    let tl = &project.timelines[timeline];
    let length = tl.total_frames();
    if !(0..length).contains(&args.frame) {
        return fail(format!(
            "frame {} is outside the timeline, 0 to {}",
            args.frame,
            length - 1
        ));
    }
    let (full_width, full_height) = tl.resolution;
    let width = args
        .max_width
        .unwrap_or(DEFAULT_RENDER_WIDTH)
        .clamp(1, full_width);
    let height = ((full_height as u64 * width as u64) / full_width as u64).max(1) as u32;
    let snapshot = project.clone();
    let frame = args.frame;
    on_worker(session, move || {
        let rgba = with_compositor(snapshot.precision, |compositor| {
            vv_session::export::render_frame_rgba(
                &snapshot,
                timeline,
                frame,
                (width, height),
                compositor,
            )
        })
        .map_err(export_error)?;
        Ok(ToolOutput {
            value: json!({ "frame": frame, "width": width, "height": height }),
            image_png: Some(encode_png(&rgba, (width, height))?),
        })
    })
}

fn round_db(value: f32) -> f64 {
    (value as f64 * 10.0).round() / 10.0
}

fn levels_output(
    levels: Vec<Level>,
    fps: vv_core::Rational,
    start: i64,
    end: i64,
    window: i64,
) -> ToolOutput {
    ToolOutput::json(json!({
        "fps": crate::json::fps_json(fps),
        "start": start,
        "end": end,
        "window_frames": window,
        "floor_db": FLOOR_DB,
        "rms_db": levels.iter().map(|l| round_db(l.rms_db)).collect::<Vec<_>>(),
        "peak_db": levels.iter().map(|l| round_db(l.peak_db)).collect::<Vec<_>>(),
    }))
}

pub(crate) fn audio_levels(session: &Session, args: AudioLevelsArgs) -> Dispatch {
    let window = args.window.unwrap_or(1);
    if window < 1 {
        return fail("`window` must be at least one frame");
    }
    if args.start < 0 || args.end <= args.start {
        return fail(format!("empty range {}..{}", args.start, args.end));
    }
    let windows = (args.end - args.start + window - 1) / window;
    if windows > MAX_WINDOWS {
        return fail(format!(
            "{windows} windows asked, at most {MAX_WINDOWS}: use a larger `window` or a shorter range"
        ));
    }
    let project = &session.project;
    let (start, end) = (args.start, args.end);
    match (&args.media_id, &args.timeline_id) {
        (Some(media), None) => {
            let media = match ids::media_id(project, media) {
                Ok(id) => id,
                Err(e) => return Dispatch::Handled(Err(e)),
            };
            let item = &project.media_pool[media];
            if let Some(timeline) = item.compound {
                return fail(compound_media(timeline));
            }
            let stream = args.stream.unwrap_or(0);
            let streams = if item.meta.has_audio {
                item.meta.audio_stream_count()
            } else {
                0
            };
            if stream >= streams {
                return fail(format!("the media has {streams} audio streams"));
            }
            let (path, fps) = (item.path.clone(), item.meta.fps);
            on_worker(session, move || {
                vv_session::analysis::media_audio_levels(&path, stream, fps, start..end, window)
                    .map(|levels| levels_output(levels, fps, start, end, window))
                    .map_err(ToolError)
            })
        }
        (None, Some(timeline)) => {
            let timeline = match ids::timeline_id(project, timeline) {
                Ok(id) => id,
                Err(e) => return Dispatch::Handled(Err(e)),
            };
            if session.export_waits_for_scan(timeline, true) {
                return fail("plugins are being scanned, retry shortly");
            }
            let fps = project.timelines[timeline].fps;
            let snapshot = project.clone();
            on_worker(session, move || {
                vv_session::analysis::timeline_audio_levels(&snapshot, timeline, start..end, window)
                    .map(|levels| levels_output(levels, fps, start, end, window))
                    .map_err(export_error)
            })
        }
        _ => fail("pass either `media_id` or `timeline_id`"),
    }
}

pub(crate) fn measure_loudness(session: &Session, args: MeasureLoudnessArgs) -> Dispatch {
    let project = &session.project;
    let timeline = match ids::timeline_id(project, &args.timeline_id) {
        Ok(id) => id,
        Err(e) => return Dispatch::Handled(Err(e)),
    };
    let total = project.timelines[timeline].total_frames();
    let start = args.start.unwrap_or(0);
    let end = args.end.unwrap_or(total).min(total);
    if start < 0 || end <= start {
        return fail(format!("empty range {start}..{end}"));
    }
    if session.export_waits_for_scan(timeline, true) {
        return fail("plugins are being scanned, retry shortly");
    }
    let snapshot = project.clone();
    let revision = session.timeline_revision(timeline);
    on_worker(session, move || {
        let mut levels = vv_session::audio_render::LevelCache::on_disk();
        let reading = vv_session::analysis::timeline_loudness(
            &snapshot,
            timeline,
            None,
            start..end,
            &mut levels,
            |_| {},
        )
        .map_err(export_error)?
        .reading;
        let value = |level: f32| level.is_finite().then(|| round_db(level));
        Ok(ToolOutput::json(json!({
            "revision": revision,
            "start": start,
            "end": end,
            "integrated_lufs": value(reading.integrated),
            "max_momentary_lufs": value(reading.max_momentary),
            "max_short_term_lufs": value(reading.max_short_term),
            "true_peak_dbtp": value(reading.true_peak),
        })))
    })
}

pub(crate) fn transcribe(session: &Session, args: TranscribeArgs, progress: Progress) -> Dispatch {
    if args.pause.is_some_and(|pause| pause < 1) {
        return fail("`pause` must be at least one frame");
    }
    match (args.media_id.clone(), args.timeline_id.clone()) {
        (Some(media), None) => transcribe_media(session, media, args, progress),
        (None, Some(timeline)) => transcribe_timeline(session, timeline, args, progress),
        _ => fail("pass either `media_id` or `timeline_id`"),
    }
}

fn transcribe_media(
    session: &Session,
    media_id: String,
    args: TranscribeArgs,
    progress: Progress,
) -> Dispatch {
    let project = &session.project;
    let media = match ids::media_id(project, &media_id) {
        Ok(id) => id,
        Err(e) => return Dispatch::Handled(Err(e)),
    };
    if args.track.is_some() {
        return fail("`track` is for `timeline_id`");
    }
    let item = &project.media_pool[media];
    if let Some(timeline) = item.compound {
        return fail(compound_media(timeline));
    }
    let stream = args.stream.unwrap_or(0);
    let streams = item.meta.audio_stream_count();
    if stream >= streams {
        return fail(format!("the media has {streams} audio streams"));
    }
    let (start, end) = match frame_range(&args, item.meta.duration_frames) {
        Ok(range) => range,
        Err(e) => return fail(e),
    };
    let engine = vv_session::transcript::engine();
    let language = match transcript_language(engine, args.language.as_deref()) {
        Ok(language) => language,
        Err(e) => return fail(e),
    };
    let (path, hash, fps) = (item.path.clone(), item.content_hash, item.meta.fps);
    let pause = default_pause(&args, fps);
    let detail = args.detail;
    let stream_secs = media_secs(item);
    on_worker(session, move || {
        let rate = fps.as_f64();
        let range = start as f64 / rate..end as f64 / rate;
        let to_transcribe = missing_secs((hash, stream), engine, language, &range);
        let to_analyze = analysis_cost((hash, stream), stream_secs);
        let mut meter = Meter::new(progress, to_transcribe + to_analyze);
        report_loading(&mut meter, to_transcribe);
        let words = vv_session::transcript::media_transcript(
            &path,
            hash,
            stream,
            engine,
            language,
            range.clone(),
            |p| report_transcript(&mut meter, p),
        )
        .map_err(ToolError)?;
        meter.finish_stage(to_transcribe);
        // A failed speech analysis does not lose the transcript: the cached
        // words stand, unmarked. The analysis covers the whole stream:
        // unheard speech outside the asked range goes, as any other word
        // outside it would.
        let speech = silence::stream_speech(&path, (hash, stream), |secs| {
            report_speech(&mut meter, secs * ANALYSIS_COST)
        })
        .ok();
        let words = match speech {
            Some(speech) => silence::with_unheard_words(&words, &speech),
            None => words,
        };
        let spellings = plain_spellings(words.iter().map(|w| w.text.as_str()));
        let words: Vec<_> = words
            .into_iter()
            .zip(spellings)
            .filter(|(w, text)| !text.is_empty() && range.contains(&((w.start + w.end) / 2.0)))
            .map(|(w, text)| FrameWord {
                start: w.start * rate,
                end: w.end * rate,
                text,
                confidence: w.confidence,
                clip: None,
            })
            .collect();
        let mut value = json!({
            "media_id": media_id,
            "stream": stream,
            "language": language.map(|l| l.code),
            "fps": crate::json::fps_json(fps),
            "start": start,
            "end": end,
        });
        add_transcript(&mut value, &words, detail, pause);
        Ok(ToolOutput::json(value))
    })
}

fn transcribe_timeline(
    session: &Session,
    timeline_id: String,
    args: TranscribeArgs,
    progress: Progress,
) -> Dispatch {
    let project = &session.project;
    let timeline = match ids::timeline_id(project, &timeline_id) {
        Ok(id) => id,
        Err(e) => return Dispatch::Handled(Err(e)),
    };
    if args.stream.is_some() {
        return fail("`stream` is for `media_id`: each clip plays its own");
    }
    let tl = &project.timelines[timeline];
    let track = match &args.track {
        Some(name) => match ids::track_index(project, timeline, name) {
            Ok(t) if tl.tracks[t].kind == vv_core::TrackKind::Audio => t,
            Ok(_) => return fail("`track` must be an audio track (A1, A2, ...)"),
            Err(e) => return Dispatch::Handled(Err(e)),
        },
        None => match transcript::spoken_track(tl) {
            Some(t) => t,
            None => return fail("the timeline has no audio track"),
        },
    };
    let (start, end) = match frame_range(&args, tl.total_frames()) {
        Ok(range) => range,
        Err(e) => return fail(e),
    };
    let engine = transcript::engine();
    let language = match transcript_language(engine, args.language.as_deref()) {
        Ok(language) => language,
        Err(e) => return fail(e),
    };
    let fps = tl.fps;
    let pause = default_pause(&args, fps);
    let detail = args.detail;
    let track_name = crate::json::track_name(project, timeline, track);
    let revision = session.timeline_revision(timeline);
    let snapshot = project.clone();
    on_worker(session, move || {
        // Words are kept by their middle before being cut at the clip edges:
        // those cut there come whole only from a range wider than the window.
        let margin = (transcript::EDGE_WORD_SECS * fps.as_f64()).ceil() as i64;
        let needs = transcript::track_needs(&snapshot, timeline, track, start..end, margin);
        let to_analyze: HashMap<StreamKey, f64> = snapshot
            .media_pool
            .values()
            .flat_map(|item| {
                let secs = media_secs(item);
                (0..item.meta.audio_stream_count()).map(move |s| ((item.content_hash, s), secs))
            })
            .filter(|(key, _)| needs.iter().any(|n| n.key == *key))
            .map(|(key, secs)| (key, analysis_cost(key, secs)))
            .collect();
        let to_transcribe = transcript::missing_secs(&needs, engine, language);
        let mut meter = Meter::new(progress, to_transcribe + to_analyze.values().sum::<f64>());
        report_loading(&mut meter, to_transcribe);
        transcript::transcribe(&needs, engine, language, |p| {
            report_transcript(&mut meter, p)
        })
        .map_err(ToolError)?;
        meter.finish_stage(to_transcribe);
        // A failed speech analysis does not lose the transcript: the cached
        // words stand, unmarked.
        let streams: HashMap<StreamKey, (Vec<Word>, Option<Arc<silence::SpeechAnalysis>>)> = needs
            .iter()
            .map(|n| {
                let words = transcript::cached(n.key.0, n.key.1, engine, language).words;
                let speech = silence::stream_speech(&n.path, n.key, |secs| {
                    report_speech(&mut meter, secs * ANALYSIS_COST)
                })
                .ok();
                meter.finish_stage(to_analyze.get(&n.key).copied().unwrap_or(0.0));
                Ok((n.key, (words, speech)))
            })
            .collect::<Result<_, ToolError>>()?;
        let track_words = transcript::track_words(
            &snapshot,
            timeline,
            track,
            |key| streams.get(&key).map(|(words, _)| words.as_slice()),
            |key| streams.get(&key).and_then(|(_, speech)| speech.clone()),
        );
        let spellings = plain_spellings(track_words.iter().map(|w| w.text.as_str()));
        let words: Vec<_> = track_words
            .into_iter()
            .zip(spellings)
            .filter(|(w, text)| {
                !text.is_empty() && (start as f64..end as f64).contains(&((w.start + w.end) / 2.0))
            })
            .map(|(w, text)| FrameWord {
                start: w.start,
                end: w.end,
                text,
                confidence: w.confidence,
                clip: Some(w.clip),
            })
            .collect();
        let mut value = json!({
            "timeline_id": timeline_id,
            "track": track_name,
            "revision": revision,
            "language": language.map(|l| l.code),
            "fps": crate::json::fps_json(fps),
            "start": start,
            "end": end,
        });
        add_transcript(&mut value, &words, detail, pause);
        add_repeats(
            &mut value,
            words.iter().map(|w| (w.start, w.end, w.text.as_str())),
            fps.as_f64(),
        );
        Ok(ToolOutput::json(value))
    })
}

/// `repeats`: the words heard twice close together, as `[earlier, later,
/// text]` with `earlier` and `later` the `[s, e]` frames of each occurrence.
fn add_repeats<'a>(
    value: &mut serde_json::Value,
    words: impl IntoIterator<Item = (f64, f64, &'a str)>,
    fps: f64,
) {
    let frames = |(start, end): (f64, f64)| [start.floor() as i64, end.ceil() as i64];
    let repeats: Vec<_> = vv_session::repeats::find_repeats(words, fps)
        .into_iter()
        .map(|r| json!([frames(r.earlier), frames(r.later), r.text]))
        .collect();
    value["repeat_fields"] = json!(["earlier", "later", "text"]);
    value["repeats"] = repeats.into();
}

pub(crate) fn find_silences(
    session: &mut Session,
    args: FindSilencesArgs,
    progress: Progress,
) -> Dispatch {
    let (timeline, targets, params, engine, language) = match silence_request(session, &args) {
        Ok(request) => request,
        Err(e) => return Dispatch::Handled(Err(e)),
    };
    let revision = session.timeline_revision(timeline);
    let epoch = session.epoch();
    let missing = silence::missing_streams(&session.project, timeline, &targets);
    let apply = args.apply;
    let finish: SessionStep = Box::new(move |session| {
        // The targets and the ranges are of the timeline as it was read.
        if session.epoch() != epoch || session.timeline_revision(timeline) != revision {
            return Err(ToolError(
                "the timeline changed while its audio was analyzed: call again, \
                 the analysis is kept and answers at once"
                    .into(),
            ));
        }
        silence_result(
            session,
            args.timeline_id,
            timeline,
            &targets,
            &params,
            engine,
            language,
            apply,
        )
    });
    if missing.is_empty() {
        return Dispatch::Handled(finish(session));
    }
    analyze_then(session, missing, finish, progress)
}

/// What `silence_request` resolved: the timeline, the clips to analyze, the
/// parameters, and the engine and language whose transcript cache protects
/// the words.
type SilenceRequest = (
    TimelineId,
    Vec<ClipRef>,
    SilenceParams,
    transcript::Engine,
    Option<&'static vv_session::transcript::Language>,
);

fn silence_request(
    session: &Session,
    args: &FindSilencesArgs,
) -> Result<SilenceRequest, ToolError> {
    let project = &session.project;
    let timeline = ids::timeline_id(project, &args.timeline_id)?;
    ids::check_revision(session, timeline, args.if_revision.as_deref())?;
    let defaults = SilenceParams::default();
    let params = SilenceParams {
        threshold: args.threshold.unwrap_or(defaults.threshold),
        min_silence_secs: args.min_silence_secs.unwrap_or(defaults.min_silence_secs),
        head_secs: args.head_secs.unwrap_or(defaults.head_secs),
        tail_secs: args.tail_secs.unwrap_or(defaults.tail_secs),
    };
    if !(params.threshold > 0.0 && params.threshold < 1.0) {
        return Err(ToolError("`threshold` must be between 0 and 1".into()));
    }
    for (name, secs) in [
        ("min_silence_secs", params.min_silence_secs),
        ("head_secs", params.head_secs),
        ("tail_secs", params.tail_secs),
    ] {
        if !(secs.is_finite() && secs >= 0.0) {
            return Err(ToolError(format!("`{name}` must be 0 or more")));
        }
    }
    let tl = &project.timelines[timeline];
    let targets = match (&args.track, &args.clip_ids) {
        (Some(_), Some(_)) => {
            return Err(ToolError("pass either `track` or `clip_ids`".into()));
        }
        (None, Some(clip_ids)) => silence::audio_targets(
            project,
            timeline,
            &ids::clip_refs(project, timeline, clip_ids)?,
        ),
        // Only that track: speech on a linked one would hide its pauses.
        (track, None) => {
            let track = match track {
                Some(name) => {
                    let t = ids::track_index(project, timeline, name)?;
                    if tl.tracks[t].kind != vv_core::TrackKind::Audio {
                        return Err(ToolError(
                            "`track` must be an audio track (A1, A2, ...)".into(),
                        ));
                    }
                    t
                }
                None => vv_session::transcript::spoken_track(tl)
                    .ok_or_else(|| ToolError("the timeline has no audio track".into()))?,
            };
            vv_session::transcript::media_clips(tl, track)
                .map(|(c, _)| (track, c.id))
                .collect()
        }
    };
    if targets.is_empty() {
        return Err(ToolError("no audio clip of a media file to analyze".into()));
    }
    // The transcript whose words protect the cuts, read leniently:
    // find_silences works on an untranscribed timeline too.
    let engine = transcript::engine();
    let language =
        optional_transcript_language(engine, args.language.as_deref()).map_err(ToolError)?;
    Ok((timeline, targets, params, engine, language))
}

fn silence_result(
    session: &mut Session,
    timeline_id: String,
    timeline: TimelineId,
    targets: &[ClipRef],
    params: &SilenceParams,
    engine: transcript::Engine,
    language: Option<&'static vv_session::transcript::Language>,
    apply: bool,
) -> ToolResult {
    let transcripts = transcript_words(&session.project, timeline, targets, engine, language);
    let ranges = silence::target_cuts(&session.project, timeline, targets, params, |key| {
        transcripts.get(&key).map(|cache| silence::Transcript {
            words: &cache.words,
            spans: &cache.spans,
        })
    })
    .ok_or_else(|| ToolError("the audio analysis was lost".into()))?;
    let removed: FrameIdx = ranges.iter().map(|&(s, e)| e - s).sum();
    let mut value = json!({
        "timeline_id": timeline_id,
        "fps": crate::json::fps_json(session.project.timelines[timeline].fps),
        "params": {
            "threshold": params.threshold,
            "min_silence_secs": params.min_silence_secs,
            "head_secs": params.head_secs,
            "tail_secs": params.tail_secs,
        },
        "ranges": ranges.iter().map(|&(s, e)| [s, e]).collect::<Vec<_>>(),
        "total_frames": removed,
        "applied": false,
    });
    if !apply || ranges.is_empty() {
        value["revision"] = json!(session.timeline_revision(timeline));
        return Ok(ToolOutput::json(value));
    }
    crate::edit_tools::one_step(
        session,
        timeline,
        Some(vv_core::CommandLabel::RemoveSilences),
        |s| {
            vv_core::edit::delete_ranges(
                &mut s.project,
                &mut s.history,
                timeline,
                &ranges,
                &vv_core::edit::RangeDelete::Ripple,
            );
            value["applied"] = json!(true);
            value["timeline"] = crate::json::timeline_json(s, timeline);
            Ok(value)
        },
    )
}

/// The cached transcripts of the target streams, for the streams `engine`
/// has transcribed something of: find_silences never
/// transcribes on its own, and a stream with nothing cached cuts as the
/// analysis alone says.
fn transcript_words(
    project: &Project,
    timeline: TimelineId,
    targets: &[ClipRef],
    engine: transcript::Engine,
    language: Option<&'static vv_session::transcript::Language>,
) -> HashMap<StreamKey, transcript::Cache> {
    let tl = &project.timelines[timeline];
    let mut words = HashMap::new();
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
        let cache = transcript::cached(key.0, key.1, engine, language);
        if !cache.words.is_empty() || !cache.spans.is_empty() {
            words.insert(key, cache);
        }
    }
    words
}

fn compound_media(timeline: TimelineId) -> String {
    format!(
        "that media is timeline {}: pass `timeline_id` {0}",
        ids::key_to_string(timeline)
    )
}

pub(crate) fn cut_words(session: &mut Session, args: CutWordsArgs, progress: Progress) -> Dispatch {
    let request = match cut_words_request(session, &args) {
        Ok(request) => request,
        Err(e) => return Dispatch::Handled(Err(e)),
    };
    let revision = session.timeline_revision(request.timeline);
    let epoch = session.epoch();
    let missing = missing_cut_speech(&session.project, request.timeline, request.track);
    let finish: SessionStep = Box::new(move |session| {
        // The items and the cuts are of the timeline as it was read.
        if session.epoch() != epoch || session.timeline_revision(request.timeline) != revision {
            return Err(ToolError(
                "the timeline changed while its audio was analyzed: call again, \
                 the analysis is kept and answers at once"
                    .into(),
            ));
        }
        cut_words_result(session, &request)
    });
    if missing.is_empty() {
        return Dispatch::Handled(finish(session));
    }
    analyze_then(session, missing, finish, progress)
}

/// What `cut_words` resolved from its arguments, before the audio analysis.
struct CutWordsRequest {
    timeline: TimelineId,
    track: usize,
    engine: transcript::Engine,
    /// The language the transcript cache is read under: the one `transcribe`
    /// was called with, as there.
    language: Option<&'static vv_session::transcript::Language>,
    remove: Vec<[i64; 2]>,
    max_pause: f64,
}

fn cut_words_request(session: &Session, args: &CutWordsArgs) -> Result<CutWordsRequest, ToolError> {
    let project = &session.project;
    let timeline = ids::timeline_id(project, &args.timeline_id)?;
    ids::check_revision(session, timeline, args.if_revision.as_deref())?;
    let tl = &project.timelines[timeline];
    let track = match &args.track {
        Some(name) => {
            let t = ids::track_index(project, timeline, name)?;
            if tl.tracks[t].kind != vv_core::TrackKind::Audio {
                return Err(ToolError(
                    "`track` must be an audio track (A1, A2, ...)".into(),
                ));
            }
            t
        }
        None => transcript::spoken_track(tl)
            .ok_or_else(|| ToolError("the timeline has no audio track".into()))?,
    };
    let max_pause = args.max_pause.unwrap_or(word_cuts::DEFAULT_MAX_PAUSE_SECS);
    if !(max_pause.is_finite() && max_pause > 0.0) {
        return Err(ToolError("`max_pause` must be more than 0".into()));
    }
    for &[s, e] in &args.remove {
        if s < 0 || e <= s {
            return Err(ToolError(format!("invalid range [{s}, {e})")));
        }
    }
    let clips = cuttable_clips(project, timeline, track);
    if clips.is_empty() {
        return Err(ToolError("no audio clip of a media file to analyze".into()));
    }
    // The items to drop come from the transcript: cut_words transcribes
    // nothing itself. The language is the one `transcribe` was called with,
    // as there: its cache is the one read.
    let engine = transcript::engine();
    let language = match transcript_language(engine, args.language.as_deref()) {
        Ok(language) => language,
        Err(e) => return Err(ToolError(e)),
    };
    let fps = tl.fps.as_f64();
    for (clip, media) in &clips {
        let item = &project.media_pool[*media];
        let key = (item.content_hash, clip.audio_stream_index);
        let cache = transcript::cached(key.0, key.1, engine, language);
        let played = clip.media_secs_at(clip.timeline_start, fps)
            ..clip.media_secs_at(clip.timeline_end(), fps);
        if !transcript::missing(&cache.spans, played).is_empty() {
            return Err(ToolError("transcribe the timeline first".into()));
        }
    }
    Ok(CutWordsRequest {
        timeline,
        track,
        engine,
        language,
        remove: args.remove.clone(),
        max_pause,
    })
}

/// The media clips of `track` whose words and levels `cut_words` works
/// from: not compound (no transcript of their own), not frozen or disabled.
fn cuttable_clips(project: &Project, timeline: TimelineId, track: usize) -> Vec<(&Clip, MediaId)> {
    let tl = &project.timelines[timeline];
    transcript::media_clips(tl, track)
        .filter(|(clip, media)| {
            project
                .media_pool
                .get(*media)
                .is_some_and(|item| item.compound.is_none())
                && clip.freeze.is_none()
                && !clip.disabled
        })
        .collect()
}

/// The streams of the track's clips whose speech analysis is missing: the
/// cut edges are placed by their levels.
fn missing_cut_speech(project: &Project, timeline: TimelineId, track: usize) -> Vec<silence::Need> {
    let mut missing: Vec<silence::Need> = Vec::new();
    for (clip, media) in cuttable_clips(project, timeline, track) {
        let item = &project.media_pool[media];
        let key = (item.content_hash, clip.audio_stream_index);
        if silence::cached_speech(key).is_none() && !missing.iter().any(|m| m.key == key) {
            missing.push(silence::Need {
                key,
                path: item.path.clone(),
                secs: item.meta.duration_frames as f64 / item.meta.fps.as_f64(),
            });
        }
    }
    missing
}

fn cut_words_result(session: &mut Session, request: &CutWordsRequest) -> ToolResult {
    let project = &session.project;
    let tl = &project.timelines[request.timeline];
    let fps = tl.fps.as_f64();
    let length = tl.total_frames();
    let clips = cuttable_clips(project, request.timeline, request.track);
    let mut words_map: HashMap<StreamKey, Vec<Word>> = HashMap::new();
    let mut speech_map: HashMap<StreamKey, Arc<silence::SpeechAnalysis>> = HashMap::new();
    let mut geometry: Vec<(FrameIdx, FrameIdx, f64, f64, StreamKey)> = Vec::new();
    for (clip, media) in &clips {
        let item = &project.media_pool[*media];
        let key = (item.content_hash, clip.audio_stream_index);
        let Some(speech) = silence::cached_speech(key) else {
            return Err(ToolError("the audio analysis was lost".into()));
        };
        speech_map.insert(key, speech);
        words_map.entry(key).or_insert_with(|| {
            transcript::cached(key.0, key.1, request.engine, request.language).words
        });
        geometry.push((
            clip.timeline_start,
            clip.timeline_end(),
            clip.media_secs_at(clip.timeline_start, fps),
            fps / clip.speed().as_f64(),
            key,
        ));
    }
    let clips_audio: Vec<word_cuts::ClipAudio> = geometry
        .iter()
        .map(
            |&(span_start, span_end, media_at_start, frames_per_media_sec, key)| {
                word_cuts::ClipAudio {
                    span: (span_start, span_end),
                    media_at_start,
                    frames_per_media_sec,
                    levels_db: &speech_map[&key].levels_db,
                    speech_probs: &speech_map[&key].probabilities,
                    crossing_rates: &speech_map[&key].crossing_rates,
                }
            },
        )
        .collect();
    let mut items = transcript::track_words(
        project,
        request.timeline,
        request.track,
        |key| words_map.get(&key).map(Vec::as_slice),
        |key| speech_map.get(&key).cloned(),
    );
    // `dropped` and `not_removed` name the items as `transcribe` spelt them.
    let spellings = plain_spellings(items.iter().map(|w| w.text.as_str()));
    for (item, text) in items.iter_mut().zip(spellings) {
        if !text.is_empty() {
            item.text = text;
        }
    }
    if word_cuts::remove_covers_all(&items, &request.remove) {
        return Err(ToolError(
            "nothing would be kept: use delete_ranges to remove everything".into(),
        ));
    }
    let plan = word_cuts::plan_word_cuts(
        &items,
        &request.remove,
        request.max_pause,
        fps,
        length,
        &clips_audio,
    );
    let mut value = json!({
        "removed": plan.cuts.iter().map(|&(s, e)| [s, e]).collect::<Vec<_>>(),
        "dropped": plan.dropped,
        "kept_pause_secs": request.max_pause,
    });
    if !plan.not_removed.is_empty() {
        value["not_removed"] = json!(plan.not_removed);
    }
    if plan.cuts.is_empty() {
        add_repeats(
            &mut value,
            items.iter().map(|w| (w.start, w.end, w.text.as_str())),
            fps,
        );
        value["revision"] = json!(session.timeline_revision(request.timeline));
        return Ok(ToolOutput::json(value));
    }
    crate::edit_tools::one_step(
        session,
        request.timeline,
        Some(vv_core::CommandLabel::CutWords),
        |s| {
            vv_core::edit::delete_ranges(
                &mut s.project,
                &mut s.history,
                request.timeline,
                &plan.cuts,
                &vv_core::edit::RangeDelete::Ripple,
            );
            value["timeline"] = crate::json::timeline_json(s, request.timeline);
            // The words left, read again: the cuts moved them.
            let left = transcript::track_words(
                &s.project,
                request.timeline,
                request.track,
                |key| words_map.get(&key).map(Vec::as_slice),
                |key| speech_map.get(&key).cloned(),
            );
            let spellings = plain_spellings(left.iter().map(|w| w.text.as_str()));
            add_repeats(
                &mut value,
                left.iter()
                    .zip(&spellings)
                    .filter(|(_, text)| !text.is_empty())
                    .map(|(w, text)| (w.start, w.end, text.as_str())),
                fps,
            );
            Ok(value)
        },
    )
}

/// `[start, end)` asked, default `[0, length)`, clamped to it.
fn frame_range(args: &TranscribeArgs, length: i64) -> Result<(i64, i64), String> {
    let start = args.start.unwrap_or(0).max(0);
    let end = args.end.unwrap_or(length).min(length);
    if start < end {
        Ok((start, end))
    } else {
        Err(format!("empty range {start}..{end}"))
    }
}

fn default_pause(args: &TranscribeArgs, fps: vv_core::Rational) -> i64 {
    args.pause
        .unwrap_or_else(|| (fps.as_f64() / 2.0).round() as i64)
}

/// Punctuation the speech engine guesses at pauses, not heard: a small
/// model reading it takes every pause for a sentence end.
const GUESSED_PUNCTUATION: &[char] = &['.', ',', ';', ':', '!', '?', '…'];
const SENTENCE_END: &[char] = &['.', '!', '?', '…'];

/// The words as `transcribe` returns them, one per text, in order: without
/// the guessed punctuation at their ends, and lowercase where the capital
/// only followed a guessed sentence end (Titlecase words only, so acronyms
/// and names like "OpenTofu" stay). Empty where nothing is left. "[?]" is
/// ours, not the engine's: kept, and transparent to the sentence ends.
fn plain_spellings<'a>(texts: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut after_sentence_end = true;
    texts
        .into_iter()
        .map(|text| {
            if text == "[?]" {
                return text.to_owned();
            }
            let word = text.trim_matches(GUESSED_PUNCTUATION);
            let stripped_end = &text[text.trim_end_matches(GUESSED_PUNCTUATION).len()..];
            let ends_sentence = stripped_end.contains(SENTENCE_END);
            let spelling = if after_sentence_end && is_titlecase(word) {
                let mut chars = word.chars();
                chars
                    .next()
                    .into_iter()
                    .flat_map(char::to_lowercase)
                    .chain(chars)
                    .collect()
            } else {
                word.to_owned()
            };
            after_sentence_end = if word.is_empty() {
                after_sentence_end || ends_sentence
            } else {
                ends_sentence
            };
            spelling
        })
        .collect()
}

fn is_titlecase(word: &str) -> bool {
    let mut chars = word.chars();
    chars.next().is_some_and(char::is_uppercase) && chars.all(|c| !c.is_uppercase())
}

/// A word in fractional frames of what was transcribed.
struct FrameWord {
    start: f64,
    end: f64,
    text: String,
    confidence: f32,
    /// The timeline clip playing it: a cut ends a phrase, since an edited
    /// timeline has few pauses left.
    clip: Option<vv_core::ClipId>,
}

fn add_transcript(
    value: &mut serde_json::Value,
    words: &[FrameWord],
    detail: Option<TranscriptDetail>,
    pause: i64,
) {
    let detail = detail.unwrap_or(TranscriptDetail::Phrases);
    let (key, fields, items) = transcript_items(words, detail, pause);
    value["fields"] = json!(fields);
    value[key] = items.into();
}

/// The result's list key, the names of its tuple slots, and the tuples.
fn transcript_items(
    words: &[FrameWord],
    detail: TranscriptDetail,
    pause: i64,
) -> (
    &'static str,
    &'static [&'static str],
    Vec<serde_json::Value>,
) {
    let frames = |w: &FrameWord| (w.start.floor() as i64, w.end.ceil() as i64);
    match detail {
        TranscriptDetail::Phrases => {
            // Measured before rounding: frames rounded outwards shrink pauses.
            let pause = pause as f64;
            let mut phrases: Vec<(i64, i64, String)> = Vec::new();
            let mut last: Option<&FrameWord> = None;
            for word in words {
                let (s, e) = frames(word);
                let joined =
                    last.is_some_and(|l| word.start - l.end < pause && word.clip == l.clip);
                match phrases.last_mut() {
                    Some(last) if joined => {
                        last.1 = e;
                        last.2.push(' ');
                        last.2.push_str(&word.text);
                    }
                    _ => phrases.push((s, e, word.text.clone())),
                }
                last = Some(word);
            }
            let items = phrases.into_iter().map(|(s, e, text)| json!([s, e, text]));
            ("phrases", &["s", "e", "text"], items.collect())
        }
        TranscriptDetail::Words => {
            let items = words.iter().map(|w| {
                let (s, e) = frames(w);
                json!([s, e, w.text])
            });
            ("words", &["s", "e", "w"], items.collect())
        }
        TranscriptDetail::Full => {
            let items = words.iter().map(|w| {
                let (s, e) = frames(w);
                json!([s, e, w.text, (w.confidence * 100.0).round() as u8])
            });
            ("words", &["s", "e", "w", "c"], items.collect())
        }
    }
}

/// The language to transcribe in: the one asked for, or the default. `None`
/// for the Parakeet engine, which detects the language itself and so takes
/// no language, asked or not.
fn transcript_language(
    engine: vv_session::transcript::Engine,
    code: Option<&str>,
) -> Result<Option<&'static vv_session::transcript::Language>, String> {
    use vv_session::transcript::{Engine, default_language, language};
    if engine == Engine::Parakeet {
        return Ok(None);
    }
    match code {
        Some(code) => language(code)
            .map(Some)
            .ok_or_else(|| format!("no model for `{code}`: pass one of {}", language_codes())),
        None => default_language().map(Some).ok_or_else(|| {
            format!(
                "no transcription language is installed: pass `language` (one of {}) to \
                 download it (1.2 GB), or install one in Venturi's settings",
                language_codes()
            )
        }),
    }
}

/// As `transcript_language`, but no language installed is not an error:
/// `find_silences` reads the default's cache when there is one and works
/// untranscribed when there is none.
fn optional_transcript_language(
    engine: vv_session::transcript::Engine,
    code: Option<&str>,
) -> Result<Option<&'static vv_session::transcript::Language>, String> {
    use vv_session::transcript::{Engine, default_language, language};
    if engine == Engine::Parakeet {
        return Ok(None);
    }
    match code {
        Some(code) => language(code)
            .map(Some)
            .ok_or_else(|| format!("no model for `{code}`: pass one of {}", language_codes())),
        None => Ok(default_language()),
    }
}

fn language_codes() -> String {
    use vv_session::transcript::LANGUAGES;
    LANGUAGES
        .iter()
        .map(|l| l.code)
        .collect::<Vec<_>>()
        .join(", ")
}

fn export_range(
    project: &Project,
    timeline: TimelineId,
    range: Option<[i64; 2]>,
) -> Result<std::ops::Range<FrameIdx>, ToolError> {
    let length = project.timelines[timeline].total_frames();
    let [start, end] = range.unwrap_or([0, length]);
    if start < 0 || end <= start || end > length {
        return Err(ToolError(format!(
            "range [{start}, {end}) is not inside the timeline, [0, {length})"
        )));
    }
    Ok(start..end)
}

pub(crate) fn export(session: &mut Session, args: ExportArgs) -> ToolResult {
    let timeline = ids::timeline_id(&session.project, &args.timeline_id)?;
    let range = export_range(&session.project, timeline, args.range)?;
    let path = PathBuf::from(&args.path);
    if path.file_name().is_none() || path.is_dir() {
        return Err(ToolError(format!("{} is not a file path", args.path)));
    }
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty())
        && !parent.is_dir()
    {
        return Err(ToolError(format!(
            "folder {} does not exist",
            parent.display()
        )));
    }
    let scale = args.scale_percent.unwrap_or(100);
    if !(1..=100).contains(&scale) {
        return Err(ToolError("scale_percent goes from 1 to 100".into()));
    }
    let mut settings = ExportSettings::preferred(path);
    settings.scale_percent = scale;
    if !args.audio {
        settings.audio = None;
    }
    if session.export_waits_for_scan(timeline, settings.audio.is_some()) {
        return Err(ToolError("plugins are being scanned, retry shortly".into()));
    }
    let total = range.end - range.start;
    let (job, _) = session
        .export(timeline, settings, range)
        .ok_or_else(|| ToolError("another export is running".into()))?;
    Ok(ToolOutput::json(json!({
        "job_id": job.to_string(),
        "total_frames": total,
    })))
}

fn job_id(args: &JobArgs) -> Result<vv_session::JobId, ToolError> {
    args.job_id
        .trim()
        .parse()
        .map_err(|_| ToolError(format!("malformed job id \"{}\"", args.job_id)))
}

pub(crate) fn export_status(session: &Session, args: JobArgs) -> ToolResult {
    let job = job_id(&args)?;
    let progress = session
        .export_progress(job)
        .ok_or_else(|| ToolError(format!("no export \"{}\"", args.job_id)))?;
    let p = progress.lock().unwrap();
    let state = match (&p.error, p.done) {
        (Some(ExportError::Cancelled), _) => "cancelled",
        (Some(_), _) => "failed",
        (None, true) => "done",
        (None, false) => "running",
    };
    Ok(ToolOutput::json(json!({
        "state": state,
        "current_frame": p.current_frame,
        "total_frames": p.total_frames,
        "elapsed_secs": p.elapsed.as_secs_f64(),
        "fps": p.fps(),
        "stage_fps": {
            "decode": p.decode.fps(),
            "compose": p.compose.fps(),
            "encode": p.encode.fps(),
        },
        "stage_copy_share": {
            "decode": p.decode.copy_share(),
            "compose": p.compose.copy_share(),
            "encode": p.encode.copy_share(),
        },
        "error": p.error.as_ref().map(ToString::to_string),
    })))
}

pub(crate) fn cancel_export(session: &Session, args: JobArgs) -> ToolResult {
    let job = job_id(&args)?;
    if !session.cancel_export(job) {
        return Err(ToolError(format!(
            "export \"{}\" is not running",
            args.job_id
        )));
    }
    Ok(ToolOutput::json(json!({ "cancelling": args.job_id })))
}

#[cfg(test)]
#[path = "tests/media_tools.rs"]
mod tests;
