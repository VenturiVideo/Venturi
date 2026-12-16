//! Menu bar and keyboard shortcuts.

use super::*;

const DISCORD_INVITE: &str = "https://discord.gg/3v2xjXFnZv";

impl VenturiApp {
    pub(crate) fn handle_shortcuts(&mut self, ui: &mut egui::Ui) {
        // Copy/paste are handled outside `ui.input`: `ctx.copy_text` takes
        // the same lock and would deadlock inside it.
        let mut clipboard_events: Vec<egui::Event> = Vec::new();
        let mut arrow_input = (None, 0.0);
        let mut set_fullscreen = None;
        // Keys typed into a text field (e.g. the title) are not shortcuts:
        // "T" would cut the clips, Backspace would delete them.
        // The transcript is read-only text: it keeps only the keys that
        // move and select in it.
        let transcript_text = self.transcript_panel.text_focused;
        let typing = ui.ctx().egui_wants_keyboard_input() && !transcript_text;
        // An open menu owns the keyboard: its letters jump to items.
        let menu_open = egui::Popup::is_any_open(ui.ctx());
        if let Some(timeline_id) = self.timeline_id {
            self.timeline_state
                .drop_locked(&self.session.project.timelines[timeline_id]);
        }
        let capturing_shortcut = self
            .settings_dialog
            .as_ref()
            .is_some_and(|d| d.is_capturing())
            || self
                .preset_dialog
                .as_ref()
                .is_some_and(|d| d.is_capturing())
            || self.library_ui.confirm_delete.is_some();
        let library_tab = self.library_ui.tab == library_ui::PoolTab::Library;
        let keymap = self.settings.keymap.clone();
        let menu_paste = std::mem::take(&mut self.menu_paste_pending);
        let mut open_compound = false;
        let mut exit_compound = false;
        ui.input(|i| {
            arrow_input.1 = i.time;
            // Mouse "back" button, as in a web browser.
            exit_compound = i.pointer.button_pressed(egui::PointerButton::Extra1);
            if capturing_shortcut || menu_open {
                return;
            }
            // Keep plain keys available for typing, including remapped save shortcuts.
            if !typing || i.modifiers.command {
                if keymap.pressed(Action::SaveProject, i) {
                    self.save_requested = true;
                }
                if keymap.pressed(Action::SaveProjectAs, i) {
                    self.save_project_as();
                }
            }
            if typing {
                return;
            }
            let pressed = |action| keymap.pressed(action, i);
            arrow_input.0 = match (
                keymap.down(Action::StepBackward, i) && !transcript_text,
                keymap.down(Action::StepForward, i) && !transcript_text,
            ) {
                (true, false) => Some(-1),
                (false, true) => Some(1),
                _ => None,
            };
            // Del in the transcript never reaches the clips, even with
            // nothing selected there.
            let delete = pressed(Action::Delete) || pressed(Action::RippleDelete);
            if delete && transcript_text {
                self.cut_transcript_selection();
            } else if pressed(Action::Delete) {
                // The panel that got the last click decides who deletes:
                // keyframe editor, media pool or timeline.
                if self.keyframe_editor.owns_delete() {
                    self.delete_selected_keyframes();
                } else if self.media_pool_state.focused && library_tab {
                    self.delete_selected_library_assets();
                } else if self.media_pool_state.focused {
                    self.delete_selected_media();
                } else {
                    self.delete_selected();
                }
            }
            if pressed(Action::RippleDelete) && !transcript_text {
                self.ripple_delete_selected();
            }
            if pressed(Action::Split) {
                self.split_at_playhead();
            }
            if pressed(Action::SplitAll) {
                self.split_all_at_playhead();
            }
            if pressed(Action::SelectTool) {
                self.timeline_state.tool = timeline_ui::TimelineTool::Select;
            }
            // Enter also ends the mask being drawn in the viewer.
            open_compound = pressed(Action::OpenCompound) && !self.mask_overlay.drawing;
            exit_compound |= pressed(Action::ExitCompound);
            if pressed(Action::SlipTool) {
                self.timeline_state.tool = timeline_ui::TimelineTool::Slip;
            }
            if pressed(Action::RazorTool) {
                self.timeline_state.tool = timeline_ui::TimelineTool::Razor;
            }
            if pressed(Action::ToggleDisabled) {
                self.toggle_disabled_selected();
            }
            if pressed(Action::RetimeControls) {
                self.toggle_retime_controls();
            }
            if pressed(Action::Undo) {
                self.undo();
            }
            if pressed(Action::Redo) {
                self.redo();
            }
            if pressed(Action::TogglePlayback) {
                self.toggle_playback();
            }
            if pressed(Action::MarkIn) {
                self.mark_at_playhead(true);
            }
            if pressed(Action::MarkOut) {
                self.mark_at_playhead(false);
            }
            if pressed(Action::ClearIn) {
                self.clear_in_point();
            }
            if pressed(Action::ClearOut) {
                self.clear_out_point();
            }
            if pressed(Action::ClearInOut) {
                self.clear_in_and_out();
            }
            if pressed(Action::FastPlayback) {
                self.handle_fast_playback_key();
            }
            // "k" held turns "j" / "l" into frame steps, repeating with the key.
            let k_held = keymap.down(Action::ShuttlePause, i);
            // The modifiers of a "k" bound with one (Shift+K) are held too:
            // the step keys are matched by key alone then.
            let step_pressed = |action| {
                keymap
                    .shortcuts(action)
                    .iter()
                    .any(|s| i.key_pressed(s.key))
            };
            if k_held {
                if step_pressed(Action::ShuttleReverse) {
                    self.step_frames(-1);
                }
                if step_pressed(Action::ShuttleForward) {
                    self.step_frames(1);
                }
            } else {
                if pressed(Action::ShuttleReverse) {
                    self.handle_shuttle(false);
                }
                if pressed(Action::ShuttleForward) {
                    self.handle_shuttle(true);
                }
            }
            if pressed(Action::ShuttlePause) {
                self.handle_pause_key();
            }
            if pressed(Action::SelectAll) && !transcript_text {
                // Same rule as Del: the panel with the last click
                // decides what Ctrl+A selects.
                if self.media_pool_state.focused && library_tab {
                    self.select_all_library_assets();
                } else if self.media_pool_state.focused {
                    self.select_all_media();
                } else {
                    self.select_all_clips();
                }
            }
            if pressed(Action::Rename) && self.media_pool_state.focused {
                if library_tab {
                    self.rename_selected_library_item();
                } else {
                    self.rename_selected_pool_item();
                }
            }
            if pressed(Action::SelectFromPlayhead) {
                self.select_clips_from_playhead();
            }
            if pressed(Action::ImportMedia) {
                self.import_media_dialog();
            }
            if pressed(Action::NewProject) {
                self.request_project_switch(ProjectSwitch::New);
            }
            if pressed(Action::OpenProject) {
                self.request_project_switch(ProjectSwitch::Open);
            }
            if pressed(Action::Export) {
                self.start_export();
            }
            if pressed(Action::OpenSettings) {
                self.open_settings(settings_dialog::Section::General);
            }
            // Only collected: handled outside here, see above.
            let pasted_text = i
                .events
                .iter()
                .find_map(|e| match e {
                    egui::Event::Paste(text) => Some(text.clone()),
                    _ => None,
                })
                .unwrap_or_default();
            for (action, event) in [
                (Action::Copy, egui::Event::Copy),
                (Action::Cut, egui::Event::Cut),
                (Action::Paste, egui::Event::Paste(pasted_text)),
            ] {
                let from_menu = menu_paste && matches!(event, egui::Event::Paste(_));
                if (pressed(action) && !transcript_text) || from_menu {
                    clipboard_events.push(event);
                }
            }
            if pressed(Action::PasteAttributes) {
                self.open_paste_attributes_dialog();
            }
            // An action bound later to the same keys wins over the preset.
            if !Action::ALL.into_iter().any(pressed)
                && let Some(id) = self.library.preset_pressed(i)
            {
                self.apply_preset_to_selection(&id);
            }
            if pressed(Action::ZoomIn) {
                self.timeline_state.zoom_in();
            }
            if pressed(Action::ZoomOut) {
                self.timeline_state.zoom_out();
            }
            if pressed(Action::AddMarker) {
                self.add_marker_at_playhead();
            }
            if pressed(Action::ViewerZoomFit) {
                self.viewer_zoom.fit();
            }
            if pressed(Action::ViewerZoomActual)
                && let Some((area, frame_px)) = self.viewer_geometry
            {
                self.viewer_zoom
                    .set_scale(1.0, area, frame_px, i.pixels_per_point);
            }
            // Ctrl+F by default: in the transcript it finds instead.
            if pressed(Action::FullscreenViewer) && self.transcript_panel.focused {
                self.transcript_panel.find_requested = true;
            } else if pressed(Action::FullscreenViewer) {
                set_fullscreen = Some(!self.viewer_fullscreen);
            }
            if self.viewer_fullscreen && i.key_pressed(egui::Key::Escape) {
                set_fullscreen = Some(false);
            }
        });
        // Outside `ui.input`: `send_viewport_cmd` takes the same lock again.
        if let Some(on) = set_fullscreen.take() {
            self.viewer_fullscreen = on;
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::Fullscreen(on));
        }
        // Served by the timeline panel, where the double click and the
        // breadcrumb are: there playback follows the jumping playhead. Plain
        // assignments, so a request not served this frame does not fire later.
        let pool_focused = self.media_pool_state.focused;
        if open_compound && pool_focused {
            if library_tab {
                self.add_selected_library_assets_to_project();
            } else {
                self.open_selected_pool_compound();
            }
        }
        self.timeline_state.open_selected_compound = open_compound && !pool_focused;
        self.exit_compound_requested = exit_compound;
        self.handle_clipboard_events(ui, &clipboard_events);
        if self.step_playhead_with_arrows(arrow_input.0, arrow_input.1) {
            ui.ctx().request_repaint();
        }
    }

    /// Requests a normal close of the application's root viewport via `ctx`.
    ///
    /// The window close lifecycle remains responsible for saving session state
    /// and handling any unsaved changes.
    fn request_exit(&self, ctx: &egui::Context) {
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    /// Draws the File menu's Exit item and requests a normal viewport close.
    fn show_exit_menu_item(&self, ui: &mut egui::Ui) -> egui::Response {
        let response = ui.button(t!("menu.exit"));
        if response.clicked() {
            self.request_exit(ui.ctx());
            ui.close();
        }
        response
    }

    /// Displays the top menu bar in `ui` and dispatches selected menu actions.
    pub(crate) fn show_menu_bar(&mut self, ui: &mut egui::Ui) {
        let keymap = self.settings.keymap.clone();
        let mut set_fullscreen = None;
        egui::Panel::top("menu_bar").show(ui, |ui| {
            egui::MenuBar::new().ui(ui, |ui| {
                let mut bar_menus = Vec::new();
                let export_disabled = self.timeline_id.is_none()
                    || self.export.is_some()
                    || self.export_dialog.is_some();

                bar_menus.push(
                    ui.menu_button(t!("menu.file"), |ui| {
                        if ui
                            .button(keymap.menu_label(&t!("menu.new_project"), Action::NewProject))
                            .clicked()
                        {
                            self.request_project_switch(ProjectSwitch::New);
                            ui.close();
                        }
                        if ui
                            .button(
                                keymap.menu_label(&t!("menu.open_project"), Action::OpenProject),
                            )
                            .clicked()
                        {
                            self.request_project_switch(ProjectSwitch::Open);
                            ui.close();
                        }
                        self.recent_projects_menu(ui);
                        if ui
                            .button(keymap.menu_label(&t!("menu.save"), Action::SaveProject))
                            .clicked()
                        {
                            self.save_project();
                            ui.close();
                        }
                        if ui
                            .button(keymap.menu_label(&t!("menu.save_as"), Action::SaveProjectAs))
                            .clicked()
                        {
                            self.save_project_as();
                            ui.close();
                        }
                        ui.separator();
                        if ui
                            .button(
                                keymap.menu_label(&t!("menu.import_media"), Action::ImportMedia),
                            )
                            .clicked()
                        {
                            self.import_media_dialog();
                            ui.close();
                        }
                        if ui
                            .button(t!("menu.import_otio"))
                            .on_hover_text(t!("menu.import_otio_hint"))
                            .clicked()
                        {
                            self.import_otio_dialog();
                            ui.close();
                        }
                        ui.separator();
                        if ui
                            .add_enabled(
                                !export_disabled,
                                egui::Button::new(
                                    keymap.menu_label(&t!("menu.export"), Action::Export),
                                ),
                            )
                            .on_hover_text(t!("menu.export_hint"))
                            .clicked()
                        {
                            self.start_export();
                            ui.close();
                        }
                        if ui
                            .add_enabled(
                                self.timeline_id.is_some(),
                                egui::Button::new(t!("menu.export_otio")),
                            )
                            .on_hover_text(t!("menu.export_otio_hint"))
                            .clicked()
                        {
                            self.export_otio_dialog();
                            ui.close();
                        }
                        ui.separator();
                        if ui
                            .button(keymap.menu_label(&t!("menu.settings"), Action::OpenSettings))
                            .clicked()
                        {
                            self.open_settings(settings_dialog::Section::General);
                            ui.close();
                        }
                        ui.separator();
                        self.show_exit_menu_item(ui);
                    })
                    .response,
                );

                bar_menus.push(
                    ui.menu_button(t!("menu.edit"), |ui| {
                        if ui
                            .button(keymap.menu_label(&t!("menu.undo"), Action::Undo))
                            .clicked()
                        {
                            self.undo();
                            ui.close();
                        }
                        if ui
                            .button(keymap.menu_label(&t!("menu.redo"), Action::Redo))
                            .clicked()
                        {
                            self.redo();
                            ui.close();
                        }
                        self.undo_history_menu(ui);
                        ui.separator();
                        if ui
                            .add_enabled(
                                !self.timeline_state.selected.is_empty(),
                                egui::Button::new(
                                    keymap.menu_label(&t!("menu.copy"), Action::Copy),
                                ),
                            )
                            .clicked()
                        {
                            // Also writes the placeholder to the system clipboard, see
                            // `handle_clipboard_events`.
                            self.handle_clipboard_events(ui, &[egui::Event::Copy]);
                            ui.close();
                        }
                        if ui
                            .add_enabled(
                                !self.timeline_state.selected.is_empty(),
                                egui::Button::new(keymap.menu_label(&t!("menu.cut"), Action::Cut)),
                            )
                            .clicked()
                        {
                            self.handle_clipboard_events(ui, &[egui::Event::Cut]);
                            ui.close();
                        }
                        if ui
                            .button(keymap.menu_label(&t!("menu.paste"), Action::Paste))
                            .on_hover_text(t!("menu.paste_hint"))
                            .clicked()
                        {
                            // Another instance may have copied: only the
                            // system clipboard knows.
                            self.menu_paste_pending = true;
                            ui.ctx()
                                .send_viewport_cmd(egui::ViewportCommand::RequestPaste);
                            ui.ctx().request_repaint();
                            ui.close();
                        }
                        if ui
                            .add_enabled(
                                !self.timeline_state.clipboard.is_empty()
                                    && !self.timeline_state.selected.is_empty(),
                                egui::Button::new(keymap.menu_label(
                                    &t!("menu.paste_attributes"),
                                    Action::PasteAttributes,
                                )),
                            )
                            .on_hover_text(t!("menu.paste_attributes_hint"))
                            .clicked()
                        {
                            self.open_paste_attributes_dialog();
                            ui.close();
                        }
                        if ui
                            .add_enabled(
                                !self.timeline_state.selected.is_empty(),
                                egui::Button::new(t!("timeline.save_preset")),
                            )
                            .clicked()
                        {
                            let clips: Vec<_> =
                                self.timeline_state.selected.iter().copied().collect();
                            self.open_save_preset_dialog(&clips);
                            ui.close();
                        }
                        ui.separator();
                        if ui
                            .button(keymap.menu_label(&t!("menu.delete"), Action::Delete))
                            .clicked()
                        {
                            self.delete_selected();
                            ui.close();
                        }
                        if ui
                            .button(
                                keymap.menu_label(&t!("menu.ripple_delete"), Action::RippleDelete),
                            )
                            .on_hover_text(t!("menu.ripple_delete_hint"))
                            .clicked()
                        {
                            self.ripple_delete_selected();
                            ui.close();
                        }
                        if ui
                            .button(keymap.menu_label(&t!("menu.split"), Action::Split))
                            .on_hover_text(t!("menu.split_hint"))
                            .clicked()
                        {
                            self.split_at_playhead();
                            ui.close();
                        }
                        if ui
                            .button(keymap.menu_label(&t!("menu.split_all"), Action::SplitAll))
                            .on_hover_text(t!("menu.split_all_hint"))
                            .clicked()
                        {
                            self.split_all_at_playhead();
                            ui.close();
                        }
                    })
                    .response,
                );

                bar_menus.push(
                    ui.menu_button(t!("menu.project"), |ui| {
                        if ui.button(t!("menu.project_settings")).clicked() {
                            self.project_settings_open = true;
                            ui.close();
                        }
                    })
                    .response,
                );

                bar_menus.push(
                    ui.menu_button(t!("menu.timeline"), |ui| {
                        // Checkboxes: they stay open on click, unlike the
                        // action buttons elsewhere in the menus.
                        ui.checkbox(
                            &mut self.selection_follows_playhead,
                            t!("menu.selection_follows_playhead"),
                        )
                        .on_hover_text(t!("menu.selection_follows_playhead_hint"));
                        ui.checkbox(&mut self.scrub_audio, t!("menu.scrub_audio"))
                            .on_hover_text(t!("menu.scrub_audio_hint"));
                        ui.separator();
                        if ui
                            .button(keymap.menu_label(&t!("menu.zoom_in"), Action::ZoomIn))
                            .clicked()
                        {
                            self.timeline_state.zoom_in();
                            ui.close();
                        }
                        if ui
                            .button(keymap.menu_label(&t!("menu.zoom_out"), Action::ZoomOut))
                            .clicked()
                        {
                            self.timeline_state.zoom_out();
                            ui.close();
                        }
                        ui.label(t!("menu.zoom_hint"));
                        ui.separator();
                        if ui
                            .button(keymap.menu_label(
                                &t!("timeline.retime_controls"),
                                Action::RetimeControls,
                            ))
                            .clicked()
                        {
                            self.toggle_retime_controls();
                            ui.close();
                        }
                        if ui
                            .add_enabled(
                                !self.timeline_state.selected.is_empty(),
                                egui::Button::new(t!("timeline.remove_silences")),
                            )
                            .clicked()
                        {
                            self.timeline_state.silence_dialog_requested =
                                Some(self.timeline_state.selected.iter().copied().collect());
                            ui.close();
                        }
                        if ui
                            .add_enabled(
                                self.timeline_id.is_some(),
                                egui::Button::new(
                                    keymap
                                        .menu_label(&t!("timeline.add_marker"), Action::AddMarker),
                                ),
                            )
                            .clicked()
                        {
                            self.add_marker_at_playhead();
                            ui.close();
                        }
                        let (can_mark, marks) = self
                            .mark_target()
                            .map(|target| (target.total > 0, Some(*target.marks)))
                            .unwrap_or((false, None));
                        for (action, is_in) in [(Action::MarkIn, true), (Action::MarkOut, false)] {
                            if ui
                                .add_enabled(
                                    can_mark,
                                    egui::Button::new(keymap.menu_label(&action.label(), action)),
                                )
                                .clicked()
                            {
                                self.mark_at_playhead(is_in);
                                ui.close();
                            }
                        }
                        let has_in = marks.is_some_and(|m| m.mark_in.is_some());
                        let has_out = marks.is_some_and(|m| m.mark_out.is_some());
                        for (action, enabled, clear) in [
                            (
                                Action::ClearIn,
                                has_in,
                                Self::clear_in_point as fn(&mut Self),
                            ),
                            (Action::ClearOut, has_out, Self::clear_out_point),
                            (
                                Action::ClearInOut,
                                has_in || has_out,
                                Self::clear_in_and_out,
                            ),
                        ] {
                            if ui
                                .add_enabled(
                                    enabled,
                                    egui::Button::new(keymap.menu_label(&action.label(), action)),
                                )
                                .clicked()
                            {
                                clear(self);
                                ui.close();
                            }
                        }
                    })
                    .response,
                );

                bar_menus.push(
                    ui.menu_button(t!("menu.playback"), |ui| {
                        if ui
                            .checkbox(&mut self.settings.proxy_enabled, t!("menu.use_proxy"))
                            .on_hover_text(t!("menu.use_proxy_hint"))
                            .changed()
                        {
                            self.apply_proxy_settings();
                            self.persist_settings();
                        }
                        ui.menu_button(t!("menu.preview_resolution"), |ui| {
                            for resolution in crate::settings::PreviewResolution::ALL {
                                let label =
                                    t!(format!("menu.preview_resolution_{}", resolution.id()));
                                if ui
                                    .radio(self.settings.preview_resolution == resolution, label)
                                    .clicked()
                                {
                                    self.settings.preview_resolution = resolution;
                                    self.apply_preview_resolution();
                                    self.persist_settings();
                                    ui.close();
                                }
                            }
                        })
                        .response
                        .on_hover_text(t!("menu.preview_resolution_hint"));
                        if ui.button(t!("menu.playback_settings")).clicked() {
                            self.open_settings(settings_dialog::Section::Playback);
                            ui.close();
                        }
                    })
                    .response,
                );

                bar_menus.push(
                    ui.menu_button(t!("menu.view"), |ui| {
                        ui.checkbox(
                            &mut self.settings.panels.inspector_open,
                            t!("menu.inspector"),
                        );
                        ui.checkbox(&mut self.audiometer_enabled, t!("menu.audiometer"))
                            .on_hover_text(t!("menu.audiometer_hint"));
                        ui.separator();
                        if ui
                            .button(keymap.menu_label(
                                &t!("menu.fullscreen_player"),
                                Action::FullscreenViewer,
                            ))
                            .clicked()
                        {
                            set_fullscreen = Some(true);
                            ui.close();
                        }
                    })
                    .response,
                );

                bar_menus.push(
                    ui.menu_button(t!("menu.help"), |ui| {
                        if ui.button(t!("menu.discord")).clicked() {
                            ui.ctx().open_url(egui::OpenUrl::new_tab(DISCORD_INVITE));
                            ui.close();
                        }
                        ui.separator();
                        if ui.button(t!("menu.about")).clicked() {
                            self.about_open = true;
                            ui.close();
                        }
                    })
                    .response,
                );
                switch_bar_menu_on_hover(ui.ctx(), &bar_menus);
            });
        });

        if let Some(true) = set_fullscreen.take() {
            self.viewer_fullscreen = true;
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::Fullscreen(true));
        }
    }

    pub(crate) fn show_about_dialog(&mut self, ctx: &egui::Context) {
        let icon = self.about_icon(ctx);
        egui::Window::new(t!("about.title"))
            .open(&mut self.about_open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .show(ctx, |ui| {
                ui.vertical_centered(|ui| {
                    if let Some(texture) = &icon {
                        ui.add(egui::Image::new(texture).fit_to_exact_size(egui::vec2(96.0, 96.0)));
                    }
                    ui.heading("Venturi video editor");
                    ui.label(t!("about.version", version = env!("VV_VERSION")));
                    ui.add_space(8.0);
                    ui.label(t!(
                        "about.author",
                        author = "Moreno Razzoli a.k.a. Morrolinux"
                    ));
                });
                ui.add_space(8.0);
                ui.collapsing(t!("about.transcription_model"), |ui| {
                    egui::ScrollArea::vertical()
                        .max_height(260.0)
                        .show(ui, |ui| {
                            ui.label(
                                egui::RichText::new(vv_session::transcript::NOTICE)
                                    .small()
                                    .monospace(),
                            );
                        });
                });
            });
    }

    /// App icon texture, loaded the first time the about box is opened.
    fn about_icon(&mut self, ctx: &egui::Context) -> Option<egui::TextureHandle> {
        if self.about_icon.is_none() {
            let icon = app_icon()?;
            let image = egui::ColorImage::from_rgba_unmultiplied(
                [icon.width as usize, icon.height as usize],
                &icon.rgba,
            );
            self.about_icon =
                Some(ctx.load_texture("app_icon", image, egui::TextureOptions::LINEAR));
        }
        self.about_icon.clone()
    }

    fn recent_projects_menu(&mut self, ui: &mut egui::Ui) {
        let recent = self.settings.recent_projects.clone();
        let mut chosen = None;
        ui.add_enabled_ui(!recent.is_empty(), |ui| {
            ui.menu_button(t!("menu.recent_projects"), |ui| {
                menu_list::menu_list(ui, |ui, type_ahead| {
                    for path in &recent {
                        let label = path
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| path.display().to_string());
                        let response = ui.button(&label).on_hover_text(path.display().to_string());
                        type_ahead.item(&response, &label);
                        if response.clicked() {
                            chosen = Some(path.clone());
                        }
                    }
                });
            });
        });
        if let Some(path) = chosen {
            self.request_project_switch(ProjectSwitch::OpenPath(path));
            ui.close();
        }
    }

    pub(crate) fn show_project_settings(&mut self, ctx: &egui::Context) {
        use vv_core::ProcessingPrecision::{High, Standard};
        let current = self.session.project.precision;
        let float_work = self.compositor.float_work_supported();
        let mut chosen = None;
        egui::Window::new(t!("project.settings_title"))
            .open(&mut self.project_settings_open)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                ui.label(egui::RichText::new(t!("project.precision")).strong());
                ui.label(egui::RichText::new(t!("project.precision_hint")).weak());
                for (precision, label, hint) in [
                    (
                        High,
                        t!("project.precision_high"),
                        t!("project.precision_high_hint"),
                    ),
                    (
                        Standard,
                        t!("project.precision_standard"),
                        t!("project.precision_standard_hint"),
                    ),
                ] {
                    if ui
                        .radio(precision == current, label)
                        .on_hover_text(hint)
                        .clicked()
                        && precision != current
                    {
                        chosen = Some(precision);
                    }
                }
                if !float_work {
                    ui.colored_label(
                        ui.visuals().warn_fg_color,
                        t!("project.precision_unsupported"),
                    );
                }
            });
        if let Some(precision) = chosen {
            self.session
                .apply(Box::new(vv_core::SetProcessingPrecision::new(precision)));
        }
    }

    /// As in Blender: newest first, the dot on the current state and one
    /// click to jump to any point, forwards or backwards.
    fn undo_history_menu(&mut self, ui: &mut egui::Ui) {
        let labels: Vec<vv_core::CommandLabel> = self.session.history.labels().collect();
        let current = self.session.history.position();
        let mut jump = None;
        ui.add_enabled_ui(!labels.is_empty(), |ui| {
            ui.menu_button(t!("menu.undo_history"), |ui| {
                menu_list::menu_list(ui, |ui, type_ahead| {
                    for position in (0..=labels.len()).rev() {
                        let text = match position {
                            0 => t!("history.original"),
                            _ => command_label(labels[position - 1]),
                        };
                        let response = ui.radio(position == current, text.as_ref());
                        type_ahead.item(&response, &text);
                        if response.clicked() {
                            jump = Some(position);
                        }
                    }
                });
            });
        });
        if let Some(position) = jump {
            self.go_to_history(position);
            ui.close();
        }
    }
}

