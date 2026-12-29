use super::*;
use crate::dispatch::tests::{create, error, import, ok, run_deferred, test_dir};
use crate::{ToolCall, dispatch};
use serde_json::Value;
use std::path::Path;

/// 2 s at 25 fps, 64x48, whose luma is 5 x the frame number.
fn numbered_frames(dir: &Path) -> std::path::PathBuf {
    let path = dir.join("numbered.mp4");
    vv_media::test_support::ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "color=c=black:s=64x48:r=25:d=2,format=yuv420p,geq=lum='N*5':cb=128:cr=128",
            "-c:v",
            "libx264",
            "-qp",
            "0",
            "-pix_fmt",
            "yuv420p",
        ],
        &path,
    );
    path
}

/// 1 s of silence, then 1 s of tone.
fn silence_then_tone(dir: &Path) -> std::path::PathBuf {
    let path = dir.join("speech.wav");
    vv_media::test_support::ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "anullsrc=r=48000:cl=mono:d=1",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000:duration=1",
            "-filter_complex",
            "[0][1]concat=n=2:v=0:a=1",
        ],
        &path,
    );
    path
}

fn media_id(value: &Value) -> String {
    value["media"][0]["id"].as_str().unwrap().to_owned()
}

fn timeline_from(session: &mut Session, media: &str) -> String {
    let mut args = create("T");
    args.from_media = Some(media.into());
    ok(session, ToolCall::CreateTimeline(args))["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn insert(session: &mut Session, timeline: &str, media: &str, source_in: i64) {
    ok(
        session,
        ToolCall::InsertClip(InsertClipArgs {
            timeline_id: timeline.into(),
            if_revision: None,
            media_id: media.into(),
            at: 0,
            source_in: Some(source_in),
            source_out: None,
            video_track: None,
            audio_track: None,
            video: true,
            audio: true,
        }),
    );
}

fn decode_png(png: &[u8]) -> (u32, u32, Vec<u8>) {
    let mut reader = png::Decoder::new(std::io::Cursor::new(png))
        .read_info()
        .unwrap();
    let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut pixels).unwrap();
    (info.width, info.height, pixels)
}

#[test]
fn render_frame_shows_exactly_the_asked_frame() {
    let dir = test_dir("render-frame");
    let path = numbered_frames(&dir);
    let mut session = Session::default();
    let media = media_id(&import(&mut session, &[&path]));
    let timeline = timeline_from(&mut session, &media);
    insert(&mut session, &timeline, &media, 3);

    let render = |frame| {
        ToolCall::RenderFrame(RenderFrameArgs {
            timeline_id: timeline.clone(),
            frame,
            max_width: Some(32),
        })
    };
    let output = run_deferred(&mut session, render(10)).unwrap();

    assert_eq!(output.value["width"], 32);
    assert_eq!(output.value["height"], 24);
    let (width, height, pixels) = decode_png(&output.image_png.unwrap());
    assert_eq!((width, height), (32, 24));
    // Timeline frame 10 = source frame 13: luma 65, limited range → ~57 RGB.
    let center = ((12 * 32 + 16) * 4) as usize;
    let red = pixels[center] as i32;
    assert!((red - 57).abs() <= 3, "red={red}");

    let length = session
        .project
        .timelines
        .values()
        .next()
        .unwrap()
        .total_frames();
    assert!(error(&mut session, render(length)).starts_with(&format!("frame {length} is outside")));
}

