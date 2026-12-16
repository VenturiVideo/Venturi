//! The transcription languages installed, and their downloads: in the app
//! rather than in the settings window, so a download goes on once it is
//! closed.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;

use vv_session::transcript::{self, Engine, Language};
use vv_session::transcript_models::{self, Device};

/// What `in_use` holds while a Parakeet job runs, and what the settings
/// confirm against: no language code can be it.
pub(crate) const PARAKEET: &str = "parakeet";

struct Download {
    language: &'static Language,
    bytes: Arc<AtomicU64>,
    cancel: Arc<AtomicBool>,
    done: mpsc::Receiver<Result<(), String>>,
}

/// The model download, of which only one goes on at a time.
struct ParakeetDownload {
    bytes: Arc<AtomicU64>,
    cancel: Arc<AtomicBool>,
    done: mpsc::Receiver<Result<(), String>>,
}

#[derive(Default)]
pub(crate) struct Langpacks {
    /// Read from disk on first use: tests set it instead.
    loaded: bool,
    installed: Vec<&'static Language>,
    default: Option<&'static Language>,
    engine: Engine,
    device: Option<Device>,
    keep_loaded: bool,
    downloads: Vec<Download>,
    parakeet: Option<ParakeetDownload>,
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

    #[cfg(test)]
    pub(crate) fn with_engine(self, engine: Engine) -> Self {
        Self { engine, ..self }
    }

    fn load(&mut self) {
        if !self.loaded {
            self.refresh();
        }
    }

    fn refresh(&mut self) {
        self.loaded = true;
        self.installed = transcript::installed_languages();
        self.default = transcript::default_language();
        self.engine = transcript::engine();
        self.device = Some(transcript_models::device());
        self.keep_loaded = transcript_models::keep_loaded();
    }

    /// In the order of `transcript::LANGUAGES`.
    pub(crate) fn installed(&mut self) -> &[&'static Language] {
        self.load();
        &self.installed
    }

    /// The engine transcribing, as last read from disk.
    pub(crate) fn engine(&mut self) -> Engine {
        self.load();
        self.engine
    }

    pub(crate) fn set_engine(&mut self, engine: Engine) {
        match transcript::set_engine(engine) {
            // The effective engine, not the picked one: `VV_TRANSCRIBE_ENGINE`
            // overrides it, and an unavailable choice falls back.
            Ok(()) => self.engine = transcript::engine(),
            Err(e) => self.error = Some(e),
        }
    }

    pub(crate) fn device(&mut self) -> Device {
        self.load();
        self.device.unwrap_or(Device::Cpu)
    }

    pub(crate) fn set_device(&mut self, device: Device) {
        match transcript_models::set_device(device) {
            // `VV_TRANSCRIBE_DEVICE` overrides the choice.
            Ok(()) => {
                self.device = Some(transcript_models::device());
                self.error = None;
            }
            Err(e) => self.error = Some(e),
        }
    }

    pub(crate) fn keep_loaded(&mut self) -> bool {
        self.load();
        self.keep_loaded
    }

    pub(crate) fn set_keep_loaded(&mut self, keep: bool) {
        match transcript_models::set_keep_loaded(keep) {
            Ok(()) => {
                self.keep_loaded = keep;
                self.error = None;
            }
            Err(e) => self.error = Some(e),
        }
    }

    pub(crate) fn is_installed(&mut self, language: &Language) -> bool {
        self.installed().iter().any(|l| l.code == language.code)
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

    /// `(bytes, total)` of the download of `language`, if one is going on.
    pub(crate) fn progress(&self, language: &Language) -> Option<(u64, u64)> {
        self.downloads
            .iter()
            .find(|d| d.language.code == language.code && !d.cancel.load(Ordering::Relaxed))
            .map(|d| (d.bytes.load(Ordering::Relaxed), language.size))
    }

    pub(crate) fn download(&mut self, ctx: &egui::Context, language: &'static Language) {
        if self.progress(language).is_some() {
            return;
        }
        let bytes = Arc::new(AtomicU64::new(0));
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, done) = mpsc::channel();
        let (thread_bytes, thread_cancel, ctx) = (bytes.clone(), cancel.clone(), ctx.clone());
        std::thread::spawn(move || {
            let mut last_mb = 0;
            let result = transcript::install(language, |done, _| {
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
            });
            let _ = tx.send(result);
            ctx.request_repaint();
        });
        self.error = None;
        self.downloads.push(Download {
            language,
            bytes,
            cancel,
            done,
        });
    }

    /// Hidden at once, even while a stalled read holds the thread: it ends
    /// on its read timeout, and `poll` still hears of it, in case it had
    /// just finished.
    pub(crate) fn cancel(&mut self, language: &Language) {
        for download in &self.downloads {
            if download.language.code == language.code {
                download.cancel.store(true, Ordering::Relaxed);
            }
        }
    }

    pub(crate) fn remove(&mut self, language: &Language) {
        if let Err(e) = transcript::uninstall(language) {
            self.error = Some(e);
        }
        self.refresh();
    }

    /// `(bytes, total)` of the Parakeet model download, if one is going on.
    pub(crate) fn parakeet_progress(&self) -> Option<(u64, u64)> {
        let download = self.parakeet.as_ref()?;
        (!download.cancel.load(Ordering::Relaxed)).then_some((
            download.bytes.load(Ordering::Relaxed),
            transcript::parakeet_size(),
        ))
    }

    pub(crate) fn download_parakeet(&mut self, ctx: &egui::Context) {
        if self.parakeet_progress().is_some() {
            return;
        }
        let bytes = Arc::new(AtomicU64::new(0));
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, done) = mpsc::channel();
        let (thread_bytes, thread_cancel, ctx) = (bytes.clone(), cancel.clone(), ctx.clone());
        std::thread::spawn(move || {
            let mut last_mb = 0;
            let result = transcript::install_parakeet(|done, _| {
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
            });
            let _ = tx.send(result);
            ctx.request_repaint();
        });
        self.error = None;
        self.parakeet = Some(ParakeetDownload {
            bytes,
            cancel,
            done,
        });
    }

    /// Hidden at once, like the language downloads'.
    pub(crate) fn cancel_parakeet(&mut self) {
        if let Some(download) = &self.parakeet {
            download.cancel.store(true, Ordering::Relaxed);
        }
    }

    pub(crate) fn remove_parakeet(&mut self) {
        if let Err(e) = transcript::uninstall_parakeet() {
            self.error = Some(e);
        }
        // The effective engine can change with the model gone.
        self.engine = transcript::engine();
        self.device = Some(transcript_models::device());
        self.keep_loaded = transcript_models::keep_loaded();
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
        // Copied out before the slot goes: no refresh here, or the engine
        // could switch under a transcription going on.
        let parakeet = self
            .parakeet
            .as_ref()
            .and_then(|d| match d.done.try_recv() {
                Ok(result) => Some((result, d.cancel.load(Ordering::Relaxed))),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => Some((Ok(()), true)),
            });
        if let Some((result, cancelled)) = parakeet {
            self.parakeet = None;
            if let Err(e) = result
                && !cancelled
            {
                error = Some(format!("Parakeet: {e}"));
            }
        }
        if error.is_some() {
            self.error = error;
        }
    }
}
