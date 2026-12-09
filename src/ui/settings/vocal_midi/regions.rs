//! Manual recognition regions; independent from the single-track review state.
use crate::{app::{MidiImport,MidiImportMode,MidiImportPhase}, model::TimeAxis,
    synthesis::vocal_midi::{self,Options,qwen,regions::{self,Region,RegionResult}}, ui::settings::UiLanguage};
use eframe::egui::*;
use std::{path::{Path,PathBuf}, sync::{Arc, atomic::{AtomicBool,Ordering}, mpsc::{self,Receiver,TryRecvError}}};

#[derive(Default)]
pub(super) struct Tool {
    pub(super) enabled:bool,
    regions:Vec<Region>,
    job:Option<(Receiver<Result<RegionResult,String>>,Arc<AtomicBool>)>,
    result:Option<RegionResult>,
    strength:Option<f32>,
    phone_timing:bool,
    preview_path:Option<PathBuf>,
    preview_job:Option<(Receiver<Result<Preview,String>>,Arc<AtomicBool>)>,
    preview:Option<Preview>,
    preview_error:Option<String>,
    error:Option<String>,
    progress:qwen::ProgressSink,
}
struct Preview { duration:f64, peaks:Vec<f32> }
fn preview_audio(path:&Path,cancel:&AtomicBool)->Result<Preview,String>{
    let pcm=crate::synthesis::instrumental::load_review_pcm(path,cancel)?;
    let channels=pcm.layout().channels();
    let frames=pcm.frames();
    let count=2048.min(frames);
    let mut peaks=Vec::with_capacity(count);
    for i in 0..count{
        if cancel.load(Ordering::Relaxed){return Err("Cancelled".into());}
        let start=i*frames/count*channels;
        let end=(i+1)*frames/count*channels;
        peaks.push(pcm.samples()[start..end].iter().fold(0.0_f32,|p,s|p.max(s.abs())));
    }
    let peak=peaks.iter().copied().fold(0.0_f32,f32::max).max(1e-6);
    for p in &mut peaks{*p/=peak;}
    Ok(Preview{duration:pcm.duration_seconds(),peaks})
}
pub(super) enum Output {
    Midi(MidiImport),
    Native(RegionResult,f32,bool),
}
impl Drop for Tool {
    fn drop(&mut self){if let Some((_,cancel))=&self.job{cancel.store(true,Ordering::Relaxed);}if let Some((_,cancel))=&self.preview_job{cancel.store(true,Ordering::Relaxed);}}
}
impl Tool {
    pub(super) fn busy(&self)->bool{self.job.is_some()}
    pub(super) fn clear_result(&mut self){self.result=None;self.error=None;}
    pub(super) fn poll(&mut self){
        if let Some((rx,_))=&self.preview_job{
            let result=match rx.try_recv(){Ok(r)=>Some(r),Err(TryRecvError::Empty)=>None,Err(TryRecvError::Disconnected)=>Some(Err("Audio preview worker stopped".into()))};
            if let Some(result)=result{
                self.preview_job=None;
                match result{Ok(p)=>self.preview=Some(p),Err(e)=>self.preview_error=Some(e)}
            }
        }
        let Some((rx,_))=&self.job else{return;};
        let result=match rx.try_recv(){
            Ok(r)=>r,Err(TryRecvError::Empty)=>return,
            Err(TryRecvError::Disconnected)=>Err("Region worker stopped".into()),
        };
        self.job=None;
        match result{Ok(file)=>{self.result=Some(file);self.error=None;},Err(e)=>self.error=Some(e)}
    }
    pub(super) fn controls(&mut self,ui:&mut Ui,lang:UiLanguage,config:&qwen::Config,audio:Option<&Path>,labels:Option<&Path>,options:Options){
        let t=|zh,en,ja|lang.text(zh,en,ja);
        ui.separator();
        if ui.checkbox(&mut self.enabled,t("手动分段识别（变速 BPM）","Manual recognition regions (variable BPM)","手動区間認識（可変 BPM）")).changed(){self.clear_result();}
        if !self.enabled{return;}
        if self.preview_path.as_deref()!=audio {
            if let Some((_,cancel))=self.preview_job.take(){cancel.store(true,Ordering::Relaxed);}
            self.preview_path=audio.map(Path::to_owned);self.preview=None;self.preview_error=None;
            self.regions.clear();self.clear_result();
            if let Some(path)=self.preview_path.clone(){
                let(tx,rx)=mpsc::channel();let cancel=Arc::new(AtomicBool::new(false));let worker=cancel.clone();let ctx=ui.ctx().clone();
                match std::thread::Builder::new().name("vocal-region-waveform".into()).spawn(move||{
                    let _=tx.send(preview_audio(&path,&worker));ctx.request_repaint();
                }){Ok(_)=>self.preview_job=Some((rx,cancel)),Err(e)=>self.preview_error=Some(e.to_string())}
            }
        }
        if self.preview_job.is_some(){ui.spinner();ui.ctx().request_repaint_after(std::time::Duration::from_millis(150));}
        if let Some(e)=&self.preview_error{ui.colored_label(Color32::LIGHT_RED,e);}
        if let Some(p)=&self.preview{ui.label(format!("{}: {:.3} s",t("音频总时长","Audio duration","音声の長さ"),p.duration));}
        if self.regions.is_empty() && self.preview_job.is_none(){
            let end=self.preview.as_ref().map_or(30.0,|p|p.duration.min(900.0));
            self.regions.push(Region{start:0.0,end,bpm:options.bpm,min_ms:options.min_ms,lyrics:String::new()});
        }
        if ui.add_enabled(self.preview.is_some(),Button::new(t("重置为全曲区段","Reset to full audio","全音声区間に戻す"))).clicked(){
            let duration=self.preview.as_ref().unwrap().duration;
            self.regions.clear();
            let mut start=0.0;
            while start<duration && self.regions.len()<64{
                let end=(start+900.0_f64).min(duration);
                self.regions.push(Region{start,end,bpm:options.bpm,min_ms:options.min_ms,lyrics:String::new()});
                start=end;
            }
            self.clear_result();
        }
        ui.weak(t("按原音频秒数设置区间，按时间顺序排列，不可重叠。每段独立识别并输出一条音轨；未选区域不识别。","Enter original audio times in seconds, ordered without overlap. Each region is recognized independently and exported to one track; gaps are skipped.","元音声の秒数で重複しない区間を設定。各区間を独立認識し、別トラックに出力します。"));
        ui.weak(t("每段可设最短音符时长（快速说唱可调低）。已知歌词请分段填写；外置对齐文件优先。","Set minimum note length per region (lower for fast rap). Enter known lyrics per region; external alignment takes priority.","区間ごとに最短ノートを設定。既知歌詞は区間別に入力。外部アラインメントを優先します。"));
        let mut remove=None;let mut changed=false;
        for (i,r) in self.regions.iter_mut().enumerate(){
            ui.push_id(("vocal-region",i),|ui|{
                ui.horizontal_wrapped(|ui|{
                    ui.strong(format!("#{}",i+1));
                    ui.label(t("开始(s)","Start(s)","開始(s)"));
                    changed|=ui.add(DragValue::new(&mut r.start).range(0.0..=36000.0).speed(0.1).max_decimals(3)).changed();
                    ui.label(t("结束(s)","End(s)","終了(s)"));
                    changed|=ui.add(DragValue::new(&mut r.end).range(0.0..=36000.0).speed(0.1).max_decimals(3)).changed();
                    ui.label("BPM");
                    changed|=ui.add(DragValue::new(&mut r.bpm).range(30.0..=300.0).speed(0.5)).changed();
                    changed|=ui.add(DragValue::new(&mut r.min_ms).range(30..=500).suffix(" ms")).changed();
                    if ui.small_button(t("删除","Remove","削除")).clicked(){remove=Some(i);}
                });
                if config.enabled&&labels.is_none(){
                    changed|=ui.add(TextEdit::multiline(&mut r.lyrics).desired_rows(2).hint_text(t("本段已知歌词（可选）","Known lyrics for this region (optional)","区間の既知歌詞（任意）"))).changed();
                }
            });
        }
        if let Some(i)=remove{self.regions.remove(i);changed=true;}
        let next_start=self.regions.last().map_or(0.0,|r|r.end);
        let next_end=self.preview.as_ref().map_or(next_start+30.0,|p|(next_start+30.0).min(p.duration));
        if ui.add_enabled(self.regions.len()<64&&next_end-next_start>=0.05,Button::new(t("添加下一段","Add next region","次の区間を追加"))).clicked(){
            self.regions.push(Region{start:next_start,end:next_end,bpm:options.bpm,min_ms:options.min_ms,lyrics:String::new()});changed=true;
        }
        if changed{self.clear_result();}
        let validation=regions::validate(&self.regions).and_then(|()|{
            if self.preview.as_ref().is_some_and(|p|self.regions.iter().any(|r|r.end>p.duration+0.5/48000.0)){
                Err(t("区段超出音频总时长","Region exceeds audio duration","区間が音声の長さを超えています").into())
            }else{Ok(())}
        });
        if validation.is_ok(){
            // Click any selected region to split it at the original song time.
            let duration=self.preview.as_ref().map_or_else(||self.regions.last().map_or(1.0,|r|r.end),|p|p.duration).max(0.05);
            ui.weak(t("时间轴：点击区段内部进行分割","Timeline: click inside a region to split it","タイムライン：区間内をクリックして分割"));
            let (rect,response)=ui.allocate_exact_size(vec2(ui.available_width().max(1.0),88.0),Sense::click());
            let painter=ui.painter_at(rect);
            painter.rect_filled(rect,3.0,ui.visuals().extreme_bg_color);
            let colors=[Color32::from_rgb(60,126,158),Color32::from_rgb(132,95,166),Color32::from_rgb(61,135,106)];
            let x=|sec:f64|rect.left()+rect.width()*(sec/duration) as f32;
            for (i,r) in self.regions.iter().enumerate(){
                let rr=Rect::from_min_max(pos2(x(r.start),rect.top()+2.0),pos2(x(r.end),rect.bottom()-13.0));
                painter.rect_filled(rr,2.0,colors[i%colors.len()]);
                if rr.width()>48.0{
                    painter.text(rr.center(),Align2::CENTER_CENTER,format!("#{} · {}",i+1,r.bpm),FontId::proportional(11.0),Color32::WHITE);
                }
            }
            if let Some(p)=&self.preview{
                let mid=rect.top()+(rect.height()-13.0)*0.5;
                let half=(rect.height()-17.0)*0.5;
                let columns=(rect.width() as usize).clamp(1,2048).min(p.peaks.len());
                for i in 0..columns{
                    let a=i*p.peaks.len()/columns;
                    let b=(i+1)*p.peaks.len()/columns;
                    let peak=p.peaks[a..b].iter().copied().fold(0.0_f32,f32::max);
                    let x=rect.left()+rect.width()*(i as f32+0.5)/columns as f32;
                    painter.line_segment([pos2(x,mid-peak*half),pos2(x,mid+peak*half)],Stroke::new(1.0,Color32::from_white_alpha(120)));
                }
            }
            painter.text(rect.left_bottom(),Align2::LEFT_BOTTOM,"0 s",FontId::proportional(10.0),ui.visuals().text_color());
            painter.text(rect.right_bottom(),Align2::RIGHT_BOTTOM,format!("{duration:.2} s"),FontId::proportional(10.0),ui.visuals().text_color());
            if self.regions.len()<64 && response.clicked(){
                if let Some(p)=response.interact_pointer_pos(){
                    let sec=(((p.x-rect.left())/rect.width()).clamp(0.0,1.0) as f64*duration*1000.0).round()/1000.0;
                    if let Some(i)=self.regions.iter().position(|r|sec-r.start>=0.05&&r.end-sec>=0.05){
                        // Existing known lyrics cannot be partitioned reliably at an arbitrary click.
                        // Keep text intact and require the user to edit it before splitting.
                        if self.regions[i].lyrics.trim().is_empty(){
                            let mut right=self.regions[i].clone();
                            right.start=sec;self.regions[i].end=sec;
                            self.regions.insert(i+1,right);
                            self.clear_result();
                        }else{
                            self.error=Some(t("请先清空该段已知歌词，再分割并分别填写。","Clear the region's known lyrics before splitting, then enter them separately.","分割前に区間の既知歌詞を消去し、個別に入力してください。").into());
                        }
                    }
                }
            }
        }
        if let Err(e)=&validation{ui.colored_label(Color32::LIGHT_RED,e);}
        let ready=validation.is_ok()&&self.preview_job.is_none()&&self.regions.iter().all(|r|config.pipeline_can_start(labels.is_some(),config.enabled&&labels.is_none()&&!r.lyrics.trim().is_empty()));
        if !ready&&validation.is_ok()&&self.preview_job.is_none(){ui.weak(t("请检查各段所需模型、Python 环境及歌词语言。","Check each region's models, Python environment and lyric language.","各区間のモデル・Python・歌詞言語を確認してください。"));}
        if ui.add_enabled(ready&&audio.is_some()&&!self.busy(),Button::new(t("开始分段识别","Recognize regions","区間認識を開始"))).clicked(){
            let Some(audio)=audio.map(Path::to_owned) else{return;};
            let labels=labels.map(Path::to_owned);let config=config.clone();let regions=self.regions.clone();
            let(tx,rx)=mpsc::channel();let cancel=Arc::new(AtomicBool::new(false));let worker=cancel.clone();let ctx=ui.ctx().clone();
            self.clear_result();self.progress=qwen::ProgressSink::default();let progress=self.progress.clone();
            match std::thread::Builder::new().name("vocal-regions".into()).spawn(move||{
                let r=qwen::with_progress(progress,||regions::transcribe(&config,&audio,labels.as_deref(),&regions,options,&worker));
                let _=tx.send(if worker.load(Ordering::Relaxed){Err("Cancelled".into())}else{r});ctx.request_repaint();
            }){
                Ok(_)=>self.job=Some((rx,cancel)),Err(e)=>self.error=Some(e.to_string())
            }
        }
    }
    pub(super) fn output(&mut self,ui:&mut Ui,lang:UiLanguage,audio:Option<&Path>,target:&TimeAxis,can_import:bool)->Option<Output>{
        let t=|zh,en,ja|lang.text(zh,en,ja);
        if !self.enabled{return None;}
        if let Some((_,cancel))=&self.job{
            ui.horizontal(|ui|{
                ui.spinner();ui.label(t("正在分段识别…","Recognizing regions…","区間認識中…"));
                if ui.button(t("取消","Cancel","キャンセル")).clicked(){cancel.store(true,Ordering::Relaxed);}
            });
            super::models::show_progress(ui,&self.progress);
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(150));
        }
        if let Some(e)=&self.error{ui.colored_label(Color32::LIGHT_RED,e);}
        let result=self.result.as_ref()?;
        let file=&result.midi;
        ui.separator();
        ui.heading(t("分段识别结果","Region results","区間認識結果"));
        for track in &file.tracks{ui.label(format!("{} · {} notes",track.name,track.notes.len()));}
        for w in &file.warnings{ui.weak(w);}
        ui.weak(t("分段 MIDI 保留原始时间与歌词；导入现有工程时按现有节拍表映射秒数，不覆盖工程 BPM。新建工程可保留分段 BPM。","Region MIDI preserves original timing and lyrics. Appending maps seconds to the existing tempo map without replacing it; a new project retains region BPM.","区間 MIDI は元の時刻と歌詞を保持。追加時は既存テンポに時刻を写像し、新規プロジェクトでは区間 BPM を保持します。"));
        if ui.button(t("导出多音轨 MIDI…","Export multitrack MIDI…","マルチトラック MIDI を保存…")).clicked(){
            if let Some(mut p)=rfd::FileDialog::new().add_filter("MIDI",&["mid"]).set_file_name("vocal-regions.mid").save_file(){
                if p.extension().is_none(){p.set_extension("mid");}
                if let Err(e)=vocal_midi::export(file,&p){self.error=Some(e);}else{self.error=None;}
            }
        }
        let strength=self.strength.get_or_insert(0.75);
        ui.add(Slider::new(strength,0.0..=1.0).step_by(0.05).text(t("原唱音高曲线强度","Original pitch contour strength","原歌唱音高の強度")));
        ui.checkbox(&mut self.phone_timing,t("应用音素边界（实验性）","Apply phone timing (experimental)","音素境界を適用（実験的）"));
        if ui.add_enabled(can_import,Button::new(t("导入当前工程：分段音符、音素与 F0","Import regions with notes, phones and F0","区間ノート・音素・F0 を追加"))).clicked(){
            return Some(Output::Native(result.clone(),*strength,self.phone_timing));
        }
        let mut mode=None;
        if ui.add_enabled(can_import,Button::new(t("追加到当前工程（保持原时间）","Append tracks (preserve timing)","現在のプロジェクトに追加"))).clicked(){mode=Some(MidiImportMode::Tracks);}
        if ui.add_enabled(can_import,Button::new(t("新建变速工程（使用分段 BPM）","New variable-tempo project","可変テンポの新規プロジェクト"))).clicked(){mode=Some(MidiImportMode::NewProject);}
        let mode=mode?;
        let file=if mode==MidiImportMode::Tracks{vocal_midi::at_project_time(file,target)}else{file.clone()};
        let selected=file.tracks.iter().map(|t|!t.notes.is_empty()).collect();
        Some(Output::Midi(MidiImport{path:audio.map(Path::to_owned).unwrap_or_default(),mode,phase:MidiImportPhase::Ready{file,selected},validation_error:None}))
    }
}
