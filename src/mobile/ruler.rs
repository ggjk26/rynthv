use crate::{editor::Editor, model::QUARTER};
use eframe::egui::*;

pub(super) fn show(ui: &mut Ui, editor: &mut Editor, left: f32, width: f32) -> bool {
    let (r, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), 36.), Sense::click_and_drag());
    let p = ui.painter_at(r);
    p.rect_filled(r, 0, Color32::from_rgb(34, 41, 52));
    let tick = |beat: f32| (beat as f64 * QUARTER as f64).round() as i64;
    let time = &editor.project.time;
    let (first, _) = time.bar_at(tick(left));
    let (last, _) = time.bar_at(tick(left + r.width() / width));
    let mut prev_label = f32::NEG_INFINITY;
    for bar in first..=last {
        let x = r.left() + (time.bar_position(bar) as f32 / QUARTER as f32 - left) * width;
        p.vline(x, r.y_range(), Stroke::new(1., Color32::GRAY));
        if x >= r.left() - 1. && x - prev_label > 36. {
            p.text(
                pos2(x + 5., r.center().y),
                Align2::LEFT_CENTER,
                format!("{}", bar + 1),
                FontId::monospace(14.),
                Color32::WHITE,
            );
            prev_label = x;
        }
    }
    let mut seek = false;
    if (response.clicked() || response.dragged())
        && let Some(pt) = response.interact_pointer_pos()
    {
        editor.transport.position =
            tick(left + ((pt.x - r.left()) / width).clamp(0., r.width() / width));
        seek = true;
    }
    let x = r.left() + (editor.transport.position as f32 / QUARTER as f32 - left) * width;
    p.vline(x, r.y_range(), Stroke::new(3., Color32::GOLD));
    seek
}