#[test]
fn audio_levels_of_a_media_and_of_the_timeline() {
    let dir = test_dir("audio-levels");
    let path = silence_then_tone(&dir);
    let mut session = Session::default();
    let media = media_id(&import(&mut session, &[&path]));
    let fps = session.project.media_pool.values().next().unwrap().meta.fps;
    let second = fps.as_f64().round() as i64;

    let levels = |media_id: Option<String>, timeline_id: Option<String>, window| {
        ToolCall::GetAudioLevels(AudioLevelsArgs {
            media_id,
            stream: None,
            timeline_id,
            start: 0,
            end: 2 * second,
            window,
        })
    };
    let result = run_deferred(
        &mut session,
        levels(Some(media.clone()), None, Some(second)),
    )
    .unwrap()
    .value;
    let rms: Vec<f64> = result["rms_db"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_f64().unwrap())
        .collect();
    assert_eq!(rms.len(), 2);
    assert_eq!(rms[0], -120.0);
    assert!(rms[1] > -30.0, "{rms:?}");

    let timeline = timeline_from(&mut session, &media);
    insert(&mut session, &timeline, &media, 0);
    let mixed = run_deferred(
        &mut session,
        levels(None, Some(timeline.clone()), Some(second)),
    )
    .unwrap()
    .value;
    assert_eq!(mixed["rms_db"][0], -120.0);
    assert!(mixed["rms_db"][1].as_f64().unwrap() > -30.0);

    assert_eq!(
        error(
            &mut session,
            levels(Some(media.clone()), Some(timeline), None)
        ),
        "pass either `media_id` or `timeline_id`"
    );
    let mut too_many = AudioLevelsArgs {
        media_id: Some(media),
        stream: None,
        timeline_id: None,
        start: 0,
        end: 30_000,
        window: Some(1),
    };
    assert!(
        error(&mut session, ToolCall::GetAudioLevels(too_many.clone())).contains("at most 20000")
    );
    too_many.stream = Some(1);
    too_many.end = 10;
    assert_eq!(
        error(&mut session, ToolCall::GetAudioLevels(too_many)),
        "the media has 1 audio streams"
    );
}

#[test]
fn the_loudness_of_a_timeline_is_of_its_sound_and_null_for_its_silence() {
    let dir = test_dir("loudness");
    let path = silence_then_tone(&dir);
    let mut session = Session::default();
    let media = media_id(&import(&mut session, &[&path]));
    let fps = session.project.media_pool.values().next().unwrap().meta.fps;
    let second = fps.as_f64().round() as i64;
    let timeline = timeline_from(&mut session, &media);
    insert(&mut session, &timeline, &media, 0);
    let measure = |start, end| {
        ToolCall::MeasureLoudness(MeasureLoudnessArgs {
            timeline_id: timeline.clone(),
            start,
            end,
        })
    };

    let whole = run_deferred(&mut session, measure(None, None))
        .unwrap()
        .value;
    let integrated = whole["integrated_lufs"].as_f64().unwrap();
    assert!((-40.0..0.0).contains(&integrated), "{whole}");
    assert!(whole["revision"].is_string());
    assert!(whole["true_peak_dbtp"].as_f64().unwrap() > integrated);
    let silence = run_deferred(&mut session, measure(None, Some(second / 2)))
        .unwrap()
        .value;
    assert!(silence["integrated_lufs"].is_null(), "{silence}");
    assert!(error(&mut session, measure(Some(5), Some(5))).contains("empty range"));
}

#[test]
fn timeline_audio_levels_wait_for_the_plugin_scan() {
    let dir = test_dir("levels-scan");
    let path = silence_then_tone(&dir);
    let mut session = Session::default();
    let media = media_id(&import(&mut session, &[&path]));
    let timeline = timeline_from(&mut session, &media);
    insert(&mut session, &timeline, &media, 0);
    let id = ids::timeline_id(&session.project, &timeline).unwrap();
    let mut effect = vv_core::AudioEffect::new(vv_core::AudioEffectKind::Vst3(
        vv_plugin::testing::fixture_effect_of("0123456789ABCDEF0123456789ABCDEF", &[]),
    ));
    effect.enabled = true;
    session.project.timelines[id].master.effects.push(effect);
    let fps = session.project.timelines[id].fps.as_f64().round() as i64;
    let levels = || {
        ToolCall::GetAudioLevels(AudioLevelsArgs {
            media_id: None,
            stream: None,
            timeline_id: Some(timeline.clone()),
            start: 0,
            end: 2 * fps,
            window: Some(fps),
        })
    };

    vv_plugin::set_scanning(true);
    let Dispatch::Handled(refused) = dispatch(&mut session, levels(), Progress::default()) else {
        panic!("levels must be refused before rendering");
    };
    assert_eq!(
        refused.unwrap_err().0,
        "plugins are being scanned, retry shortly"
    );
    vv_plugin::set_scanning(false);
    let result = run_deferred(&mut session, levels()).unwrap().value;
    assert_eq!(result["rms_db"].as_array().unwrap().len(), 2);
}

