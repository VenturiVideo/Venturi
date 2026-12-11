use super::*;
use vv_core::ClipId;

const FPS: f64 = 25.0;

fn item(start: f64, end: f64, text: &str) -> TimelineWord {
    TimelineWord {
        start,
        end,
        text: text.into(),
        confidence: 1.0,
        clip: ClipId(1),
    }
}

/// Levels per window: `loud` except over `quiet`, where `quiet_level`.
fn levels(total: usize, quiet: std::ops::Range<usize>, quiet_level: f32) -> Vec<f32> {
    (0..total)
        .map(|w| {
            if quiet.contains(&w) {
                quiet_level
            } else {
                -20.0
            }
        })
        .collect()
}

#[test]
fn a_dropped_phrase_is_cut_whole_with_half_a_max_pause_kept_on_each_side() {
    let items = [
        item(0.0, 10.0, "uno"),
        item(25.0, 30.0, "brutto"),
        item(35.0, 45.0, "tre"),
    ];
    let plan = plan_word_cuts(&items, &[[25, 30]], 0.4, FPS, 45, &[]);
    // max_pause is 10 frames at 25 fps: the gap [10, 35] keeps 5 frames on
    // each side of the dropped item, which the cut contains whole.
    assert_eq!(plan.cuts, [(15, 30)]);
    assert_eq!(plan.dropped, ["brutto"]);
    assert!(plan.not_removed.is_empty());
}

#[test]
fn a_long_pause_between_kept_words_shrinks_to_max_pause() {
    let items = [item(0.0, 10.0, "uno"), item(30.0, 40.0, "due")];
    let plan = plan_word_cuts(&items, &[], 0.4, FPS, 40, &[]);
    // The 20-frame gap [10, 30] keeps 5 frames on each side.
    assert_eq!(plan.cuts, [(15, 25)]);
    assert!(plan.dropped.is_empty());
}

#[test]
fn an_empty_remove_only_shortens_pauses() {
    let items = [
        item(0.0, 10.0, "uno"),
        item(30.0, 40.0, "due"),
        item(46.0, 56.0, "tre"),
    ];
    let plan = plan_word_cuts(&items, &[], 0.4, FPS, 56, &[]);
    // The 20-frame gap shrinks; the 6-frame one is a pause already short
    // enough and stays.
    assert_eq!(plan.cuts, [(15, 25)]);
    assert!(plan.dropped.is_empty());
}

#[test]
fn the_first_and_last_kept_items_keep_half_a_max_pause() {
    let items = [item(20.0, 30.0, "uno"), item(60.0, 70.0, "tre")];
    let plan = plan_word_cuts(&items, &[], 0.4, FPS, 100, &[]);
    // 5 frames kept before the first and after the last item; the gap
    // [30, 60] shrinks to max_pause too.
    assert_eq!(plan.cuts, [(0, 15), (35, 55), (75, 100)]);
}

#[test]
fn an_item_is_dropped_only_when_its_middle_is_inside_a_remove_range() {
    let items = [
        item(0.0, 10.0, "uno"),
        item(18.0, 32.0, "largo"),
        item(40.0, 50.0, "tre"),
    ];
    // "largo" sticks out of the range, but its middle (25) is before it:
    // it stays, and the 8-frame gaps are pauses already short enough.
    let plan = plan_word_cuts(&items, &[[26, 30]], 0.4, FPS, 50, &[]);
    assert!(plan.dropped.is_empty());
    assert!(plan.cuts.is_empty());
}

/// A restart inside a phrase: the dropped word sits right where the kept
/// one ends, so the cut is planned over it and its edges move to the
/// quietest windows, never into the kept words' inner spans.
#[test]
fn a_restart_with_no_gap_is_cut_to_the_quietest_audio() {
    let items = [
        item(0.0, 30.0, "ma"),
        item(30.0, 40.0, "poi"),
        item(40.0, 50.0, "bello"),
    ];
    let loud = levels(200, 38..42, -60.0);
    let clips = [ClipAudio {
        span: (0, 50),
        media_at_start: 0.0,
        frames_per_media_sec: FPS,
        levels_db: &loud,
        speech_probs: &[],
        crossing_rates: &[],
    }];
    let plan = plan_word_cuts(&items, &[[30, 40]], 0.4, FPS, 50, &clips);
    // The kept "ma" ends at 30 and its protected span at 27.5: the start
    // edge moves to the centre of the quietest window before 30 (window 38,
    // frames 30.4..31.2), the end edge to the quietest before 42.5, held at
    // "poi".end - 0.1 s = 37.5 (the first window of the search, centred at
    // 37.55).
    assert_eq!(plan.cuts, [(31, 38)]);
    assert_eq!(plan.dropped, ["poi"]);
    assert!(
        plan.cuts[0].0 as f64 > 30.0 - WORD_MARGIN_SECS * FPS,
        "inside \"ma\""
    );
}

#[test]
fn an_edge_near_a_clip_edge_snaps_to_it() {
    let items = [
        item(0.0, 90.0, "uno"),
        item(92.0, 100.0, "brutto"),
        item(104.0, 200.0, "tre"),
    ];
    // Two clips back to back, no levels: the edges stay where planned.
    let quiet = Vec::new();
    let clips = [
        ClipAudio {
            span: (0, 100),
            media_at_start: 0.0,
            frames_per_media_sec: FPS,
            levels_db: &quiet,
            speech_probs: &[],
            crossing_rates: &[],
        },
        ClipAudio {
            span: (100, 200),
            media_at_start: 0.0,
            frames_per_media_sec: FPS,
            levels_db: &quiet,
            speech_probs: &[],
            crossing_rates: &[],
        },
    ];
    // The gap [90, 104] keeps 3 frames on each side of the dropped item:
    // the cut is planned [92, 101], and its end edge snaps onto the clip
    // edge at 100 instead of leaving a 1-frame clip.
    let plan = plan_word_cuts(&items, &[[92, 100]], 0.4, FPS, 200, &clips);
    assert_eq!(plan.cuts, [(92, 100)]);
    assert_eq!(plan.dropped, ["brutto"]);
}

#[test]
fn dropping_every_item_cuts_nothing() {
    let items = [item(10.0, 20.0, "uno"), item(30.0, 40.0, "due")];
    let plan = plan_word_cuts(&items, &[[0, 100]], 0.4, FPS, 50, &[]);
    // Nothing kept: nothing cut, so every item answers as not removed.
    assert!(plan.dropped.is_empty());
    assert_eq!(plan.not_removed, ["uno", "due"]);
    assert!(plan.cuts.is_empty());
}

#[test]
fn remove_covers_all_when_every_middle_falls_inside_a_range() {
    let items = [item(10.0, 20.0, "uno"), item(30.0, 40.0, "due")];
    assert!(remove_covers_all(&items, &[[0, 100]]));
    // One item's middle outside: something would be kept.
    assert!(!remove_covers_all(&items, &[[0, 35]]));
    // No items, no ranges: nothing covered.
    assert!(!remove_covers_all(&[], &[[0, 100]]));
    assert!(!remove_covers_all(&items, &[]));
}

