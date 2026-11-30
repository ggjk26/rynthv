use super::canvas;
use crate::{
    model::VocalEffects,
    ui::{numeric, settings::UiLanguage, theme::*},
};
use eframe::egui::{collapsing_header::CollapsingState, *};

pub(super) fn show(
    ui: &mut Ui,
    effects: &mut VocalEffects,
    accent: Color32,
    lang: UiLanguage,
    meter: [f32; 2],
    playing: bool,
) -> bool {
    let defaults = VocalEffects::default();
    let mut dragging = section(
        ui,
        "de-esser",
        lang.text("齿音柔化", "De-esser", "ディエッサー"),
        None,
        |ui| {
            knobs(
                ui,
                accent,
                lang,
                &mut [(
                    lang.text("最大衰减", "Max reduction", "最大減衰"),
                    Knob::new(
                        &mut effects.de_ess_db,
                        (0.0, 9.0),
                        defaults.de_ess_db,
                        0.5,
                        "dB",
                    ),
                )],
            )
        },
    );

    dragging |= section(
        ui,
        "room",
        lang.text("房间", "Room", "空間"),
        None,
        |ui| {
            knobs(
                ui,
                accent,
                lang,
                &mut [(
                    lang.text("早反射", "Reflections", "初期反射"),
                    Knob::percent(&mut effects.room, defaults.room),
                )],
            )
        },
    );

    let mut eq_enabled = effects.eq_enabled;
    dragging |= section(
        ui,
        "eq",
        lang.text("四段均衡", "4-band EQ", "4バンド EQ"),
        Some(&mut eq_enabled),
        |ui| canvas::eq(ui, effects, accent, lang),
    );
    effects.eq_enabled = eq_enabled;

    let mut compressor = effects.compressor;
    dragging |= section(
        ui,
        "compressor",
        lang.text("压缩器", "Compressor", "コンプレッサー"),
        Some(&mut compressor),
        |ui| {
            let graph = canvas::compressor(ui, effects, accent, meter, playing);
            let controls = knobs(
                ui,
                accent,
                lang,
                &mut [
                    (
                        lang.text("阈值", "Threshold", "しきい値"),
                        Knob::new(
                            &mut effects.threshold,
                            (-60.0, 0.0),
                            defaults.threshold,
                            1.0,
                            "dB",
                        ),
                    ),
                    (
                        lang.text("压缩比", "Ratio", "レシオ"),
                        Knob::new(&mut effects.ratio, (1.0, 20.0), defaults.ratio, 0.5, ":1"),
                    ),
                    (
                        lang.text("起音", "Attack", "アタック"),
                        Knob::new(
                            &mut effects.attack_ms,
                            (1.0, 100.0),
                            defaults.attack_ms,
                            1.0,
                            "ms",
                        ),
                    ),
                    (
                        lang.text("释放", "Release", "リリース"),
                        Knob::new(
                            &mut effects.release_ms,
                            (20.0, 500.0),
                            defaults.release_ms,
                            10.0,
                            "ms",
                        ),
                    ),
                ],
            );
            graph || controls
        },
    );
    effects.compressor = compressor;

    dragging |= section(
        ui,
        "reverb",
        lang.text("混响", "Reverb", "リバーブ"),
        None,
        |ui| {
            reverb_preset(ui, effects, lang);
            knobs(
                ui,
                accent,
                lang,
                &mut [
                    (
                        lang.text("预延迟", "Pre-delay", "プリディレイ"),
                        Knob::new(
                            &mut effects.pre_delay_ms,
                            (0.0, 100.0),
                            defaults.pre_delay_ms,
                            2.0,
                            "ms",
                        ),
                    ),
                    (
                        lang.text("衰减", "Decay", "減衰"),
                        Knob::new(&mut effects.decay, (0.2, 5.0), defaults.decay, 0.1, "s"),
                    ),
                    (
                        lang.text("混响量", "Reverb mix", "リバーブ量"),
                        Knob::percent(&mut effects.reverb, defaults.reverb),
                    ),
                ],
            )
        },
    );

    ui.separator();
    if ui
        .add_enabled(
            *effects != defaults,
            Button::new(lang.text("重置全部效果", "Reset effects", "エフェクトを初期化")),
        )
        .clicked()
    {
        *effects = defaults;
    }
    dragging
}

