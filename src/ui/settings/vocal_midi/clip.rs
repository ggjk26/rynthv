//! Track-scoped transcription dialog. The existing worker owns the entire
//! Demucs -> Qwen ASR/ForcedAligner -> RMVPE -> note segmentation pipeline.
use super::models;
use crate::app::App;
use crate::{model::EntityId, synthesis::vocal_midi::{Options,VocalTranscription,qwen}};
use eframe::egui::*;
use std::{path::PathBuf,sync::{Arc,atomic::{AtomicBool,Ordering},mpsc::{self,Receiver,TryRecvError}}};

pub struct ClipTool {
    track: EntityId,
    path: PathBuf,
    language: String,
    known_text: String,
    sensitivity: u32,
    preserve_pitch: bool,
    auto_tempo: bool,
    vocaloid_profile: bool,
    round: bool,
    job: Option<(Receiver<Result<VocalTranscription,String>>,Arc<AtomicBool>)>,
    progress: qwen::ProgressSink,
    result: Option<VocalTranscription>,
    tempo_edit: Vec<(f64,f64)>,
    error: Option<String>,
}

impl Drop for ClipTool {
    fn drop(&mut self){
        if let Some((_,cancel))=&self.job{cancel.store(true,Ordering::Relaxed);}
    }
}

impl ClipTool {
    pub(crate) fn new(track:EntityId,path:PathBuf,language:String)->Self{
        Self{track,path,language,known_text:String::new(),sensitivity:50,preserve_pitch:true,auto_tempo:true,vocaloid_profile:false,round:true,job:None,
            progress:Default::default(),result:None,tempo_edit:Vec::new(),error:None}
    }
    fn poll(&mut self){
        let Some((rx,cancel))=&self.job else{return;};
        let outcome=match rx.try_recv(){
            Ok(result)=>Some(if cancel.load(Ordering::Relaxed){Err("Cancelled".into())}else{result}),
            Err(TryRecvError::Disconnected)=>Some(Err("Transcription worker stopped".into())),
            Err(TryRecvError::Empty)=>None,
        };
        if let Some(outcome)=outcome{
            self.job=None;
            match outcome{Ok(result)=>{self.tempo_edit=result.midi.time.tempo.iter().map(|t|(result.midi.time.seconds_at(t.position)-result.midi.time.start_time_seconds,t.bpm)).collect();self.result=Some(result);self.error=None;},Err(e)=>self.error=Some(e)}
        }
    }
    fn start(&mut self,config:qwen::Config,options:Options,ctx:&Context){
        let path=self.path.clone();
        let reference=(!self.known_text.trim().is_empty()).then(||self.known_text.clone());
        let (tx,rx)=mpsc::channel();
        let cancel=Arc::new(AtomicBool::new(false));
        let worker_cancel=cancel.clone();
        self.progress=Default::default();
        let progress=self.progress.clone();
        let ctx=ctx.clone();
        self.result=None;
        self.error=None;
        match std::thread::Builder::new().name("clip-vocal-midi".into()).spawn(move||{
            let outcome=qwen::with_progress(progress,||qwen::transcribe(&config,&path,None,reference.as_deref(),options,&worker_cancel));
            let outcome=if worker_cancel.load(Ordering::Relaxed){Err("Cancelled".into())}else{outcome};
            let _=tx.send(outcome);
            ctx.request_repaint();
        }){
            Ok(_)=>self.job=Some((rx,cancel)),
            Err(e)=>self.error=Some(e.to_string()),
        }
    }
}

