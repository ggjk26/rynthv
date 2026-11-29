mod canvas;
mod stage;

use crate::{
    app::App,
    model::{EntityId, Unison, VocalEffects},
    ui::{settings::UiLanguage, theme::*, track_color::TrackColors},
};
use eframe::egui::*;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Control {
    Effects,
    Unison,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Edit {
    track: EntityId,
    control: Control,
}

#[derive(Clone, Copy)]
struct PendingEdit {
    target: Edit,
    revision: u64,
}

fn edit_id() -> Id {
    Id::new("vocal-track-controls-edit")
}

impl Edit {
    fn enabled(self, app: &App, ui: &Ui) -> bool {
        !app.editor.is_editing() || self.pending(app, ui.ctx())
    }

    fn pending(self, app: &App, ctx: &Context) -> bool {
        ctx.data(|data| data.get_temp::<PendingEdit>(edit_id()))
            .is_some_and(|pending| {
                pending.target == self && pending.revision == app.editor.revision
            })
    }

    fn apply(self, app: &mut App, ui: &Ui, effects: VocalEffects, unison: Unison, dragging: bool) {
        if !self.enabled(app, ui) {
            return;
        }
        let track = app.editor.current_track();
        if (track.effects, track.unison) != (effects, unison) && effects.valid() && unison.valid() {
            let label = match self.control {
                Control::Effects => "调整人声效果",
                Control::Unison => "调整齐唱",
            };
            app.editor.begin(label);
            let track = app
                .editor
                .project
                .tracks
                .iter_mut()
                .find(|track| track.id == self.track)
                .expect("selected track exists");
            track.effects = effects;
            track.unison = unison;
            app.synthesis.preview_effects(self.track, effects, unison);
            ui.data_mut(|data| {
                data.insert_temp(
                    edit_id(),
                    PendingEdit {
                        target: self,
                        revision: app.editor.revision,
                    },
                )
            });
        }
        if !dragging && self.pending(app, ui.ctx()) {
            finish_edit(app, ui.ctx());
        }
    }
}

pub(crate) fn show_unison(app: &mut App, ui: &mut Ui) {
    let track = app.editor.current_track();
    let edit = Edit {
        track: track.id,
        control: Control::Unison,
    };
    let (effects, mut unison) = (track.effects, track.unison);
    let accent = TrackColors::new(track).accent;
    let dragging = ui
        .add_enabled_ui(edit.enabled(app, ui), |ui| {
            stage::show(
                ui,
                edit.track,
                &mut unison,
                accent,
                app.preferences.language,
            )
        })
        .inner;
    edit.apply(app, ui, effects, unison, dragging);
}

pub(super) fn show(app: &mut App, ui: &mut Ui) {
    let lang = app.preferences.language;
    let track = app.editor.current_track();
    let edit = Edit {
        track: track.id,
        control: Control::Effects,
    };
    let accent = TrackColors::new(track).accent;
    let (mut effects, unison) = (track.effects, track.unison);
    let defaults = VocalEffects::default();
    let mut dragging = false;
    let enabled = edit.enabled(app, ui);
    super::controls::padded(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 7.0;
        ui.horizontal(|ui| {
            let (indicator, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
            ui.painter().circle_filled(indicator.center(), 3.0, accent);
            ui.add(Label::new(&track.name).truncate())
                .on_hover_text(&track.name);
        });
        ui.add_enabled_ui(enabled, |ui| {
            ui.push_id(edit.track, |ui| {
                effect_section(ui, "room", lang.text("房间", "Room", "空間"), |ui| {
                    dragging |= value_control(
                        ui,
                        lang.text("早反射", "Reflections", "初期反射"),
                        &mut effects.room,
                        0.0..=1.0,
                        defaults.room,
                        accent,
                        lang,
                    )
                    .active;
                });
                effect_section(
                    ui,
                    "eq",
                    lang.text("四段均衡", "4-band EQ", "4バンド EQ"),
                    |ui| {
                        ui.checkbox(
                            &mut effects.eq_enabled,
                            lang.text("启用均衡", "Enable EQ", "EQ を有効にする"),
                        );
                        dragging |= canvas::eq(ui, &mut effects, accent, lang);
                    },
                );
                effect_section(
                    ui,
                    "compressor",
                    lang.text("压缩器", "Compressor", "コンプレッサー"),
                    |ui| {
                        ui.checkbox(
                            &mut effects.compressor,
                            lang.text(
                                "启用压缩",
                                "Enable compressor",
                                "コンプレッサーを有効にする",
                            ),
                        );
                        dragging |= canvas::compressor(
                            ui,
                            &mut effects,
                            accent,
                            edit.track,
                            app.synthesis.effects_meter(edit.track),
                            app.editor.transport.playing,
                        );
                        for (label, value, range, reset) in [
                            (
                                lang.text("阈值", "Threshold", "しきい値"),
                                &mut effects.threshold,
                                -60.0..=0.0,
                                defaults.threshold,
                            ),
                            (
                                lang.text("压缩比", "Ratio", "レシオ"),
                                &mut effects.ratio,
                                1.0..=20.0,
                                defaults.ratio,
                            ),
                        ] {
                            dragging |=
                                value_control(ui, label, value, range, reset, accent, lang).active;
                        }
                    },
                );
                effect_section(
                    ui,
                    "reverb",
                    lang.text("混响", "Reverb", "リバーブ"),
                    |ui| {
                        let presets = [
                            (lang.text("关闭", "Off", "オフ"), 0.0, 1.2),
                            (lang.text("录音室", "Studio", "スタジオ"), 0.18, 0.65),
                            (lang.text("舞台", "Stage", "ステージ"), 0.28, 1.6),
                            (lang.text("大厅", "Hall", "ホール"), 0.38, 3.6),
                        ];
                        let active = |wet, decay| effects.reverb == wet && effects.decay == decay;
                        let name = presets
                            .iter()
                            .find(|&&(_, wet, decay)| active(wet, decay))
                            .map_or(
                                lang.text("自定义", "Custom", "カスタム"),
                                |&(label, _, _)| label,
                            );
                        ComboBox::from_id_salt("reverb-preset")
                            .width(ui.available_width())
                            .selected_text(name)
                            .show_ui(ui, |ui| {
                                for (label, wet, decay) in presets {
                                    if ui
                                        .selectable_label(
                                            effects.reverb == wet && effects.decay == decay,
                                            label,
                                        )
                                        .clicked()
                                    {
                                        (effects.reverb, effects.decay) = (wet, decay);
                                    }
                                }
                            });
                        for (label, value, range, reset) in [
                            (
                                lang.text("混响量", "Reverb mix", "リバーブ量"),
                                &mut effects.reverb,
                                0.0..=1.0,
                                defaults.reverb,
                            ),
                            (
                                lang.text("衰减", "Decay", "減衰"),
                                &mut effects.decay,
                                0.2..=5.0,
                                defaults.decay,
                            ),
                        ] {
                            dragging |=
                                value_control(ui, label, value, range, reset, accent, lang).active;
                        }
                    },
                );
                if ui
                    .button(lang.text("重置全部效果", "Reset effects", "エフェクトを初期化"))
                    .clicked()
                {
                    effects = defaults;
                }
            });
        });
    });
    edit.apply(app, ui, effects, unison, dragging);
}

fn effect_section(ui: &mut Ui, id: &str, label: &str, content: impl FnOnce(&mut Ui)) {
    ui.separator();
    CollapsingHeader::new(RichText::new(label).strong())
        .id_salt(id)
        .default_open(true)
        .show_unindented(ui, content);
}

pub(crate) fn end_frame(app: &mut App, ctx: &Context) {
    let Some(pending) = ctx.data(|data| data.get_temp::<PendingEdit>(edit_id())) else {
        return;
    };
    if pending.revision != app.editor.revision || !app.editor.is_editing() {
        ctx.data_mut(|data| data.remove::<PendingEdit>(edit_id()));
    } else if pending.target.track != app.editor.track
        || ctx.input(|input| !input.pointer.primary_down())
    {
        finish_edit(app, ctx);
    }
}

fn finish_edit(app: &mut App, ctx: &Context) {
    app.editor.finish();
    ctx.data_mut(|data| data.remove::<PendingEdit>(edit_id()));
}

fn value_control(
    ui: &mut Ui,
    label: &str,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    reset: f32,
    accent: Color32,
    lang: UiLanguage,
) -> crate::ui::numeric::ControlResponse {
    use crate::ui::numeric::{self, Spec};
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 35.0), Sense::hover());
    let id = ui.make_persistent_id(label);
    let mut next = f64::from(*value);
    let step = f64::from(range.end() - range.start()) / 50.0;
    let control = numeric::knob(
        ui,
        id,
        pos2(rect.right() - 29.0, rect.center().y),
        12.0,
        &mut next,
        Spec {
            range: (f64::from(*range.start()), f64::from(*range.end())),
            step,
            fine_step: step / 5.0,
            decimals: 2,
            unit: "",
            reset: f64::from(reset),
            accent,
            snap_input: false,
        },
        lang,
    );
    ui.painter().text(
        rect.left_center(),
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(12.0),
        TEXT,
    );
    if control.changed {
        *value = next as f32;
    }
    control
}
