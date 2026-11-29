use crate::{
    app::App,
    model::{EntityId, PitchControl, QUARTER, beats, pitch::replace_curve},
    ui::{group_geometry::clip_rect, theme::*, timeline::x_at},
};
use eframe::egui::*;
use std::collections::BTreeSet;

const TAG: &str = "rynthvDecorationNote";
const PRESETS: [[f64; 4]; 5] = [
    [0.65, 0.55, 0.45, 0.23],
    [0.88, 0.43, 0.80, 0.37],
    [0.62, 0.92, 0.48, 0.32],
    [0.25, 0.22, 0.22, 0.12],
    [0.0; 4],
];

pub struct Draft {
    reference: EntityId,
    selected: BTreeSet<EntityId>,
    preset: usize,
    controls: [f64; 4],
}

impl Draft {
    pub fn open(app: &App) -> Option<Self> {
        let reference = app.editor.active_ref()?.id;
        (!app.editor.selected.is_empty()).then(|| Self {
            reference,
            selected: app.editor.selected.clone(),
            preset: 0,
            controls: PRESETS[0],
        })
    }
}

pub fn show(app: &mut App, ctx: &Context) {
    let Some(mut draft) = app.decoration.take() else {
        return;
    };
    if app
        .editor
        .active_ref()
        .is_none_or(|reference| reference.id != draft.reference)
    {
        return;
    }
    let lang = app.preferences.language;
    let title = lang.text(
        "装饰所选音符",
        "Decorate selected notes",
        "選択ノートを装飾",
    );
    let mut open = true;
    let mut apply = false;
    let mut cancel = false;
    Window::new(title)
        .id(Id::new("pitch-decoration"))
        .frame(
            Frame::new()
                .fill(PANEL)
                .stroke(Stroke::new(1.0, BORDER))
                .inner_margin(14.0)
                .corner_radius(6),
        )
        .default_width(375.0)
        .resizable(false)
        .open(&mut open)
        .show(ctx, |ui| {
            ui.horizontal_wrapped(|ui| {
                let (icon, _) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
                crate::ui::icons::Icon::Decorate.paint(ui, icon, GREEN);
                for (index, label) in [
                    lang.text("流行自然", "Natural pop", "ナチュラル"),
                    lang.text("抒情深情", "Ballad", "バラード"),
                    lang.text("日系跃动", "Bright pop", "ブライト"),
                    lang.text("轻微修饰", "Subtle", "控えめ"),
                    lang.text("归零", "Clear", "クリア"),
                ]
                .into_iter()
                .enumerate()
                {
                    if ui.selectable_label(index == draft.preset, label).clicked() {
                        draft.preset = index;
                        draft.controls = PRESETS[index];
                    }
                }
            });
            for (value, label) in draft.controls.iter_mut().zip([
                lang.text("预备弯音", "Scoop", "しゃくり"),
                lang.text("过冲", "Overshoot", "オーバーシュート"),
                lang.text("句尾滑落", "Falloff", "フォール"),
                lang.text("长音颤音", "Vibrato", "ビブラート"),
            ]) {
                ui.horizontal(|ui| {
                    ui.add_sized([94.0, 20.0], Label::new(label));
                    ui.add(Slider::new(value, 0.0..=1.0).show_value(false));
                });
            }
            ui.horizontal(|ui| {
                apply = ui
                    .add_enabled(
                        !app.editor.is_editing(),
                        Button::new(lang.text("应用", "Apply", "適用")),
                    )
                    .clicked();
                cancel = ui
                    .button(lang.text("取消", "Cancel", "キャンセル"))
                    .clicked();
            });
        });
    if apply {
        let curves = curves(app, &draft);
        let ids: BTreeSet<_> = app
            .editor
            .notes()
            .iter()
            .filter(|note| draft.selected.contains(&note.id))
            .map(|note| note.uuid.clone())
            .collect();
        if let Some(group_id) = app.editor.active_ref().map(|r| r.group_id.clone()) {
            app.editor.begin(title);
            if let Some(group) = app.editor.project.group_mut(&group_id) {
                group.pitch_controls.retain(|control| {
                    !matches!(control, PitchControl::Curve(curve)
                        if curve.extra.get(TAG).and_then(serde_json::Value::as_str).is_some_and(|id| ids.contains(id)))
                });
                for (uuid, points) in curves {
                    let mut generated = Vec::new();
                    if replace_curve(&mut generated, &points)
                        && let Some(PitchControl::Curve(curve)) = generated.last_mut()
                    {
                        curve.extra.insert(TAG.into(), uuid.into());
                        group.pitch_controls.append(&mut generated);
                    }
                }
            }
            app.editor.finish();
        }
    } else if open && !cancel && !ctx.input(|input| input.key_pressed(Key::Escape)) {
        app.decoration = Some(draft);
    }
}

pub fn paint(app: &App, ui: &Ui, canvas: Rect) {
    let Some(draft) = &app.decoration else { return };
    let Some(reference) = app.editor.active_ref().filter(|r| r.id == draft.reference) else {
        return;
    };
    let painter = ui
        .painter()
        .with_clip_rect(clip_rect(reference, canvas, &app.view.piano).intersect(ui.clip_rect()));
    for (_, curve) in curves(app, draft) {
        let points = curve
            .into_iter()
            .map(|(time, pitch)| {
                let x = x_at(
                    canvas,
                    &app.view.piano,
                    beats(time.saturating_add(reference.blick_offset)),
                );
                let pitch = pitch + f64::from(reference.pitch_offset);
                let y =
                    canvas.top() + (app.view.top_pitch + 0.5 - pitch as f32) * app.view.row_height;
                pos2(x, y)
            })
            .collect();
        painter.add(Shape::line(points, Stroke::new(1.7, GREEN)));
    }
}

