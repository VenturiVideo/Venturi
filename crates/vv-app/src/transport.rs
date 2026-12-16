//! Playback bar under the viewer: playhead, in/out markers and play/pause
//! button. It serves both the preview of a media pool item (in/out = the
//! portion to bring onto the timeline) and the timeline (in/out = the
//! portion to export).

use vv_core::FrameIdx;

/// In/out markers: an unset In follows the start of the bar, and an unset Out
/// follows its end when the content duration changes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MarkRange {
    pub mark_in: Option<FrameIdx>,
    /// Exclusive: "o" on frame `p` includes it.
    pub mark_out: Option<FrameIdx>,
}

impl MarkRange {
    /// Effective `(in, out)` within `0..=total`, with `in <= out`.
    pub fn resolve(&self, total: FrameIdx) -> (FrameIdx, FrameIdx) {
        let total = total.max(0);
        let out = self.mark_out.unwrap_or(total).clamp(0, total);
        let mark_in = self.mark_in.unwrap_or(0).clamp(0, out);
        (mark_in, out)
    }

    pub fn set_in(&mut self, frame: FrameIdx, total: FrameIdx) {
        let frame = frame.clamp(0, total.max(0));
        self.mark_in = Some(frame);
        if self.mark_out.is_some_and(|out| out <= frame) {
            self.mark_out = None;
        }
    }

    pub fn set_out(&mut self, frame: FrameIdx, total: FrameIdx) {
        let out = (frame + 1).clamp(0, total.max(0));
        self.mark_out = Some(out);
        if self.mark_in.is_some_and(|mark_in| mark_in >= out) {
            self.mark_in = None;
        }
    }

    pub fn clear_in(&mut self) {
        self.mark_in = None;
    }

    pub fn clear_out(&mut self) {
        self.mark_out = None;
    }

    pub fn clear_all(&mut self) {
        *self = Self::default();
    }

    pub fn is_full(&self, total: FrameIdx) -> bool {
        self.resolve(total) == (0, total.max(0))
    }
}

#[derive(Default)]
pub struct TransportResponse {
    pub seek: Option<FrameIdx>,
    pub toggle_play: bool,
    /// A speed button was pressed: `true` for faster, `false` for slower.
    pub shuttle: Option<bool>,
}

/// What the buttons show of the shuttle.
#[derive(Clone, Copy, Default)]
pub struct ShuttleView {
    /// Signed speed; negative is backwards, 0 is stopped.
    pub level: f64,
    /// 1 right after a single frame step, fading to 0.
    pub flash: f32,
    /// Direction of that step: 1 forward, -1 back.
    pub flash_direction: f32,
}

/// Pulses per second of the playing buttons: faster with the speed.
fn pulse_hz(level: f64) -> f32 {
    1.0 + 0.6 * level.abs().max(1.0).log2() as f32
}

fn multiplier_label(level: f64) -> String {
    format!("{}×", level.abs().round() as u32)
}

const BAR_HEIGHT: f32 = 30.0;
const TRACK_Y: f32 = 12.0;
const SIDE_PADDING: f32 = 10.0;
const PLAY_BUTTON_SIZE: f32 = 26.0;
const SPEED_BUTTON_OFFSET: f32 = 34.0;

