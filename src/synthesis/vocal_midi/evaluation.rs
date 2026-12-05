//! Reference-based metrics. No estimated confidence is called accuracy.
use super::VocalTranscription;
use crate::midi::{MidiFile,MidiNote};
use std::{collections::BTreeMap,io::Read,path::Path};

#[derive(Clone,Debug)]
pub struct NoteMetrics{
    pub reference:usize,pub predicted:usize,pub matched:usize,pub matched_offsets:usize,
    pub onset_f1:f64,pub onset_offset_f1:f64,
    pub onset_precision:f64,pub onset_recall:f64,
    pub missed_notes:usize,pub extra_notes:usize,
    pub onset_mae_ms:Option<f64>,pub offset_mae_ms:Option<f64>,
    pub lyric_token_error_rate:Option<f64>,
}
#[derive(Clone,Debug)]
pub struct PitchMetrics{
    pub reference_voiced:usize,pub predicted_voiced:usize,pub paired_voiced:usize,
    pub raw_pitch_accuracy:f64,pub voicing_recall:f64,pub voicing_false_alarm:f64,
    pub raw_chroma_accuracy:f64,pub octave_error_frames:usize,pub octave_error_rate:f64,
    pub overall_accuracy:f64,pub cents_mae:Option<f64>,
}
fn ratio(a:usize,b:usize)->f64{if b==0{0.0}else{a as f64/b as f64}}
fn times(file:&MidiFile,n:&MidiNote)->(f64,f64){
    let origin=file.time.start_time_seconds;
    (file.time.seconds_at(n.onset)-origin,file.time.seconds_at(n.onset+n.duration)-origin)
}
fn single_track(file:&MidiFile)->Result<&[MidiNote],String>{
    let mut tracks=file.tracks.iter().filter(|t|!t.notes.is_empty());
    let first=tracks.next().ok_or("Reference has no notes")?;
    if tracks.next().is_some(){return Err("Use a MIDI reference containing exactly one nonempty melody track".into());}
    Ok(&first.notes)
}
fn tokens(notes:&[MidiNote])->Vec<String>{
    notes.iter().filter_map(|n|n.lyrics.as_deref()).filter(|s|!crate::model::is_sustain_lyric(s)&&!s.starts_with('.'))
        .flat_map(|s|s.split_whitespace()).map(|s|s.trim_matches(|c:char|!c.is_alphanumeric()&&c!='\'').to_lowercase())
        .filter(|s|!s.is_empty()).collect()
}
fn token_error(reference:&[String],predicted:&[String])->Option<f64>{
    if reference.is_empty()||reference.len().saturating_mul(predicted.len())>16_000_000{return None;}
    let mut row:Vec<_>=(0..=predicted.len()).collect();
    for (i,r) in reference.iter().enumerate(){
        let mut diagonal=row[0];row[0]=i+1;
        for (j,p) in predicted.iter().enumerate(){
            let above=row[j+1];
            row[j+1]=(above+1).min(row[j]+1).min(diagonal+usize::from(r!=p));
            diagonal=above;
        }
    }
    Some(ratio(row[predicted.len()],reference.len()))
}
impl VocalTranscription{
    /// One-to-one earliest eligible onset match per pitch (50 ms window).
    /// Offset score is computed on those same pairs, not a second rematching.
    pub fn compare_midi(&self,reference:&MidiFile)->Result<NoteMetrics,String>{self.compare_notes(reference,true)}
    pub(super) fn compare_notes(&self,reference:&MidiFile,lyrics:bool)->Result<NoteMetrics,String>{
        let plain=self.midi_for_export(false);
        // A completely missed melody is a valid zero-recall result, not
        // an evaluation failure. Still reject poly-track predictions.
        let predicted=if plain.tracks.iter().all(|t|t.notes.is_empty()){&[][..]}else{single_track(&plain)?};
        let expected=single_track(reference)?;
        let mut by_pitch:BTreeMap<i32,(Vec<(f64,f64)>,Vec<(f64,f64)>)>=BTreeMap::new();
        for n in expected{by_pitch.entry(n.pitch).or_default().0.push(times(reference,n));}
        for n in predicted{by_pitch.entry(n.pitch).or_default().1.push(times(&plain,n));}
        let(mut matched,mut offsets,mut onset_error,mut offset_error)=(0usize,0usize,0.0,0.0);
        for (_, (mut r,mut p)) in by_pitch{
            r.sort_by(|a,b|a.0.total_cmp(&b.0));p.sort_by(|a,b|a.0.total_cmp(&b.0));
            let(mut i,mut j)=(0,0);
            while i<r.len()&&j<p.len(){
                let delta=p[j].0-r[i].0;
                if delta < -0.050 {j+=1;}
                else if delta>0.050{i+=1;}
                else{
                    matched+=1;onset_error+=delta.abs();
                    let offset=(p[j].1-r[i].1).abs();
                    offset_error+=offset;
                    if offset<=0.050_f64.max(0.2*(r[i].1-r[i].0)){offsets+=1;}
                    i+=1;j+=1;
                }
            }
        }
        let count=expected.len()+predicted.len();
        let mut r=expected.to_vec();r.sort_by_key(|n|n.onset);
        let mut p=predicted.to_vec();p.sort_by_key(|n|n.onset);
        Ok(NoteMetrics{reference:expected.len(),predicted:predicted.len(),matched,matched_offsets:offsets,onset_f1:ratio(2*matched,count),onset_offset_f1:ratio(2*offsets,count),
            onset_precision:ratio(matched,predicted.len()),onset_recall:ratio(matched,expected.len()),
            missed_notes:expected.len()-matched,extra_notes:predicted.len()-matched,
            onset_mae_ms:(matched>0).then(||1000.0*onset_error/matched as f64),
            offset_mae_ms:(matched>0).then(||1000.0*offset_error/matched as f64),
            lyric_token_error_rate:if lyrics{token_error(&tokens(&r),&tokens(&p))}else{None}})
    }
    /// Reference CSV must be on the same zero-origin 10 ms grid as the
    /// exported F0 file. Missing rows are errors, not interpolated.
    pub fn compare_f0_csv(&self,path:&Path)->Result<PitchMetrics,String>{
        if self.pitch_frames.is_empty(){return Err("No estimated F0 to compare".into());}
        let mut data=String::new();
        std::fs::File::open(path).map_err(|e|e.to_string())?.take(8*1024*1024+1).read_to_string(&mut data).map_err(|e|e.to_string())?;
        if data.len()>8*1024*1024{return Err("Reference F0 CSV exceeds 8 MiB".into());}
        let mut lines=data.lines();
        if lines.next().map(|s|s.trim_start_matches('\u{feff}').trim())!=Some("time_seconds,f0_hz,midi_pitch"){return Err("Expected exported F0 CSV header: time_seconds,f0_hz,midi_pitch".into());}
        let mut reference=Vec::new();
        for (i,line) in lines.enumerate(){
            if i>=90_002{return Err("Reference F0 exceeds 15 minutes".into());}
            let fields:Vec<_>=line.split(',').collect();
            if fields.len()!=3{return Err(format!("Invalid F0 CSV row {}",i+2));}
            let time:f64=fields[0].trim().parse().map_err(|_|"Invalid reference timestamp")?;
            if !time.is_finite()||(time-i as f64*0.01).abs()>0.001{return Err("Reference must use a contiguous zero-origin 10 ms grid".into());}
            let hz=fields[1].trim();
            let pitch=if hz.is_empty(){None}else{
                let hz:f64=hz.parse().map_err(|_|"Invalid reference frequency")?;
                if !hz.is_finite()||hz<0.0{return Err("Invalid reference frequency".into());}
                if hz==0.0{None}else{
                    let key=69.0+12.0*(hz/440.0).log2();
                    if !(0.0..=127.0).contains(&key){return Err("Reference pitch outside MIDI range".into());}
                    Some(key as f32)
                }
            };
            reference.push(pitch);
        }
        if reference.len()!=self.pitch_frames.len(){return Err("Reference and estimate must contain the same number of 10 ms frames; align and trim first".into());}
        Ok(pitch_metrics(&reference,&self.pitch_frames))
    }
}
fn pitch_metrics(reference:&[Option<f32>],predicted:&[Option<f32>])->PitchMetrics{
    let(mut r,mut p,mut paired,mut accurate,mut both_silent,mut false_alarm,mut error)=(0,0,0,0,0,0,0.0);
    let(mut chroma,mut octaves)=(0usize,0usize);
    for (&a,&b) in reference.iter().zip(predicted){
        r+=usize::from(a.is_some());p+=usize::from(b.is_some());
        match(a,b){
            (Some(a),Some(b))=>{
                paired+=1;
                let cents=f64::from((a-b).abs())*100.0;
                error+=cents;
                let octave=(cents/1200.0).round();
                let chroma_error=(cents-1200.0*octave).abs();
                if cents<=50.0{accurate+=1;}
                if chroma_error<=50.0{
                    chroma+=1;
                    if octave>=1.0{octaves+=1;}
                }
            },
            (None,None)=>both_silent+=1,
            (None,Some(_))=>false_alarm+=1,
            _=>{}
        }
    }
    PitchMetrics{reference_voiced:r,predicted_voiced:p,paired_voiced:paired,raw_pitch_accuracy:ratio(accurate,r),voicing_recall:ratio(paired,r),
        voicing_false_alarm:ratio(false_alarm,reference.len()-r),overall_accuracy:ratio(accurate+both_silent,reference.len()),
        raw_chroma_accuracy:ratio(chroma,r),octave_error_frames:octaves,octave_error_rate:ratio(octaves,paired),
        cents_mae:(paired>0).then(||error/paired as f64)}
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test]
    fn f0_metrics_count_missed_notes_and_false_voicing(){
        let r=[Some(60.0),Some(60.0),None,None];
        let p=[Some(60.25),None,Some(62.0),None];
        let m=pitch_metrics(&r,&p);
        assert_eq!(m.raw_pitch_accuracy,0.5);assert_eq!(m.voicing_recall,0.5);
        assert_eq!(m.voicing_false_alarm,0.5);assert_eq!(m.overall_accuracy,0.5);
        assert_eq!(m.cents_mae,Some(25.0));
    }
    #[test]
    fn octave_errors_are_distinct_from_wrong_pitch_and_missing_voicing(){
        let r=[Some(60.0),Some(60.0),Some(60.0),Some(60.0),None];
        let p=[Some(72.25),Some(58.0),Some(36.0),None,Some(60.0)];
        let m=pitch_metrics(&r,&p);
        assert_eq!(m.raw_pitch_accuracy,0.0);
        assert_eq!(m.raw_chroma_accuracy,0.5);
        assert_eq!(m.octave_error_frames,2);
        assert_eq!(m.octave_error_rate,2.0/3.0);
        assert_eq!(m.voicing_recall,0.75);
    }
    #[test]
    fn token_error_counts_insertions_deletions_substitutions(){
        let r=["one","two","three"].map(str::to_owned);
        let p=["one","four","three","five"].map(str::to_owned);
        assert_eq!(token_error(&r,&p),Some(2.0/3.0));
    }
    #[test]
    fn note_matching_is_one_to_one(){
        let time=crate::model::TimeAxis::default();
        let note=|a:f64,b:f64,pitch|{let onset=time.position_at(a);MidiNote{onset,duration:time.position_at(b)-onset,pitch,lyrics:None}};
        let file=|notes|MidiFile{time:time.clone(),warnings:vec![],tracks:vec![crate::midi::MidiTrack{name:"test".into(),source_index:0,channel:Some(0),instrument:"Voice".into(),notes}]};
        let r=file(vec![note(0.1,0.3,60),note(0.5,0.7,62)]);
        let p=VocalTranscription::plain(file(vec![note(0.12,0.31,60),note(0.14,0.32,60),note(0.5,0.8,62)]));
        let m=p.compare_midi(&r).unwrap();
        assert_eq!(m.matched,2);assert_eq!(m.matched_offsets,1);
        assert_eq!(m.missed_notes,0);assert_eq!(m.extra_notes,1);
        assert_eq!(m.onset_precision,2.0/3.0);assert_eq!(m.onset_recall,1.0);
        let empty=VocalTranscription::plain(file(vec![]));
        let m0=empty.compare_midi(&r).unwrap();
        assert_eq!(m0.missed_notes,2);
        assert_eq!(m0.onset_recall,0.0);
        assert!((m.onset_f1-0.8).abs()<1e-9);
        assert!((m.onset_offset_f1-0.4).abs()<1e-9);
    }
}
