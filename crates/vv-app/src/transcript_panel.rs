//! Transcript panel: the words an audio track of the timeline plays, in
//! order. Deleting words cuts them out of the timeline, with ripple.

use std::ops::{ControlFlow, Range};

use super::*;
use vv_core::{Clip, Timeline};
use vv_session::transcript::{self, Cache, Progress, TimelineWord};

/// `(content_hash, audio stream)`.
type StreamKey = (u64, usize);

/// Less than this left to transcribe of a clip is rounding, not speech.
const MIN_MISSING_SECS: f64 = 0.05;
/// A pause this long starts a new line.
const PARAGRAPH_SECS: f64 = 1.5;
const LOW_CONFIDENCE: f32 = 0.6;

enum JobEvent {
    Progress(Progress),
    Done(Result<(), String>),
}

struct Job {
    events: mpsc::Receiver<JobEvent>,
    progress: Option<Progress>,
    keys: Vec<StreamKey>,
}

#[derive(Clone, Copy)]
struct Selection {
    timeline: TimelineId,
    /// The history generation the indices were taken at: any edit or undo
    /// shifts the words under them.
    generation: u64,
    anchor: usize,
    cursor: usize,
}

impl Selection {
    fn range(&self) -> (usize, usize) {
        (self.anchor.min(self.cursor), self.anchor.max(self.cursor))
    }
}

#[derive(Default)]
struct HeaderAction {
    transcribe: bool,
    cut: bool,
}

/// What a stream needs transcribed: the media ranges its clips play.
struct Need {
    key: StreamKey,
    path: PathBuf,
    ranges: Vec<Range<f64>>,
}

#[derive(Default)]
pub(crate) struct TranscriptPanel {
    track: Option<usize>,
    /// Each stream's cache, as last read from disk.
    streams: HashMap<StreamKey, Cache>,
    job: Option<Job>,
    error: Option<String>,
    /// Set by the Transcribe button: from then on what the track adds is
    /// transcribed as it appears.
    auto: bool,
    selection: Option<Selection>,
    dragging: bool,
    /// Got the last click: Del cuts the selected words.
    pub(crate) focused: bool,
    /// The word under the playhead last frame, to scroll only when it
    /// changes.
    followed: Option<usize>,
}

impl TranscriptPanel {
    pub(crate) fn owns_delete(&self) -> bool {
        self.focused && self.selection.is_some()
    }
}

fn audio_tracks(tl: &Timeline) -> Vec<usize> {
    (0..tl.tracks.len())
        .filter(|&i| tl.tracks[i].kind == TrackKind::Audio)
        .collect()
}

fn media_clips(tl: &Timeline, track: usize) -> impl Iterator<Item = (&Clip, MediaId)> {
    tl.tracks[track]
        .clips
        .iter()
        .filter_map(|c| match c.source {
            vv_core::ClipSource::Media(media) => Some((c, media)),
            _ => None,
        })
}

impl VenturiApp {
    fn transcript_track(&mut self, timeline_id: TimelineId) -> Option<usize> {
        let tl = &self.session.project.timelines[timeline_id];
        let tracks = audio_tracks(tl);
        let panel = &mut self.transcript_panel;
        if !panel.track.is_some_and(|t| tracks.contains(&t)) {
            panel.track = tracks
                .iter()
                .copied()
                .find(|&t| media_clips(tl, t).next().is_some())
                .or(tracks.first().copied());
        }
        panel.track
    }

    fn transcript_needs(&self, timeline_id: TimelineId, track: usize) -> Vec<Need> {
        let project = &self.session.project;
        let tl = &project.timelines[timeline_id];
        let fps = tl.fps.as_f64();
        let mut needs: Vec<Need> = Vec::new();
        for (clip, media) in media_clips(tl, track) {
            let Some(item) = project.media_pool.get(media) else {
                continue;
            };
            if item.compound.is_some() || clip.freeze.is_some() {
                continue;
            }
            let key = (item.content_hash, clip.audio_stream_index);
            let range = clip.media_secs_at(clip.timeline_start, fps)
                ..clip.media_secs_at(clip.timeline_end(), fps);
            match needs.iter_mut().find(|n| n.key == key) {
                Some(need) => need.ranges.push(range),
                None => needs.push(Need {
                    key,
                    path: item.path.clone(),
                    ranges: vec![range],
                }),
            }
        }
        needs
    }

