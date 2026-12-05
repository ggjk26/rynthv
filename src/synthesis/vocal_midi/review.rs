//! Local transcription review. Diagnostics describe observed pitch evidence,
//! not a calibrated probability of correctness. Edits never change raw F0.
use super::VocalTranscription;
use crate::midi::{MidiNote,MidiFile};
use std::collections::{BTreeMap,BTreeSet,VecDeque};

fn sustain(s:&str)->bool{matches!(s,"-"|"－"|"−"|"ー"|"ｰ")}
const MIN_EDIT_SECONDS:f64=0.020;
const MIN_RECOVERY_FRAMES:usize=5;

#[derive(Clone,Debug)]
pub struct NoteReview{
    pub voiced_ratio:Option<f32>,
    pub median_error_cents:Option<f32>,
    pub distant_ratio:Option<f32>,
    pub missing_lyric:bool,
    pub manual_pitch:bool,
}
impl NoteReview{
    pub fn needs_review(&self)->bool{
        self.missing_lyric||self.voiced_ratio.is_some_and(|x|x<0.55)
            ||self.median_error_cents.is_some_and(|x|x.abs()>65.0)
            ||self.distant_ratio.is_some_and(|x|x>0.25)
    }
}
#[derive(Clone,Debug)]
pub struct NoteCorrection{
    pub start:f64,
    pub end:f64,
    pub pitch:i32,
    pub lyric:String,
}
#[derive(Clone,Debug)]
pub struct RecoveryCandidate{
    pub start:f64,
    pub end:f64,
    pub pitch:i32,
    pub lyric:Option<String>,
}

#[derive(Clone,Copy,Debug)]
pub struct SplitCandidate{
    pub seconds:f64,
    pub left_pitch:i32,
    pub right_pitch:i32,
}
fn stable_center(values:&[Option<f32>])->Option<f32>{
    if values.len()<4||values.iter().any(|p|p.is_none_or(|p|!p.is_finite())){return None;}
    let mut v:Vec<_>=values.iter().flatten().copied().collect();
    v.sort_by(f32::total_cmp);
    if v[v.len()-1]-v[0]>0.70{return None;}
    Some((v[(v.len()-1)/2]+v[v.len()/2])*0.5)
}
fn supported_pitch(values:&[Option<f32>],center:f32)->bool{
    let voiced=values.iter().flatten().filter(|p|p.is_finite()).count();
    voiced*3>=values.len()*2&&
        values.iter().flatten().filter(|&&p|(p-center).abs()<=0.85).count()*5>=voiced*3
}

// History contains editable score state only. The original F0, source
// evidence and model cache remain on the current transcription.
const HISTORY_LIMIT:usize=12;
struct Snapshot{
    midi:MidiFile,
    syllables:BTreeMap<i64,super::expression::Syllable>,
    vowel_offsets:BTreeMap<i64,super::timing::VowelOffset>,
    manual_pitch:BTreeSet<i64>,
}
impl Snapshot{
    fn capture(r:&VocalTranscription)->Self{
        Self{midi:r.midi.clone(),syllables:r.syllables.clone(),
            vowel_offsets:r.vowel_offsets.clone(),manual_pitch:r.manual_pitch.clone()}
    }
    fn swap(mut self,r:&mut VocalTranscription)->Self{
        std::mem::swap(&mut self.midi,&mut r.midi);
        std::mem::swap(&mut self.syllables,&mut r.syllables);
        std::mem::swap(&mut self.vowel_offsets,&mut r.vowel_offsets);
        std::mem::swap(&mut self.manual_pitch,&mut r.manual_pitch);
        self
    }
}
#[derive(Default)]
pub struct ReviewHistory{
    undo:VecDeque<Snapshot>,
    redo:VecDeque<Snapshot>,
}
impl ReviewHistory{
    fn push(queue:&mut VecDeque<Snapshot>,snapshot:Snapshot){
        if queue.len()>=HISTORY_LIMIT{queue.pop_front();}
        queue.push_back(snapshot);
    }
    pub fn record(&mut self,previous:&VocalTranscription){
        Self::push(&mut self.undo,Snapshot::capture(previous));
        self.redo.clear();
    }
    pub fn undo_count(&self)->usize{self.undo.len()}
    pub fn redo_count(&self)->usize{self.redo.len()}
    pub fn undo(&mut self,r:&mut VocalTranscription)->bool{
        let Some(previous)=self.undo.pop_back()else{return false;};
        Self::push(&mut self.redo,previous.swap(r));true
    }
    pub fn redo(&mut self,r:&mut VocalTranscription)->bool{
        let Some(next)=self.redo.pop_back()else{return false;};
        Self::push(&mut self.undo,next.swap(r));true
    }
}

