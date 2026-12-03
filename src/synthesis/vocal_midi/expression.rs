//! Keep transcription-only metadata separate from ordinary Standard MIDI.
use crate::{midi::MidiFile,model::{Language,Note,PitchControl,PitchCurve,TimeAxis,Extra}};
use std::collections::BTreeMap;

#[derive(Clone,Debug)]
pub(super) struct Syllable {
    pub word:String,
    pub phones:String,
    pub first:bool,
}

#[derive(Clone,Debug)]
pub struct VocalTranscription {
    pub midi:MidiFile,
    pub(super) pitch_frames:Vec<Option<f32>>, // absolute MIDI pitch, 10 ms grid
    pub(super) syllables:BTreeMap<i64,Syllable>, // source note onset
    pub(super) language:Option<Language>,
}
impl VocalTranscription {
    pub(super) fn plain(midi:MidiFile)->Self {
        Self{midi,pitch_frames:vec![],syllables:BTreeMap::new(),language:None}
    }
    pub(super) fn set_language(&mut self,name:&str){
        self.language=match name{
            "Chinese"=>Some(Language::Mandarin),
            "Cantonese"=>Some(Language::Cantonese),
            "English"=>Some(Language::English),
            "Japanese"=>Some(Language::Japanese),
            "Korean"=>Some(Language::Korean),
            "Spanish"=>Some(Language::Spanish),
            _=>None
        };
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
                        note.lyrics=Some(if s.first{s.word.clone()}else{"-".into()});
                    }
                }
            }
        }
        midi
    }
    /// Called only after a validated monophonic lane has been created.
    /// The source and mapped note lists have the same sorted order.
    pub(crate) fn apply_lyrics(&self,notes:&mut [Note])->Result<(),String>{
        let source=&self.midi.tracks.first().ok_or("Missing vocal track")?.notes;
        if notes.len()!=source.len(){return Err("Vocal import note mapping mismatch".into());}
        for (note,src) in notes.iter_mut().zip(source){
            if let Some(language)=self.language{
                note.attributes.insert("languageOverride".into(),serde_json::json!(language.id()));
            }
            if let Some(s)=self.syllables.get(&src.onset){
                // Middle syllables are ordinary sung notes, not sustain notes.
                // '-' would cause the synthesizer to inherit the prior vowel.
                note.lyrics=if s.first{s.word.clone()}else{"·".into()};
                note.phonemes=s.phones.clone();
                note.attributes.insert("evenSyllableDuration".into(),serde_json::json!(false));
            }
        }
        Ok(())
    }
    /// Build bounded hand-drawn absolute curves in destination group-local
    /// blicks. Use observed frames only, never interpolate through a rest or
    /// unvoiced gap. Per-note strength blends against the integer note pitch.
    /// A maximum five-semitone residual rejects extreme tracking outliers.
    pub(crate) fn curves(&self,target:&TimeAxis,group_start:i64,strength:f32)->Result<Vec<PitchControl>,String>{
        if !strength.is_finite()||!(0.0..=1.0).contains(&strength){return Err("Invalid imported pitch strength".into());}
        if strength==0.0||self.pitch_frames.is_empty(){return Ok(vec![]);}
        let track=self.midi.tracks.first().ok_or("Missing vocal track")?;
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
            let note=track.notes.get(cursor).filter(|n|n.onset<=source_pos);
            let value=frame.and_then(|f|note.filter(|n|f.is_finite()&&(0.0..=127.0).contains(&f)&&(f-n.pitch as f32).abs()<=5.0)
                .map(|n|f64::from(n.pitch)+f64::from(f-n.pitch as f32)*f64::from(strength)));
            let Some(pitch)=value else{flush(&mut run,&mut curves);previous_index=None;previous_note=None;continue;};
            // Explicit score rests also break curves even if no grid sample
            // lands inside a very short rest.
            let separated=previous_note.is_some_and(|p|p!=cursor&&track.notes[p].onset+track.notes[p].duration!=track.notes[cursor].onset);
            if previous_index.is_some_and(|p|p+1!=index)||separated{flush(&mut run,&mut curves);}
            let absolute=target.position_at(target.start_time_seconds+seconds);
            let local=absolute.checked_sub(group_start).ok_or("Pitch time overflow")?;
            if local>=0&&run.last().is_none_or(|p|p.0<local){run.push((local,pitch));}
            previous_index=Some(index);previous_note=Some(cursor);
        }
        flush(&mut run,&mut curves);
        Ok(curves)
    }
}

#[cfg(test)]
mod tests{
    use super::*;
    use crate::midi::{MidiNote,MidiTrack};
    fn sample()->VocalTranscription{
        let time=TimeAxis::default();
        let note=|a,b,lyric:&str|{let onset=time.position_at(a);MidiNote{onset,duration:time.position_at(b)-onset,pitch:60,lyrics:Some(lyric.into())}};
        let notes=vec![note(0.1,0.3,".t ah"),note(0.3,0.5,".n ay t"),note(0.6,0.8,"love")];
        let syllables=BTreeMap::from([(notes[0].onset,Syllable{word:"tonight".into(),phones:"t ah".into(),first:true}),(notes[1].onset,Syllable{word:"tonight".into(),phones:"n ay t".into(),first:false})]);
        let mut pitch_frames=vec![None;80];
        pitch_frames[10..50].fill(Some(60.4));pitch_frames[60..80].fill(Some(59.8));pitch_frames[20]=None;
        VocalTranscription{midi:MidiFile{time,tracks:vec![MidiTrack{name:"vocal".into(),source_index:0,channel:Some(0),instrument:"Voice".into(),notes}],warnings:vec![]},pitch_frames,syllables,language:Some(Language::English)}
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
    fn native_import_is_one_undoable_edit(){
        let r=sample();
        let mut project=crate::model::Project::default();
        project.time.tempo[0].bpm=90.0;
        project.time.start_time_seconds=2.0;
        let before=project.clone();
        let mut editor=crate::editor::Editor::new(project);
        let summary=editor.import_vocal_transcription(&r,1.0).unwrap();
        assert_eq!(summary.tracks,1);
        assert_eq!(summary.notes,3);
        assert_eq!(editor.project.time,before.time);
        assert_eq!(editor.notes()[0].lyrics,"tonight");
        assert_eq!(editor.notes()[1].phonemes,"n ay t");
        assert_eq!(editor.group().unwrap().pitch_controls.len(),3);
        editor.undo();
        assert_eq!(editor.project,before);
        editor.redo();
        assert_eq!(editor.group().unwrap().pitch_controls.len(),3);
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