    /// The words the track plays, in timeline order, from the caches read so
    /// far.
    fn transcript_words(&self, timeline_id: TimelineId, track: usize) -> Vec<TimelineWord> {
        let project = &self.session.project;
        let tl = &project.timelines[timeline_id];
        let fps = tl.fps.as_f64();
        let mut clips: Vec<_> = media_clips(tl, track).collect();
        clips.sort_by_key(|(c, _)| c.timeline_start);
        clips
            .into_iter()
            .flat_map(|(clip, media)| {
                project
                    .media_pool
                    .get(media)
                    .and_then(|item| {
                        self.transcript_panel
                            .streams
                            .get(&(item.content_hash, clip.audio_stream_index))
                    })
                    .map(|cache| transcript::clip_words(clip, fps, &cache.words))
                    .unwrap_or_default()
            })
            .collect()
    }

    fn start_transcription(&mut self, ctx: &egui::Context, needs: Vec<Need>) {
        let (tx, events) = mpsc::channel();
        let keys = needs.iter().map(|n| n.key).collect();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let mut last_report: Option<std::time::Instant> = None;
            let result = needs.iter().try_for_each(|need| {
                need.ranges.iter().try_for_each(|range| {
                    transcript::media_transcript(
                        &need.path,
                        need.key.0,
                        need.key.1,
                        range.clone(),
                        |progress| {
                            // Stops when the panel drops the receiver.
                            if last_report.is_some_and(|at| at.elapsed().as_secs_f64() < 0.1) {
                                return ControlFlow::Continue(());
                            }
                            last_report = Some(std::time::Instant::now());
                            ctx.request_repaint();
                            match tx.send(JobEvent::Progress(progress)) {
                                Ok(()) => ControlFlow::Continue(()),
                                Err(_) => ControlFlow::Break(()),
                            }
                        },
                    )
                    .map(drop)
                })
            });
            let _ = tx.send(JobEvent::Done(result));
            ctx.request_repaint();
        });
        self.transcript_panel.job = Some(Job {
            events,
            progress: None,
            keys,
        });
        self.transcript_panel.error = None;
    }

    fn poll_transcription(&mut self) {
        let panel = &mut self.transcript_panel;
        let Some(job) = &mut panel.job else {
            return;
        };
        let mut finished = None;
        for event in job.events.try_iter() {
            match event {
                JobEvent::Progress(progress) => job.progress = Some(progress),
                JobEvent::Done(result) => finished = Some(result),
            }
        }
        if let Some(result) = finished {
            for &key in &job.keys {
                panel.streams.insert(key, transcript::cached(key.0, key.1));
            }
            if let Err(e) = result {
                panel.error = Some(e);
                // A failing transcription would otherwise restart every frame.
                panel.auto = false;
            }
            panel.job = None;
        }
    }

    /// Cuts the selected words out of the timeline, with ripple.
    pub(crate) fn cut_transcript_selection(&mut self) {
        let Some(selection) = self.transcript_panel.selection.take() else {
            return;
        };
        let (Some(track), true) = (
            self.transcript_panel.track,
            selection.generation == self.session.history.generation(),
        ) else {
            return;
        };
        if !self
            .session
            .project
            .timelines
            .contains_key(selection.timeline)
        {
            return;
        }
        let words = self.transcript_words(selection.timeline, track);
        let (first, last) = selection.range();
        if last >= words.len() {
            return;
        }
        let fps = self.session.project.timelines[selection.timeline]
            .fps
            .as_f64();
        let cut = transcript::words_cut(&words, first, last, fps);
        let history = &mut self.session.history;
        let mark = history.begin_group();
        vv_core::edit::delete_ranges(
            &mut self.session.project,
            history,
            selection.timeline,
            &[cut],
            &vv_core::edit::RangeDelete::Ripple,
        );
        history.end_group_as(mark, vv_core::CommandLabel::CutWords);
        self.timeline_state.clear_selection();
        self.timeline_state.playhead = cut.0;
    }

    /// Returns where to move the playhead, if a word was clicked.
    pub(crate) fn show_transcript_panel(&mut self, ctx: &egui::Context) -> Option<FrameIdx> {
        self.poll_transcription();
        let mut open = true;
        let mut seek = None;
        let window = egui::Window::new(t!("transcript.title"))
            .id(egui::Id::new("transcript_panel"))
            .open(&mut open)
            .default_size([520.0, 420.0])
            .min_width(320.0)
            .show(ctx, |ui| seek = self.transcript_contents(ui));
        if let Some(pos) = ctx.input(|i| {
            i.pointer
                .any_pressed()
                .then(|| i.pointer.interact_pos())
                .flatten()
        }) {
            self.transcript_panel.focused = window.is_some_and(|w| w.response.rect.contains(pos));
        }
        if self.transcript_panel.focused && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.transcript_panel.selection = None;
        }
        if !open {
            self.settings.panels.transcript_open = false;
            self.transcript_panel.focused = false;
        }
        seek
    }

    fn transcript_contents(&mut self, ui: &mut egui::Ui) -> Option<FrameIdx> {
        let Some(timeline_id) = self.timeline_id else {
            ui.label(t!("transcript.no_timeline"));
            return None;
        };
        let Some(track) = self.transcript_track(timeline_id) else {
            ui.label(t!("transcript.no_audio"));
            return None;
        };
        let needs = self.transcript_needs(timeline_id, track);
        for need in &needs {
            self.transcript_panel
                .streams
                .entry(need.key)
                .or_insert_with(|| transcript::cached(need.key.0, need.key.1));
        }
        let missing: Vec<Need> = needs
            .into_iter()
            .filter_map(|need| {
                let spans = &self.transcript_panel.streams[&need.key].spans;
                let ranges: Vec<_> = need
                    .ranges
                    .iter()
                    .filter(|r| {
                        transcript::gaps(spans, (*r).clone())
                            .iter()
                            .any(|(s, e)| e - s > MIN_MISSING_SECS)
                    })
                    .cloned()
                    .collect();
                (!ranges.is_empty()).then_some(Need { ranges, ..need })
            })
            .collect();
        let missing_secs: f64 = missing
            .iter()
            .flat_map(|n| &n.ranges)
            .map(|r| r.end - r.start)
            .sum();
        let panel = &self.transcript_panel;
        if !missing.is_empty() && panel.job.is_none() && panel.auto {
            self.start_transcription(ui.ctx(), missing);
        } else {
            let action = self.transcript_header(ui, timeline_id, track, missing_secs);
            if action.transcribe {
                self.transcript_panel.auto = true;
                self.start_transcription(ui.ctx(), missing);
            }
            if action.cut {
                self.cut_transcript_selection();
            }
        }
        ui.separator();
        self.transcript_words_view(ui, timeline_id, track)
    }

    fn transcript_header(
        &mut self,
        ui: &mut egui::Ui,
        timeline_id: TimelineId,
        track: usize,
        missing_secs: f64,
    ) -> HeaderAction {
        let mut action = HeaderAction::default();
        let tl = &self.session.project.timelines[timeline_id];
        let tracks = audio_tracks(tl);
        let panel = &mut self.transcript_panel;
        ui.horizontal(|ui| {
            let mut chosen = track;
            egui::ComboBox::from_id_salt("transcript_track")
                .selected_text(tl.track_label(track))
                .show_ui(ui, |ui| {
                    for &t in &tracks {
                        ui.selectable_value(&mut chosen, t, tl.track_label(t));
                    }
                });
            if chosen != track {
                panel.track = Some(chosen);
                panel.selection = None;
            }
            action.cut = ui
                .add_enabled(
                    panel.selection.is_some(),
                    egui::Button::new(t!("transcript.cut")),
                )
                .on_hover_text(t!("transcript.cut_hint"))
                .clicked();
            match (&panel.job, &panel.error) {
                (Some(job), _) => {
                    let (fraction, text) = match job.progress {
                        Some(Progress::Downloading { bytes, total }) => (
                            bytes as f32 / total.max(1) as f32,
                            t!(
                                "transcript.downloading",
                                done = bytes >> 20,
                                total = total >> 20
                            ),
                        ),
                        Some(Progress::Transcribing { secs, total }) => (
                            (secs / total.max(1e-3)) as f32,
                            t!(
                                "transcript.transcribing",
                                done = secs.round(),
                                total = total.round()
                            ),
                        ),
                        None => (0.0, t!("transcript.starting")),
                    };
                    ui.add(egui::ProgressBar::new(fraction.min(1.0)).text(text));
                }
                (None, error) => {
                    if let Some(error) = error {
                        ui.colored_label(theme::ERROR, t!("transcript.failed", error = error));
                    }
                    if missing_secs <= 0.0 {
                        return;
                    }
                    let hint = if transcript::model_present() {
                        t!("transcript.transcribe_hint")
                    } else {
                        t!("transcript.download_hint")
                    };
                    let label = t!("transcript.transcribe", secs = format!("{missing_secs:.0}"));
                    action.transcribe = ui.button(label).on_hover_text(hint).clicked();
                }
            }
        });
        action
    }

    fn transcript_words_view(
        &mut self,
        ui: &mut egui::Ui,
        timeline_id: TimelineId,
        track: usize,
    ) -> Option<FrameIdx> {
        let words = self.transcript_words(timeline_id, track);
        let generation = self.session.history.generation();
        let panel = &mut self.transcript_panel;
        if panel
            .selection
            .is_some_and(|s| s.timeline != timeline_id || s.generation != generation)
        {
            panel.selection = None;
        }
        if words.is_empty() {
            if panel.job.is_none() {
                ui.label(t!("transcript.empty"));
            }
            return None;
        }
        let fps = self.session.project.timelines[timeline_id].fps.as_f64();
        let playhead = self.timeline_state.playhead as f64;
        let current = words
            .iter()
            .position(|w| (w.start..w.end.max(w.start + 1.0)).contains(&playhead));
        let playing = self.is_timeline_playing();
        let panel = &mut self.transcript_panel;
        let follow = playing && current.is_some() && current != panel.followed;
        panel.followed = current;
        if !ui.input(|i| i.pointer.primary_down()) {
            panel.dragging = false;
        }
        let pointer = ui.input(|i| i.pointer.interact_pos());
        let shift = ui.input(|i| i.modifiers.shift);
        let selected = panel.selection.map(|s| s.range());
        let mut seek = None;
        ui.label(egui::RichText::new(t!("transcript.help")).small().weak());
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    // Words read as text, not as a row of buttons.
                    ui.spacing_mut().item_spacing = egui::vec2(0.0, 2.0);
                    ui.spacing_mut().button_padding = egui::vec2(2.5, 1.0);
                    let mut previous_end: Option<f64> = None;
                    for (i, word) in words.iter().enumerate() {
                        if previous_end
                            .is_some_and(|end| (word.start - end) / fps >= PARAGRAPH_SECS)
                        {
                            ui.end_row();
                        }
                        previous_end = Some(word.end);
                        let mut text = egui::RichText::new(&word.text);
                        if word.confidence < LOW_CONFIDENCE {
                            text = text.italics().weak();
                        }
                        if Some(i) == current {
                            text = text.underline().strong();
                        }
                        let is_selected = selected.is_some_and(|(a, b)| (a..=b).contains(&i));
                        let response = ui
                            .add(
                                egui::Button::selectable(is_selected, text)
                                    .sense(egui::Sense::click_and_drag()),
                            )
                            .on_hover_text(t!(
                                "transcript.word_hint",
                                secs = format!("{:.2}", word.start / fps),
                                percent = (word.confidence * 100.0).round()
                            ));
                        if follow && Some(i) == current {
                            response.scroll_to_me(Some(egui::Align::Center));
                        }
                        let new_selection = |anchor, cursor| Selection {
                            timeline: timeline_id,
                            generation,
                            anchor,
                            cursor,
                        };
                        if response.drag_started() {
                            panel.dragging = true;
                            panel.selection = Some(new_selection(i, i));
                        } else if panel.dragging
                            && pointer.is_some_and(|p| response.rect.contains(p))
                            && let Some(s) = &mut panel.selection
                        {
                            s.cursor = i;
                        }
                        if response.clicked() {
                            match (&mut panel.selection, shift) {
                                (Some(s), true) => s.cursor = i,
                                _ => {
                                    panel.selection = Some(new_selection(i, i));
                                    seek = Some(word.start.floor() as FrameIdx);
                                }
                            }
                        }
                    }
                });
            });
        seek
    }
}

#[cfg(test)]
#[path = "tests/transcript_panel.rs"]
mod tests;
