//! File → Settings window.

use std::borrow::Cow;
use std::path::PathBuf;

use vv_media::audio_file::AudioFileFormat;
use vv_media::proxy::ProxyQuality;
use vv_session::transcript::Engine;

use crate::disk_caches::{self, DiskCaches};
use crate::i18n::Language;
use crate::langpacks::{Langpacks, PARAKEET};
use crate::properties_panel::preview_combo;
use crate::settings::{Action, Keymap, Settings, Shortcut};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    General,
    Appearance,
    Playback,
    Recording,
    Integrations,
    Transcript,
    Cache,
    Shortcuts,
}

impl Section {
    const ALL: [Section; 8] = [
        Section::General,
        Section::Appearance,
        Section::Playback,
        Section::Recording,
        Section::Integrations,
        Section::Transcript,
        Section::Cache,
        Section::Shortcuts,
    ];

    fn title(self) -> Cow<'static, str> {
        match self {
            Section::General => t!("settings.section_general"),
            Section::Appearance => t!("settings.section_appearance"),
            Section::Playback => t!("settings.section_playback"),
            Section::Recording => t!("settings.section_recording"),
            Section::Integrations => t!("settings.section_integrations"),
            Section::Transcript => t!("settings.section_transcript"),
            Section::Cache => t!("settings.section_cache"),
            Section::Shortcuts => t!("settings.section_shortcuts"),
        }
    }
}

/// What a Clear button empties.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClearTarget {
    One(&'static str),
    All,
}

/// Shortcut waiting for the next key: replaces the `slot`-th one, or is
/// appended if `None`.
#[derive(Debug, Clone, Copy)]
struct Capture {
    action: Action,
    slot: Option<usize>,
}

pub struct SettingsDialog {
    /// MCP is on for this run whatever the setting (`--mcp`).
    pub mcp_forced: bool,
    section: Section,
    capture: Option<Capture>,
    notice: Option<String>,
    /// The language whose removal waits for a second click.
    confirm_remove: Option<&'static str>,
    /// The cache clear waiting for a second click.
    confirm_clear: Option<ClearTarget>,
    /// Asked once per opening: listing the devices is slow on some hosts.
    input_devices: Vec<String>,
    /// The formats this FFmpeg can write, asked once like the devices.
    recording_formats: Vec<AudioFileFormat>,
}

pub struct SettingsDialogResponse {
    pub open: bool,
    pub changed: bool,
    /// The folder of the takes must be chosen with the system dialog.
    pub pick_recording_dir: bool,
    pub cache: CacheRequest,
}

#[derive(Default)]
pub struct CacheRequest {
    /// Of the cache named.
    pub pick_dir: Option<&'static str>,
    pub reset_dir: Option<&'static str>,
    pub clear: Vec<&'static str>,
}

impl SettingsDialog {
    pub fn new(section: Section) -> Self {
        Self {
            mcp_forced: false,
            section,
            capture: None,
            notice: None,
            confirm_remove: None,
            confirm_clear: None,
            input_devices: vv_audio::recorder::input_device_names(),
            recording_formats: AudioFileFormat::available(),
        }
    }

    /// While waiting for a key, global shortcuts must be suspended.
    pub fn is_capturing(&self) -> bool {
        self.capture.is_some()
    }