#[test]
fn export_runs_in_the_background_and_reports_its_state() {
    let dir = test_dir("export");
    let mut session = Session::default();
    let timeline = ok(&mut session, ToolCall::CreateTimeline(create("T")))["id"]
        .as_str()
        .unwrap()
        .to_owned();
    ok(
        &mut session,
        ToolCall::AddSolidColor(AddSolidColorArgs {
            timeline_id: timeline.clone(),
            if_revision: None,
            at: 0,
            duration: Some(10),
            track: None,
            color: None,
        }),
    );
    let export = |path: std::path::PathBuf| {
        ToolCall::Export(ExportArgs {
            timeline_id: timeline.clone(),
            path: path.display().to_string(),
            range: None,
            scale_percent: Some(10),
            audio: false,
        })
    };
    assert!(error(&mut session, export(dir.join("nope/out.mp4"))).starts_with("folder "));

    let output = dir.join("out.mp4");
    let started = ok(&mut session, export(output.clone()));
    assert_eq!(started["total_frames"], 10);
    let job = JobArgs {
        job_id: started["job_id"].as_str().unwrap().into(),
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let status = loop {
        session.tick();
        let status = ok(&mut session, ToolCall::ExportStatus(job.clone()));
        if status["state"] != "running" {
            break status;
        }
        assert!(std::time::Instant::now() < deadline, "export never ended");
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    assert_eq!(status["state"], "done", "{status}");
    assert_eq!(status["current_frame"], 10);
    assert!(output.exists());
    assert!(error(&mut session, ToolCall::CancelExport(job)).ends_with("is not running"));
    assert_eq!(
        error(
            &mut session,
            ToolCall::ExportStatus(JobArgs {
                job_id: "999".into()
            })
        ),
        "no export \"999\""
    );
    assert!(matches!(
        dispatch(&mut session, ToolCall::GetProject, Progress::default()),
        crate::Dispatch::Handled(Ok(_))
    ));
}

#[test]
fn transcribe_refuses_what_it_cannot_transcribe() {
    let dir = test_dir("transcribe-args");
    let mut session = Session::default();
    let audio = media_id(&import(&mut session, &[&silence_then_tone(&dir)]));
    let video = media_id(&import(&mut session, &[&numbered_frames(&dir)]));
    let args = |media: &str, stream, start, end| TranscribeArgs {
        media_id: Some(media.into()),
        stream,
        timeline_id: None,
        track: None,
        start,
        end,
        language: None,
        detail: None,
        pause: None,
    };
    assert_eq!(
        error(
            &mut session,
            ToolCall::Transcribe(args(&audio, Some(1), None, None))
        ),
        "the media has 1 audio streams"
    );
    assert_eq!(
        error(
            &mut session,
            ToolCall::Transcribe(args(&video, None, None, None))
        ),
        "the media has 0 audio streams"
    );
    assert_eq!(
        error(
            &mut session,
            ToolCall::Transcribe(args(&audio, None, Some(10), Some(10)))
        ),
        "empty range 10..10"
    );
    assert_eq!(
        error(
            &mut session,
            ToolCall::Transcribe(TranscribeArgs {
                pause: Some(0),
                ..args(&audio, None, None, None)
            })
        ),
        "`pause` must be at least one frame"
    );
    assert_eq!(
        error(
            &mut session,
            ToolCall::Transcribe(TranscribeArgs {
                media_id: None,
                ..args(&audio, None, None, None)
            })
        ),
        "pass either `media_id` or `timeline_id`"
    );

    let timeline = timeline_from(&mut session, &audio);
    let on_timeline = |track: Option<&str>, stream| TranscribeArgs {
        media_id: None,
        timeline_id: Some(timeline.clone()),
        track: track.map(Into::into),
        ..args(&audio, stream, None, None)
    };
    assert_eq!(
        error(
            &mut session,
            ToolCall::Transcribe(on_timeline(None, Some(0)))
        ),
        "`stream` is for `media_id`: each clip plays its own"
    );
    assert_eq!(
        error(
            &mut session,
            ToolCall::Transcribe(on_timeline(Some("V1"), None))
        ),
        "`track` must be an audio track (A1, A2, ...)"
    );
    assert!(
        error(
            &mut session,
            ToolCall::Transcribe(on_timeline(Some("A9"), None))
        )
        .starts_with("no track \"A9\"")
    );
}

#[test]
fn transcript_language_depends_on_the_engine() {
    use vv_session::transcript::Engine;
    assert_eq!(
        transcript_language(Engine::Ctc, Some("xx")).err().unwrap(),
        "no model for `xx`: pass one of en, es, fr, de, it, pt, nl, pl, ru, hu, el"
    );
    assert!(
        transcript_language(Engine::Parakeet, Some("sv"))
            .unwrap()
            .is_none()
    );
    assert!(
        transcript_language(Engine::Parakeet, None)
            .unwrap()
            .is_none()
    );
    assert_eq!(
        transcript_language(Engine::Ctc, Some("it"))
            .unwrap()
            .map(|l| l.code),
        Some("it")
    );
}

/// Times in frames.
fn word(start: f64, end: f64, text: &str, confidence: f32) -> FrameWord {
    FrameWord {
        start,
        end,
        text: text.into(),
        confidence,
        clip: None,
    }
}

#[test]
fn transcript_comes_as_phrases_or_word_tuples() {
    let words = [
        word(25.0, 30.0, "dalle", 0.99),
        word(32.5, 37.5, "nove", 0.9),
        word(62.5, 67.5, "dalle", 0.5),
        word(68.75, 75.0, "nove", 0.123),
    ];
    let (key, fields, phrases) = transcript_items(&words, TranscriptDetail::Phrases, 12);
    assert_eq!((key, fields), ("phrases", &["s", "e", "text"][..]));
    assert_eq!(
        serde_json::to_string(&phrases).unwrap(),
        r#"[[25,38,"dalle nove"],[62,75,"dalle nove"]]"#
    );
    let (_, _, one) = transcript_items(&words, TranscriptDetail::Phrases, 26);
    assert_eq!(one.len(), 1);
    let exact_pause = [word(60.0, 61.5, "a", 1.0), word(91.5, 96.0, "b", 1.0)];
    let (_, _, split) = transcript_items(&exact_pause, TranscriptDetail::Phrases, 30);
    assert_eq!(
        split.len(),
        2,
        "a silence as long as `pause` ends the phrase"
    );
    let across_a_cut = [
        FrameWord {
            clip: Some(vv_core::ClipId(1)),
            ..word(0.0, 5.0, "a", 1.0)
        },
        FrameWord {
            clip: Some(vv_core::ClipId(2)),
            ..word(5.0, 9.0, "b", 1.0)
        },
    ];
    let (_, _, cut) = transcript_items(&across_a_cut, TranscriptDetail::Phrases, 30);
    assert_eq!(cut.len(), 2, "a cut ends the phrase");

    let (key, fields, full) = transcript_items(&words, TranscriptDetail::Full, 12);
    assert_eq!((key, fields), ("words", &["s", "e", "w", "c"][..]));
    assert_eq!(
        serde_json::to_string(&full[3]).unwrap(),
        r#"[68,75,"nove",12]"#
    );
    let (_, _, plain) = transcript_items(&words, TranscriptDetail::Words, 12);
    assert_eq!(
        serde_json::to_string(&plain[0]).unwrap(),
        r#"[25,30,"dalle"]"#
    );
}

fn spell(texts: &[&str]) -> Vec<String> {
    plain_spellings(texts.iter().copied())
}

#[test]
fn guessed_punctuation_is_stripped_from_word_ends() {
    assert_eq!(
        spell(&[
            "prima,",
            "poi",
            "completamente...",
            "fine…",
            "davvero?!",
            "main.tf",
            "l'indirizzo",
            "end-to-end"
        ]),
        [
            "prima",
            "poi",
            "completamente",
            "fine",
            "davvero",
            "main.tf",
            "l'indirizzo",
            "end-to-end"
        ]
    );
}

#[test]
fn the_unheard_marker_is_kept_as_is() {
    assert_eq!(spell(&["io.", "[?]", "Rimuovo"]), ["io", "[?]", "rimuovo"]);
}

#[test]
fn a_capital_after_a_guessed_sentence_end_is_lowercased() {
    assert_eq!(
        spell(&["E", "se", "io.", "Rimuovo", "preso.", "Perdo,", "cancello"]),
        ["e", "se", "io", "rimuovo", "preso", "perdo", "cancello"]
    );
    assert_eq!(spell(&["stato.", "È", "così"]), ["stato", "è", "così"]);
}

#[test]
fn acronyms_mixed_case_and_mid_sentence_names_keep_their_case() {
    assert_eq!(
        spell(&[
            "file.",
            "TF",
            "con",
            "Terraform.",
            "OpenTofu",
            "e",
            "Debian"
        ]),
        ["file", "TF", "con", "Terraform", "OpenTofu", "e", "Debian"]
    );
    // A comma is no sentence end.
    assert_eq!(spell(&["Roma,", "Milano"]), ["roma", "Milano"]);
}

#[test]
fn a_punctuation_only_word_is_left_empty_and_still_ends_the_sentence() {
    assert_eq!(spell(&["fine", "...", "Poi"]), ["fine", "", "poi"]);
}

/// Synthesized speech with pauses at 0–1.04 s, 2.87–4.27 s and 5.41 s–end.
fn speech_fixture() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../vv-session/src/tests/fixtures/speech.opus")
}

fn silences(timeline: &str) -> FindSilencesArgs {
    FindSilencesArgs {
        timeline_id: timeline.into(),
        if_revision: None,
        track: None,
        clip_ids: None,
        language: None,
        threshold: None,
        min_silence_secs: None,
        head_secs: None,
        tail_secs: None,
        apply: false,
    }
}

#[test]
fn find_silences_lists_the_pauses_then_removes_them() {
    let mut session = Session::default();
    let media = media_id(&import(&mut session, &[&speech_fixture()]));
    let timeline = timeline_from(&mut session, &media);
    insert(&mut session, &timeline, &media, 0);
    let length = |session: &Session| {
        let id = crate::ids::timeline_id(&session.project, &timeline).unwrap();
        session.project.timelines[id].total_frames()
    };
    let before = length(&session);

    let found = run_deferred(&mut session, ToolCall::FindSilences(silences(&timeline)))
        .unwrap()
        .value;
    let defaults = vv_session::silence::SilenceParams::default();
    assert_eq!(
        found["params"]["min_silence_secs"],
        defaults.min_silence_secs
    );
    assert_eq!(found["applied"], false);
    let ranges = found["ranges"].as_array().unwrap();
    assert_eq!(ranges.len(), 3, "{ranges:?}");
    assert_eq!(
        ranges[0][0], 0,
        "the pause before the first word is cut whole"
    );
    assert_eq!(length(&session), before);

    // The analysis is kept: the second call answers at once.
    let applied = ok(
        &mut session,
        ToolCall::FindSilences(FindSilencesArgs {
            if_revision: Some(found["revision"].as_str().unwrap().into()),
            apply: true,
            ..silences(&timeline)
        }),
    );
    assert_eq!(applied["ranges"], found["ranges"]);
    assert_eq!(applied["applied"], true);
    let removed = applied["total_frames"].as_i64().unwrap();
    assert!(removed > 0);
    assert_eq!(length(&session), before - removed);

    ok(&mut session, ToolCall::Undo);
    assert_eq!(length(&session), before);
}

#[test]
fn find_silences_refuses_what_it_cannot_analyze() {
    let dir = test_dir("find-silences-args");
    let mut session = Session::default();
    let video = media_id(&import(&mut session, &[&numbered_frames(&dir)]));
    let timeline = timeline_from(&mut session, &video);
    insert(&mut session, &timeline, &video, 0);
    let call = |args| ToolCall::FindSilences(args);
    assert_eq!(
        error(&mut session, call(silences(&timeline))),
        "no audio clip of a media file to analyze"
    );
    assert_eq!(
        error(
            &mut session,
            call(FindSilencesArgs {
                track: Some("V1".into()),
                ..silences(&timeline)
            })
        ),
        "`track` must be an audio track (A1, A2, ...)"
    );
    assert_eq!(
        error(
            &mut session,
            call(FindSilencesArgs {
                track: Some("A1".into()),
                clip_ids: Some(vec![]),
                ..silences(&timeline)
            })
        ),
        "pass either `track` or `clip_ids`"
    );
    assert_eq!(
        error(
            &mut session,
            call(FindSilencesArgs {
                threshold: Some(1.5),
                ..silences(&timeline)
            })
        ),
        "`threshold` must be between 0 and 1"
    );
    assert_eq!(
        error(
            &mut session,
            call(FindSilencesArgs {
                head_secs: Some(-0.1),
                ..silences(&timeline)
            })
        ),
        "`head_secs` must be 0 or more"
    );
    assert!(!call(silences(&timeline)).mutates());
    assert!(
        call(FindSilencesArgs {
            apply: true,
            ..silences(&timeline)
        })
        .mutates()
    );
}

fn cut_words(timeline: &str) -> CutWordsArgs {
    CutWordsArgs {
        timeline_id: timeline.into(),
        if_revision: None,
        track: None,
        language: None,
        remove: Vec::new(),
        max_pause: None,
    }
}

#[test]
fn cut_words_refuses_bad_arguments() {
    let mut session = Session::default();
    let timeline = ok(&mut session, ToolCall::CreateTimeline(create("T")))["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let call = |args| ToolCall::CutWords(args);
    assert_eq!(
        error(
            &mut session,
            call(CutWordsArgs {
                track: Some("V1".into()),
                ..cut_words(&timeline)
            })
        ),
        "`track` must be an audio track (A1, A2, ...)"
    );
    assert_eq!(
        error(
            &mut session,
            call(CutWordsArgs {
                max_pause: Some(0.0),
                ..cut_words(&timeline)
            })
        ),
        "`max_pause` must be more than 0"
    );
    assert_eq!(
        error(
            &mut session,
            call(CutWordsArgs {
                remove: vec![[5, 5]],
                ..cut_words(&timeline)
            })
        ),
        "invalid range [5, 5)"
    );
    assert_eq!(
        error(&mut session, call(cut_words(&timeline))),
        "no audio clip of a media file to analyze"
    );
    assert!(call(cut_words(&timeline)).mutates());
}

#[test]
fn repeats_come_as_frame_pairs_and_text() {
    let mut value = json!({});
    let words = [
        (0.4, 10.2, "then"),
        (10.2, 20.6, "then"),
        (30.0, 40.0, "go"),
    ];
    add_repeats(&mut value, words, 25.0);
    assert_eq!(value["repeat_fields"], json!(["earlier", "later", "text"]));
    assert_eq!(value["repeats"], json!([[[0, 11], [10, 21], "then"]]));

    let mut none = json!({});
    add_repeats(&mut none, [(0.0, 10.0, "go")], 25.0);
    assert_eq!(none["repeats"], json!([]));
}

#[test]
fn analyzing_the_speech_hardly_weighs_on_a_transcription() {
    let never_analyzed = (u64::MAX, 0);
    assert_eq!(analysis_cost(never_analyzed, 3600.0), 36.0);
}