fn section(
    ui: &mut Ui,
    id: &str,
    label: &str,
    enabled: Option<&mut bool>,
    content: impl FnOnce(&mut Ui) -> bool,
) -> bool {
    ui.separator();
    let state = CollapsingState::load_with_default_open(ui.ctx(), ui.make_persistent_id(id), true);
    let mut title_clicked = false;
    let mut header = state.show_header(ui, |ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if let Some(enabled) = enabled {
                ui.checkbox(enabled, "").on_hover_text(label);
            }
            title_clicked = ui
                .add_sized(
                    vec2(ui.available_width(), 20.0),
                    Label::new(RichText::new(label).strong())
                        .truncate()
                        .halign(Align::Min)
                        .sense(Sense::click()),
                )
                .clicked();
        });
    });
    // Clicking the title folds the section. The checkbox only toggles DSP.
    if title_clicked {
        header.toggle();
    }
    header
        .body_unindented(content)
        .2
        .is_some_and(|body| body.inner)
}

fn reverb_preset(ui: &mut Ui, effects: &mut VocalEffects, lang: UiLanguage) {
    let presets = [
        (lang.text("关闭", "Off", "オフ"), (0.0, 1.2, 0.0)),
        (lang.text("录音室", "Studio", "スタジオ"), (0.18, 0.65, 0.0)),
        (lang.text("舞台", "Stage", "ステージ"), (0.28, 1.6, 12.0)),
        (lang.text("大厅", "Hall", "ホール"), (0.38, 3.6, 25.0)),
    ];
    let mut values = (effects.reverb, effects.decay, effects.pre_delay_ms);
    let name = presets
        .iter()
        .find(|(_, preset)| *preset == values)
        .map_or(lang.text("自定义", "Custom", "カスタム"), |(name, _)| *name);
    ComboBox::from_id_salt("reverb-preset")
        .width(ui.available_width())
        .selected_text(name)
        .show_ui(ui, |ui| {
            for (name, preset) in presets {
                ui.selectable_value(&mut values, preset, name);
            }
        });
    (effects.reverb, effects.decay, effects.pre_delay_ms) = values;
}

pub(super) struct Knob<'a> {
    value: &'a mut f32,
    range: (f64, f64),
    reset: f64,
    step: f64,
    unit: &'static str,
    scale: f64,
}

impl<'a> Knob<'a> {
    pub(super) fn new(
        value: &'a mut f32,
        range: (f64, f64),
        reset: f32,
        step: f64,
        unit: &'static str,
    ) -> Self {
        Self {
            value,
            range,
            reset: f64::from(reset),
            step,
            unit,
            scale: 1.0,
        }
    }

    fn percent(value: &'a mut f32, reset: f32) -> Self {
        Self {
            scale: 100.0,
            ..Self::new(value, (0.0, 100.0), reset * 100.0, 2.0, "%")
        }
    }

    fn show(&mut self, ui: &mut Ui, label: &str, accent: Color32, lang: UiLanguage) -> bool {
        let width = ui.available_width();
        let (rect, _) = ui.allocate_exact_size(vec2(width, 48.0), Sense::hover());
        let mut value = f64::from(*self.value) * self.scale;
        let response = numeric::knob(
            ui,
            ui.make_persistent_id(label),
            pos2(rect.center().x, rect.top() + 14.0),
            11.0,
            &mut value,
            numeric::Spec {
                range: self.range,
                step: self.step,
                fine_step: self.step / 5.0,
                decimals: if self.step >= 1.0 { 1 } else { 2 },
                unit: self.unit,
                reset: self.reset,
                accent,
                snap_input: false,
            },
            lang,
        );
        ui.put(
            Rect::from_min_max(pos2(rect.left(), rect.top() + 30.0), rect.max),
            Label::new(RichText::new(label).small())
                .truncate()
                .halign(Align::Center),
        )
        .on_hover_text(format!("{label} · {value:.2}{}", self.unit));
        if response.changed {
            *self.value = (value / self.scale) as f32;
        }
        response.active
    }
}

pub(super) fn knobs(
    ui: &mut Ui,
    accent: Color32,
    lang: UiLanguage,
    controls: &mut [(&str, Knob<'_>)],
) -> bool {
    let columns = if controls.len() == 3 && ui.available_width() >= 180.0 {
        3
    } else {
        2
    };
    let columns = columns.min(controls.len());
    let mut dragging = false;
    for row in controls.chunks_mut(columns) {
        ui.columns(columns, |ui| {
            for ((label, knob), cell) in row.iter_mut().zip(ui) {
                dragging |= knob.show(cell, label, accent, lang);
            }
        });
    }
    dragging
}
