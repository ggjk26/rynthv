use crate::{
    model::{ReverbCharacter, VocalEffects},
    ui::settings::UiLanguage,
};
use eframe::egui::{ComboBox, Ui};

struct Preset {
    name: [&'static str; 3],
    character: ReverbCharacter,
    mix: f32,
    decay: f32,
    pre_delay_ms: f32,
}

impl Preset {
    const fn new(
        name: [&'static str; 3],
        character: ReverbCharacter,
        mix: f32,
        decay: f32,
        pre_delay_ms: f32,
    ) -> Self {
        Self {
            name,
            character,
            mix,
            decay,
            pre_delay_ms,
        }
    }

    fn label(&self, lang: UiLanguage) -> &'static str {
        let [zh, en, ja] = self.name;
        lang.text(zh, en, ja)
    }

    fn matches(&self, effects: &VocalEffects) -> bool {
        self.character == effects.reverb_character
            && self.mix == effects.reverb
            && self.decay == effects.decay
            && self.pre_delay_ms == effects.pre_delay_ms
    }

    fn apply(&self, effects: &mut VocalEffects) {
        effects.reverb_character = self.character;
        effects.reverb = self.mix;
        effects.decay = self.decay;
        effects.pre_delay_ms = self.pre_delay_ms;
    }
}

const PRESETS: &[Preset] = {
    use ReverbCharacter::*;
    &[
        Preset::new(["关闭", "Off", "オフ"], Standard, 0.0, 1.2, 0.0),
        Preset::new(["录音室", "Studio", "スタジオ"], Standard, 0.18, 0.65, 0.0),
        Preset::new(["舞台", "Stage", "ステージ"], Standard, 0.28, 1.6, 12.0),
        Preset::new(["大厅", "Hall", "ホール"], Standard, 0.38, 3.6, 25.0),
        Preset::new(
            ["留声机", "Gramophone", "蓄音機"],
            Gramophone,
            0.88,
            0.3,
            0.0,
        ),
        Preset::new(["天台", "Rooftop", "屋上"], Rooftop, 0.3, 0.45, 4.0),
        Preset::new(["广场", "Plaza", "広場"], Plaza, 0.43, 0.85, 10.0),
        Preset::new(["礼堂", "Auditorium", "講堂"], Auditorium, 0.34, 2.25, 18.0),
        Preset::new(
            ["楼梯间", "Stairwell", "階段室"],
            Stairwell,
            0.42,
            1.45,
            6.0,
        ),
        Preset::new(["板式混响", "Plate", "プレート"], Plate, 0.31, 1.9, 6.0),
        Preset::new(
            ["大教堂", "Cathedral", "大聖堂"],
            Cathedral,
            0.44,
            4.8,
            36.0,
        ),
    ]
};

pub(super) fn show_presets(ui: &mut Ui, effects: &mut VocalEffects, lang: UiLanguage) {
    let custom = lang.text("自定义", "Custom", "カスタム");
    let name = if let Some(preset) = PRESETS.iter().find(|preset| preset.matches(effects)) {
        preset.label(lang).to_owned()
    } else if effects.reverb_character != ReverbCharacter::Standard
        && let Some(preset) = PRESETS
            .iter()
            .find(|preset| preset.character == effects.reverb_character)
    {
        format!("{} · {custom}", preset.label(lang))
    } else {
        custom.to_owned()
    };

    ComboBox::from_id_salt("reverb-preset")
        .width(ui.available_width())
        .selected_text(name)
        .show_ui(ui, |ui| {
            for preset in PRESETS {
                if ui
                    .selectable_label(preset.matches(effects), preset.label(lang))
                    .clicked()
                {
                    preset.apply(effects);
                }
            }
        });
}
