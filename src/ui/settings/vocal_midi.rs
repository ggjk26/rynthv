mod models;
mod review;
mod audition;
mod regions;
use crate::app::{App, MidiImport, MidiImportMode, MidiImportPhase};
use crate::synthesis::vocal_midi::{self, Options,VocalTranscription,CalibrationReport,SegmentationSettings};
use eframe::egui::*;
use std::{path::PathBuf, sync::{Arc, atomic::{AtomicBool, Ordering}, mpsc::{self, Receiver, TryRecvError}}};

#[derive(Default)]
pub struct Tool {
    models: models::Manager,
    regions: regions::Tool,
    review:review::Review,
    audio: Option<PathBuf>,
    labels: Option<PathBuf>,
    known_text: String,
    options: Options,
    job: Option<(Receiver<Result<VocalTranscription,String>>, Arc<AtomicBool>)>,
    local_job:bool,
    progress:vocal_midi::qwen::ProgressSink,
    result: Option<VocalTranscription>,
    pitch_strength: Option<f32>,
    midi_literal_phones: bool,
    estimated_timing:bool,
    reference_midi:Option<PathBuf>,
    reference_f0:Option<PathBuf>,
    evaluation:Option<String>,
    calibration_job:Option<(Receiver<Result<CalibrationReport,String>>,Arc<AtomicBool>)>,
    calibration:Option<CalibrationReport>,
    quick_settings:Option<SegmentationSettings>,
    error: Option<String>,
}

impl Tool{
    pub(crate) fn stop_review_audio(&mut self){self.review.stop_audio();}
}

