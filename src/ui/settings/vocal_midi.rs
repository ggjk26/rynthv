mod models;
use crate::{app::{App, MidiImport, MidiImportMode, MidiImportPhase}, midi::MidiFile};
use crate::synthesis::vocal_midi::{self, Options};
use eframe::egui::*;
use std::{path::PathBuf, sync::{Arc, atomic::{AtomicBool, Ordering}, mpsc::{self, Receiver, TryRecvError}}};

#[derive(Default)]
pub struct Tool {
    models: models::Manager,
    audio: Option<PathBuf>,
    labels: Option<PathBuf>,
    options: Options,
    job: Option<(Receiver<Result<MidiFile,String>>, Arc<AtomicBool>)>,
    result: Option<MidiFile>,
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
        let mut changed = false;
        changed |= ui.add(Slider::new(&mut tool.options.bpm,30.0..=300.0).step_by(1.0).text("BPM")).changed();
        changed |= ui.add(Slider::new(&mut tool.options.min_ms,30..=500).suffix(" ms").text(t("最短音符","Minimum note","最短ノート"))).changed();
        changed |= ui.add(Slider::new(&mut tool.options.confidence,0.5..=0.99).step_by(0.01).text(t("周期性阈值","Periodicity threshold","周期性しきい値"))).changed();
        if changed { tool.result = None; }
        if ui.add_enabled(tool.audio.is_some() && (tool.labels.is_some() || !qwen.enabled || qwen.ready()), Button::new(t("开始识别","Transcribe","解析開始"))).clicked() {
            if let Some(path) = tool.audio.clone() {
                let labels = tool.labels.clone();
                let options = tool.options;
                let qwen = qwen.clone();
                let (tx,rx) = mpsc::channel();
                let cancel = Arc::new(AtomicBool::new(false));
                let worker_cancel = cancel.clone();
                let ctx = ui.ctx().clone();
                tool.result = None;
                tool.error = None;
                match std::thread::Builder::new().name("vocal-midi".into()).spawn(move || {
                    let result = if qwen.enabled && labels.is_none() {
                        vocal_midi::qwen::transcribe(&qwen,&path,options,&worker_cancel)
                    } else { vocal_midi::transcribe(&path,labels.as_deref(),options,&worker_cancel) };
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
    if qwen.enabled && tool.labels.is_none() && !qwen.ready() {
        ui.weak(t("请先配置 Python 并下载模型，或关闭 Qwen 使用纯音高模式。","Configure Python and models first, or disable Qwen for pitch-only mode.","Python とモデルを設定するか、Qwen を無効にしてください。"));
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
    if let Some(file) = &tool.result {
        ui.separator();
        ui.label(format!("{}: {}",t("识别音符","Detected notes","検出ノート"),file.tracks[0].notes.len()));
        for warning in &file.warnings { ui.weak(warning); }
        if ui.button(t("导出 MIDI…","Export MIDI…","MIDI を保存…")).clicked() {
            if let Some(mut path) = rfd::FileDialog::new().add_filter("MIDI",&["mid"]).set_file_name("vocal.mid").save_file() {
                if path.extension().is_none() { path.set_extension("mid"); }
                match vocal_midi::export(file,&path) {
                    Ok(()) => { app.status = format!("MIDI: {}",path.display()); tool.error = None; },
                    Err(e) => tool.error = Some(e),
                }
            }
        }
        if ui.add_enabled(app.midi_import.is_none(),Button::new(t("导入当前工程为新歌声轨","Import as new vocal track","新規歌声トラックとして追加"))).clicked() {
            let file = vocal_midi::at_project_time(file,&app.editor.project.time);
            import = Some(MidiImport { path: tool.audio.clone().unwrap_or_default(), mode: MidiImportMode::Tracks, phase: MidiImportPhase::Ready { file, selected:vec![true] }, validation_error: None });
        }
    }
    if let Some(import) = import {
        app.midi_import = Some(import);
        app.settings = false;
    }
}