/// A dropped word with a window quieter than the gap before it: the start
/// edge may shave the word's outer 0.1 s margin, never move into it.
#[test]
fn a_quieter_window_inside_a_dropped_word_does_not_pull_the_start_edge_into_it() {
    let items = [
        item(0.0, 30.0, "ma"),
        item(34.0, 40.0, "poi"),
        item(44.0, 50.0, "bello"),
    ];
    // The planned cut is exactly "poi" [34, 40]. Window 46 (frames
    // 36.8..37.6) is the only quiet one, inside "poi": unbound, the start
    // edge search [31, 37] would end at its clipped centre 36.9; the bound
    // at "poi".start + 0.1 s = 36.5 keeps it out (the first window of the
    // search, centred at 31.1). The end edge takes the quiet window's
    // clipped centre 37.55, at or after "poi".end - 0.1 s.
    let loud = levels(200, 46..47, -60.0);
    let clips = [ClipAudio {
        span: (0, 50),
        media_at_start: 0.0,
        frames_per_media_sec: FPS,
        levels_db: &loud,
        speech_probs: &[],
        crossing_rates: &[],
    }];
    let plan = plan_word_cuts(&items, &[[34, 40]], 0.4, FPS, 50, &clips);
    assert_eq!(plan.cuts, [(31, 38)]);
    assert_eq!(plan.dropped, ["poi"]);
    let start_bound = 34.0 + WORD_MARGIN_SECS * FPS;
    assert!(
        (plan.cuts[0].0 as f64) <= start_bound,
        "start edge inside \"poi\""
    );
}

/// The same for the end edge: a window quieter than the gap after the
/// dropped word, and the edge stays at or after the word's end - 0.1 s.
#[test]
fn a_quieter_window_inside_a_dropped_word_does_not_pull_the_end_edge_into_it() {
    let items = [
        item(0.0, 26.0, "ma"),
        item(30.0, 36.0, "poi"),
        item(40.0, 50.0, "bello"),
    ];
    // The planned cut is exactly "poi" [30, 36]. Window 41 (frames
    // 32.8..33.6) is the only quiet one, inside "poi": unbound, the end
    // edge search [33, 39] would end at its clipped centre 33.3; the bound
    // at "poi".end - 0.1 s = 33.5 keeps it out (the first window of the
    // search, centred at 33.55).
    let loud = levels(200, 41..42, -60.0);
    let clips = [ClipAudio {
        span: (0, 50),
        media_at_start: 0.0,
        frames_per_media_sec: FPS,
        levels_db: &loud,
        speech_probs: &[],
        crossing_rates: &[],
    }];
    let plan = plan_word_cuts(&items, &[[30, 36]], 0.4, FPS, 50, &clips);
    assert_eq!(plan.cuts, [(27, 34)]);
    assert_eq!(plan.dropped, ["poi"]);
    let end_bound = 36.0 - WORD_MARGIN_SECS * FPS;
    assert!(
        (plan.cuts[0].1 as f64) >= end_bound,
        "end edge inside \"poi\""
    );
}

/// A dropped item next to the head/tail kept half-pause is removed whole:
/// the head and tail cuts reach it instead of leaving its middle inside
/// the kept margin.
#[test]
fn a_dropped_item_next_to_the_head_or_tail_margin_is_removed_whole() {
    let items = [
        item(10.0, 19.0, "uno"),
        item(20.0, 30.0, "due"),
        item(34.0, 43.0, "tre"),
    ];
    // "uno" and "tre" are dropped, "due" is the only kept item. The head
    // cut would stop at 20 - 5 = 15 and the tail one would start at
    // 30 + 5 = 35, leaving "uno" and "tre" slivers in the kept margins:
    // they extend to the dropped items' bounds instead.
    let plan = plan_word_cuts(&items, &[[10, 19], [34, 43]], 0.4, FPS, 50, &[]);
    assert_eq!(plan.cuts, [(0, 19), (34, 50)]);
    assert_eq!(plan.dropped, ["uno", "tre"]);
}

#[test]
fn a_pause_slightly_over_max_pause_is_left_alone() {
    let items = [item(0.0, 10.0, "uno"), item(22.0, 32.0, "due")];
    // The 12-frame pause exceeds max_pause (10 frames at 25 fps) by 2,
    // less than MIN_PAUSE_CUT_SECS: left alone.
    let plan = plan_word_cuts(&items, &[], 0.4, FPS, 32, &[]);
    assert!(plan.cuts.is_empty());
    assert!(plan.dropped.is_empty());
}

/// Cause (b): a second pass over a timeline a previous plan already
/// cleaned — the pauses sit at `max_pause` plus the few frames refinement
/// left over, the clip edges are where the previous cuts were: nothing
/// left to cut.
#[test]
fn a_second_pass_on_the_cleaned_timeline_cuts_nothing() {
    let items = [item(0.0, 10.0, "uno"), item(23.0, 33.0, "due")];
    let quiet = Vec::new();
    let clips = [
        ClipAudio {
            span: (0, 12),
            media_at_start: 0.0,
            frames_per_media_sec: FPS,
            levels_db: &quiet,
            speech_probs: &[],
            crossing_rates: &[],
        },
        ClipAudio {
            span: (12, 33),
            media_at_start: 0.0,
            frames_per_media_sec: FPS,
            levels_db: &quiet,
            speech_probs: &[],
            crossing_rates: &[],
        },
    ];
    // The 13-frame pause is over max_pause by 0.12 s: not cut again near
    // the clip edge at 12.
    let plan = plan_word_cuts(&items, &[], 0.4, FPS, 33, &clips);
    assert!(plan.cuts.is_empty());
}

#[test]
fn an_edge_five_frames_from_a_clip_edge_snaps_to_it() {
    let items = [item(0.0, 40.0, "uno"), item(70.0, 100.0, "due")];
    let quiet = Vec::new();
    let clips = [
        ClipAudio {
            span: (0, 65),
            media_at_start: 0.0,
            frames_per_media_sec: 50.0,
            levels_db: &quiet,
            speech_probs: &[],
            crossing_rates: &[],
        },
        ClipAudio {
            span: (65, 100),
            media_at_start: 0.0,
            frames_per_media_sec: 50.0,
            levels_db: &quiet,
            speech_probs: &[],
            crossing_rates: &[],
        },
    ];
    // At 50 fps the 30-frame gap shrinks to the planned cut [50, 60]; its
    // end edge sits 5 frames (0.1 s) from the clip edge at 65 with only
    // pause between, and snaps onto it instead of leaving a 5-frame
    // island.
    let plan = plan_word_cuts(&items, &[], 0.4, 50.0, 100, &clips);
    assert_eq!(plan.cuts, [(50, 65)]);
}

#[test]
fn two_cuts_four_frames_apart_stay_apart_for_a_short_kept_word() {
    let items = [
        item(0.0, 10.0, "uno"),
        item(19.0, 20.0, "bello"),
        item(29.0, 40.0, "tre"),
    ];
    // At 30 fps both 9-frame pauses exceed max_pause + MIN_PAUSE_CUT_SECS
    // (7.5 frames): the cuts are planned [11.5, 17.5] and [21.5, 27.5], 4
    // frames apart. "bello" is one frame — shorter than twice the word
    // margin — but its middle third is protected: the cuts stay apart.
    let plan = plan_word_cuts(&items, &[], 0.1, 30.0, 40, &[]);
    assert_eq!(plan.cuts, [(12, 18), (22, 28)]);
}

/// Two cuts 4 frames apart (under `MIN_PAUSE_CUT_SECS` at 60 fps) with a
/// 6-frame kept word between: merging them into one range would swallow the
/// word, so the middle third keeps them apart.
#[test]
fn two_cuts_four_frames_apart_do_not_merge_across_a_six_frame_kept_word() {
    let word = item(10.0, 16.0, "Si");
    let holes = [protected_span(&word, WORD_MARGIN_SECS * 60.0)];
    let mut cuts = vec![(0, 10), (14, 20)];
    merge(&mut cuts, &holes, 60.0);
    assert_eq!(cuts, [(0, 10), (14, 20)]);
}