/// `total` frames of content; the playhead can sit on `0..total`.
pub fn show_transport(
    ui: &mut egui::Ui,
    total: FrameIdx,
    playhead: FrameIdx,
    marks: (FrameIdx, FrameIdx),
    playing: bool,
    shuttle: ShuttleView,
) -> TransportResponse {
    let mut response = TransportResponse::default();
    let (rect, bar_resp) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), BAR_HEIGHT),
        egui::Sense::click_and_drag(),
    );
    let track = egui::Rect::from_min_max(
        egui::pos2(rect.left() + SIDE_PADDING, rect.top() + TRACK_Y - 2.0),
        egui::pos2(rect.right() - SIDE_PADDING, rect.top() + TRACK_Y + 2.0),
    );
    let span = total.max(1) as f32;
    let x_of =
        |frame: FrameIdx| track.left() + track.width() * (frame as f32 / span).clamp(0.0, 1.0);

    if total > 0
        && let Some(pos) = bar_resp.interact_pointer_pos()
    {
        let frac = ((pos.x - track.left()) / track.width().max(1.0)).clamp(0.0, 1.0);
        let frame = ((frac * span).round() as FrameIdx).min(total - 1);
        if frame != playhead {
            response.seek = Some(frame);
        }
    }

    let painter = ui.painter_at(rect);
    painter.rect_filled(track, 2.0, egui::Color32::from_gray(60));
    let (mark_in, mark_out) = marks;
    let region = egui::Rect::from_min_max(
        egui::pos2(x_of(mark_in), track.top()),
        egui::pos2(x_of(mark_out), track.bottom()),
    );
    painter.rect_filled(region, 2.0, egui::Color32::from_gray(150));

    let marker_color = egui::Color32::from_gray(185);
    for (frame, is_in) in [(mark_in, true), (mark_out, false)] {
        let x = x_of(frame);
        painter.vline(
            x,
            track.top()..=track.bottom() + 6.0,
            egui::Stroke::new(1.0, marker_color),
        );
        // Flag pointing towards the inside of the region.
        let flag_w = if is_in { 7.0 } else { -7.0 };
        let top = track.bottom() + 6.0;
        let mut points = vec![
            egui::pos2(x, top),
            egui::pos2(x + flag_w, top + 3.0),
            egui::pos2(x + flag_w, top + 10.0),
            egui::pos2(x, top + 10.0),
        ];
        // egui's tessellator wants the vertices in clockwise order.
        if !is_in {
            points.reverse();
        }
        painter.add(egui::Shape::convex_polygon(
            points,
            marker_color,
            egui::Stroke::NONE,
        ));
    }

    let playhead_color = crate::theme::PLAYHEAD;
    let px = x_of(playhead);
    painter.vline(
        px,
        rect.top() + 2.0..=track.bottom() + 4.0,
        egui::Stroke::new(2.0, playhead_color),
    );
    painter.rect_filled(
        egui::Rect::from_center_size(egui::pos2(px, rect.top() + 6.0), egui::vec2(10.0, 10.0)),
        2.0,
        playhead_color,
    );

    ui.vertical_centered(|ui| {
        let (button_rect, button_resp) = ui.allocate_exact_size(
            egui::vec2(PLAY_BUTTON_SIZE, PLAY_BUTTON_SIZE),
            egui::Sense::click(),
        );
        let level = shuttle.level;
        // Only the speed buttons pulse, never the play button.
        let fast = !(0.0..=1.0).contains(&level);
        let pulse = if fast {
            let id = ui.id().with("transport_pulse");
            let dt = ui.input(|i| i.stable_dt);
            // The phase is kept, so a speed change does not make the pulse jump.
            let phase = ui.data_mut(|d| {
                let phase = d.get_temp_mut_or_default::<f32>(id);
                *phase = (*phase + dt * pulse_hz(level)).fract();
                *phase
            });
            0.5 + 0.5 * (phase * std::f32::consts::TAU).sin()
        } else {
            0.0
        };
        if fast || shuttle.flash > 0.0 {
            ui.ctx().request_repaint();
        }

        let visuals = ui.style().interact(&button_resp);
        // Walking back is playing too, though the mixer is paused.
        let playing = playing || level < 0.0;
        let (fill, color) = if playing {
            (crate::theme::ACCENT_FILL, egui::Color32::WHITE)
        } else {
            (visuals.weak_bg_fill, visuals.fg_stroke.color)
        };
        ui.painter().rect_filled(button_rect, 4.0, fill);
        let c = button_rect.center();
        // Icons drawn by hand: the ▶/⏸ glyphs are not guaranteed in egui's fonts.
        if playing {
            for dx in [-4.0, 4.0] {
                ui.painter().rect_filled(
                    egui::Rect::from_center_size(c + egui::vec2(dx, 0.0), egui::vec2(4.0, 12.0)),
                    1.0,
                    color,
                );
            }
        } else {
            ui.painter().add(egui::Shape::convex_polygon(
                vec![
                    c + egui::vec2(-4.0, -7.0),
                    c + egui::vec2(7.0, 0.0),
                    c + egui::vec2(-4.0, 7.0),
                ],
                color,
                egui::Stroke::NONE,
            ));
        }
        if button_resp
            .on_hover_text(t!("transport.play_hint"))
            .clicked()
        {
            response.toggle_play = true;
        }

        for (direction, hint) in [
            (-1.0f32, t!("transport.slower_hint")),
            (1.0, t!("transport.faster_hint")),
        ] {
            let rect = egui::Rect::from_center_size(
                c + egui::vec2(direction * SPEED_BUTTON_OFFSET, 0.0),
                egui::vec2(PLAY_BUTTON_SIZE, PLAY_BUTTON_SIZE),
            );
            let resp = ui.interact(
                rect,
                ui.id().with(("transport_speed", direction as i32)),
                egui::Sense::click(),
            );
            let lit_now = if direction > 0.0 {
                level > 1.0
            } else {
                level < 0.0
            };
            let visuals = ui.style().interact(&resp);
            let flash = if shuttle.flash_direction == direction {
                shuttle.flash
            } else {
                0.0
            };
            let (fill, color) = if lit_now {
                (
                    crate::theme::ACCENT_FILL
                        .lerp_to_gamma(crate::theme::ACCENT, pulse)
                        .lerp_to_gamma(egui::Color32::WHITE, flash * 0.8),
                    egui::Color32::WHITE,
                )
            } else {
                (
                    visuals
                        .weak_bg_fill
                        .lerp_to_gamma(crate::theme::ACCENT, flash),
                    visuals.fg_stroke.color,
                )
            };
            ui.painter().rect_filled(rect, 4.0, fill);
            // Two triangles, pointing away from the play button.
            for shift in [-3.5f32, 3.5] {
                let x = rect.center().x + shift;
                ui.painter().add(egui::Shape::convex_polygon(
                    if direction > 0.0 {
                        vec![
                            egui::pos2(x - 3.5, c.y - 5.5),
                            egui::pos2(x + 3.5, c.y),
                            egui::pos2(x - 3.5, c.y + 5.5),
                        ]
                    } else {
                        vec![
                            egui::pos2(x + 3.5, c.y - 5.5),
                            egui::pos2(x + 3.5, c.y + 5.5),
                            egui::pos2(x - 3.5, c.y),
                        ]
                    },
                    color,
                    egui::Stroke::NONE,
                ));
            }
            if lit_now {
                let (anchor, align) = if direction > 0.0 {
                    (
                        rect.right_center() + egui::vec2(6.0, 0.0),
                        egui::Align2::LEFT_CENTER,
                    )
                } else {
                    (
                        rect.left_center() - egui::vec2(6.0, 0.0),
                        egui::Align2::RIGHT_CENTER,
                    )
                };
                ui.painter().text(
                    anchor,
                    align,
                    multiplier_label(level),
                    egui::FontId::proportional(14.0),
                    crate::theme::ACCENT,
                );
            }
            if resp.on_hover_text(hint).clicked() {
                response.shuttle = Some(direction > 0.0);
            }
        }
    });

    response
}

#[cfg(test)]
#[path = "tests/transport.rs"]
mod tests;
