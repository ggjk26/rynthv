use super::layout::{Knob, knobs};
use crate::{
    model::VocalEffects,
    ui::{numeric::wheel, settings::UiLanguage, theme::*},
};
use eframe::egui::*;
use std::{collections::VecDeque, time::Duration};

pub(super) fn eq(
    ui: &mut Ui,
    settings: &mut VocalEffects,
    accent: Color32,
    lang: UiLanguage,
) -> bool {
    let selection = ui.make_persistent_id("eq-band");
    let mut selected = ui.data(|data| data.get_temp::<usize>(selection).unwrap_or(1));
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 103.0), Sense::hover());
    let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    painter.rect_filled(rect, 4, CANVAS);
    let plot = Rect::from_min_max(rect.min + vec2(9.0, 8.0), rect.max - vec2(9.0, 16.0));
    let x_at = |hz: f32| lerp(plot.x_range(), (hz / 20.0).log10() / 3.0);
    let y_at = |db: f32| lerp(plot.y_range(), 0.5 - db / 40.0);
    for (hz, label) in [(100.0, "100"), (1000.0, "1k"), (10_000.0, "10k")] {
        let x = x_at(hz);
        painter.vline(x, plot.y_range(), Stroke::new(0.8, EDGE));
        painter.text(
            pos2(x, rect.bottom() - 2.0),
            Align2::CENTER_BOTTOM,
            label,
            FontId::monospace(9.0),
            MUTED,
        );
    }
    for db in [-12.0, 0.0, 12.0] {
        let color = if db == 0.0 { BORDER } else { EDGE };
        painter.hline(plot.x_range(), y_at(db), Stroke::new(0.8, color));
    }

    let mut dragging = false;
    for (index, band) in settings.eq.iter_mut().enumerate() {
        let gain = if index == 0 { 0.0 } else { band.db };
        let point = pos2(x_at(band.hz), y_at(gain));
        let response = ui.interact(
            Rect::from_center_size(point, Vec2::splat(17.0)),
            ui.make_persistent_id(("eq", index)),
            Sense::click_and_drag(),
        );
        if response.clicked() || response.drag_started() {
            selected = index;
        }
        if response.dragged()
            && let Some(point) = response.interact_pointer_pos()
        {
            let position = ((point.x - plot.left()) / plot.width()).clamp(0.0, 1.0);
            band.hz = (20.0 * 10.0_f32.powf(3.0 * position)).clamp(20.0, 20_000.0);
            if index != 0 {
                band.db =
                    (40.0 * (0.5 - (point.y - plot.top()) / plot.height())).clamp(-18.0, 18.0);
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
                selected = index;
            }
        }
        if response.secondary_clicked() {
            *band = VocalEffects::default().eq[index];
        }
        dragging |= response.dragged();
        response.on_hover_text(format!(
            "{:.0} Hz · {:+.1} dB · Q {:.2}",
            band.hz,
            if index == 0 { 0.0 } else { band.db },
            band.q
        ));
    }

    let plot_color = if settings.eq_enabled { accent } else { MUTED };
    let frequencies: [f32; 101] =
        std::array::from_fn(|i| 20.0 * 10.0_f32.powf(3.0 * i as f32 / 100.0));
    let curve = crate::synthesis::audio::eq_response(*settings, frequencies);
    let points = curve
        .into_iter()
        .enumerate()
        .map(|(i, db)| {
            pos2(
                lerp(plot.x_range(), i as f32 / 100.0),
                y_at(db.clamp(-20.0, 20.0)),
            )
        })
        .collect();
    painter.add(Shape::line(points, Stroke::new(1.5, plot_color)));
    for (index, band) in settings.eq.iter().enumerate() {
        let point = pos2(x_at(band.hz), y_at(if index == 0 { 0.0 } else { band.db }));
        let fill = if index == selected { plot_color } else { PANEL };
        painter.circle(point, 7.5, fill, Stroke::new(1.0, plot_color));
        painter.text(
            point,
            Align2::CENTER_CENTER,
            ["H", "1", "2", "3"][index],
            FontId::monospace(9.0),
            crate::ui::track_color::foreground(fill),
        );
    }

    ui.data_mut(|data| data.insert_temp(selection, selected));
    let band = &mut settings.eq[selected];
    let default = VocalEffects::default().eq[selected];
    ui.weak(if selected == 0 {
        lang.text("高通", "High-pass", "ハイパス").to_owned()
    } else {
        format!("{} {selected}", lang.text("频段", "Band", "バンド"))
    });
    let frequency = (
        lang.text("频率", "Frequency", "周波数"),
        Knob::new(&mut band.hz, (20.0, 20_000.0), default.hz, 20.0, "Hz"),
    );
    let q = ("Q", Knob::new(&mut band.q, (0.2, 12.0), default.q, 0.1, ""));
    ui.push_id(selected, |ui| {
        dragging |= if selected == 0 {
            knobs(ui, accent, lang, &mut [frequency, q])
        } else {
            let gain = (
                lang.text("增益", "Gain", "ゲイン"),
                Knob::new(&mut band.db, (-18.0, 18.0), default.db, 0.5, "dB"),
            );
            knobs(ui, accent, lang, &mut [frequency, gain, q])
        };
    });
    dragging
}

