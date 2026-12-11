use super::*;
use vv_core::{ClipSource, Id, MediaId, Rational};

const FPS: f64 = 25.0;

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

fn word(start: f64, end: f64, text: &str) -> Word {
    Word {
        start,
        end,
        text: text.into(),
        confidence: 1.0,
    }
}

fn placed(start: f64, end: f64) -> TimelineWord {
    TimelineWord {
        start,
        end,
        text: String::new(),
        confidence: 1.0,
        clip: ClipId(1),
    }
}

#[test]
fn gaps_are_the_parts_of_the_range_no_span_covers() {
    let spans = [(2.0, 4.0), (6.0, 8.0)];
    assert_eq!(
        gaps(&spans, 0.0..10.0),
        [(0.0, 2.0), (4.0, 6.0), (8.0, 10.0)]
    );
    assert_eq!(gaps(&spans, 3.0..7.0), [(4.0, 6.0)]);
    assert!(gaps(&spans, 2.5..3.5).is_empty());
    assert_eq!(gaps(&[], 1.0..2.0), [(1.0, 2.0)]);
}

#[test]
fn slivers_left_by_rounding_are_not_missing() {
    let spans = [(1.0, 2.0)];
    assert!(missing(&spans, 0.98..2.03).is_empty());
    assert_eq!(missing(&spans, 0.5..2.03), [(0.5, 1.0)]);
    assert_eq!(
        missing(&spans, 3.0..3.04),
        [(3.0, 3.04)],
        "nothing of it is transcribed"
    );
}

#[test]
fn spans_merge_when_they_touch_or_overlap() {
    let mut spans = vec![(0.0, 2.0), (6.0, 8.0)];
    add_span(&mut spans, (2.0, 3.0));
    assert_eq!(spans, [(0.0, 3.0), (6.0, 8.0)]);
    add_span(&mut spans, (2.5, 7.0));
    assert_eq!(spans, [(0.0, 8.0)]);
    add_span(&mut spans, (9.0, 10.0));
    assert_eq!(spans, [(0.0, 8.0), (9.0, 10.0)]);
}

#[test]
fn a_cache_of_another_model_is_discarded() {
    let dir = vv_media::test_support::TempDir::new("transcript-cache");
    let path = dir.path().join("t.json");
    let stale = Cache {
        model: "another".into(),
        spans: vec![(0.0, 1.0)],
        words: Vec::new(),
    };
    let italian = language("it").unwrap();
    save_cache(&path, &stale).unwrap();
    assert!(load_cache(&path, italian.repo).spans.is_empty());
    let current = Cache {
        model: italian.repo.into(),
        ..stale
    };
    save_cache(&path, &current).unwrap();
    assert_eq!(load_cache(&path, italian.repo).spans, [(0.0, 1.0)]);
}

#[test]
fn the_cache_file_and_model_are_separate_per_engine() {
    let italian = language("it").unwrap();
    assert_eq!(
        cache_file_name(7, 0, Some(italian), Engine::Ctc).as_deref(),
        Some("0000000000000007_0_it.json")
    );
    assert_eq!(
        cache_file_name(7, 0, None, Engine::Parakeet).as_deref(),
        Some("0000000000000007_0_parakeet2.json"),
        "Parakeet's cache carries no language: it detects it"
    );
    assert_eq!(
        cache_file_name(7, 0, None, Engine::Ctc),
        None,
        "the CTC engine has no file without a language"
    );
    assert_eq!(model_name(Engine::Ctc, Some(italian)), italian.repo);
    assert_eq!(model_name(Engine::Parakeet, None), "parakeet-tdt-0.6b-v3");
}

#[test]
fn the_engine_round_trips_through_its_name() {
    for engine in [Engine::Ctc, Engine::Parakeet] {
        assert_eq!(parse_engine(engine.name()), Some(engine));
    }
    assert_eq!(parse_engine(" parakeet "), Some(Engine::Parakeet));
    assert_eq!(parse_engine("gpu"), None);
    assert_eq!(Engine::default(), Engine::Ctc);
}

