//! Probing the files to import on several threads: probing a video costs
//! ~100 ms (see `vv_media::probe`), which on a multiple import would block
//! the UI for seconds.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};

use vv_core::MediaMeta;

use crate::job_pool::JobPool;

pub type ProbeResult = Result<MediaMeta, String>;

pub struct ImportWorker {
    rx: mpsc::Receiver<(usize, ProbeResult)>,
    /// Results that arrived but were not delivered yet: they are delivered
    /// in selection order, not completion order, or the media pool would
    /// end up in a different order on every import.
    buffer: Vec<Option<ProbeResult>>,
    paths: Vec<PathBuf>,
    next: usize,
    completed: usize,
    cancel: Arc<AtomicBool>,
}

impl Drop for ImportWorker {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

/// How many files are probed at once, over all the workers sharing a `JobPool`.
pub(crate) fn max_probes() -> usize {
    std::thread::available_parallelism().map_or(4, |n| n.get())
}

impl ImportWorker {
    pub fn spawn(paths: Vec<PathBuf>, waker: crate::Waker, pool: &JobPool) -> Self {
        let cancel = Arc::new(AtomicBool::new(false));
        let (result_tx, rx) = mpsc::channel();
        let max_probes = max_probes();
        for (index, path) in paths.iter().cloned().enumerate() {
            let (result_tx, waker, cancel) = (result_tx.clone(), waker.clone(), cancel.clone());
            pool.run(max_probes, move || {
                if cancel.load(Ordering::Relaxed) {
                    return;
                }
                let probed = vv_media::probe_media(&path).map_err(|e| e.to_string());
                if result_tx.send((index, probed)).is_ok() {
                    waker.wake();
                }
            });
        }

        Self {
            rx,
            buffer: (0..paths.len()).map(|_| None).collect(),
            paths,
            next: 0,
            completed: 0,
            cancel,
        }
    }

    /// Probed media to hand to the pool now, in selection order: a result
    /// that arrived out of order stays queued until its turn comes.
    pub fn drain_ready(&mut self) -> Vec<(PathBuf, ProbeResult)> {
        for (index, result) in self.rx.try_iter() {
            self.buffer[index] = Some(result);
            self.completed += 1;
        }
        let mut ready = Vec::new();
        while self.next < self.buffer.len() {
            let Some(result) = self.buffer[self.next].take() else {
                break;
            };
            ready.push((self.paths[self.next].clone(), result));
            self.next += 1;
        }
        ready
    }

    pub fn is_finished(&self) -> bool {
        self.next == self.paths.len()
    }

    /// `(probed, total)` for the progress bar.
    pub fn progress(&self) -> (usize, usize) {
        (self.completed, self.paths.len())
    }
}
