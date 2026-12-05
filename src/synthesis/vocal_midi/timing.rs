//! Conservative estimates for a single unvoiced onset consonant followed by
//! a vowel. These are not phoneme-level forced alignments.
use super::{VocalTranscription,syllables};
use crate::{model::{Language,Note,PhonemeAttributes,PhonemeParameter},synthesis::score::LyricFrontend};
use std::collections::BTreeMap;
#[derive(Clone,Debug)]
pub(super) struct VowelOffset{
    pub seconds:f64,
    phones:String,
    boundaries:Vec<(usize,f64)>,
    measured:bool,
}

fn is_vowel(p:&str)->bool{
    matches!(p,"aa"|"ae"|"ah"|"ao"|"aw"|"ax"|"ay"|"eh"|"er"|"ey"|"ih"|"iy"|"ow"|"oy"|"uh"|"uw")
}
// Explicitly use the built-in frontend's phone inventory. Only estimate
// a single initial fricative -> vowel boundary; never split affricates,
// closures, voiced onsets or consonant clusters using broad-band noise.
fn simple_fricative(language:Language,tokens:&[&str])->bool{
    if tokens.len()<2{return false;}
    match language{
        Language::English=>matches!(tokens[0],"s"|"sh"|"f"|"th"|"hh")&&is_vowel(tokens[1])
            &&tokens[1..].iter().filter(|p|is_vowel(p)).count()==1,
        Language::Japanese=>matches!(tokens[0],"s"|"sh"|"f"|"h")&&matches!(tokens[1],"a"|"i"|"u"|"e"|"o")
            &&tokens[2..].iter().all(|p|matches!(*p,"N"|"cl")),
        Language::Mandarin=>matches!(tokens[0],"s"|"f"|"x"|"s`"|"s\\")&&matches!(tokens[1],
            "a"|"o"|"7"|"i"|"u"|"y"|"i`"|"i\\"|"AU"|"@U"|"A"|"@"|"U"|
            "ia"|"ie"|"iAU"|"i@U"|"iE"|"iA"|"iU"|"ua"|"uo"|"ue"|"uA"|"u@"|"yE"|"y{"|"e")
            &&tokens[2..].iter().all(|p|matches!(*p,":n"|"N"|":\\i")),
        _=>false,
    }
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
fn normalized_phone(s:&str)->String{
    s.trim().strip_prefix("en/").unwrap_or(s.trim()).trim_end_matches(['0','1','2']).to_ascii_lowercase()
}
fn measured_word(expected:&str,word:&super::textgrid::Interval,aligned:&[super::textgrid::Interval],a:f64,b:f64,pitch:i32,frames:&[Option<f32>])->Option<VowelOffset>{
    let tokens:Vec<_>=expected.split_whitespace().collect();
    if tokens.len()!=aligned.len()||tokens.len()<2||tokens.len()>16{return None;}
    if tokens.iter().filter(|p|is_vowel(p)).count()!=1{return None;}
    if aligned.iter().zip(&tokens).any(|(p,t)|normalized_phone(&p.text)!=*t||p.end-p.start<0.010-1e-7){return None;}
    if (aligned.first()?.start-word.start).abs()>0.010||(aligned.last()?.end-word.end).abs()>0.010
        ||aligned.windows(2).any(|p|(p[0].end-p[1].start).abs()>0.010){return None;}
    let vowel=tokens.iter().position(|p|is_vowel(p))?;
    let v=&aligned[vowel];
    let lo=(v.start*100.0).ceil().max(0.0) as usize;
    let hi=(v.end*100.0).floor().max(0.0) as usize;
    if lo>=hi||hi>frames.len()||frames[lo..hi].iter().filter(|p|p.is_some_and(|f|(f-pitch as f32).abs()<=2.0)).count()<2{return None;}
    let mut boundaries=Vec::new();
    let mut previous=0.0;
    // Index zero is managed by the duration frontend, so only internal
    // boundaries with safe spacing inside this note are applied.
    for (i,p) in aligned.iter().enumerate().skip(1){
        let offset=p.start-a;
        if offset-previous<0.010-1e-7||b-a-offset<0.010-1e-7{return None;}
        boundaries.push((i,offset));
        previous=offset;
    }
    Some(VowelOffset{seconds:v.start-a,phones:expected.to_owned(),boundaries,measured:true})
}
impl VocalTranscription{
    pub(super) fn estimate_vowel_offsets(&mut self,noise:&[f32]){
        let Some(language)=self.language.filter(|l|matches!(l,Language::English|Language::Mandarin|Language::Japanese))else{return;};
        if noise.len()!=self.pitch_frames.len(){return;}
        let frontend=if language!=Language::English{LyricFrontend::new(None,language.id(),&[language.id().to_owned()]).ok()}else{None};
        let Some(track)=self.midi.tracks.first()else{return;};
        let mut output=BTreeMap::new();
        for n in &track.notes{
            let Some(lyric)=n.lyrics.as_deref()else{continue};
            let phones=if let Some(s)=self.syllables.get(&n.onset){s.phones.clone()}else{
                if lyric.trim().is_empty()||matches!(lyric.trim(),"-"|"－"|"−"|"ー"|"ｰ"){continue;}
                if language==Language::English{let Some(p)=syllables::single_syllable(lyric)else{continue;};p}else{
                    let Some(frontend)=&frontend else{continue;};
                    let Ok(groups)=frontend.resolve(language,lyric)else{continue;};
                    if groups.len()!=1{continue;}
                    groups[0].join(" ")
                }
            };
            let tokens:Vec<_>=phones.split_whitespace().collect();
            // Only fricatives with a single, clear onset boundary. Do not
            // infer cluster interiors, voiced consonants or coda boundaries.
            if !simple_fricative(language,&tokens){continue;}
            let start=self.midi.time.seconds_at(n.onset)-self.midi.time.start_time_seconds;
            let end=self.midi.time.seconds_at(n.onset+n.duration)-self.midi.time.start_time_seconds;
            if let Some(seconds)=estimate(&self.pitch_frames,noise,start,end,n.pitch){
                output.insert(n.onset,VowelOffset{seconds,phones,boundaries:vec![(1,seconds)],measured:false});
            }
        }
        self.vowel_offsets=output;
    }
    pub(super) fn attach_textgrid(&mut self,grid:super::textgrid::Alignment)->Result<(),String>{
        let cache=self.analysis.as_ref().ok_or("TextGrid requires reusable audio pitch analysis")?;
        grid.validate_duration(cache.duration)?;
        self.apply_aligned_phone_boundaries(&grid);
        if let Some(cache)=&mut self.analysis{std::sync::Arc::make_mut(cache).textgrid=Some(std::sync::Arc::new(grid));}
        Ok(())
    }
    pub(super) fn apply_aligned_phone_boundaries(&mut self,grid:&super::textgrid::Alignment){
        // TextGrid word labels work for all supported languages; exact
        // English CMU symbol validation is required for duration overrides.
        if self.language!=Some(Language::English){
            self.midi.warnings.push("TextGrid: word timing imported; select English to enable validated English phoneme boundaries.".into());
            return;
        }
        let Some(track)=self.midi.tracks.first()else{return;};
        let mut word_cursor=0;
        let mut phone_cursor=0;
        let mut measured=0;
        let mut considered=0;
        for note in &track.notes{
            let Some(text)=note.lyrics.as_deref().filter(|s|*s!="-")else{continue;};
            // Do not override a partial/multisyllabic word from an external
            // phones tier until measured syllable ownership is implemented.
            if self.syllables.contains_key(&note.onset){continue;}
            let Some(phones)=syllables::single_syllable(text)else{continue;};
            if phones.split_whitespace().count()<2{continue;}
            considered+=1;
            let a=self.midi.time.seconds_at(note.onset)-self.midi.time.start_time_seconds;
            let b=self.midi.time.seconds_at(note.onset+note.duration)-self.midi.time.start_time_seconds;
            while word_cursor<grid.words.len()&&grid.words[word_cursor].end<=a-0.04{word_cursor+=1;}
            let mut candidates=grid.words[word_cursor..].iter().take_while(|w|w.start<b)
                .filter(|w|w.text.eq_ignore_ascii_case(text.trim())&&(w.start-a).abs()<=0.04
                    &&w.end<=b+0.04&&w.end>a);
            let Some(word)=candidates.next()else{continue;};
            if candidates.next().is_some(){continue;}
            while phone_cursor<grid.phones.len()&&grid.phones[phone_cursor].end<=word.start+1e-6{phone_cursor+=1;}
            let end=phone_cursor+grid.phones[phone_cursor..].iter().take_while(|p|p.start<word.end-1e-6).count();
            if let Some(value)=measured_word(&phones,word,&grid.phones[phone_cursor..end],a,b,note.pitch,&self.pitch_frames){
                self.vowel_offsets.insert(note.onset,value);
                measured+=1;
            }
        }
        self.midi.warnings.push(format!("TextGrid: {measured}/{considered} eligible English notes received validated aligned phone boundaries; incompatible words keep existing timing."));
    }
    pub fn measured_phone_notes(&self)->usize{self.vowel_offsets.values().filter(|v|v.measured).count()}
    pub fn phone_boundary_count(&self,onset:i64)->usize{self.vowel_offsets.get(&onset).map_or(0,|v|v.boundaries.len())}
    pub fn has_measured_phone_timing(&self,onset:i64)->bool{self.vowel_offsets.get(&onset).is_some_and(|v|v.measured)}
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
            for &(index,seconds) in &estimate.boundaries{
                PhonemeAttributes::update_at(&mut n.attributes,index,PhonemeParameter::LeftOffset,Some(seconds))?;
            }
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test]
    fn measured_boundaries_require_exact_phones_and_voicing(){
        use super::super::textgrid::Interval;
        let i=|start,end,text:&str|Interval{start,end,text:text.into()};
        let word=i(0.0,0.5,"sing");
        let phones=[i(0.0,0.08,"s"),i(0.08,0.4,"IH1"),i(0.4,0.5,"ng")];
        let f=[Some(60.0);50];
        let measured=measured_word("s ih ng",&word,&phones,0.0,0.5,60,&f).unwrap();
        assert!(measured.measured);
        assert_eq!(measured.boundaries,vec![(1,0.08),(2,0.4)]);
        assert!(measured_word("s iy ng",&word,&phones,0.0,0.5,60,&f).is_none());
        assert!(measured_word("s ih ng",&word,&phones,0.0,0.5,60,&[None;50]).is_none());
        assert!(measured_word("s ih ng",&word,&phones,0.1,0.5,60,&f).is_none());
    }
    #[test]
    fn multilingual_fricatives_use_language_specific_phone_inventory(){
        assert!(simple_fricative(Language::Mandarin,&["s\\","i"]));
        assert!(simple_fricative(Language::Mandarin,&["s","a",":n"]));
        assert!(simple_fricative(Language::Japanese,&["sh","i"]));
        assert!(!simple_fricative(Language::Japanese,&["cl","sh","i"]));
        assert!(!simple_fricative(Language::Mandarin,&["ts\\h","i"]));
        assert!(!simple_fricative(Language::Japanese,&["sh","i","a"]));
        assert!(!simple_fricative(Language::English,&["s","t","aa"]));
    }
    #[test]
    fn multilingual_estimate_uses_actual_noise_and_raw_f0(){
        use crate::midi::{MidiFile,MidiTrack,MidiNote};
        use crate::model::TimeAxis;
        let time=TimeAxis::default();
        for (language,lyric) in [("Chinese","西"),("Japanese","し")]{
            let mut r=VocalTranscription::plain(MidiFile{time:time.clone(),tracks:vec![MidiTrack{name:"test".into(),source_index:0,channel:Some(0),instrument:"Voice".into(),notes:vec![MidiNote{onset:0,duration:time.position_at(0.3),pitch:60,lyrics:Some(lyric.into())}]}],warnings:vec![]});
            r.set_language(language);
            r.pitch_frames=vec![None;30];r.pitch_frames[4..].fill(Some(60.0));
            let mut noise=vec![0.0;30];noise[..4].fill(0.8);
            r.estimate_vowel_offsets(&noise);
            assert!((r.vowel_offset(0).unwrap()-0.04).abs()<1e-8);
            assert!(!r.has_measured_phone_timing(0));
            r.estimate_vowel_offsets(&[0.0;30]);
            assert_eq!(r.estimated_vowels(),0);
        }
    }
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
