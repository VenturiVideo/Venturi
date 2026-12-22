//! Playback at 1x: a decoder heading to frames the playhead has already
//! passed skips ahead of it. Decoding them all it would stay behind forever,
//! every frame ready just too late; skipping is much faster, nothing is
//! downloaded from the GPU nor converted.

use std::collections::HashMap;

use vv_core::{FrameIdx, MediaId};
use vv_media::{Pace, Rounding, WantedRange};

use super::{MIN_MARGIN_FRAMES, OpenDecoder};

/// A late decoder skips to this far ahead of the playhead, so that the frames
/// it hands out next are still in time.
const LEAD_SECS: f64 = 0.15;

/// What playback gave up as late, kept across cycles.
#[derive(Default)]
pub(super) struct CatchUp {
    /// Media that fell behind: nothing before this timeline frame is decoded
    /// any more, the playhead gets there first.
    pub(super) late_until: HashMap<MediaId, FrameIdx>,
}

impl CatchUp {
    /// Timeline frames ahead of the playhead a late decoder skips to; `None`
    /// outside forward playback up to 1x, where nothing is late.
    pub(super) fn lead(speed: f64, fps: f64) -> Option<FrameIdx> {
        (speed > 0.0 && speed <= 1.0)
            .then(|| ((LEAD_SECS * fps).ceil() as FrameIdx).max(MIN_MARGIN_FRAMES))
    }

    /// Past a jump what was late no longer is: `until` was at most `lead`
    /// frames ahead of the playhead. No `lead`, no playback to be late for.
    /// Returns the media forgotten.
    pub(super) fn forget(&mut self, from_frame: FrameIdx, lead: Option<FrameIdx>) -> Vec<MediaId> {
        self.late_until
            .extract_if(|_, until| !lead.is_some_and(|l| (1..=l).contains(&(*until - from_frame))))
            .map(|(media_id, _)| media_id)
            .collect()
    }

    /// `segment` without the frames given up as late; `None` if all are.
    pub(super) fn trim(&self, segment: &WantedRange) -> Option<WantedRange> {
        let start = self
            .late_until
            .get(&segment.media_id)
            .and_then(|&until| source_frame_at(segment, until))
            .map_or(segment.source_start, |s| s.max(segment.source_start));
        (start <= segment.source_end).then(|| segment.sub_range(start, segment.source_end))
    }

    /// Skips `od` to `lead` frames ahead of the playhead at `live` if it is
    /// behind the picture `segment` shows there.
    pub(super) fn skip_if_late(
        &mut self,
        od: &mut OpenDecoder,
        segment: &WantedRange,
        live: FrameIdx,
        lead: FrameIdx,
    ) {
        // `next_frame` is a placeholder right after a seek.
        let position = od.decoder.landing().unwrap_or(od.next_frame);
        let (Some(shown), Some(target)) = (
            source_frame_at(segment, live),
            source_frame_at(segment, live + lead),
        ) else {
            return;
        };
        // Already skipping, it keeps its lead on a playhead that moves meanwhile.
        let late = position < shown || od.decoder.is_skipping();
        if !late || target <= position.max(segment.source_start) {
            return;
        }
        od.decoder.skip_before(target);
        self.late_until.insert(segment.media_id, live + lead);
    }

    /// The playhead outran the forward pass: what is ahead of it now comes
    /// before the window behind.
    pub(super) fn outran(lead: Option<FrameIdx>, from_frame: FrameIdx, live: FrameIdx) -> bool {
        lead.is_some_and(|lead| live - from_frame > lead)
    }

    /// Frames given up are still ahead of the playhead at `live`: reported as
    /// caught up, the viewer would drop them as undecodable and flash black.
    pub(super) fn holds_back(&self, live: FrameIdx) -> bool {
        self.late_until.values().any(|&until| live < until)
    }
}

/// The source frame of `range` shown at `timeline_frame`, as if it went on past
/// its ends, or an earlier one: `range` does not know where in its first picture it
/// starts, nor how much the compound clips around it round on their own. `None`
/// for a held picture, or if that rounding is too large to tell.
pub(super) fn source_frame_at(range: &WantedRange, timeline_frame: FrameIdx) -> Option<FrameIdx> {
    let Pace::Moving {
        rate,
        rounding: Rounding::Within(rounding),
    } = range.pace
    else {
        return None;
    };
    let (num, den) = (rate.num as FrameIdx, rate.den as FrameIdx);
    if num <= 0 || den <= 0 {
        return None;
    }
    Some(
        range.source_start
            + (timeline_frame - range.timeline_start)
                .checked_sub(rounding)?
                .checked_mul(den)?
                .div_euclid(num),
    )
}
