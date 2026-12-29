//! Sizes of the caches on disk and their clearing, off the UI thread. Owned
//! by the app so a clear still lands once Settings is closed.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use vv_media::disk_cache::{self, NAMES};

/// While the Cache section is shown, sizes older than this are measured again.
const STALE_AFTER: Duration = Duration::from_secs(10);

struct Report {
    /// The folders measured, which may have moved since.
    dirs: Vec<(&'static str, PathBuf)>,
    sizes: BTreeMap<&'static str, u64>,
    cleared: Vec<&'static str>,
    error: Option<String>,
}

#[derive(Default)]
pub(crate) struct DiskCaches {
    sizes: BTreeMap<&'static str, u64>,
    measured_at: Option<Instant>,
    job: Option<mpsc::Receiver<Report>>,
    /// Being cleared by `job`.
    clearing: Vec<&'static str>,
    pub(crate) error: Option<String>,
}

impl DiskCaches {
    pub(crate) fn size(&self, name: &str) -> Option<u64> {
        self.sizes.get(name).copied()
    }

    pub(crate) fn total(&self) -> Option<u64> {
        NAMES.iter().map(|name| self.size(name)).sum()
    }

    pub(crate) fn clearing_any(&self) -> bool {
        !self.clearing.is_empty()
    }

    pub(crate) fn is_clearing(&self, name: &str) -> bool {
        self.clearing.contains(&name)
    }

    pub(crate) fn measure_if_stale(&mut self, ctx: &egui::Context) {
        if self.job.is_none() && self.measured_at.is_none_or(|at| at.elapsed() > STALE_AFTER) {
            self.spawn(ctx, Vec::new());
        }
    }

    pub(crate) fn invalidate(&mut self) {
        self.sizes.clear();
        self.measured_at = None;
    }

    /// A measure going on is dropped: this job measures again after.
    pub(crate) fn clear(&mut self, ctx: &egui::Context, names: Vec<&'static str>) {
        if !self.clearing_any() {
            self.error = None;
            self.spawn(ctx, names);
        }
    }

    fn spawn(&mut self, ctx: &egui::Context, clear: Vec<&'static str>) {
        let dirs: Vec<(&'static str, PathBuf)> = NAMES
            .iter()
            .map(|&name| (name, disk_cache::dir(name)))
            .collect();
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        self.clearing = clear.clone();
        std::thread::spawn(move || {
            let mut error = None;
            for (name, dir) in dirs.iter().filter(|(name, _)| clear.contains(name)) {
                if let Err(e) = disk_cache::clear(name, dir) {
                    error.get_or_insert(format!("{}: {e}", dir.display()));
                }
            }
            let sizes = dirs
                .iter()
                .map(|(name, dir)| (*name, disk_cache::size_of(dir)))
                .collect();
            let _ = tx.send(Report {
                dirs,
                sizes,
                cleared: clear,
                error,
            });
            ctx.request_repaint();
        });
        self.job = Some(rx);
    }

    /// The caches whose clearing ended since the last call.
    pub(crate) fn poll(&mut self) -> Vec<&'static str> {
        let Some(job) = &self.job else {
            return Vec::new();
        };
        let report = match job.try_recv() {
            Ok(report) => report,
            Err(mpsc::TryRecvError::Empty) => return Vec::new(),
            Err(mpsc::TryRecvError::Disconnected) => Report {
                dirs: Vec::new(),
                sizes: BTreeMap::new(),
                cleared: std::mem::take(&mut self.clearing),
                error: None,
            },
        };
        self.job = None;
        self.clearing.clear();
        let current = report
            .dirs
            .iter()
            .all(|(name, dir)| *dir == disk_cache::dir(name));
        if current && !report.dirs.is_empty() {
            self.sizes = report.sizes;
            self.measured_at = Some(Instant::now());
        } else {
            self.measured_at = None;
        }
        if report.error.is_some() {
            self.error = report.error;
        }
        report.cleared
    }
}

pub(crate) fn adopt_error_text(
    name: &str,
    dir: &std::path::Path,
    error: &disk_cache::AdoptError,
) -> String {
    use disk_cache::AdoptError;
    let reason = match error {
        AdoptError::NotEmpty => t!("settings.cache_not_empty"),
        AdoptError::OtherCache(other) => t!("settings.cache_taken", cache = label(other)),
        AdoptError::Io(e) => e.to_string().into(),
    };
    format!("{} — {}: {reason}", label(name), dir.display())
}

pub(crate) fn label(name: &str) -> std::borrow::Cow<'static, str> {
    match name {
        "proxies" => t!("settings.cache_proxies"),
        "waveforms" => t!("settings.cache_waveforms"),
        "levels" => t!("settings.cache_levels"),
        "transcripts" => t!("settings.cache_transcripts"),
        "models" => t!("settings.cache_models"),
        _ => name.to_owned().into(),
    }
}

/// Decimal units, like the MB of the other settings.
pub(crate) fn format_size(bytes: u64) -> String {
    let bytes = bytes as f64;
    if bytes >= 1e9 {
        format!("{:.1} GB", bytes / 1e9)
    } else if bytes >= 1e6 {
        format!("{:.0} MB", bytes / 1e6)
    } else {
        format!("{:.0} KB", bytes / 1e3)
    }
}

#[cfg(test)]
#[path = "tests/disk_caches.rs"]
mod tests;
