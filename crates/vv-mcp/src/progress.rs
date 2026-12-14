//! How far a long call is: its worker reports, the transport tells the client.

use std::ops::ControlFlow;
use std::time::{Duration, Instant};

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

const REPORT_INTERVAL: Duration = Duration::from_secs(1);

/// MCP wants every report above the last one, also while only the message
/// moves (a download).
const MIN_STEP: f64 = 0.001;

/// Seconds of audio processed, of the total; in a transcription the rest of the
/// work counts as the audio transcribed in the same time.
#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    pub done: f64,
    pub total: f64,
    pub message: String,
}

/// Where a call reports; the default one goes nowhere.
#[derive(Clone, Default)]
pub struct Progress(Option<UnboundedSender<Report>>);

impl Progress {
    pub fn channel() -> (Self, UnboundedReceiver<Report>) {
        let (tx, rx) = unbounded_channel();
        (Self(Some(tx)), rx)
    }
}

/// Counts the work of one call over its stages.
pub(crate) struct Meter {
    progress: Progress,
    total: f64,
    finished: f64,
    last: Option<(Instant, f64)>,
}

impl Meter {
    pub fn new(progress: Progress, total: f64) -> Self {
        Self {
            progress,
            total,
            finished: 0.0,
            last: None,
        }
    }

    /// `secs` done of the current stage. Never breaks: it is shaped for the
    /// progress callbacks.
    pub fn report(&mut self, secs: f64, message: impl FnOnce() -> String) -> ControlFlow<()> {
        let Some(tx) = &self.progress.0 else {
            return ControlFlow::Continue(());
        };
        if self
            .last
            .is_some_and(|(at, _)| at.elapsed() < REPORT_INTERVAL)
        {
            return ControlFlow::Continue(());
        }
        let mut done = (self.finished + secs).min(self.total);
        if let Some((_, sent)) = self.last {
            done = done.max(sent + MIN_STEP);
        }
        self.last = Some((Instant::now(), done));
        let _ = tx.send(Report {
            done,
            total: self.total.max(done),
            message: message(),
        });
        ControlFlow::Continue(())
    }

    pub fn finish_stage(&mut self, secs: f64) {
        self.finished += secs;
    }
}

#[cfg(test)]
#[path = "tests/progress.rs"]
mod tests;
