use crate::{
    model::VocalEffects,
    ui::{settings::UiLanguage, theme::*},
};
use eframe::egui::*;
use std::collections::VecDeque;

use crate::ui::numeric::wheel;

pub(super) fn eq(
    ui: &mut Ui,
    settings: &mut VocalEffects,
    accent: Color32,
    lang: UiLanguage,
) -> bool {
    let selection = ui.make_persistent_id("eq-band");
    let mut selected = ui.data(|data| data.get_temp::<usize>(selection).unwrap_or(1));
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 116.0), Sense::hover());
    let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    painter.rect_filled(rect, 4, CANVAS);
    let x_at = |hz: f32| lerp(rect.x_range(), (hz / 20.0).log10() / 3.0);
    let y_at = |db: f32| lerp(rect.y_range(), 0.5 - db / 40.0);
    for hz in [50.0, 100.0, 250.0, 500.0, 1000.0, 2500.0, 5000.0, 10000.0] {
        painter.vline(x_at(hz), rect.y_range(), Stroke::new(0.8, EDGE));
    }
    for db in [-12.0, -6.0, 0.0, 6.0, 12.0] {
        painter.hline(rect.x_range(), y_at(db), Stroke::new(0.8, EDGE));
    }
    let points = (0..=100)
        .map(|i| {
            let hz = 20.0 * 10.0_f32.powf(3.0 * i as f32 / 100.0);
            let db = crate::synthesis::audio::eq_response(*settings, hz);
            pos2(x_at(hz), y_at(db.clamp(-20.0, 20.0)))
        })
        .collect();
    painter.add(Shape::line(points, Stroke::new(1.5, accent)));
    let mut dragging = false;
    for (index, band) in settings.eq.iter_mut().enumerate() {
        let point = pos2(x_at(band.hz), y_at(band.db));
        let response = ui.interact(
            Rect::from_center_size(point, Vec2::splat(17.0)),
            ui.make_persistent_id(("eq", index)),
            Sense::click_and_drag(),
        );
        if response.clicked() || response.drag_started() {
            selected = index;
        }
        if response.dragged()
            && let Some(p) = response.interact_pointer_pos()
        {
            band.hz = (20.0
                * 10.0_f32.powf(3.0 * ((p.x - rect.left()) / rect.width()).clamp(0.0, 1.0)))
            .clamp(20.0, 20_000.0);
            if index != 0 {
                band.db = (40.0 * (0.5 - (p.y - rect.top()) / rect.height())).clamp(-18.0, 18.0);
            }
        }
        if response.hovered() {
            let delta = wheel(ui);
            if delta != 0.0 {
                let step = if ui.input(|input| input.modifiers.shift) {
                    1.025_f32
                } else {
                    1.1
                };
                band.q = (band.q * step.powf(delta.signum())).clamp(0.2, 12.0);
            }
        }
        if response.secondary_clicked() {
            *band = VocalEffects::default().eq[index];
        }
        dragging |= response.dragged();
        let fill = if index == selected { accent } else { PANEL };
        painter.circle(point, 7.5, fill, Stroke::new(1.0, accent));
        painter.text(
            point,
            Align2::CENTER_CENTER,
            if index == 0 {
                "H".into()
            } else {
                index.to_string()
            },
            FontId::monospace(9.0),
            crate::ui::track_color::foreground(fill),
        );
        response.on_hover_text(format!(
            "{:.0} Hz · {:+.1} dB · Q {:.2}",
            band.hz, band.db, band.q
        ));
    }
    ui.data_mut(|data| data.insert_temp(selection, selected));
    let band = &mut settings.eq[selected];
    ui.horizontal_wrapped(|ui| {
        let label = if selected == 0 {
            lang.text("高通", "High-pass", "ハイパス").to_owned()
        } else {
            format!("{} {selected}", lang.text("频段", "Band", "バンド"))
        };
        ui.weak(label);
        dragging |= ui
            .add(
                DragValue::new(&mut band.hz)
                    .range(20.0..=20_000.0)
                    .speed(4.0)
                    .max_decimals(1)
                    .suffix(" Hz"),
            )
            .dragged();
        if selected != 0 {
            dragging |= ui
                .add(
                    DragValue::new(&mut band.db)
                        .range(-18.0..=18.0)
                        .speed(0.1)
                        .max_decimals(2)
                        .suffix(" dB"),
                )
                .dragged();
        }
        dragging |= ui
            .add(
                DragValue::new(&mut band.q)
                    .range(0.2..=12.0)
                    .speed(0.02)
                    .max_decimals(3)
                    .prefix("Q "),
            )
            .dragged();
    });
    dragging
}

pub(super) fn compressor(
    ui: &mut Ui,
    settings: &mut VocalEffects,
    accent: Color32,
    track: u64,
    meter: [f32; 2],
    playing: bool,
) -> bool {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 84.0), Sense::hover());
    let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    painter.rect_filled(rect, 4, CANVAS);
    let id = ui.make_persistent_id(("compressor", track));
    let mut levels = ui.data(|d| d.get_temp::<VecDeque<[f32; 2]>>(id).unwrap_or_default());
    if playing {
        if levels.len() >= 100 {
            levels.pop_front();
        }
        levels.push_back(meter);
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(25));
    }
    let db_y = |db: f32| lerp(rect.y_range(), (-db / 60.0).clamp(0.0, 1.0));
    for channel in 0..2 {
        let points: Vec<_> = levels
            .iter()
            .rev()
            .enumerate()
            .map(|(index, data)| {
                let db = if channel == 0 {
                    20.0 * data[0].max(0.001).log10()
                } else {
                    -data[1]
                };
                pos2(rect.right() - index as f32 * rect.width() / 99.0, db_y(db))
            })
            .collect();
        if points.len() > 1 {
            painter.add(Shape::line(
                points,
                Stroke::new(1.2, if channel == 0 { accent } else { TEXT }),
            ));
        }
    }
    ui.data_mut(|d| d.insert_temp(id, levels));
    let y = db_y(settings.threshold);
    painter.hline(rect.x_range(), y, Stroke::new(1.0, MUTED));
    let response = ui.interact(
        Rect::from_center_size(pos2(rect.center().x, y), vec2(rect.width(), 10.0)),
        id.with("threshold"),
        Sense::click_and_drag(),
    );
    if response.dragged()
        && let Some(pos) = response.interact_pointer_pos()
    {
        settings.threshold = (-60.0 * (pos.y - rect.top()) / rect.height()).clamp(-60.0, 0.0);
    }
    if response.secondary_clicked() {
        settings.threshold = VocalEffects::default().threshold;
    }
    let dragging = response.dragged();
    response.on_hover_text(format!("{:.1} dB", settings.threshold));
    dragging
}
