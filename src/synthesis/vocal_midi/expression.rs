//! Keep transcription-only metadata separate from ordinary Standard MIDI.
use crate::{midi::MidiFile,model::{Language,Note,PitchControl,PitchCurve,TimeAxis,Extra}};
use std::collections::BTreeMap;

#[derive(Clone,Debug)]
pub(super) struct Syllable {
    pub word:String,
    pub phones:String,
    pub first:bool,
    pub display:Option<String>,
}

#[derive(Clone,Debug)]
pub struct VocalTranscription {
    pub midi:MidiFile,
    pub(super) pitch_frames:Vec<Option<f32>>, // absolute MIDI pitch, 10 ms grid
    pub(super) syllables:BTreeMap<i64,Syllable>, // source note onset
    pub(super) language:Option<Language>,
    pub(super) vowel_offsets:BTreeMap<i64,super::timing::VowelOffset>,
    pub(super) analysis:Option<std::sync::Arc<super::calibration::Evidence>>,
    pub(super) options:super::Options,
    pub(super) manual_pitch:std::collections::BTreeSet<i64>,
}
impl VocalTranscription {
    pub(super) fn plain(midi:MidiFile)->Self {
        Self{midi,pitch_frames:vec![],syllables:BTreeMap::new(),language:None,vowel_offsets:BTreeMap::new(),analysis:None,manual_pitch:Default::default(),options:super::Options::default()}
    }
    /// Change the musical grid without changing source audio timing.
    pub(super) fn apply_tempo_map(&mut self,target:TimeAxis){
        let old=self.midi.time.clone();
        if old==target{return;}
        let convert=|p:i64|target.position_at(target.start_time_seconds+old.seconds_at(p)-old.start_time_seconds);
        for track in &mut self.midi.tracks{
            for note in &mut track.notes{
                let start=convert(note.onset);
                let end=convert(note.onset+note.duration);
                note.onset=start;note.duration=(end-start).max(1);
            }
        }
        self.syllables=std::mem::take(&mut self.syllables).into_iter().map(|(p,v)|(convert(p),v)).collect();
        self.vowel_offsets=std::mem::take(&mut self.vowel_offsets).into_iter().map(|(p,v)|(convert(p),v)).collect();
        self.manual_pitch=std::mem::take(&mut self.manual_pitch).into_iter().map(convert).collect();
        self.midi.time=target;
    }
    /// Edit the exported beat grid by absolute audio seconds. The source
    /// pitch contour and every lyric/phoneme association remain unchanged.
    pub fn set_tempo_markers(&mut self,markers:&[(f64,f64)])->Result<(),String>{
        if markers.is_empty()||markers.len()>256||markers[0].0!=0.0{
            return Err("Tempo map must start at 0 seconds and contain 1–256 markers".into());
        }
        let max_time=self.analysis.as_ref().map(|a|a.duration).unwrap_or_else(||
            self.midi.tracks.iter().flat_map(|t|&t.notes)
                .map(|n|self.midi.time.seconds_at(n.onset+n.duration)-self.midi.time.start_time_seconds)
                .fold(0.0,f64::max));
        if markers.iter().any(|&(s,b)|!s.is_finite()||s<0.0||s>max_time+1e-6||!b.is_finite()||!(30.0..=300.0).contains(&b))
            ||markers.windows(2).any(|w|w[1].0-w[0].0<0.05){
            return Err("Tempo markers must be increasing, at least 50 ms apart, within the source duration, and 30–300 BPM".into());
        }
        let mut time=TimeAxis::default();
        time.tempo[0].bpm=markers[0].1;
        for &(seconds,bpm) in &markers[1..]{
            let position=time.position_at(seconds);
            time.tempo.push(crate::model::Tempo{position,bpm,extra:Default::default()});
        }
        self.apply_tempo_map(time);
        self.midi.warnings.retain(|w|!w.starts_with("Tempo analysis:"));
        self.midi.warnings.push(format!("Tempo analysis: {} manually corrected segment(s); absolute note timing preserved.",markers.len()));
        Ok(())
    }
    pub(super) fn set_language(&mut self,name:&str){
        self.language=match name{
            "Chinese"=>Some(Language::Mandarin),
            "Cantonese"=>Some(Language::Cantonese),
            "English"=>Some(Language::English),
            "Japanese"=>Some(Language::Japanese),
            "Korean"=>Some(Language::Korean),
            "Spanish"=>Some(Language::Spanish),
            "French"=>Some(Language::French),
            "German"=>Some(Language::German),
            "Portuguese"=>Some(Language::Portuguese),
            "Italian"=>Some(Language::Italian),
            _=>None
        };
        self.allocate_east_asian();
    }
    pub(super) fn allocate_east_asian(&mut self){
        let Some(language)=self.language.filter(|l|matches!(l,Language::Mandarin|Language::Japanese))else{return;};
        let Some(cache)=self.analysis.as_ref()else{return;};
        let Some(labels)=cache.labels.as_deref()else{return;};
        let Some(track)=self.midi.tracks.first_mut()else{return;};
        let (split,unresolved,metadata)=super::syllables::distribute_east_asian(&mut track.notes,&self.midi.time,labels,&cache.frames,cache.onsets.as_deref(),self.options.min_ms,language);
        self.syllables.extend(metadata);
        if split>0{self.midi.warnings.push(format!("{split} Chinese/Japanese words allocated to evidence-supported syllables; check pronunciation."));}
        if unresolved>0{self.midi.warnings.push(format!("{unresolved} Chinese/Japanese multi-syllable words kept intact: insufficient note/onset evidence."));}
    }
    pub fn voiced_frames(&self)->usize{self.pitch_frames.iter().flatten().count()}
    pub fn has_syllables(&self)->bool{!self.syllables.is_empty()}
    pub fn syllable_preview(&self,onset:i64)->Option<(&str,&str)>{
        self.syllables.get(&onset).map(|s|(s.word.as_str(),s.phones.as_str()))
    }
    /// A separate, lossless-in-time diagnostic export. Unvoiced frames retain
    /// their timestamps and have empty frequency/pitch columns.
    pub fn export_f0(&self,path:&std::path::Path)->Result<(),String>{
        use std::io::Write;
        let mut file=std::io::BufWriter::new(std::fs::File::create(path).map_err(|e|e.to_string())?);
        writeln!(file,"time_seconds,f0_hz,midi_pitch").map_err(|e|e.to_string())?;
        for (i,frame) in self.pitch_frames.iter().enumerate(){
            let t=i as f64*0.01;
            match frame {
                Some(p) if p.is_finite() && (0.0..=127.0).contains(p)=>{
                    let hz=440.0*2.0_f64.powf((f64::from(*p)-69.0)/12.0);
                    writeln!(file,"{t:.2},{hz:.6},{p:.6}").map_err(|e|e.to_string())?;
                }
                _=>writeln!(file,"{t:.2},,").map_err(|e|e.to_string())?
            }
        }
        file.flush().map_err(|e|e.to_string())
    }
    /// Standard MIDI has no independent singing-phoneme field. Offer a
    /// readable lyric export as well as the legacy literal-phone text export.
    pub fn midi_for_export(&self,literal_phones:bool)->MidiFile{
        let mut midi=self.midi.clone();
        if !literal_phones {
            if let Some(track)=midi.tracks.first_mut(){
                for note in &mut track.notes{
                    if let Some(s)=self.syllables.get(&note.onset){
                        note.lyrics=Some(s.display.clone().unwrap_or_else(||if s.first{s.word.clone()}else{"-".into()}));
                    }
                }
            }
        }
        midi
    }
    /// Called only after a validated monophonic lane has been created.
    /// The source and mapped note lists have the same sorted order.
    pub fn apply_lyrics(&self,notes:&mut [Note])->Result<(),String>{
        let source=&self.midi.tracks.first().ok_or("Missing vocal track")?.notes;
        if notes.len()!=source.len(){return Err("Vocal import note mapping mismatch".into());}
        for (note,src) in notes.iter_mut().zip(source){
            if let Some(language)=self.language{
                note.attributes.insert("languageOverride".into(),serde_json::json!(language.id()));
            }
            if let Some(s)=self.syllables.get(&src.onset){
                // Middle syllables are ordinary sung notes, not sustain notes.
                // '-' would cause the synthesizer to inherit the prior vowel.
                note.lyrics=s.display.clone().unwrap_or_else(||if s.first{s.word.clone()}else{"·".into()});
                note.phonemes=s.phones.clone();
                note.attributes.insert("evenSyllableDuration".into(),serde_json::json!(false));
            }
        }
        Ok(())
    }
    /// MIDI keys are integers. Keep a measured fractional note centre in
    /// the native note detune field rather than manufacturing a new key.
    /// This is independent of whether expressive F0 curves are imported.
    pub fn apply_fractional_centres(&self,notes:&mut [Note])->Result<(),String>{
        let source=&self.midi.tracks.first().ok_or("Missing vocal track")?.notes;
        if notes.len()!=source.len(){return Err("Vocal import note mapping mismatch".into());}
        for (note,src) in notes.iter_mut().zip(source){
            if self.manual_pitch.contains(&src.onset){continue;}
            let time=&self.midi.time;
            let start=((time.seconds_at(src.onset)-time.start_time_seconds)*100.0-1e-6).ceil().max(0.0) as usize;
            let end=((time.seconds_at(src.onset+src.duration)-time.start_time_seconds)*100.0-1e-6).ceil().max(0.0) as usize;
            let a=start.min(self.pitch_frames.len());
            let b=end.min(self.pitch_frames.len()).max(a);
            let values:Vec<_>=self.pitch_frames[a..b].iter().flatten().copied()
                .filter(|p|p.is_finite()&&(0.0..=127.0).contains(p)&&(p-src.pitch as f32).abs()<=1.0).collect();
            if let Some(centre)=super::median(values){
                let key=centre.round() as i32;
                note.pitch=key;
                note.extra.insert("detune".into(),serde_json::json!(f64::from(centre-key as f32)*100.0));
            }
        }
        Ok(())
    }

