//! Silence removal: the dialog, the background speech detection and the red
//! preview of the cuts on the timeline.

use std::ops::ControlFlow;

use super::*;
use vv_core::{ClipSource, Project};
use vv_session::silence;
use vv_session::transcript::{self, Engine};

enum AnalysisEvent {
    /// Seconds analyzed of the stream in progress.
    Progress(f64),
    Done(Result<(), String>),
}

pub(crate) struct SilenceDialog {
    timeline_id: TimelineId,
    /// Audio clips with a media source.
    targets: Vec<(usize, ClipId)>,
    /// Resolved when the dialog opens, when an analysis finishes and when
    /// the panel's transcripts change, not per frame: `transcript::cached`
    /// reads the disk.
    transcripts: HashMap<transcript::StreamKey, transcript::Cache>,
    /// The panel's `streams_revision` `transcripts` was resolved at.
    transcripts_revision: u64,
    analyzing: usize,
    /// Seconds of audio to analyze, and analyzed so far.
    total_secs: f64,
    done_secs: f64,
    current_secs: f64,
    events: mpsc::Receiver<AnalysisEvent>,
    error: Option<String>,
}

/// The transcript caches of the target streams, for the cuts' word
/// protection: the panel's when it has them loaded, else read from disk.
/// The panel's language pick, as the panel reads it.
fn dialog_transcripts(
    project: &Project,
    panel: &transcript_panel::TranscriptPanel,
    timeline_id: TimelineId,
    targets: &[(usize, ClipId)],
) -> HashMap<transcript::StreamKey, transcript::Cache> {
    let tl = &project.timelines[timeline_id];
    let engine = transcript::engine();
    let language = match engine {
        Engine::Parakeet => None,
        Engine::Ctc => match panel.language {
            Some(language) if transcript::installed(language) => Some(language),
            _ => transcript::default_language(),
        },
    };
    let mut caches = HashMap::new();
    for &(track, id) in targets {
        let Some(clip) = tl.clip(track, id) else {
            continue;
        };
        let ClipSource::Media(media) = clip.source else {
            continue;
        };
        let Some(item) = project.media_pool.get(media) else {
            continue;
        };
        let key = (item.content_hash, clip.audio_stream_index);
        if caches.contains_key(&key) {
            continue;
        }
        let cache = match panel.loaded_cache(&key) {
            Some(cache) => cache,
            None => transcript::cached(key.0, key.1, engine, language),
        };
        caches.insert(key, cache);
    }
    caches
}