const METER_SAMPLES: usize = 100;
const METER_PERIOD: Duration = Duration::from_millis(25);

#[derive(Clone, Default)]
struct History {
    sampled_at: Option<f64>,
    levels: VecDeque<[f32; 2]>,
}

pub(super) fn compressor(
    ui: &mut Ui,
    settings: &mut VocalEffects,
    accent: Color32,
    meter: [f32; 2],
    playing: bool,
) -> bool {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 82.0), Sense::hover());
    let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    painter.rect_filled(rect, 4, CANVAS);
    let plot = rect.shrink(5.0);
    let id = ui.make_persistent_id("compressor-meter");
    let db_y = |db: f32| lerp(plot.y_range(), (-db / 60.0).clamp(0.0, 1.0));
    for db in [-48.0, -36.0, -24.0, -12.0] {
        painter.hline(plot.x_range(), db_y(db), Stroke::new(0.8, EDGE));
    }
    let now = ui.input(|input| input.time);
    if playing {
        ui.ctx().request_repaint_after(METER_PERIOD);
    }
    let [peak, reduction] = ui.data_mut(|data| {
        let history = data.get_temp_mut_or_default::<History>(id);
        if playing {
            if history
                .sampled_at
                .is_none_or(|time| now - time >= METER_PERIOD.as_secs_f64())
            {
                if history.levels.len() >= METER_SAMPLES {
                    history.levels.pop_front();
                }
                history.levels.push_back(meter);
                history.sampled_at = Some(now);
            }
        } else {
            history.sampled_at = None;
            history.levels.clear();
        }
        std::array::from_fn(|channel| {
            history
                .levels
                .iter()
                .rev()
                .enumerate()
                .map(|(i, values)| {
                    let db = if channel == 0 {
                        20.0 * values[0].max(0.001).log10()
                    } else {
                        -values[1]
                    };
                    pos2(
                        plot.right() - i as f32 * plot.width() / (METER_SAMPLES - 1) as f32,
                        db_y(db),
                    )
                })
                .collect::<Vec<_>>()
        })
    });
    for (points, color) in [(peak, accent), (reduction, TEXT)] {
        if points.len() > 1 {
            painter.add(Shape::line(points, Stroke::new(1.1, color)));
        }
    }
    let y = db_y(settings.threshold);
    let response = ui.interact(
        Rect::from_center_size(pos2(plot.center().x, y), vec2(plot.width(), 10.0)),
        id.with("threshold"),
        Sense::click_and_drag(),
    );
    if response.dragged()
        && let Some(pos) = response.interact_pointer_pos()
    {
        settings.threshold = (-60.0 * (pos.y - plot.top()) / plot.height()).clamp(-60.0, 0.0);
    }
    if response.secondary_clicked() {
        settings.threshold = VocalEffects::default().threshold;
    }
    painter.hline(
        plot.x_range(),
        db_y(settings.threshold),
        Stroke::new(
            1.0,
            if response.hovered() || response.dragged() {
                accent
            } else {
                MUTED
            },
        ),
    );
    let dragging = response.dragged();
    response
        .on_hover_cursor(CursorIcon::ResizeVertical)
        .on_hover_text(format!("{:.1} dB", settings.threshold));
    dragging
}