    pub fn show(
        &mut self,
        ctx: &egui::Context,
        settings: &mut Settings,
        langpacks: &mut Langpacks,
        caches: &mut DiskCaches,
    ) -> SettingsDialogResponse {
        let mut response = SettingsDialogResponse {
            open: true,
            changed: false,
            pick_recording_dir: false,
            cache: CacheRequest::default(),
        };
        response.changed |= self.capture_key(ctx, &mut settings.keymap);
        egui::Window::new(t!("settings.title"))
            .id(egui::Id::new("settings_window"))
            .open(&mut response.open)
            .collapsible(false)
            .default_size([640.0, 480.0])
            .show(ctx, |ui| {
                ui.horizontal_top(|ui| {
                    let mut next = self.section;
                    ui.vertical(|ui| {
                        ui.set_width(170.0);
                        for section in Section::ALL {
                            ui.selectable_value(&mut next, section, section.title());
                        }
                    });
                    ui.separator();
                    // Let the departing section commit deferred edits on focus loss.
                    let section = self.section;
                    if next != section {
                        self.section = next;
                        ui.ctx().request_repaint();
                    }
                    ui.vertical(|ui| match section {
                        Section::General => {
                            response.changed |= general_section(ui, settings);
                        }
                        Section::Appearance => {
                            egui::ScrollArea::vertical()
                                .auto_shrink([false, true])
                                .show(ui, crate::ui_scale::show);
                        }
                        Section::Recording => {
                            let (changed, pick) = recording_section(
                                ui,
                                settings,
                                &self.input_devices,
                                &self.recording_formats,
                            );
                            response.changed |= changed;
                            response.pick_recording_dir |= pick;
                        }
                        Section::Playback => {
                            response.changed |= playback_section(ui, settings);
                        }
                        Section::Integrations => {
                            response.changed |= integrations_section(ui, settings, self.mcp_forced);
                        }
                        Section::Transcript => {
                            self.transcript_section(ui, langpacks);
                        }
                        Section::Cache => {
                            let transcribing = langpacks.in_use.is_some();
                            self.cache_section(
                                ui,
                                settings,
                                caches,
                                transcribing,
                                &mut response.cache,
                            );
                        }
                        Section::Shortcuts => {
                            response.changed |= self.shortcuts_section(ui, &mut settings.keymap);
                        }
                    });
                });
            });
        if !response.open {
            self.capture = None;
        }
        response
    }

    fn capture_key(&mut self, ctx: &egui::Context, keymap: &mut Keymap) -> bool {
        let Some(capture) = self.capture else {
            return false;
        };
        let pressed = ctx.input(|i| i.events.iter().find_map(Shortcut::captured));
        let Some(shortcut) = pressed else {
            return false;
        };
        self.capture = None;
        if shortcut == Shortcut::plain(egui::Key::Escape) {
            return false;
        }
        let stolen = keymap.assign(capture.action, capture.slot, shortcut);
        self.notice = (!stolen.is_empty()).then(|| {
            let names: Vec<Cow<str>> = stolen.iter().map(|a| a.label()).collect();
            t!(
                "settings.shortcut_taken_from",
                shortcut = shortcut,
                actions = names.join(", ")
            )
            .into_owned()
        });
        true
    }