/// A cut edge 8 frames from a clip edge with a 6-frame kept word between:
/// snapping onto the clip edge would cut the word whole, so the edge stays.
#[test]
fn a_six_frame_kept_word_between_an_edge_and_a_clip_edge_blocks_the_snap() {
    let items = [
        item(0.0, 10.0, "uno"),
        item(12.0, 32.0, "brutto"),
        item(34.0, 40.0, "Si"),
        item(50.0, 60.0, "tre"),
    ];
    let quiet = Vec::new();
    let clips = [
        ClipAudio {
            span: (0, 40),
            media_at_start: 0.0,
            frames_per_media_sec: 60.0,
            levels_db: &quiet,
            speech_probs: &[],
            crossing_rates: &[],
        },
        ClipAudio {
            span: (40, 60),
            media_at_start: 0.0,
            frames_per_media_sec: 60.0,
            levels_db: &quiet,
            speech_probs: &[],
            crossing_rates: &[],
        },
    ];
    // The gap [10, 34] is cut down to [12, 32]; its end edge sits 8 frames
    // from the clip edge at 40 with "Si" [34, 40] in between: no snap, the
    // word survives.
    let plan = plan_word_cuts(&items, &[[12, 32]], 0.4, 60.0, 60, &clips);
    assert_eq!(plan.cuts, [(12, 32)]);
    assert_eq!(plan.dropped, ["brutto"]);
}

/// A quiet audio window over the middle of a 6-frame kept word: the edge
/// never crosses the word's protected span — it takes an ordinary window on
/// its own side instead.
#[test]
fn refine_edge_does_not_move_into_a_six_frame_kept_words_middle() {
    let word = item(30.0, 36.0, "Si");
    let holes = [protected_span(&word, WORD_MARGIN_SECS * 60.0)];
    let quiet = levels(40, 17..18, -60.0);
    let clips = [ClipAudio {
        span: (0, 60),
        media_at_start: 0.0,
        frames_per_media_sec: 60.0,
        levels_db: &quiet,
        speech_probs: &[],
        crossing_rates: &[],
    }];
    // Window 17 (frames 32.64..34.56) minus the protected span (32, 34)
    // would centre the edge at 34.28, across the hole: the edge takes the
    // first ordinary window of the search instead, staying below the hole.
    let edge = refine_edge(30.0, f64::NEG_INFINITY..f64::INFINITY, &holes, &clips, 60.0);
    assert!(
        edge < 32.0,
        "edge {edge} crossed into the word's protected middle third [32, 34]"
    );
}

/// The same for an edge exactly at the hole's start: the window's part past
/// the protected span centres beyond it, and the edge stays below the hole.
#[test]
fn refine_edge_does_not_move_past_a_hole_starting_at_the_edge() {
    let word = item(30.0, 36.0, "Si");
    let holes = [protected_span(&word, WORD_MARGIN_SECS * 60.0)];
    let quiet = levels(40, 17..18, -60.0);
    let clips = [ClipAudio {
        span: (0, 60),
        media_at_start: 0.0,
        frames_per_media_sec: 60.0,
        levels_db: &quiet,
        speech_probs: &[],
        crossing_rates: &[],
    }];
    let edge = refine_edge(32.0, f64::NEG_INFINITY..f64::INFINITY, &holes, &clips, 60.0);
    assert!(
        edge < 32.0,
        "edge {edge} crossed into the word's protected middle third [32, 34]"
    );
}

/// The whole path of the bug above: the quietest window straddles the kept
/// word "Si"'s protected middle third, so the end edge falls back to the
/// first ordinary-level window instead of moving across the word.
#[test]
fn a_quiet_window_across_a_kept_words_middle_does_not_swallow_it() {
    let items = [
        item(0.0, 10.0, "uno"),
        item(12.0, 30.0, "brutto"),
        item(30.0, 36.0, "Si"),
        item(45.0, 55.0, "tre"),
    ];
    // Window 17 (frames 32.64..34.56) is the only quiet one, across "Si"'s
    // middle third (32, 34). The cut is planned [11, 30] with "Si" right
    // after it: the end edge takes the first ordinary window instead
    // (centred 24.48, rounded to 24), and the start edge the first window
    // past "uno"'s protected span (centred 7.175, rounded to 7).
    let quiet = levels(40, 17..18, -60.0);
    let clips = [ClipAudio {
        span: (0, 60),
        media_at_start: 0.0,
        frames_per_media_sec: 60.0,
        levels_db: &quiet,
        speech_probs: &[],
        crossing_rates: &[],
    }];
    let plan = plan_word_cuts(&items, &[[12, 30]], 0.4, 60.0, 60, &clips);
    assert_eq!(plan.cuts, [(7, 24)]);
    assert_eq!(plan.dropped, ["brutto"]);
}

/// The real bug: Parakeet gave the two spoken "A" of "A A seguito" nearly
/// the same bounds. Removing the first: the cut goes up to the dip in the
/// audio between the two utterances, and the kept "A"'s loud stretch after
/// the dip survives.
#[test]
fn an_overlapping_removal_before_a_kept_item_cuts_up_to_the_dip() {
    let items = [item(97.0, 113.0, "A"), item(100.0, 120.0, "A")];
    // Window 56 (frames 107.5..109.4) is the dip between the two loud
    // stretches; the clip is otherwise loud.
    let loud = levels(200, 56..57, -60.0);
    let clips = [ClipAudio {
        span: (0, 200),
        media_at_start: 0.0,
        frames_per_media_sec: 60.0,
        levels_db: &loud,
        speech_probs: &[],
        crossing_rates: &[],
    }];
    let plan = plan_word_cuts(&items, &[[97, 107]], 0.4, 60.0, 200, &clips);
    assert_eq!(plan.dropped, ["A"]);
    assert!(plan.not_removed.is_empty());
    // The cut ends at the dip (window 56 centred at 108.5, rounded to 108),
    // inside the overlap: the kept "A" is protected from the dip, not from
    // its transcript bounds.
    assert!(plan.cuts.contains(&(97, 108)));
    assert!(
        !plan
            .cuts
            .iter()
            .any(|&(s, e)| (s as f64) < 120.0 && (e as f64) > 109.0),
        "the kept \"A\"'s stretch after the dip was cut"
    );
}

/// A removal overlapping two kept items whose dip lies in the second one's
/// core: no cut is made there, and the item answers as not removed.
#[test]
fn an_overlapping_removal_whose_dip_is_in_another_kept_core_is_not_cut() {
    let items = [
        item(88.8, 122.4, "A"),
        item(96.0, 139.2, "B"),
        item(122.4, 151.2, "C"),
    ];
    // Window 68 (frames 130.6..132.5) is the only dip.
    let loud = levels(200, 68..69, -60.0);
    let clips = [ClipAudio {
        span: (0, 200),
        media_at_start: 0.0,
        frames_per_media_sec: 60.0,
        levels_db: &loud,
        speech_probs: &[],
        crossing_rates: &[],
    }];
    let plan = plan_word_cuts(&items, &[[117, 118]], 0.4, 60.0, 200, &clips);
    assert_eq!(plan.not_removed, ["B"]);
    assert!(plan.dropped.is_empty());
    let core = protected_span(&items[2], WORD_MARGIN_SECS * 60.0);
    assert!(
        !plan
            .cuts
            .iter()
            .any(|&(s, e)| (s as f64) < core.1 && (e as f64) > core.0),
        "a cut {:?} enters the kept \"C\"'s core {core:?}",
        plan.cuts
    );
}

