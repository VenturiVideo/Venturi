use super::*;
use std::ops::ControlFlow;
use vv_core::{ClipId, ClipSource, Id, MediaId, MediaItem, MediaMeta, Rational, Timeline, Track};

const W: f64 = WINDOW_SECS;
const INF: f64 = f64::INFINITY;

/// `(probability, level in dB, windows)` per entry.
fn analysis(runs: &[(f32, f32, usize)]) -> SpeechAnalysis {
    let repeat = |pick: fn(&(f32, f32, usize)) -> f32| {
        runs.iter()
            .flat_map(|run| std::iter::repeat_n(pick(run), run.2))
            .collect()
    };
    SpeechAnalysis {
        probabilities: repeat(|r| r.0),
        levels_db: repeat(|r| r.1),
        crossing_rates: Vec::new(),
    }
}

fn params(min_silence_secs: f64, head_secs: f64, tail_secs: f64) -> SilenceParams {
    SilenceParams {
        threshold: 0.5,
        min_silence_secs,
        head_secs,
        tail_secs,
    }
}

fn assert_spans(actual: &[(f64, f64)], expected: &[(f64, f64)], tolerance: f64) {
    let close = |a: f64, e: f64| a == e || (a - e).abs() <= tolerance;
    assert_eq!(actual.len(), expected.len(), "{actual:?} != {expected:?}");
    for (a, e) in actual.iter().zip(expected) {
        assert!(
            close(a.0, e.0) && close(a.1, e.1),
            "{actual:?} != {expected:?}"
        );
    }
}

#[test]
fn spans_are_the_gaps_between_speech_and_the_rest_after_it() {
    let speech = analysis(&[(0.9, -20.0, 30), (0.0, -60.0, 20), (0.9, -20.0, 30)]);
    assert_spans(
        &non_speech_spans(&speech, 0.5),
        &[(30.0 * W, 50.0 * W), (80.0 * W, INF)],
        1e-9,
    );
}

#[test]
fn speech_fading_out_lasts_until_well_under_the_threshold() {
    let speech = analysis(&[
        (0.9, -20.0, 30),
        (0.4, -20.0, 10),
        (0.0, -60.0, 20),
        (0.9, -20.0, 30),
    ]);
    assert_spans(
        &non_speech_spans(&speech, 0.5),
        &[(40.0 * W, 60.0 * W), (90.0 * W, INF)],
        1e-9,
    );
}

#[test]
fn a_detection_too_short_for_speech_is_not_speech() {
    let speech = analysis(&[
        (0.0, -60.0, 30),
        (0.9, -20.0, 2),
        (0.0, -60.0, 30),
        (0.9, -20.0, 30),
    ]);
    assert_spans(
        &non_speech_spans(&speech, 0.5),
        &[(0.0, 62.0 * W), (92.0 * W, INF)],
        1e-9,
    );
}

#[test]
fn quiet_windows_at_the_edges_of_speech_are_not_speech() {
    let speech = analysis(&[(0.9, -40.0, 5), (0.9, -20.0, 30), (0.9, -40.0, 5)]);
    assert_spans(
        &non_speech_spans(&speech, 0.5),
        &[(0.0, 5.0 * W), (35.0 * W, INF)],
        1e-9,
    );
}

#[test]
fn a_quiet_moment_inside_speech_stays_speech() {
    let speech = analysis(&[(0.9, -20.0, 10), (0.9, -40.0, 5), (0.9, -20.0, 10)]);
    assert_spans(&non_speech_spans(&speech, 0.5), &[(25.0 * W, INF)], 1e-9);
}

fn clip(timeline_start: FrameIdx, source_offset: FrameIdx, len: FrameIdx, speed: Rational) -> Clip {
    Clip::new(
        ClipId(1),
        ClipSource::Media(MediaId::from_raw(0)),
        source_offset,
        timeline_start,
        len,
        Rational::one(),
        speed,
    )
}

#[test]
fn clip_ranges_follow_the_clip_position_and_trim() {
    // Media second 2 is frame 50 of the source, trimmed from frame 25.
    let clip = clip(100, 25, 100, Rational::one());
    assert_eq!(clip_ranges(&clip, 25.0, &[(2.0, 3.0)]), [(125, 150)]);
}