#[test]
fn clip_words_are_placed_where_the_clip_plays_them() {
    // Media seconds 2..6 at timeline frame 100.
    let clip = clip(100, 50, 100, Rational::one());
    let words = [
        word(1.0, 1.9, "before"),
        word(1.9, 2.3, "edge"),
        word(3.0, 3.4, "inside"),
        word(5.9, 6.3, "after"),
    ];
    let placed = clip_words(&clip, FPS, &words);
    let texts: Vec<_> = placed.iter().map(|w| w.text.as_str()).collect();
    // "after" starts 0.1 s before the clip ends: the clip plays 0.1 s of it.
    assert_eq!(texts, ["edge", "inside", "after"]);
    assert_eq!((placed[1].start, placed[1].end), (125.0, 135.0));
    // "edge" starts before the clip: it is clipped to its first frame.
    assert_eq!(placed[0].start, 100.0);
    // "after" ends past the clip: it is clipped to its last frame.
    assert_eq!((placed[2].start, placed[2].end), (197.5, 200.0));
}

#[test]
fn a_word_the_clip_barely_plays_is_listed_and_clamped() {
    // Media seconds 2..6 at timeline frame 100: the clip plays 0.15 s of it,
    // while its middle (99.375 frames) falls before the clip.
    let clip = clip(100, 50, 100, Rational::one());
    let placed = clip_words(&clip, FPS, &[word(1.8, 2.15, "half")]);
    assert_eq!(placed.len(), 1);
    assert_eq!((placed[0].start, placed[0].end), (100.0, 103.75));
}

#[test]
fn a_word_with_less_than_a_tenth_inside_is_not_listed() {
    // 0.05 s inside the clip (media seconds 2..6), middle outside.
    let clip = clip(100, 50, 100, Rational::one());
    assert!(clip_words(&clip, FPS, &[word(1.9, 2.05, "sliver")]).is_empty());
}

#[test]
fn clip_words_follow_the_speed() {
    let clip = clip(0, 0, 100, Rational::new(2, 1));
    let placed = clip_words(&clip, FPS, &[word(2.0, 2.4, "fast")]);
    assert_eq!((placed[0].start, placed[0].end), (25.0, 30.0));
}

#[test]
fn a_frozen_or_disabled_clip_says_nothing() {
    let mut frozen = clip(0, 0, 100, Rational::one());
    frozen.freeze = Some(0);
    assert!(clip_words(&frozen, FPS, &[word(1.0, 1.5, "x")]).is_empty());
    let mut disabled = clip(0, 0, 100, Rational::one());
    disabled.disabled = true;
    assert!(clip_words(&disabled, FPS, &[word(1.0, 1.5, "x")]).is_empty());
}

fn words_cut(words: &[TimelineWord], first: usize, last: usize) -> (FrameIdx, FrameIdx) {
    let tokens: Vec<_> = (0..words.len()).map(Token::Word).collect();
    tokens_cut(words, &tokens, first, last, FPS)
}

#[test]
fn a_cut_goes_from_the_middle_of_the_gap_before_to_the_middle_of_the_gap_after() {
    let words = [
        placed(0.0, 10.0),
        placed(20.0, 30.0),
        placed(31.0, 40.0),
        placed(60.0, 70.0),
    ];
    assert_eq!(words_cut(&words, 1, 2), (15, 50));
    assert_eq!(words_cut(&words, 2, 2), (31, 50));
}

#[test]
fn a_cut_with_no_word_on_a_side_keeps_a_short_edge() {
    let words = [placed(10.0, 20.0), placed(30.0, 40.0)];
    // 0.15 s at 25 fps is 3.75 frames.
    assert_eq!(words_cut(&words, 0, 0), (6, 25));
    assert_eq!(words_cut(&words, 1, 1), (25, 44));
    assert_eq!(words_cut(&[placed(1.0, 2.0)], 0, 0), (0, 6));
}

#[test]
fn only_long_silences_are_pause_tokens() {
    // Gaps of 0.4 s and 0.8 s at 25 fps.
    let words = [placed(0.0, 10.0), placed(20.0, 30.0), placed(50.0, 60.0)];
    assert_eq!(
        tokens(&words, FPS),
        [
            Token::Word(0),
            Token::Word(1),
            Token::Pause(1),
            Token::Word(2)
        ]
    );
}

