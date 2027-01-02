//! Keep seek placement on the sample count used by a continuous decode.
//! A MOV packet timestamp can wobble by a sample even on a sample-rate clock.
//! A real gap resets the count, so rounding relative to the file start alone
//! would erase the phase change at the gap.

use ffmpeg_next as ffmpeg;

const MAX_BREAKS: usize = 2048;

#[derive(Default)]
pub(crate) struct Grid {
    last: Option<i64>,
    next: i128,
    startup: Vec<i64>,
    breaks: Vec<i64>,
    tolerance: f64,
}

impl Grid {
    pub(crate) fn read(
        stream: &ffmpeg::format::stream::Stream,
        anchor: i64,
        position: u64,
        frame: u64,
        rate: u32,
        secs: f64,
    ) -> Option<Self> {
        // SAFETY: stream borrows the open demuxer. No pointers survive this call.
        let count = unsafe { ffmpeg::ffi::avformat_index_get_entries_count(stream.as_ptr()) };
        // ALAC and FLAC allow short blocks anywhere. Their timestamps alone
        // cannot distinguish a shortened block from a clock adjustment.
        let tolerance = crate::audio::DISCONTINUITY_SECS * f64::from(rate);
        if stream.parameters().id() != ffmpeg::codec::Id::AAC
            || !matches!(frame, 960 | 1024 | 1920 | 2048)
            || frame as f64 <= 2.0 * tolerance
            || count < 8
            || stream.frames() != i64::from(count)
        {
            return None;
        }
        let mut grid = Self {
            tolerance,
            ..Self::default()
        };
        let until = (anchor as f64 + (secs + 1.0) * f64::from(rate)) as i64;
        // The last packet may be short.
        for index in 0..count - 1 {
            // SAFETY: the index is in bounds. Copy before any read or seek.
            let t = unsafe {
                ffmpeg::ffi::avformat_index_get_entry(stream.as_ptr().cast_mut(), index)
                    .as_ref()?
                    .timestamp
            };
            if !grid.observe(t, anchor, position, frame, rate) {
                return None;
            }
            if t >= until {
                break;
            }
        }
        Some(grid)
    }

    pub(crate) fn counts(&self, ts: i64) -> bool {
        self.startup.contains(&ts)
    }

    pub(crate) fn offset(&self, ts: i64, anchor: i64, frame: u64) -> Option<f64> {
        if !(anchor..=self.last?).contains(&ts) {
            return None;
        }
        if let Ok(index) = self.startup.binary_search(&ts) {
            return Some(index as f64 * frame as f64);
        }
        let i = self.breaks.partition_point(|&t| t <= ts);
        let base = *self.breaks[..i].last()?;
        let distance = i128::from(ts) - i128::from(base);
        let frame = i128::from(frame);
        let rounded = (distance + frame / 2) / frame * frame;
        (((rounded - distance).abs() as f64) <= self.tolerance)
            .then_some((i128::from(base) - i128::from(anchor) + rounded) as f64)
    }

    fn observe(&mut self, ts: i64, anchor: i64, position: u64, frame: u64, rate: u32) -> bool {
        if self.last.is_none() && ts < anchor {
            return true;
        }
        if self.last.map_or(ts != anchor, |last| ts <= last) {
            return false;
        }
        // The anchor is decoded frame two. Counting continues until the
        // frame that completes StreamDecoder's initial timestamp sample.
        let counting = self.startup.len() < crate::audio::ORIGIN_FRAMES - 2;
        if counting {
            self.startup.push(ts);
        }
        let offset = i128::from(ts) - i128::from(anchor);
        // Match StreamDecoder::input_at and place, including the floating
        // point operation order at exactly the discontinuity threshold.
        let rate = f64::from(rate);
        let input = position as f64 + offset as f64 * (1.0 / rate) * rate;
        let counted = position as f64 + self.next as f64;
        if self.breaks.is_empty() || (!counting && (input - counted).abs() > self.tolerance) {
            let breaks = &mut self.breaks;
            if breaks.len() == MAX_BREAKS {
                breaks.drain(..MAX_BREAKS / 2);
            }
            breaks.push(ts);
            self.next = offset;
        }
        self.next += i128::from(frame);
        self.last = Some(ts);
        true
    }
}

#[cfg(test)]
#[path = "tests/seek_grid.rs"]
mod tests;