#[test]
fn clip_ranges_round_inwards_and_stay_in_the_clip() {
    let clip = clip(0, 0, 50, Rational::one());
    assert_eq!(
        clip_ranges(&clip, 25.0, &[(0.01, 0.99), (1.5, INF), (5.0, 6.0)]),
        [(1, 24), (38, 50)]
    );
}

#[test]
fn clip_ranges_follow_the_clip_speed() {
    let clip = clip(0, 0, 100, Rational::new(2, 1));
    assert_eq!(clip_ranges(&clip, 25.0, &[(2.0, 4.0)]), [(25, 50)]);
}

#[test]
fn pauses_shorter_than_the_minimum_are_kept() {
    let clips = [((0, 100), vec![(20, 25), (50, 100)])];
    assert_eq!(
        timeline_cuts(&clips, 25.0, &params(0.3, 0.0, 0.0)),
        [(50, 100)]
    );
}

#[test]
fn a_pause_across_the_cut_between_two_clips_counts_as_a_whole() {
    let clips = [((0, 100), vec![(95, 100)]), ((100, 200), vec![(100, 105)])];
    assert_eq!(
        timeline_cuts(&clips, 25.0, &params(0.3, 0.0, 0.0)),
        [(95, 105)]
    );
}

#[test]
fn a_range_is_cut_only_where_every_clip_covering_it_is_without_speech() {
    let clips = [
        ((0, 100), vec![(10, 50), (80, 90)]),
        ((40, 200), vec![(40, 45), (60, 120)]),
    ];
    assert_eq!(
        timeline_cuts(&clips, 25.0, &params(0.0, 0.0, 0.0)),
        [(10, 45), (80, 90), (100, 120)]
    );
}

#[test]
fn head_and_tail_are_kept_only_next_to_speech() {
    let clips = [((0, 100), vec![(0, 20), (40, 60), (90, 100)])];
    assert_eq!(
        timeline_cuts(&clips, 25.0, &params(0.0, 0.08, 0.04)),
        [(0, 18), (41, 58), (91, 100)]
    );
}

#[test]
fn a_pause_eaten_by_head_and_tail_disappears() {
    let clips = [((0, 100), vec![(40, 43)])];
    assert!(timeline_cuts(&clips, 25.0, &params(0.0, 0.08, 0.04)).is_empty());
}

#[test]
fn huge_margins_leave_no_cut() {
    let clips = [((0, 100), vec![(40, 60)])];
    assert!(timeline_cuts(&clips, 25.0, &params(0.0, 1e300, 1e300)).is_empty());
}

#[test]
fn speech_touching_a_clip_edge_keeps_no_tail_from_the_next_clip() {
    // The first clip's speech ends right at the cut; the second clip starts
    // with 15 frames of pause, then speech. At 60 fps, 0.1 s is 6 frames.
    let clips = [((0, 100), vec![(0, 20)]), ((100, 200), vec![(100, 115)])];
    assert_eq!(
        timeline_cuts(&clips, 60.0, &params(0.0, 0.1, 0.1)),
        [(0, 14), (100, 109)]
    );
}

#[test]
fn speech_going_on_across_another_clips_edge_keeps_its_tail_and_head() {
    // The long clip talks up to frame 100 and from 300; the short ones,
    // talking throughout, end and start there. At 50 fps, 0.1 s is 5 frames.
    let clips = [
        ((0, 400), vec![(100, 300)]),
        ((0, 100), vec![]),
        ((300, 400), vec![]),
    ];
    assert_eq!(
        timeline_cuts(&clips, 50.0, &params(0.0, 0.1, 0.1)),
        [(105, 295)]
    );
}

