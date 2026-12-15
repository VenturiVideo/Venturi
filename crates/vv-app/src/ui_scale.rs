//! eframe persists the interface scale with egui's memory.

const SCALE_RANGE: std::ops::RangeInclusive<f32> = 0.2..=5.0;
const PRESETS: [u32; 5] = [75, 100, 125, 150, 200];

pub(crate) fn configure(ctx: &egui::Context) {
    // Ctrl/Cmd +/- belongs to the timeline.
    ctx.options_mut(|options| {
        options.zoom_with_keyboard = false;
        if !options.zoom_factor.is_finite() || options.zoom_factor <= 0.0 {
            // The first input frame cannot be rescaled from an invalid factor.
            options.zoom_factor = 1.0;
        }
    });
    ctx.set_zoom_factor(
        ctx.zoom_factor()
            .clamp(*SCALE_RANGE.start(), *SCALE_RANGE.end()),
    );
}

fn drag_id() -> egui::Id {
    egui::Id::new("settings.ui_scale_drag")
}

fn take_drag(ctx: &egui::Context) -> Option<(egui::Id, f32)> {
    ctx.data_mut(|data| {
        data.remove_temp::<Option<(egui::Id, f32)>>(drag_id())
            .flatten()
    })
}

pub(crate) fn reset(ctx: &egui::Context) {
    if let Some((id, _)) = take_drag(ctx)
        && ctx.is_being_dragged(id)
    {
        ctx.stop_dragging();
    }
    ctx.set_zoom_factor(1.0);
}

pub(crate) fn show(ui: &mut egui::Ui) {
    let drag = take_drag(ui.ctx());
    let mut percent = drag
        .map(|(_, percent)| percent)
        .unwrap_or_else(|| ui.ctx().zoom_factor() * 100.0);
    let mut changed = false;
    ui.horizontal_wrapped(|ui| {
        ui.label(t!("settings.ui_scale"));
        let response = ui.add(
            egui::DragValue::new(&mut percent)
                .update_while_editing(false)
                .range(*SCALE_RANGE.start() * 100.0..=*SCALE_RANGE.end() * 100.0)
                .speed(1.0)
                .suffix("%"),
        );
        // Changing zoom mid-drag changes the pointer's coordinate system.
        if response.dragged() {
            ui.data_mut(|data| data.insert_temp(drag_id(), Some((response.id, percent))));
        } else {
            changed = response.changed() || (drag.is_some() && response.drag_stopped());
        }
    });
    ui.horizontal_wrapped(|ui| {
        for preset in PRESETS {
            if ui
                .selectable_label((percent - preset as f32).abs() < 0.01, format!("{preset}%"))
                .clicked()
            {
                percent = preset as f32;
                changed = true;
            }
        }
    });
    if ui.button(t!("settings.ui_scale_reset")).clicked() {
        percent = 100.0;
        changed = true;
    }
    ui.label(t!("settings.ui_scale_hint"));
    if changed {
        ui.ctx().set_zoom_factor(percent / 100.0);
    }
}

#[cfg(test)]
#[path = "tests/ui_scale.rs"]
mod tests;