fn curves(app: &App, draft: &Draft) -> Vec<(String, Vec<(i64, f64)>)> {
    if draft.controls == [0.0; 4] {
        return Vec::new();
    }
    let Some(reference) = app.editor.active_ref() else {
        return Vec::new();
    };
    let timeline = &app.editor.project.time;
    let time = |position: i64| timeline.seconds_at(position.saturating_add(reference.blick_offset));
    let mut notes: Vec<_> = app
        .editor
        .notes()
        .iter()
        .filter(|note| !note.muted())
        .collect();
    notes.sort_by_key(|note| note.onset);
    let mut previous_end = i64::MIN;
    let mut output = Vec::new();
    for (index, note) in notes.iter().enumerate() {
        let end = note.onset.saturating_add(note.duration);
        let lower = previous_end;
        previous_end = previous_end.max(end);
        if !draft.selected.contains(&note.id) {
            continue;
        }
        let onset = time(note.onset);
        let end_seconds = time(end);
        let duration = end_seconds - onset;
        if !duration.is_finite() || duration <= 0.0 {
            continue;
        }
        let [scoop, overshoot, fall, vibrato] = draft.controls;
        let lead = if scoop > 0.0 && lower != i64::MIN {
            (onset - time(lower)).clamp(0.0, 0.07)
        } else {
            0.0
        };
        let phrase_end = notes
            .get(index + 1)
            .is_none_or(|next| time(next.onset) - end_seconds > 0.08);
        let frames = ((duration + lead) / 0.005).ceil().clamp(2.0, 4000.0) as usize;
        let mut points = Vec::with_capacity(frames + 1);
        for i in 0..=frames {
            let elapsed = -lead + (duration + lead) * i as f64 / frames as f64;
            let t = elapsed.max(0.0);
            let initial = if lead > 0.0 && elapsed < 0.0 {
                (1.0 + elapsed / lead).clamp(0.0, 1.0)
            } else {
                1.0
            };
            let bend = -scoop * initial * (-t * 25.0).exp();
            // Underdamped second-order spring response to the attack.
            let spring = overshoot * 1.7 * (-t * 13.0).exp() * (t * 39.0).sin();
            let tail = if phrase_end {
                -fall * ((t - duration + 0.11) / 0.11).clamp(0.0, 1.0).powi(2)
            } else {
                0.0
            };
            let vibrato = if duration > 0.32 {
                vibrato
                    * ((t - 0.24) / 0.21).clamp(0.0, 1.0)
                    * (t * 5.7 * std::f64::consts::TAU).sin()
            } else {
                0.0
            };
            let blick = if i == frames {
                end
            } else {
                timeline
                    .position_at(onset + elapsed)
                    .saturating_sub(reference.blick_offset)
            };
            points.push((
                blick,
                f64::from(note.pitch) + bend + spring + tail + vibrato,
            ));
        }
        output.push((note.uuid.clone(), points));
    }
    output
}

pub fn hud(app: &App, ui: &Ui, canvas: Rect) {
    use crate::ui::piano::Gesture;
    let id = match app.gesture.as_ref() {
        Some(Gesture::Notes { notes, .. }) => notes.first().map(|note| note.id),
        Some(Gesture::Create { id, .. }) => Some(*id),
        _ => None,
    };
    let Some(note) = app.editor.notes().iter().find(|note| Some(note.id) == id) else {
        return;
    };
    let Some(pointer) = ui.input(|input| input.pointer.interact_pos()) else {
        return;
    };
    let Some(reference) = app.editor.active_ref() else {
        return;
    };
    let pitch = note.pitch.saturating_add(reference.pitch_offset);
    let key = [
        "C", "C♯", "D", "D♯", "E", "F", "F♯", "G", "G♯", "A", "A♯", "B",
    ][pitch.rem_euclid(12) as usize];
    let start = note.onset.saturating_add(reference.blick_offset);
    let end = start.saturating_add(note.duration);
    let time = &app.editor.project.time;
    let milliseconds = (time.seconds_at(end) - time.seconds_at(start)) * 1000.0;
    let text = format!(
        "{key}{}   {:.2} ♩   {:.0} ms",
        pitch.div_euclid(12) - 1,
        note.duration as f64 / QUARTER as f64,
        milliseconds
    );
    let painter = ui.painter().with_clip_rect(canvas);
    let galley = painter.layout_no_wrap(text, FontId::monospace(11.0), TEXT);
    let rect = Rect::from_min_size(
        pos2(
            (pointer.x + 12.0).clamp(
                canvas.left(),
                (canvas.right() - galley.size().x - 12.0).max(canvas.left()),
            ),
            (pointer.y - 26.0).max(canvas.top()),
        ),
        galley.size() + vec2(10.0, 6.0),
    );
    painter.rect(rect, 4, PANEL, Stroke::new(1.0, GREEN), StrokeKind::Inside);
    painter.galley(rect.min + vec2(5.0, 3.0), galley, TEXT);
}