    fn transcript_section(&mut self, ui: &mut egui::Ui, langpacks: &mut Langpacks) {
        ui.heading(t!("settings.section_transcript"));
        ui.label(t!("settings.transcript_intro"));
        ui.add_space(8.0);
        if vv_session::transcript::parakeet_available() {
            self.engine_choice(ui, langpacks);
            if langpacks.engine() == Engine::Parakeet {
                let note = match langpacks.default_language() {
                    Some(language) => {
                        t!("settings.engine_alignment_on", language = language.name)
                    }
                    None => t!("settings.engine_alignment_off"),
                };
                ui.label(egui::RichText::new(note).weak());
                ui.add_space(4.0);
            }
        }
        Self::model_memory(ui, langpacks);
        let default = langpacks.default_language().map(|l| l.code);
        egui::ScrollArea::vertical().show(ui, |ui| {
            egui::Grid::new("transcript_languages")
                .num_columns(3)
                .spacing([16.0, 6.0])
                .show(ui, |ui| {
                    for language in &vv_session::transcript::LANGUAGES {
                        ui.label(language.name);
                        if let Some((bytes, total)) = langpacks.progress(language) {
                            ui.add(
                                egui::ProgressBar::new(bytes as f32 / total.max(1) as f32)
                                    .desired_width(160.0)
                                    .text(t!(
                                        "settings.transcript_downloading",
                                        done = bytes >> 20,
                                        total = total >> 20
                                    )),
                            );
                            if ui.button(t!("settings.transcript_cancel")).clicked() {
                                langpacks.cancel(language);
                            }
                        } else if langpacks.is_installed(language) {
                            let is_default = default == Some(language.code);
                            if ui
                                .radio(is_default, t!("settings.transcript_default"))
                                .on_hover_text(t!("settings.transcript_default_hint"))
                                .clicked()
                            {
                                langpacks.set_default(language);
                            }
                            if self.confirm_remove == Some(language.code) {
                                ui.horizontal(|ui| {
                                    if ui
                                        .button(
                                            egui::RichText::new(t!(
                                                "settings.transcript_confirm_remove"
                                            ))
                                            .color(crate::theme::ERROR),
                                        )
                                        .clicked()
                                        && langpacks.in_use != Some(language.code)
                                    {
                                        langpacks.remove(language);
                                        self.confirm_remove = None;
                                    }
                                    if ui.button(t!("settings.transcript_cancel")).clicked() {
                                        self.confirm_remove = None;
                                    }
                                });
                            } else if ui
                                .add_enabled(
                                    langpacks.in_use != Some(language.code),
                                    egui::Button::new(t!("settings.transcript_remove")),
                                )
                                .on_hover_text(t!("settings.transcript_remove_hint"))
                                .on_disabled_hover_text(t!("settings.transcript_in_use"))
                                .clicked()
                            {
                                self.confirm_remove = Some(language.code);
                            }
                        } else {
                            ui.label(
                                egui::RichText::new(t!(
                                    "settings.transcript_size",
                                    size = format!("{:.1}", language.size as f64 / 1e9)
                                ))
                                .weak(),
                            );
                            if ui.button(t!("settings.transcript_download")).clicked() {
                                langpacks.download(ui.ctx(), language);
                            }
                        }
                        ui.end_row();
                    }
                });
            if let Some(error) = &langpacks.error {
                ui.add_space(8.0);
                ui.colored_label(crate::theme::ERROR, error);
            }
        });
    }

    fn model_memory(ui: &mut egui::Ui, langpacks: &mut Langpacks) {
        use vv_session::transcript_models::Device;
        if vv_session::transcript_models::gpu_available() {
            ui.strong(t!("settings.transcribe_device"));
            let device = langpacks.device();
            ui.horizontal(|ui| {
                if ui
                    .radio(device == Device::Gpu, t!("settings.transcribe_gpu"))
                    .on_hover_text(t!("settings.transcribe_gpu_hint"))
                    .clicked()
                {
                    langpacks.set_device(Device::Gpu);
                }
                if ui
                    .radio(device == Device::Cpu, t!("settings.transcribe_cpu"))
                    .on_hover_text(t!("settings.transcribe_cpu_hint"))
                    .clicked()
                {
                    langpacks.set_device(Device::Cpu);
                }
            });
        }
        let mut keep = langpacks.keep_loaded();
        if ui
            .checkbox(&mut keep, t!("settings.keep_models_loaded"))
            .on_hover_text(t!("settings.keep_models_loaded_hint"))
            .changed()
        {
            langpacks.set_keep_loaded(keep);
        }
        ui.add_space(8.0);
    }

    /// The engine choice; the Parakeet model's download state sits next
    /// to its radio, like a language row.
    fn engine_choice(&mut self, ui: &mut egui::Ui, langpacks: &mut Langpacks) {
        ui.strong(t!("settings.engine"));
        let engine = langpacks.engine();
        ui.horizontal(|ui| {
            if ui
                .radio(engine == Engine::Parakeet, t!("settings.engine_parakeet"))
                .on_hover_text(t!("settings.engine_parakeet_hint"))
                .clicked()
            {
                langpacks.set_engine(Engine::Parakeet);
                // Picking it with no model there yet starts the download.
                if !vv_session::transcript::parakeet_installed() {
                    langpacks.download_parakeet(ui.ctx());
                }
            }
            if engine == Engine::Parakeet {
                self.parakeet_state(ui, langpacks);
            }
        });
        if ui
            .radio(engine == Engine::Ctc, t!("settings.engine_ctc"))
            .clicked()
        {
            langpacks.set_engine(Engine::Ctc);
        }
        ui.add_space(8.0);
    }

