//! Where to split the audio: the model attends over a whole piece at once,
//! so pieces are kept short, and split in pauses so no word is cut.

use crate::SAMPLE_RATE;

const HOP: usize = SAMPLE_RATE as usize / 100;
const PAUSE_DB: f32 = -45.0;
const MIN_PAUSE_HOPS: usize = 30;
/// A piece ends at the first pause past this length...
const TARGET_HOPS: usize = 1000;
/// ...or, with no pause, at the quietest hop before this one.
const MAX_HOPS: usize = 3000;

fn hop_db(samples: &[f32]) -> Vec<f32> {
    samples
        .chunks(HOP)
        .map(|hop| {
            let mean = hop.iter().map(|s| s * s).sum::<f32>() / hop.len() as f32;
            10.0 * mean.max(1e-12).log10()
        })
        .collect()
}

/// `[start, end)` sample ranges covering `samples` without overlaps.
pub(crate) fn split(samples: &[f32]) -> Vec<(usize, usize)> {
    let db = hop_db(samples);
    let mut cuts = vec![0usize];
    let mut quiet_run = 0;
    let mut start = 0;
    for (hop, &level) in db.iter().enumerate() {
        quiet_run = if level < PAUSE_DB { quiet_run + 1 } else { 0 };
        // Cut in the middle of the pause found so far.
        if quiet_run >= MIN_PAUSE_HOPS && hop - start >= TARGET_HOPS {
            let cut = hop + 1 - quiet_run / 2;
            cuts.push(cut);
            start = cut;
            quiet_run = 0;
        } else if hop - start >= MAX_HOPS {
            let quietest = (start + TARGET_HOPS..hop)
                .min_by(|&a, &b| db[a].total_cmp(&db[b]))
                .unwrap_or(hop);
            cuts.push(quietest);
            start = quietest;
            quiet_run = 0;
        }
    }
    let mut ranges: Vec<(usize, usize)> =
        cuts.windows(2).map(|w| (w[0] * HOP, w[1] * HOP)).collect();
    let last = cuts.last().copied().unwrap_or(0) * HOP;
    if last < samples.len() {
        ranges.push((last, samples.len()));
    }
    ranges
}

#[cfg(test)]
#[path = "tests/chunks.rs"]
mod tests;
