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
fn an_edge_within_two_frames_of_a_clip_edge_snaps_to_it() {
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
        },
        ClipAudio {
            span: (100, 200),
            media_at_start: 0.0,
            frames_per_media_sec: FPS,
            levels_db: &quiet,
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
    assert_eq!(plan.dropped, ["uno", "due"]);
    assert!(plan.cuts.is_empty());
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
