use crate::{app::App, model::SingingStyle, ui::settings::UiLanguage};
use eframe::egui::{ComboBox, Ui};

pub(super) fn show(app: &mut App, ui: &mut Ui) {
    let lang = app.preferences.language;
    let track = app.editor.current_track();
    if track.is_instrumental() {
        return;
    }
    let id = track.id;
    let initial = track.singing_style;
    let mut settings = initial;

    ui.add_enabled_ui(!app.editor.is_editing(), |ui| {
        ui.push_id(id, |ui| {
            ComboBox::from_id_salt("native-performance-style")
                .width(ui.available_width())
                .selected_text(name(initial.preset, lang))
                .show_ui(ui, |ui| {
                    for preset in SingingStyle::ALL {
                        ui.selectable_value(&mut settings.preset, preset, name(preset, lang))
                            .on_hover_text(description(preset, lang));
                    }
                })
                .response
                .on_hover_text(description(settings.preset, lang));
            if settings.preset != SingingStyle::Off {
                ui.label(lang.text("强度", "Intensity", "強さ"));
                ComboBox::from_id_salt("native-style-intensity")
                    .width(ui.available_width())
                    .selected_text(format!("{:.0}%", 100.0 * settings.strength))
                    .show_ui(ui, |ui| {
                        for strength in [0.35, 0.55, 0.75, 1.0] {
                            ui.selectable_value(
                                &mut settings.strength,
                                strength,
                                format!("{:.0}%", 100.0 * strength),
                            );
                        }
                    });
            }
            if settings.preset == SingingStyle::GuoyinTransition {
                ui.checkbox(
                    &mut settings.retain_older_initials,
                    lang.text("保留部分尖音", "Retain selected old initials", "一部の尖音を残す"),
                )
                .on_hover_text(lang.text(
                    "部分汉字区分尖团音，例如「酒」和「九」。可关闭以使用现代普通话发音。",
                    "Distinguishes the initials of selected Hanzi such as 酒 and 九. Turn off for modern Mandarin pronunciation.",
                    "「酒」と「九」など、一部の漢字の尖団音を区別します。オフにすると現代標準中国語の発音になります。",
                ));
            }
        });
    });

    if settings != initial {
        app.commit_lyric();
        app.editor.begin("调整 RynthV 演唱风格");
        app.editor
            .project
            .tracks
            .iter_mut()
            .find(|track| track.id == id)
            .expect("selected track exists")
            .singing_style = settings;
        app.editor.finish();
    }
}

fn name(preset: SingingStyle, lang: UiLanguage) -> &'static str {
    match preset {
        SingingStyle::Off => lang.text("关闭", "Off", "オフ"),
        SingingStyle::GuoyinTransition => lang.text(
            "国音过渡 · 约 1930–40",
            "Guoyin transition · c. 1930–40",
            "国音の過渡期 · 1930–40年頃",
        ),
        SingingStyle::ShanghaiShidaiqu => {
            lang.text("海派时代曲", "Shanghai shidaiqu", "上海時代曲")
        }
        SingingStyle::MandopopBallad => lang.text("华语抒情", "Mandopop ballad", "華語バラード"),
        SingingStyle::ClassicSoul => lang.text("经典灵魂乐", "Classic soul", "クラシック・ソウル"),
        SingingStyle::ContemporaryRnb => lang.text("现代 R&B", "Contemporary R&B", "現代 R&B"),
    }
}

fn description(preset: SingingStyle, lang: UiLanguage) -> &'static str {
    match preset {
        SingingStyle::Off => lang.text(
            "使用原有歌声设置。",
            "Use the existing voice settings.",
            "現在の歌声設定を使用します。",
        ),
        SingingStyle::GuoyinTransition => lang.text(
            "普通话 · 清晰起音、克制的滑音与晚起颤音。",
            "Mandarin · Defined attacks, restrained slides and delayed vibrato.",
            "中国語 · 明瞭な立ち上がり、控えめなしゃくり、遅めのビブラート。",
        ),
        SingingStyle::ShanghaiShidaiqu => lang.text(
            "普通话 · 受 1930–40 年代时代曲启发，采用灵巧的滑音、较快的颤音和轻巧的转音。",
            "Mandarin · Agile slides, quick vibrato and light pitch turns inspired by 1930s–40s shidaiqu.",
            "中国語 · 軽快なしゃくり、速いビブラート、小さなターン。",
        ),
        SingingStyle::MandopopBallad => lang.text(
            "普通话 · 柔起音、渐入颤音和渐弱收尾。",
            "Mandarin · Soft attacks, growing vibrato and tapered endings.",
            "中国語 · 柔らかな立ち上がり、徐々にかかるビブラートと弱めの語尾。",
        ),
        SingingStyle::ClassicSoul => lang.text(
            "英语 · 受 1960–70 年代灵魂乐启发，采用更强的起音、宽颤音和句尾下滑。",
            "English · Stronger attacks, broad vibrato and falling releases inspired by 1960s–70s soul.",
            "英語 · 1960〜70年代のソウルをイメージした強い立ち上がり、広いビブラート、下がる語尾。",
        ),
        SingingStyle::ContemporaryRnb => lang.text(
            "英语 · 更连贯的滑音、柔起音和长音句尾转音。",
            "English · Connected slides, soft attacks and turns at the ends of long notes.",
            "英語 · 滑らかな音のつながり、柔らかな立ち上がり、ロングトーン末尾のターン。",
        ),
    }
}
