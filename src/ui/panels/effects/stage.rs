use crate::{
    model::Unison,
    ui::{settings::UiLanguage, theme::*, track_color::foreground},
};
use eframe::egui::*;

pub(super) fn show(
    ui: &mut Ui,
    track: u64,
    unison: &mut Unison,
    accent: Color32,
    lang: UiLanguage,
) -> bool {
    let mut dragging = false;
    ui.push_id(("unison", track), |ui| {
        let mut members = unison.members;
        dragging |= slider(
            ui,
            lang.text("人数", "Singers", "人数"),
            &mut members,
            1..=10,
            1.0,
            "",
        );
        unison.set_members(members);
        let mut spacing = (unison.spacing * 100.0).round();
        ui.label(lang.text("间距", "Spacing", "間隔"));
        let width = ui.available_width();
        let response = ui.add_sized(
            vec2(width, 24.0),
            Slider::new(&mut spacing, 0.0..=100.0)
                .clamping(SliderClamping::Edits)
                .step_by(1.0)
                .suffix("%"),
        );
        if response.changed() {
            unison.spacing = spacing / 100.0;
        }
        dragging |= response.dragged();
        let lock_id = ui.make_persistent_id("lock-stage");
        let mut locked = ui.data(|data| data.get_temp::<bool>(lock_id).unwrap_or(false));
        dragging |= stage(ui, unison, accent, locked, lang);
        if ui
            .checkbox(
                &mut locked,
                lang.text("锁定站位", "Lock positions", "配置を固定"),
            )
            .changed()
        {
            ui.data_mut(|data| data.insert_temp(lock_id, locked));
        }
        ui.horizontal_wrapped(|ui| {
            if ui.button(lang.text("弧形", "Arc", "弧形")).clicked() {
                unison.arrange_arc();
            }
            if ui
                .button(lang.text("单排", "Single row", "横一列"))
                .clicked()
            {
                formation(unison, false);
            }
            if ui.button(lang.text("双排", "Two rows", "二列")).clicked() {
                formation(unison, true);
            }
        });
        CollapsingHeader::new(lang.text("高级设置", "Advanced", "詳細設定"))
            .id_salt("advanced")
            .show_unindented(ui, |ui| {
                for (label, value, max, step, suffix) in [
                    (
                        lang.text("音准离散", "Pitch spread", "音程のばらつき"),
                        &mut unison.pitch_cents,
                        50.0,
                        1.0,
                        " ct",
                    ),
                    (
                        lang.text("时间离散", "Timing spread", "タイミングのばらつき"),
                        &mut unison.timing_ms,
                        80.0,
                        1.0,
                        " ms",
                    ),
                    (
                        lang.text("性别离散", "Gender spread", "ジェンダーのばらつき"),
                        &mut unison.gender,
                        1.0,
                        0.01,
                        "",
                    ),
                    (
                        lang.text("房间深度", "Room depth", "空間の奥行き"),
                        &mut unison.depth,
                        1.0,
                        0.01,
                        "",
                    ),
                ] {
                    dragging |= slider(ui, label, value, 0.0..=max, step, suffix);
                }
                ui.horizontal_wrapped(|ui| {
                    ui.label(lang.text("随机种子", "Seed", "シード"));
                    dragging |= ui.add(DragValue::new(&mut unison.seed)).dragged();
                });
                if ui
                    .button(lang.text("重抽成员种子", "Shuffle singers", "メンバーを再抽選"))
                    .clicked()
                {
                    unison.seed = crate::model::member_seed(unison.seed, 0);
                }
            });
    });
    dragging
}

fn slider<T: emath::Numeric>(
    ui: &mut Ui,
    label: &str,
    value: &mut T,
    range: std::ops::RangeInclusive<T>,
    step: f64,
    suffix: &str,
) -> bool {
    ui.label(label);
    ui.add_sized(
        vec2(ui.available_width(), 24.0),
        Slider::new(value, range)
            .clamping(SliderClamping::Edits)
            .step_by(step)
            .suffix(suffix),
    )
    .dragged()
}