/// More sensitive settings accept lower RMVPE salience and shorter notes.
/// Work on a clone so this shortcut never changes the advanced tool's
/// backend, model paths or alignment preferences.
fn pipeline(base:&qwen::Config,language:&str,sensitivity:u32,bpm:f64)->(qwen::Config,Options){
    let mut config=base.clone();
    config.enabled=true;
    config.separation=true;
    config.rmvpe=true;
    config.rosvot=false;
    config.aligner="qwen".into();
    config.sliced_reference=false;
    config.slice_mode="smart".into();
    config.language=language.into();
    let s=sensitivity.min(100) as f32/100.0;
    config.rmvpe_threshold=0.01+0.11*(1.0-s).powi(2);
    let min_ms=(150.0-120.0*s).round() as u32;
    let options=Options{bpm:if bpm.is_finite(){bpm.clamp(30.0,300.0)}else{120.0},
        min_ms,confidence:0.9-0.3*s,adaptive:true,english_syllables:language=="English",
        ..Options::default()};
    (config,options)
}

pub(crate) fn show(app:&mut App,ctx:&Context){
    let Some(mut tool)=app.vocal_midi_clip.take()else{return;};
    tool.poll();
    let lang=app.preferences.language;
    let t=|zh:&'static str,en:&'static str,ja:&'static str|lang.text(zh,en,ja);
    // Snapshot the current clip. A deleted/replaced clip cannot receive a
    // stale result; moving it uses its latest absolute time at import.
    let clip=app.editor.project.tracks.iter().find(|track|track.id==tool.track&&track.is_instrumental())
        .and_then(|track|track.audio_clip()).filter(|clip|clip.path==tool.path);
    let origin=clip.map(|clip|clip.onset_seconds);
    if origin.is_none(){
        app.error=Some(t("原伴奏已删除或替换，请重新打开转换窗口。","The source clip was removed or replaced. Reopen transcription.","元の伴奏が削除・置換されました。変換を開き直してください。").into());
        return;
    }
    let origin=origin.unwrap();
    let mut close=false;
    let mut configure=false;
    let mut import=false;
    let mut apply_tempo=false;
    let busy=tool.job.is_some();
    let modal=Modal::new(Id::new("instrumental-vocal-midi")).show(ctx,|ui|{
        ui.set_width((ctx.content_rect().width()-48.0).clamp(260.0,580.0));
        ui.heading(t("人声转 MIDI","Vocal to MIDI","歌声 MIDI 変換"));
        ui.label(tool.path.display().to_string());
        ui.weak(format!("{}: {:.3} s",t("片段起点","Clip start","クリップ開始"),origin));
        ui.strong(if app.preferences.vocal_midi_qwen.converted_asr{
            "Demucs → RMVPE + Vocal2Midi Qwen ASR → Qwen3-ForcedAligner → MIDI"
        }else{"Demucs → RMVPE + Qwen3-ASR / ForcedAligner → MIDI"});
        ScrollArea::vertical().max_height((ctx.content_rect().height()-190.0).max(140.0)).show(ui,|ui|{
            ui.add_enabled_ui(!busy,|ui|{
                ui.horizontal(|ui|{
                    ui.label(t("提取语言","Extraction language","抽出言語"));
                    let old=tool.language.clone();
                    ComboBox::from_id_salt("clip-vocal-language").selected_text(&tool.language).show_ui(ui,|ui|{
                        for (id,label) in [
                            ("auto",t("自动检测","Auto detect","自動検出")),
                            ("Chinese",t("普通话","Mandarin","中国語")),
                            ("Cantonese",t("粤语","Cantonese","広東語")),
                            ("English",t("英语","English","英語")),
                            ("Japanese",t("日语","Japanese","日本語")),
                            ("Korean",t("韩语","Korean","韓国語")),
                            ("Spanish",t("西班牙语","Spanish","スペイン語")),
                            ("French",t("法语","French","フランス語")),
                            ("German",t("德语","German","ドイツ語")),
                            ("Russian",t("俄语（仅歌词识别）","Russian (lyrics only)","ロシア語（歌詞認識のみ）")),
                            ("Italian",t("意大利语","Italian","イタリア語")),
                            ("Portuguese",t("葡萄牙语","Portuguese","ポルトガル語")),
                        ]{ui.selectable_value(&mut tool.language,id.into(),label);}
                    });
                    if old!=tool.language{tool.result=None;}
                });
                ui.collapsing(t("已知歌词（可选）","Known lyrics (optional)","既知の歌詞（任意）"),|ui|{
                    ui.weak(t("填写实际演唱的完整歌词（含重复段），指定中/日/英语言。原生 Qwen 可使用分片参考校正。","Enter the complete sung lyrics including repetitions, and select Mandarin, Japanese or English. Native Qwen supports sliced reference correction.","繰り返しを含む実際の歌詞を入力し、中日英の言語を指定。ネイティブ Qwen は区間参照補正に対応。"));
                    if ui.add(TextEdit::multiline(&mut tool.known_text).desired_rows(4).desired_width(f32::INFINITY)).changed(){tool.result=None;}
                });
                if ui.add(Slider::new(&mut tool.sensitivity,0..=100).suffix("%").text(t("提取敏感度","Extraction sensitivity","抽出感度"))).changed(){tool.result=None;}
                ui.weak(t("敏感度越高，越容易识别弱声和短音，也可能增加误检。","Higher sensitivity detects weaker and shorter notes but may increase false positives.","感度が高いほど弱い声や短い音を検出しますが、誤検出も増える場合があります。"));
                if ui.checkbox(&mut tool.auto_tempo,t("自动识别分段 BPM","Detect variable tempo","可変 BPM を検出")).changed(){tool.result=None;}
                if ui.checkbox(&mut tool.vocaloid_profile,t("Vocaloid / 速唱优化","Vocaloid / fast vocal profile","Vocaloid・高速歌唱最適化")).changed(){tool.result=None;}
                ui.weak(t("按局部发声密度自适应切分：慢歌保护长音，快唱保留短音；无声说唱不生成虚假音高。","Local adaptive segmentation protects sustained notes and retains rapid voiced syllables; unvoiced speech is not assigned invented pitches.","局所適応分割は持続音を保護し、高速の有声音を保持します。無声音に音高を付けません。"));
                ui.checkbox(&mut tool.preserve_pitch,t("保留原唱音高曲线","Retain original pitch contour","原歌唱の音高曲線を保持"));
                ui.checkbox(&mut tool.round,t("将音符中心舍入至最近半音","Round note centres to nearest semitone","ノート中心を最寄りの半音に丸める"));
                ui.weak(t("关闭舍入时，在整数 MIDI 音符上保留音分偏移；音高曲线独立控制。","Without rounding, retain cents offsets on integer MIDI notes. Pitch curves are independent.","丸めない場合は整数 MIDI ノートにセント偏差を保持。音高曲線は独立です。"));
                if tool.language=="Russian"{ui.weak(t("俄语可用于识别歌词，但当前歌声引擎没有俄语音素集。","Russian lyrics can be recognized, but the singing engine has no Russian phoneme set.","ロシア語歌詞は認識できますが、歌声エンジンにはロシア語音素セットがありません。"));}
            });
            let bpm=app.editor.project.time.bpm_at(app.editor.project.time.position_at(origin));
            let (mut config,options)=pipeline(&app.preferences.vocal_midi_qwen,&tool.language,tool.sensitivity,bpm);
            config.auto_tempo=tool.auto_tempo;config.vocaloid_profile=tool.vocaloid_profile;
            let known=!tool.known_text.trim().is_empty();
            let reference_ok=!known||(!config.converted_asr&&matches!(tool.language.as_str(),"Chinese"|"Japanese"|"English")&&tool.known_text.len()<=65536);
            config.sliced_reference=known&&reference_ok;
            if !reference_ok{ui.colored_label(Color32::LIGHT_RED,t("参考歌词需使用原生 Qwen、中日英指定语言及不超过 65536 字节的文本。","Reference requires native Qwen, explicit Mandarin/Japanese/English and up to 65536 UTF-8 bytes.","参照歌詞にはネイティブ Qwen、中日英の指定、65536 UTF-8 バイト以下が必要です。"));}
            ui.separator();
            ui.weak(format!("RMVPE: {:.3} · {} ms",config.rmvpe_threshold,options.min_ms));
            let ready=config.environment_ready(false,known);
            let missing=config.missing_models(false,known);
            if !ready{
                if config.converted_asr&&!config.converted_language_ready(){
                    ui.colored_label(Color32::LIGHT_RED,t("Vocal2Midi 转换版 ASR 需要明确指定提取语言。","Converted Vocal2Midi ASR requires an explicit extraction language.","Vocal2Midi 変換版 ASR は抽出言語の指定が必要です。"));
                }else if config.converted_asr&&config.converted_status().is_err(){
                    ui.colored_label(Color32::LIGHT_RED,config.converted_status().unwrap_err());
                }else{ui.colored_label(Color32::LIGHT_RED,t("未找到可用 Python 环境，请先配置模型与运行环境。","No usable Python environment found. Configure models and runtime first.","利用可能な Python 環境がありません。モデルと実行環境を設定してください。"));}
            }
            if !missing.is_empty(){ui.label(format!("{}: {}",if config.auto_download{t("开始时自动下载","Download on start","開始時に取得")}else{t("需要模型","Required models","必要なモデル")},missing.join(", ")));}
            if ui.add_enabled(!busy,Button::new(t("配置模型与 Python…","Configure models and Python…","モデルと Python を設定…"))).clicked(){configure=true;}
            if ui.add_enabled(!busy&&tool.path.is_file()&&reference_ok&&config.pipeline_can_start(false,known),Button::new(t("开始提取","Start extraction","抽出開始"))).clicked(){tool.start(config,options,ctx);}
            if !tool.path.is_file(){ui.colored_label(Color32::LIGHT_RED,t("伴奏文件不存在，请重新导入。","Source audio is missing. Reimport it.","伴奏ファイルがありません。再インポートしてください。"));}
            if let Some((_,cancel))=&tool.job{
                ui.horizontal(|ui|{ui.spinner();ui.label(t("正在分离并提取…","Separating and transcribing…","分離・抽出中…"));
                    if ui.button(t("取消","Cancel","キャンセル")).clicked(){cancel.store(true,Ordering::Relaxed);}
                });
                models::show_progress(ui,&tool.progress);
                ctx.request_repaint_after(std::time::Duration::from_millis(150));
            }
            if let Some(error)=&tool.error{ui.colored_label(Color32::LIGHT_RED,error);}
            if let Some(result)=&tool.result{
                let count=result.midi.tracks.first().map_or(0,|track|track.notes.len());
                ui.separator();ui.strong(format!("{}: {count}",t("识别音符","Detected notes","検出ノート")));
                for tempo in &result.midi.time.tempo{ui.monospace(format!("{:7.2}s  {:.1} BPM",result.midi.time.seconds_at(tempo.position),tempo.bpm));}
                ui.collapsing(t("校对速度变化","Correct tempo map","テンポマップを修正"),|ui|{
                    let mut remove=None;
                    for (i,(seconds,bpm)) in tool.tempo_edit.iter_mut().enumerate(){
                        ui.horizontal(|ui|{
                            ui.add_enabled(i>0,DragValue::new(seconds).range(0.0..=900.0).speed(0.05).suffix(" s"));
                            ui.add(DragValue::new(bpm).range(30.0..=300.0).speed(0.1).suffix(" BPM"));
                            if ui.add_enabled(i>0,Button::new("−")).clicked(){remove=Some(i);}
                        });
                    }
                    if let Some(i)=remove{tool.tempo_edit.remove(i);}
                    ui.horizontal(|ui|{
                        if ui.add_enabled(tool.tempo_edit.len()<256,Button::new(t("添加速度点","Add marker","テンポ点を追加"))).clicked(){
                            let (s,b)=tool.tempo_edit.last().copied().unwrap_or((0.0,120.0));
                            tool.tempo_edit.push((s+1.0,b));
                        }
                        if ui.button(t("应用校对","Apply corrections","修正を適用")).clicked(){apply_tempo=true;}
                    });
                    ui.weak(t("时间使用音频秒数，修改速度不改变音符发声时间。","Use audio seconds; tempo edits do not change note playback timing.","音声の秒数で指定し、ノートの発音時刻は維持します。"));
                });
                ui.weak(t("导入新轨保留现有工程速度；导出 MIDI 包含检测的速度变化。","Import preserves the project tempo; MIDI export includes detected changes.","トラック追加は既存テンポを維持し、MIDI 出力には検出した変化を含めます。"));
                if ui.button(t("导出含速度变化的 MIDI…","Export MIDI with tempo map…","テンポ付き MIDI を出力…")).clicked(){
                    if let Some(path)=rfd::FileDialog::new().add_filter("MIDI",&["mid"]).set_file_name("vocals.mid").save_file(){
                        if let Err(e)=crate::synthesis::vocal_midi::export(&result.midi_for_export(false),&path){tool.error=Some(e);}
                    }
                }
                for warning in &result.midi.warnings{ui.weak(warning);}
                if let Some(track)=result.midi.tracks.first(){
                    ScrollArea::vertical().id_salt("clip-vocal-notes").max_height(150.0).show_rows(ui,20.0,track.notes.len(),|ui,rows|{
                        for i in rows{let n=&track.notes[i];ui.monospace(format!("{:7.2}s  MIDI {:3}  {}",result.midi.time.seconds_at(n.onset),n.pitch,n.lyrics.as_deref().unwrap_or("—")));}
                    });
                }
                if ui.add_enabled(!busy&&count>0,Button::new(t("导入为新歌声轨","Import as new vocal track","新しい歌声トラックに追加"))).clicked(){import=true;}
            }
        });
        ui.separator();
        if ui.button(t("关闭","Close","閉じる")).clicked(){close=true;}
    });
    if apply_tempo {
        if let Some(result)=tool.result.as_mut(){
            match result.set_tempo_markers(&tool.tempo_edit){Ok(())=>tool.error=None,Err(e)=>tool.error=Some(e)}
        }
    }
    if import{
        if let Some(result)=&tool.result{
            crate::ui::phonemes::phoneme_deactivate(app);
            app.commit_lyric();
            app.commit_phoneme_text();
            match app.editor.import_vocal_transcription_at(result,if tool.preserve_pitch{1.0}else{0.0},false,origin,tool.round){
                Ok(summary)=>{
                    app.status=format!("{}: {}",t("已导入人声识别音符","Imported vocal notes","歌声ノートをインポート"),summary.notes);
                    app.piano_collapsed=false;app.view.arrangement_collapsed=false;
                    if let Some(first)=app.editor.notes().first(){
                        let offset=app.editor.active_ref().map_or(0,|r|r.blick_offset);
                        let start=crate::model::beats(first.onset+offset).floor().max(0.0);
                        app.view.piano.start=start;app.view.arrangement.start=start;
                        app.view.top_pitch=(first.pitch+9).clamp(12,127) as f32;
                    }
                    close=true;
                }
                Err(e)=>tool.error=Some(e),
            }
        }
    }
    if configure{
        super::super::open_vocal_midi_settings(app,ctx);
        close=true;
    }
    if !close&&(!modal.should_close()||tool.job.is_some()){app.vocal_midi_clip=Some(tool);}
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]
    fn required_pipeline_and_sensitivity_are_job_local(){
        let base=qwen::Config{aligner:"tifa".into(),rosvot:true,language:"English".into(),..Default::default()};
        let (low,lo)=pipeline(&base,"Japanese",0,90.0);
        let (high,hi)=pipeline(&base,"Chinese",100,90.0);
        assert!(low.enabled&&low.separation&&low.rmvpe&&!low.rosvot);
        assert_eq!(low.aligner,"qwen");assert_eq!(low.language,"Japanese");
        assert_eq!(high.language,"Chinese");assert!(high.rmvpe_threshold<low.rmvpe_threshold);
        assert!(hi.min_ms<lo.min_ms);assert_eq!(lo.bpm,90.0);
        assert_eq!(base.aligner,"tifa");assert!(base.rosvot);assert!(!base.separation);
    }
}
