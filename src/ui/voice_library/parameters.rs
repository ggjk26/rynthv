mod interaction;

pub(crate) use interaction::end_frame;

use super::{error_label, weak, widgets};
use crate::{
    app::App,
    editor::{VoiceEditParameter, VoiceParameterState},
    model::{VocalModeValues, VoiceParameter},
};
use eframe::egui::*;

pub(super) fn styles(app: &mut App, ui: &mut Ui) {
    let lang = app.preferences.language;
    interaction::prepare(app, ui.ctx());
    let Some((styles, components)) = app
        .voice_inventory()
        .and_then(|voice| voice.configuration.as_ref())
        .map(|configuration| {
            (
                configuration.styles.clone(),
                configuration.family.vocal_mode_components(),
            )
        })
    else {
        weak(ui, lang.text("加载歌声后显示支持的唱法", "Load a voice to see available vocal styles", "歌声を読み込むと歌唱スタイルが表示されます"));
        return;
    };
    let Some(support)=app.voice_inventory().and_then(|voice|voice.preparation())
        .and_then(|prepared|prepared.vocal_mode_support()).cloned() else {
        weak(ui,lang.text("等待模型唱法检查","Waiting for model vocal-mode inspection","モデルの歌唱スタイル確認待ち"));
        return;
    };
    // Preserve public ordering, but include named model modes missing from
    // the descriptive configuration. Do not display unusable columns as knobs.
    let mut styles=styles;
    for name in support.keys(){if !styles.contains(name){styles.push(name.clone());}}
    styles.retain(|name|support.get(name).is_some_and(|mask|mask.iter().any(|&v|v)));
    let uniform_support=styles.iter().all(|name|support.get(name)==Some(&components));
    let mut current = state(app, ui);
    if let Some(current_state) = &current
        && unsupported_styles(app, ui, current_state, &styles, components, &support, uniform_support)
    {
        current = state(app, ui);
    }
    if styles.is_empty() {
        weak(ui, lang.text("此歌声没有可用的唱法", "No vocal styles available for this voice", "この歌声には使用可能な歌唱スタイルがありません"));
        return;
    }
    if let Some(current_state)=&current {
        if uniform_support {
            if presets(app,ui,current_state,&styles,components){current=state(app,ui);}
        } else {
            weak(ui,lang.text("唱法组件因模型而异，暂不使用统一组件预设。","Mode components differ by model; uniform-component presets are unavailable.","モデルごとに成分が異なるため共通プリセットは使用できません。"));
        }
    }
    let enabled = current.is_some() && interaction::editable(app, ui);
    let target = target_id(app);
    ui.push_id(target, |ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        for name in styles {
            let components=support[&name];
            let mut values = current
                .as_ref()
                .map_or(VocalModeValues::DEFAULT, |state| {
                    state.values.style(&name, components)
                })
                .as_array();
            let id = ui.make_persistent_id(("vocal-mode", &name));
            let response = ui
                .add_enabled_ui(enabled, |ui| {
                    widgets::style(ui, &name, &mut values, components, lang)
                })
                .inner;
            interaction::apply(
                app,
                ui.ctx(),
                id,
                response,
                VoiceEditParameter::VocalMode(name.clone()),
                |editor| editor.update_vocal_mode(&name, VocalModeValues::from_array(values), components),
            );
        }
    });
}