    /// The Parakeet model's install state: size and Download, progress
    /// and Cancel, or Remove behind a confirm and the `in_use` guard.
    fn parakeet_state(&mut self, ui: &mut egui::Ui, langpacks: &mut Langpacks) {
        if let Some((bytes, total)) = langpacks.parakeet_progress() {
            ui.add(
                egui::ProgressBar::new(bytes as f32 / total.max(1) as f32)
                    .desired_width(160.0)
                    .text(t!(
                        "settings.transcript_downloading",
                        done = bytes >> 20,
                        total = total >> 20
                    )),
            );
            if ui.button(t!("settings.transcript_cancel")).clicked() {
                langpacks.cancel_parakeet();
            }
        } else if vv_session::transcript::parakeet_installed() {
            if self.confirm_remove == Some(PARAKEET) {
                ui.horizontal(|ui| {
                    if ui
                        .button(
                            egui::RichText::new(t!("settings.transcript_confirm_remove"))
                                .color(crate::theme::ERROR),
                        )
                        .clicked()
                        && langpacks.in_use != Some(PARAKEET)
                    {
                        langpacks.remove_parakeet();
                        self.confirm_remove = None;
                    }
                    if ui.button(t!("settings.transcript_cancel")).clicked() {
                        self.confirm_remove = None;
                    }
                });
            } else if ui
                .add_enabled(
                    langpacks.in_use != Some(PARAKEET),
                    egui::Button::new(t!("settings.transcript_remove")),
                )
                .on_hover_text(t!("settings.transcript_remove_hint"))
                .on_disabled_hover_text(t!("settings.engine_in_use"))
                .clicked()
            {
                self.confirm_remove = Some(PARAKEET);
            }
        } else {
            ui.label(
                egui::RichText::new(t!(
                    "settings.transcript_size",
                    size = format!(
                        "{:.1}",
                        vv_session::transcript::parakeet_size() as f64 / 1e9
                    )
                ))
                .weak(),
            );
            if ui.button(t!("settings.transcript_download")).clicked() {
                langpacks.download_parakeet(ui.ctx());
            }
        }
    }

    /// `transcribing`: the transcripts in use stay put.
    fn cache_section(
        &mut self,
        ui: &mut egui::Ui,
        settings: &Settings,
        caches: &mut DiskCaches,
        transcribing: bool,
        request: &mut CacheRequest,
    ) {
        use vv_media::disk_cache::{self, NAMES};
        caches.measure_if_stale(ui.ctx());
        ui.label(egui::RichText::new(t!("settings.cache_intro")).weak());
        ui.add_space(8.0);
        let in_use = |name| transcribing && name == "transcripts";
        let hover = |busy: bool| {
            if busy {
                t!("settings.cache_busy")
            } else {
                t!("settings.cache_in_use")
            }
        };
        egui::Grid::new("settings_caches")
            .num_columns(3)
            .spacing([8.0, 6.0])
            .show(ui, |ui| {
                for name in NAMES {
                    ui.label(disk_caches::label(name));
                    let locked = caches.clearing_any() || in_use(name);
                    ui.horizontal(|ui| {
                        let dir = disk_cache::dir(name).display().to_string();
                        ui.add(egui::TextEdit::singleline(&mut dir.as_str()).desired_width(240.0))
                            .on_hover_text(&dir);
                        if ui
                            .add_enabled(!locked, egui::Button::new("🗁"))
                            .on_hover_text(t!("settings.cache_choose"))
                            .on_disabled_hover_text(hover(caches.clearing_any()))
                            .clicked()
                        {
                            request.pick_dir = Some(name);
                        }
                        if settings.cache_dirs.contains_key(name)
                            && ui
                                .add_enabled(!locked, egui::Button::new("⟲"))
                                .on_hover_text(t!("settings.cache_reset"))
                                .on_disabled_hover_text(hover(caches.clearing_any()))
                                .clicked()
                        {
                            request.reset_dir = Some(name);
                        }
                    });
                    let target = ClearTarget::One(name);
                    let text = self.clear_text(target, caches.size(name), caches.is_clearing(name));
                    if ui
                        .add_enabled(!locked, egui::Button::new(text))
                        .on_hover_text(t!("settings.cache_clear"))
                        .on_disabled_hover_text(hover(caches.clearing_any()))
                        .clicked()
                    {
                        self.click_clear(target, vec![name], request);
                    }
                    ui.end_row();
                }
            });
        ui.add_space(8.0);
        let locked = caches.clearing_any() || transcribing;
        let text = self.clear_text(ClearTarget::All, caches.total(), caches.clearing_any());
        if ui
            .add_enabled(!locked, egui::Button::new(text))
            .on_disabled_hover_text(hover(caches.clearing_any()))
            .clicked()
        {
            self.click_clear(ClearTarget::All, NAMES.to_vec(), request);
        }
        if let Some(error) = &caches.error {
            ui.add_space(4.0);
            ui.colored_label(egui::Color32::YELLOW, error);
        }
    }

