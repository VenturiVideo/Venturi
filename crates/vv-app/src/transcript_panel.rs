//! Transcript tab of the properties panel: the words an audio track of the
//! timeline plays, in order. Deleting words cuts them out, with ripple.

use std::ops::{ControlFlow, Range};
use std::rc::Rc;

use super::*;
use crate::settings::TranscriptProgress;
use vv_core::Timeline;
use vv_session::transcript::{
    self, Cache, Engine, Language, Need, Progress, StreamKey, TimelineWord, Token, media_clips,
};
use vv_session::{silence, subtitles};

/// A pause this long sits on a line of its own.
const PARAGRAPH_SECS: f64 = 1.5;
const LOW_CONFIDENCE: f32 = 0.6;
const PAUSE_MARK: &str = "····";
const LINE_SPACING: f32 = 1.6;
/// Dim, but still easy to read.
const UPCOMING_OPACITY: f32 = 0.6;
const CLEAR_BUTTON_WIDTH: f32 = 18.0;
const FONT_SIZES: std::ops::RangeInclusive<f32> = 9.0..=40.0;
const MATCH_FILL: egui::Color32 = egui::Color32::from_rgba_premultiplied(70, 56, 0, 70);
const ACTIVE_MATCH_FILL: egui::Color32 = egui::Color32::from_rgba_premultiplied(170, 120, 0, 170);

enum JobEvent {
    Progress(Progress),
    Done(Result<(), String>),
}

struct Job {
    events: mpsc::Receiver<JobEvent>,
    progress: Option<Progress>,
    keys: Vec<StreamKey>,
    engine: Engine,
    /// See `VenturiApp::transcript_model_language`.
    language: Option<&'static Language>,
}

#[derive(Clone, Copy)]
struct Selection {
    /// The doc the indices are into: any other one has other tokens.
    key: DocKey,
    /// Indices of the first and last selected token.
    first: usize,
    last: usize,
}

/// `(project epoch, timeline, track, history generation, streams
/// revision, speech generation)`: what the doc is built from.
type DocKey = (u64, TimelineId, usize, u64, u64, u64);

/// The timeline and the frames a cut removes.
type Cut = (TimelineId, (FrameIdx, FrameIdx));

/// Why the selection cannot be cut.
enum CutBlock {
    Locked,
    /// Part of the audio it spans has no transcript: a pause there may hide
    /// speech.
    Untranscribed,
}
type Matches = Rc<Vec<Range<usize>>>;

/// The transcript as the text the panel shows, rebuilt only when its
/// `DocKey` changes.
struct Doc {
    words: Vec<TimelineWord>,
    tokens: Vec<Token>,
    text: String,
    /// Each token's chars in `text`.
    ranges: Vec<Range<usize>>,
    /// Timeline frame each token starts and ends at.
    spans: Vec<(f64, f64)>,
    low_confidence: Vec<bool>,
}

impl Doc {
    fn token_at(&self, char_index: usize) -> Option<usize> {
        let t = self.ranges.partition_point(|r| r.end <= char_index);
        self.ranges
            .get(t)
            .is_some_and(|r| r.start <= char_index)
            .then_some(t)
    }
}

/// What the layout of the text depends on besides the doc.
struct Look {
    font_size: f32,
    progress: TranscriptProgress,
    playhead: f64,
    current: Option<usize>,
    matches: Matches,
    active_match: Option<usize>,
}

#[derive(Default)]
struct HeaderAction {
    transcribe: bool,
    cut: bool,
    export_srt: bool,
    persist: bool,
    open_settings: bool,
}

/// What a stream needs transcribed: the media ranges its clips play.
#[derive(Default)]
pub(crate) struct TranscriptPanel {
    track: Option<usize>,
    /// Picked here; else the default of the settings.
    pub(crate) language: Option<&'static Language>,
    /// The language of `streams`: under Parakeet, the one its words are
    /// placed with.
    streams_language: Option<&'static str>,
    /// The engine `streams` is cached under: with no CTC language installed
    /// `streams_language` is `None` for both engines.
    streams_engine: Engine,
    /// Each stream's cache in `streams_language`, as last read from disk.
    streams: HashMap<StreamKey, Cache>,
    job: Option<Job>,
    error: Option<String>,
    /// `(project epoch, timeline, track)` the Transcribe button was pressed
    /// for: from then on what that track adds is transcribed as it appears.
    auto: Option<(u64, TimelineId, usize)>,
    selection: Option<Selection>,
    /// The doc the text was last shown for: a change clears the text
    /// selection, whose chars now mean other words.
    shown: Option<DocKey>,
    /// The text has keyboard focus: Del cuts the selection, and the app's
    /// shortcuts still apply, except those the text uses itself.
    pub(crate) text_focused: bool,
    /// The word under the playhead last frame, to scroll only when it
    /// changes.
    followed: Option<usize>,
    /// Got the last click: Ctrl+F finds in the transcript.
    pub(crate) focused: bool,
    pub(crate) find_requested: bool,
    /// Bumped whenever `streams` changes.
    streams_revision: u64,
    doc: Option<(DocKey, Rc<Doc>)>,
    /// The matches of `search` in `doc`, and the query they are for.
    matches: Option<(DocKey, String, Matches)>,
    search: String,
    active_match: usize,
    /// The query changed: the next step goes to the match already shown.
    match_unvisited: bool,
    scroll_to_match: bool,
}