fn command_label(label: vv_core::CommandLabel) -> std::borrow::Cow<'static, str> {
    use vv_core::CommandLabel as L;
    match label {
        L::AddTrack => t!("history.add_track"),
        L::RemoveTrack => t!("history.remove_track"),
        L::MuteTrack => t!("history.mute_track"),
        L::SoloTrack => t!("history.solo_track"),
        L::LockTrack => t!("history.lock_track"),
        L::ToggleClipsDisabled => t!("history.toggle_clips_disabled"),
        L::InsertClips => t!("history.insert_clips"),
        L::PasteClips => t!("history.paste_clips"),
        L::PasteMedia => t!("history.paste_media"),
        L::DuplicateClips => t!("history.duplicate_clips"),
        L::DeleteClips => t!("history.delete_clips"),
        L::RippleDelete => t!("history.ripple_delete"),
        L::MoveClips => t!("history.move_clips"),
        L::TrimClips => t!("history.trim_clips"),
        L::SlipClips => t!("history.slip_clips"),
        L::UnlinkClips => t!("history.unlink_clips"),
        L::LinkClips => t!("history.link_clips"),
        L::SplitClips => t!("history.split_clips"),
        L::Fade => t!("history.fade"),
        L::Transform => t!("history.transform"),
        L::Flip => t!("history.flip"),
        L::Gain => t!("history.gain"),
        L::ResetGain => t!("history.reset_gain"),
        L::ArmTrack => t!("history.arm_track"),
        L::RecordVoiceover => t!("history.record_voiceover"),
        L::MixerGain => t!("history.mixer_gain"),
        L::MixerPan => t!("history.mixer_pan"),
        L::AddAudioEffect => t!("history.add_audio_effect"),
        L::RemoveAudioEffect => t!("history.remove_audio_effect"),
        L::MoveAudioEffect => t!("history.move_audio_effect"),
        L::EditAudioEffect => t!("history.edit_audio_effect"),
        L::ToggleAudioEffect => t!("history.toggle_audio_effect"),
        L::ApplyAudioChain => t!("history.apply_audio_chain"),
        L::Title => t!("history.title"),
        L::ResetTransform => t!("history.reset_transform"),
        L::ClipColor => t!("history.clip_color"),
        L::ClipDisplayColor => t!("history.clip_display_color"),
        L::SetKeyframe => t!("history.set_keyframe"),
        L::RemoveKeyframe => t!("history.remove_keyframe"),
        L::RemoveMedia => t!("history.remove_media"),
        L::RelinkMedia => t!("history.relink_media"),
        L::Filters => t!("history.filters"),
        L::Masks => t!("history.masks"),
        L::BlendMode => t!("history.blend_mode"),
        L::Matte => t!("history.matte"),
        L::Transition => t!("history.transition"),
        L::MakeCompoundClip => t!("history.make_compound_clip"),
        L::MoveKeyframes => t!("history.move_keyframes"),
        L::SetInterpolation => t!("history.set_interpolation"),
        L::PasteAttributes => t!("history.paste_attributes"),
        L::ApplyPreset => t!("history.apply_preset"),
        L::ClipSpeed => t!("history.clip_speed"),
        L::FreezeFrame => t!("history.freeze_frame"),
        L::RemoveSilences => t!("history.remove_silences"),
        L::CutWords => t!("history.cut_words"),
        L::AddMarker => t!("history.add_marker"),
        L::EditMarker => t!("history.edit_marker"),
        L::MoveMarker => t!("history.move_marker"),
        L::DeleteMarker => t!("history.delete_marker"),
        L::ImportMedia => t!("history.import_media"),
        L::ImportOtio => t!("history.import_otio"),
        L::NewTimeline => t!("history.new_timeline"),
        L::DuplicateTimeline => t!("history.duplicate_timeline"),
        L::RenameTimeline => t!("history.rename_timeline"),
        L::NewFolder => t!("history.new_folder"),
        L::RenameFolder => t!("history.rename_folder"),
        L::MoveToFolder => t!("history.move_to_folder"),
        L::DeleteFolder => t!("history.delete_folder"),
        L::ProcessingPrecision => t!("history.processing_precision"),
    }
}

/// egui's `MenuBar` only opens menus on click; once one is open, hovering
/// another bar entry should switch to it like in native menu bars.
fn switch_bar_menu_on_hover(ctx: &egui::Context, bar_menus: &[egui::Response]) {
    let popup_id = egui::Popup::default_response_id;
    if !bar_menus
        .iter()
        .any(|r| egui::Popup::is_id_open(ctx, popup_id(r)))
    {
        return;
    }
    if let Some(hovered) = bar_menus
        .iter()
        .find(|r| r.hovered() && !egui::Popup::is_id_open(ctx, popup_id(r)))
    {
        egui::Popup::open_id(ctx, popup_id(hovered));
        ctx.request_repaint();
    }
}

#[cfg(test)]
#[path = "tests/app_menu.rs"]
mod tests;
