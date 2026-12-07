mod clip;
use crate::{app::App, model::*};
pub use clip::show;
use eframe::egui::*;

pub struct AudioDrag {
    track: EntityId,
    pointer_x: f32,
    beat: f64,
    beat_width: f32,
}

pub fn create_menu(app: &mut App, ui: &mut Ui) {
    let lang = app.preferences.language;
    if ui.button(lang.text("创建新的音轨", "Create new track", "新しいトラックを作成")).clicked() {
        app.commit_lyric();
        app.add_track();
        ui.close();
    }
    if ui.button(lang.text("创建新的伴奏轨", "Create new instrumental track", "新しい伴奏トラックを作成")).clicked() {
        app.commit_lyric();
        let id = app.add_instrumental_track();
        ui.close();
        app.import_audio(Some(id), ui.ctx());
    }
}

/// All three context-menu surfaces share the same source-track action.
pub(super) fn vocal_midi_menu(app:&mut App,ui:&mut Ui,track:&Track){
    let lang=app.preferences.language;
    let available=track.audio_clip().filter(|clip|clip.path.is_file());
    let enabled=available.is_some()&&!app.vocal_midi.busy()&&app.vocal_midi_clip.is_none();
    let action=ui.add_enabled(enabled,Button::new(lang.text("人声转 MIDI…","Vocal to MIDI…","歌声 MIDI 変換…")))
        .on_disabled_hover_text(lang.text("请先导入可用音频，并结束其他人声转换任务。","Import available audio and finish other transcription tasks first.","利用可能な音声を読み込み、他の変換を終了してください。"));
    if action.clicked(){
        if let Some(clip)=available{
            app.commit_lyric();
            app.commit_phoneme_text();
            app.editor.finish();
            app.vocal_midi.stop_review_audio();
            app.settings=false;
            app.vocal_midi_clip=Some(crate::ui::settings::ClipVocalMidi::new(track.id,clip.path.clone(),app.preferences.vocal_midi_qwen.language.clone()));
            ui.close();
        }
    }
}

pub fn update_drag(app: &mut App, ctx: &Context) {
    let Some(drag) = &app.audio_drag else { return };
    if ctx.input(|i| i.key_pressed(Key::Escape)) {
        app.editor.cancel();
        app.audio_drag = None;
        return;
    }
    if let Some(pos) = ctx.input(|i| i.pointer.interact_pos()) {
        let beat = app
            .view
            .snap_beat(drag.beat + f64::from((pos.x - drag.pointer_x) / drag.beat_width))
            .max(0.0);
        let seconds = app.editor.project.time.seconds_at(ticks(beat)).max(0.0);
        app.editor.move_audio_clip(drag.track, seconds);
    }
    if ctx.input(|i| i.pointer.button_released(PointerButton::Primary) || !i.pointer.primary_down())
    {
        app.editor.finish();
        app.audio_drag = None;
    }
}
