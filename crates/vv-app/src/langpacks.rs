//! The transcription languages installed, with their language models, and
//! their downloads: in the app
//! rather than in the settings window, so a download goes on once it is
//! closed.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;

use vv_session::transcript::{self, Language};

/// What of a language is downloaded.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Pack {
    Speech,
    Spelling,
}

impl Pack {
    fn size(self, language: &Language) -> u64 {
        match self {
            Pack::Speech => language.size,
            Pack::Spelling => language.lm.as_ref().map_or(0, |lm| lm.size),
        }
    }
}

struct Download {
    language: &'static Language,
    pack: Pack,
    bytes: Arc<AtomicU64>,
    cancel: Arc<AtomicBool>,
    done: mpsc::Receiver<Result<(), String>>,
}

#[derive(Default)]
pub(crate) struct Langpacks {
    /// Read from disk on first use: tests set it instead.
    loaded: bool,
    installed: Vec<&'static Language>,
    spelling: Vec<&'static Language>,
    default: Option<&'static Language>,
    downloads: Vec<Download>,
    /// Of the transcription going on: removing it would make the job
    /// download it again.
    pub(crate) in_use: Option<&'static str>,
    pub(crate) error: Option<String>,
}

impl Langpacks {
    #[cfg(test)]
    pub(crate) fn with(installed: Vec<&'static Language>) -> Self {
        Self {
            loaded: true,
            default: installed.first().copied(),
            installed,
            ..Default::default()
        }
    }

    fn load(&mut self) {
        if !self.loaded {
            self.refresh();
        }
    }

    fn refresh(&mut self) {
        self.loaded = true;
        self.installed = transcript::installed_languages();
        self.spelling = transcript::LANGUAGES
            .iter()
            .filter(|l| transcript::lm_installed(l))
            .collect();
        self.default = transcript::default_language();
    }

    /// In the order of `transcript::LANGUAGES`.
    pub(crate) fn installed(&mut self) -> &[&'static Language] {
        self.load();
        &self.installed
    }

    pub(crate) fn is_installed(&mut self, language: &Language) -> bool {
        self.installed().iter().any(|l| l.code == language.code)
    }

    pub(crate) fn has_spelling(&mut self, language: &Language) -> bool {
        self.load();
        self.spelling.iter().any(|l| l.code == language.code)
    }

    pub(crate) fn default_language(&mut self) -> Option<&'static Language> {
        self.load();
        self.default
    }

    pub(crate) fn set_default(&mut self, language: &'static Language) {
        match transcript::set_default_language(language) {
            Ok(()) => self.default = Some(language),
            Err(e) => self.error = Some(e),
        }
    }

    /// `(bytes, total)` of the download of `pack` of `language`, if one is
    /// going on.
    pub(crate) fn progress(&self, language: &Language, pack: Pack) -> Option<(u64, u64)> {
        self.downloads
            .iter()
            .find(|d| {
                d.language.code == language.code
                    && d.pack == pack
                    && !d.cancel.load(Ordering::Relaxed)
            })
            .map(|d| (d.bytes.load(Ordering::Relaxed), pack.size(language)))
    }

    pub(crate) fn download(
        &mut self,
        ctx: &egui::Context,
        language: &'static Language,
        pack: Pack,
    ) {
        if self.progress(language, pack).is_some() {
            return;
        }
        let bytes = Arc::new(AtomicU64::new(0));
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, done) = mpsc::channel();
        let (thread_bytes, thread_cancel, ctx) = (bytes.clone(), cancel.clone(), ctx.clone());
        std::thread::spawn(move || {
            let mut last_mb = 0;
            let on_progress = |done, _| {
                thread_bytes.store(done, Ordering::Relaxed);
                if done >> 20 != last_mb {
                    last_mb = done >> 20;
                    ctx.request_repaint();
                }
                if thread_cancel.load(Ordering::Relaxed) {
                    std::ops::ControlFlow::Break(())
                } else {
                    std::ops::ControlFlow::Continue(())
                }
            };
            let result = match pack {
                Pack::Speech => transcript::install(language, on_progress),
                Pack::Spelling => transcript::install_lm(language, on_progress),
            };
            let _ = tx.send(result);
            ctx.request_repaint();
        });
        self.error = None;
        self.downloads.push(Download {
            language,
            pack,
            bytes,
            cancel,
            done,
        });
    }

    /// Hidden at once, even while a stalled read holds the thread: it ends
    /// on its read timeout, and `poll` still hears of it, in case it had
    /// just finished.
    pub(crate) fn cancel(&mut self, language: &Language, pack: Pack) {
        for download in &self.downloads {
            if download.language.code == language.code && download.pack == pack {
                download.cancel.store(true, Ordering::Relaxed);
            }
        }
    }

    pub(crate) fn remove(&mut self, language: &Language) {
        self.cancel(language, Pack::Spelling);
        if let Err(e) = transcript::uninstall(language) {
            self.error = Some(e);
        }
        self.refresh();
    }

    pub(crate) fn remove_spelling(&mut self, language: &Language) {
        if let Err(e) = transcript::uninstall_lm(language) {
            self.error = Some(e);
        }
        self.refresh();
    }

    /// Picks up the downloads that ended.
    pub(crate) fn poll(&mut self) {
        let mut ended = false;
        let mut error = None;
        self.downloads.retain(|d| match d.done.try_recv() {
            Ok(result) => {
                ended = true;
                if let Err(e) = result
                    && !d.cancel.load(Ordering::Relaxed)
                {
                    error = Some(format!("{}: {e}", d.language.name));
                }
                false
            }
            Err(mpsc::TryRecvError::Empty) => true,
            Err(mpsc::TryRecvError::Disconnected) => {
                ended = true;
                false
            }
        });
        if ended {
            self.refresh();
        }
        if error.is_some() {
            self.error = error;
        }
    }
}