fn stage(
    ui: &mut Ui,
    unison: &mut Unison,
    accent: Color32,
    locked: bool,
    lang: UiLanguage,
) -> bool {
    let width = ui.available_width().max(1.0);
    let (rect, _) = ui.allocate_exact_size(vec2(width, 112.0), Sense::hover());
    let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    painter.rect_filled(rect, 4, CANVAS);
    // Keep the stage usable in very narrow docked panels.
    let area = rect.shrink2(vec2((rect.width() * 0.2).min(13.0), 13.0));
    for row in 0..=3 {
        let line = lerp(area.y_range(), row as f32 / 3.0);
        painter.hline(area.x_range(), line, Stroke::new(0.8, EDGE));
    }
    painter.vline(area.center().x, area.y_range(), Stroke::new(0.8, EDGE));
    painter.text(
        area.left_bottom(),
        Align2::LEFT_BOTTOM,
        "L",
        FontId::monospace(9.0),
        MUTED,
    );
    painter.text(
        area.right_bottom(),
        Align2::RIGHT_BOTTOM,
        "R",
        FontId::monospace(9.0),
        MUTED,
    );

    let count = usize::from(unison.members);
    let spacing = unison.spacing;
    let mut dragging = false;
    for (index, position) in unison.positions[..count].iter_mut().enumerate() {
        let center = |[x, y]: [f32; 2]| {
            pos2(
                lerp(area.x_range(), (x * spacing + 1.0) * 0.5),
                lerp(area.y_range(), 1.0 - y),
            )
        };
        let can_drag = !locked;
        let response = ui.interact(
            Rect::from_center_size(center(*position), Vec2::splat(21.0)),
            ui.make_persistent_id(("singer", index)),
            if can_drag {
                Sense::drag()
            } else {
                Sense::hover()
            },
        );
        if can_drag
            && response.dragged()
            && let Some(pointer) = response.interact_pointer_pos()
        {
            // At zero width all singers are centered acoustically. Preserve
            // their stored horizontal positions but still allow depth edits.
            if spacing > f32::EPSILON {
                position[0] = ((2.0 * (pointer.x - area.left()) / area.width().max(1.0) - 1.0)
                    / spacing)
                    .clamp(-1.0, 1.0);
            }
            position[1] = (1.0 - (pointer.y - area.top()) / area.height().max(1.0))
                .clamp(0.0, 1.0);
            dragging = true;
        }
        let color = if index == 0 {
            accent
        } else {
            let [r, g, b, _] = crate::model::TrackColor::PALETTE[(index * 5) % 12].1.rgba();
            Color32::from_rgb(r, g, b)
        };
        let point = center(*position);
        painter.circle_filled(point, 8.0, color);
        painter.text(
            point,
            Align2::CENTER_CENTER,
            index + 1,
            FontId::monospace(10.0),
            foreground(color),
        );
        if can_drag {
            response
                .on_hover_cursor(CursorIcon::Grab)
                .on_hover_text(lang.text(
                    "拖动调整站位",
                    "Drag to move singer",
                    "ドラッグして配置を調整",
                ));
        }
    }
    dragging
}

fn formation(unison: &mut Unison, two_rows: bool) {
    let count = usize::from(unison.members);
    let front = if two_rows { count.div_ceil(2) } else { count };
    let (front_row, back_row) = unison.positions[..count].split_at_mut(front);
    for (row, depth) in [(front_row, 0.2), (back_row, 0.62)] {
        let length = row.len();
        for (index, position) in row.iter_mut().enumerate() {
            let x = if length == 1 {
                0.0
            } else {
                1.8 * index as f32 / (length - 1) as f32 - 0.9
            };
            *position = [x, depth];
        }
    }
}