fn presets(app:&mut App,ui:&mut Ui,state:&VoiceParameterState,styles:&[String],components:[bool;3])->bool{
    let Some(voice)=app.voice_selection() else{return false;};
    let lang=app.preferences.language;
    let editable=interaction::editable(app,ui)&&!app.editor.is_editing();
    let id=target_id(app).with("preset-name");
    let mut name=ui.data(|d|d.get_temp::<String>(id).unwrap_or_default());
    let existing=app.preferences.vocal_mode_presets.iter().enumerate()
        .filter(|(_,preset)|preset.voice==voice).map(|(i,p)|(i,p.clone())).collect::<Vec<_>>();
    let mut apply=None;
    let mut delete=None;
    let mut save=false;
    ui.collapsing(lang.text("自定义唱法预设","Custom vocal mode presets","カスタム歌唱スタイル"),|ui|{
        if !state.values.vocal_mode_preset.is_empty(){
            weak(ui,format!("{}: {}",lang.text("当前预设","Current preset","現在のプリセット"),state.values.vocal_mode_preset));
        }
        ui.add_enabled_ui(editable,|ui|{
            ui.horizontal(|ui|{
                ui.add(TextEdit::singleline(&mut name).hint_text(lang.text("预设名称","Preset name","プリセット名")).char_limit(64).desired_width((ui.available_width()-70.0).max(40.0)));
                save=ui.add_enabled(!name.trim().is_empty()&&name.trim().len()<=128
                    &&styles.len()<=256&&app.preferences.vocal_mode_presets.len()<128
                    &&!existing.iter().any(|(_,p)|p.name==name.trim()),
                    Button::new(lang.text("新建","Save new","新規保存"))).clicked();
            });
            for (index,preset) in &existing{
                ui.horizontal(|ui|{
                    let valid=preset.valid_for(&voice,styles,components);
                    let response=ui.add_enabled(valid,Button::new(&preset.name));
                    if response.clicked(){apply=Some(preset.clone());}
                    if !valid{response.on_disabled_hover_text(lang.text("声库唱法列表或组件不匹配","Voice mode catalogue or components differ","歌唱スタイルまたは成分が一致しません"));}
                    if ui.small_button(lang.text("删除","Delete","削除")).clicked(){delete=Some(*index);}
                });
            }
        });
        weak(ui,lang.text("仅保存此声库版本的唱法数值；不修改音高曲线或其它歌声参数。","Stores only mode values for this voice revision, not pitch curves or other voice controls.","この歌声バージョンのスタイル値のみ保存します。ピッチ曲線や他のパラメーターは変更しません。"));
    });
    if save{
        let modes=styles.iter().map(|style|{
            let mut values=state.values.style(style,components).as_array();
            for i in 0..3{if !components[i]{values[i]=0.0;}}
            (style.clone(),values)
        }).collect();
        let preset=crate::ui::settings::VocalModePreset{voice:voice.clone(),name:name.trim().to_owned(),modes,components};
        if preset.valid_for(&voice,styles,components){
            app.preferences.vocal_mode_presets.push(preset);
            name.clear();
        }
    }
    ui.data_mut(|d|d.insert_temp(id,name));
    if let Some(index)=delete{app.preferences.vocal_mode_presets.remove(index);}
    if let Some(preset)=apply{
        if !preset.valid_for(&voice,styles,components){return false;}
        app.commit_lyric();
        match app.editor.apply_vocal_mode_preset(&preset.name,&preset.modes,styles,components){
            Ok(())=>return true,
            Err(error)=>app.error=Some(error),
        }
    }
    false
}

fn unsupported_styles(
    app: &mut App,
    ui: &mut Ui,
    state: &VoiceParameterState,
    styles: &[String],
    components: [bool; 3],
    support:&std::collections::BTreeMap<String,[bool;3]>,
    uniform_support:bool,
) -> bool {
    let lang = app.preferences.language;
    let unsupported=state.values.vocal_modes.iter().filter_map(|(name,weight)|{
        let mask=support.get(name).copied().unwrap_or([false;3]);
        let known=mask.iter().any(|&v|v);
        let values=weight.values([true;3]);
        (!known || values.as_array().into_iter().zip(mask).any(|(value,enabled)|value!=0.0&&!enabled))
            .then_some((name,values,known))
    }).collect::<Vec<_>>();
    if unsupported.is_empty(){return false;}
    weak(ui,lang.text("不支持的唱法仅在合成时忽略，原始参数仍保存在工程中。", "Unsupported styles are ignored during synthesis; their values remain in the project.", "未対応のスタイルは合成時のみ無視され、設定値はプロジェクトに保持されます。"));
    ui.collapsing(lang.text("已保留的不支持唱法","Preserved unsupported styles","保持された未対応スタイル"),|ui|{
        for (name,values,known) in &unsupported{
            ui.label(format!("{name} — {}",if *known{lang.text("部分不支持","Partially unsupported","一部未対応")}else{lang.text("已忽略","Ignored","無視")}));
            let [pitch,timbre,pronunciation]=values.as_array();
            weak(ui,format!("{} {:.1}% · {} {:.1}% · {} {:.1}%",
                lang.text("音高","Pitch","ピッチ"),pitch,lang.text("音色","Timbre","声色"),timbre,
                lang.text("发音","Pronunciation","発音"),pronunciation));
        }
    });
    // The old reset API uses one component mask for every mode. Do not
    // expose it where that could erase a supported component.
    if !uniform_support {return false;}
    let enabled = interaction::editable(app, ui) && !app.editor.is_editing();
    let clicked = ui
        .add_enabled(enabled, Button::new(lang.text("重置不支持的唱法", "Reset unsupported styles", "未対応スタイルをリセット")))
        .on_hover_text(lang.text("仅重置不支持的唱法设置，保留其余参数；可撤销。", "Reset only unsupported styles; other parameters remain. This can be undone.", "未対応のスタイルのみリセットします。他の設定は維持され、元に戻せます。"))
        .clicked();
    ui.add_space(8.0);
    if !clicked {
        return false;
    }
    app.commit_lyric();
    match app.editor.reset_unsupported_vocal_modes(styles, components) {
        Ok(()) => {
            app.status.clear();
            ui.ctx().request_repaint();
            true
        }
        Err(error) => {
            app.error = Some(error);
            false
        }
    }
}

