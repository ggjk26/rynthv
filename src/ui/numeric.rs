mod pointer;

use crate::ui::theme::*;
use eframe::egui::{
    text::{CCursor, CCursorRange},
    *,
};

#[derive(Clone, Copy, Default)]
pub(crate) struct ControlResponse {
    pub changed: bool,
    pub active: bool,
    pub finished: bool,
    pub cancelled: bool,
}

impl ControlResponse {
    pub(super) fn merge(&mut self, other: Self) {
        self.changed |= other.changed;
        self.active |= other.active;
        self.finished |= other.finished;
        self.cancelled |= other.cancelled;
    }
}

#[derive(Clone, Default)]
struct State {
    frame: u64,
    drag: Option<Drag>,
    text: Option<Text>,
    bubble_until: f64,
}

#[derive(Clone)]
struct Drag {
    origin: Pos2,
    values: Vec<f64>,
}

#[derive(Clone)]
struct Text {
    value: String,
    focus: bool,
    invalid: bool,
}

pub(super) struct Spec<'a> {
    pub range: (f64, f64),
    pub step: f64,
    pub fine_step: f64,
    pub decimals: usize,
    pub unit: &'a str,
    pub reset: f64,
    pub accent: Color32,
    pub snap_input: bool,
}

pub(super) struct Geometry {
    pub pointer: Rect,
    pub number: Rect,
    pub vertical: bool,
    pub centered: bool,
}

pub(super) fn mean(values: &[f64], enabled: &[bool]) -> f64 {
    let mut sum = 0.0;
    let mut count = 0;
    for (&value, &enabled) in values.iter().zip(enabled) {
        if enabled {
            sum += value;
            count += 1;
        }
    }
    if count == 0 { 0.0 } else { sum / count as f64 }
}

pub(super) fn control(
    ui: &mut Ui,
    id: Id,
    values: &mut [f64],
    enabled: &[bool],
    geometry: Geometry,
    spec: Spec<'_>,
    lang: crate::ui::settings::UiLanguage,
) -> ControlResponse {
    let state_id = id.with("state");
    let mut state = ui.data_mut(|data| data.get_temp::<State>(state_id).unwrap_or_default());
    let before = values.to_vec();
    let mut result = ControlResponse::default();
    let frame = ui.ctx().cumulative_frame_nr();
    if state.frame.saturating_add(1) < frame || !ui.input(|input| input.focused) {
        result.cancelled = state.drag.is_some() || state.text.is_some();
        state = State::default();
    }
    let response = ui.interact(geometry.pointer, id, Sense::click_and_drag());
    let number = (!geometry.pointer.intersects(geometry.number))
        .then(|| ui.interact(geometry.number, id.with("number"), Sense::click()));
    let number_hovered = number.as_ref().is_some_and(Response::hovered);
    let enabled_here = ui.is_enabled() && enabled.iter().any(|&enabled| enabled);
    if enabled_here {
        if (response.double_clicked() || number.as_ref().is_some_and(Response::double_clicked))
            && state.text.is_none()
        {
            state.text = Some(Text {
                value: format!("{:.*}", spec.decimals, mean(values, enabled)),
                focus: true,
                invalid: false,
            });
        }
        if state.text.is_none() {
            pointer::pointer(
                ui,
                &response,
                values,
                enabled,
                &geometry,
                &spec,
                &mut state,
                &mut result,
            );
        }
        if state.text.is_none() && (response.hovered() || number_hovered) {
            let delta = wheel(ui);
            if delta != 0.0 {
                let step = if ui.input(|input| input.modifiers.shift) {
                    spec.fine_step
                } else {
                    spec.step
                };
                for (value, enabled) in values.iter_mut().zip(enabled) {
                    if *enabled {
                        *value = (*value + f64::from(delta.signum()) * step)
                            .clamp(spec.range.0, spec.range.1);
                    }
                }
                state.bubble_until = ui.input(|input| input.time) + 0.8;
                result.finished = true;
            }
        }
        if response.secondary_clicked() || number.as_ref().is_some_and(Response::secondary_clicked)
        {
            assign(
                values,
                enabled,
                spec.reset.clamp(spec.range.0, spec.range.1),
            );
            state = State::default();
            result.finished = true;
        }
    } else {
        result.cancelled |= state.drag.is_some() || state.text.is_some();
        state = State::default();
    }
    if let Some(mut text) = state.text.take() {
        let input = ui.put(
            geometry.number,
            TextEdit::singleline(&mut text.value)
                .id(id.with("input"))
                .font(FontId::proportional(12.0))
                .horizontal_align(if geometry.centered {
                    Align::Center
                } else {
                    Align::Max
                })
                .vertical_align(Align::Center)
                .margin(vec2(3.0, 0.0)),
        );
        if text.focus {
            input.request_focus();
            if let Some(mut edit) = TextEdit::load_state(ui.ctx(), input.id) {
                edit.cursor.set_char_range(Some(CCursorRange::two(
                    CCursor::new(0),
                    CCursor::new(text.value.chars().count()),
                )));
                edit.store(ui.ctx(), input.id);
            }
            text.focus = false;
        }
        if input.changed() {
            text.invalid = false;
        }
        let escape = ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape));
        let enter = ui.input(|input| input.key_pressed(Key::Enter));
        if escape {
            input.surrender_focus();
            result.cancelled = true;
        } else if enter || input.lost_focus() {
            if let Some(value) = parse_value(&text.value, spec.unit) {
                let value = if spec.snap_input {
                    (value / spec.step).round() * spec.step
                } else {
                    value
                };
                assign(values, enabled, value.clamp(spec.range.0, spec.range.1));
                input.surrender_focus();
                result.finished = true;
            } else if enter {
                text.invalid = true;
                input.request_focus();
                state.text = Some(text);
            } else {
                result.cancelled = true;
            }
        } else {
            state.text = Some(text);
        }
        if state.text.as_ref().is_some_and(|text| text.invalid) {
            ui.painter().rect_stroke(
                geometry.number,
                2,
                Stroke::new(1.0, Color32::from_rgb(218, 142, 126)),
                StrokeKind::Inside,
            );
        }
    } else if state.drag.is_some() || state.bubble_until > ui.input(|input| input.time) {
        let value = mean(values, enabled);
        let text = if spec.unit == "pan" {
            if value == 0.0 {
                "C".into()
            } else {
                format!(
                    "{}{:.0}",
                    if value < 0.0 { "L" } else { "R" },
                    value.abs() * 100.0
                )
            }
        } else {
            format!("{:.*}{}", spec.decimals, value, spec.unit)
        };
        let painter = ui
            .ctx()
            .layer_painter(LayerId::new(Order::Tooltip, id.with("bubble")));
        let galley = painter.layout_no_wrap(text, FontId::proportional(11.0), TEXT);
        let rect = Rect::from_center_size(
            geometry.pointer.center_top() - vec2(0.0, 13.0),
            galley.size() + vec2(12.0, 6.0),
        );
        painter.rect(
            rect,
            4,
            PANEL,
            Stroke::new(1.0, spec.accent),
            StrokeKind::Inside,
        );
        painter.galley(rect.center() - galley.size() * 0.5, galley, TEXT);
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(100));
    } else if number_hovered {
        ui.painter().text(
            geometry.number.center(),
            Align2::CENTER_CENTER,
            format!("{:.*}{}", spec.decimals, mean(values, enabled), spec.unit),
            FontId::proportional(11.0),
            TEXT,
        );
    }
    result.changed = before != values;
    result.active = state.drag.is_some() || state.text.is_some();
    response.widget_info(|| WidgetInfo::slider(enabled_here, mean(values, enabled), ""));
    response.on_hover_cursor(if enabled_here {
        CursorIcon::ResizeHorizontal
    } else {
        CursorIcon::NotAllowed
    });
    if let Some(number) = number {
        number
            .on_hover_cursor(CursorIcon::Text)
            .on_hover_text(lang.text(
                "双击输入数值；右键恢复默认值",
                "Double-click to enter a value; right-click to reset",
                "ダブルクリックで数値入力、右クリックで初期値に戻す",
            ));
    }
    state.frame = frame;
    ui.data_mut(|data| data.insert_temp(state_id, state));
    result
}

