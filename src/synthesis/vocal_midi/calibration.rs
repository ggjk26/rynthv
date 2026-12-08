//! Reuse model outputs for bounded segmentation calibration, not model training.
use super::{Label,Options,VocalTranscription,finish_cached,NoteMetrics};
use crate::midi::MidiFile;
use std::sync::{Arc,atomic::{AtomicBool,Ordering}};

#[derive(Clone,Debug)]
pub(super) struct Evidence{
    pub frames:Vec<Option<f32>>,
    pub duration:f64,
    pub labels:Option<Vec<Label>>,
    pub onsets:Option<Vec<f32>>,
    pub consonants:Option<Vec<f32>>,
    pub textgrid:Option<Arc<super::textgrid::Alignment>>,
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct SegmentationSettings{
    pub min_ms:u32,
    pub gap_ms:u32,
    pub stabilize:bool,
    pub adaptive:bool,
}
impl From<Options> for SegmentationSettings{
    fn from(o:Options)->Self{Self{min_ms:o.min_ms,gap_ms:o.gap_ms,stabilize:o.stabilize,adaptive:o.adaptive}}
}
#[derive(Clone,Debug)]
pub struct CalibrationReport{
    pub baseline:NoteMetrics,
    pub best:NoteMetrics,
    pub baseline_settings:SegmentationSettings,
    pub best_settings:SegmentationSettings,
    pub evaluated:usize,
    pub rejected:usize,
    pub result:VocalTranscription,
}
fn score(m:&NoteMetrics)->f64{0.4*m.onset_f1+0.6*m.onset_offset_f1}
impl VocalTranscription{
    pub(super) fn attach_consonants(&mut self,evidence:Vec<f32>){
        self.estimate_vowel_offsets(&evidence);
        if let Some(cache)=&mut self.analysis{Arc::make_mut(cache).consonants=Some(evidence);}
    }
    pub fn can_resegment(&self)->bool{self.analysis.is_some()}
    pub fn segmentation_settings(&self)->SegmentationSettings{self.options.into()}
    pub fn resegment(&self,settings:SegmentationSettings,cancel:&AtomicBool)->Result<Self,String>{
        let cache=self.analysis.as_ref().ok_or("No reusable analysis data; transcribe again")?;
        let name=self.midi.tracks.first().ok_or("Missing vocal track")?.name.as_str();
        let options=Options{min_ms:settings.min_ms,gap_ms:settings.gap_ms,stabilize:settings.stabilize,adaptive:settings.adaptive,..self.options};
        let mut out=finish_cached(name,cache,options,cancel)?;
        out.language=self.language;
        out.analysis=Some(Arc::clone(cache));
        out.allocate_east_asian();
        if let Some(noise)=&cache.consonants{out.estimate_vowel_offsets(noise);}
        if let Some(grid)=&cache.textgrid{out.apply_aligned_phone_boundaries(grid);}
        out.apply_tempo_map(self.midi.time.clone());
        // Preserve the upstream mixed-stem warning, but regenerate segmentation
        // diagnostics so they never refer to the previous candidate.
        out.midi.warnings.extend(self.midi.warnings.iter().filter(|s|s.starts_with("Mixed-vocal conditioning")||s.starts_with("Tempo analysis:")).cloned());
        Ok(out)
    }
    /// Recompute from cached full-song evidence (retaining context), then
    /// replace only complete notes inside the requested interval. This is
    /// local score replacement, not a new ASR/RMVPE inference.
    pub fn resegment_range(&self,start:f64,end:f64,settings:SegmentationSettings,cancel:&AtomicBool)->Result<Self,String>{
        let cache=self.analysis.as_ref().ok_or("No reusable analysis data; transcribe again")?;
        if !start.is_finite()||!end.is_finite()||start<0.0||end>cache.duration+1e-7||end-start<0.05{
            return Err("Local range must be at least 50 ms and within the source audio".into());
        }
        let end=end.min(cache.duration);
        let original=self.range_indices(start,end)?;
        if cancel.load(Ordering::Relaxed){return Err("Cancelled".into());}
        let candidate=self.resegment(settings,cancel)?;
        let replacement=candidate.range_indices(start,end)?;
        if replacement.is_empty(){
            return Err("No supported notes in this candidate range; choose different parameters or a wider range".into());
        }
        let mut out=self.clone();
        let old_notes=&self.midi.tracks[0].notes;
        let new_notes=&candidate.midi.tracks[0].notes;
        // Verify exact tick geometry at both seams, not merely the
        // floating-point tolerance used for selecting interval boundaries.
        if original.start.checked_sub(1).is_some_and(|i|old_notes[i].onset+old_notes[i].duration>new_notes[replacement.start].onset)
            ||old_notes.get(original.end).is_some_and(|n|{
                let last=&new_notes[replacement.end-1];last.onset+last.duration>n.onset
            }){
            return Err("Local result overlaps a protected neighboring note; expand the range to rests".into());
        }
        for n in &old_notes[original.clone()]{
            out.syllables.remove(&n.onset);
            out.vowel_offsets.remove(&n.onset);
            out.manual_pitch.remove(&n.onset);
        }
        for n in &new_notes[replacement.clone()]{
            if let Some(v)=candidate.vowel_offsets.get(&n.onset){out.vowel_offsets.insert(n.onset,v.clone());}
        }
        let old_count=original.len();let new_count=replacement.len();
        out.midi.tracks[0].notes.splice(original,new_notes[replacement].iter().cloned());
        out.midi.warnings.retain(|w|!w.starts_with("Local resegmentation:"));
        out.midi.warnings.push(format!("Local resegmentation: {start:.3}–{end:.3}s, {old_count} → {new_count} notes; other notes preserved. Earlier whole-song diagnostics describe initial segmentation."));
        if cancel.load(Ordering::Relaxed){return Err("Cancelled".into());}
        Ok(out)
    }
    fn range_indices(&self,start:f64,end:f64)->Result<std::ops::Range<usize>,String>{
        let time=&self.midi.time;
        let notes=&self.midi.tracks.first().ok_or("Missing vocal track")?.notes;
        let a=|n:&crate::midi::MidiNote|time.seconds_at(n.onset)-time.start_time_seconds;
        let b=|n:&crate::midi::MidiNote|time.seconds_at(n.onset+n.duration)-time.start_time_seconds;
        let first=notes.partition_point(|n|b(n)<=start+1e-7);
        let last=notes.partition_point(|n|a(n)<end-1e-7);
        if first>last||notes.get(first).is_some_and(|n|first<last&&a(n)<start-1e-7)
            ||last.checked_sub(1).is_some_and(|i|i>=first&&b(&notes[i])>end+1e-7){
            return Err("A note crosses the selected range boundary; expand to complete notes or rests".into());
        }
        let sustain=|n:&crate::midi::MidiNote|n.lyrics.as_deref().is_some_and(|s|matches!(s.trim(),"-"|"－"|"−"|"ー"|"ｰ"));
        // Never replace part of an explicit syllable group, nor a phrase
        // whose continuation may inherit a vowel across either splice.
        if notes[first..last].iter().any(|n|self.syllables.contains_key(&n.onset))
            ||(first<last&&notes.get(first).is_some_and(sustain))
            ||notes.get(last).is_some_and(sustain){
            return Err("Range touches an explicit syllable or continuation boundary; select a complete simple phrase or edit in the project".into());
        }
        Ok(first..last)
    }
    pub fn calibrate(&self,reference:&MidiFile,cancel:&AtomicBool)->Result<CalibrationReport,String>{
        let cache=self.analysis.as_ref().ok_or("No reusable analysis data")?;
        let mut tracks=reference.tracks.iter().filter(|t|!t.notes.is_empty());
        let track=tracks.next().ok_or("Reference has no notes")?;
        if tracks.next().is_some()||track.notes.len()>20_000{return Err("Use one reference melody track with at most 20000 notes".into());}
        let mut notes=track.notes.iter().collect::<Vec<_>>();
        notes.sort_by_key(|n|n.onset);
        if notes.windows(2).any(|w|w[0].onset.saturating_add(w[0].duration)>w[1].onset){return Err("Reference notes overlap; use a monophonic melody".into());}
        let end=notes.last().map(|n|reference.time.seconds_at(n.onset.saturating_add(n.duration))-reference.time.start_time_seconds).unwrap_or(0.0);
        if !end.is_finite()||end>cache.duration+0.25{return Err("Reference extends beyond the source audio; check time origin".into());}
        let baseline=self.compare_notes(reference,false)?;
        let mut best=baseline.clone();
        let base=self.segmentation_settings();
        let mut best_settings=base;
        let mut result=self.clone();
        let(mut evaluated,mut rejected)=(1,0);
        // A small deterministic grid. No PyTorch/ONNX work, no reference
        // pitch or timing enters segmentation. The baseline wins all ties.
        for min_ms in [40,60,80,100,140]{
            for gap_ms in [0,10,20]{
                for (stabilize,adaptive) in [(true,false),(true,true),(false,false)]{
                    if cancel.load(Ordering::Relaxed){return Err("Cancelled".into());}
                    let settings=SegmentationSettings{min_ms,gap_ms,stabilize,adaptive};
                    if settings==base{continue;}
                    let candidate=match self.resegment(settings,cancel){
                        Ok(c)=>c,
                        Err(e) if e.starts_with("No stable pitched notes")=>{rejected+=1;continue;},
                        Err(e)=>return Err(e),
                    };
                    let metrics=candidate.compare_notes(reference,false)?;
                    evaluated+=1;
                    if score(&metrics)>score(&best)+1e-9{
                        best=metrics;best_settings=settings;result=candidate;
                    }
                }
            }
        }
        if cancel.load(Ordering::Relaxed){return Err("Cancelled".into());}
        let baseline=self.compare_midi(reference)?;
        let best=result.compare_midi(reference)?;
        Ok(CalibrationReport{baseline,best,baseline_settings:base,best_settings,evaluated,rejected,result})
    }
}
#[cfg(test)]
mod tests{
    use super::*;
    use crate::{midi::{MidiTrack,MidiNote},model::TimeAxis};
    #[test]
    fn calibration_recovers_short_notes_without_changing_f0(){
        let cancel=AtomicBool::new(false);
        let mut hz=vec![Some(440.0);20];
        hz.extend([None;10]);hz.extend([Some(440.0);6]);hz.extend([None;10]);hz.extend([Some(440.0);6]);
        let result=super::super::from_f0_with_onsets(std::path::Path::new("test.wav"),hz,0.52,None,Options{min_ms:120,..Options::default()},&cancel,None).unwrap();
        let time=TimeAxis::default();
        let notes=[(0.0,0.2),(0.3,0.36),(0.46,0.52)].into_iter().map(|(a,b)|{
            let onset=time.position_at(a);MidiNote{onset,duration:time.position_at(b)-onset,pitch:69,lyrics:None}
        }).collect();
        let reference=MidiFile{time,tracks:vec![MidiTrack{name:"ref".into(),source_index:0,channel:Some(0),instrument:"Voice".into(),notes}],warnings:vec![]};
        let report=result.calibrate(&reference,&cancel).unwrap();
        assert!(report.best.onset_f1>report.baseline.onset_f1);
        assert_eq!(report.best.matched,3);
        assert_eq!(report.result.pitch_frames,result.pitch_frames);
        assert!(Arc::ptr_eq(report.result.analysis.as_ref().unwrap(),result.analysis.as_ref().unwrap()));
        assert_eq!(result.midi.tracks[0].notes.len(),1);
    }
    #[test]
    fn calibration_can_select_acoustic_same_pitch_reattacks(){
        let cancel=AtomicBool::new(false);
        let mut onsets=vec![0.0;60];onsets[30]=0.92;
        let result=super::super::from_f0_with_onsets(std::path::Path::new("test.wav"),vec![Some(440.0);60],0.6,None,Options::default(),&cancel,Some(&onsets)).unwrap();
        let time=TimeAxis::default();
        let notes=[(0.0,0.3),(0.3,0.6)].into_iter().map(|(a,b)|{
            let onset=time.position_at(a);MidiNote{onset,duration:time.position_at(b)-onset,pitch:69,lyrics:None}
        }).collect();
        let reference=MidiFile{time,tracks:vec![MidiTrack{name:"ref".into(),source_index:0,channel:Some(0),instrument:"Voice".into(),notes}],warnings:vec![]};
        let report=result.calibrate(&reference,&cancel).unwrap();
        assert!(report.best_settings.adaptive);
        assert_eq!(report.best.matched,2);
        assert!(report.best.onset_offset_f1>report.baseline.onset_offset_f1);
        assert_eq!(report.result.pitch_frames,result.pitch_frames);
    }
    #[test]
    fn local_resegmentation_recovers_short_note_and_preserves_other_edits(){
        let cancel=AtomicBool::new(false);
        let mut hz=vec![Some(440.0);30];hz.extend([None;10]);hz.extend([Some(523.2511);6]);hz.extend([None;10]);hz.extend([Some(440.0);30]);
        let mut original=super::super::from_f0_with_onsets(std::path::Path::new("local.wav"),hz,0.86,None,Options::default(),&cancel,None).unwrap();
        assert_eq!(original.midi.tracks[0].notes.len(),2);
        let mut edit=original.note_correction(0).unwrap();edit.pitch=71;edit.lyric="keep".into();
        original.correct_note(0,&edit).unwrap();
        let settings=SegmentationSettings{min_ms:40,gap_ms:0,stabilize:true,adaptive:false};
        let revised=original.resegment_range(0.35,0.54,settings,&cancel).unwrap();
        assert_eq!(revised.midi.tracks[0].notes.len(),3);
        assert_eq!(revised.midi.tracks[0].notes[0].pitch,71);
        assert_eq!(revised.midi.tracks[0].notes[0].lyrics.as_deref(),Some("keep"));
        assert!(revised.note_reviews()[0].manual_pitch);
        assert_eq!(revised.midi.tracks[0].notes[1].pitch,72);
        assert_eq!(revised.midi.tracks[0].notes[2].onset,original.midi.tracks[0].notes[1].onset);
        assert_eq!(revised.pitch_frames,original.pitch_frames);
        assert_eq!(revised.segmentation_settings(),original.segmentation_settings());
        assert!(original.resegment_range(0.1,0.25,settings,&cancel).is_err());
        assert!(original.resegment_range(0.35,0.54,settings,&AtomicBool::new(true)).is_err());
        original.split_note(0,0.15).unwrap();
        assert!(original.resegment_range(0.15,0.30,settings,&cancel).is_err());
    }
    #[test]
    fn mandarin_allocation_survives_cached_resegmentation(){
        let cancel=AtomicBool::new(false);
        let mut hz=vec![Some(440.0);30];hz.extend([Some(493.8833);30]);
        let path=std::env::temp_dir().join(format!("rynthv-labels-{}.json",uuid::Uuid::new_v4()));
        std::fs::write(&path,r#"[{"start":0.0,"end":0.6,"text":"音乐"}]"#).unwrap();
        let result=super::super::from_f0_with_onsets(std::path::Path::new("mandarin.wav"),hz,0.6,Some(&path),Options::default(),&cancel,None);
        let _=std::fs::remove_file(path);
        let mut original=result.unwrap();
        original.set_language("Chinese");
        let revised=original.resegment(original.segmentation_settings(),&cancel).unwrap();
        for r in [&original,&revised]{
            assert_eq!(r.syllables.len(),2);
            let midi=r.midi_for_export(false);
            assert_eq!(midi.tracks[0].notes.iter().map(|n|n.lyrics.as_deref()).collect::<Vec<_>>(),vec![Some("音"),Some("乐")]);
            let mut notes:Vec<_>=midi.tracks[0].notes.iter().map(|n|crate::model::Note::new(n.onset,n.duration,n.pitch)).collect();
            r.apply_lyrics(&mut notes).unwrap();
            assert_eq!(notes[0].lyrics,"音");assert_eq!(notes[1].lyrics,"乐");
            assert!(notes.iter().all(|n|!n.phonemes.is_empty()));
        }
        assert_eq!(original.pitch_frames,revised.pitch_frames);
    }
    #[test]
    fn no_cache_and_cancel_are_rejected(){
        let cancel=AtomicBool::new(true);
        let r=VocalTranscription::plain(MidiFile{time:TimeAxis::default(),tracks:vec![],warnings:vec![]});
        assert!(r.resegment(SegmentationSettings{min_ms:80,gap_ms:20,stabilize:true,adaptive:false},&cancel).is_err());
    }
}