/// Two removals around one kept item, both finding its only dip: the
/// second cut would erase the kept item, so it is not made.
#[test]
fn two_dip_cuts_never_erase_the_kept_item_between_them() {
    let items = [
        item(97.0, 113.0, "A"),
        item(100.0, 120.0, "B"),
        item(107.0, 127.0, "C"),
    ];
    let loud = levels(200, 56..57, -60.0);
    let clips = [ClipAudio {
        span: (0, 200),
        media_at_start: 0.0,
        frames_per_media_sec: 60.0,
        levels_db: &loud,
        speech_probs: &[],
        crossing_rates: &[],
    }];
    let plan = plan_word_cuts(&items, &[[104, 106], [116, 118]], 0.4, 60.0, 200, &clips);
    assert_eq!(plan.dropped, ["A"]);
    assert_eq!(plan.not_removed, ["C"]);
    let played: FrameIdx = (100..120)
        .filter(|&f| !plan.cuts.iter().any(|&(s, e)| s <= f && f < e))
        .count() as FrameIdx;
    assert!(played > 0, "the kept \"B\" is cut whole: {:?}", plan.cuts);
}

/// The same pair with flat levels: no dip between two loud stretches, so
/// nothing is cut for the item — and it answers as not removed.
#[test]
fn an_overlapping_removal_without_a_dip_is_reported_not_removed() {
    let items = [item(97.0, 113.0, "A"), item(100.0, 120.0, "A")];
    let flat = vec![-20.0; 200];
    let clips = [ClipAudio {
        span: (0, 200),
        media_at_start: 0.0,
        frames_per_media_sec: 60.0,
        levels_db: &flat,
        speech_probs: &[],
        crossing_rates: &[],
    }];
    let plan = plan_word_cuts(&items, &[[97, 107]], 0.4, 60.0, 200, &clips);
    assert!(plan.dropped.is_empty());
    assert_eq!(plan.not_removed, ["A"]);
    assert!(
        !plan
            .cuts
            .iter()
            .any(|&(s, e)| (s as f64) < 113.0 && (e as f64) > 97.0),
        "a cut was made for the uncuttable item"
    );
}

/// Removing the second of the pair: the cut starts at the dip, and the
/// kept first "A"'s stretch before it survives.
#[test]
fn an_overlapping_removal_after_a_kept_item_cuts_from_the_dip_on() {
    let items = [item(97.0, 113.0, "A"), item(100.0, 120.0, "A")];
    let loud = levels(200, 56..57, -60.0);
    let clips = [ClipAudio {
        span: (0, 200),
        media_at_start: 0.0,
        frames_per_media_sec: 60.0,
        levels_db: &loud,
        speech_probs: &[],
        crossing_rates: &[],
    }];
    // The range holds the second "A"'s middle (110) only.
    let plan = plan_word_cuts(&items, &[[107, 111]], 0.4, 60.0, 200, &clips);
    assert_eq!(plan.dropped, ["A"]);
    assert!(plan.not_removed.is_empty());
    // The cut starts at the dip (108.5 rounded to 108); the kept "A" is
    // protected up to there.
    assert!(plan.cuts.iter().any(|&(s, _)| s == 108));
    assert!(
        !plan
            .cuts
            .iter()
            .any(|&(s, e)| (s as f64) < 105.0 && (e as f64) > 100.0),
        "the kept \"A\"'s stretch before the dip was cut"
    );
}

/// Levels and speech probabilities over `secs`: room tone (-60 dB,
/// probability 0.02) except `regions`, each `(from_secs, to_secs, level,
/// prob)`.
fn audio(secs: f64, regions: &[(f64, f64, f32, f32)]) -> (Vec<f32>, Vec<f32>) {
    let windows = (secs / WINDOW_SECS).ceil() as usize;
    let mut levels_db = vec![-60.0; windows];
    let mut speech_probs = vec![0.02; windows];
    for &(from, to, level, prob) in regions {
        let first = (from / WINDOW_SECS).round() as usize;
        let last = ((to / WINDOW_SECS).round() as usize).min(windows);
        for window in first..last {
            levels_db[window] = level;
            speech_probs[window] = prob;
        }
    }
    (levels_db, speech_probs)
}

fn whole_clip<'a>(
    length: FrameIdx,
    levels_db: &'a [f32],
    speech_probs: &'a [f32],
) -> ClipAudio<'a> {
    ClipAudio {
        span: (0, length),
        media_at_start: 0.0,
        frames_per_media_sec: FPS,
        levels_db,
        speech_probs,
        crossing_rates: &[],
    }
}

/// True when the window under `frame` is louder than room tone.
fn sounds(levels_db: &[f32], frame: f64) -> bool {
    levels_db
        .get((frame / FPS / WINDOW_SECS).floor() as usize)
        .is_some_and(|&level| level > -55.0)
}

/// No cut edge lies inside a kept word's transcript span with sound on both
/// sides of it.
fn assert_no_edge_through_sound(plan: &CutPlan, kept: &[TimelineWord], levels_db: &[f32]) {
    for &(start, end) in &plan.cuts {
        for edge in [start as f64, end as f64] {
            for word in kept.iter().filter(|w| w.start < edge && edge < w.end) {
                assert!(
                    !(sounds(levels_db, edge - 0.5) && sounds(levels_db, edge + 0.5)),
                    "edge {edge} cuts through \"{}\": {:?}",
                    word.text,
                    plan.cuts
                );
            }
        }
    }
}

fn assert_untouched(plan: &CutPlan, from: f64, to: f64, what: &str) {
    assert!(
        !plan
            .cuts
            .iter()
            .any(|&(s, e)| (s as f64) < to && (e as f64) > from),
        "{what} [{from}, {to}] was cut: {:?}",
        plan.cuts
    );
}

/// Parakeet ends "tfstate" early: its last syllable, loud but with a low
/// speech probability, sounds 0.5 s past the transcript end. The pause after
/// it is measured from the end of the sound, so the syllable stays.
#[test]
fn a_kept_words_tail_past_its_transcript_end_is_not_cut() {
    let items = [
        item(0.0, 25.0, "uno"),
        item(50.0, 75.0, "tfstate"),
        item(150.0, 175.0, "due"),
    ];
    let (levels_db, speech_probs) = audio(
        7.0,
        &[
            (0.0, 1.0, -20.0, 0.9),
            (2.0, 3.0, -20.0, 0.9),
            (3.0, 3.5, -30.0, 0.2),
            (6.0, 7.0, -20.0, 0.9),
        ],
    );
    let clips = [whole_clip(175, &levels_db, &speech_probs)];
    let plan = plan_word_cuts(&items, &[], 0.3, FPS, 175, &clips);
    // The tail sounds to window 109 (frame 87.2), "due" from 150.4: the
    // pause between keeps 3.75 frames next to each, and so does the one
    // after "uno" (quiet from 24.8 to 50.4). Planned on the transcript
    // bounds, the second cut would start at 78.75, inside the tail.
    assert_eq!(plan.cuts, [(29, 47), (91, 147)]);
    assert_untouched(&plan, 75.0, 87.2, "the tail of \"tfstate\"");
    assert_no_edge_through_sound(&plan, &items, &levels_db);
}