/// One audio clip playing media seconds `source_offset / fps` to
/// `(source_offset + len) / fps` at `fps`; its stream's speech is cached.
fn clip_project(
    hash: u64,
    fps: Rational,
    source_offset: FrameIdx,
    len: FrameIdx,
    speech: &SpeechAnalysis,
) -> (Project, TimelineId, ClipId) {
    let mut project = Project::default();
    let media = project.media_pool.insert(MediaItem {
        path: "clip.wav".into(),
        meta: MediaMeta {
            duration_frames: source_offset + len,
            fps,
            width: 0,
            height: 0,
            has_video: false,
            has_audio: true,
            sample_rate: 48_000,
            channels: 1,
            audio_streams: 1,
            file: Default::default(),
        },
        content_hash: hash,
        compound: None,
        folder: None,
    });
    let mut audio = Track::new(TrackKind::Audio);
    let clip_id = project.alloc_clip_id();
    audio.clips.push(Clip::from_source_range(
        clip_id,
        ClipSource::Media(media),
        source_offset,
        source_offset + len,
        0,
        Rational::one(),
    ));
    let timeline = project.timelines.insert(Timeline {
        name: "t".into(),
        fps,
        resolution: (64, 48),
        tracks: vec![Track::new(TrackKind::Video), audio],
        markers: Vec::new(),
        master: Default::default(),
    });
    cache_speech((hash, 0), Arc::new(speech.clone()));
    (project, timeline, clip_id)
}

#[test]
fn a_word_the_vad_misses_inside_a_pause_is_not_cut() {
    // Speech 0–0.8 s, pause 0.8–2.4 s, speech 2.4–4 s; "quiet" sits in the
    // pause the VAD does not hear. At 25 fps the 0.1 s pads are 3 frames.
    let speech = analysis(&[(0.9, -20.0, 25), (0.0, -60.0, 50), (0.9, -20.0, 50)]);
    let (project, timeline, clip_id) = clip_project(101, Rational::new(25, 1), 0, 100, &speech);
    let words = [word(1.2, 1.6, "quiet")];
    let cuts = target_cuts(
        &project,
        timeline,
        &[(1, clip_id)],
        &params(0.3, 0.1, 0.1),
        |key| {
            (key == (101, 0)).then_some(Transcript {
                words: &words,
                spans: &[(0.0, 4.0)],
            })
        },
    )
    .unwrap();
    // The pause is cut in two around the word, pads kept next to both.
    assert_eq!(cuts, [(23, 27), (43, 57)]);
}

#[test]
fn with_no_transcript_the_cuts_are_as_the_analysis_alone_gives() {
    let speech = analysis(&[(0.9, -20.0, 25), (0.0, -60.0, 50), (0.9, -20.0, 50)]);
    let (project, timeline, clip_id) = clip_project(102, Rational::new(25, 1), 0, 100, &speech);
    let cuts = target_cuts(
        &project,
        timeline,
        &[(1, clip_id)],
        &params(0.3, 0.1, 0.1),
        |_| None,
    )
    .unwrap();
    assert_eq!(cuts, [(23, 57)]);
}

#[test]
fn a_short_speech_stretch_at_a_clip_edge_is_cut_when_no_word_is_on_it() {
    // At 50 fps the clip plays media 2–4 s and the VAD speech ends at
    // 2.08 s: 4 frames (0.08 s) of speech sit at the clip's start, the
    // leftover of a cut made by words.
    let speech = analysis(&[(0.0, -60.0, 59), (0.9, -20.0, 6), (0.0, -60.0, 135)]);
    let (project, timeline, clip_id) = clip_project(103, Rational::new(50, 1), 100, 100, &speech);
    let cuts = target_cuts(
        &project,
        timeline,
        &[(1, clip_id)],
        &params(0.3, 0.1, 0.1),
        |_| {
            Some(Transcript {
                words: &[],
                spans: &[(2.0, 4.0)],
            })
        },
    )
    .unwrap();
    assert_eq!(
        cuts,
        [(0, 100)],
        "the stretch is not speech: the clip goes whole"
    );

    // With a word on it, the stretch stays speech, plus its tail.
    let words = [word(1.99, 2.05, "ciao")];
    let cuts = target_cuts(
        &project,
        timeline,
        &[(1, clip_id)],
        &params(0.3, 0.1, 0.1),
        |key| {
            (key == (103, 0)).then_some(Transcript {
                words: &words,
                spans: &[(2.0, 4.0)],
            })
        },
    )
    .unwrap();
    assert_eq!(cuts, [(9, 100)]);

    // The rule uses the unheard threshold: speech 0.32–0.64 s, clip from
    // media 0.44 s — the 0.2 s stretch at the clip's start is cut.
    let speech = analysis(&[(0.0, -60.0, 10), (0.9, -20.0, 10), (0.0, -60.0, 100)]);
    let (project, timeline, clip_id) = clip_project(104, Rational::new(50, 1), 22, 100, &speech);
    let cuts = target_cuts(
        &project,
        timeline,
        &[(1, clip_id)],
        &params(0.3, 0.1, 0.1),
        |_| {
            Some(Transcript {
                words: &[],
                spans: &[(0.44, 2.44)],
            })
        },
    )
    .unwrap();
    assert_eq!(cuts, [(0, 100)]);

    // Same speech, clip from media 0.34 s: the 0.3 s stretch stays speech.
    let (project, timeline, clip_id) = clip_project(105, Rational::new(50, 1), 17, 100, &speech);
    let cuts = target_cuts(
        &project,
        timeline,
        &[(1, clip_id)],
        &params(0.3, 0.1, 0.1),
        |_| {
            Some(Transcript {
                words: &[],
                spans: &[(0.34, 2.34)],
            })
        },
    )
    .unwrap();
    assert_eq!(cuts, [(20, 100)]);
}

