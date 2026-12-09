use super::*;

#[test]
fn every_vocab_has_the_blank_and_delimiter_where_ctc_expects_them() {
    for language in &LANGUAGES {
        let vocab = language.vocab().unwrap();
        assert_eq!((vocab.blank, vocab.delimiter), (0, 4), "{}", language.code);
        assert_eq!(vocab.tokens[vocab.delimiter], "|");
        assert!(vocab.tokens[..4].iter().all(String::is_empty));
        assert!(
            vocab.tokens[5..].iter().all(|t| !t.is_empty()),
            "{}",
            language.code
        );
    }
}

#[test]
fn codes_and_downloaded_files_are_unique() {
    for (i, a) in LANGUAGES.iter().enumerate() {
        for b in &LANGUAGES[i + 1..] {
            assert_ne!(a.code, b.code);
        }
    }
    let mut names: Vec<String> = LANGUAGES
        .iter()
        .flat_map(|l| [Some(l.weights()), l.lm_file()])
        .flatten()
        .map(|f| f.file_name)
        .collect();
    let count = names.len();
    names.sort();
    names.dedup();
    assert_eq!(names.len(), count);
}
