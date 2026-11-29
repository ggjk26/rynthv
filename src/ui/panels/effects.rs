mod canvas;
mod stage;

use crate::{
    app::App,
    model::VocalEffects,
    ui::{settings::UiLanguage, theme::*, track_color::TrackColors},
};
use eframe::egui::*;

pub(super) fn show(app: &mut App, ui: &mut Ui) {
    let lang = app.preferences.language;
    let track = app.editor.current_track();
    let (id, accent) = (track.id, TrackColors::new(track).accent);
    let (before, stage_before) = (track.effects, track.unison);
    let (mut effects, mut unison) = (before, stage_before);
    let mut commits = false;
    let mut dragging = false;
    super::controls::padded(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 6.0;
        ui.heading(lang.text("房间与混响", "Room and reverb", "空間とリバーブ"));
        let defaults = VocalEffects::default();
        for (label, value, range, reset) in [
            (
                lang.text("早反射", "Reflections", "初期反射"),
                &mut effects.room,
                0.0..=1.0,
                defaults.room,
            ),
            (
                lang.text("混响", "Reverb", "リバーブ"),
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
            let result = value_control(ui, label, value, range, reset, accent, lang);
            commits |= result.finished || result.cancelled;
            dragging |= result.active;
        }
        ComboBox::from_id_salt(("reverb", id))
            .selected_text(lang.text("混响预设", "Reverb presets", "リバーブプリセット"))
            .show_ui(ui, |ui| {
                for (label, wet, decay) in [
                    (lang.text("关闭", "Off", "オフ"), 0.0, 1.2),
                    (lang.text("录音室", "Studio", "スタジオ"), 0.18, 0.65),
                    (lang.text("舞台", "Stage", "ステージ"), 0.28, 1.6),
                    (lang.text("大厅", "Hall", "ホール"), 0.38, 3.6),
                ] {
                    if ui
                        .selectable_label(effects.reverb == wet && effects.decay == decay, label)
                        .clicked()
                    {
                        (effects.reverb, effects.decay) = (wet, decay);
                        commits = true;
                    }
                }
            });
        ui.separator();
        commits |= ui
            .checkbox(
                &mut effects.eq_enabled,
                lang.text("四段均衡", "4-band EQ", "4バンド EQ"),
            )
            .changed();
        dragging |= canvas::eq(ui, &mut effects, accent);
        ui.separator();
        commits |= ui
            .checkbox(
                &mut effects.compressor,
                lang.text("压缩器", "Compressor", "コンプレッサー"),
            )
            .changed();
        dragging |= canvas::compressor(
            ui,
            &mut effects,
            accent,
            id,
            app.synthesis.effects_meter(id),
            app.editor.transport.playing,
        );
        let ratio = value_control(
            ui,
            lang.text("压缩比", "Ratio", "レシオ"),
            &mut effects.ratio,
            1.0..=20.0,
            defaults.ratio,
            accent,
            lang,
        );
        commits |= ratio.finished || ratio.cancelled;
        dragging |= ratio.active;
        ui.separator();
        dragging |= stage::show(ui, id, &mut unison, accent, lang);
        if ui
            .button(lang.text("重置全部效果", "Reset effects", "エフェクトを初期化"))
            .clicked()
        {
            effects = defaults;
            commits = true;
        }
    });
    let gesture = Id::new("vocal-effects-gesture");
    if effects != before || unison != stage_before {
        app.editor.begin(lang.text(
            "调整人声效果",
            "Adjust vocal effects",
            "歌声エフェクトを調整",
        ));
        if let Some(track) = app
            .editor
            .project
            .tracks
            .iter_mut()
            .find(|track| track.id == id)
        {
            track.effects = effects;
            track.unison = unison;
        }
        app.synthesis.preview_effects(id, effects, unison);
        ui.data_mut(|data| data.insert_temp(gesture, true));
    }
    if (commits || !dragging) && ui.data(|data| data.get_temp::<bool>(gesture).unwrap_or(false)) {
        app.editor.finish();
        ui.data_mut(|data| data.remove::<bool>(gesture));
    }
}

pub(crate) fn end_frame(app: &mut App, ctx: &Context) {
    let id = Id::new("vocal-effects-gesture");
    if ctx.input(|input| !input.pointer.primary_down())
        && ctx.data(|data| data.get_temp::<bool>(id).unwrap_or(false))
    {
        app.editor.finish();
        ctx.data_mut(|data| data.remove::<bool>(id));
    }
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