#[test]
fn a_cut_pause_keeps_a_short_silence_and_combines_with_words() {
    let words = [placed(0.0, 10.0), placed(20.0, 30.0), placed(80.0, 90.0)];
    let tokens = tokens(&words, FPS);
    // 0.3 s kept: 3.75 frames on each side.
    assert_eq!(tokens_cut(&words, &tokens, 2, 2, FPS), (34, 76));
    // A word and the pause after it.
    assert_eq!(tokens_cut(&words, &tokens, 1, 2, FPS), (15, 76));
    // The pause and the word after it.
    assert_eq!(tokens_cut(&words, &tokens, 2, 3, FPS), (34, 94));
}

#[test]
fn commits_of_two_workers_both_stay() {
    let dir = vv_media::test_support::TempDir::new("transcript-commit");
    let path = dir.path().join("t.json");
    let italian = language("it").unwrap();
    // Two workers loaded the empty cache; each commits its own span.
    commit(
        &path,
        italian.repo,
        (0.0, 10.0),
        vec![word(1.0, 1.5, "uno")],
    )
    .unwrap();
    let cache = commit(
        &path,
        italian.repo,
        (20.0, 30.0),
        vec![word(21.0, 21.5, "due")],
    )
    .unwrap();
    assert_eq!(cache.spans, [(0.0, 10.0), (20.0, 30.0)]);
    let texts: Vec<_> = cache.words.iter().map(|w| w.text.as_str()).collect();
    assert_eq!(texts, ["uno", "due"]);
    // Committing a span again replaces its words.
    let cache = commit(
        &path,
        italian.repo,
        (0.0, 10.0),
        vec![word(2.0, 2.5, "tre")],
    )
    .unwrap();
    let texts: Vec<_> = cache.words.iter().map(|w| w.text.as_str()).collect();
    assert_eq!(texts, ["tre", "due"]);
}

#[test]
fn a_gap_in_the_timestamps_stays_silent_in_the_samples() {
    let dir = vv_media::test_support::TempDir::new("transcript-gap");
    let path = dir.path().join("gap.mkv");
    // A tone, with 1 s missing from its timestamps at 2 s.
    vv_media::test_support::ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=16000:duration=4",
            "-af",
            "asetpts='if(gte(T,2),PTS+SR,PTS)'",
            "-c:a",
            "pcm_s16le",
        ],
        &path,
    );
    let samples = decode(&path, 0, 0.0..5.0).unwrap();
    let loud = |secs: f64| {
        let at = (secs * SAMPLE_RATE as f64) as usize;
        samples[at..at + 1600].iter().any(|s| s.abs() > 0.05)
    };
    assert!(loud(1.0) && !loud(2.4) && loud(3.5));
}

/// A video track, then an audio track playing media seconds 0-1 and 2-3 back
/// to back, at 25 fps.
fn two_takes() -> (Project, TimelineId) {
    let mut project = Project::default();
    let media = project.media_pool.insert(vv_core::MediaItem {
        path: "takes.wav".into(),
        meta: vv_core::MediaMeta {
            duration_frames: 100,
            fps: Rational::new(25, 1),
            width: 0,
            height: 0,
            has_video: false,
            has_audio: true,
            sample_rate: 48_000,
            channels: 1,
            audio_streams: 1,
            file: Default::default(),
        },
        content_hash: 7,
        compound: None,
        folder: None,
    });
    let mut audio = vv_core::Track::new(TrackKind::Audio);
    for (source_in, at) in [(0, 0), (50, 25)] {
        audio.clips.push(Clip::from_source_range(
            project.alloc_clip_id(),
            ClipSource::Media(media),
            source_in,
            source_in + 25,
            at,
            Rational::one(),
        ));
    }
    let timeline = project.timelines.insert(Timeline {
        name: "t".into(),
        fps: Rational::new(25, 1),
        resolution: (64, 48),
        tracks: vec![vv_core::Track::new(TrackKind::Video), audio],
        markers: Vec::new(),
        master: Default::default(),
    });
    (project, timeline)
}