fn audio_tracks(tl: &Timeline) -> Vec<usize> {
    (0..tl.tracks.len())
        .filter(|&i| tl.tracks[i].kind == TrackKind::Audio)
        .collect()
}

impl TranscriptPanel {
    pub(crate) fn job_language(&self) -> Option<&'static str> {
        self.job.as_ref().map(|job| match job.engine {
            Engine::Parakeet => crate::langpacks::PARAKEET,
            Engine::Ctc => job.language.map_or("", |l| l.code),
        })
    }

    /// The cache the panel has loaded of a stream, words and the ranges
    /// they cover: `None` where the panel has none.
    pub(crate) fn loaded_cache(&self, key: &StreamKey) -> Option<Cache> {
        self.streams.get(key).cloned()
    }

    /// What a finished transcription job does to the panel.
    #[cfg(test)]
    pub(crate) fn load_stream(&mut self, key: StreamKey, cache: Cache) {
        self.streams.insert(key, cache);
        self.streams_revision += 1;
    }

    pub(crate) fn streams_revision(&self) -> u64 {
        self.streams_revision
    }

    fn cached_matches(&mut self, key: DocKey, doc: &Doc) -> Matches {
        match &self.matches {
            Some((k, query, matches)) if *k == key && *query == self.search => Rc::clone(matches),
            _ => {
                let matches = Rc::new(find_all(&doc.text, &self.search));
                self.matches = Some((key, self.search.clone(), Rc::clone(&matches)));
                matches
            }
        }
    }
}

impl VenturiApp {
    fn transcript_track(&mut self, timeline_id: TimelineId) -> Option<usize> {
        let tl = &self.session.project.timelines[timeline_id];
        let tracks = audio_tracks(tl);
        let panel = &mut self.transcript_panel;
        if !panel.track.is_some_and(|t| tracks.contains(&t)) {
            panel.track = transcript::spoken_track(tl);
        }
        panel.track
    }

    fn transcript_needs(&self, timeline_id: TimelineId, track: usize) -> Vec<Need> {
        let project = &self.session.project;
        let tl = &project.timelines[timeline_id];
        let length = tl.total_frames();
        // As far past the window as a word can reach, so its edges are
        // transcribed whole.
        let margin = (transcript::EDGE_WORD_SECS * tl.fps.as_f64()).ceil() as i64;
        transcript::track_needs(project, timeline_id, track, 0..length, margin)
    }

    fn transcript_words(&self, timeline_id: TimelineId, track: usize) -> Vec<TimelineWord> {
        // Unheard speech shows only where the stream is analyzed already:
        // the panel never starts a decode itself.
        transcript::track_words(
            &self.session.project,
            timeline_id,
            track,
            |key| {
                self.transcript_panel
                    .streams
                    .get(&key)
                    .map(|cache| cache.words.as_slice())
            },
            silence::cached_speech,
        )
    }

