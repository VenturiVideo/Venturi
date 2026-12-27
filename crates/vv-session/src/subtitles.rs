//! Subtitles from the transcript of a timeline track, in SubRip (SRT) form.

use std::fmt::{self, Write};

use crate::transcript::{PAUSE_SECS, TimelineWord};

const MAX_LINE_CHARS: usize = 42;
const MAX_CUE_SECS: f64 = 7.0;
/// Shorter cues are gone before they can be read.
const MIN_CUE_SECS: f64 = 1.0;
/// Slack, in frames, for the rounding of times exactly at a threshold.
const ROUNDING: f64 = 1e-6;

/// Words shown together, from the first one's start to the last one's end,
/// in timeline frames.
struct Cue<'a> {
    start: f64,
    end: f64,
    /// Each word with its length in chars.
    words: Vec<(&'a str, usize)>,
}

/// The subtitles of `words`, as `transcript::track_words` gives them, timed
/// from the start of the timeline.
pub fn srt(words: &[TimelineWord], timeline_fps: f64) -> String {
    let cues = cues(words, timeline_fps);
    let mut out = String::new();
    for (i, cue) in cues.iter().enumerate() {
        let start = cue.start.max(0.0) / timeline_fps;
        let next = cues
            .get(i + 1)
            .map_or(f64::INFINITY, |n| n.start / timeline_fps);
        let end = (cue.end / timeline_fps)
            .clamp(start + MIN_CUE_SECS, start + MAX_CUE_SECS)
            .min(next);
        // CRLF, as SubRip writes them: some players need it.
        let _ = write!(
            out,
            "{}\r\n{} --> {}\r\n",
            i + 1,
            Timestamp(start),
            Timestamp(end)
        );
        for line in cue.lines() {
            for (j, (text, _)) in line.iter().enumerate() {
                if j > 0 {
                    out.push(' ');
                }
                out.push_str(text);
            }
            out.push_str("\r\n");
        }
        out.push_str("\r\n");
    }
    out
}

impl Cue<'_> {
    /// The words of each line, one or two.
    fn lines(&self) -> impl Iterator<Item = &[(&str, usize)]> {
        let (at, _) = line_break(self.words.iter().map(|w| w.1));
        let (first, second) = self.words.split_at(at);
        [first, second].into_iter().filter(|line| !line.is_empty())
    }
}

/// A new cue starts at a cut, a pause, a sentence's end, or where the words
/// would no longer fit two lines or `MAX_CUE_SECS`.
fn cues(words: &[TimelineWord], fps: f64) -> Vec<Cue<'_>> {
    let pause = PAUSE_SECS * fps - ROUNDING;
    let longest = MAX_CUE_SECS * fps + ROUNDING;
    let mut cues: Vec<Cue> = Vec::new();
    let mut previous: Option<&TimelineWord> = None;
    for word in words.iter().filter(|w| has_text(w)) {
        let piece = (word.text.as_str(), word.text.chars().count());
        let continues = previous.is_some_and(|p| {
            p.clip == word.clip && word.start - p.end < pause && !ends_sentence(&p.text)
        });
        match cues.last_mut() {
            Some(cue)
                // Words can start together: a cue each would leave the first no time.
                if previous.is_some_and(|p| word.start <= p.start)
                    || continues
                        && word.end - cue.start <= longest
                        && line_break(cue.words.iter().map(|w| w.1).chain([piece.1])).1
                            <= MAX_LINE_CHARS =>
            {
                cue.words.push(piece);
                cue.end = word.end;
            }
            _ => cues.push(Cue {
                start: word.start,
                end: word.end,
                words: vec![piece],
            }),
        }
        previous = Some(word);
    }
    cues
}

/// Whether `srt` has anything to write of `words`.
pub fn any_text(words: &[TimelineWord]) -> bool {
    words.iter().any(has_text)
}

/// Speech the engine could not transcribe has no text to show.
fn has_text(word: &TimelineWord) -> bool {
    word.text != "[?]"
}

fn ends_sentence(text: &str) -> bool {
    text.ends_with(['.', '?', '!', '…'])
}

/// The index of the word that starts the second line, for words of
/// `lengths` chars: the most balanced break, or the number of words when
/// one line holds them all. With it, the length of the longer line.
fn line_break(lengths: impl Iterator<Item = usize> + Clone) -> (usize, usize) {
    let count = lengths.clone().count();
    let total = lengths.clone().sum::<usize>() + count.saturating_sub(1);
    let mut best = (count, total);
    if total <= MAX_LINE_CHARS {
        return best;
    }
    let mut first = 0;
    for (i, len) in lengths.take(count - 1).enumerate() {
        first += len + usize::from(i > 0);
        let longer = first.max(total - first - 1);
        if longer < best.1 {
            best = (i + 1, longer);
        }
    }
    best
}

/// Seconds as SubRip writes them: `HH:MM:SS,mmm`.
struct Timestamp(f64);

impl fmt::Display for Timestamp {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let ms = (self.0 * 1000.0).round() as u64;
        write!(
            f,
            "{:02}:{:02}:{:02},{:03}",
            ms / 3_600_000,
            ms / 60_000 % 60,
            ms / 1000 % 60,
            ms % 1000
        )
    }
}

#[cfg(test)]
#[path = "tests/subtitles.rs"]
mod tests;