#[test]
fn a_track_needs_only_what_its_clips_play_inside_the_window() {
    let (project, timeline) = two_takes();
    assert_eq!(spoken_track(&project.timelines[timeline]), Some(1));
    let needs = track_needs(&project, timeline, 1, 10..50, 0);
    assert_eq!(needs.len(), 1);
    assert_eq!(needs[0].key, (7, 0));
    assert_eq!(needs[0].ranges, vec![0.4..1.0, 2.0..3.0]);

    let (mut project, timeline) = two_takes();
    project.timelines[timeline].tracks[1].clips[0].disabled = true;
    let needs = track_needs(&project, timeline, 1, 0..50, 0);
    assert_eq!(
        needs[0].ranges,
        vec![2.0..3.0],
        "a disabled clip plays nothing"
    );
}

#[test]
fn track_words_are_where_the_timeline_plays_them() {
    let (project, timeline) = two_takes();
    let words = [
        word(0.2, 0.4, "a"),
        word(1.2, 1.4, "cut"),
        word(2.2, 2.4, "b"),
    ];
    let placed = track_words(
        &project,
        timeline,
        1,
        |key| (key == (7, 0)).then_some(&words[..]),
        |_| None,
    );
    let found: Vec<_> = placed
        .iter()
        .map(|w| (w.text.as_str(), w.start.round(), w.end.round()))
        .collect();
    assert_eq!(found, [("a", 5.0, 10.0), ("b", 30.0, 35.0)]);
}

/// One clip split in two back to back, the cut crossing the word at media
/// second 1.0: the halves are a plain split, so the word is listed once,
/// spanning both.
#[test]
fn a_split_clip_lists_a_word_once_spanning_both_halves() {
    let mut project = Project::default();
    let media = project.media_pool.insert(vv_core::MediaItem {
        path: "split.wav".into(),
        meta: vv_core::MediaMeta {
            duration_frames: 100,
            fps: Rational::new(25, 1),
            width: 0,
            height: 0,
            has_video: false,
            has_audio: true,
            sample_rate: 48_000,
            channels: 1,
            audio_streams: 1,
            file: Default::default(),
        },
        content_hash: 7,
        compound: None,
        folder: None,
    });
    let mut audio = vv_core::Track::new(TrackKind::Audio);
    for (source_in, source_out, at) in [(0, 25, 0), (25, 50, 25)] {
        audio.clips.push(Clip::from_source_range(
            project.alloc_clip_id(),
            ClipSource::Media(media),
            source_in,
            source_out,
            at,
            Rational::one(),
        ));
    }
    let timeline = project.timelines.insert(Timeline {
        name: "t".into(),
        fps: Rational::new(25, 1),
        resolution: (64, 48),
        tracks: vec![audio],
        markers: Vec::new(),
        master: Default::default(),
    });
    let words = [word(0.9, 1.1, "split")];
    let placed = track_words(
        &project,
        timeline,
        0,
        |key| (key == (7, 0)).then_some(&words[..]),
        |_| None,
    );
    assert_eq!(placed.len(), 1);
    assert_eq!(placed[0].text, "split");
    // From the first half's start to the second half's end: 22.5..27.5.
    assert!((placed[0].start - 22.5).abs() < 1e-9, "{}", placed[0].start);
    assert!((placed[0].end - 27.5).abs() < 1e-9, "{}", placed[0].end);
}