    fn clear_text(&self, target: ClearTarget, size: Option<u64>, clearing: bool) -> String {
        if clearing {
            return t!("settings.cache_clearing").into_owned();
        }
        let size = size.map_or_else(|| "…".to_owned(), disk_caches::format_size);
        match (target, self.confirm_clear == Some(target)) {
            (_, true) => t!("settings.cache_confirm", size = size).into_owned(),
            (ClearTarget::One(_), false) => format!("🗑 {size}"),
            (ClearTarget::All, false) => t!("settings.cache_clear_all", size = size).into_owned(),
        }
    }

    fn click_clear(
        &mut self,
        target: ClearTarget,
        names: Vec<&'static str>,
        request: &mut CacheRequest,
    ) {
        if self.confirm_clear == Some(target) {
            self.confirm_clear = None;
            request.clear = names;
        } else {
            self.confirm_clear = Some(target);
        }
    }

    fn shortcuts_section(&mut self, ui: &mut egui::Ui, keymap: &mut Keymap) -> bool {
        let mut changed = false;
        ui.label(t!("settings.shortcuts_hint"));
        if let Some(notice) = &self.notice {
            ui.colored_label(egui::Color32::YELLOW, notice);
        }
        ui.add_space(4.0);
        egui::ScrollArea::vertical()
            .max_height(ui.available_height() - 36.0)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                let mut category = Cow::Borrowed("");
                for action in Action::ALL {
                    if action.category() != category {
                        category = action.category();
                        ui.add_space(6.0);
                        ui.strong(category.as_ref());
                    }
                    ui.horizontal(|ui| {
                        ui.add_sized([220.0, 20.0], egui::Label::new(action.label()).truncate());
                        changed |= self.bindings_row(ui, keymap, action);
                    });
                }
            });
        ui.separator();
        if ui.button(t!("settings.restore_defaults")).clicked() {
            *keymap = Keymap::default();
            self.capture = None;
            self.notice = None;
            changed = true;
        }
        changed
    }

    fn bindings_row(&mut self, ui: &mut egui::Ui, keymap: &mut Keymap, action: Action) -> bool {
        let capture = self.capture;
        let waiting = |slot| capture.is_some_and(|c| c.action == action && c.slot == slot);
        let mut remove = None;
        for (slot, shortcut) in keymap.shortcuts(action).iter().enumerate() {
            let text = if waiting(Some(slot)) {
                t!("settings.press_a_key").into_owned()
            } else {
                shortcut.to_string()
            };
            if ui.button(text).clicked() {
                self.capture = Some(Capture {
                    action,
                    slot: Some(slot),
                });
            }
            if ui
                .small_button("x")
                .on_hover_text(t!("settings.remove"))
                .clicked()
            {
                remove = Some(slot);
            }
        }
        let add = if waiting(None) {
            t!("settings.press_a_key")
        } else {
            "+".into()
        };
        if ui
            .small_button(add)
            .on_hover_text(t!("settings.add_shortcut"))
            .clicked()
        {
            self.capture = Some(Capture { action, slot: None });
        }
        if let Some(slot) = remove {
            keymap.remove(action, slot);
            self.capture = None;
            return true;
        }
        false
    }
}