    /// Build bounded hand-drawn absolute curves in destination group-local
    /// blicks. Use observed frames only, never interpolate through a rest or
    /// unvoiced gap. Per-note strength blends against the integer note pitch.
    /// A maximum five-semitone residual rejects extreme tracking outliers.
    pub fn curves(&self,target:&TimeAxis,group_start:i64,strength:f32)->Result<Vec<PitchControl>,String>{
        self.curves_at(target,group_start,strength,target.start_time_seconds)
    }

    /// Place the source's time-zero at the selected clip's project seconds.
    pub fn curves_at(&self,target:&TimeAxis,group_start:i64,strength:f32,origin_seconds:f64)->Result<Vec<PitchControl>,String>{
        if !origin_seconds.is_finite(){return Err("Invalid vocal clip time".into());}
        if !strength.is_finite()||!(0.0..=1.0).contains(&strength){return Err("Invalid imported pitch strength".into());}
        if strength==0.0||self.pitch_frames.is_empty(){return Ok(vec![]);}
        let track=self.midi.tracks.first().ok_or("Missing vocal track")?;
        let rejected=isolated_spikes(&self.pitch_frames,track,&self.midi.time);
        let mut curves=Vec::new();
        let mut run=Vec::<(i64,f64)>::new();
        let mut cursor=0;
        let mut previous_index:Option<usize>=None;
        let mut previous_note:Option<usize>=None;
        let flush=|run:&mut Vec<(i64,f64)>,curves:&mut Vec<PitchControl>|{
            if run.len()>=2{
                let (pos,pitch)=run[0];
                let points=run.iter().map(|(t,p)|(*t-pos,*p-pitch)).collect();
                let curve=PitchCurve{pos,pitch,id:(uuid::Uuid::new_v4().as_u128() as u64).to_string(),points,extra:Extra::new()};
                if curve.valid(){curves.push(PitchControl::Curve(curve));}
            }
            run.clear();
        };
        for (index,frame) in self.pitch_frames.iter().enumerate(){
            let seconds=index as f64*0.01;
            let source_pos=self.midi.time.position_at(self.midi.time.start_time_seconds+seconds);
            while cursor<track.notes.len()&&track.notes[cursor].onset+track.notes[cursor].duration<=source_pos{cursor+=1;}
            let note=track.notes.get(cursor).filter(|n|n.onset<=source_pos&&!self.manual_pitch.contains(&n.onset));
            let value=frame.filter(|_|!rejected[index]).and_then(|f|note.filter(|n|f.is_finite()&&(0.0..=127.0).contains(&f)&&(f-n.pitch as f32).abs()<=5.0)
                .map(|n|f64::from(n.pitch)+f64::from(f-n.pitch as f32)*f64::from(strength)));
            let Some(pitch)=value else{flush(&mut run,&mut curves);previous_index=None;previous_note=None;continue;};
            // Explicit score rests also break curves even if no grid sample
            // lands inside a very short rest.
            let separated=previous_note.is_some_and(|p|p!=cursor&&track.notes[p].onset+track.notes[p].duration!=track.notes[cursor].onset);
            if previous_index.is_some_and(|p|p+1!=index)||separated{flush(&mut run,&mut curves);}
            let absolute=target.position_at(origin_seconds+seconds);
            let local=absolute.checked_sub(group_start).ok_or("Pitch time overflow")?;
            if local>=0&&run.last().is_none_or(|p|p.0<local){run.push((local,pitch));}
            previous_index=Some(index);previous_note=Some(cursor);
        }
        flush(&mut run,&mut curves);
        Ok(curves)
    }
}