/// One clip split at frames 25 and 26: the one-frame middle piece plays too
/// little of the word at media 0.8–1.44 s to list it, but the source runs on
/// unbroken, so the word is still listed once.
#[test]
fn a_word_across_a_one_frame_piece_of_a_split_is_listed_once() {
    let mut project = Project::default();
    let media = project.media_pool.insert(vv_core::MediaItem {
        path: "split.wav".into(),
        meta: vv_core::MediaMeta {
            duration_frames: 100,
            fps: Rational::new(25, 1),
            width: 0,
            height: 0,
            has_video: false,
            has_audio: true,
            sample_rate: 48_000,
            channels: 1,
            audio_streams: 1,
            file: Default::default(),
        },
        content_hash: 7,
        compound: None,
        folder: None,
    });
    let mut audio = vv_core::Track::new(TrackKind::Audio);
    for (source_in, source_out) in [(0, 25), (25, 26), (26, 50)] {
        audio.clips.push(Clip::from_source_range(
            project.alloc_clip_id(),
            ClipSource::Media(media),
            source_in,
            source_out,
            source_in,
            Rational::one(),
        ));
    }
    let timeline = project.timelines.insert(Timeline {
        name: "t".into(),
        fps: Rational::new(25, 1),
        resolution: (64, 48),
        tracks: vec![audio],
        markers: Vec::new(),
        master: Default::default(),
    });
    let words = [word(0.8, 1.44, "parola")];
    let placed = track_words(
        &project,
        timeline,
        0,
        |key| (key == (7, 0)).then_some(&words[..]),
        |_| None,
    );
    let found: Vec<_> = placed
        .iter()
        .map(|w| (w.text.as_str(), w.start.round(), w.end.round()))
        .collect();
    assert_eq!(found, [("parola", 20.0, 36.0)]);
}

/// Two clips back to back on one stream: the first plays media 0–2 s, the
/// second 2–4 s, at 25 fps — the shape a cut by words leaves: the second
/// clip starts right where the first one's last word ends.
fn clips_after_a_cut() -> (Project, TimelineId) {
    let mut project = Project::default();
    let media = project.media_pool.insert(vv_core::MediaItem {
        path: "cut.wav".into(),
        meta: vv_core::MediaMeta {
            duration_frames: 100,
            fps: Rational::new(25, 1),
            width: 0,
            height: 0,
            has_video: false,
            has_audio: true,
            sample_rate: 48_000,
            channels: 1,
            audio_streams: 1,
            file: Default::default(),
        },
        content_hash: 8,
        compound: None,
        folder: None,
    });
    let mut audio = vv_core::Track::new(TrackKind::Audio);
    for (source_in, source_out, at) in [(0, 50, 0), (50, 100, 50)] {
        audio.clips.push(Clip::from_source_range(
            project.alloc_clip_id(),
            ClipSource::Media(media),
            source_in,
            source_out,
            at,
            Rational::one(),
        ));
    }
    let timeline = project.timelines.insert(Timeline {
        name: "t".into(),
        fps: Rational::new(25, 1),
        resolution: (64, 48),
        tracks: vec![audio],
        markers: Vec::new(),
        master: Default::default(),
    });
    (project, timeline)
}

/// Speech over the whole first 2.3 s: past "uno"'s end, into the clip the
/// cut left after it.
fn speech_past_a_word_end() -> SpeechAnalysis {
    SpeechAnalysis {
        probabilities: std::iter::repeat_n(0.9, 72)
            .chain(std::iter::repeat_n(0.0, 53))
            .collect(),
        levels_db: std::iter::repeat_n(-20.0, 72)
            .chain(std::iter::repeat_n(-60.0, 53))
            .collect(),
    }
}

/// The speech a cut left after a word's end: no word of the clip lists it,
/// so it is "[?]", however little of the word's widening reaches into it.
#[test]
fn track_words_marks_the_speech_a_cut_left_after_a_word() {
    let (project, timeline) = clips_after_a_cut();
    let words = [word(0.2, 1.9, "uno")];
    let speech = speech_past_a_word_end();
    let placed = track_words(
        &project,
        timeline,
        0,
        |key| (key == (8, 0)).then_some(&words[..]),
        |key| (key == (8, 0)).then_some(Arc::new(speech.clone())),
    );
    let texts: Vec<_> = placed.iter().map(|w| w.text.as_str()).collect();
    assert_eq!(texts, ["uno", "[?]"], "{placed:?}");
    // The stretch 2.0–2.304 s of the second clip's media: frames 50..57.6.
    assert!((placed[1].start - 50.0).abs() < 1e-9, "{}", placed[1].start);
    assert!((placed[1].end - 57.6).abs() < 1e-9, "{}", placed[1].end);
    assert_eq!(placed[1].confidence, 0.0);
}

