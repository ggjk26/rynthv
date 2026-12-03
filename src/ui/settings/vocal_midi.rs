mod models;
use crate::app::{App, MidiImport, MidiImportMode, MidiImportPhase};
use crate::synthesis::vocal_midi::{self, Options,VocalTranscription};
use eframe::egui::*;
use std::{path::PathBuf, sync::{Arc, atomic::{AtomicBool, Ordering}, mpsc::{self, Receiver, TryRecvError}}};

#[derive(Default)]
pub struct Tool {
    models: models::Manager,
    audio: Option<PathBuf>,
    labels: Option<PathBuf>,
    known_text: String,
    options: Options,
    job: Option<(Receiver<Result<VocalTranscription,String>>, Arc<AtomicBool>)>,
    result: Option<VocalTranscription>,
    pitch_strength: Option<f32>,
    midi_literal_phones: bool,
    error: Option<String>,
}

impl Drop for Tool {
    fn drop(&mut self) {
        if let Some((_, cancel)) = &self.job { cancel.store(true, Ordering::Relaxed); }
    }
}

pub(super) fn show(app: &mut App, ui: &mut Ui) {
    let lang = app.preferences.language;
    let t = |zh: &'static str, en: &'static str, ja: &'static str| lang.text(zh,en,ja);
    let tool = &mut app.vocal_midi;
    if let Some((rx, _)) = &tool.job {
        let result = match rx.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err("Transcription worker stopped".into())),
        };
        if let Some(result) = result {
            tool.job = None;
            match result {
                Ok(file) => tool.result = Some(file),
                Err(error) => tool.error = Some(error),
            }
        }
    }
    let busy = tool.job.is_some();
    let before = app.preferences.vocal_midi_qwen.clone();
    // ROSVOT is retained on disk but intentionally paused.
    app.preferences.vocal_midi_qwen.rosvot = false;
    models::show(&mut tool.models, &mut app.preferences.vocal_midi_qwen, lang, ui, busy);
    if before != app.preferences.vocal_midi_qwen { tool.result = None; }
    let qwen = app.preferences.vocal_midi_qwen.clone();
    let model_busy = tool.models.busy();
    ui.separator();
    ui.heading(t("音频转 MIDI", "Audio transcription", "音声変換"));
    ui.label(t("内置离线单人声识别；推荐无伴奏、无混响的干声。", "Offline monophonic pitch detection. Use isolated dry vocals.", "内蔵の単旋律音高検出。伴奏や残響のない歌声を推奨します。"));
    ui.add_enabled_ui(!busy && !model_busy, |ui| {
        if ui.button(t("选择人声音频…","Choose vocal audio…","歌声音声を選択…")).clicked() {
            if let Some(path) = rfd::FileDialog::new().add_filter("Audio", &["wav","mp3","flac","ogg","aiff","aif"]).pick_file() {
                tool.audio = Some(path);
                tool.labels = None;
                tool.known_text.clear();
                tool.result = None;
                tool.error = None;
            }
        }
        if let Some(path) = &tool.audio { ui.label(path.display().to_string()); }
        ui.separator();
        ui.label(t("可选：外置 ASR / 对齐器生成的音节时间 JSON","Optional: syllable timing JSON from ASR / aligner","任意：ASR・アライナーの音節タイミング JSON"));
        ui.horizontal(|ui| {
            if ui.button(t("选择 JSON…","Choose JSON…","JSON を選択…")).clicked() {
                if let Some(path) = rfd::FileDialog::new().add_filter("JSON",&["json"]).pick_file() {
                    tool.labels = Some(path);
                    tool.result = None;
                }
            }
            if ui.button(t("清除","Clear","クリア")).clicked() { tool.labels = None; tool.result = None; }
        });
        if let Some(path) = &tool.labels { ui.label(path.display().to_string()); }
        ui.weak(r#"[{"start":0.12,"end":0.42,"text":"la"}]"#);
        ui.add_enabled_ui(qwen.enabled && tool.labels.is_none(),|ui|{
            ui.label(t("已知歌词（可选，直接强制对齐）","Known lyrics (optional, force alignment)","既知の歌詞（任意、強制アラインメント）"));
            ui.weak(t("填写正确歌词并指定语言，跳过 ASR；限 280 秒。","Enter correct lyrics and select a language to bypass ASR; up to 280 seconds.","正しい歌詞と言語を指定すると ASR を省略。最大280秒。"));
            if ui.add(TextEdit::multiline(&mut tool.known_text).desired_rows(4).desired_width(f32::INFINITY)).changed(){tool.result=None;}
        });
        let known=qwen.enabled && tool.labels.is_none() && !tool.known_text.trim().is_empty();
        if qwen.language!="English"{tool.options.english_syllables=false;}
        let syllables_changed=ui.add_enabled(qwen.language=="English",Checkbox::new(&mut tool.options.english_syllables,t("英文音节分配（显式音素）","English syllable allocation (literal phones)","英語音節配分（音素表記）"))).on_hover_text(t("仅有足够音符或发音起点证据时拆分；部分歌词将显示为显式音素。","Split only with sufficient note or reattack evidence; some lyrics become literal phones.","ノート・再発音の根拠が十分な場合のみ分割。歌詞は音素表記になります。")).changed();
        let mut changed = syllables_changed | ui.checkbox(&mut tool.options.stabilize,t("稳定音高与歌词边界（推荐）","Stabilize pitch and lyric boundaries (recommended)","音高と歌詞境界を安定化（推奨）")).changed();
        changed |= ui.add(Slider::new(&mut tool.options.bpm,30.0..=300.0).step_by(1.0).text("BPM")).changed();
        changed |= ui.add(Slider::new(&mut tool.options.min_ms,30..=500).suffix(" ms").text(t("最短音符","Minimum note","最短ノート"))).changed();
        changed |= ui.add(Slider::new(&mut tool.options.confidence,0.5..=0.99).step_by(0.01).text(t("周期性阈值","Periodicity threshold","周期性しきい値"))).changed();
        if changed { tool.result = None; }
        if ui.add_enabled(tool.audio.is_some() && qwen.pipeline_ready(tool.labels.is_some(),known), Button::new(t("开始识别","Transcribe","解析開始"))).clicked() {
            if let Some(path) = tool.audio.clone() {
                let labels = tool.labels.clone();
                let options = tool.options;
                let known_text=known.then(||tool.known_text.clone());
                let qwen = qwen.clone();
                let (tx,rx) = mpsc::channel();
                let cancel = Arc::new(AtomicBool::new(false));
                let worker_cancel = cancel.clone();
                let ctx = ui.ctx().clone();
                tool.result = None;
                tool.error = None;
                match std::thread::Builder::new().name("vocal-midi".into()).spawn(move || {
                    let result = vocal_midi::qwen::transcribe(&qwen,&path,labels.as_deref(),known_text.as_deref(),options,&worker_cancel);
                    let result = if worker_cancel.load(Ordering::Relaxed) { Err("Cancelled".into()) } else { result };
                    let _ = tx.send(result);
                    ctx.request_repaint();
                }) {
                    Ok(_) => tool.job = Some((rx,cancel)),
                    Err(e) => tool.error = Some(e.to_string()),
                }
            }
        }
    });
    if !qwen.pipeline_ready(tool.labels.is_some(),qwen.enabled && tool.labels.is_none() && !tool.known_text.trim().is_empty()) {
        ui.weak(t("请先配置 Python 并下载已启用的模型，或关闭对应模型。","Configure Python and models first, or disable Qwen for pitch-only mode.","Python とモデルを設定するか、Qwen を無効にしてください。"));
    }
    if let Some((_, cancel)) = &tool.job {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(t("正在识别歌词及音高…","Transcribing lyrics and pitch…","歌詞・音高解析中…"));
            if ui.button(t("取消","Cancel","キャンセル")).clicked() { cancel.store(true,Ordering::Relaxed); }
        });
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(150));
    }
    if let Some(error) = &tool.error { ui.colored_label(Color32::LIGHT_RED,error); }
    let mut import = None;
    let mut native_import = None;
    if let Some(result) = &tool.result {
        let file=&result.midi;
        ui.separator();
        ui.label(format!("{}: {}",t("识别音符","Detected notes","検出ノート"),file.tracks[0].notes.len()));
        let notes=&file.tracks[0].notes;
        let labeled=notes.iter().filter(|n|n.lyrics.is_some()).count();
        ui.label(format!("{}: {labeled}/{}",t("含歌词或延音的音符","Notes with lyrics or melisma","歌詞・メリスマ付きノート"),notes.len()));
        CollapsingHeader::new(t("识别结果预览","Transcription preview","認識結果プレビュー")).show(ui,|ui|{
            ScrollArea::vertical().id_salt("vocal-result-notes").max_height(220.0).show_rows(ui,20.0,notes.len(),|ui,range|{
                for i in range{
                    let n=&notes[i];
                    ui.horizontal(|ui|{
                        ui.monospace(format!("{:7.2}s  {:5.0}ms  MIDI {:3}",file.time.seconds_at(n.onset),(file.time.seconds_at(n.onset+n.duration)-file.time.seconds_at(n.onset))*1000.0,n.pitch));
                        if let Some((word,phones))=result.syllable_preview(n.onset){
                            ui.label(word);
                            ui.weak(phones);
                        }else{ui.label(n.lyrics.as_deref().unwrap_or("—"));}

                    });
                }
            });
        });
        for warning in &file.warnings { ui.weak(warning); }
        ui.label(format!("{}: {}",t("保留的有效 F0 帧","Retained voiced F0 frames","保持された有声 F0 フレーム"),result.voiced_frames()));
        let strength=tool.pitch_strength.get_or_insert(0.75);
        ui.add(Slider::new(strength,0.0..=1.0).step_by(0.05).text(t("原唱音高曲线强度","Original pitch contour strength","原歌唱音高の強度")));
        ui.weak(t("0 仅导入音符，1 完整保留有效音高；曲线不会连接休止或失声区。","0 imports notes only; 1 retains valid F0. Curves do not bridge rests or unvoiced frames.","0 はノートのみ、1 は有効な F0 を保持。休符・無声区間は接続しません。"));
        if result.has_syllables(){ui.checkbox(&mut tool.midi_literal_phones,t("MIDI 歌词使用显式音素（兼容旧方式）","Use literal phoneme lyrics in MIDI (legacy)","MIDI 歌詞に音素表記を使用（旧方式）"));}
        if ui.add_enabled(app.midi_import.is_none(),Button::new(t("导入当前工程：音符、歌词与音高曲线","Import notes, lyrics and pitch curves","ノート・歌詞・音高曲線をインポート"))).clicked(){native_import=Some((result.clone(),*strength));}
        if ui.add_enabled(result.voiced_frames()>0,Button::new(t("导出原始 F0 数据 CSV…","Export measured F0 CSV…","F0 データ CSV 出力…"))).clicked(){
            if let Some(mut path)=rfd::FileDialog::new().add_filter("CSV",&["csv"]).set_file_name("vocal-f0.csv").save_file(){
                if path.extension().is_none(){path.set_extension("csv");}
                match result.export_f0(&path){Ok(())=>{app.status=format!("F0: {}",path.display());tool.error=None;},Err(e)=>tool.error=Some(e)}
            }
        }
        if ui.button(t("导出 MIDI…","Export MIDI…","MIDI を保存…")).clicked() {
            if let Some(mut path) = rfd::FileDialog::new().add_filter("MIDI",&["mid"]).set_file_name("vocal.mid").save_file() {
                if path.extension().is_none() { path.set_extension("mid"); }
                match vocal_midi::export(&result.midi_for_export(tool.midi_literal_phones),&path) {
                    Ok(()) => { app.status = format!("MIDI: {}",path.display()); tool.error = None; },
                    Err(e) => tool.error = Some(e),
                }
            }
        }
        if ui.add_enabled(app.midi_import.is_none(),Button::new(t("仅导入 MIDI 音符","Import MIDI notes only","MIDI ノートのみ追加"))).clicked() {
            let file = vocal_midi::at_project_time(&result.midi_for_export(tool.midi_literal_phones),&app.editor.project.time);
            import = Some(MidiImport { path: tool.audio.clone().unwrap_or_default(), mode: MidiImportMode::Tracks, phase: MidiImportPhase::Ready { file, selected:vec![true] }, validation_error: None });
        }
    }
    if let Some((result,strength))=native_import {
        crate::ui::phonemes::phoneme_deactivate(app);
        app.commit_lyric();
        match app.editor.import_vocal_transcription(&result,strength){
            Ok(summary)=>{
                app.settings=false;app.piano_collapsed=false;app.view.arrangement_collapsed=false;
                if let Some(first)=app.editor.notes().first(){
                    let offset=app.editor.active_ref().map_or(0,|r|r.blick_offset);
                    let start=crate::model::beats(first.onset+offset).floor().max(0.0);
                    app.view.piano.start=start;app.view.arrangement.start=start;
                    app.view.top_pitch=(first.pitch+9).clamp(12,127) as f32;
                }
                app.status=format!("{}: {}",t("已导入人声识别音符","Imported vocal notes","歌声ノートをインポート"),summary.notes);},
            Err(error)=>app.vocal_midi.error=Some(error),
        }
    }
    if let Some(import) = import {
        app.midi_import = Some(import);
        app.settings = false;
    }
}