    /// The language picked in the panel while installed, else the default.
    fn transcript_language(&mut self) -> Option<&'static Language> {
        match self.transcript_panel.language {
            Some(language) if self.langpacks.is_installed(language) => Some(language),
            _ => self.langpacks.default_language(),
        }
    }

    /// The language whose CTC model the engine uses: Parakeet only places
    /// its words with it.
    fn transcript_model_language(&mut self) -> Option<&'static Language> {
        match self.langpacks.engine() {
            Engine::Parakeet => self.langpacks.default_language(),
            Engine::Ctc => self.transcript_language(),
        }
    }

    /// Drops the streams loaded for another engine or language.
    fn sync_transcript_streams(&mut self) {
        let engine = self.langpacks.engine();
        let language = self.transcript_model_language().map(|l| l.code);
        let panel = &mut self.transcript_panel;
        if panel.streams_language != language || panel.streams_engine != engine {
            panel.streams_language = language;
            panel.streams_engine = engine;
            panel.streams.clear();
            panel.streams_revision += 1;
            panel.selection = None;
        }
    }

    fn start_transcription(
        &mut self,
        ctx: &egui::Context,
        engine: Engine,
        language: Option<&'static Language>,
        needs: Vec<Need>,
    ) {
        let (tx, events) = mpsc::channel();
        let keys = needs.iter().map(|n| n.key).collect();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let mut last_report: Option<std::time::Instant> = None;
            let result = transcript::transcribe(&needs, engine, language, |progress| {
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
            });
            let _ = tx.send(JobEvent::Done(result));
            ctx.request_repaint();
        });
        self.transcript_panel.job = Some(Job {
            events,
            progress: None,
            keys,
            engine,
            language,
        });
        self.transcript_panel.error = None;
    }

    pub(crate) fn poll_transcription(&mut self) {
        // Even with the tab hidden: Remove Silences reads the streams too.
        self.sync_transcript_streams();
        let engine = self.langpacks.engine();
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
            // Of another language or engine if it was switched meanwhile:
            // read when switched back.
            if panel.streams_language == job.language.map(|l| l.code) && engine == job.engine {
                for &key in &job.keys {
                    let cache = transcript::cached(key.0, key.1, job.engine, job.language);
                    panel.streams.insert(key, cache);
                    panel.streams_revision += 1;
                }
            }
            if let Err(e) = result {
                panel.error = Some(e);
                // A failing transcription would otherwise restart every frame.
                panel.auto = None;
            }
            panel.job = None;
        }
    }

    fn transcript_doc_key(&self, timeline: TimelineId, track: usize) -> DocKey {
        (
            self.session.epoch(),
            timeline,
            track,
            self.session.history.generation(),
            self.transcript_panel.streams_revision,
            silence::speech_generation(),
        )
    }

    /// The frames the selection cuts, if there is one still meaning what
    /// was selected.
    fn transcript_cut(&self) -> Option<Result<Cut, CutBlock>> {
        let panel = &self.transcript_panel;
        let selection = panel.selection?;
        let (_, timeline, track, ..) = selection.key;
        if !self.session.project.timelines.contains_key(timeline)
            || selection.key != self.transcript_doc_key(timeline, track)
        {
            return None;
        }
        let (key, doc) = panel.doc.as_ref()?;
        if *key != selection.key || selection.last >= doc.tokens.len() {
            return None;
        }
        let tl = &self.session.project.timelines[timeline];
        if tl.is_locked(track) {
            return Some(Err(CutBlock::Locked));
        }
        let fps = tl.fps.as_f64();
        let cut = transcript::tokens_cut(
            &doc.words,
            &doc.tokens,
            selection.first,
            selection.last,
            fps,
        );
        if !self.transcribed(timeline, track, cut) {
            return Some(Err(CutBlock::Untranscribed));
        }
        Some(Ok((timeline, cut)))
    }

    /// Whether the audio the track plays over `frames` is all transcribed.
    fn transcribed(
        &self,
        timeline: TimelineId,
        track: usize,
        frames: (FrameIdx, FrameIdx),
    ) -> bool {
        let project = &self.session.project;
        let tl = &project.timelines[timeline];
        let fps = tl.fps.as_f64();
        media_clips(tl, track).all(|(clip, media)| {
            let from = clip.timeline_start.max(frames.0);
            let to = clip.timeline_end().min(frames.1);
            if from >= to || clip.freeze.is_some() || clip.disabled {
                return true;
            }
            let Some(item) = project.media_pool.get(media) else {
                return true;
            };
            if item.compound.is_some() {
                return false;
            }
            let Some(cache) = self
                .transcript_panel
                .streams
                .get(&(item.content_hash, clip.audio_stream_index))
            else {
                return false;
            };
            let (a, b) = (clip.media_secs_at(from, fps), clip.media_secs_at(to, fps));
            transcript::missing(&cache.spans, a.min(b)..a.max(b)).is_empty()
        })
    }

    /// Cuts the selected words out of the timeline, with ripple.
    pub(crate) fn cut_transcript_selection(&mut self) {
        let cut = self.transcript_cut();
        self.transcript_panel.selection = None;
        let Some(Ok((timeline, cut))) = cut else {
            return;
        };
        let history = &mut self.session.history;
        let mark = history.begin_group();
        vv_core::edit::delete_ranges(
            &mut self.session.project,
            history,
            timeline,
            &[cut],
            &vv_core::edit::RangeDelete::Ripple,
        );
        history.end_group_as(mark, vv_core::CommandLabel::CutWords);
        self.timeline_state.clear_selection();
        self.timeline_state.playhead = cut.0;
    }

    fn export_srt_dialog(&mut self, timeline_id: TimelineId, track: usize) {
        let timeline = &self.session.project.timelines[timeline_id];
        let file_name = format!("{}.srt", timeline.name);
        let srt = subtitles::srt(
            &self.transcript_words(timeline_id, track),
            timeline.fps.as_f64(),
        );
        self.spawn_file_dialog(DialogKind::ExportSrt(srt), move |dlg| {
            dlg.set_file_name(file_name)
                .add_filter("SubRip", &["srt"])
                .save_file()
        });
    }

    pub(crate) fn export_srt_to(&mut self, srt: &str, path: &Path) {
        self.project_error = std::fs::write(path, srt)
            .err()
            .map(|e| t!("transcript.srt_export_failed", error = e).into_owned());
    }

    /// The Transcript tab of the properties panel. Returns where to move
    /// the playhead, if a word was clicked.
    pub(crate) fn show_transcript_tab(&mut self, ui: &mut egui::Ui) -> Option<FrameIdx> {
        self.poll_transcription();
        let scope = ui.scope(|ui| self.transcript_contents(ui));
        if let Some(pos) = ui.input(|i| {
            i.pointer
                .any_pressed()
                .then(|| i.pointer.interact_pos())
                .flatten()
        }) {
            self.transcript_panel.focused = scope.response.rect.contains(pos);
        }
        scope.inner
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
        let engine = self.langpacks.engine();
        let language = self.transcript_model_language();
        if language.is_none() && engine == Engine::Ctc {
            let action = self.transcript_header(ui, timeline_id, track, None, 0.0);
            if action.open_settings {
                self.open_settings(settings_dialog::Section::Transcript);
            }
            ui.separator();
            ui.label(t!("transcript.no_language"));
            return None;
        }
        let needs = self.transcript_needs(timeline_id, track);
        let panel = &mut self.transcript_panel;
        for need in &needs {
            if let std::collections::hash_map::Entry::Vacant(entry) = panel.streams.entry(need.key)
            {
                entry.insert(transcript::cached(need.key.0, need.key.1, engine, language));
                panel.streams_revision += 1;
            }
        }
        let missing: Vec<Need> = needs
            .into_iter()
            .filter_map(|need| {
                let spans = &self.transcript_panel.streams[&need.key].spans;
                let ranges: Vec<_> = need
                    .ranges
                    .iter()
                    .filter(|r| !transcript::missing(spans, (*r).clone()).is_empty())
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
        let here = (self.session.epoch(), timeline_id, track);
        if !missing.is_empty() && panel.job.is_none() && panel.auto == Some(here) {
            self.start_transcription(ui.ctx(), engine, language, missing);
        } else {
            // Parakeet detects the language itself: none to pick.
            let picked = language.filter(|_| engine == Engine::Ctc);
            let action = self.transcript_header(ui, timeline_id, track, picked, missing_secs);
            if action.transcribe {
                self.transcript_panel.auto = Some(here);
                self.start_transcription(ui.ctx(), engine, language, missing);
            }
            if action.cut {
                self.cut_transcript_selection();
            }
            if action.export_srt {
                self.export_srt_dialog(timeline_id, track);
            }
            if action.persist {
                self.persist_settings();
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
        language: Option<&'static Language>,
        missing_secs: f64,
    ) -> HeaderAction {
        let mut action = HeaderAction::default();
        let cut = self.transcript_cut();
        let doc_key = self.transcript_doc_key(timeline_id, track);
        let installed = self.langpacks.installed().to_vec();
        let engine = self.langpacks.engine();
        let tl = &self.session.project.timelines[timeline_id];
        let tracks = audio_tracks(tl);
        let plays_compounds =
            transcript::plays_compounds(&self.session.project, timeline_id, track);
        let panel = &mut self.transcript_panel;
        let progress = &mut self.settings.panels.transcript_progress;
        let has_words = panel
            .doc
            .as_ref()
            .is_some_and(|(key, doc)| *key == doc_key && subtitles::any_text(&doc.words));
        ui.horizontal_wrapped(|ui| {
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
            if let Some(current) = language
                && installed.len() > 1
            {
                egui::ComboBox::from_id_salt("transcript_language")
                    .selected_text(current.name)
                    .show_ui(ui, |ui| {
                        for &l in &installed {
                            if ui
                                .selectable_label(l.code == current.code, l.name)
                                .clicked()
                            {
                                panel.language = Some(l);
                            }
                        }
                    })
                    .response
                    .on_hover_text(t!("transcript.language_hint"));
            }
            ui.menu_button("Aa", |ui| {
                ui.label(egui::RichText::new(t!("transcript.progress")).weak());
                for (style, label) in [
                    (TranscriptProgress::Word, t!("transcript.progress_word")),
                    (
                        TranscriptProgress::UnderlinePlayed,
                        t!("transcript.progress_underline"),
                    ),
                    (
                        TranscriptProgress::DimUpcoming,
                        t!("transcript.progress_dim"),
                    ),
                ] {
                    let picked = progress.unwrap_or_default() == style;
                    if ui.radio(picked, label).clicked() {
                        *progress = Some(style);
                        action.persist = true;
                    }
                }
                ui.separator();
                ui.label(egui::RichText::new(t!("transcript.font_size_hint")).weak());
            })
            .response
            .on_hover_text(t!("transcript.look"));
            action.cut = ui
                .add_enabled(
                    matches!(cut, Some(Ok(_))),
                    egui::Button::new(t!("transcript.cut")),
                )
                .on_hover_text(t!("transcript.cut_hint"))
                .on_disabled_hover_text(match cut {
                    Some(Err(CutBlock::Locked)) => t!("transcript.cut_locked"),
                    Some(Err(CutBlock::Untranscribed)) => t!("transcript.cut_untranscribed"),
                    _ => t!("transcript.cut_hint"),
                })
                .clicked();
            if language.is_none() && engine == Engine::Ctc {
                action.open_settings = ui
                    .button(t!("transcript.get_language"))
                    .on_hover_text(t!("transcript.get_language_hint"))
                    .clicked();
                return;
            }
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
                        action.export_srt = has_words
                            && ui
                                .add_enabled(
                                    !plays_compounds,
                                    egui::Button::new(t!("transcript.export_srt")),
                                )
                                .on_hover_text(t!("transcript.export_srt_hint"))
                                .on_disabled_hover_text(t!("transcript.export_srt_compound"))
                                .clicked();
                        return;
                    }
                    let label = t!("transcript.transcribe", secs = format!("{missing_secs:.0}"));
                    action.transcribe = ui
                        .button(label)
                        .on_hover_text(t!("transcript.transcribe_hint"))
                        .clicked();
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
        let key = self.transcript_doc_key(timeline_id, track);
        let text_id = egui::Id::new("transcript_text");
        let panel = &mut self.transcript_panel;
        if panel.shown != Some(key) {
            panel.shown = Some(key);
            if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), text_id) {
                state.cursor.set_char_range(None);
                state.store(ui.ctx(), text_id);
            }
        }
        panel.selection = None;
        panel.text_focused = false;
        let doc = match &panel.doc {
            Some((k, doc)) if *k == key => Rc::clone(doc),
            _ => {
                let words = self.transcript_words(timeline_id, track);
                let fps = self.session.project.timelines[timeline_id].fps.as_f64();
                let doc = Rc::new(transcript_doc(words, fps));
                self.transcript_panel.doc = Some((key, Rc::clone(&doc)));
                doc
            }
        };
        if doc.words.is_empty() {
            if self.transcript_panel.job.is_none() {
                ui.label(t!("transcript.empty"));
            }
            return None;
        }
        let (words, tokens) = (&doc.words, &doc.tokens);
        let fps = self.session.project.timelines[timeline_id].fps.as_f64();
        let playhead = self.timeline_state.playhead as f64;
        // The last word started: it stays lit through the pause after it.
        let current = doc
            .spans
            .partition_point(|s| s.0 <= playhead)
            .checked_sub(1)
            .map(|t| match tokens[t] {
                Token::Pause(_) => t - 1,
                Token::Word(_) => t,
            });
        let playing = self.is_timeline_playing();

        let mut seek = None;
        let (matches, target) = self.transcript_search_bar(ui, key, &doc, current);
        if let Some(target) = target {
            seek = Some(doc.spans[target].0.floor() as FrameIdx);
        }
        let panel = &mut self.transcript_panel;
        let follow = playing && current.is_some() && current != panel.followed;
        panel.followed = current;
        let scroll_to_match = std::mem::take(&mut panel.scroll_to_match);
        let look = Look {
            font_size: self.settings.panels.transcript_font_size,
            progress: self.settings.panels.transcript_progress.unwrap_or_default(),
            playhead,
            current,
            active_match: (!matches.is_empty()).then_some(panel.active_match),
            matches,
        };
        self.transcript_zoom(ui);
        ui.label(egui::RichText::new(t!("transcript.help")).small().weak());
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .show(ui, |ui| {
                let job = transcript_job(ui, &doc, &look);
                let mut layouter = |ui: &egui::Ui, _: &dyn egui::TextBuffer, wrap_width: f32| {
                    let mut job = job.clone();
                    job.wrap.max_width = wrap_width;
                    ui.fonts_mut(|f| f.layout_job(job))
                };
                if ui.memory(|m| m.has_focus(text_id)) {
                    // The text is read-only, yet egui would still collapse
                    // the selection on these and scroll to the caret, away
                    // from where playback stopped.
                    ui.input_mut(|i| {
                        i.events.retain(|e| {
                            !matches!(
                                e,
                                egui::Event::Text(_)
                                    | egui::Event::Paste(_)
                                    | egui::Event::Cut
                                    | egui::Event::Key {
                                        key: egui::Key::Enter
                                            | egui::Key::Backspace
                                            | egui::Key::Delete
                                            | egui::Key::Tab,
                                        ..
                                    }
                            )
                        })
                    });
                }
                let mut text = doc.text.as_str();
                let output = egui::TextEdit::multiline(&mut text)
                    .id(text_id)
                    .frame(egui::Frame::NONE)
                    .desired_width(f32::INFINITY)
                    .layouter(&mut layouter)
                    .show(ui);
                let response = &output.response.response;
                let galley_rect = |char_index: usize| {
                    output
                        .galley
                        .pos_from_cursor(egui::text::CCursor::new(char_index))
                        .translate(output.galley_pos.to_vec2())
                };
                if follow && let Some(range) = current.map(|t| &doc.ranges[t]) {
                    ui.scroll_to_rect(galley_rect(range.start), Some(egui::Align::Center));
                }
                if scroll_to_match && let Some(m) = look.active_match.map(|m| &look.matches[m]) {
                    ui.scroll_to_rect(galley_rect(m.start), Some(egui::Align::Center));
                }
                if let Some(pos) = response.hover_pos() {
                    let cursor = output.galley.cursor_from_pos(pos - output.galley_pos);
                    if let Some(t) = doc.token_at(cursor.index.0) {
                        let hint = match tokens[t] {
                            Token::Word(i) => t!(
                                "transcript.word_hint",
                                secs = format!("{:.2}", words[i].start / fps),
                                percent = (words[i].confidence * 100.0).round()
                            ),
                            Token::Pause(i) => t!(
                                "transcript.pause_hint",
                                secs = format!("{:.1}", (words[i + 1].start - words[i].end) / fps)
                            ),
                        };
                        response.clone().on_hover_text_at_pointer(hint);
                    }
                }
                let panel = &mut self.transcript_panel;
                panel.text_focused = response.has_focus();
                // Escape takes the focus away and hides the selection.
                let Some(range) = output.cursor_range.filter(|_| panel.text_focused) else {
                    return;
                };
                let [a, b] = range.sorted_cursors().map(|c| c.index.0);
                if a == b {
                    let shift = ui.input(|i| i.modifiers.shift);
                    if response.clicked()
                        && !shift
                        && let Some(t) = doc.token_at(a)
                    {
                        seek = Some(doc.spans[t].0.floor() as FrameIdx);
                    }
                    return;
                }
                let touched: Vec<usize> = (0..doc.ranges.len())
                    .filter(|&t| doc.ranges[t].start < b && a < doc.ranges[t].end)
                    .collect();
                if let (Some(&first), Some(&last)) = (touched.first(), touched.last()) {
                    panel.selection = Some(Selection { key, first, last });
                }
            });
        seek
    }

    /// Ctrl+wheel over the text changes its size. Not egui's `zoom_delta`:
    /// the app gives Ctrl+wheel to horizontal scrolling (see `main`).
    fn transcript_zoom(&mut self, ui: &mut egui::Ui) {
        if !ui.rect_contains_pointer(ui.available_rect_before_wrap()) {
            return;
        }
        let line = ui.ctx().options(|o| o.input_options.line_scroll_speed);
        let wheel: f32 = ui.input(|i| {
            if !i.modifiers.command {
                return 0.0;
            }
            i.events
                .iter()
                .filter_map(|e| match e {
                    egui::Event::MouseWheel { unit, delta, .. } => Some(match unit {
                        egui::MouseWheelUnit::Point => delta.y + delta.x,
                        egui::MouseWheelUnit::Line => (delta.y + delta.x) * line,
                        egui::MouseWheelUnit::Page => (delta.y + delta.x) * 400.0,
                    }),
                    _ => None,
                })
                .sum()
        });
        if wheel == 0.0 {
            return;
        }
        let size = &mut self.settings.panels.transcript_font_size;
        *size = (*size * (wheel / 400.0).exp()).clamp(*FONT_SIZES.start(), *FONT_SIZES.end());
        ui.input_mut(|i| i.smooth_scroll_delta = egui::Vec2::ZERO);
    }

    /// Returns the matches, and the token to jump to when the user steps to
    /// one.
    fn transcript_search_bar(
        &mut self,
        ui: &mut egui::Ui,
        key: DocKey,
        doc: &Doc,
        current: Option<usize>,
    ) -> (Matches, Option<usize>) {
        let search_id = egui::Id::new("transcript_search");
        let panel = &mut self.transcript_panel;
        let mut step = 0;
        if ui.memory(|m| m.has_focus(search_id)) {
            // Taken before the field sees them: Enter would end the input.
            ui.input_mut(|i| {
                use egui::{Key, Modifiers};
                for (modifiers, key, delta) in [
                    (Modifiers::NONE, Key::Enter, 1),
                    (Modifiers::SHIFT, Key::Enter, -1),
                    (Modifiers::NONE, Key::ArrowDown, 1),
                    (Modifiers::NONE, Key::ArrowUp, -1),
                ] {
                    if i.consume_key(modifiers, key) {
                        step = delta;
                    }
                }
            });
        }
        let mut changed = false;
        let matches = panel.cached_matches(key, doc);
        ui.horizontal(|ui| {
            let (count, buttons) = (matches.len(), 2.0 * ui.spacing().interact_size.x);
            let counter = match (panel.search.is_empty(), count) {
                (true, _) => String::new(),
                (false, 0) => t!("transcript.no_matches").into_owned(),
                (false, n) => format!("{}/{n}", panel.active_match.min(n - 1) + 1),
            };
            let before = panel.search.trim().to_owned();
            let output = egui::TextEdit::singleline(&mut panel.search)
                .id(search_id)
                .hint_text(t!("transcript.search"))
                .margin(egui::Margin {
                    right: CLEAR_BUTTON_WIDTH as i8,
                    ..egui::Margin::symmetric(4, 2)
                })
                .desired_width((ui.available_width() - buttons - 60.0).max(80.0))
                .show(ui);
            let field = output.response.response.rect;
            if !panel.search.is_empty() {
                let button = egui::Rect::from_min_max(
                    egui::pos2(field.right() - CLEAR_BUTTON_WIDTH, field.top()),
                    field.right_bottom(),
                );
                // Drawn: the UI font has no "✕".
                let response = ui
                    .interact(button, search_id.with("clear"), egui::Sense::click())
                    .on_hover_text(t!("transcript.clear_search"));
                let color = if response.hovered() {
                    ui.visuals().strong_text_color()
                } else {
                    ui.visuals().weak_text_color()
                };
                let cross = egui::Rect::from_center_size(button.center(), egui::vec2(7.0, 7.0));
                let stroke = egui::Stroke::new(1.4, color);
                ui.painter()
                    .line_segment([cross.left_top(), cross.right_bottom()], stroke);
                ui.painter()
                    .line_segment([cross.right_top(), cross.left_bottom()], stroke);
                if response.clicked() {
                    panel.search.clear();
                }
            }
            // Spaces typed around the query find the same: no jump.
            changed = panel.search.trim() != before;
            if std::mem::take(&mut panel.find_requested) {
                output.response.response.request_focus();
                let mut state = output.state;
                state
                    .cursor
                    .set_char_range(Some(egui::text::CCursorRange::two(
                        egui::text::CCursor::new(0),
                        egui::text::CCursor::new(panel.search.chars().count()),
                    )));
                state.store(ui.ctx(), search_id);
            }
            ui.label(egui::RichText::new(counter).weak());
            if ui
                .add_enabled(count > 0, egui::Button::new("⏶"))
                .on_hover_text(t!("transcript.previous_match"))
                .clicked()
            {
                step = -1;
            }
            if ui
                .add_enabled(count > 0, egui::Button::new("⏷"))
                .on_hover_text(t!("transcript.next_match"))
                .clicked()
            {
                step = 1;
            }
        });
        let matches = panel.cached_matches(key, doc);
        if matches.is_empty() {
            return (matches, None);
        }
        let count = matches.len() as isize;
        if changed {
            // The first match from where playback is.
            let from = current.map_or(0, |t| doc.ranges[t].start);
            panel.active_match = matches.iter().position(|m| m.start >= from).unwrap_or(0);
            panel.match_unvisited = true;
            panel.scroll_to_match = true;
        }
        panel.active_match = panel.active_match.min(matches.len() - 1);
        if step == 0 {
            return (matches, None);
        }
        if !std::mem::take(&mut panel.match_unvisited) {
            panel.active_match = (panel.active_match as isize + step).rem_euclid(count) as usize;
        }
        panel.scroll_to_match = true;
        let start = matches[panel.active_match].start;
        let target = doc
            .token_at(start)
            .or_else(|| Some(doc.ranges.partition_point(|r| r.end <= start)))
            .filter(|&t| t < doc.ranges.len());
        (matches, target)
    }
}

fn transcript_doc(words: Vec<TimelineWord>, fps: f64) -> Doc {
    let tokens = transcript::tokens(&words, fps);
    let mut text = String::new();
    let mut ranges = Vec::with_capacity(tokens.len());
    let mut chars = 0;
    let long_pause = |t: &Token| matches!(*t, Token::Pause(i) if (words[i + 1].start - words[i].end) / fps >= PARAGRAPH_SECS);
    for (t, token) in tokens.iter().enumerate() {
        if t > 0 {
            let line = long_pause(token) || long_pause(&tokens[t - 1]);
            text.push(if line { '\n' } else { ' ' });
            chars += 1;
        }
        let token_text = match *token {
            Token::Word(i) => words[i].text.as_str(),
            Token::Pause(_) => PAUSE_MARK,
        };
        text.push_str(token_text);
        let start = chars;
        chars += token_text.chars().count();
        ranges.push(start..chars);
    }
    let spans = tokens
        .iter()
        .map(|t| match *t {
            Token::Word(i) => (words[i].start, words[i].end.max(words[i].start + 1.0)),
            Token::Pause(i) => (words[i].end, words[i + 1].start),
        })
        .collect();
    let low_confidence = tokens
        .iter()
        .map(|t| matches!(*t, Token::Word(i) if words[i].confidence < LOW_CONFIDENCE))
        .collect();
    Doc {
        words,
        tokens,
        text,
        ranges,
        spans,
        low_confidence,
    }
}

/// Case-insensitive, in chars.
fn find_all(text: &str, query: &str) -> Vec<Range<usize>> {
    let fold = |c: char| c.to_lowercase().next().unwrap_or(c);
    let needle: Vec<char> = query.trim().chars().map(fold).collect();
    if needle.is_empty() {
        return Vec::new();
    }
    let hay: Vec<char> = text.chars().map(fold).collect();
    let mut found = Vec::new();
    let mut i = 0;
    while i + needle.len() <= hay.len() {
        if hay[i..i + needle.len()] == needle[..] {
            found.push(i..i + needle.len());
            i += needle.len();
        } else {
            i += 1;
        }
    }
    found
}

fn transcript_job(ui: &egui::Ui, doc: &Doc, look: &Look) -> egui::text::LayoutJob {
    let visuals = ui.visuals();
    let plain = egui::TextFormat {
        font_id: egui::FontId::proportional(look.font_size),
        color: visuals.text_color(),
        line_height: Some(look.font_size * LINE_SPACING),
        ..Default::default()
    };
    let weak = visuals.weak_text_color();
    let played_line = egui::Stroke::new(1.0, theme::ACCENT.gamma_multiply(0.45));
    let current_line = egui::Stroke::new(2.0, theme::ACCENT);
    let mut cuts: Vec<usize> = doc
        .ranges
        .iter()
        .chain(look.matches.iter())
        .flat_map(|r| [r.start, r.end])
        .chain([0, doc.text.chars().count()])
        .collect();
    cuts.sort_unstable();
    cuts.dedup();
    let bytes: Vec<usize> = doc
        .text
        .char_indices()
        .map(|(b, _)| b)
        .chain([doc.text.len()])
        .collect();
    let mut job = egui::text::LayoutJob::default();
    for pair in cuts.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        let mut format = plain.clone();
        let token = doc.token_at(a);
        // A separator belongs to what follows it: it is played once the
        // next token starts.
        let t = token.unwrap_or_else(|| doc.ranges.partition_point(|r| r.end <= a));
        let started = doc.spans.get(t).is_some_and(|s| s.0 <= look.playhead);
        let played = match token {
            Some(t) => doc.spans[t].1 <= look.playhead,
            None => started,
        };
        let is_current = token.is_some() && token == look.current;
        if let Some(t) = token {
            if doc.low_confidence[t] {
                format.italics = true;
                format.color = weak;
            }
            if matches!(doc.tokens[t], Token::Pause(_)) {
                format.color = weak;
            }
        }
        match look.progress {
            _ if is_current => {
                format.underline = current_line;
                format.color = visuals.strong_text_color();
            }
            TranscriptProgress::UnderlinePlayed if played => format.underline = played_line,
            TranscriptProgress::DimUpcoming if !started => {
                format.color = format.color.gamma_multiply(UPCOMING_OPACITY)
            }
            _ => {}
        }
        let m = look.matches.partition_point(|m| m.end <= a);
        if look.matches.get(m).is_some_and(|m| m.start <= a) {
            format.background = if Some(m) == look.active_match {
                ACTIVE_MATCH_FILL
            } else {
                MATCH_FILL
            };
        }
        job.append(&doc.text[bytes[a]..bytes[b]], 0.0, format);
    }
    job
}

#[cfg(test)]
#[path = "tests/transcript_panel.rs"]
mod tests;