/// Reject isolated 10–20 ms excursions bracketed by a stable F0 region
/// inside a single score note. No invented F0, no filtering at note edges.
fn isolated_spikes(frames:&[Option<f32>],track:&crate::midi::MidiTrack,time:&TimeAxis)->Vec<bool>{
    let mut rejected=vec![false;frames.len()];
    for n in &track.notes{
        let a=((time.seconds_at(n.onset)-time.start_time_seconds)*100.0-1e-6).ceil().max(0.0) as usize;
        let b=((time.seconds_at(n.onset+n.duration)-time.start_time_seconds)*100.0-1e-6).ceil().max(0.0) as usize;
        let a=a.min(frames.len());let b=b.min(frames.len());
        if b.saturating_sub(a)<7{continue;}
        let mut i=a+2;
        while i+2<b{
            let Some(x)=frames[i-2]else{i+=1;continue;};
            let Some(y)=frames[i-1]else{i+=1;continue;};
            if (x-y).abs()>0.35||rejected[i-2]||rejected[i-1]{i+=1;continue;}
            let center=(x+y)*0.5;
            let far=|v:Option<f32>|v.is_some_and(|p|(p-center).abs()>=2.5);
            if !far(frames[i]){i+=1;continue;}
            let mut end=i+1;
            if end<b&&far(frames[end]){end+=1;}
            if end+1<b&&frames[end..end+2].iter().all(|v|v.is_some_and(|p|(p-center).abs()<=0.35)){
                rejected[i..end].fill(true);
                i=end;
            }else{i+=1;}
        }
    }
    rejected
}