fn general_section(ui: &mut egui::Ui, settings: &mut Settings) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.label(t!("settings.language"));
        let items: Vec<_> = Language::ALL
            .iter()
            .map(|language| (*language, language.label().to_string(), true))
            .collect();
        changed |= preview_combo(
            ui,
            "settings_language",
            &mut settings.language,
            &items,
            None,
            None,
            None,
        );
    });
    if changed {
        settings.language.apply();
    }
    changed |= ui
        .checkbox(&mut settings.kinetic_scroll, t!("settings.kinetic_scroll"))
        .changed();
    changed |= ui
        .checkbox(
            &mut settings.kinetic_scroll_media_pool,
            t!("settings.kinetic_scroll_media_pool"),
        )
        .changed();
    changed
}

/// `(changed, pick the folder)`.
fn recording_section(
    ui: &mut egui::Ui,
    settings: &mut Settings,
    input_devices: &[String],
    formats: &[AudioFileFormat],
) -> (bool, bool) {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.label(t!("settings.input_device"));
        let default = t!("settings.input_device_default").into_owned();
        let missing = settings
            .input_device
            .clone()
            .filter(|name| !input_devices.contains(name));
        egui::ComboBox::from_id_salt("settings_input_device")
            .width(260.0)
            .selected_text(
                settings
                    .input_device
                    .clone()
                    .unwrap_or_else(|| default.clone()),
            )
            .show_ui(ui, |ui| {
                changed |= ui
                    .selectable_value(&mut settings.input_device, None, &default)
                    .changed();
                // A device unplugged since keeps its place: the recording
                // falls back to the default until it is back.
                for name in input_devices.iter().chain(missing.as_ref()) {
                    changed |= ui
                        .selectable_value(&mut settings.input_device, Some(name.clone()), name)
                        .changed();
                }
            });
    });

    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.label(t!("settings.recording_format"));
        let current = AudioFileFormat::resolve(settings.recording_format);
        egui::ComboBox::from_id_salt("settings_recording_format")
            .width(160.0)
            .selected_text(current.label())
            .show_ui(ui, |ui| {
                for &format in formats {
                    if ui
                        .selectable_label(format == current, format.label())
                        .clicked()
                    {
                        settings.recording_format = Some(format);
                        changed = true;
                    }
                }
            });
    });
    if settings
        .recording_format
        .is_some_and(|f| !formats.contains(&f))
    {
        ui.weak(t!("settings.recording_format_missing"));
    }

    ui.add_space(8.0);
    ui.label(t!("settings.recording_dir"));
    let mut pick = false;
    if ui
        .radio(
            settings.recording_dir.is_none(),
            t!("settings.recording_dir_project"),
        )
        .clicked()
        && settings.recording_dir.is_some()
    {
        settings.recording_dir = None;
        changed = true;
    }
    ui.horizontal(|ui| {
        // Choosing "another folder" is choosing which one.
        pick |= ui
            .radio(
                settings.recording_dir.is_some(),
                t!("settings.recording_dir_other"),
            )
            .clicked();
        if let Some(dir) = &settings.recording_dir {
            ui.monospace(dir.display().to_string());
        }
        pick |= ui.button(t!("settings.recording_dir_choose")).clicked();
    });
    (changed, pick)
}

fn integrations_section(ui: &mut egui::Ui, settings: &mut Settings, forced: bool) -> bool {
    let changed = ui
        .checkbox(&mut settings.mcp_enabled, t!("settings.mcp_enabled"))
        .changed();
    if forced && !settings.mcp_enabled {
        ui.label(egui::RichText::new(t!("settings.mcp_forced")).color(crate::theme::ACCENT));
    }
    ui.add_space(4.0);
    ui.label(egui::RichText::new(t!("settings.mcp_enabled_hint")).weak());
    // Inside an AppImage, `current_exe` is the temporary mount.
    let exe = std::env::var_os("APPIMAGE")
        .map(PathBuf::from)
        .or_else(|| std::env::current_exe().ok())
        .map(|exe| {
            // Linux marks a binary replaced while running.
            let path = exe.display().to_string();
            PathBuf::from(path.strip_suffix(" (deleted)").unwrap_or(&path))
        });
    let command = format!(
        "{} mcp --attach",
        exe.map_or_else(|| "vv-app".into(), |exe| exe.display().to_string())
    );
    ui.add(
        egui::TextEdit::singleline(&mut command.as_str())
            .code_editor()
            .desired_width(f32::INFINITY),
    );
    changed
}