/// A word of the clip covers the stretch: nothing is marked.
#[test]
fn track_words_marks_nothing_when_a_word_of_the_clip_covers_it() {
    let (project, timeline) = clips_after_a_cut();
    let words = [word(0.2, 1.9, "uno"), word(2.0, 2.3, "dopo")];
    let speech = speech_past_a_word_end();
    let placed = track_words(
        &project,
        timeline,
        0,
        |key| (key == (8, 0)).then_some(&words[..]),
        |key| (key == (8, 0)).then_some(Arc::new(speech.clone())),
    );
    let texts: Vec<_> = placed.iter().map(|w| w.text.as_str()).collect();
    assert_eq!(texts, ["uno", "dopo"], "{placed:?}");
}

/// The missed end of a word widens it, up to its clip's edge: past it the
/// next clip lists no word, so its part stays "[?]".
#[test]
fn track_words_widens_a_word_over_its_missed_end() {
    let (project, timeline) = clips_after_a_cut();
    let words = [word(0.2, 1.5, "uno")];
    let speech = speech_past_a_word_end();
    let placed = track_words(
        &project,
        timeline,
        0,
        |key| (key == (8, 0)).then_some(&words[..]),
        |key| (key == (8, 0)).then_some(Arc::new(speech.clone())),
    );
    let texts: Vec<_> = placed.iter().map(|w| w.text.as_str()).collect();
    assert_eq!(texts, ["uno", "[?]"], "{placed:?}");
    assert!((placed[0].end - 50.0).abs() < 1e-9, "{}", placed[0].end);
}

fn guess(start: f64, end: f64, text: &str, confidence: f32) -> Word {
    Word {
        confidence,
        ..word(start, end, text)
    }
}

#[test]
fn an_unheard_item_carries_the_guess_read_in_it() {
    let (project, timeline) = clips_after_a_cut();
    let words = [word(0.2, 1.9, "uno")];
    let guesses = [guess(2.05, 2.25, "due", 0.9)];
    let speech = speech_past_a_word_end();
    let placed = track_words_guessed(
        &project,
        timeline,
        0,
        |key| (key == (8, 0)).then_some(&words[..]),
        |key| (key == (8, 0)).then_some(Arc::new(speech.clone())),
        |key| (key == (8, 0)).then_some(&guesses[..]),
    );
    let texts: Vec<_> = placed.iter().map(|w| w.text.as_str()).collect();
    assert_eq!(texts, ["uno", "[? due]"], "{placed:?}");
    assert_eq!(placed[1].confidence, 0.0);
}

/// Guesses are keyed by media time: after a cut into the stretch, the
/// cached ones still inside it stay and no guess is read again.
#[test]
fn a_cut_into_unheard_speech_keeps_the_guesses_still_inside() {
    let (mut project, timeline) = clips_after_a_cut();
    let clips = &mut project.timelines[timeline].tracks[0].clips;
    let cut = Clip::from_source_range(
        clips[1].id,
        clips[1].source.clone(),
        51,
        100,
        50,
        Rational::one(),
    );
    clips[1] = cut;
    let words = [word(0.2, 1.9, "uno")];
    let guesses = [guess(1.98, 2.06, "ehm", 0.9), guess(2.1, 2.28, "tre", 0.9)];
    let speech = speech_past_a_word_end();
    let placed = track_words_guessed(
        &project,
        timeline,
        0,
        |key| (key == (8, 0)).then_some(&words[..]),
        |key| (key == (8, 0)).then_some(Arc::new(speech.clone())),
        |key| (key == (8, 0)).then_some(&guesses[..]),
    );
    let texts: Vec<_> = placed.iter().map(|w| w.text.as_str()).collect();
    assert_eq!(texts, ["uno", "[? tre]"], "{placed:?}");
}

