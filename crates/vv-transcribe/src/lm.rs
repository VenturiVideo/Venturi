//! A KenLM binary language model built as a plain trie (`build_binary
//! trie`, format version 5): the word n-gram scores of the beam search.
//! Read in place from a memory map, following KenLM's `lm/search_trie`.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};

use memmap2::Mmap;

const MAGIC: &[u8] = b"mmap lm http://kheafield.com/code format version 5\n\0";
const SANITY_SIZE: usize = 88;
const FIXED_PARAMETERS_SIZE: usize = 20;
const TRIE: u32 = 2;
const TRIE_VERSION: u32 = 1;
const UNIGRAM_SIZE: usize = 16;
/// Probability and backoff bits of a middle entry, probability bits of a
/// longest one (no quantization).
const MIDDLE_VALUE_BITS: u8 = 63;
const LONGEST_VALUE_BITS: u8 = 31;
pub(crate) const UNKNOWN: u32 = 0;

fn required_bits(max: u64) -> u8 {
    (u64::BITS - max.leading_zeros()) as u8
}

fn align8(n: usize) -> usize {
    n.div_ceil(8) * 8
}

/// A level of the trie past the unigrams: entries of bit-packed fields.
struct Level {
    start: usize,
    word_bits: u8,
    total_bits: u8,
    /// Zero on the longest order.
    next_bits: u8,
    entries: u64,
}

impl Level {
    fn new(start: usize, words: u64, entries: u64, value_bits: u8, next_max: Option<u64>) -> Self {
        let word_bits = required_bits(words);
        let next_bits = next_max.map_or(0, required_bits);
        let total_bits = word_bits + value_bits + next_bits;
        Self {
            start,
            word_bits,
            total_bits,
            next_bits,
            entries,
        }
    }

    fn size(&self) -> usize {
        ((1 + self.entries) * self.total_bits as u64).div_ceil(8) as usize + 8
    }
}

pub struct LanguageModel {
    map: Mmap,
    order: usize,
    unigrams: usize,
    unigram_count: u64,
    /// Bigrams first, the longest order last.
    levels: Vec<Level>,
    /// Byte offsets of the words, in id order (`<unk>` is 0).
    word_offsets: Vec<u32>,
    /// Ids sorted by their word's bytes.
    sorted_ids: Vec<u32>,
}

impl LanguageModel {
    pub fn open(path: &Path) -> Result<Self, String> {
        let file = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
        // SAFETY: the file is only replaced by renaming a new one in place,
        // never written to.
        let map = unsafe { Mmap::map(&file) }.map_err(|e| e.to_string())?;
        Self::parse(map)
    }

    fn parse(map: Mmap) -> Result<Self, String> {
        let bad = |what: &str| format!("not a KenLM trie language model: {what}");
        if map.len() < SANITY_SIZE + FIXED_PARAMETERS_SIZE || !map.starts_with(MAGIC) {
            return Err(bad("wrong header"));
        }
        let u32_at = |at: usize| u32::from_le_bytes(map[at..at + 4].try_into().unwrap());
        let u64_at = |at: usize| u64::from_le_bytes(map[at..at + 8].try_into().unwrap());
        let fixed = SANITY_SIZE;
        let order = map[fixed] as usize;
        if u32_at(fixed + 8) != TRIE || u32_at(fixed + 16) != TRIE_VERSION {
            return Err(bad("not a plain trie"));
        }
        if map[fixed + 12] == 0 {
            return Err(bad("no vocabulary strings"));
        }
        if order < 2 {
            return Err(bad("order below 2"));
        }
        let counts_at = fixed + FIXED_PARAMETERS_SIZE;
        if map.len() < counts_at + 8 * order {
            return Err(bad("truncated"));
        }
        let counts: Vec<u64> = (0..order).map(|i| u64_at(counts_at + 8 * i)).collect();
        let header = align8(counts_at + 8 * order);
        let vocab_size = 8 + 8 * counts[0] as usize;
        let unigrams = header + vocab_size;
        let mut at = unigrams + (counts[0] as usize + 2) * UNIGRAM_SIZE;
        let mut levels = Vec::with_capacity(order - 1);
        for n in 2..=order {
            let level = if n < order {
                Level::new(
                    at,
                    counts[0],
                    counts[n - 1],
                    MIDDLE_VALUE_BITS,
                    Some(counts[n]),
                )
            } else {
                Level::new(at, counts[0], counts[n - 1], LONGEST_VALUE_BITS, None)
            };
            at += level.size();
            levels.push(level);
        }
        if map.get(at..at + 6) != Some(b"<unk>\0") {
            return Err(bad("the vocabulary is not where the counts put it"));
        }
        let mut word_offsets = Vec::with_capacity(counts[0] as usize);
        let mut start = at;
        for (i, &byte) in map[at..].iter().enumerate() {
            if byte == 0 {
                word_offsets.push(start as u32);
                start = at + i + 1;
            }
        }
        if word_offsets.len() as u64 != counts[0] || map.len() > u32::MAX as usize {
            return Err(bad("wrong number of words"));
        }
        let mut lm = Self {
            map,
            order,
            unigrams,
            unigram_count: counts[0],
            levels,
            word_offsets,
            sorted_ids: Vec::new(),
        };
        let mut sorted: Vec<u32> = (0..counts[0] as u32).collect();
        sorted.sort_unstable_by(|&a, &b| lm.word_bytes(a).cmp(lm.word_bytes(b)));
        lm.sorted_ids = sorted;
        Ok(lm)
    }