#[cfg(test)]
mod tests{
    use super::*;
    use crate::midi::{MidiNote,MidiTrack};
    fn sample()->VocalTranscription{
        let time=TimeAxis::default();
        let note=|a,b,lyric:&str|{let onset=time.position_at(a);MidiNote{onset,duration:time.position_at(b)-onset,pitch:60,lyrics:Some(lyric.into())}};
        let notes=vec![note(0.1,0.3,".t ah"),note(0.3,0.5,".n ay t"),note(0.6,0.8,"love")];
        let syllables=BTreeMap::from([(notes[0].onset,Syllable{word:"tonight".into(),phones:"t ah".into(),first:true,display:None}),(notes[1].onset,Syllable{word:"tonight".into(),phones:"n ay t".into(),first:false,display:None})]);
        let mut pitch_frames=vec![None;80];
        pitch_frames[10..50].fill(Some(60.4));pitch_frames[60..80].fill(Some(59.8));pitch_frames[20]=None;
        VocalTranscription{midi:MidiFile{time,tracks:vec![MidiTrack{name:"vocal".into(),source_index:0,channel:Some(0),instrument:"Voice".into(),notes}],warnings:vec![]},pitch_frames,syllables,language:Some(Language::English),vowel_offsets:BTreeMap::new(),analysis:None,manual_pitch:Default::default(),options:super::super::Options::default()}
    }
    #[test]
    fn curves_respect_unvoiced_gaps_rests_and_tempo(){
        let r=sample();let mut target=TimeAxis::default();target.tempo[0].bpm=90.0;target.start_time_seconds=2.0;
        let offset=target.position_at(2.1);
        let curves=r.curves(&target,offset,0.5).unwrap();
        assert_eq!(curves.len(),3);
        let PitchControl::Curve(c)=&curves[0]else{panic!()};
        assert_eq!(c.range().unwrap().0,0);
        assert!((c.pitch-60.2).abs()<1e-4);
        let PitchControl::Curve(c)=&curves[2]else{panic!()};
        assert!((target.seconds_at(c.range().unwrap().0+offset)-2.6).abs()<1e-7);
        assert!(r.curves(&target,offset,0.0).unwrap().is_empty());
    }
    #[test]
    fn fractional_centres_and_placed_curves_are_independent(){
        let r=sample();
        let mut notes:Vec<_>=r.midi.tracks[0].notes.iter().map(|n|Note::new(n.onset,n.duration,n.pitch)).collect();
        r.apply_fractional_centres(&mut notes).unwrap();
        assert_eq!(notes[0].pitch,60);
        assert!((notes[0].extra["detune"].as_f64().unwrap()-40.0).abs()<0.001);
        assert!((notes[2].extra["detune"].as_f64().unwrap()+20.0).abs()<0.001);
        let mut target=TimeAxis::default();target.start_time_seconds=2.0;
        target.tempo[0].bpm=90.0;
        let start=target.position_at(5.1);
        let curves=r.curves_at(&target,start,1.0,5.0).unwrap();
        let PitchControl::Curve(c)=&curves[0]else{panic!()};
        assert_eq!(c.range().unwrap().0,0);
        assert!((c.pitch-60.4).abs()<1e-4);
        assert!(r.curves_at(&target,start,0.0,5.0).unwrap().is_empty());
    }