/// Under `Auto` if it is what failed, else under `Off`, where the app
/// moved the setting.
fn warns_under(
    fallback: &crate::hw_decode::Fallback,
    mode: crate::hw_decode::HwDecodeMode,
) -> bool {
    use crate::hw_decode::HwDecodeMode;
    match fallback.mode {
        HwDecodeMode::Auto => mode == HwDecodeMode::Auto,
        _ => mode == HwDecodeMode::Off,
    }
}

fn hw_decode_settings(ui: &mut egui::Ui, settings: &mut Settings) -> bool {
    use crate::hw_decode::HwDecodeMode;
    let mut changed = false;
    ui.strong(t!("settings.hw_decode"));
    for &mode in HwDecodeMode::available() {
        let (label, hint) = match mode {
            HwDecodeMode::Auto => {
                let label = match crate::hw_decode::auto_device() {
                    None => t!("settings.hw_decode_auto").into_owned(),
                    Some(device) => format!(
                        "{} ({})",
                        t!("settings.hw_decode_auto"),
                        device.map_or_else(
                            || t!("settings.hw_decode_auto_cpu").into_owned(),
                            |d| crate::hw_decode::device_label(&d)
                        )
                    ),
                };
                (label.into(), Some(t!("settings.hw_decode_auto_hint")))
            }
            HwDecodeMode::Off => (t!("settings.hw_decode_off"), None),
            HwDecodeMode::Nvdec => (t!("settings.hw_decode_nvdec"), None),
            HwDecodeMode::Vulkan => (
                t!("settings.hw_decode_vulkan"),
                Some(t!("settings.hw_decode_vulkan_hint")),
            ),
        };
        let response = ui.radio_value(&mut settings.hw_decode, mode, label);
        let response = match hint {
            Some(hint) => response.on_hover_text(hint),
            None => response,
        };
        changed |= response.changed();
        if let Some(fallback) = crate::hw_decode::fallback()
            && warns_under(&fallback, mode)
        {
            let devices: Vec<String> = fallback
                .devices
                .iter()
                .map(crate::hw_decode::device_label)
                .collect();
            ui.colored_label(
                egui::Color32::YELLOW,
                t!("settings.hw_decode_failed", devices = devices.join(", ")),
            );
        }
    }
    if crate::hw_decode::has_intel_gpu() == Some(true) {
        changed |= ui
            .checkbox(
                &mut settings.intel_experimental_decode,
                t!("settings.hw_decode_intel_experimental"),
            )
            .on_hover_text(t!("settings.hw_decode_intel_experimental_hint"))
            .changed();
    }
    ui.add_enabled_ui(settings.hw_decode != HwDecodeMode::Off, |ui| {
        ui.horizontal(|ui| {
            ui.label(t!("settings.hw_decode_memory"))
                .on_hover_text(t!("settings.hw_decode_memory_hint"));
            let mut budget_mb = (settings.hw_decode_budget_bytes() / 1_000_000) as u32;
            if ui
                .add(
                    egui::DragValue::new(&mut budget_mb)
                        .range(100..=64000)
                        .suffix(" MB"),
                )
                .on_hover_text(t!("settings.hw_decode_memory_hint"))
                .changed()
            {
                settings.hw_decode_budget_bytes = Some(budget_mb as usize * 1_000_000);
                changed = true;
            }
            if ui
                .add_enabled(
                    settings.hw_decode_budget_bytes.is_some(),
                    egui::Button::new(t!("settings.hw_decode_memory_reset")),
                )
                .clicked()
            {
                settings.hw_decode_budget_bytes = None;
                changed = true;
            }
        });
    });
    changed
}

