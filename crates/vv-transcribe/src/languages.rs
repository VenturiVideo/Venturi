//! The languages the model comes in: wav2vec2 XLSR-53 fine-tuned on each by
//! the same author, the same network but for the output layer, as wide as
//! the language's alphabet.

use std::collections::HashMap;

pub struct Language {
    /// ISO 639-1: the key in settings and transcript caches.
    pub code: &'static str,
    /// In the language itself.
    pub name: &'static str,
    /// Hugging Face repository under `jonatasgrosman`; also names the model
    /// in caches.
    pub repo: &'static str,
    /// The revision with a safetensors file (a conversion pull request for
    /// most).
    pub revision: &'static str,
    pub size: u64,
    pub sha256: &'static str,
    /// The repository's vocab.json at `revision`.
    vocab_json: &'static str,
}

/// Left out: Arabic and Persian, as the UI cannot shape right-to-left text,
/// and Finnish, whose vocab.json has 35 ids for 34 outputs.
pub const LANGUAGES: [Language; 11] = [
    Language {
        code: "en",
        name: "English",
        repo: "wav2vec2-large-xlsr-53-english",
        revision: "569a6236e92bd5f7652a0420bfe9bb94c5664080",
        size: 1_261_942_732,
        sha256: "6144f8464c6aaa220dd57c5a2ad4039b5710dcf8ee6e67057675f76597c19875",
        vocab_json: include_str!("../model/vocab/en.json"),
    },
    Language {
        code: "es",
        name: "Español",
        repo: "wav2vec2-large-xlsr-53-spanish",
        revision: "80106547eee5065e01618d6588c22c256e8d0e70",
        size: 1_261_975_532,
        sha256: "89a23a747328eeef7b8a857c45e54dfbad0833965a01c0734512da45c8259f69",
        vocab_json: include_str!("../model/vocab/es.json"),
    },
    Language {
        code: "fr",
        name: "Français",
        repo: "wav2vec2-large-xlsr-53-french",
        revision: "70db24a266633ffcc8edce4e72f3a5cb69d602d6",
        size: 1_262_049_332,
        sha256: "1f98467eec9046809bb3a9e91241872f4891affcbbfb92b97acb1d6326f167d9",
        vocab_json: include_str!("../model/vocab/fr.json"),
    },
    Language {
        code: "de",
        name: "Deutsch",
        repo: "wav2vec2-large-xlsr-53-german",
        revision: "d34ccf41b3e37252e6cfac0e53bb1727dc0524bb",
        size: 1_261_963_232,
        sha256: "ae20798f5d1c708a5d144c397fb417a960d49c88c89cd2efaf937e3b0873a363",
        vocab_json: include_str!("../model/vocab/de.json"),
    },
    Language {
        code: "it",
        name: "Italiano",
        repo: "wav2vec2-large-xlsr-53-italian",
        revision: "de6aed5a086b6713798c76a93bc53c73ca1e02b6",
        size: 1_261_987_832,
        sha256: "775e0eb418da3cba91a0ba3b499b22448b784c604c571bfeefe2c2a73c6bd6f5",
        vocab_json: include_str!("../model/vocab/it.json"),
    },
    Language {
        code: "pt",
        name: "Português",
        repo: "wav2vec2-large-xlsr-53-portuguese",
        revision: "fc5de7b7c6c8972dc9fb72242eba23c0ef97ed85",
        size: 1_261_996_032,
        sha256: "04129275209bf754d29dff89aa622dc9cd718e999d2a0239a8058c80d40937bb",
        vocab_json: include_str!("../model/vocab/pt.json"),
    },
    Language {
        code: "nl",
        name: "Nederlands",
        repo: "wav2vec2-large-xlsr-53-dutch",
        revision: "3f9aecf7b5f1769750f07c1cd0144b3c9a19ea9c",
        size: 1_261_967_332,
        sha256: "6920818087dd7fc72453cf6ff0c79199ecae21a2f11c4c7e06f4c7d681b83edd",
        vocab_json: include_str!("../model/vocab/nl.json"),
    },
    Language {
        code: "pl",
        name: "Polski",
        repo: "wav2vec2-large-xlsr-53-polish",
        revision: "0b61f5638f60f68c00390ba76d05643b18571a25",
        size: 1_261_971_432,
        sha256: "4a102000d8069c2e680eff752e1b96f7288fe45d7862c298324a8b55043415b8",
        vocab_json: include_str!("../model/vocab/pl.json"),
    },
    Language {
        code: "ru",
        name: "Русский",
        repo: "wav2vec2-large-xlsr-53-russian",
        revision: "83aeeb043f17655b11eadeec7a5f370ab718bf86",
        size: 1_261_967_332,
        sha256: "bbed9583268843054d8254be55fed9b5b1c466ebcd5cacc031757ea8991ab4fd",
        vocab_json: include_str!("../model/vocab/ru.json"),
    },
    Language {
        code: "hu",
        name: "Magyar",
        repo: "wav2vec2-large-xlsr-53-hungarian",
        revision: "77b5aa02adf7577dc92a6e31856438b043b24000",
        size: 1_261_975_532,
        sha256: "03b78fe5243323cda3734efbdf17cab06b7800ca3c849a32de6fddfae3c39a74",
        vocab_json: include_str!("../model/vocab/hu.json"),
    },
    Language {
        code: "el",
        name: "Ελληνικά",
        repo: "wav2vec2-large-xlsr-53-greek",
        revision: "3a24c831c53ff68aa12b1f9bf6cdb8a9006122d6",
        size: 1_261_975_532,
        sha256: "32f897c1f40705bfd1d076017e9d7899aca5ed0ecb1e22a4ed716b76b12eded8",
        vocab_json: include_str!("../model/vocab/el.json"),
    },
];

pub fn language(code: &str) -> Option<&'static Language> {
    LANGUAGES.iter().find(|l| l.code == code)
}

impl Language {
    pub fn weights_url(&self) -> String {
        format!(
            "https://huggingface.co/jonatasgrosman/{}/resolve/{}/model.safetensors",
            self.repo, self.revision
        )
    }

    pub fn weights_file_name(&self) -> String {
        format!("{}.safetensors", self.repo)
    }

    pub(crate) fn vocab(&self) -> Result<Vocab, String> {
        Vocab::parse(self.vocab_json)
    }
}

/// The model's output tokens, by id.
#[derive(Debug, Clone)]
pub(crate) struct Vocab {
    /// Special tokens (`<pad>`, `<unk>`…) are empty: they write nothing.
    pub tokens: Vec<String>,
    pub blank: usize,
    pub delimiter: usize,
}

impl Vocab {
    pub(crate) fn parse(json: &str) -> Result<Self, String> {
        let ids: HashMap<String, usize> = serde_json::from_str(json).map_err(|e| e.to_string())?;
        let mut tokens = vec![String::new(); ids.values().max().map_or(0, |m| m + 1)];
        for (token, &id) in &ids {
            if !(token.starts_with('<') && token.ends_with('>')) {
                // Greek and Hungarian write capitals: lowercase like the others.
                tokens[id] = token.to_lowercase();
            }
        }
        let id_of = |token: &str| {
            ids.get(token)
                .copied()
                .ok_or_else(|| format!("the vocab has no {token}"))
        };
        Ok(Self {
            tokens,
            blank: id_of("<pad>")?,
            delimiter: id_of("|")?,
        })
    }
}

#[cfg(test)]
#[path = "tests/languages.rs"]
mod tests;
