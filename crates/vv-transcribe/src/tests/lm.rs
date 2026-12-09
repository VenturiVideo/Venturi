use super::*;

use std::sync::atomic::{AtomicUsize, Ordering};

fn put(bytes: &mut [u8], bit: u64, len: u8, value: u64) {
    for i in 0..len as u64 {
        if value >> i & 1 == 1 {
            let at = bit + i;
            bytes[(at / 8) as usize] |= 1 << (at % 8);
        }
    }
}

/// A trie model of `ngrams`, `("w1 w2", log10 prob, log10 backoff)`, laid
/// out as KenLM's `build_binary trie` does. As in an ARPA file, every
/// n-gram needs its prefix and suffix.
pub(crate) fn build(ngrams: &[(&str, f32, f32)]) -> LanguageModel {
    let mut vocab = vec!["<unk>"];
    for (text, ..) in ngrams {
        for word in text.split(' ') {
            if !vocab.contains(&word) {
                vocab.push(word);
            }
        }
    }
    let id = |word: &str| vocab.iter().position(|v| *v == word).unwrap() as u64;
    let order = ngrams
        .iter()
        .map(|(t, ..)| t.split(' ').count())
        .max()
        .unwrap();
    // Each n-gram newest word first, sorted: the trie's order.
    let mut levels: Vec<Vec<(Vec<u64>, f32, f32)>> = vec![Vec::new(); order];
    for &(text, prob, backoff) in ngrams {
        let ids: Vec<u64> = text.split(' ').rev().map(id).collect();
        levels[ids.len() - 1].push((ids, prob, backoff));
    }
    for level in &mut levels {
        level.sort_by(|a, b| a.0.cmp(&b.0));
    }
    assert_eq!(levels[0].len(), vocab.len(), "every word needs a unigram");
    let counts: Vec<u64> = levels.iter().map(|l| l.len() as u64).collect();
    let next = |n: usize, ids: &[u64]| -> u64 {
        levels
            .get(n + 1)
            .map_or(0, |l| l.partition_point(|e| e.0[..=n] < *ids) as u64)
    };

    let mut bytes = MAGIC.to_vec();
    bytes.resize(56, 0);
    for f in [0.0f32, 1.0, -0.5] {
        bytes.extend(f.to_le_bytes());
    }
    for u in [1u32, u32::MAX, 0] {
        bytes.extend(u.to_le_bytes());
    }
    bytes.extend(1u64.to_le_bytes());
    bytes.extend([order as u8, 0, 0, 0]);
    bytes.extend(1.5f32.to_le_bytes());
    bytes.extend(TRIE.to_le_bytes());
    bytes.extend([1, 0, 0, 0]);
    bytes.extend(TRIE_VERSION.to_le_bytes());
    for count in &counts {
        bytes.extend(count.to_le_bytes());
    }
    bytes.resize(align8(bytes.len()), 0);
    bytes.extend((counts[0] - 1).to_le_bytes());
    bytes.resize(bytes.len() + 8 * counts[0] as usize, 0);
    for (ids, prob, backoff) in &levels[0] {
        bytes.extend(prob.to_le_bytes());
        bytes.extend(backoff.to_le_bytes());
        bytes.extend(next(0, ids).to_le_bytes());
    }
    bytes.extend([0u8; 8]);
    bytes.extend(counts.get(1).copied().unwrap_or(0).to_le_bytes());
    bytes.extend([0u8; UNIGRAM_SIZE]);
    for n in 1..order {
        let longest = n == order - 1;
        let level = if longest {
            Level::new(0, counts[0], counts[n], LONGEST_VALUE_BITS, None)
        } else {
            Level::new(
                0,
                counts[0],
                counts[n],
                MIDDLE_VALUE_BITS,
                Some(counts[n + 1]),
            )
        };
        let mut packed = vec![0u8; level.size()];
        let total = level.total_bits as u64;
        let write_next = |packed: &mut [u8], i: u64, value: u64| {
            let at = i * total + (total - level.next_bits as u64);
            put(packed, at, level.next_bits, value);
        };
        for (i, (ids, prob, backoff)) in levels[n].iter().enumerate() {
            let mut at = i as u64 * total;
            put(&mut packed, at, level.word_bits, ids[n]);
            at += level.word_bits as u64;
            put(&mut packed, at, 31, (prob.to_bits() & 0x7fff_ffff) as u64);
            if !longest {
                put(&mut packed, at + 31, 32, backoff.to_bits() as u64);
                write_next(&mut packed, i as u64, next(n, ids));
            }
        }
        if !longest {
            write_next(&mut packed, counts[n], counts[n + 1]);
        }
        bytes.extend(packed);
    }
    for word in &vocab {
        bytes.extend(word.as_bytes());
        bytes.push(0);
    }

    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let path = std::env::temp_dir().join(format!(
        "vv-lm-{}-{}.binary",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::write(&path, bytes).unwrap();
    let lm = LanguageModel::open(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    lm
}

fn tiny() -> LanguageModel {
    build(&[
        ("<unk>", -3.0, 0.0),
        ("<s>", -99.0, -0.5),
        ("</s>", -1.0, 0.0),
        ("il", -1.0, -0.3),
        ("cane", -1.5, -0.2),
        ("gatto", -1.6, -0.1),
        ("dorme", -2.0, 0.0),
        ("<s> il", -0.5, -0.4),
        ("il cane", -0.4, -0.25),
        ("il gatto", -0.6, 0.0),
        ("cane dorme", -1.2, 0.0),
        ("il cane dorme", -0.1, 0.0),
    ])
}

fn ids(lm: &LanguageModel, newest_first: &[&str]) -> Vec<u32> {
    newest_first.iter().map(|w| lm.id(w)).collect()
}

#[test]
fn required_bits_fit_the_maximum() {
    assert_eq!(required_bits(0), 0);
    assert_eq!(required_bits(1), 1);
    assert_eq!(required_bits(255), 8);
    assert_eq!(required_bits(256), 9);
}

#[test]
fn words_are_found_by_text_and_prefix() {
    let lm = tiny();
    assert_eq!(lm.order(), 3);
    assert_eq!(lm.id("gatto"), 5);
    assert_eq!(lm.id("gatt"), UNKNOWN);
    assert!(lm.is_prefix("ga") && lm.is_prefix("dorme"));
    assert!(!lm.is_prefix("gx") && !lm.is_prefix("dormed"));
}

#[test]
fn the_longest_ngram_found_scores() {
    let lm = tiny();
    let score = |context: &[&str], word| lm.score(&ids(&lm, context), lm.id(word));
    assert_eq!(score(&[], "cane"), -1.5);
    assert_eq!(score(&["il"], "cane"), -0.4);
    assert_eq!(score(&["cane"], "dorme"), -1.2);
    assert_eq!(score(&["cane", "il"], "dorme"), -0.1);
    assert_eq!(score(&["cane", "il", "<s>"], "dorme"), -0.1);
}

#[test]
fn missing_ngrams_back_off_through_each_longer_context() {
    let lm = tiny();
    let score = |context: &[&str], word: &str, expected: f32| {
        let got = lm.score(&ids(&lm, context), lm.id(word));
        assert!(
            (got - expected).abs() < 1e-6,
            "{word} after {context:?}: {got}"
        );
    };
    // P(cane | gatto) = backoff(gatto) + P(cane).
    score(&["gatto"], "cane", -0.1 + -1.5);
    // P(il | il cane) adds backoff(il cane) and backoff(cane) to P(il).
    score(&["cane", "il"], "il", -0.25 + -0.2 + -1.0);
    // P(gatto | <s> il): the trigram is missing, the bigram il gatto found.
    score(&["il", "<s>"], "gatto", -0.4 + -0.6);
    score(&["nessuno"], "il", -1.0);
}

/// `VV_LM`: a lm.binary. Every word's probability after a context, backed
/// off where needed, sums to one.
#[test]
#[ignore = "needs a language model: VV_LM=path/lm.binary"]
fn probabilities_after_a_context_sum_to_one() {
    let lm = LanguageModel::open(std::env::var("VV_LM").unwrap().as_ref()).unwrap();
    let contexts: [&[&str]; 5] = [
        &[],
        &["<s>"],
        &["di", "parte"],
        &["la", "fine", "a"],
        &["zzzz", "questo", "è"],
    ];
    for context in contexts {
        let ids: Vec<u32> = context.iter().rev().map(|w| lm.id(w)).collect();
        let total: f64 = (1..lm.word_offsets.len() as u32)
            .filter(|&w| lm.word_bytes(w) != b"<s>")
            .map(|w| 10f64.powf(lm.score(&ids, w) as f64))
            .sum::<f64>()
            + 10f64.powf(lm.score(&ids, UNKNOWN) as f64);
        assert!((total - 1.0).abs() < 1e-3, "{context:?}: {total}");
    }
}