/// The short stretch at the clip's edge sits outside the transcribed range:
/// speech the engine never heard of, kept as speech, not cut.
#[test]
fn a_short_speech_stretch_the_transcript_does_not_cover_is_kept() {
    let speech = analysis(&[(0.0, -60.0, 59), (0.9, -20.0, 6), (0.0, -60.0, 135)]);
    let (project, timeline, clip_id) = clip_project(106, Rational::new(50, 1), 100, 100, &speech);
    // The clip plays media 2–4 s, the transcript covers 3–4 s only: the
    // 0.08 s stretch at the clip's start is media 2–2.08 s, untranscribed.
    let cuts = target_cuts(
        &project,
        timeline,
        &[(1, clip_id)],
        &params(0.3, 0.1, 0.1),
        |_| {
            Some(Transcript {
                words: &[],
                spans: &[(3.0, 4.0)],
            })
        },
    )
    .unwrap();
    assert_eq!(cuts, [(9, 100)]);
}

fn word(start: f64, end: f64, text: &str) -> Word {
    Word {
        start,
        end,
        text: text.into(),
        confidence: 1.0,
    }
}

#[test]
fn a_speech_run_with_no_words_is_marked_unheard() {
    let speech = analysis(&[(0.9, -20.0, 20)]);
    let words = with_unheard_words(&[], &speech);
    assert_eq!(words.len(), 1, "{words:?}");
    assert_eq!(words[0].text, "[?]");
    assert_eq!(words[0].confidence, 0.0);
    assert_spans(&[(words[0].start, words[0].end)], &[(0.0, 20.0 * W)], 1e-9);
}

#[test]
fn speech_fully_covered_by_words_is_not_marked() {
    let speech = analysis(&[(0.9, -20.0, 20)]);
    let words = [word(0.0, 0.32, "uno"), word(0.30, 0.64, "due")];
    let marked = with_unheard_words(&words, &speech);
    assert_eq!(marked.len(), 2, "{marked:?}");
    assert!(!marked.iter().any(|w| w.text == "[?]"));
}

#[test]
fn an_uncovered_part_shorter_than_the_minimum_is_not_marked() {
    let speech = analysis(&[(0.9, -20.0, 30)]);
    // 0.2 s uncovered between the two words, widened by 0.1 s each side.
    let words = [word(0.0, 0.3, "uno"), word(0.7, 0.96, "due")];
    let marked = with_unheard_words(&words, &speech);
    assert_eq!(marked.len(), 2, "{marked:?}");
    assert!(!marked.iter().any(|w| w.text == "[?]"));
}

#[test]
fn each_uncovered_stretch_gets_its_own_mark() {
    let speech = analysis(&[(0.9, -20.0, 60)]);
    let words = [
        word(0.0, 0.3, "uno"),
        word(0.95, 1.25, "due"),
        word(1.8, 1.95, "tre"),
    ];
    let marked = with_unheard_words(&words, &speech);
    let unheard: Vec<_> = marked.iter().filter(|w| w.text == "[?]").collect();
    assert_eq!(unheard.len(), 2, "{marked:?}");
    assert_spans(
        &unheard.iter().map(|w| (w.start, w.end)).collect::<Vec<_>>(),
        &[(0.4, 0.85), (1.35, 1.7)],
        1e-9,
    );
}