pub(super) fn scalars(app: &mut App, ui: &mut Ui) {
    sliders(app, ui, &VoiceParameter::BASIC);
}

pub(super) fn tuning(app: &mut App, ui: &mut Ui) {
    let lang = app.preferences.language;
    let summary = match app.editor.voice_parameter_state() {
        Ok(Some(state)) => {
            let key_shift = state.values.scalar(VoiceParameter::KeyShift).unwrap_or(0.0);
            let key = (60.0 + key_shift) as usize % 12;
            let names = [
                "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
            ];
            let frequency = 440.0 * (state.values.tuning_semitones() / 12.0).exp2();
            let frequency = format!("{frequency:.2}");
            let frequency = frequency.trim_end_matches('0').trim_end_matches('.');
            format!("{}: {}, A4 = {frequency} Hz", lang.text("调性", "Key", "調性"), names[key])
        }
        _ => format!("{}: —, A4 = — Hz", lang.text("调性", "Key", "調性")),
    };
    widgets::readout(ui, &summary);
    ui.add_space(10.0);
    sliders(app, ui, &VoiceParameter::TUNING);
}

fn sliders(app: &mut App, ui: &mut Ui, parameters: &[VoiceParameter]) {
    let lang = app.preferences.language;
    interaction::prepare(app, ui.ctx());
    let state = state(app, ui);
    let enabled = state.is_some() && interaction::editable(app, ui);
    // Presentation only: both layouts edit the same project fields and
    // share the existing gesture/undo transaction. Never switch mid-gesture.
    let mut rotary=app.preferences.voice_parameter_knobs;
    ui.add_enabled_ui(!app.editor.is_editing(),|ui|{
        ui.horizontal(|ui|{
            ui.selectable_value(&mut rotary,false,lang.text("滑块","Sliders","スライダー"));
            ui.selectable_value(&mut rotary,true,lang.text("旋钮","Knobs","ノブ"));
        });
    });
    app.preferences.voice_parameter_knobs=rotary;
    let target = target_id(app);
    ui.push_id(target, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        for &parameter in parameters {
            let mut value = state
                .as_ref()
                .and_then(|state| state.values.scalar(parameter))
                .unwrap_or_else(|| parameter.default_value());
            let id = ui.make_persistent_id(parameter.key());
            let response = ui
                .add_enabled_ui(enabled, |ui| {
                    if rotary {widgets::parameter_knob(ui,parameter,&mut value,lang)}else{widgets::parameter_slider(ui, parameter, &mut value, lang)}
                })
                .inner;
            interaction::apply(
                app,
                ui.ctx(),
                id,
                response,
                VoiceEditParameter::Scalar(parameter),
                |editor| editor.update_voice_parameter(parameter, value),
            );
        }
    });
}

fn state(app: &App, ui: &mut Ui) -> Option<VoiceParameterState> {
    let lang = app.preferences.language;
    match app.editor.voice_parameter_state() {
        Ok(Some(state)) => Some(state),
        Ok(None) => {
            weak(ui, lang.text("请选择歌声音轨以调整参数", "Select a vocal track to adjust parameters", "歌声トラックを選択してパラメーターを調整してください"));
            None
        }
        Err(error) => {
            error_label(ui, format!("{}: {error}", lang.text("无法读取当前歌声参数", "Unable to read voice parameters", "歌声パラメーターを読み込めません")));
            None
        }
    }
}

fn target_id(app: &App) -> Id {
    Id::new((
        "voice-parameters",
        app.editor.track,
        app.editor.reference,
        app.voice_selection()
            .map(|selection| (selection.database_id, selection.revision)),
    ))
}