/// Parakeet stretches "uno" over 2 s of silence, leaving a 2-frame gap to
/// "due": the silence is still a pause, shortened to `max_pause`, and the
/// cut stays out of both words' sound.
#[test]
fn a_silence_under_nearly_touching_transcript_bounds_is_shortened() {
    let items = [item(0.0, 100.0, "uno"), item(102.0, 200.0, "due")];
    let (levels_db, speech_probs) = audio(8.0, &[(0.0, 2.1, -20.0, 0.9), (4.1, 8.0, -20.0, 0.9)]);
    let clips = [whole_clip(200, &levels_db, &speech_probs)];
    let plan = plan_word_cuts(&items, &[], 0.3, FPS, 200, &clips);
    // Quiet from frame 52.8 to 102.4: 3.75 frames kept next to each sound.
    assert_eq!(plan.cuts, [(57, 99)]);
    assert_untouched(&plan, 0.0, 52.8, "\"uno\"'s sound");
    assert_untouched(&plan, 102.4, 200.0, "\"due\"'s sound");
    assert_no_edge_through_sound(&plan, &items, &levels_db);
}

/// A breath in the middle of a pause is louder than room tone without being
/// speech: the pause is shortened on both sides of it, the breath stays.
#[test]
fn a_breath_in_a_pause_is_not_trimmed() {
    let items = [item(0.0, 25.0, "uno"), item(75.0, 100.0, "due")];
    let (levels_db, speech_probs) = audio(
        4.0,
        &[
            (0.0, 1.0, -20.0, 0.9),
            (1.6, 2.0, -40.0, 0.1),
            (3.0, 4.0, -20.0, 0.9),
        ],
    );
    let clips = [whole_clip(100, &levels_db, &speech_probs)];
    let plan = plan_word_cuts(&items, &[], 0.3, FPS, 100, &clips);
    // Quiet over [24.8, 40] and [50.4, 75.2], the breath between.
    assert_eq!(plan.cuts, [(29, 36), (54, 71)]);
    assert_untouched(&plan, 40.0, 50.4, "the breath");
    assert_no_edge_through_sound(&plan, &items, &levels_db);
}

/// A clip with no quiet window: no pause is measured on its audio, and the
/// transcript gaps are not used instead.
#[test]
fn a_noisy_clip_gets_no_pause_cuts() {
    let items = [item(0.0, 25.0, "uno"), item(75.0, 100.0, "due")];
    let windows = (4.0 / WINDOW_SECS).ceil() as usize;
    let levels_db: Vec<f32> = (0..windows)
        .map(|w| if w % 2 == 0 { -31.0 } else { -29.0 })
        .collect();
    let speech_probs = vec![0.1; windows];
    let clips = [whole_clip(100, &levels_db, &speech_probs)];
    let plan = plan_word_cuts(&items, &[], 0.3, FPS, 100, &clips);
    assert!(plan.cuts.is_empty(), "{:?}", plan.cuts);
}

/// A removed word right after a kept word whose sound outlasts its
/// transcript end: the cut starts in the quiet after that sound, not where
/// the transcript bounds would put it.
#[test]
fn a_removal_edge_moves_to_the_quiet_after_a_kept_words_tail() {
    let items = [
        item(0.0, 25.0, "uno"),
        item(37.5, 62.5, "brutto"),
        item(67.5, 92.5, "tre"),
    ];
    let (levels_db, speech_probs) = audio(
        4.0,
        &[
            (0.0, 1.3, -20.0, 0.9),
            (1.5, 2.5, -20.0, 0.9),
            (2.7, 3.7, -20.0, 0.9),
        ],
    );
    let clips = [whole_clip(100, &levels_db, &speech_probs)];
    let plan = plan_word_cuts(&items, &[[37, 63]], 0.3, FPS, 100, &clips);
    // Planned [28.75, 63.75], inside "uno"'s sound (to 32.8): the start edge
    // moves half a window into the quiet after it, the end edge is quiet
    // already.
    assert_eq!(plan.cuts, [(33, 64)]);
    assert_eq!(plan.dropped, ["brutto"]);
    assert_untouched(&plan, 0.0, 32.8, "\"uno\"'s sound");
    let kept = [item(0.0, 25.0, "uno"), item(67.5, 92.5, "tre")];
    assert_no_edge_through_sound(&plan, &kept, &levels_db);
}

/// Real room tone, as measured on a recording that came out with most pauses
/// untouched: it sits only ~20 dB under the speech, wobbles between -51 and
/// -56 dB with one-window spikes, and Silero keeps the speech probability
/// at 1 for a quarter second after the speech ends. All of it is one pause.
#[test]
fn a_pause_of_real_room_tone_is_shortened_whole() {
    let items = [item(0.0, 25.0, "uno"), item(75.0, 100.0, "due")];
    let windows = (4.0 / WINDOW_SECS).ceil() as usize;
    let first_speech_end = (1.0 / WINDOW_SECS).round() as usize;
    let lag_end = (1.25 / WINDOW_SECS).round() as usize;
    let second_speech = (3.0 / WINDOW_SECS).round() as usize;
    let spike = (2.0 / WINDOW_SECS).round() as usize;
    let mut levels_db = Vec::new();
    let mut speech_probs = Vec::new();
    for w in 0..windows {
        let speech = w < first_speech_end || w >= second_speech;
        levels_db.push(if speech {
            -32.0
        } else if w == spike {
            -46.0
        } else if w % 2 == 0 {
            -51.0
        } else {
            -56.0
        });
        speech_probs.push(if speech || w < lag_end { 1.0 } else { 0.02 });
    }
    let clips = [whole_clip(100, &levels_db, &speech_probs)];
    let plan = plan_word_cuts(&items, &[], 0.3, FPS, 100, &clips);
    // Quiet from frame 24.8 to 75.2, 3.75 frames kept next to each sound.
    assert_eq!(plan.cuts, [(29, 71)]);
}

/// Parakeet put a kept word where the audio is room tone: its sound is
/// elsewhere, so the silence around it is shortened as one pause.
#[test]
fn a_kept_word_placed_wholly_in_silence_does_not_split_the_pause() {
    let items = [
        item(0.0, 25.0, "uno"),
        item(45.0, 55.0, "E"),
        item(75.0, 100.0, "due"),
    ];
    let (levels_db, speech_probs) = audio(4.0, &[(0.0, 1.0, -20.0, 0.9), (3.0, 4.0, -20.0, 0.9)]);
    let clips = [whole_clip(100, &levels_db, &speech_probs)];
    let plan = plan_word_cuts(&items, &[], 0.3, FPS, 100, &clips);
    assert_eq!(plan.cuts, [(29, 71)]);
}

/// Whether `track_words` still lists `word` after `plan` on a clip spanning
/// `0..length` at `FPS`: one piece between cuts plays its middle or
/// `MIN_PLAYED_SECS` of it.
fn listed(plan: &CutPlan, word: &TimelineWord, length: FrameIdx) -> bool {
    let mut pieces = Vec::new();
    let mut at = 0;
    for &(start, end) in &plan.cuts {
        pieces.push((at, start));
        at = end;
    }
    pieces.push((at, length));
    pieces.iter().any(|&(start, end)| {
        let (start, end) = (start as f64, end as f64);
        let played = end.min(word.end) - start.max(word.start);
        (start..end).contains(&middle(word)) || played + 1e-9 >= MIN_PLAYED_SECS * FPS
    })
}

/// No piece left between two cuts is shorter than `MIN_PAUSE_CUT_SECS`.
fn assert_no_sliver(plan: &CutPlan) {
    for pair in plan.cuts.windows(2) {
        assert!(
            (pair[1].0 - pair[0].1) as f64 >= MIN_PAUSE_CUT_SECS * FPS,
            "sliver between {:?} and {:?}",
            pair[0],
            pair[1]
        );
    }
}

