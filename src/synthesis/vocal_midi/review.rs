//! Local transcription review. Diagnostics describe observed pitch evidence,
//! not a calibrated probability of correctness. Edits never change raw F0.
use super::VocalTranscription;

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
impl VocalTranscription{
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
        let start=time.position_at(time.start_time_seconds+edit.start);
        let end=time.position_at(time.start_time_seconds+edit.end.min(duration));
        let track=self.midi.tracks.first_mut().ok_or("Missing vocal track")?;
        let old=track.notes.get(index).ok_or("Invalid note index")?.clone();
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