    #[test]
    fn isolated_pitch_excursions_are_filtered_without_rewriting_raw_f0(){
        let mut r=sample();
        r.pitch_frames[15]=Some(64.0);
        r.pitch_frames[35..37].fill(Some(56.0));
        // A longer pitch movement is retained; so is a note-edge change.
        r.pitch_frames[42..45].fill(Some(63.0));
        r.pitch_frames[10]=Some(64.0);
        let flags=isolated_spikes(&r.pitch_frames,&r.midi.tracks[0],&r.midi.time);
        assert!(flags[15]&&flags[35]&&flags[36]);
        assert!(!flags[10]&&!flags[42]&&!flags[43]&&!flags[44]);
        let raw=r.pitch_frames.clone();
        r.curves(&r.midi.time,0,1.0).unwrap();
        assert_eq!(r.pitch_frames,raw);
    }
    #[test]
    fn f0_export_preserves_unvoiced_rows(){
        let r=sample();
        let path=std::env::temp_dir().join(format!("rynthv-f0-{}.csv",uuid::Uuid::new_v4()));
        r.export_f0(&path).unwrap();
        let data=std::fs::read_to_string(&path).unwrap();
        let _=std::fs::remove_file(path);
        assert_eq!(data.lines().count(),81);
        assert_eq!(data.lines().nth(21),Some("0.20,,"));
        assert!(data.lines().nth(11).unwrap().starts_with("0.10,"));
    }
    #[test]
    fn original_lyrics_and_explicit_phones_stay_separate(){
        let r=sample();
        let mut notes:Vec<_>=r.midi.tracks[0].notes.iter().map(|n|Note::new(n.onset,n.duration,n.pitch)).collect();
        r.apply_lyrics(&mut notes).unwrap();
        assert_eq!(notes[0].lyrics,"tonight");
        assert_eq!(notes[0].phonemes,"t ah");
        assert_eq!(notes[1].lyrics,"·");
        assert_eq!(notes[1].phonemes,"n ay t");
        assert_eq!(notes[1].attributes["languageOverride"],serde_json::json!("english"));
        let plain=r.midi_for_export(false);
        assert_eq!(plain.tracks[0].notes[0].lyrics.as_deref(),Some("tonight"));
        assert_eq!(plain.tracks[0].notes[1].lyrics.as_deref(),Some("-"));
        assert_eq!(r.midi_for_export(true).tracks[0].notes[1].lyrics.as_deref(),Some(".n ay t"));
    }
}