/// Parakeet put a short kept word in the quiet just before the sound it
/// belongs to. The default trim would cut its middle and `transcribe` would
/// stop listing it: the quiet kept moves to that side instead, the pause
/// staying within `max_pause`.
#[test]
fn a_kept_word_in_the_quiet_before_its_sound_stays_listed() {
    let items = [
        item(0.0, 25.0, "uno"),
        item(68.0, 72.0, "e"),
        item(75.0, 100.0, "due"),
    ];
    let (levels_db, speech_probs) = audio(4.0, &[(0.0, 1.0, -20.0, 0.9), (3.0, 4.0, -20.0, 0.9)]);
    let clips = [whole_clip(100, &levels_db, &speech_probs)];
    let plan = plan_word_cuts(&items, &[], 0.3, FPS, 100, &clips);
    // Quiet runs 24.8..75.2: 2.2 frames kept after "uno", 5.2 before "due".
    assert_eq!(plan.cuts, [(27, 70)]);
    assert!(listed(&plan, &items[1], 100));
}

/// The same word placed in the quiet right after the sound before it.
#[test]
fn a_kept_word_in_the_quiet_after_its_sound_stays_listed() {
    let items = [
        item(0.0, 25.0, "uno"),
        item(27.0, 32.0, "e"),
        item(75.0, 100.0, "due"),
    ];
    let (levels_db, speech_probs) = audio(4.0, &[(0.0, 1.0, -20.0, 0.9), (3.0, 4.0, -20.0, 0.9)]);
    let clips = [whole_clip(100, &levels_db, &speech_probs)];
    let plan = plan_word_cuts(&items, &[], 0.3, FPS, 100, &clips);
    assert_eq!(plan.cuts, [(30, 73)]);
    assert!(listed(&plan, &items[1], 100));
}

/// Showing the word would leave more than `max_pause` of quiet: the pause is
/// trimmed as usual and the word is given up.
#[test]
fn a_kept_word_too_far_into_the_quiet_does_not_grow_the_pause() {
    let items = [
        item(0.0, 25.0, "uno"),
        item(60.0, 64.0, "e"),
        item(75.0, 100.0, "due"),
    ];
    let (levels_db, speech_probs) = audio(4.0, &[(0.0, 1.0, -20.0, 0.9), (3.0, 4.0, -20.0, 0.9)]);
    let clips = [whole_clip(100, &levels_db, &speech_probs)];
    let plan = plan_word_cuts(&items, &[], 0.3, FPS, 100, &clips);
    assert_eq!(plan.cuts, [(29, 71)]);
}

/// A dropped item before the quiet: it stays removed while the kept word
/// before the next sound stays listed, and no sliver is left.
#[test]
fn a_kept_word_after_a_dropped_item_stays_listed_and_the_item_removed() {
    let items = [
        item(0.0, 25.0, "uno"),
        item(30.0, 45.0, "brutto"),
        item(68.0, 72.0, "e"),
        item(75.0, 100.0, "due"),
    ];
    let (levels_db, speech_probs) = audio(
        4.0,
        &[
            (0.0, 1.0, -20.0, 0.9),
            (1.2, 1.8, -20.0, 0.9),
            (3.0, 4.0, -20.0, 0.9),
        ],
    );
    let clips = [whole_clip(100, &levels_db, &speech_probs)];
    let plan = plan_word_cuts(&items, &[[30, 45]], 0.3, FPS, 100, &clips);
    assert_eq!(plan.dropped, ["brutto"]);
    assert!(plan.not_removed.is_empty());
    assert!(listed(&plan, &items[2], 100), "{:?}", plan.cuts);
    assert_no_sliver(&plan);
}

/// A clip's levels stop at the stream's last whole window, a fraction of a
/// frame before the clip's end: the pause running on into the next clip is
/// still one pause.
#[test]
fn a_pause_across_a_clip_edge_is_one_pause() {
    let items = [item(0.0, 25.0, "uno"), item(75.0, 100.0, "due")];
    let (mut first_levels, mut first_probs) = audio(2.0, &[(0.0, 1.0, -20.0, 0.9)]);
    first_levels.pop();
    first_probs.pop();
    let (second_levels, second_probs) = audio(2.0, &[(1.0, 2.0, -20.0, 0.9)]);
    let clips = [
        ClipAudio {
            span: (0, 50),
            media_at_start: 0.0,
            frames_per_media_sec: FPS,
            levels_db: &first_levels,
            speech_probs: &first_probs,
            crossing_rates: &[],
        },
        ClipAudio {
            span: (50, 100),
            media_at_start: 0.0,
            frames_per_media_sec: FPS,
            levels_db: &second_levels,
            speech_probs: &second_probs,
            crossing_rates: &[],
        },
    ];
    let plan = plan_word_cuts(&items, &[], 0.3, FPS, 100, &clips);
    assert_eq!(plan.cuts, [(29, 71)]);
}

/// A short kept word right after the sound before a dropped item: the quiet
/// given back to list it must come off the removal's own cut too.
#[test]
fn quiet_given_back_from_a_removal_stays_given_back() {
    let items = [
        item(0.0, 25.0, "uno"),
        item(28.0, 29.0, "e"),
        item(30.0, 45.0, "brutto"),
        item(75.0, 100.0, "due"),
    ];
    let (levels_db, speech_probs) = audio(
        4.0,
        &[
            (0.0, 1.0, -20.0, 0.9),
            (1.152, 1.8, -20.0, 0.9),
            (3.0, 4.0, -20.0, 0.9),
        ],
    );
    let clips = [whole_clip(100, &levels_db, &speech_probs)];
    let plan = plan_word_cuts(&items, &[[30, 45]], 0.3, FPS, 100, &clips);
    assert_eq!(plan.dropped, ["brutto"]);
    assert!(listed(&plan, &items[1], 100), "{:?}", plan.cuts);
}

/// Two short kept words in one pause, one at each end, with room to list
/// only one: the one the default trim lists is not traded for the other.
#[test]
fn listing_one_word_never_hides_a_listed_one() {
    let items = [
        item(0.0, 25.0, "uno"),
        item(27.0, 30.0, "a"),
        item(68.0, 72.0, "b"),
        item(75.0, 100.0, "due"),
    ];
    let (levels_db, speech_probs) = audio(4.0, &[(0.0, 1.0, -20.0, 0.9), (3.0, 4.0, -20.0, 0.9)]);
    let clips = [whole_clip(100, &levels_db, &speech_probs)];
    let plan = plan_word_cuts(&items, &[], 0.3, FPS, 100, &clips);
    assert!(listed(&plan, &items[1], 100), "{:?}", plan.cuts);
}

/// Two hidden words in one pause, one too far into the quiet to list: the
/// other is still listed.
#[test]
fn a_word_out_of_reach_does_not_stop_listing_another() {
    let items = [
        item(0.0, 25.0, "uno"),
        item(60.0, 64.0, "far"),
        item(68.0, 72.0, "near"),
        item(75.0, 100.0, "due"),
    ];
    let (levels_db, speech_probs) = audio(4.0, &[(0.0, 1.0, -20.0, 0.9), (3.0, 4.0, -20.0, 0.9)]);
    let clips = [whole_clip(100, &levels_db, &speech_probs)];
    let plan = plan_word_cuts(&items, &[], 0.3, FPS, 100, &clips);
    assert_eq!(plan.cuts, [(27, 70)]);
    assert!(listed(&plan, &items[2], 100));
}

