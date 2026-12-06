use super::{
    super::{context, family_name, language_name, localized_diagnostic, text, weak},
    feedback, flat_probe,
};
use crate::{
    app::App,
    synthesis::voice::{VoiceAvailability, VoiceCatalogEntry},
};
use eframe::egui::*;

pub(super) fn show(app: &mut App, ui: &mut Ui, entry: &VoiceCatalogEntry) {
    let lang = app.preferences.language;
    ui.spacing_mut().item_spacing.y = 10.0;
    let selection = entry.selection();
    text(ui, format!("{}: {}", lang.text("声库类型", "Voice type", "歌声タイプ"), family_name(entry, lang)));
    if let Some(range) = &entry.pitch_range {
        weak(ui, format!("{}  {range}", lang.text("推荐音域", "Recommended range", "推奨音域")));
    }
    if let Some(config) = app
        .synthesis
        .inventory(&selection)
        .and_then(|voice| voice.configuration.as_ref())
    {
        text(
            ui,
            format!(
                "{}: {}",
                lang.text("支持语言", "Supported languages", "対応言語"),
                config
                    .supported_languages
                    .iter()
                    .map(|s| language_name(s, lang))
                    .collect::<Vec<_>>()
                    .join("、")
            ),
        );
        if !config.styles.is_empty() {
            text(ui, format!("{}: {}", lang.text("唱法", "Vocal styles", "歌唱スタイル"), config.styles.join(" · ")));
        }
    } else if !entry.languages.is_empty() {
        text(
            ui,
            format!(
                "{}: {}",
                lang.text("语言", "Languages", "言語"),
                entry
                    .languages
                    .iter()
                    .map(|s| language_name(s, lang))
                    .collect::<Vec<_>>()
                    .join("、")
            ),
        );
    }
    if !entry.styles.is_empty() {
        text(ui, format!("{}: {}", lang.text("可识别唱法", "Recognized styles", "検出されたスタイル"), entry.styles.join(" · ")));
    }
    if !entry.model_dependencies.is_empty() {
        text(ui, lang.text("模型依赖（仅文件识别，不代表能够合成）：", "Model dependencies (file detection only; synthesis is not guaranteed):", "モデル依存関係（ファイル検出のみで、合成可能とは限りません）："));
        for dependency in &entry.model_dependencies {
            weak(ui, localized_diagnostic(dependency, lang));
        }
    }
    if let VoiceAvailability::Unsupported(reason) = &entry.availability {
        super::super::error_label(ui, localized_diagnostic(reason, lang));
    }
    if entry.database_id.starts_with("svflat:") {
        // A concise, copyable report makes mismatched Flat model installs
        // diagnosable without reading or exporting protected model payloads.
        let mut report = format!(
            "RynthV SV Flat diagnostics\nName: {}\nVersion: {}\nID: {}\nSource: {}\n",
            entry.display_name,
            entry.version_label.as_deref().unwrap_or("-"),
            entry.database_id,
            entry.directory.display(),
        );
        for dependency in &entry.model_dependencies {
            report.push_str("Model: ");
            report.push_str(dependency);
            report.push('\n');
        }
        if let VoiceAvailability::Unsupported(reason) = &entry.availability {
            report.push_str("Synthesis: unsupported\nDetails: ");
            report.push_str(reason);
        }
        if ui
            .button(lang.text(
                "复制 SV Flat 诊断报告",
                "Copy SV Flat diagnostic report",
                "SV Flat 診断レポートをコピー",
            ))
            .clicked()
        {
            ui.ctx().copy_text(report);
        }
    }
    if entry.database_id.starts_with("svflat:") {
        flat_probe::show(app, ui, entry);
    }
    if app.synthesis.inventory(&selection).is_some()
        || app.synthesis.voice_error(&selection).is_some()
    {
        feedback::status(app, ui, &selection);
        if app.synthesis.voice_error(&selection).is_none() {
            context::controls(app, ui, &selection);
        }
    }
    vocoder_override(app,ui,entry);
    feedback::diagnostics(app, ui, entry);
}


