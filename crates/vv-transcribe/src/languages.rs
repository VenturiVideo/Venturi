//! The languages the model comes in: wav2vec2 XLSR-53 fine-tuned on each by
//! the same author, the same network but for the output layer, as wide as
//! the language's alphabet.

use std::collections::HashMap;

use crate::download::Remote;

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
    pub lm: Option<LmFile>,
}

/// The repository's KenLM model, `language_model/lm.binary`.
pub struct LmFile {
    pub revision: &'static str,
    pub size: u64,
    pub sha256: &'static str,
}

/// Hungarian and Greek have no language model. Left out: Arabic and Persian, as the UI cannot shape right-to-left text,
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
        lm: Some(LmFile {
            revision: "569a6236e92bd5f7652a0420bfe9bb94c5664080",
            size: 862_913_451,
            sha256: "47e16abf6384ebd1b3395144330b60710dc43f3d16c4b2b4794071cd117230e5",
        }),
    },
    Language {
        code: "es",
        name: "Español",
        repo: "wav2vec2-large-xlsr-53-spanish",
        revision: "80106547eee5065e01618d6588c22c256e8d0e70",
        size: 1_261_975_532,
        sha256: "89a23a747328eeef7b8a857c45e54dfbad0833965a01c0734512da45c8259f69",
        vocab_json: include_str!("../model/vocab/es.json"),
        lm: Some(LmFile {
            revision: "96d7e9b4e4a78af515a3c6d3cee7c0826045d276",
            size: 1_196_198_232,
            sha256: "3ec8c1fa65bd99a5241ec147c0a082060f290181af1068afb945f5d44e29b35a",
        }),
    },
    Language {
        code: "fr",
        name: "Français",
        repo: "wav2vec2-large-xlsr-53-french",
        revision: "70db24a266633ffcc8edce4e72f3a5cb69d602d6",
        size: 1_262_049_332,
        sha256: "1f98467eec9046809bb3a9e91241872f4891affcbbfb92b97acb1d6326f167d9",
        vocab_json: include_str!("../model/vocab/fr.json"),
        lm: Some(LmFile {
            revision: "7c79e105a6525d38e1e69f640b974b4a679723cc",
            size: 1_152_710_843,
            sha256: "3bf65ae758f1233037f33763a7d1490e048d9a8e9af7e61d56d010228b3a8eaf",
        }),
    },
    Language {
        code: "de",
        name: "Deutsch",
        repo: "wav2vec2-large-xlsr-53-german",
        revision: "d34ccf41b3e37252e6cfac0e53bb1727dc0524bb",
        size: 1_261_963_232,
        sha256: "ae20798f5d1c708a5d144c397fb417a960d49c88c89cd2efaf937e3b0873a363",
        vocab_json: include_str!("../model/vocab/de.json"),
        lm: Some(LmFile {
            revision: "4b8a02957378d0f2da2ef74091156b032c485a89",
            size: 1_393_421_477,
            sha256: "1b406a87efac267f6404fe991869186701f40ef2ea2e6304a97eaa1cb928e7eb",
        }),
    },
    Language {
        code: "it",
        name: "Italiano",
        repo: "wav2vec2-large-xlsr-53-italian",
        revision: "de6aed5a086b6713798c76a93bc53c73ca1e02b6",
        size: 1_261_987_832,
        sha256: "775e0eb418da3cba91a0ba3b499b22448b784c604c571bfeefe2c2a73c6bd6f5",
        vocab_json: include_str!("../model/vocab/it.json"),
        lm: Some(LmFile {
            revision: "dab04a3e00d8326052f3fb22a6ff276b822f6131",
            size: 1_367_488_203,
            sha256: "a6ddf4ea4ce5e9db6269f9c77047ef358624804d940d0b23b2060ec69d22bb2d",
        }),
    },
    Language {
        code: "pt",
        name: "Português",
        repo: "wav2vec2-large-xlsr-53-portuguese",
        revision: "fc5de7b7c6c8972dc9fb72242eba23c0ef97ed85",
        size: 1_261_996_032,
        sha256: "04129275209bf754d29dff89aa622dc9cd718e999d2a0239a8058c80d40937bb",
        vocab_json: include_str!("../model/vocab/pt.json"),
        lm: Some(LmFile {
            revision: "634ac655299bcdc46c83bc01da9bab52d2987e4f",
            size: 1_182_518_752,
            sha256: "85fcd2ff940b967b801090070c2325c0c3b3005fc0e26e167f44fcddc56e2439",
        }),
    },
    Language {
        code: "nl",
        name: "Nederlands",
        repo: "wav2vec2-large-xlsr-53-dutch",
        revision: "3f9aecf7b5f1769750f07c1cd0144b3c9a19ea9c",
        size: 1_261_967_332,
        sha256: "6920818087dd7fc72453cf6ff0c79199ecae21a2f11c4c7e06f4c7d681b83edd",
        vocab_json: include_str!("../model/vocab/nl.json"),
        lm: Some(LmFile {
            revision: "46f221381d200f7bef268309b3f02023ccf11fcc",
            size: 1_382_748_503,
            sha256: "8055a0ea0c37ca1b962d18fa0fd81293979338d4f736fe9c69b5289b37278c27",
        }),
    },
    Language {
        code: "pl",
        name: "Polski",
        repo: "wav2vec2-large-xlsr-53-polish",
        revision: "0b61f5638f60f68c00390ba76d05643b18571a25",
        size: 1_261_971_432,
        sha256: "4a102000d8069c2e680eff752e1b96f7288fe45d7862c298324a8b55043415b8",
        vocab_json: include_str!("../model/vocab/pl.json"),
        lm: Some(LmFile {
            revision: "6b1cea36bd8bc5f65ec8081667cd9c0207d51970",
            size: 1_628_858_942,
            sha256: "f1df471209afd17b6476d8ff10707e55444b77c99609ade5d75e65dd2bf464b5",
        }),
    },
    Language {
        code: "ru",
        name: "Русский",
        repo: "wav2vec2-large-xlsr-53-russian",
        revision: "83aeeb043f17655b11eadeec7a5f370ab718bf86",
        size: 1_261_967_332,
        sha256: "bbed9583268843054d8254be55fed9b5b1c466ebcd5cacc031757ea8991ab4fd",
        vocab_json: include_str!("../model/vocab/ru.json"),
        lm: Some(LmFile {
            revision: "2329100508896c6d9b157019803ab5601e6f3406",
            size: 1_486_935_543,
            sha256: "01a8fba99ad0d5157e060ea7bee83adb7bc7025606e6f98a783da1413b6edbaf",
        }),
    },
    Language {
        code: "hu",
        name: "Magyar",
        repo: "wav2vec2-large-xlsr-53-hungarian",
        revision: "77b5aa02adf7577dc92a6e31856438b043b24000",
        size: 1_261_975_532,
        sha256: "03b78fe5243323cda3734efbdf17cab06b7800ca3c849a32de6fddfae3c39a74",
        vocab_json: include_str!("../model/vocab/hu.json"),
        lm: None,
    },
    Language {
        code: "el",
        name: "Ελληνικά",
        repo: "wav2vec2-large-xlsr-53-greek",
        revision: "3a24c831c53ff68aa12b1f9bf6cdb8a9006122d6",
        size: 1_261_975_532,
        sha256: "32f897c1f40705bfd1d076017e9d7899aca5ed0ecb1e22a4ed716b76b12eded8",
        vocab_json: include_str!("../model/vocab/el.json"),
        lm: None,
    },
];

pub fn language(code: &str) -> Option<&'static Language> {
    LANGUAGES.iter().find(|l| l.code == code)
}

impl Language {
    pub fn weights(&self) -> Remote {
        Remote {
            url: format!(
                "https://huggingface.co/jonatasgrosman/{}/resolve/{}/model.safetensors",
                self.repo, self.revision
            ),
            file_name: format!("{}.safetensors", self.repo),
            size: self.size,
            sha256: self.sha256,
        }
    }

    pub fn lm_file(&self) -> Option<Remote> {
        self.lm.as_ref().map(|lm| Remote {
            url: format!(
                "https://huggingface.co/jonatasgrosman/{}/resolve/{}/language_model/lm.binary",
                self.repo, lm.revision
            ),
            file_name: format!("{}-lm.binary", self.repo),
            size: lm.size,
            sha256: lm.sha256,
        })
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
