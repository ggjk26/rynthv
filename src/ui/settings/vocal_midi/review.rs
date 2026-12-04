use crate::{synthesis::vocal_midi::{VocalTranscription,NoteCorrection,NoteReview},ui::settings::UiLanguage};
use eframe::egui::*;

#[derive(Default)]
pub(super) struct Review{
    rows:Vec<NoteReview>,
    selected:Option<usize>,
    draft:Option<NoteCorrection>,
    flagged_only:bool,
    zoom:f32,
    undo:Option<VocalTranscription>,
}
impl Review{
    pub fn reset(&mut self){*self=Self::default();}
    fn select(&mut self,result:&VocalTranscription,index:usize){
        self.selected=Some(index);self.draft=result.note_correction(index);
    }
    pub fn show(&mut self,result:&mut VocalTranscription,ui:&mut Ui,lang:UiLanguage,enabled:bool)->Result<bool,String>{
        let t=|zh:&'static str,en:&'static str,ja:&'static str|lang.text(zh,en,ja);
        let mut action=0;
        if self.rows.is_empty(){self.rows=result.note_reviews();}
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
            if ui.add_enabled(enabled&&self.undo.is_some(),Button::new(t("撤销上次修正","Undo last correction","直前の修正を戻す"))).clicked(){action=2;}
        });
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
            ui.weak(t("音高手动修正后该音符不再导入原始 F0 曲线。修改会清除该音符旧音素边界；重新分割会覆盖手动修正。","Corrected pitches omit raw F0 curves on that note. Edits clear its previous phone boundaries; resegmentation replaces manual edits.","手動音高修正ノートは元 F0 曲線を除外。旧音素境界を消去し、再分割で手動修正を置換します。"));
        }
        match action{
            1=>{
                let (Some(i),Some(draft))=(self.selected,self.draft.as_ref())else{return Ok(false);};
                let old=result.clone();
                if result.correct_note(i,draft)?{
                    self.undo=Some(old);self.rows=result.note_reviews();self.select(result,i);return Ok(true);
                }
            }
            2=>if let Some(old)=self.undo.take(){*result=old;self.rows=result.note_reviews();if let Some(i)=self.selected{self.select(result,i);}return Ok(true);},
            3=>if let Some(i)=self.selected{self.select(result,i);},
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
