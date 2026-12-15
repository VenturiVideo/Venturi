use egui::{Context, Event, Id, Key, Modifiers, RawInput, Rect, Ui, ViewportClass, ViewportId};
use rust_i18n::t;
use serde::{Deserialize, Serialize};

const INPUT_PANELS: [&str; 8] = [
    "audio_mixer",
    "color_window",
    "keyframe_editor",
    "media_pool",
    "effects",
    "properties",
    "timeline",
    "viewer",
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Placement {
    pub detached: bool,
    pub size: [f32; 2],
}

impl Placement {
    fn size(self, default: [f32; 2]) -> [f32; 2] {
        if self
            .size
            .iter()
            .all(|n| n.is_finite() && *n >= 160.0 && *n <= 8192.0)
        {
            self.size
        } else {
            default
        }
    }
}

#[derive(Clone, Default)]
struct Forwarded {
    events: Vec<Event>,
    keys: Vec<Key>,
    modifiers: Modifiers,
    source: Option<&'static str>,
}

#[derive(Clone)]
pub(crate) struct PanelDrop {
    pub panel: &'static str,
    pub pointer: Option<egui::Pos2>,
    pub files: Vec<egui::DroppedFileHandle>,
}

pub(crate) fn take_drops(ctx: &Context) -> Vec<PanelDrop> {
    ctx.data_mut(|d| d.remove_temp::<Vec<PanelDrop>>(Id::new("panel-file-drops")))
        .unwrap_or_default()
}

fn record_input(ui: &Ui, id: &'static str) {
    let ctx = ui.ctx();
    let frame = ctx.cumulative_frame_nr();
    let drops = ui.input(|i| i.raw.dropped_files.clone());
    let drop_frame = Id::new(("panel-drop-frame", id));
    if !drops.is_empty() && ctx.data(|d| d.get_temp::<u64>(drop_frame)) != Some(frame) {
        let pointer = ui.input(|i| i.pointer.latest_pos());
        ctx.data_mut(|d| {
            let key = Id::new("panel-file-drops");
            let mut queued = d.remove_temp::<Vec<PanelDrop>>(key).unwrap_or_default();
            queued.push(PanelDrop {
                panel: id,
                pointer,
                files: drops,
            });
            d.insert_temp(key, queued);
            d.insert_temp(drop_frame, frame);
        });
        ctx.request_repaint();
    }
    let held = ui.input(|i| i.pointer.any_down()) || egui::Popup::is_any_open(ctx);
    ctx.data_mut(|d| d.insert_temp(Id::new(("panel-held", id)), held));
    if !ui.input(|i| i.focused) {
        return;
    }
    if ctx.data(|d| d.get_temp::<u64>(Id::new(("panel-forwarded-frame", id)))) == Some(frame) {
        return;
    }
    let typing = ctx.egui_wants_keyboard_input() || egui::Popup::is_any_open(ctx);
    let forwarded = ui.input(|input| Forwarded {
        events: if typing {
            Vec::new()
        } else {
            input
                .events
                .iter()
                .filter(|event| {
                    matches!(
                        event,
                        Event::Key { .. } | Event::Copy | Event::Cut | Event::Paste(_)
                    )
                })
                .cloned()
                .collect()
        },
        keys: if typing {
            Vec::new()
        } else {
            input.keys_down.iter().copied().collect()
        },
        modifiers: input.modifiers,
        source: Some(id),
    });
    ctx.data_mut(|d| {
        d.insert_temp(Id::new("panel-forwarded"), forwarded);
        d.insert_temp(Id::new(("panel-forwarded-frame", id)), frame);
    });
    if ui.input(|i| !i.keys_down.is_empty()) {
        ctx.request_repaint();
    }
}

pub(crate) fn forward_to_root(ctx: &Context, raw: &mut RawInput) -> (bool, Option<&'static str>) {
    if raw.viewport_id != ViewportId::ROOT {
        return (false, None);
    }
    let forwarded = ctx
        .data_mut(|d| d.remove_temp::<Forwarded>(Id::new("panel-forwarded")))
        .unwrap_or_default();
    let previous = ctx
        .data(|d| d.get_temp::<Vec<Key>>(Id::new("panel-forwarded-keys")))
        .unwrap_or_default();
    for key in &previous {
        if !forwarded.keys.contains(key)
            && !raw
                .events
                .iter()
                .any(|e| matches!(e,Event::Key{key:k,pressed:true,..} if k==key))
        {
            raw.events.push(Event::Key {
                key: *key,
                physical_key: None,
                pressed: false,
                repeat: false,
                modifiers: forwarded.modifiers,
            });
        }
    }
    if forwarded.source.is_some() {
        ctx.memory_mut(|m| m.stop_text_input());
        raw.focused = true;
        raw.events
            .push(Event::ModifiersChanged(forwarded.modifiers));
        for key in &forwarded.keys {
            if !previous.contains(key)
                && !forwarded
                    .events
                    .iter()
                    .any(|e| matches!(e,Event::Key{key:k,pressed:true,..} if k==key))
            {
                raw.events.push(Event::Key {
                    key: *key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: forwarded.modifiers,
                });
            }
        }
        raw.events.extend(forwarded.events);
    }
    let previous_source = ctx
        .data(|d| d.get_temp::<bool>(Id::new("panel-forwarded-active")))
        .unwrap_or(false);
    let active = forwarded.source.is_some() || previous_source || !previous.is_empty();
    if forwarded.source.is_none() && previous_source && !raw.focused {
        raw.events.push(Event::ModifiersChanged(Modifiers::NONE));
    }
    ctx.data_mut(|d| {
        d.insert_temp(Id::new("panel-forwarded-keys"), forwarded.keys);
        d.insert_temp(
            Id::new("panel-forwarded-active"),
            forwarded.source.is_some(),
        );
    });
    (active, forwarded.source)
}

pub(crate) fn interaction_held(ctx: &Context) -> bool {
    INPUT_PANELS.into_iter().any(|id| {
        ctx.data(|d| {
            d.get_temp::<bool>(Id::new(("panel-held", id)))
                .unwrap_or(false)
        })
    })
}

pub(crate) fn begin_frame(ctx: &Context) {
    ctx.data_mut(|d| {
        for id in INPUT_PANELS {
            d.insert_temp(Id::new(("panel-held", id)), false);
        }
    });
}

pub(crate) fn show(
    ctx: &Context,
    id: &'static str,
    title: &str,
    default_size: [f32; 2],
    open: &mut bool,
    placement: &mut Placement,
    mut contents: impl FnMut(&mut Ui),
) -> Option<Rect> {
    if !*open {
        return None;
    }
    if placement.detached && !ctx.embed_viewports() {
        show_native(ctx, id, title, default_size, open, placement, contents)
    } else {
        placement.detached = false;
        egui::Window::new(title)
            .id(Id::new(id))
            .open(open)
            .default_size(placement.size(default_size))
            .show(ctx, |ui| {
                detach_button(ui, placement);
                contents(ui);
            })
            .map(|window| window.response.rect)
    }
}

pub(crate) fn detach_button(ui: &mut Ui, placement: &mut Placement) {
    if !ui.ctx().embed_viewports() && ui.small_button(t!("panels.detach")).clicked() {
        placement.detached = true;
        ui.ctx().request_repaint();
    }
}

pub(crate) fn show_native(
    ctx: &Context,
    id: &'static str,
    title: &str,
    default_size: [f32; 2],
    open: &mut bool,
    placement: &mut Placement,
    mut contents: impl FnMut(&mut Ui),
) -> Option<Rect> {
    if !*open || !placement.detached || ctx.embed_viewports() {
        placement.detached = false;
        return None;
    }
    let size = placement.size(default_size);
    let viewport = ViewportId::from_hash_of(("detached-panel", id));
    let rect = ctx.show_viewport_immediate(
        viewport,
        egui::ViewportBuilder::default()
            .with_title(title)
            .with_inner_size(size)
            .with_min_inner_size([240.0, 160.0]),
        |ui, class| {
            if class == ViewportClass::EmbeddedWindow {
                placement.detached = false;
            }
            if ui.input(|i| i.viewport().close_requested()) {
                *open = false;
                ui.ctx().request_repaint();
                return ui.max_rect();
            }
            egui::CentralPanel::default().show(ui, |ui| {
                if ui.button(t!("panels.reattach")).clicked() {
                    placement.detached = false;
                    ui.ctx().request_repaint();
                }
                ui.separator();
                contents(ui);
                record_input(ui, id);
            });
            if let Some(rect) = ui.input(|i| i.viewport().inner_rect) {
                placement.size = [rect.width(), rect.height()];
            }
            ui.max_rect()
        },
    );
    Some(rect)
}

#[derive(Clone, Copy)]
pub(crate) enum Dock {
    Right(f32),
    Bottom(f32),
    Central,
}

pub(crate) struct DockedPanel<'a> {
    pub id: &'static str,
    pub title: &'a str,
    pub size: [f32; 2],
    pub dock: Dock,
}