fn vocoder_override(app:&mut App,ui:&mut Ui,entry:&VoiceCatalogEntry){
    let lang=app.preferences.language;
    let key=entry.selection();
    let chosen=app.synthesis.library.settings.vocoder_override(&key).map(std::path::Path::to_path_buf);
    ui.separator();
    text(ui,lang.text("声码器（实验性）","Vocoder (experimental)","ボコーダー（実験的）"));
    weak(ui,lang.text(
        "仅替换此声库版本的声码器。支持独立 DNNI v1/v2/v3，必须与原声码器条件结构一致；不保证音质匹配。",
        "Replace only this voice revision's vocoder. Standalone DNNI v1/v2/v3 must match the original conditioning structure; audio quality is not guaranteed.",
        "この歌声バージョンのボコーダーのみを置換します。独立した DNNI v1/v2/v3 の条件構造が一致する必要があり、音質は保証されません。"));
    let source=chosen.as_ref().map_or_else(String::new,|p|p.to_string_lossy().into_owned());
    let id=ui.make_persistent_id(("vocoder-path",&key.database_id,key.revision));
    let mut draft=ui.ctx().data_mut(|data|{
        if data.get_temp::<String>(id.with("source")).as_deref()!=Some(source.as_str()){
            data.insert_temp(id.with("source"),source.clone());
            data.insert_temp(id.with("draft"),source.clone());
        }
        data.get_temp::<String>(id.with("draft")).unwrap_or(source.clone())
    });
    if let Some(info)=app.synthesis.inventory(&key).and_then(|inventory|inventory.vocoder_override.as_ref()){
        weak(ui,format!("{}: {}",lang.text("已加载","Loaded","読み込み済み"),info.path.display()));
        weak(ui,format!("SHA-256: {}",info.sha256));
    }else if chosen.is_none(){
        weak(ui,lang.text("使用原始声码器","Using original vocoder","元のボコーダーを使用"));
    }else{
        weak(ui,lang.text("已配置，加载歌声时验证","Configured; validated when the voice loads","設定済み、歌声の読み込み時に検証"));
    }
    let mut selected=None;
    ui.horizontal_wrapped(|ui|{
        let edit=ui.add(TextEdit::singleline(&mut draft).desired_width((ui.available_width()-120.0).max(80.0))
            .hint_text(lang.text("粘贴 .dnni 文件路径","Paste .dnni path",".dnni ファイルパス")));
        let enabled=entry.availability.is_loadable()&&!app.synthesis.library.is_scanning();
        if ui.add_enabled(enabled,Button::new(lang.text("应用","Apply","適用"))).clicked()
            ||(enabled&&edit.lost_focus()&&ui.input(|i|i.key_pressed(Key::Enter))){
            let path=draft.trim().trim_matches('"').trim();
            selected=Some((!path.is_empty()).then(||std::path::PathBuf::from(path)));
        }
        if ui.add_enabled(enabled,Button::new(lang.text("浏览…","Browse…","参照…"))).clicked(){
            let mut dialog=rfd::FileDialog::new().add_filter("DNNI",&["dnni"]);
            if let Some(parent)=chosen.as_deref().and_then(std::path::Path::parent){dialog=dialog.set_directory(parent);}
            if let Some(path)=dialog.pick_file(){selected=Some(Some(path));}
        }
        if ui.add_enabled(chosen.is_some(),Button::new(lang.text("恢复原始","Restore original","元に戻す"))).clicked(){
            selected=Some(None);
        }
    });
    ui.ctx().data_mut(|data|data.insert_temp(id.with("draft"),draft));
    if let Some(path)=selected{
        match app.synthesis.set_voice_vocoder(key,path){
            Ok(())=>app.status=lang.text("声码器设置已保存，声库将重新加载","Vocoder setting saved; reloading voices","ボコーダー設定を保存し、歌声を再読み込みします").into(),
            Err(error)=>app.error=Some(error),
        }
    }
}