impl Drop for Tool {
    fn drop(&mut self) {
        if let Some((_, cancel)) = &self.job { cancel.store(true, Ordering::Relaxed); }
        if let Some((_,cancel))=&self.calibration_job{cancel.store(true,Ordering::Relaxed);}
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
            let local=std::mem::take(&mut tool.local_job);
            match result {
                Ok(file) if local=>{
                    if let Some(old)=tool.result.replace(file){
                        tool.review.record_external(&old,tool.result.as_ref().expect("local result installed"));
                    }
                    tool.evaluation=None;tool.calibration=None;tool.error=None;
                },
                Ok(file) => {let settings=file.segmentation_settings();tool.options.min_ms=settings.min_ms;tool.options.gap_ms=settings.gap_ms;tool.options.stabilize=settings.stabilize;tool.options.adaptive=settings.adaptive;tool.quick_settings=Some(settings);tool.result = Some(file);tool.review.reset();tool.evaluation=None;tool.estimated_timing=false;tool.calibration=None;},
                Err(error) => tool.error = Some(error),
            }
        }
    }
    if let Some((rx,_))=&tool.calibration_job{
        let outcome=match rx.try_recv(){
            Ok(value)=>Some(value),
            Err(TryRecvError::Empty)=>None,
            Err(TryRecvError::Disconnected)=>Some(Err("Calibration worker stopped".into())),
        };
        if let Some(outcome)=outcome{
            tool.calibration_job=None;
            match outcome{Ok(report)=>tool.calibration=Some(report),Err(e)=>tool.error=Some(e)}
        }
    }
    tool.regions.poll();
    let busy = tool.job.is_some()||tool.calibration_job.is_some()||tool.regions.busy();
    let before = app.preferences.vocal_midi_qwen.clone();
    // ROSVOT is retained on disk but intentionally paused.
    app.preferences.vocal_midi_qwen.rosvot = false;
    models::show(&mut tool.models, &mut app.preferences.vocal_midi_qwen, lang, ui, busy);
    if before != app.preferences.vocal_midi_qwen { tool.result = None;tool.calibration=None;tool.regions.clear_result(); }
    let qwen = app.preferences.vocal_midi_qwen.clone();
    let model_busy = tool.models.busy();
    ui.separator();
    ui.heading(t("音频转 MIDI", "Audio transcription", "音声変換"));
    ui.label(t("内置离线单人声识别；推荐无伴奏、无混响的干声。", "Offline monophonic pitch detection. Use isolated dry vocals.", "内蔵の単旋律音高検出。伴奏や残響のない歌声を推奨します。"));
    ui.add_enabled_ui(!busy && !model_busy, |ui| {
        if ui.button(t("选择人声音频…","Choose vocal audio…","歌声音声を選択…")).clicked() {
            if let Some(path) = rfd::FileDialog::new().add_filter("Audio", &["wav","mp3","flac","ogg","aiff","aif"]).pick_file() {
                tool.audio = Some(path);
                tool.regions.clear_result();
                tool.reference_midi=None;tool.reference_f0=None;tool.evaluation=None;
                tool.labels = None;
                tool.known_text.clear();
                tool.result = None;
                tool.error = None;
            }
        }
        if let Some(path) = &tool.audio { ui.label(path.display().to_string()); }
        ui.separator();
        ui.label(t("可选：外置歌词 JSON / 全曲 TextGrid（words + phones）","Optional: timed lyrics JSON / full-song TextGrid (words + phones)","任意：歌詞 JSON / 全曲 TextGrid（words + phones）"));
        ui.horizontal(|ui| {
            if ui.button(t("选择对齐文件…","Choose alignment…","アラインメントを選択…")).clicked() {
                if let Some(path) = rfd::FileDialog::new().add_filter("Alignment",&["json","TextGrid","textgrid"]).pick_file() {
                    tool.labels = Some(path);
                    tool.regions.clear_result();
                    tool.result = None;
                }
            }
            if ui.button(t("清除","Clear","クリア")).clicked() { tool.labels = None; tool.result = None; tool.regions.clear_result(); }
        });
        if let Some(path) = &tool.labels { ui.label(path.display().to_string()); }
        ui.weak(r#"[{"start":0.12,"end":0.42,"text":"la"}]"#);
        ui.weak(t("支持 Vocal2Midi 导出的 UTF-8 长格式全曲 TextGrid；选英语可匹配部分音素边界。不要选单独切片的 TextGrid。","Supports Vocal2Midi full-song UTF-8 long-format TextGrid; select English for validated phone timing. Do not select a chunk TextGrid.","Vocal2Midi の UTF-8 長形式全曲 TextGrid に対応。英語を選択すると一部の音素境界を照合。切片単体は不可。"));
        ui.add_enabled_ui(qwen.enabled && tool.labels.is_none() && !tool.regions.enabled,|ui|{
            ui.label(t("已知歌词（可选）","Known lyrics (optional)","既知の歌詞（任意）"));
            if qwen.uses_tifa(){ui.weak(t("TiFA 已知歌词模式仅支持英语：先进行纯文本 ASR 匹配，再由 TiFA 分片对齐，不运行 ForcedAligner。","TiFA reference mode: English only, text-only ASR matching followed by TiFA alignment; no ForcedAligner.","TiFA 参照歌詞は英語のみ。テキスト ASR 照合後に TiFA。ForcedAligner は不使用。"));}else if qwen.uses_sliced_reference(){ui.weak(t("按演唱顺序输入完整英语歌词（含重复副歌）；先 ASR 匹配，再分片对齐，最长 15 分钟。","Enter complete English lyrics in sung order, including repeats; ASR matching then sliced alignment, up to 15 minutes.","繰り返しを含む歌唱順の英語歌詞を入力。ASR 照合後に分割アラインメント。最大15分。"));}else{ui.weak(t("填写正确歌词并指定语言，跳过 ASR；限 280 秒。","Enter correct lyrics and select a language to bypass ASR; up to 280 seconds.","正しい歌詞と言語を指定すると ASR を省略。最大280秒。"));}
            if ui.add(TextEdit::multiline(&mut tool.known_text).desired_rows(4).desired_width(f32::INFINITY)).changed(){tool.result=None;}
        });
        let known=qwen.enabled && tool.labels.is_none() && !tool.known_text.trim().is_empty();
        if matches!(qwen.language.as_str(),"Chinese"|"Japanese"){ui.weak(t("中日文多音节词自动使用内置词典与音符/声学证据分配；证据不足时保留整词。原生工程保留显式音素。","Chinese/Japanese multi-syllable words use built-in pronunciation and note/acoustic evidence; insufficient evidence keeps the whole word. Native import preserves explicit phones.","中国語・日本語の複数音節は内蔵辞書とノート・音響根拠で配分。不足時は単語を保持し、プロジェクトには明示音素を保持。"));}
        if qwen.language!="English"{tool.options.english_syllables=false;}
        let syllables_changed=ui.add_enabled(qwen.language=="English",Checkbox::new(&mut tool.options.english_syllables,t("英文音节分配（显式音素）","English syllable allocation (literal phones)","英語音節配分（音素表記）"))).on_hover_text(t("仅有足够音符或发音起点证据时拆分；部分歌词将显示为显式音素。","Split only with sufficient note or reattack evidence; some lyrics become literal phones.","ノート・再発音の根拠が十分な場合のみ分割。歌詞は音素表記になります。")).changed();
        let mut changed = ui.checkbox(&mut tool.options.adaptive,t("局部自适应分割（实验性）","Local adaptive segmentation (experimental)","局所適応分割（実験的）")).on_hover_text(t("有声学或歌词边界支持时允许短于目标时长的音符，保护真实休止。","Allows shorter notes only with acoustic or lyric boundary evidence; protects rests.","音響・歌詞境界の根拠がある短いノートを保持し、休符を保護します。")).changed() | syllables_changed | ui.checkbox(&mut tool.options.stabilize,t("稳定音高与顺序歌词匹配（推荐）","Stable pitch and monotone lyric mapping (recommended)","音高安定化と順序歌詞照合（推奨）")).on_hover_text(t("按时间和顺序匹配歌词；未匹配的音符保留为旋律，避免漏词导致后续错位。关闭时使用旧版重叠匹配。","Match lyrics by time and order; retain unmatched melody notes. Off uses legacy overlap mapping.","時刻・順序で歌詞を照合。未対応ノートは旋律のみ保持。無効時は従来方式。")).changed();
        changed |= ui.add(Slider::new(&mut tool.options.bpm,30.0..=300.0).step_by(1.0).text("BPM")).changed();
        changed |= ui.add(Slider::new(&mut tool.options.min_ms,30..=500).suffix(" ms").text(t("最短音符","Minimum note","最短ノート"))).changed();
        changed |= ui.add(Slider::new(&mut tool.options.gap_ms,0..=40).step_by(10.0).suffix(" ms").text(t("最大音高断续桥接","Maximum F0 gap bridge","最大 F0 欠落補間"))).changed();
        changed |= ui.add(Slider::new(&mut tool.options.confidence,0.5..=0.99).step_by(0.01).text(t("周期性阈值","Periodicity threshold","周期性しきい値"))).changed();
        if changed { tool.result = None; tool.regions.clear_result(); }
        tool.regions.controls(ui,lang,&qwen,tool.audio.as_deref(),tool.labels.as_deref(),tool.options);
        if tool.regions.enabled { tool.result=None; }
        if ui.add_enabled(!tool.regions.enabled && tool.audio.is_some() && qwen.pipeline_can_start(tool.labels.is_some(),known), Button::new(t("开始识别","Transcribe","解析開始"))).clicked() {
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
                tool.progress=vocal_midi::qwen::ProgressSink::default();
                let progress=tool.progress.clone();
                match std::thread::Builder::new().name("vocal-midi".into()).spawn(move || {
                    let result=vocal_midi::qwen::with_progress(progress,||vocal_midi::qwen::transcribe(&qwen,&path,labels.as_deref(),known_text.as_deref(),options,&worker_cancel));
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
    let known=!tool.regions.enabled&&qwen.enabled&&tool.labels.is_none()&&!tool.known_text.trim().is_empty();
    if !tool.regions.enabled && !qwen.environment_ready(tool.labels.is_some(),known){
        ui.weak(t("请配置所需 Python 环境、语言及手动管理的后端。","Configure required Python, language and manually managed backend.","必要な Python・言語・手動管理バックエンドを設定。"));
    }else if !tool.regions.enabled {
        let missing=qwen.missing_models(tool.labels.is_some(),known);
        if !missing.is_empty(){ui.label(format!("{}: {}",if qwen.auto_download{t("开始识别时将自动下载","Will download on transcription","解析開始時に取得")}else{t("需要下载模型","Models required","モデル取得が必要")},missing.join(", ")));}
    }
    if let Some((_, cancel)) = &tool.job {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(if tool.local_job{t("正在局部重新分割…","Resegmenting selected range…","選択範囲を再分割中…")}else{t("正在准备模型、识别歌词及音高…","Preparing models, transcribing lyrics and pitch…","モデル準備・歌詞・音高解析中…")});
            if ui.button(t("取消","Cancel","キャンセル")).clicked() { cancel.store(true,Ordering::Relaxed); }
        });
        if !tool.local_job{models::show_progress(ui,&tool.progress);}
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(150));
    }
    if let Some(error) = &tool.error { ui.colored_label(Color32::LIGHT_RED,error); }
    if !busy { models::show_metrics(ui,&tool.progress,lang); }
    if tool.result.is_none(){tool.calibration=None;tool.quick_settings=None;tool.review.reset();}
    if let Some((_,cancel))=&tool.calibration_job{
        ui.horizontal(|ui|{ui.spinner();ui.label(t("正在比较分割参数…","Comparing segmentation parameters…","分割パラメータを比較中…"));if ui.button(t("取消","Cancel","キャンセル")).clicked(){cancel.store(true,Ordering::Relaxed);}});
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(150));
    }
    let mut apply_calibration=false;
    let region_output=tool.regions.output(ui,lang,tool.audio.as_deref(),&app.editor.project.time,app.midi_import.is_none()&&!busy&&!model_busy);
    let (mut import,region_native)=match region_output{
        Some(regions::Output::Midi(import))=>(Some(import),None),
        Some(regions::Output::Native(result,strength,timing))=>(None,Some((result,strength,timing))),
        None=>(None,None),
    };
    let mut native_import = None;
    if let Some(result)=&mut tool.result{
        let review=CollapsingHeader::new(t("转换校对与局部修正","Review and correct transcription","変換結果の確認・局所修正")).default_open(true).show(ui,|ui|{
            match tool.review.show(result,ui,lang,!busy&&!model_busy,tool.audio.as_deref(),!app.editor.transport.playing){
                Ok(true)=>{tool.evaluation=None;tool.calibration=None;tool.error=None;},
                Ok(false)=>{},Err(e)=>tool.error=Some(e),
            }
        });
        if review.body_returned.is_none(){tool.review.stop_audio();}
    }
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
                        if let Some(ms)=result.vowel_offset(n.onset){ui.weak(format!("{} V {:+.0}ms · {}",if result.has_measured_phone_timing(n.onset){"FA"}else{"~"},ms*1000.0,result.phone_boundary_count(n.onset)));}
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
        if result.estimated_vowels()>0{
            ui.label(format!("{}: {} (FA: {})",t("可用音素时间的音符","Notes with phone timing","音素時刻付きノート"),result.estimated_vowels(),result.measured_phone_notes()));
            ui.checkbox(&mut tool.estimated_timing,t("应用音素边界（实验性，仅支持此控制的声库）","Apply phone boundaries (experimental, compatible voices only)","音素境界を適用（実験的、対応音源のみ）"));
            ui.weak(t("原生 SV1 不支持此控制。FA 表示外部对齐的匹配边界；~ 表示中日英清擦音后的估计元音起点。未匹配音素不覆盖。","Native SV1 rejects this control. FA means matched external alignment; ~ means estimated vowel onset after an unvoiced fricative (Chinese, Japanese, English). Unmatched phones are not overridden.","ネイティブ SV1 非対応。FA は外部照合境界、~ は中日英の摩擦音後の母音推定。未照合音素は上書きしません。"));
        }
        if result.has_syllables(){ui.checkbox(&mut tool.midi_literal_phones,t("MIDI 歌词使用显式音素（兼容旧方式）","Use literal phoneme lyrics in MIDI (legacy)","MIDI 歌詞に音素表記を使用（旧方式）"));}
        if ui.add_enabled(!busy&&app.midi_import.is_none(),Button::new(t("导入当前工程：音符、歌词与音高曲线","Import notes, lyrics and pitch curves","ノート・歌詞・音高曲線をインポート"))).clicked(){native_import=Some((result.clone(),*strength,tool.estimated_timing));}
        ui.separator();
        if result.can_resegment(){
            ui.label(t("快速重新分割（复用模型结果）","Quick resegmentation (reuse model output)","高速再分割（モデル結果を再利用）"));
            let settings=tool.quick_settings.get_or_insert(result.segmentation_settings());
            ui.add_enabled_ui(!busy&&!model_busy,|ui|{
                ui.horizontal_wrapped(|ui|{
                    if ui.button(t("均衡","Balanced","バランス")).clicked(){settings.min_ms=80;settings.gap_ms=20;settings.stabilize=true;settings.adaptive=true;}
                    if ui.button(t("快速歌词 / 短音","Fast lyrics / short notes","速い歌詞・短音")).clicked(){settings.min_ms=50;settings.gap_ms=10;settings.stabilize=true;settings.adaptive=true;}
                    if ui.button(t("长音 / 颤音","Sustains / vibrato","ロングトーン・ビブラート")).clicked(){settings.min_ms=120;settings.gap_ms=20;settings.stabilize=true;settings.adaptive=false;}
                    if ui.button(t("恢复当前结果参数","Reset to current result","現在の結果に戻す")).clicked(){*settings=result.segmentation_settings();}
                });
                ui.weak(t("预设仅修改待应用参数，点击重新分割后生效，无需重新加载模型。","Presets edit pending settings; click Resegment to apply without model inference.","プリセットは再分割で適用。モデル再推論不要。"));
                ui.add(Slider::new(&mut settings.min_ms,30..=500).step_by(10.0).suffix(" ms").text(t("最短音符","Minimum note","最短ノート")));
                ui.add(Slider::new(&mut settings.gap_ms,0..=40).step_by(10.0).suffix(" ms").text(t("最大桥接","Max gap bridge","最大補間")));
                ui.checkbox(&mut settings.stabilize,t("稳定分割","Stable segmentation","安定分割"));
                ui.checkbox(&mut settings.adaptive,t("局部自适应分割","Local adaptive segmentation","局所適応分割"));
                let (start,end)=tool.review.local_range();
                ui.label(format!("{}: {start:.3}–{end:.3}s",t("局部范围","Local range","局所範囲")));
                if ui.add_enabled(start.is_finite()&&end.is_finite()&&end-start>=0.05,Button::new(t("仅重新分割选定范围","Resegment selected range only","選択範囲のみ再分割"))).clicked(){
                    let source=result.clone();let settings=*settings;
                    let(tx,rx)=mpsc::channel();let cancel=Arc::new(AtomicBool::new(false));let worker_cancel=cancel.clone();let ctx=ui.ctx().clone();
                    match std::thread::Builder::new().name("vocal-local-resegment".into()).spawn(move||{
                        let r=source.resegment_range(start,end,settings,&worker_cancel);
                        let r=if worker_cancel.load(Ordering::Relaxed){Err("Cancelled".into())}else{r};
                        let _=tx.send(r);ctx.request_repaint();
                    }){
                        Ok(_)=>{tool.job=Some((rx,cancel));tool.local_job=true;tool.error=None;tool.calibration=None;},
                        Err(e)=>tool.error=Some(e.to_string()),
                    }
                }
                if ui.add_enabled(tool.job.is_none(),Button::new(t("全曲重新分割","Resegment whole song","全曲再分割"))).clicked(){
                    let source=result.clone();let settings=*settings;
                    let (tx,rx)=mpsc::channel();let cancel=Arc::new(AtomicBool::new(false));let worker_cancel=cancel.clone();let ctx=ui.ctx().clone();
                    match std::thread::Builder::new().name("vocal-resegment".into()).spawn(move||{let r=source.resegment(settings,&worker_cancel);let r=if worker_cancel.load(Ordering::Relaxed){Err("Cancelled".into())}else{r};let _=tx.send(r);ctx.request_repaint();}){
                        Ok(_)=>{tool.job=Some((rx,cancel));tool.error=None;tool.calibration=None;},
                        Err(e)=>tool.error=Some(e.to_string()),
                    }
                }
            });
        }
        ui.label(t("参考结果准确度评测","Reference-based evaluation","参照データによる評価"));
        ui.weak(t("必须使用同一音频的人工校对参考，时间零点一致。歌词指标仅在词元粒度一致时有意义。","Use a corrected reference for the same audio and time origin. Lyric error is meaningful only with matching token granularity.","同一音声・同一時刻原点の修正済み参照を使用。歌詞評価には同じ単語粒度が必要です。"));
        if ui.add_enabled(!busy,Button::new(t("选择参考 MIDI…","Select reference MIDI…","参照 MIDI を選択…"))).clicked(){tool.reference_midi=rfd::FileDialog::new().add_filter("MIDI",&["mid","midi"]).pick_file();tool.calibration=None;tool.evaluation=None;}
        if let Some(path)=&tool.reference_midi{
            ui.weak(path.display().to_string());
            if ui.add_enabled(!busy&&!model_busy&&tool.job.is_none()&&result.can_resegment(),Button::new(t("自动校准分割参数","Calibrate segmentation","分割パラメータを校正"))).clicked(){
                let source=result.clone();let path=path.clone();let (tx,rx)=mpsc::channel();
                let cancel=Arc::new(AtomicBool::new(false));let worker_cancel=cancel.clone();let ctx=ui.ctx().clone();
                match std::thread::Builder::new().name("vocal-calibration".into()).spawn(move||{
                    let r=crate::midi::load(&path).and_then(|reference|source.calibrate(&reference,&worker_cancel));
                    let r=if worker_cancel.load(Ordering::Relaxed){Err("Cancelled".into())}else{r};
                    let _=tx.send(r);ctx.request_repaint();
                }){
                    Ok(_)=>{tool.calibration_job=Some((rx,cancel));tool.calibration=None;tool.error=None;},
                    Err(e)=>tool.error=Some(e.to_string()),
                }
            }
            if ui.button(t("评测音符与歌词","Evaluate notes and lyrics","ノート・歌詞を評価")).clicked(){
                match crate::midi::load(path).and_then(|r|result.compare_midi(&r)){
                    Ok(m)=>tool.evaluation=Some(format!("Notes: {}/{} reference; predicted {}\nOnset F1: {:.2}% | Onset+offset F1: {:.2}%\nPrecision: {:.2}% | Recall: {:.2}%\nMissed: {} | Extra: {}\nOnset MAE: {:?} ms | Offset MAE: {:?} ms\nLyric token error: {}",m.matched,m.reference,m.predicted,m.onset_f1*100.0,m.onset_offset_f1*100.0,m.onset_precision*100.0,m.onset_recall*100.0,m.missed_notes,m.extra_notes,m.onset_mae_ms,m.offset_mae_ms,m.lyric_token_error_rate.map(|v|format!("{:.2}%",v*100.0)).unwrap_or_else(||"N/A".into()))),
                    Err(e)=>{tool.evaluation=None;tool.error=Some(e);}
                }
            }
        }
        if let Some(report)=&tool.calibration{
            ui.label(format!("{}: {} | {}: {}",t("有效候选","Evaluated candidates","評価候補"),report.evaluated,t("无有效音符","No usable notes","有効ノートなし"),report.rejected));
            ui.monospace(format!("Onset F1: {:.2}% → {:.2}%\nOnset+offset F1: {:.2}% → {:.2}%\nMinimum: {} → {} ms | Gap: {} → {} ms\nStable: {} → {}",report.baseline.onset_f1*100.0,report.best.onset_f1*100.0,report.baseline.onset_offset_f1*100.0,report.best.onset_offset_f1*100.0,report.baseline_settings.min_ms,report.best_settings.min_ms,report.baseline_settings.gap_ms,report.best_settings.gap_ms,report.baseline_settings.stabilize,report.best_settings.stabilize));
            ui.label(format!("{}: {} → {}",t("自适应分割","Adaptive segmentation","適応分割"),report.baseline_settings.adaptive,report.best_settings.adaptive));
            ui.weak(t("仅对当前参考样本校准，不代表其他歌曲的准确率。","Tuned on this reference only; not a general accuracy estimate.","この参照にのみ校正。一般精度の保証ではありません。"));
            if ui.add_enabled(!busy&&tool.job.is_none(),Button::new(t("应用最佳候选","Apply best candidate","最良候補を適用"))).clicked(){apply_calibration=true;}
        }
        if ui.button(t("选择参考 F0 CSV…","Select reference F0 CSV…","参照 F0 CSV を選択…")).clicked(){tool.reference_f0=rfd::FileDialog::new().add_filter("CSV",&["csv"]).pick_file();}
        if let Some(path)=&tool.reference_f0{
            ui.weak(path.display().to_string());
            if ui.button(t("评测连续音高","Evaluate F0","連続音高を評価")).clicked(){
                match result.compare_f0_csv(path){
                    Ok(m)=>tool.evaluation=Some(format!("Raw pitch accuracy (50 cents): {:.2}%\nRaw chroma accuracy: {:.2}%\nOctave errors: {} / {} paired voiced frames ({:.2}%)\nVoicing recall: {:.2}% | False alarm: {:.2}%\nOverall accuracy: {:.2}% | Cents MAE: {:?}",m.raw_pitch_accuracy*100.0,m.raw_chroma_accuracy*100.0,m.octave_error_frames,m.paired_voiced,m.octave_error_rate*100.0,m.voicing_recall*100.0,m.voicing_false_alarm*100.0,m.overall_accuracy*100.0,m.cents_mae)),
                    Err(e)=>{tool.evaluation=None;tool.error=Some(e);}
                }
            }
        }
        if let Some(report)=&tool.evaluation{ui.monospace(report);}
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
        if ui.add_enabled(!busy&&tool.job.is_none()&&app.midi_import.is_none(),Button::new(t("仅导入 MIDI 音符","Import MIDI notes only","MIDI ノートのみ追加"))).clicked() {
            let file = vocal_midi::at_project_time(&result.midi_for_export(tool.midi_literal_phones),&app.editor.project.time);
            import = Some(MidiImport { path: tool.audio.clone().unwrap_or_default(), mode: MidiImportMode::Tracks, phase: MidiImportPhase::Ready { file, selected:vec![true] }, validation_error: None });
        }
    }
    if apply_calibration{
        if let Some(report)=tool.calibration.take(){
            let settings=report.best_settings;
            tool.options.min_ms=settings.min_ms;tool.options.gap_ms=settings.gap_ms;tool.options.stabilize=settings.stabilize;tool.options.adaptive=settings.adaptive;
            tool.quick_settings=Some(settings);tool.result=Some(report.result);tool.review.reset();tool.evaluation=None;tool.estimated_timing=false;
        }
    }
    if let Some((result,strength,estimated_timing))=native_import {
        crate::ui::phonemes::phoneme_deactivate(app);
        app.commit_lyric();
        match app.editor.import_vocal_transcription(&result,strength,estimated_timing){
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
    if let Some((result,strength,timing))=region_native {
        crate::ui::phonemes::phoneme_deactivate(app);
        app.commit_lyric();
        match app.editor.import_vocal_regions(&result,strength,timing){
            Ok(summary)=>{
                app.settings=false;app.piano_collapsed=false;app.view.arrangement_collapsed=false;
                if let Some(first)=app.editor.notes().first(){
                    let offset=app.editor.active_ref().map_or(0,|r|r.blick_offset);
                    let start=crate::model::beats(first.onset+offset).floor().max(0.0);
                    app.view.piano.start=start;app.view.arrangement.start=start;
                    app.view.top_pitch=(first.pitch+9).clamp(12,127) as f32;
                }
                app.status=format!("{}: {} / {}",t("已导入分段识别","Imported vocal regions","区間認識をインポート"),summary.tracks,summary.notes);
            },
            Err(error)=>app.vocal_midi.error=Some(error),
        }
    }
    if let Some(import) = import {
        app.midi_import = Some(import);
        app.settings = false;
    }
}