impl VocalTranscription{
    /// Find uncovered, contiguous measured F0 plateaus. No gap bridging,
    /// no inferred pitches and no insertion without explicit confirmation.
    pub fn recovery_candidates(&self)->Vec<RecoveryCandidate>{
        let Some(track)=self.midi.tracks.first()else{return vec![];};
        let time=&self.midi.time;
        let duration=self.review_duration();
        let mut cursor=0;
        let mut covered=vec![false;self.pitch_frames.len()];
        for (i,value) in covered.iter_mut().enumerate(){
            let seconds=time.start_time_seconds+i as f64*0.01;
            // Compare in the measured F0 time domain, avoiding truncation
            // of an exact boundary by seconds -> blick conversion.
            while cursor<track.notes.len()&&time.seconds_at(track.notes[cursor].onset+track.notes[cursor].duration)<=seconds+1e-9{cursor+=1;}
            *value=track.notes.get(cursor).is_some_and(|n|time.seconds_at(n.onset)<=seconds+1e-9);
        }
        let labels=self.analysis.as_ref().and_then(|c|c.labels.as_deref()).unwrap_or(&[]);
        let mut result=Vec::new();
        let mut i=0;
        while i<covered.len(){
            let Some(p)=self.pitch_frames[i].filter(|p|p.is_finite()&&(0.0..=127.0).contains(p))else{i+=1;continue;};
            if covered[i]{i+=1;continue;}
            let start=i;
            let mut low=p;let mut high=p;
            i+=1;
            while i<covered.len()&&!covered[i]{
                let Some(p)=self.pitch_frames[i].filter(|p|p.is_finite()&&(0.0..=127.0).contains(p))else{break;};
                let lo=low.min(p);let hi=high.max(p);
                if hi-lo>0.80{break;}
                low=lo;high=hi;i+=1;
            }
            if i-start<MIN_RECOVERY_FRAMES{continue;}
            let a=start as f64*0.01;
            let b=(i as f64*0.01).min(duration);
            // Clip to exact neighboring score boundaries, not rounded grid.
            let k=track.notes.partition_point(|n|time.seconds_at(n.onset+n.duration)-time.start_time_seconds<=a+1e-8);
            let a=k.checked_sub(1).and_then(|j|track.notes.get(j)).map_or(a,|n|a.max(time.seconds_at(n.onset+n.duration)-time.start_time_seconds));
            let b=track.notes.get(k).map_or(b,|n|b.min(time.seconds_at(n.onset)-time.start_time_seconds));
            if b-a<0.05-1e-7{continue;}
            let mut pitches:Vec<_>=self.pitch_frames[start..i].iter().flatten().copied().collect();
            pitches.sort_by(f32::total_cmp);
            let pitch=((pitches[(pitches.len()-1)/2]+pitches[pitches.len()/2])*0.5).round() as i32;
            // Suggest text only when a whole aligned word fits this
            // recovered interval and has no overlapping existing note.
            let first=labels.partition_point(|l|l.end<=a);
            let mut matching=labels[first..].iter().take_while(|l|l.start<b)
                .filter(|l|l.start>=a-0.01&&l.end<=b+0.01&&!sustain(l.text.trim()));
            let lyric=matching.next().map(|l|l.text.trim().to_owned());
            let lyric=if matching.next().is_none(){lyric}else{None};
            result.push(RecoveryCandidate{start:a,end:b,pitch,lyric});
        }
        result
    }
    pub fn recover_note(&mut self,candidate:&RecoveryCandidate)->Result<usize,String>{
        // Recompute from current geometry; a stale UI candidate must not
        // create an overlapping or unsupported note.
        let fresh=self.recovery_candidates().into_iter().find(|c|
            (c.start-candidate.start).abs()<1e-7&&(c.end-candidate.end).abs()<1e-7&&c.pitch==candidate.pitch)
            .ok_or("Recovery candidate is no longer valid")?;
        let time=&self.midi.time;
        let track=self.midi.tracks.first_mut().ok_or("Missing vocal track")?;
        let index=track.notes.partition_point(|n|time.seconds_at(n.onset+n.duration)-time.start_time_seconds<=fresh.start+1e-9);
        let mut start=time.position_at(time.start_time_seconds+fresh.start);
        let mut end=time.position_at(time.start_time_seconds+fresh.end);
        if let Some(prev)=index.checked_sub(1).and_then(|i|track.notes.get(i)){
            // Clamp only to the exact already-validated gap boundaries.
            start=start.max(prev.onset+prev.duration);
        }
        if let Some(next)=track.notes.get(index){end=end.min(next.onset);}
        if end<=start||index.checked_sub(1).is_some_and(|i|track.notes[i].onset+track.notes[i].duration>start)
            ||track.notes.get(index).is_some_and(|n|n.onset<end){return Err("Recovered note overlaps a neighbor".into());}
        // A new word immediately before a continuation would change its
        // inherited vowel. Leave that phrase untouched.
        if track.notes.get(index).is_some_and(|n|n.lyrics.as_deref().is_some_and(sustain)&&n.onset==end){
            return Err("Recovery would change a following continuation".into());
        }
        track.notes.insert(index,MidiNote{onset:start,duration:end-start,pitch:fresh.pitch,lyrics:fresh.lyric});
        Ok(index)
    }
    /// Offer one conservative split backed by stable measured pitch on
    /// both sides. A same-pitch split additionally requires a strong onset.
    /// Do not reinterpret a manually corrected pitch or explicit syllable.
    pub fn suggest_split(&self,index:usize)->Option<SplitCandidate>{
        let n=self.midi.tracks.first()?.notes.get(index)?;
        if self.manual_pitch.contains(&n.onset)||self.syllables.contains_key(&n.onset){return None;}
        let time=&self.midi.time;
        let a=time.seconds_at(n.onset)-time.start_time_seconds;
        let b=time.seconds_at(n.onset+n.duration)-time.start_time_seconds;
        let frames=&self.pitch_frames;
        let lo=((a*100.0-1e-6).ceil().max(0.0) as usize).min(frames.len());
        let hi=((b*100.0-1e-6).ceil().max(0.0) as usize).min(frames.len());
        if hi.saturating_sub(lo)<10{return None;}
        let onsets=self.analysis.as_ref().and_then(|c|c.onsets.as_deref());
        let mut best:Option<(f32,usize,f32,f32)>=None;
        for k in lo+5..=hi-5{
            let (Some(left),Some(right))=(stable_center(&frames[k-5..k]),stable_center(&frames[k..k+5]))else{continue;};
            let lp=left.round();let rp=right.round();
            if !(0.0..=127.0).contains(&lp)||!(0.0..=127.0).contains(&rp){continue;}
            let onset=onsets.and_then(|v|v.get(k)).copied().filter(|v|v.is_finite()).unwrap_or(0.0);
            let delta=(left-right).abs();
            let step=lp!=rp&&delta>=0.85&&(frames[k].unwrap()-frames[k-1].unwrap()).abs()>=0.65;
            let repeat=lp==rp&&delta<=0.45&&onset>=0.85;
            if !step&&!repeat{continue;}
            let seconds=k as f64*0.01;
            if seconds-a<0.05-1e-7||b-seconds<0.05-1e-7{continue;}
            // Rank local evidence first; validate whole-side support once
            // for the strongest candidate to keep long-note scans linear.
            let score=if step{1.0+delta.min(4.0)*0.2+onset*0.3}else{onset};
            if best.is_none_or(|(s,_,_,_)|score>s){best=Some((score,k,left,right));}
        }
        let (_,k,left,right)=best?;
        if !supported_pitch(&frames[lo..k],left)||!supported_pitch(&frames[k..hi],right){return None;}
        Some(SplitCandidate{seconds:k as f64*0.01,left_pitch:left.round() as i32,right_pitch:right.round() as i32})
    }
    pub fn split_from_evidence(&mut self,index:usize)->Result<usize,String>{
        let c=self.suggest_split(index).ok_or("No reliable acoustic split candidate")?;
        let next=self.split_note(index,c.seconds)?;
        let notes=&mut self.midi.tracks[0].notes;
        // Both pitches derive from measured F0, not manual correction;
        // keep the original expressive curve available for both halves.
        notes[index].pitch=c.left_pitch;
        notes[next].pitch=c.right_pitch;
        Ok(next)
    }
    pub fn delete_note(&mut self,index:usize)->Result<usize,String>{
        let track=self.midi.tracks.first_mut().ok_or("Missing vocal track")?;
        let n=track.notes.get(index).ok_or("Invalid note index")?;
        if track.notes.len()<=1{return Err("Keep at least one note in the transcription".into());}
        if self.syllables.contains_key(&n.onset){return Err("Delete explicit syllables in the project editor".into());}
        if track.notes.get(index+1).is_some_and(|next|next.lyrics.as_deref().is_some_and(sustain)
            &&next.onset==n.onset+n.duration){
            return Err("Deletion would disconnect a following continuation".into());
        }
        let onset=n.onset;
        track.notes.remove(index);
        self.vowel_offsets.remove(&onset);
        self.manual_pitch.remove(&onset);
        Ok(index.min(track.notes.len()-1))
    }
    pub fn split_note(&mut self,index:usize,seconds:f64)->Result<usize,String>{
        let time=&self.midi.time;
        let track=self.midi.tracks.first_mut().ok_or("Missing vocal track")?;
        let old=track.notes.get(index).ok_or("Invalid note index")?.clone();
        let a=time.seconds_at(old.onset)-time.start_time_seconds;
        let b=time.seconds_at(old.onset+old.duration)-time.start_time_seconds;
        if !seconds.is_finite()||seconds-a<MIN_EDIT_SECONDS-1e-7||b-seconds<MIN_EDIT_SECONDS-1e-7{
            return Err("Split requires at least 20 ms on each side".into());
        }
        if self.syllables.contains_key(&old.onset){return Err("Split explicit syllables in the project editor".into());}
        let tick=time.position_at(time.start_time_seconds+seconds);
        let end=old.onset+old.duration;
        if tick<=old.onset||tick>=end{return Err("Invalid split position".into());}
        let lyric=old.lyrics.as_ref().filter(|s|!s.trim().is_empty()).map(|_|"-".to_owned());
        track.notes[index].duration=tick-old.onset;
        track.notes.insert(index+1,MidiNote{onset:tick,duration:end-tick,pitch:old.pitch,lyrics:lyric});
        self.vowel_offsets.remove(&old.onset);
        if self.manual_pitch.contains(&old.onset){self.manual_pitch.insert(tick);}
        Ok(index+1)
    }
    pub fn merge_next(&mut self,index:usize)->Result<usize,String>{
        let track=self.midi.tracks.first_mut().ok_or("Missing vocal track")?;
        let first=track.notes.get(index).ok_or("Invalid note index")?.clone();
        let second=track.notes.get(index+1).ok_or("No following note")?.clone();
        if first.onset+first.duration!=second.onset||first.pitch!=second.pitch
            ||self.syllables.contains_key(&first.onset)||self.syllables.contains_key(&second.onset)
            ||second.lyrics.as_deref().is_some_and(|s|!s.trim().is_empty()&&!sustain(s))
            ||(second.lyrics.as_deref().is_some_and(sustain)&&first.lyrics.as_ref().is_none_or(|s|s.trim().is_empty())){
            return Err("Merge requires adjacent same-pitch notes, no separate second lyric or explicit syllable group".into());
        }
        track.notes[index].duration+=second.duration;
        track.notes.remove(index+1);
        self.vowel_offsets.remove(&first.onset);self.vowel_offsets.remove(&second.onset);
        if self.manual_pitch.remove(&second.onset){self.manual_pitch.insert(first.onset);}
        Ok(index)
    }
    pub fn review_frames(&self)->&[Option<f32>]{&self.pitch_frames}
    pub fn review_duration(&self)->f64{
        self.analysis.as_ref().map(|x|x.duration).unwrap_or_else(||{
            self.midi.tracks.first().and_then(|t|t.notes.last()).map_or(0.0,|n|self.midi.time.seconds_at(n.onset+n.duration)-self.midi.time.start_time_seconds)
        })
    }
    pub fn note_reviews(&self)->Vec<NoteReview>{
        let Some(track)=self.midi.tracks.first()else{return vec![];};
        let time=&self.midi.time;
        let lyrics_available=self.analysis.as_ref().is_some_and(|a|a.labels.as_ref().is_some_and(|l|!l.is_empty()))
            ||track.notes.iter().any(|n|n.lyrics.is_some());
        track.notes.iter().map(|n|{
            let start=((time.seconds_at(n.onset)-time.start_time_seconds)*100.0-1e-6).ceil().max(0.0) as usize;
            let end=((time.seconds_at(n.onset+n.duration)-time.start_time_seconds)*100.0-1e-6).ceil().max(0.0) as usize;
            let lo=start.min(self.pitch_frames.len());
            let hi=end.min(self.pitch_frames.len()).max(lo);
            let mut errors:Vec<f32>=self.pitch_frames[lo..hi].iter().flatten().filter(|x|x.is_finite()).map(|x|(*x-n.pitch as f32)*100.0).collect();
            let voiced_ratio=(!self.pitch_frames.is_empty()&&end>start).then(||errors.len() as f32/(end-start) as f32);
            let distant_ratio=(!errors.is_empty()).then(||errors.iter().filter(|x|x.abs()>100.0).count() as f32/errors.len() as f32);
            errors.sort_by(f32::total_cmp);
            let median_error_cents=(!errors.is_empty()).then(||(errors[(errors.len()-1)/2]+errors[errors.len()/2])*0.5);
            NoteReview{voiced_ratio,median_error_cents,distant_ratio,
                missing_lyric:lyrics_available&&n.lyrics.as_ref().is_none_or(|l|l.trim().is_empty()),
                manual_pitch:self.manual_pitch.contains(&n.onset)}
        }).collect()
    }
    pub fn note_correction(&self,index:usize)->Option<NoteCorrection>{
        let n=self.midi.tracks.first()?.notes.get(index)?;
        let time=&self.midi.time;
        Some(NoteCorrection{start:time.seconds_at(n.onset)-time.start_time_seconds,end:time.seconds_at(n.onset+n.duration)-time.start_time_seconds,pitch:n.pitch,lyric:n.lyrics.clone().unwrap_or_default()})
    }
    pub fn correct_note(&mut self,index:usize,edit:&NoteCorrection)->Result<bool,String>{
        let duration=self.review_duration();
        if !edit.start.is_finite()||!edit.end.is_finite()||edit.start<0.0||edit.end>duration+1e-7
            ||edit.end-edit.start<0.020-1e-7||!(0..=127).contains(&edit.pitch){
            return Err("Correction requires MIDI pitch 0–127, at least 20 ms and times within source audio".into());
        }
        let lyric=edit.lyric.trim();
        if lyric.len()>4096||lyric.chars().any(char::is_control){return Err("Invalid lyric text".into());}
        let time=&self.midi.time;
        let track=self.midi.tracks.first_mut().ok_or("Missing vocal track")?;
        let old=track.notes.get(index).ok_or("Invalid note index")?.clone();
        // Preserve exact ticks for unchanged fields. The time conversion
        // truncates toward zero, so an unchanged float can lose one tick.
        let old_end=old.onset+old.duration;
        let old_start_seconds=time.seconds_at(old.onset)-time.start_time_seconds;
        let old_end_seconds=time.seconds_at(old_end)-time.start_time_seconds;
        let start=if (edit.start-old_start_seconds).abs()<=1e-9{old.onset}else{time.position_at(time.start_time_seconds+edit.start)};
        let end=if (edit.end-old_end_seconds).abs()<=1e-9{old_end}else{time.position_at(time.start_time_seconds+edit.end.min(duration))};
        let previous=index.checked_sub(1).and_then(|i|track.notes.get(i));
        let next=track.notes.get(index+1);
        if end<=start||previous.is_some_and(|p|p.onset+p.duration>start)||next.is_some_and(|n|end>n.onset){
            return Err("Correction overlaps a neighboring note".into());
        }
        let timing_changed=start!=old.onset||end!=old.onset+old.duration;
        let lyric_changed=lyric!=old.lyrics.as_deref().unwrap_or("");
        let pitch_changed=edit.pitch!=old.pitch;
        if !timing_changed&&!lyric_changed&&!pitch_changed{return Ok(false);}
        if self.syllables.contains_key(&old.onset)&&(timing_changed||lyric_changed){
            return Err("This note belongs to an explicit syllable group; edit its timing or lyrics in the project editor".into());
        }
        let sustain=|s:&str|matches!(s,"-"|"－"|"−"|"ー"|"ｰ");
        if (timing_changed||lyric_changed)&&sustain(lyric)&&!previous.is_some_and(|p|
            p.lyrics.as_ref().is_some_and(|l|!l.trim().is_empty())&&p.onset+p.duration==start){
            return Err("A continuation requires a contiguous preceding lyric note".into());
        }
        if (timing_changed||lyric_changed)&&next.is_some_and(|n|
            n.lyrics.as_deref().is_some_and(sustain)&&n.onset==old.onset+old.duration&&(n.onset!=end||lyric.is_empty())){
            return Err("Correction would disconnect the following continuation".into());
        }
        // Keep explicit syllable metadata for pitch-only edits. Drop stale
        // per-note phoneme boundaries; they were validated for old geometry.
        self.vowel_offsets.remove(&old.onset);
        let was_manual=self.manual_pitch.remove(&old.onset);
        if pitch_changed||was_manual{self.manual_pitch.insert(start);}
        track.notes[index].onset=start;
        track.notes[index].duration=end-start;
        track.notes[index].pitch=edit.pitch;
        track.notes[index].lyrics=(!lyric.is_empty()).then(||lyric.to_owned());
        Ok(true)
    }
}
#[cfg(test)]
mod tests{
    use super::*;
    use crate::synthesis::vocal_midi::{Options,from_f0_with_onsets};
    use std::{path::Path,sync::atomic::AtomicBool};
    fn sample()->VocalTranscription{
        let mut f=vec![Some(440.0);30];f.extend([None;10]);f.extend([Some(440.0);30]);
        from_f0_with_onsets(Path::new("review.wav"),f,0.7,None,Options::default(),&AtomicBool::new(false),None).unwrap()
    }
    #[test]
    fn bounded_history_restores_structure_and_manual_curve_exclusions(){
        let mut r=sample();let raw=r.pitch_frames.clone();
        let mut h=ReviewHistory::default();
        for i in 0..14{
            let old=r.clone();let mut edit=r.note_correction(0).unwrap();
            edit.pitch=70+i;
            assert!(r.correct_note(0,&edit).unwrap());h.record(&old);
        }
        assert_eq!(h.undo_count(),12);
        let old=r.clone();r.split_note(0,0.15).unwrap();h.record(&old);
        assert_eq!(r.midi.tracks[0].notes.len(),3);
        assert!(h.undo(&mut r));assert_eq!(r.midi.tracks[0].notes.len(),2);
        assert!(h.redo(&mut r));assert_eq!(r.midi.tracks[0].notes.len(),3);
        assert!(r.note_reviews()[1].manual_pitch);
        assert!(h.undo(&mut r));
        let old=r.clone();let mut edit=r.note_correction(0).unwrap();edit.pitch=68;
        r.correct_note(0,&edit).unwrap();h.record(&old);
        assert_eq!(h.redo_count(),0);
        assert_eq!(r.pitch_frames,raw);
        assert!(std::sync::Arc::ptr_eq(r.analysis.as_ref().unwrap(),old.analysis.as_ref().unwrap()));
    }
    #[test]
    fn correction_is_local_and_raw_pitch_is_preserved(){
        let mut r=sample();
        let raw=r.pitch_frames.clone();
        let mut edit=r.note_correction(0).unwrap();
        edit.pitch=71;edit.lyric="hello".into();
        assert!(r.correct_note(0,&edit).unwrap());
        assert_eq!(r.midi.tracks[0].notes[0].pitch,71);
        assert_eq!(r.midi.tracks[0].notes[1].pitch,69);
        assert_eq!(r.pitch_frames,raw);
        assert!(r.note_reviews()[0].manual_pitch);
        assert_eq!(r.curves(&r.midi.time,0,1.0).unwrap().len(),1);
        assert!(r.note_reviews()[1].missing_lyric);
    }
    #[test]
    fn split_merge_preserve_lyrics_and_manual_pitch(){
        let mut r=sample();
        let mut edit=r.note_correction(0).unwrap();edit.pitch=71;edit.lyric="go".into();
        r.correct_note(0,&edit).unwrap();
        let raw=r.pitch_frames.clone();
        let end=r.midi.tracks[0].notes[0].onset+r.midi.tracks[0].notes[0].duration;
        let index=r.split_note(0,0.15).unwrap();
        assert_eq!(index,1);
        assert_eq!(r.midi.tracks[0].notes[1].lyrics.as_deref(),Some("-"));
        assert!(r.note_reviews()[1].manual_pitch);
        assert_eq!(r.merge_next(0).unwrap(),0);
        assert_eq!(r.midi.tracks[0].notes[0].onset+r.midi.tracks[0].notes[0].duration,end);
        assert_eq!(r.midi.tracks[0].notes[0].lyrics.as_deref(),Some("go"));
        assert_eq!(r.pitch_frames,raw);
        assert!(r.merge_next(0).is_err());
    }
    #[test]
    fn recovery_requires_uncovered_stable_observed_pitch(){
        let mut r=sample();
        r.pitch_frames[32..38].fill(Some(72.0));
        let candidates=r.recovery_candidates();
        assert_eq!(candidates.len(),1);
        assert_eq!(candidates[0].pitch,72);
        let raw=r.pitch_frames.clone();
        assert_eq!(r.recover_note(&candidates[0]).unwrap(),1);
        assert!(r.recovery_candidates().is_empty());
        assert!(r.recover_note(&candidates[0]).is_err());
        assert_eq!(r.pitch_frames,raw);
    }
    #[test]
    fn suggested_split_uses_two_stable_pitch_regions(){
        let mut r=sample();
        r.pitch_frames[15..30].fill(Some(71.0));
        let c=r.suggest_split(0).unwrap();
        assert!((c.seconds-0.15).abs()<1e-8);
        assert_eq!((c.left_pitch,c.right_pitch),(69,71));
        let raw=r.pitch_frames.clone();
        assert_eq!(r.split_from_evidence(0).unwrap(),1);
        assert_eq!(r.midi.tracks[0].notes[1].pitch,71);
        assert_eq!(r.pitch_frames,raw);
        assert!(!r.note_reviews()[1].manual_pitch);
        let mut r=sample();
        r.pitch_frames[15]=Some(73.0);
        assert!(r.suggest_split(0).is_none());
    }
    #[test]
    fn deletion_preserves_continuations_and_undo(){
        let mut r=sample();
        let old=r.clone();
        let mut h=ReviewHistory::default();
        assert_eq!(r.delete_note(0).unwrap(),0);
        h.record(&old);
        assert_eq!(r.midi.tracks[0].notes.len(),1);
        assert!(r.delete_note(0).is_err());
        assert!(h.undo(&mut r));
        let mut edit=r.note_correction(0).unwrap();edit.lyric="go".into();
        r.correct_note(0,&edit).unwrap();
        r.split_note(0,0.15).unwrap();
        assert!(r.delete_note(0).is_err());
        assert!(r.delete_note(1).is_ok());
    }
    #[test]
    fn overlapping_and_orphan_corrections_are_rejected_atomically(){
        let mut r=sample();
        let old=r.note_correction(0).unwrap();
        let mut edit=old.clone();edit.end=0.5;
        assert!(r.correct_note(0,&edit).is_err());
        edit=old.clone();edit.lyric="-".into();
        assert!(r.correct_note(0,&edit).is_err());
        assert_eq!(r.note_correction(0).unwrap().end,old.end);
        assert_eq!(r.note_correction(0).unwrap().lyric,old.lyric);
        assert!(!r.correct_note(0,&old).unwrap());
        assert!(r.note_reviews().iter().all(|n|!n.needs_review()));
    }
}