/// "yes" heard as "Yeah": the word's bounds miss its end, which sounds on
/// from it with no quiet between. It is the word's, not a "[?]".
#[test]
fn a_short_uncovered_tail_sounding_on_from_a_word_is_part_of_it() {
    let speech = analysis(&[(0.9, -20.0, 28), (0.0, -60.0, 60)]);
    let marked = with_unheard_words(&[word(0.0, 0.45, "Yeah")], &speech);
    assert_eq!(marked.len(), 1, "{marked:?}");
    assert_spans(
        &[(marked[0].start, marked[0].end)],
        &[(0.0, 28.0 * W)],
        1e-9,
    );
}

/// The same before a word: its missed start.
#[test]
fn a_short_uncovered_head_sounding_on_into_a_word_is_part_of_it() {
    let speech = analysis(&[(0.0, -60.0, 3), (0.9, -20.0, 22), (0.0, -60.0, 60)]);
    let marked = with_unheard_words(&[word(0.5, 0.8, "me")], &speech);
    assert_eq!(marked.len(), 1, "{marked:?}");
    assert_spans(&[(marked[0].start, marked[0].end)], &[(3.0 * W, 0.8)], 1e-9);
}

/// A stumble after a quiet gap, or one too long to be part of a word, stays
/// a "[?]" of its own.
#[test]
fn uncovered_speech_apart_from_a_word_or_long_stays_unheard() {
    let after_a_gap = analysis(&[
        (0.9, -20.0, 12),
        (0.9, -60.0, 3),
        (0.9, -20.0, 10),
        (0.0, -60.0, 60),
    ]);
    let long = analysis(&[(0.9, -20.0, 31), (0.0, -60.0, 60)]);
    for speech in [after_a_gap, long] {
        let marked = with_unheard_words(&[word(0.0, 0.3, "uno")], &speech);
        let texts: Vec<_> = marked.iter().map(|w| w.text.as_str()).collect();
        assert_eq!(texts, ["uno", "[?]"], "{marked:?}");
        assert_eq!(marked[0].end, 0.3);
    }
}

#[test]
fn caching_an_analysis_bumps_the_speech_generation() {
    let before = speech_generation();
    cache_speech(
        (u64::MAX, usize::MAX),
        Arc::new(SpeechAnalysis {
            probabilities: Vec::new(),
            levels_db: Vec::new(),
            crossing_rates: Vec::new(),
        }),
    );
    assert_eq!(speech_generation(), before + 1);
}

fn fixture(name: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src/tests/fixtures")
        .join(name)
}

/// Synthesized Italian speech: two sentences, with the pauses ffmpeg's
/// `silencedetect` finds at 0–1.04 s, 2.87–4.27 s and 5.41–6.78 s.
#[test]
fn the_pauses_of_real_speech_are_found() {
    let mut analyzed = 0.0;
    let speech = media_speech(&fixture("speech.opus"), 0, |secs| {
        analyzed = secs;
        ControlFlow::Continue(())
    })
    .unwrap();

    assert!((analyzed - 6.78).abs() < 0.05, "{analyzed}");
    assert_eq!(speech.levels_db.len(), speech.probabilities.len());
    let pauses: Vec<_> = non_speech_spans(&speech, 0.5)
        .into_iter()
        .filter(|&(start, end)| end - start >= 0.3)
        .collect();
    assert_spans(&pauses, &[(0.0, 1.04), (2.87, 4.27), (5.41, INF)], 0.12);
}

#[test]
fn the_analysis_can_be_stopped() {
    let result = media_speech(&fixture("speech.opus"), 0, |_| ControlFlow::Break(()));
    assert_eq!(result.unwrap_err(), "cancelled");
}

#[test]
fn the_speech_of_a_missing_stream_is_an_error() {
    assert_eq!(
        media_speech(&fixture("speech.opus"), 2, |_| ControlFlow::Continue(())).unwrap_err(),
        "the media has no audio stream 2"
    );
}
