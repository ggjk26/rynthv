use crate::{synthesis::vocal_midi::{VocalTranscription,NoteCorrection,NoteReview,RecoveryCandidate,ReviewHistory,SplitCandidate},ui::settings::UiLanguage};
use eframe::egui::*;

#[derive(Default)]
pub(super) struct Review{
    rows:Vec<NoteReview>,
    selected:Option<usize>,
    draft:Option<NoteCorrection>,
    flagged_only:bool,
    zoom:f32,
    history:ReviewHistory,
    range_start:f64,
    range_end:f64,
    recovery:Vec<RecoveryCandidate>,
    recover_index:usize,
    split_at:f64,
    split_candidate:Option<SplitCandidate>,
}
impl Review{
    pub fn reset(&mut self){*self=Self::default();}
    pub fn local_range(&self)->(f64,f64){(self.range_start,self.range_end)}
    pub fn record_external(&mut self,old:&VocalTranscription,result:&VocalTranscription){
        self.history.record(old);self.refresh(result);
        let nearest=result.midi.tracks.first().and_then(|t|t.notes.iter().enumerate().find(|(i,_)|result.note_correction(*i).is_some_and(|n|n.end>self.range_start)).map(|(i,_)|i));
        if let Some(i)=nearest{self.select(result,i);}else{self.selected=None;self.draft=None;}
    }
    fn refresh(&mut self,result:&VocalTranscription){self.rows=result.note_reviews();self.recovery=result.recovery_candidates();self.recover_index=self.recover_index.min(self.recovery.len().saturating_sub(1));}
    fn select(&mut self,result:&VocalTranscription,index:usize){
        self.selected=Some(index);self.draft=result.note_correction(index);
        self.split_candidate=result.suggest_split(index);
        if let Some(d)=&self.draft{self.split_at=(d.start+d.end)*0.5;self.range_start=d.start;self.range_end=d.end;}
    }
    pub fn show(&mut self,result:&mut VocalTranscription,ui:&mut Ui,lang:UiLanguage,enabled:bool)->Result<bool,String>{
        let t=|zh:&'static str,en:&'static str,ja:&'static str|lang.text(zh,en,ja);
        let mut action=0;
        if self.rows.is_empty(){self.rows=result.note_reviews();self.recovery=result.recovery_candidates();}
        let flagged=self.rows.iter().filter(|r|r.needs_review()).count();
        ui.label(format!("{}: {flagged}/{}",t("建议检查音符","Notes to review","確認候補ノート"),self.rows.len()));
        ui.weak(t("标记基于 F0 覆盖、音高偏差与歌词缺失，不是模型置信度。颤音和辅音也可能被标记。","Flags reflect F0 coverage, pitch deviation and missing lyrics, not model confidence. Vibrato and consonants can also trigger flags.","F0 被覆・音高偏差・歌詞欠落による候補で、モデル信頼度ではありません。"));
        ui.checkbox(&mut self.flagged_only,t("只显示待检查项","Show flagged only","確認候補のみ"));
        let indices:Vec<_>=self.rows.iter().enumerate().filter_map(|(i,r)|(!self.flagged_only||r.needs_review()).then_some(i)).collect();
        ScrollArea::vertical().id_salt("vocal-review-list").max_height(150.0).show_rows(ui,22.0,indices.len(),|ui,range|{
            for j in range{
                let i=indices[j];let r=&self.rows[i];
                let Some(n)=result.note_correction(i)else{continue;};
                let mark=if r.manual_pitch{"✎"}else if r.needs_review(){"!"}else{" "};
                let cover=r.voiced_ratio.map_or("—".into(),|v|format!("{:.0}%",v*100.0));
                let deviation=r.median_error_cents.map_or("—".into(),|v|format!("{v:+.0}c"));
                let label=format!("{mark} {:6.2}s  {:3}  {cover:>4}  {deviation:>5}  {}",n.start,n.pitch,n.lyric);
                if ui.selectable_label(self.selected==Some(i),label).clicked(){self.select(result,i);}
            }
        });
        ui.horizontal(|ui|{
            if ui.button(t("下一处待检查","Next flagged","次の確認候補")).clicked(){
                if let Some(i)=self.rows.iter().enumerate().filter(|(_,r)|r.needs_review()).map(|(i,_)|i).find(|&i|self.selected.is_none_or(|s|i>s))
                    .or_else(||self.rows.iter().position(NoteReview::needs_review)){self.select(result,i);}
            }
            if ui.add_enabled(enabled&&self.history.undo_count()>0,Button::new(format!("{} ({})",t("撤销","Undo","元に戻す"),self.history.undo_count()))).clicked(){action=2;}
            if ui.add_enabled(enabled&&self.history.redo_count()>0,Button::new(format!("{} ({})",t("重做","Redo","やり直す"),self.history.redo_count()))).clicked(){action=7;}
        });
        if !self.recovery.is_empty(){
            ui.separator();
            ui.label(format!("{}: {}",t("漏检候选（稳定 F0 未覆盖区域）","Recovery candidates (uncovered stable F0)","未検出候補（未対応の安定 F0）"),self.recovery.len()));
            self.recover_index=self.recover_index.min(self.recovery.len()-1);
            ui.horizontal_wrapped(|ui|{
                if ui.button("◀").clicked(){self.recover_index=self.recover_index.saturating_sub(1);}
                if ui.button("▶").clicked(){self.recover_index=(self.recover_index+1).min(self.recovery.len()-1);}
                let c=&self.recovery[self.recover_index];
                ui.label(format!("{}/{} · {:.3}–{:.3}s · MIDI {} · {}",self.recover_index+1,self.recovery.len(),c.start,c.end,c.pitch,c.lyric.as_deref().unwrap_or("—")));
                if ui.add_enabled(enabled,Button::new(t("恢复此音符","Recover this note","このノートを復元"))).clicked(){action=6;}
            });
            ui.weak(t("候选可能是残响或伴奏，请核对后恢复；不会自动补音。","Candidates may be reverb or backing; confirm manually. Nothing is inserted automatically.","残響・伴奏の可能性があります。確認後に復元します。"));
        }
        if let Some(i)=self.selected{
            if self.zoom<=0.0{self.zoom=2.0;}
            ui.add(Slider::new(&mut self.zoom,0.5..=8.0).suffix(" s").text(t("显示范围","View range","表示範囲")));
            preview(ui,result,i,self.zoom as f64);
            ui.weak(t("蓝线：测得 F0；矩形：MIDI 音符；橙色：选中。","Blue: measured F0; rectangles: MIDI notes; orange: selected.","青線：測定 F0、矩形：MIDI、橙：選択。"));
            if let Some(draft)=&mut self.draft{
                ui.add_enabled_ui(enabled,|ui|{
                    ui.horizontal_wrapped(|ui|{
                        ui.label(t("起点","Start","開始"));ui.add(DragValue::new(&mut draft.start).speed(0.01).fixed_decimals(3).suffix(" s"));
                        ui.label(t("终点","End","終了"));ui.add(DragValue::new(&mut draft.end).speed(0.01).fixed_decimals(3).suffix(" s"));
                        ui.label("MIDI");ui.add(DragValue::new(&mut draft.pitch).range(0..=127));
                    });
                    ui.horizontal(|ui|{ui.label(t("歌词","Lyric","歌詞"));ui.text_edit_singleline(&mut draft.lyric);});
                    if ui.button(t("应用局部修正","Apply correction","局所修正を適用")).clicked(){action=1;}
                    if ui.button(t("重置输入","Reset fields","入力を戻す")).clicked(){action=3;}
                });
            }
            if let Some(current)=result.note_correction(i){
                ui.horizontal_wrapped(|ui|{
                    ui.label(t("拆分位置","Split at","分割位置"));
                    ui.add_enabled(enabled,DragValue::new(&mut self.split_at).speed(0.01).fixed_decimals(3).suffix(" s"));
                    if ui.add_enabled(enabled&&current.end-current.start>=0.04,Button::new(t("拆分音符","Split note","ノートを分割"))).clicked(){action=4;}
                    if ui.add_enabled(enabled&&i+1<self.rows.len(),Button::new(t("合并下一音符","Merge next note","次のノートと結合"))).clicked(){action=5;}
                });
                if let Some(c)=self.split_candidate{
                    ui.horizontal_wrapped(|ui|{
                        ui.label(format!("{} {:.3}s · {} → {}",t("声学切分候选","Acoustic split candidate","音響分割候補"),c.seconds,c.left_pitch,c.right_pitch));
                        if ui.add_enabled(enabled,Button::new(t("按声学证据拆分","Split using evidence","音響根拠で分割"))).clicked(){action=8;}
                    });
                }
                if ui.add_enabled(enabled&&self.rows.len()>1,Button::new(t("删除误检音符","Delete false detection","誤検出ノートを削除"))).clicked(){action=9;}
                ui.weak(t("手动拆分保留音高，声学拆分使用两侧稳定 F0；后半使用延音。仅合并相连同音高且无独立歌词的音符。删除可撤销。","Manual split keeps pitch; acoustic split uses stable F0 on both sides. Second half continues the lyric. Merge requires adjacent same-pitch notes without separate lyrics. Deletion is undoable.","手動分割は音高を保持、音響分割は両側の安定 F0 を使用。後半はメリスマ。結合は同音高・独立歌詞なし。削除は取り消し可能。"));
            }
            ui.weak(t("音高手动修正后该音符不再导入原始 F0 曲线。修改会清除该音符旧音素边界；重新分割会覆盖手动修正。","Corrected pitches omit raw F0 curves on that note. Edits clear its previous phone boundaries; resegmentation replaces manual edits.","手動音高修正ノートは元 F0 曲線を除外。旧音素境界を消去し、再分割で手動修正を置換します。"));
        }
        if result.can_resegment(){
            ui.separator();
            ui.label(t("局部重新分割范围","Local resegmentation range","局所再分割範囲"));
            ui.add_enabled_ui(enabled,|ui|{
                ui.horizontal_wrapped(|ui|{
                    ui.label(t("起点","Start","開始"));ui.add(DragValue::new(&mut self.range_start).speed(0.01).fixed_decimals(3).suffix(" s"));
                    ui.label(t("终点","End","終了"));ui.add(DragValue::new(&mut self.range_end).speed(0.01).fixed_decimals(3).suffix(" s"));
                });
                if ui.button(t("使用当前音符范围","Use selected note range","選択ノート範囲を使用")).clicked(){
                    if let Some(n)=self.selected.and_then(|i|result.note_correction(i)){self.range_start=n.start;self.range_end=n.end;}
                }
            });
            ui.weak(t("在下方快速重新分割中应用局部范围。建议边界放在休止区，范围内手动修改将被替换，范围外不变。","Apply this range in Quick resegmentation below. Prefer rest boundaries; edits inside are replaced, outside preserved.","下の高速再分割から適用。休符を境界に推奨。範囲内のみ置換。"));
        }
        match action{
            1=>{
                let (Some(i),Some(draft))=(self.selected,self.draft.as_ref())else{return Ok(false);};
                let old=result.clone();
                if result.correct_note(i,draft)?{
                    self.history.record(&old);self.refresh(result);self.select(result,i);return Ok(true);
                }
            }
            2|7=>{
                let changed=if action==2{self.history.undo(result)}else{self.history.redo(result)};
                if changed{self.refresh(result);if let Some(i)=self.selected{if self.rows.is_empty(){self.selected=None;self.draft=None;}else{self.select(result,i.min(self.rows.len()-1));}}return Ok(true);}
            },
            3=>if let Some(i)=self.selected{self.select(result,i);},
            4|5|6|8|9=>{
                let old=result.clone();
                let index=match action{
                    4=>result.split_note(self.selected.ok_or("Select a note")?,self.split_at)?,
                    5=>result.merge_next(self.selected.ok_or("Select a note")?)?,
                    8=>result.split_from_evidence(self.selected.ok_or("Select a note")?)?,
                    9=>result.delete_note(self.selected.ok_or("Select a note")?)?,
                    _=>result.recover_note(self.recovery.get(self.recover_index).ok_or("Select a recovery candidate")?)?,
                };
                self.history.record(&old);self.refresh(result);self.select(result,index);return Ok(true);
            },
            _=>{}
        }
        Ok(false)
    }
}
fn preview(ui:&mut Ui,result:&VocalTranscription,index:usize,width:f64){
    let Some(n)=result.note_correction(index)else{return;};
    let total=result.review_duration();
    let span=width.max(n.end-n.start+0.12).min(total.max(0.001));
    let left=((n.start+n.end-span)*0.5).clamp(0.0,(total-span).max(0.0));
    let right=left+span;
    let (r,_)=ui.allocate_exact_size(vec2(ui.available_width().max(60.0),160.0),Sense::hover());
    let painter=ui.painter().with_clip_rect(r.intersect(ui.clip_rect()));
    painter.rect_filled(r,3,Color32::from_rgb(28,30,35));
    let lo=(n.pitch-12).max(0) as f32;let hi=(n.pitch+12).min(127) as f32;
    let x=|s:f64|r.left()+((s-left)/span) as f32*r.width();
    let y=|p:f32|r.bottom()-((p-lo)/(hi-lo))*r.height();
    for p in lo as i32..=hi as i32{
        painter.hline(r.x_range(),y(p as f32),Stroke::new(0.5,Color32::from_gray(if p%12==0{95}else{49})));
    }
    let frames=result.review_frames();
    let a=(left*100.0).floor().max(0.0) as usize;let b=((right*100.0).ceil() as usize+1).min(frames.len());
    let track=&result.midi.tracks[0].notes;let time=&result.midi.time;
    let first=track.partition_point(|n|time.seconds_at(n.onset+n.duration)-time.start_time_seconds<=left);
    for j in first..track.len(){
        let Some(v)=result.note_correction(j)else{break;};
        if v.start>=right{break;}
        if (v.pitch as f32)<lo||(v.pitch as f32)>hi{continue;}
        let rect=Rect::from_min_max(pos2(x(v.start.max(left)),y(v.pitch as f32)-3.5),pos2(x(v.end.min(right)),y(v.pitch as f32)+3.5));
        painter.rect_filled(rect,2,if j==index{Color32::from_rgb(221,148,70)}else{Color32::from_rgb(68,116,95)});
    }
    let mut previous=None;
    for k in a.min(b)..b{
        let point=frames[k].filter(|p|p.is_finite()&&*p>=lo&&*p<=hi).map(|p|pos2(x(k as f64*0.01),y(p)));
        if let (Some(p),Some(q))=(previous,point){painter.line_segment([p,q],Stroke::new(1.5,Color32::from_rgb(112,190,250)));}
        previous=point;
    }
    painter.text(r.left_top()+vec2(4.0,3.0),Align2::LEFT_TOP,format!("{left:.2}s"),FontId::monospace(10.0),Color32::WHITE);
    painter.text(r.right_top()-vec2(4.0,-3.0),Align2::RIGHT_TOP,format!("{right:.2}s"),FontId::monospace(10.0),Color32::WHITE);
}