fn playback_section(ui: &mut egui::Ui, settings: &mut Settings) -> bool {
    let mut changed = false;
    ui.strong(t!("settings.read_ahead"));
    egui::Grid::new("settings_read_ahead")
        .num_columns(2)
        .show(ui, |ui| {
            ui.label(t!("settings.read_ahead_forward"))
                .on_hover_text(t!("settings.read_ahead_forward_hint"));
            changed |= ui
                .add(
                    egui::DragValue::new(&mut settings.lookahead_secs)
                        .range(0.0..=30.0)
                        .speed(0.1)
                        .suffix(" s"),
                )
                .on_hover_text(t!("settings.read_ahead_forward_hint"))
                .changed();
            ui.end_row();

            ui.label(t!("settings.read_ahead_behind"))
                .on_hover_text(t!("settings.read_ahead_behind_hint"));
            changed |= ui
                .add(
                    egui::DragValue::new(&mut settings.behind_secs)
                        .range(0.0..=30.0)
                        .speed(0.1)
                        .suffix(" s"),
                )
                .on_hover_text(t!("settings.read_ahead_behind_hint"))
                .changed();
            ui.end_row();

            ui.label(t!("settings.video_cache"))
                .on_hover_text(t!("settings.video_cache_hint"));
            let mut budget_mb = (settings.cache_budget_bytes / 1_000_000) as u32;
            if ui
                .add(
                    egui::DragValue::new(&mut budget_mb)
                        .range(100..=8000)
                        .suffix(" MB"),
                )
                .on_hover_text(t!("settings.video_cache_hint"))
                .changed()
            {
                settings.cache_budget_bytes = budget_mb as usize * 1_000_000;
                changed = true;
            }
            ui.end_row();

            ui.label(t!("settings.audio_cache"))
                .on_hover_text(t!("settings.audio_cache_hint"));
            let mut budget_mb = (settings.audio_budget_bytes / 1_000_000) as u32;
            if ui
                .add(
                    egui::DragValue::new(&mut budget_mb)
                        .range(crate::settings::AUDIO_BUDGET_MB)
                        .suffix(" MB"),
                )
                .on_hover_text(t!("settings.audio_cache_hint"))
                .changed()
            {
                settings.audio_budget_bytes = budget_mb as usize * 1_000_000;
                changed = true;
            }
            ui.end_row();
        });
    changed |= ui
        .checkbox(
            &mut settings.fast_playback_shown_frames_only,
            t!("settings.fast_playback_shown_frames_only"),
        )
        .on_hover_text(t!("settings.fast_playback_shown_frames_only_hint"))
        .changed();
    changed |= ui
        .checkbox(
            &mut settings.keyframes_when_behind,
            t!("settings.keyframes_when_behind"),
        )
        .on_hover_text(t!("settings.keyframes_when_behind_hint"))
        .changed();

    ui.add_space(12.0);
    changed |= hw_decode_settings(ui, settings);

    ui.add_space(12.0);
    ui.strong(t!("settings.proxy"));
    changed |= ui
        .checkbox(&mut settings.proxy_enabled, t!("menu.use_proxy"))
        .on_hover_text(t!("menu.use_proxy_hint"))
        .changed();
    ui.add_enabled_ui(settings.proxy_enabled, |ui| {
        ui.label(t!("settings.proxy_quality"));
        for quality in ProxyQuality::ALL {
            let (label, hint) = match quality {
                ProxyQuality::Low => (
                    t!("settings.proxy_quality_low"),
                    t!("settings.proxy_quality_low_hint"),
                ),
                ProxyQuality::Medium => (
                    t!("settings.proxy_quality_medium"),
                    t!("settings.proxy_quality_medium_hint"),
                ),
                ProxyQuality::High => (
                    t!("settings.proxy_quality_high"),
                    t!("settings.proxy_quality_high_hint"),
                ),
            };
            let text = format!("{label} ({} px)", quality.max_width());
            changed |= ui
                .radio_value(&mut settings.proxy_quality, quality, text)
                .on_hover_text(hint)
                .changed();
        }
        ui.label(egui::RichText::new(t!("settings.proxy_quality_note")).weak());
    });
    changed
}

#[cfg(test)]
#[path = "tests/settings_dialog.rs"]
mod tests;
