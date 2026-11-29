use crate::{
    model::Unison,
    ui::{settings::UiLanguage, theme::*},
};
use eframe::egui::*;

pub(super) fn show(
    ui: &mut Ui,
    id: u64,
    settings: &mut Unison,
    accent: Color32,
    lang: UiLanguage,
) -> bool {
    let mut dragging = false;
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(17.0), Sense::hover());
        crate::ui::icons::Icon::Stage.paint(ui, rect, accent);
        ui.heading(lang.text("齐唱与舞台", "Unison and stage", "ユニゾンとステージ"));
    });
    ui.horizontal_wrapped(|ui| {
        ui.label(lang.text("人数", "Singers", "人数"));
        ui.add(DragValue::new(&mut settings.members).range(1..=10));
    });
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 120.0), Sense::hover());
    ui.painter().rect_filled(rect, 4, CANVAS);
    let stage = rect.shrink(12.0);
    let count = usize::from(settings.members);
    for row in 0..=4 {
        let y = lerp(stage.y_range(), row as f32 / 4.0);
        ui.painter()
            .hline(stage.x_range(), y, Stroke::new(1.0, EDGE));
    }
    ui.painter()
        .vline(stage.center().x, stage.y_range(), Stroke::new(1.0, EDGE));
    for (index, position) in settings.positions[..count].iter_mut().enumerate() {
        let center = pos2(
            lerp(stage.x_range(), (position[0] + 1.0) * 0.5),
            lerp(stage.y_range(), 1.0 - position[1]),
        );
        let response = ui.interact(
            Rect::from_center_size(center, Vec2::splat(22.0)),
            ui.make_persistent_id((id, "singer", index)),
            Sense::drag(),
        );
        if response.dragged()
            && let Some(pointer) = response.interact_pointer_pos()
        {
            *position = [
                (2.0 * (pointer.x - stage.left()) / stage.width().max(1.0) - 1.0).clamp(-1.0, 1.0),
                (1.0 - (pointer.y - stage.top()) / stage.height()).clamp(0.0, 1.0),
            ];
        }
        dragging |= response.dragged();
        ui.painter().circle_filled(center, 8.5, accent);
        ui.painter().text(
            center,
            Align2::CENTER_CENTER,
            index + 1,
            FontId::proportional(10.0),
            CANVAS,
        );
    }
    ui.horizontal_wrapped(|ui| {
        if ui.button(lang.text("弧形", "Arc", "弧形")).clicked() {
            settings.positions = Unison::default().positions;
        }
        if ui.button(lang.text("横排", "Line", "横一列")).clicked() {
            for (index, position) in settings.positions[..count].iter_mut().enumerate() {
                let x = if count == 1 {
                    0.0
                } else {
                    index as f32 * 2.0 / (count - 1) as f32 - 1.0
                };
                *position = [x, 0.18];
            }
        }
    });
    ui.collapsing(
        lang.text("高级离散", "Advanced spread", "詳細なばらつき"),
        |ui| {
            for (label, value, max, suffix) in [
                (
                    lang.text("间距", "Spacing", "間隔"),
                    &mut settings.spacing,
                    1.0,
                    "",
                ),
                (
                    lang.text("音准", "Pitch", "音程"),
                    &mut settings.pitch_cents,
                    50.0,
                    " ct",
                ),
                (
                    lang.text("时间", "Timing", "タイミング"),
                    &mut settings.timing_ms,
                    80.0,
                    " ms",
                ),
                (
                    lang.text("性别", "Gender", "ジェンダー"),
                    &mut settings.gender,
                    1.0,
                    "",
                ),
                (
                    lang.text("房间深度", "Depth", "奥行き"),
                    &mut settings.depth,
                    1.0,
                    "",
                ),
            ] {
                ui.horizontal_wrapped(|ui| {
                    ui.label(label);
                    dragging |= ui
                        .add(
                            DragValue::new(value)
                                .range(0.0..=max)
                                .speed(max / 100.0)
                                .suffix(suffix),
                        )
                        .dragged();
                });
            }
            ui.horizontal_wrapped(|ui| {
                ui.label(lang.text("随机种子", "Seed", "シード"));
                dragging |= ui.add(DragValue::new(&mut settings.seed)).dragged();
            });
        },
    );
    dragging
}
