//! Conservative estimates for a single unvoiced onset consonant followed by
//! a vowel. These are not phoneme-level forced alignments.
use super::{VocalTranscription,syllables};
use crate::model::{Language,Note,PhonemeAttributes,PhonemeParameter};
use std::collections::BTreeMap;
#[derive(Clone,Debug)]
pub(super) struct VowelOffset{
    pub seconds:f64,
    phones:String,
}

fn is_vowel(p:&str)->bool{
    matches!(p,"aa"|"ae"|"ah"|"ao"|"aw"|"ax"|"ay"|"eh"|"er"|"ey"|"ih"|"iy"|"ow"|"oy"|"uh"|"uw")
}
fn estimate(frames:&[Option<f32>],noise:&[f32],start:f64,end:f64,pitch:i32)->Option<f64>{
    if frames.len()!=noise.len()||end-start<0.10{return None;}
    let first=(start*100.0-1e-6).ceil().max(0.0) as usize;
    let stop=((end-0.04).min(start+0.10)*100.0+1e-6).floor() as usize;
    if first+2>stop||stop+3>frames.len(){return None;}
    let voiced=|i:usize|frames[i].is_some_and(|p|(p-pitch as f32).abs()<=2.0);
    for i in first+2..=stop{
        // Reject pre-existing voiced consonants, echoes with scattered F0,
        // and silence preceding a note. Require a genuine noisy onset.
        if frames[first..i].iter().any(Option::is_some){return None;}
        if (i..i+3).all(voiced){
            let evidence=noise[first..i].iter().filter(|&&v|v>=0.45).count();
            if evidence<2||evidence*2<i-first{return None;}
            let offset=i as f64*0.01-start;
            return (0.015..=0.101).contains(&offset).then_some(offset);
        }
    }
    None
}
impl VocalTranscription{
    pub(super) fn estimate_vowel_offsets(&mut self,noise:&[f32]){
        if self.language!=Some(Language::English)||noise.len()!=self.pitch_frames.len(){return;}
        let Some(track)=self.midi.tracks.first()else{return;};
        let mut output=BTreeMap::new();
        for n in &track.notes{
            let Some(lyric)=n.lyrics.as_deref()else{continue};
            let phones=if let Some(s)=self.syllables.get(&n.onset){s.phones.clone()}else{
                let Some(p)=syllables::single_syllable(lyric)else{continue};p
            };
            let tokens:Vec<_>=phones.split_whitespace().collect();
            // Only fricatives with a single, clear onset boundary. Do not
            // infer cluster interiors, voiced consonants or coda boundaries.
            if tokens.len()<2||!matches!(tokens[0],"s"|"sh"|"f"|"th"|"hh")||!is_vowel(tokens[1])||tokens[1..].iter().filter(|p|is_vowel(p)).count()!=1{continue;}
            let start=self.midi.time.seconds_at(n.onset)-self.midi.time.start_time_seconds;
            let end=self.midi.time.seconds_at(n.onset+n.duration)-self.midi.time.start_time_seconds;
            if let Some(seconds)=estimate(&self.pitch_frames,noise,start,end,n.pitch){
                output.insert(n.onset,VowelOffset{seconds,phones});
            }
        }
        self.vowel_offsets=output;
    }
    pub fn estimated_vowels(&self)->usize{self.vowel_offsets.len()}
    pub fn vowel_offset(&self,onset:i64)->Option<f64>{self.vowel_offsets.get(&onset).map(|x|x.seconds)}
    /// Explicit opt-in only: native SV1 rejects leftOffset. The caller must
    /// select a voice with phoneme-boundary control support.
    pub fn apply_estimated_timing(&self,notes:&mut [Note])->Result<(),String>{
        let source=&self.midi.tracks.first().ok_or("Missing vocal track")?.notes;
        if notes.len()!=source.len(){return Err("Vocal timing mapping mismatch".into());}
        for (n,src) in notes.iter_mut().zip(source){
            let Some(estimate)=self.vowel_offsets.get(&src.onset)else{continue};
            n.phonemes=estimate.phones.clone();
            n.attributes.insert("evenSyllableDuration".into(),serde_json::json!(false));
            PhonemeAttributes::update_at(&mut n.attributes,1,PhonemeParameter::LeftOffset,Some(estimate.seconds))?;
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test]
    fn requires_noise_followed_by_stable_voicing(){
        let mut f=vec![None;30];f[4..].fill(Some(60.0));
        let mut noise=vec![0.0;30];noise[..4].fill(0.8);
        assert!((estimate(&f,&noise,0.0,0.3,60).unwrap()-0.04).abs()<1e-9);
        assert!(estimate(&f,&[0.0;30],0.0,0.3,60).is_none());
        f[1]=Some(60.0);assert!(estimate(&f,&noise,0.0,0.3,60).is_none());
    }
    #[test]
    fn no_estimate_for_short_or_wrong_pitch(){
        let mut f=vec![None;30];f[4..].fill(Some(67.0));
        assert!(estimate(&f,&[0.8;30],0.0,0.3,60).is_none());
        assert!(estimate(&f,&[0.8;30],0.0,0.08,67).is_none());
    }
}
