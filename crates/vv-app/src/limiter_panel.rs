//! Settings of the limiter: how much it is turning down now, ceiling and
//! release.

use vv_audio::dynamics::BandActivity;
use vv_core::{AudioEffectKind, Limiter};

use crate::compressor_panel::{KnobScale, param_knob};

const METER_SIZE: egui::Vec2 = egui::vec2(14.0, 96.0);
const METER_RANGE_DB: f32 = 12.0;

pub(crate) fn show(
    ui: &mut egui::Ui,
    params: &Limiter,
    activity: &BandActivity,
) -> Option<AudioEffectKind> {
    let mut params = *params;
    let mut changed = false;
    let d = Limiter::DEFAULT;
    ui.horizontal_top(|ui| {
        reduction_meter(ui, activity.reduction_db[0]);
        ui.add_space(8.0);
        changed |= param_knob(
            ui,
            &t!("mixer.limiter_ceiling"),
            &mut params.ceiling_db,
            KnobScale::new(Limiter::CEILING_RANGE_DB, false, d.ceiling_db),
            (0.05, 1, " dBTP"),
        );
        changed |= param_knob(
            ui,
            &t!("mixer.release"),
            &mut params.release_ms,
            KnobScale::new(Limiter::RELEASE_RANGE_MS, true, d.release_ms),
            (1.0, 0, " ms"),
        );
    });
    ui.add_space(4.0);
    ui.small(t!("mixer.limiter_hint"));
    changed.then_some(AudioEffectKind::Limiter(params))
}

/// Gain reduction, growing down from the top.
fn reduction_meter(ui: &mut egui::Ui, reduction_db: f32) {
    ui.vertical_centered(|ui| {
        ui.set_width(METER_SIZE.x + 28.0);
        ui.small(t!("mixer.limiter_reduction"));
        let (rect, _) = ui.allocate_exact_size(METER_SIZE, egui::Sense::hover());
        let painter = ui.painter();
        painter.rect_filled(rect, 1.0, egui::Color32::from_gray(10));
        let depth = rect.height() * (reduction_db / METER_RANGE_DB).clamp(0.0, 1.0);
        if depth > 0.5 {
            let bar = egui::Rect::from_min_max(
                rect.left_top(),
                egui::pos2(rect.right(), rect.top() + depth),
            );
            painter.rect_filled(bar, 0.0, crate::theme::ERROR);
        }
        ui.small(format!("{:.1} dB", -reduction_db.max(0.0)));
    });
}