/// Crossing rates per window: voiced (0.05) except over `noisy`.
fn crossing(secs: f64, noisy: &[(f64, f64, f32)]) -> Vec<f32> {
    let windows = (secs / WINDOW_SECS).ceil() as usize;
    let mut rates = vec![0.05; windows];
    for &(from, to, rate) in noisy {
        let first = (from / WINDOW_SECS).round() as usize;
        let last = ((to / WINDOW_SECS).round() as usize).min(windows);
        rates[first..last].fill(rate);
    }
    rates
}

/// "uno" and "due" around a pause with something soft in it, as
/// `(levels, probabilities, rates)`; the speech is voiced.
fn pause_with(from: f64, to: f64, level: f32, rate: f32) -> (Vec<f32>, Vec<f32>, Vec<f32>) {
    let (levels_db, speech_probs) = audio(
        4.0,
        &[
            (0.0, 1.0, -20.0, 0.9),
            (from, to, level, 0.1),
            (3.0, 4.0, -20.0, 0.9),
        ],
    );
    (levels_db, speech_probs, crossing(4.0, &[(from, to, rate)]))
}

fn noisy_clip<'a>(
    levels_db: &'a [f32],
    speech_probs: &'a [f32],
    rates: &'a [f32],
) -> ClipAudio<'a> {
    ClipAudio {
        crossing_rates: rates,
        ..whole_clip(100, levels_db, speech_probs)
    }
}

/// A breath alone in the middle of a pause is part of it: the pause is
/// trimmed as one, breath and all.
#[test]
fn a_breath_alone_in_a_pause_is_trimmed_with_it() {
    let items = [item(0.0, 25.0, "uno"), item(75.0, 100.0, "due")];
    let (levels_db, speech_probs, rates) = pause_with(1.792, 2.208, -40.0, 0.35);
    let clips = [noisy_clip(&levels_db, &speech_probs, &rates)];
    let plan = plan_word_cuts(&items, &[], 0.3, FPS, 100, &clips);
    assert_eq!(plan.cuts, [(29, 71)]);
}

/// Parakeet stretched "uno" over the sigh after it: the sigh, apart from
/// the word's sound by quiet, goes with the pause; the sound stays.
#[test]
fn a_sigh_under_a_stretched_word_is_trimmed_but_the_word_stays() {
    let items = [item(0.0, 55.0, "uno"), item(75.0, 100.0, "due")];
    let (levels_db, speech_probs, rates) = pause_with(1.6, 1.984, -40.0, 0.35);
    let clips = [noisy_clip(&levels_db, &speech_probs, &rates)];
    let plan = plan_word_cuts(&items, &[], 0.3, FPS, 100, &clips);
    assert_eq!(plan.cuts, [(29, 71)]);
    assert_untouched(&plan, 0.0, 24.0, "\"uno\"'s sound");
}

/// A weak voiced final syllable after a stop closure ("sta-te"): voiced and
/// close to its word, it is no breath and stays.
#[test]
fn a_weak_syllable_after_a_stop_closure_stays() {
    let items = [item(0.0, 20.0, "state"), item(75.0, 100.0, "due")];
    let (levels_db, speech_probs, rates) = pause_with(1.088, 1.408, -40.0, 0.05);
    let clips = [noisy_clip(&levels_db, &speech_probs, &rates)];
    let plan = plan_word_cuts(&items, &[], 0.3, FPS, 100, &clips);
    assert_untouched(&plan, 27.2, 35.2, "the syllable");
}

/// An unvoiced fricative after the closure at a word's end: as noisy as a
/// breath, but too close to the word's sound to be one, so it stays.
#[test]
fn an_unvoiced_fricative_at_a_word_edge_stays() {
    let items = [item(0.0, 20.0, "test"), item(75.0, 100.0, "due")];
    let (levels_db, speech_probs, rates) = pause_with(1.088, 1.248, -40.0, 0.4);
    let clips = [noisy_clip(&levels_db, &speech_probs, &rates)];
    let plan = plan_word_cuts(&items, &[], 0.3, FPS, 100, &clips);
    assert_untouched(&plan, 27.2, 31.2, "the fricative");
}

/// A breath taken right after a word, longer than any fricative, under no
/// word, goes with the pause even though the VAD hears speech in it.
#[test]
fn a_breath_right_after_a_word_is_trimmed_with_the_pause() {
    let items = [item(0.0, 25.0, "stato"), item(75.0, 100.0, "poi")];
    let (levels_db, speech_probs, rates) = attached_breath();
    let clips = [noisy_clip(&levels_db, &speech_probs, &rates)];
    let plan = plan_word_cuts(&items, &[], 0.3, FPS, 100, &clips);
    assert_eq!(plan.cuts, [(29, 71)]);
}

/// The same stretch under a word's transcript bounds may be part of it.
#[test]
fn a_long_noisy_stretch_under_a_word_stays() {
    let items = [item(0.0, 36.0, "stato"), item(75.0, 100.0, "poi")];
    let (levels_db, speech_probs, rates) = attached_breath();
    let clips = [noisy_clip(&levels_db, &speech_probs, &rates)];
    let plan = plan_word_cuts(&items, &[], 0.3, FPS, 100, &clips);
    assert_untouched(&plan, 27.5, 35.5, "the stretch");
}

/// 0.32 s of soft noise 0.1 s after the speech, where the VAD still hears
/// speech, as after "stato" on the reference recording.
fn attached_breath() -> (Vec<f32>, Vec<f32>, Vec<f32>) {
    let (levels_db, speech_probs) = audio(
        4.0,
        &[
            (0.0, 1.0, -20.0, 0.9),
            (1.1, 1.42, -40.0, 0.95),
            (3.0, 4.0, -20.0, 0.9),
        ],
    );
    (levels_db, speech_probs, crossing(4.0, &[(1.1, 1.42, 0.3)]))
}

/// A noisy click alone in a pause goes with it: with that much quiet on
/// both sides it belongs to no word.
#[test]
fn a_noisy_click_alone_in_a_pause_is_trimmed_with_it() {
    let items = [item(0.0, 25.0, "uno"), item(75.0, 100.0, "due")];
    let (levels_db, speech_probs, rates) = pause_with(1.984, 2.048, -40.0, 0.4);
    let clips = [noisy_clip(&levels_db, &speech_probs, &rates)];
    let plan = plan_word_cuts(&items, &[], 0.3, FPS, 100, &clips);
    assert_eq!(plan.cuts, [(29, 71)]);
}

/// The cut moved to list a kept word fails the final check against the next
/// kept core: the dropped item's own removal still takes it out.
#[test]
fn a_rejected_listing_move_still_removes_the_dropped_item() {
    let items = [
        item(0.0, 25.0, "uno"),
        item(31.0, 33.0, "e"),
        item(40.0, 55.0, "brutto"),
        item(70.3, 100.0, "due"),
    ];
    let levels_db = levels(125, 32..91, -60.0);
    let clips = [ClipAudio {
        span: (0, 100),
        media_at_start: 0.0,
        frames_per_media_sec: FPS,
        levels_db: &levels_db,
        speech_probs: &[],
        crossing_rates: &[],
    }];
    let plan = plan_word_cuts(&items, &[[40, 55]], 0.3, FPS, 100, &clips);
    assert_eq!(plan.dropped, ["brutto"], "{:?}", plan.cuts);
    assert!(plan.not_removed.is_empty());
}