fn assign(values: &mut [f64], enabled: &[bool], value: f64) {
    for (target, enabled) in values.iter_mut().zip(enabled) {
        if *enabled {
            *target = value;
        }
    }
}

pub(super) fn wheel(ui: &Ui) -> f32 {
    ui.input_mut(|input| {
        let delta: f32 = input
            .raw
            .events
            .iter()
            .filter_map(|event| match event {
                Event::MouseWheel { delta, .. } => Some(delta.y),
                _ => None,
            })
            .sum();
        if delta != 0.0 {
            input.smooth_scroll_delta.y = 0.0;
        }
        delta
    })
}

fn parse_value(text: &str, unit: &str) -> Option<f64> {
    let text = text.trim().to_ascii_lowercase();
    let value = if unit == "pan" {
        match text.as_str() {
            "c" => 0.0,
            _ if text.starts_with('l') => -text[1..].trim().parse::<f64>().ok()? / 100.0,
            _ if text.starts_with('r') => text[1..].trim().parse::<f64>().ok()? / 100.0,
            _ => text.parse().ok()?,
        }
    } else {
        let text = match unit.trim() {
            "ms" | "s" | ":1" => text.strip_suffix(unit.trim()).unwrap_or(&text),
            _ => &text,
        };
        let value = text
            .trim_end_matches("hz")
            .trim_end_matches("db")
            .trim_end_matches('%')
            .trim();
        let (value, factor) = value
            .strip_suffix('k')
            .map_or((value, 1.0), |n| (n, 1000.0));
        value.trim().parse::<f64>().ok()? * factor
    };
    value.is_finite().then_some(value)
}

pub(super) fn knob(
    ui: &mut Ui,
    id: Id,
    center: Pos2,
    radius: f32,
    value: &mut f64,
    spec: Spec<'_>,
    lang: super::settings::UiLanguage,
) -> ControlResponse {
    let rect = Rect::from_center_size(center, Vec2::splat(2.0 * radius + 4.0));
    let number = Rect::from_center_size(center, vec2(58.0, 20.0));
    let (min, max) = spec.range;
    let accent = spec.accent;
    let editing = ui.data(|data| {
        data.get_temp::<State>(id.with("state"))
            .is_some_and(|state| state.text.is_some())
    });
    if !editing {
        let painter = ui.painter();
        painter.circle(center, radius, BUTTON, Stroke::new(1.0, EDGE));
        let angle = (135.0 + 270.0 * ((*value - min) / (max - min)) as f32).to_radians();
        painter.line_segment(
            [
                center,
                center + vec2(angle.cos(), angle.sin()) * (radius - 2.0),
            ],
            Stroke::new(1.5, accent),
        );
    }
    control(
        ui,
        id,
        std::slice::from_mut(value),
        &[true],
        Geometry {
            pointer: rect,
            number,
            vertical: true,
            centered: true,
        },
        spec,
        lang,
    )
}