pub(crate) fn docked(
    ui: &mut Ui,
    panel: DockedPanel<'_>,
    open: &mut bool,
    placement: &mut Placement,
    mut contents: impl FnMut(&mut Ui),
) -> Option<Rect> {
    let ctx = ui.ctx().clone();
    if placement.detached && !ctx.embed_viewports() {
        if matches!(panel.dock, Dock::Central) {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.label(t!("panels.detached", panel = panel.title));
                if ui.button(t!("panels.reattach")).clicked() {
                    placement.detached = false;
                    ctx.request_repaint();
                }
            });
        }
        show_native(
            &ctx,
            panel.id,
            panel.title,
            panel.size,
            open,
            placement,
            contents,
        )
    } else {
        placement.detached = false;
        let mut draw = |ui: &mut Ui| {
            detach_button(ui, placement);
            contents(ui);
        };
        Some(match panel.dock {
            Dock::Right(width) => {
                egui::Panel::right(panel.id)
                    .resizable(true)
                    .default_size(width)
                    .show(ui, &mut draw)
                    .response
                    .rect
            }
            Dock::Bottom(height) => {
                egui::Panel::bottom(panel.id)
                    .resizable(true)
                    .default_size(height)
                    .show(ui, &mut draw)
                    .response
                    .rect
            }
            Dock::Central => {
                egui::CentralPanel::default()
                    .show(ui, &mut draw)
                    .response
                    .rect
            }
        })
    }
}

pub(crate) fn fullscreen(ctx: &Context, id: &'static str, fullscreen: bool) {
    let key = Id::new(("panel-fullscreen", id));
    if ctx.data(|d| d.get_temp::<bool>(key)) != Some(fullscreen) {
        ctx.send_viewport_cmd_to(
            ViewportId::from_hash_of(("detached-panel", id)),
            egui::ViewportCommand::Fullscreen(fullscreen),
        );
        ctx.data_mut(|d| d.insert_temp(key, fullscreen));
    }
}

#[cfg(test)]
#[path = "tests/panel_window.rs"]
mod tests;