/// The first clip's stream ends a little before the clip does: the frames
/// past its audio play nothing, and the pause running into the next clip is
/// still trimmed as one.
#[test]
fn a_pause_past_the_end_of_a_streams_audio_is_one_pause() {
    let items = [item(0.0, 25.0, "uno"), item(75.0, 100.0, "due")];
    let (mut first_levels, mut first_probs) = audio(2.0, &[(0.0, 1.0, -20.0, 0.9)]);
    // 0.18 s of the clip has no audio.
    first_levels.truncate(57);
    first_probs.truncate(57);
    let (second_levels, second_probs) = audio(2.0, &[(1.0, 2.0, -20.0, 0.9)]);
    let clips = [
        ClipAudio {
            span: (0, 50),
            media_at_start: 0.0,
            frames_per_media_sec: FPS,
            levels_db: &first_levels,
            speech_probs: &first_probs,
            crossing_rates: &[],
        },
        ClipAudio {
            span: (50, 100),
            media_at_start: 0.0,
            frames_per_media_sec: FPS,
            levels_db: &second_levels,
            speech_probs: &second_probs,
            crossing_rates: &[],
        },
    ];
    let plan = plan_word_cuts(&items, &[], 0.3, FPS, 100, &clips);
    assert_eq!(plan.cuts, [(29, 71)]);
}

/// A click alone in a pause, under no item and not speech to the VAD, does
/// not split the pause into two that each keep quiet beside it.
#[test]
fn a_click_alone_in_a_pause_does_not_split_it() {
    let items = [item(0.0, 25.0, "uno"), item(75.0, 100.0, "due")];
    // A key press is as loud as speech.
    for level in [-30.0, -19.0] {
        let (levels_db, speech_probs) = audio(
            4.0,
            &[
                (0.0, 1.0, -20.0, 0.9),
                (1.984, 2.048, level, 0.02),
                (3.0, 4.0, -20.0, 0.9),
            ],
        );
        let clips = [whole_clip(100, &levels_db, &speech_probs)];
        let plan = plan_word_cuts(&items, &[], 0.3, FPS, 100, &clips);
        assert_eq!(plan.cuts, [(29, 71)], "at {level} dB");
    }
}

/// The same sound is kept when an item lies on it, when the VAD hears
/// speech in it, or when it is close to a word's sound (a tail after a stop
/// closure).
#[test]
fn a_sound_in_a_pause_that_may_be_speech_is_kept() {
    let item_on_it = [
        item(0.0, 25.0, "uno"),
        item(49.0, 52.0, "[?]"),
        item(75.0, 100.0, "due"),
    ];
    let (levels_db, speech_probs) = audio(
        4.0,
        &[
            (0.0, 1.0, -20.0, 0.9),
            (1.984, 2.048, -20.0, 0.02),
            (3.0, 4.0, -20.0, 0.9),
        ],
    );
    let clips = [whole_clip(100, &levels_db, &speech_probs)];
    let plan = plan_word_cuts(&item_on_it, &[], 0.3, FPS, 100, &clips);
    assert_untouched(&plan, 49.6, 51.2, "the sound under an item");

    let items = [item(0.0, 25.0, "uno"), item(75.0, 100.0, "due")];
    let (levels_db, speech_probs) = audio(
        4.0,
        &[
            (0.0, 1.0, -20.0, 0.9),
            (1.984, 2.048, -20.0, 0.6),
            (3.0, 4.0, -20.0, 0.9),
        ],
    );
    let clips = [whole_clip(100, &levels_db, &speech_probs)];
    let plan = plan_word_cuts(&items, &[], 0.3, FPS, 100, &clips);
    assert_untouched(&plan, 49.6, 51.2, "the sound the VAD hears");

    let (levels_db, speech_probs) = audio(
        4.0,
        &[
            (0.0, 1.0, -20.0, 0.9),
            (1.088, 1.216, -30.0, 0.02),
            (3.0, 4.0, -20.0, 0.9),
        ],
    );
    let clips = [whole_clip(100, &levels_db, &speech_probs)];
    let plan = plan_word_cuts(&items, &[], 0.3, FPS, 100, &clips);
    assert_untouched(&plan, 27.2, 30.4, "the tail after a stop closure");
}

/// Two listing moves, each fine alone, must not together hide a word both
/// default cuts list ("due"); the first move still lists "e". "o" is
/// hidden by its default cut already.
#[test]
fn two_listing_moves_never_hide_a_listed_word_together() {
    let items = [
        item(0.0, 10.0, "uno"),
        item(15.5, 16.5, "e"),
        item(31.0, 41.0, "due"),
        item(62.5, 63.5, "o"),
        item(70.4, 100.0, "tre"),
    ];
    let mut levels_db = levels(125, 13..48, -60.0);
    for level in &mut levels_db[50..88] {
        *level = -60.0;
    }
    let clips = [ClipAudio {
        span: (0, 100),
        media_at_start: 0.0,
        frames_per_media_sec: FPS,
        levels_db: &levels_db,
        speech_probs: &[],
        crossing_rates: &[],
    }];
    let plan = plan_word_cuts(&items, &[], 0.3, FPS, 100, &clips);
    for word in [&items[0], &items[1], &items[2], &items[4]] {
        assert!(
            listed(&plan, word, 100),
            "{} hidden: {:?}",
            word.text,
            plan.cuts
        );
    }
}

/// A long pause full of clicks: every click goes with the pause.
#[test]
fn many_clicks_in_a_long_pause_all_go_with_it() {
    let items = [item(0.0, 25.0, "uno"), item(1475.0, 1500.0, "due")];
    let mut regions = vec![(0.0, 1.0, -20.0, 0.9)];
    // A click every 0.32 s, each with 0.256 s of quiet around it.
    let mut at = 1.28;
    while at < 58.5 {
        regions.push((at, at + 0.064, -20.0, 0.02));
        at += 0.32;
    }
    regions.push((59.0, 60.0, -20.0, 0.9));
    let (levels_db, speech_probs) = audio(60.0, &regions);
    let clips = [whole_clip(1500, &levels_db, &speech_probs)];
    let plan = plan_word_cuts(&items, &[], 0.3, FPS, 1500, &clips);
    assert_eq!(plan.cuts, [(29, 1471)]);
}

/// A short word in the quiet after a word stays listed with exactly
/// `MIN_PLAYED_SECS` of it played, the most the budget allows.
#[test]
fn a_kept_word_listed_by_exactly_its_minimum_played() {
    let items = [
        item(0.0, 25.0, "uno"),
        item(29.5, 34.5, "e"),
        item(75.0, 100.0, "due"),
    ];
    let (levels_db, speech_probs) = audio(4.0, &[(0.0, 1.0, -20.0, 0.9), (3.0, 4.0, -20.0, 0.9)]);
    let clips = [whole_clip(100, &levels_db, &speech_probs)];
    let plan = plan_word_cuts(&items, &[], 0.3, FPS, 100, &clips);
    assert_eq!(plan.cuts, [(32, 75)]);
    assert!(listed(&plan, &items[1], 100));
}

/// Two short words in the quiet, each listable within the pause budget but
/// not both: the cheaper one is listed rather than neither.
#[test]
fn of_two_hidden_words_too_costly_together_the_cheaper_is_listed() {
    let items = [
        item(0.0, 25.0, "uno"),
        item(29.0, 33.0, "a"),
        item(68.0, 72.0, "e"),
        item(75.0, 100.0, "due"),
    ];
    let (levels_db, speech_probs) = audio(4.0, &[(0.0, 1.0, -20.0, 0.9), (3.0, 4.0, -20.0, 0.9)]);
    let clips = [whole_clip(100, &levels_db, &speech_probs)];
    let plan = plan_word_cuts(&items, &[], 0.3, FPS, 100, &clips);
    assert_eq!(plan.cuts, [(27, 70)]);
    assert!(listed(&plan, &items[2], 100));
}