    /// The model at `path` opened by an earlier call if still in use.
    pub fn shared(path: &Path) -> Result<Arc<Self>, String> {
        static OPEN: Mutex<Vec<(PathBuf, Weak<LanguageModel>)>> = Mutex::new(Vec::new());
        let mut open = OPEN.lock().unwrap_or_else(|e| e.into_inner());
        open.retain(|(_, lm)| lm.strong_count() > 0);
        if let Some(lm) = open
            .iter()
            .find(|(p, _)| p == path)
            .and_then(|(_, lm)| lm.upgrade())
        {
            return Ok(lm);
        }
        let lm = Arc::new(Self::open(path)?);
        open.push((path.to_path_buf(), Arc::downgrade(&lm)));
        Ok(lm)
    }

    pub fn order(&self) -> usize {
        self.order
    }

    fn word_bytes(&self, id: u32) -> &[u8] {
        let start = self.word_offsets[id as usize] as usize;
        let len = self.map[start..].iter().position(|&b| b == 0).unwrap_or(0);
        &self.map[start..start + len]
    }

    /// `UNKNOWN` when not in the vocabulary.
    pub fn id(&self, word: &str) -> u32 {
        self.sorted_ids
            .binary_search_by(|&id| self.word_bytes(id).cmp(word.as_bytes()))
            .map_or(UNKNOWN, |i| self.sorted_ids[i])
    }

    /// Whether some word of the vocabulary starts with `prefix`.
    pub fn is_prefix(&self, prefix: &str) -> bool {
        let i = self
            .sorted_ids
            .partition_point(|&id| self.word_bytes(id) < prefix.as_bytes());
        self.sorted_ids
            .get(i)
            .is_some_and(|&id| self.word_bytes(id).starts_with(prefix.as_bytes()))
    }

    fn bits(&self, bit: u64, len: u8) -> u64 {
        let at = (bit >> 3) as usize;
        let word = u64::from_le_bytes(self.map[at..at + 8].try_into().unwrap());
        (word >> (bit & 7)) & ((1u64 << len) - 1)
    }

    /// (prob, backoff, children `[begin, end)` in the bigram level).
    fn unigram(&self, word: u32) -> (f32, f32, (u64, u64)) {
        let word = if (word as u64) < self.unigram_count {
            word
        } else {
            UNKNOWN
        } as usize;
        let at = self.unigrams + word * UNIGRAM_SIZE;
        let f32_at = |at: usize| f32::from_le_bytes(self.map[at..at + 4].try_into().unwrap());
        let u64_at = |at: usize| u64::from_le_bytes(self.map[at..at + 8].try_into().unwrap());
        (
            f32_at(at),
            f32_at(at + 4),
            (u64_at(at + 8), u64_at(at + UNIGRAM_SIZE + 8)),
        )
    }

    /// The entry of `word` among `range` of `level`: the bit offset of its
    /// value, and its children's range unless `level` is the longest.
    fn find(&self, level: &Level, range: (u64, u64), word: u32) -> Option<(u64, (u64, u64))> {
        let base = level.start as u64 * 8;
        let total = level.total_bits as u64;
        let key = |i: u64| self.bits(base + i * total, level.word_bits);
        let (mut low, mut high) = range;
        while low < high {
            let middle = low + (high - low) / 2;
            match key(middle).cmp(&(word as u64)) {
                std::cmp::Ordering::Less => low = middle + 1,
                std::cmp::Ordering::Greater => high = middle,
                std::cmp::Ordering::Equal => {
                    let value = base + middle * total + level.word_bits as u64;
                    let children = if level.next_bits == 0 {
                        (0, 0)
                    } else {
                        let next = value + MIDDLE_VALUE_BITS as u64;
                        (
                            self.bits(next, level.next_bits),
                            self.bits(next + total, level.next_bits),
                        )
                    };
                    return Some((value, children));
                }
            }
        }
        None
    }

    fn prob_at(&self, bit: u64) -> f32 {
        f32::from_bits(self.bits(bit, 31) as u32 | 0x8000_0000)
    }

    fn backoff_at(&self, bit: u64) -> f32 {
        f32::from_bits(self.bits(bit + 31, 32) as u32)
    }

    /// Log10 probability of `word` after `context`, the most recent word
    /// first: the longest n-gram found, backed off through the longer
    /// contexts.
    pub fn score(&self, context: &[u32], word: u32) -> f32 {
        let context = &context[..context.len().min(self.order - 1)];
        let (mut prob, _, mut children) = self.unigram(word);
        let mut matched = 0;
        for (i, &previous) in context.iter().enumerate() {
            match self.find(&self.levels[i], children, previous) {
                Some((value, next)) => {
                    prob = self.prob_at(value);
                    children = next;
                    matched = i + 1;
                }
                None => break,
            }
        }
        if matched < context.len() {
            let (_, backoff, mut children) = self.unigram(context[0]);
            if matched == 0 {
                prob += backoff;
            }
            for (i, &previous) in context.iter().enumerate().skip(1) {
                match self.find(&self.levels[i - 1], children, previous) {
                    Some((value, next)) => {
                        if i >= matched {
                            prob += self.backoff_at(value);
                        }
                        children = next;
                    }
                    None => break,
                }
            }
        }
        prob
    }
}

#[cfg(test)]
#[path = "tests/lm.rs"]
pub(crate) mod tests;