#[test]
fn a_guess_keeps_the_sure_words_whose_middle_is_inside() {
    let guesses = [
        guess(0.8, 1.1, "prima", 0.9),
        guess(1.1, 1.4, "va", 0.9),
        guess(1.4, 1.6, "h", 0.5),
        guess(1.6, 2.2, "bene", 0.7),
    ];
    assert_eq!(unheard_text(&guesses, (1.0, 2.0)), "[? va bene]");
    assert_eq!(unheard_text(&guesses[2..3], (1.0, 2.0)), "[?]");
    assert_eq!(unheard_text(&[], (1.0, 2.0)), "[?]");
}

#[test]
fn unheard_items_are_told_apart_from_words() {
    assert!(is_unheard("[?]"));
    assert!(is_unheard("[? va bene]"));
    assert!(!is_unheard("[nota]"));
    assert!(!is_unheard("va"));
    assert_eq!(unheard_guess("[? va bene]"), ["va", "bene"]);
    assert!(unheard_guess("[?]").is_empty());
    assert!(unheard_guess("bene").is_empty());
}

/// Without the CTC weights on disk nothing is guessed, and nothing is
/// downloaded: `read` is never called.
#[test]
fn nothing_is_guessed_without_the_weights() {
    let italian = language("it");
    assert!(pick_guess_language(italian, || None, |_| false).is_none());
    assert!(pick_guess_language(None, || italian, |_| false).is_none());
    assert_eq!(
        pick_guess_language(None, || italian, |_| true).map(|l| l.code),
        Some("it")
    );
    let speech = speech_past_a_word_end();
    let mut read = 0;
    read_unheard(None, &[], &speech, 0.0..5.0, |_| {
        read += 1;
        Ok(())
    })
    .unwrap();
    assert_eq!(read, 0);
}

/// Only stretches that stay "[?]" are read, never a word's missed end.
#[test]
fn only_unheard_stretches_are_read() {
    let speech = speech_past_a_word_end();
    let mut read = Vec::new();
    read_unheard(language("it"), &[], &speech, 0.0..5.0, |r| {
        read.push(r);
        Ok(())
    })
    .unwrap();
    assert_eq!(read.len(), 1, "{read:?}");
    read.clear();
    let words = [word(0.0, 2.0, "uno")];
    read_unheard(language("it"), &words, &speech, 0.0..5.0, |r| {
        read.push(r);
        Ok(())
    })
    .unwrap();
    assert!(read.is_empty(), "{read:?}");
}

/// The whole session path on a real clip, through the engine the build
/// picks (Parakeet on the GPU with the feature), twice in one process:
/// the second call loads the model again.
/// `cargo test -p vv-session --features parakeet-webgpu -- --ignored --nocapture`.
#[test]
#[ignore]
fn a_headless_transcript_of_a_real_clip() {
    use std::time::{SystemTime, UNIX_EPOCH};

    let wav = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap()
        .join(".cache/venturi/bench-audio/a-2026-09-24_09-22-47.wav");
    let language = language("it").unwrap();
    let engine = engine();
    // Fresh hashes per run: caches left by an earlier run would skip the
    // model load and the decoding.
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u64
        ^ (u64::from(std::process::id()) << 32);
    let mut cache_files = Vec::new();
    let result = (|| -> Result<(), String> {
        for step in 0..2u64 {
            let content_hash = unique + step;
            // The cache file name, as `media_transcript` derives it.
            let language = (engine == Engine::Ctc).then_some(language);
            cache_files.push(cache_path(content_hash, 0, language, engine).unwrap());
            let words = media_transcript(
                &wav,
                content_hash,
                0,
                engine,
                language,
                0.0..30.0,
                |progress| {
                    if let Progress::Transcribing { secs, total } = progress {
                        eprintln!("{secs:.1}/{total:.1} s");
                    }
                    ControlFlow::Continue(())
                },
            )?;
            for w in &words {
                println!(
                    "{:8.2} {:8.2} {:.2} {}",
                    w.start, w.end, w.confidence, w.text
                );
            }
        }
        Ok(())
    })();
    for file in &cache_files {
        let _ = std::fs::remove_file(file);
        let _ = std::fs::remove_file(file.with_extension("lock"));
    }
    result.unwrap();
}