impl VenturiApp {
    pub(crate) fn open_silence_dialog(
        &mut self,
        ctx: &egui::Context,
        targets: Vec<(usize, ClipId)>,
    ) {
        let Some(timeline_id) = self.timeline_id else {
            return;
        };
        let project = &self.session.project;
        let targets = silence::audio_targets(project, timeline_id, &targets);
        if targets.is_empty() {
            return;
        }
        let missing = silence::missing_streams(project, timeline_id, &targets);
        let (tx, events) = mpsc::channel();
        let analyzing = missing.len();
        let total_secs = missing.iter().map(|m| m.secs).sum();
        if !missing.is_empty() {
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                for need in missing {
                    let mut reported = 0.0;
                    // Stops when the dialog is closed and drops the receiver.
                    let speech = silence::stream_speech(&need.path, need.key, |secs| {
                        if secs - reported < 1.0 {
                            return ControlFlow::Continue(());
                        }
                        reported = secs;
                        ctx.request_repaint();
                        match tx.send(AnalysisEvent::Progress(secs)) {
                            Ok(()) => ControlFlow::Continue(()),
                            Err(_) => ControlFlow::Break(()),
                        }
                    });
                    if tx.send(AnalysisEvent::Done(speech.map(drop))).is_err() {
                        return;
                    }
                    ctx.request_repaint();
                }
            });
        }
        let transcripts = dialog_transcripts(
            &self.session.project,
            &self.transcript_panel,
            timeline_id,
            &targets,
        );
        self.silence_dialog = Some(SilenceDialog {
            timeline_id,
            targets,
            transcripts,
            transcripts_revision: self.transcript_panel.streams_revision(),
            analyzing,
            total_secs,
            done_secs: 0.0,
            current_secs: 0.0,
            events,
            error: None,
        });
    }

    /// The timeline ranges to remove, `None` while the analysis runs.
    fn silence_cuts(&self, dialog: &SilenceDialog) -> Option<Vec<(FrameIdx, FrameIdx)>> {
        if dialog.analyzing > 0 || dialog.error.is_some() {
            return None;
        }
        silence::target_cuts(
            &self.session.project,
            dialog.timeline_id,
            &dialog.targets,
            &self.silence_params,
            |key| {
                dialog
                    .transcripts
                    .get(&key)
                    .map(|cache| silence::Transcript {
                        words: &cache.words,
                        spans: &cache.spans,
                    })
            },
        )
    }

    pub(crate) fn show_silence_dialog(&mut self, ctx: &egui::Context) {
        let Some(dialog) = &mut self.silence_dialog else {
            return;
        };
        let mut analyzed = false;
        for event in dialog.events.try_iter() {
            match event {
                AnalysisEvent::Progress(secs) => dialog.current_secs = secs,
                AnalysisEvent::Done(result) => {
                    dialog.analyzing = dialog.analyzing.saturating_sub(1);
                    dialog.done_secs += dialog.current_secs;
                    dialog.current_secs = 0.0;
                    if let Err(e) = result {
                        dialog.error = Some(e);
                    }
                    analyzed = true;
                }
            }
        }
        // A project replaced meanwhile may lack the timeline.
        if self.timeline_id != Some(dialog.timeline_id)
            || !self
                .session
                .project
                .timelines
                .contains_key(dialog.timeline_id)
        {
            self.close_silence_dialog();
            return;
        }
        let dialog = self.silence_dialog.as_mut().unwrap();
        let revision = self.transcript_panel.streams_revision();
        if analyzed || revision != dialog.transcripts_revision {
            dialog.transcripts = dialog_transcripts(
                &self.session.project,
                &self.transcript_panel,
                dialog.timeline_id,
                &dialog.targets,
            );
            dialog.transcripts_revision = revision;
        }
        let dialog = self.silence_dialog.as_ref().unwrap();
        let cuts = self.silence_cuts(dialog);
        let fps = self.session.project.timelines[dialog.timeline_id]
            .fps
            .as_f64();
        let analyzing = dialog.analyzing > 0;
        let progress =
            ((dialog.done_secs + dialog.current_secs) / dialog.total_secs.max(1e-3)) as f32;
        let error = dialog.error.clone();
        self.timeline_state.silence_preview = cuts.clone().unwrap_or_default();

        let params = &mut self.silence_params;
        let mut open = true;
        let (mut apply, mut cancel) = (false, false);
        egui::Window::new(t!("silence.title"))
            .id(egui::Id::new("silence_dialog"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                egui::Grid::new("silence_params")
                    .num_columns(2)
                    .show(ui, |ui| {
                        ui.label(t!("silence.threshold"))
                            .on_hover_text(t!("silence.threshold_hint"));
                        let mut percent = params.threshold * 100.0;
                        if ui
                            .add(
                                egui::Slider::new(&mut percent, 10.0..=90.0)
                                    .step_by(1.0)
                                    .suffix("%"),
                            )
                            .changed()
                        {
                            params.threshold = percent / 100.0;
                        }
                        ui.end_row();
                        for (label, hint, secs, max_ms) in [
                            (
                                t!("silence.min_silence"),
                                t!("silence.min_silence_hint"),
                                &mut params.min_silence_secs,
                                3000.0,
                            ),
                            (
                                t!("silence.head"),
                                t!("silence.head_hint"),
                                &mut params.head_secs,
                                1000.0,
                            ),
                            (
                                t!("silence.tail"),
                                t!("silence.tail_hint"),
                                &mut params.tail_secs,
                                1000.0,
                            ),
                        ] {
                            ui.label(label).on_hover_text(hint);
                            let mut ms = *secs * 1000.0;
                            if ui
                                .add(
                                    egui::Slider::new(&mut ms, 0.0..=max_ms)
                                        .step_by(10.0)
                                        .suffix(" ms"),
                                )
                                .changed()
                            {
                                *secs = ms / 1000.0;
                            }
                            ui.end_row();
                        }
                    });
                ui.separator();
                match (&error, &cuts) {
                    (Some(e), _) => {
                        ui.colored_label(
                            ui.visuals().error_fg_color,
                            t!("silence.failed", error = e),
                        );
                    }
                    (None, Some(cuts)) => {
                        let frames: FrameIdx = cuts.iter().map(|&(s, e)| e - s).sum();
                        ui.label(t!(
                            "silence.summary",
                            count = cuts.len(),
                            secs = format!("{:.1}", frames as f64 / fps)
                        ));
                    }
                    (None, None) => {
                        ui.label(t!("silence.analyzing"));
                        ui.add(egui::ProgressBar::new(progress.min(1.0)).show_percentage());
                    }
                }
                ui.horizontal(|ui| {
                    if ui.button(t!("common.cancel")).clicked() {
                        cancel = true;
                    }
                    let can_apply = !analyzing && cuts.as_ref().is_some_and(|c| !c.is_empty());
                    if ui
                        .add_enabled(can_apply, egui::Button::new(t!("silence.apply")))
                        .clicked()
                    {
                        apply = true;
                    }
                });
            });
        if !open {
            cancel = true;
        }
        if apply && let Some(cuts) = cuts {
            let timeline_id = self.silence_dialog.as_ref().unwrap().timeline_id;
            let history = &mut self.session.history;
            let mark = history.begin_group();
            vv_core::edit::delete_ranges(
                &mut self.session.project,
                history,
                timeline_id,
                &cuts,
                &vv_core::edit::RangeDelete::Ripple,
            );
            history.end_group_as(mark, vv_core::CommandLabel::RemoveSilences);
            // The splits leave the selection on just a piece of each clip.
            self.timeline_state.clear_selection();
        }
        if apply || cancel {
            self.close_silence_dialog();
        }
    }

    fn close_silence_dialog(&mut self) {
        self.silence_dialog = None;
        self.timeline_state.silence_preview.clear();
    }
}

#[cfg(test)]
#[path = "tests/silence_dialog.rs"]
mod tests;
