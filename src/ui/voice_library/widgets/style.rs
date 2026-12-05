use super::{
    POPUP_KNOB, STYLE_FILL,
    numeric::{self, ControlResponse, Geometry, Spec},
};
use crate::ui::theme::*;
use eframe::egui::*;

pub(crate) fn style(
    ui: &mut Ui,
    name: &str,
    values: &mut [f64; 3],
    enabled_components: [bool; 3],
    lang: crate::ui::settings::UiLanguage,
) -> ControlResponse {
    let id = ui.make_persistent_id(("vocal-mode", name));
    let expanded_id = id.with("expanded");
    let expanded = ui.data_mut(|data| data.get_temp::<bool>(expanded_id).unwrap_or(false));
    // Collapsed vocal styles are lightweight summary rows; the controls
    // expand to the full three-component editor only when requested.
    let height = if expanded { 100.0 } else { 38.0 };
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    ui.painter().rect_filled(rect, 3, STYLE_FILL);
    ui.painter().text(
        if expanded {
            rect.min + vec2(12.0, 10.0)
        } else {
            pos2(rect.left() + 12.0, rect.center().y)
        },
        if expanded { Align2::LEFT_TOP } else { Align2::LEFT_CENTER },
        name,
        FontId::proportional(13.0),
        TEXT,
    );
    let row = if expanded {
        None
    } else {
        Some(ui.interact(rect, id.with("summary-row"), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand))
    };
    let toggle_rect = Rect::from_center_size(
        pos2(rect.right() - 17.0, rect.top() + 18.0), Vec2::splat(24.0)
    );
    let toggle = ui.interact(toggle_rect, id.with("expand"), Sense::click());
    let color = if toggle.hovered() { TEXT } else { MUTED };
    let center = toggle_rect.center();
    ui.painter().line_segment(
        [center - vec2(5.0, 0.0), center + vec2(5.0, 0.0)],
        Stroke::new(1.3, color),
    );
    if !expanded {
        ui.painter().line_segment(
            [center - vec2(0.0, 5.0), center + vec2(0.0, 5.0)],
            Stroke::new(1.3, color),
        );
    }
    if toggle.clicked() || row.as_ref().is_some_and(Response::clicked) {
        ui.data_mut(|data| data.insert_temp(expanded_id, !expanded));
        ui.ctx().request_repaint();
    }
    toggle
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(if expanded {
            lang.text("收起独立唱法参数", "Collapse style controls", "歌唱スタイルの設定を閉じる")
        } else {
            lang.text("展开音高、音色与发音参数", "Expand pitch, timbre and pronunciation", "ピッチ・声色・発音の設定を展開")
        });
    if expanded {
        components(ui, id, rect, values, enabled_components, lang)
    } else {
        let level = numeric::mean(values, &enabled_components);
        let summary = format!("{level:.0}%");
        ui.painter().text(
            pos2(rect.right() - 45.0, rect.center().y),
            Align2::RIGHT_CENTER,
            summary,
            FontId::proportional(12.0),
            MUTED,
        );
        ControlResponse::default()
    }
}

fn components(
    ui: &mut Ui,
    id: Id,
    rect: Rect,
    values: &mut [f64; 3],
    enabled: [bool; 3],
    lang: crate::ui::settings::UiLanguage,
) -> ControlResponse {
    let mut result = ControlResponse::default();
    let width = (rect.width() - 12.0) / 3.0;
    for (index, label) in [lang.text("音高", "Pitch", "ピッチ"), lang.text("音色", "Timbre", "声色"), lang.text("发音", "Pronunciation", "発音")].iter().enumerate() {
        let center = pos2(
            rect.left() + 6.0 + width * (index as f32 + 0.5),
            rect.top() + 48.0,
        );
        let pointer = Rect::from_center_size(center, vec2(width.min(40.0), 36.0));
        let number = Rect::from_center_size(
            pos2(center.x, rect.top() + 73.0),
            vec2((width - 4.0).min(70.0), 14.0),
        );
        let response = numeric::control(
            ui,
            id.with(index),
            std::slice::from_mut(&mut values[index]),
            &[enabled[index]],
            Geometry {
                pointer,
                number,
                vertical: true,
                centered: true,
            },
            percentage(),
            lang,
        );
        arc(ui.painter(), center, 16.0, 1.0, BUTTON);
        if enabled[index] && values[index] > 0.0 {
            arc(
                ui.painter(),
                center,
                16.0,
                (values[index] / 150.0) as f32,
                MUTED,
            );
        }
        dial(
            ui.painter(),
            center,
            12.0,
            values[index],
            if enabled[index] { TEXT } else { MUTED },
        );
        ui.painter().text(
            pos2(center.x, rect.top() + 89.0),
            Align2::CENTER_CENTER,
            label,
            FontId::proportional(12.0),
            MUTED,
        );
        if !enabled[index] {
            ui.interact(
                pointer.union(number),
                id.with(("disabled", index)),
                Sense::hover(),
            )
            .on_hover_text(lang.text("此声库引擎暂不支持独立调整该参数", "This voice engine does not support separate adjustment of this parameter", "この歌声エンジンでは個別の調整に対応していません"));
        }
        result.merge(response);
    }
    result
}

fn dial(painter: &Painter, center: Pos2, radius: f32, value: f64, color: Color32) {
    painter.circle(center, radius, POPUP_KNOB, Stroke::new(0.8, BUTTON_ACTIVE));
    let angle = (135.0 + (value / 150.0) as f32 * 270.0).to_radians();
    painter.line_segment(
        [
            center,
            center + vec2(angle.cos(), angle.sin()) * (radius - 2.0),
        ],
        Stroke::new(2.2, color),
    );
}

fn percentage() -> Spec<'static> {
    Spec {
        range: (0.0, 150.0),
        step: 5.0,
        fine_step: 1.0,
        decimals: 0,
        unit: "%",
        reset: 0.0,
        accent: GREEN,
        snap_input: false,
    }
}

fn arc(painter: &Painter, center: Pos2, radius: f32, amount: f32, color: Color32) {
    let points: Vec<_> = (0..=60)
        .map(|step| {
            let angle = (135.0 + step as f32 / 60.0 * 270.0 * amount.clamp(0.0, 1.0)).to_radians();
            center + vec2(angle.cos(), angle.sin()) * radius
        })
        .collect();
    painter.add(Shape::line(points, Stroke::new(2.0, color)));
}
