//! Independent, manually selected recognition regions on a shared song clock.
use super::{Options, Label, VocalTranscription, qwen, read_labels, textgrid};
use crate::{midi::{MidiFile, MidiTrack}, model::{TimeAxis, Tempo, Extra}, synthesis::{audio::{RenderedAudio, save_wav}, instrumental::load_review_pcm}};
use std::{path::Path, sync::atomic::{AtomicBool, Ordering}};

#[derive(Clone, Debug, PartialEq)]
pub struct Region {
    pub start: f64,
    pub end: f64,
    pub bpm: f64,
    pub min_ms: u32,
    pub lyrics: String,
}

/// Per-region neural output stays on its own local frame grid. Never merge
/// these frames into a rounded, global 10 ms grid.
#[derive(Clone, Debug)]
pub struct RegionResult {
    pub midi: MidiFile,
    pub sections: Vec<RegionSection>,
}
#[derive(Clone, Debug)]
pub struct RegionSection {
    pub start: f64,
    pub transcription: Option<VocalTranscription>,
}

pub fn validate(regions: &[Region]) -> Result<(), String> {
    if regions.is_empty() || regions.len() > 64 { return Err("Select 1–64 recognition regions".into()); }
    let mut previous = 0.0;
    for (i, r) in regions.iter().enumerate() {
        if !r.start.is_finite() || !r.end.is_finite() || r.start < previous || r.end-r.start < 0.05 ||
            r.end > 36000.0 || r.end-r.start > 900.0 || !r.bpm.is_finite() ||
            !(30.0..=300.0).contains(&r.bpm) || !(30..=500).contains(&r.min_ms) {
            return Err(format!("Region {}: invalid/overlapping time range, BPM or minimum note duration", i+1));
        }
        previous = r.end;
    }
    Ok(())
}

fn tempo_map(regions: &[Region]) -> TimeAxis {
    let mut time = TimeAxis::default();
    time.tempo[0].bpm = regions[0].bpm;
    for r in &regions[1..] {
        if time.tempo.last().is_some_and(|p| p.bpm == r.bpm) { continue; }
        let position = time.position_at(r.start);
        time.tempo.push(Tempo { position, bpm: r.bpm, extra: Extra::new() });
    }
    time
}

fn crop_labels(labels: &[Label], start: f64, end: f64) -> Vec<Label> {
    // Assign each word once, by its midpoint, and clip at region boundaries.
    labels.iter().filter_map(|l| {
        let middle = (l.start+l.end)*0.5;
        if middle < start || middle >= end { return None; }
        let a=l.start.max(start)-start;
        let b=l.end.min(end)-start;
        (b>a).then(|| Label { start:a, end:b, text:l.text.clone() })
    }).collect()
}

fn map_track(mut track: MidiTrack, source: &TimeAxis, target: &TimeAxis, r: &Region, index: usize) -> MidiTrack {
    track.name = format!("{:02} | {:.2}–{:.2}s | {} BPM", index+1, r.start, r.end, r.bpm);
    track.source_index = index;
    track.notes.retain_mut(|n| {
        let a=(r.start+source.seconds_at(n.onset)).clamp(r.start,r.end);
        let b=(r.start+source.seconds_at(n.onset+n.duration)).clamp(r.start,r.end);
        n.onset=target.position_at(a);
        n.duration=target.position_at(b)-n.onset;
        n.duration>0
    });
    track
}

pub fn transcribe(config: &qwen::Config, path: &Path, labels: Option<&Path>, regions: &[Region],
                  options: Options, cancel: &AtomicBool) -> Result<RegionResult, String> {
    validate(regions)?;
    let audio=load_review_pcm(path,cancel)?;
    let duration=audio.duration_seconds();
    let rate=f64::from(audio.sample_rate());
    let channels=audio.layout().channels();
    let mut regions=regions.to_vec();
    for (i,r) in regions.iter_mut().enumerate() {
        if r.end > duration+0.5/rate { return Err(format!("Region {} ends beyond audio ({duration:.3}s)",i+1)); }
        // Use the actual sample boundaries for all time offsets.
        r.start=(r.start*rate).round()/rate;
        r.end=(r.end*rate).round().min(audio.frames() as f64)/rate;
    }
    validate(&regions)?;
    let labels=labels.map(|p| {
        if textgrid::is_textgrid(p) {
            let grid=textgrid::load(p)?;
            grid.validate_duration(duration)?;
            Ok(grid.labels())
        } else { read_labels(p) }
    }).transpose()?;
    let time=tempo_map(&regions);
    let scratch=qwen::Scratch::new()?;
    let mut tracks=Vec::new();
    let mut sections=Vec::new();
    let mut warnings=Vec::new();
    for (i,r) in regions.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) { return Err("Cancelled".into()); }
        qwen::publish(&format!("Region {}/{}",i+1,regions.len()), &format!("{:.2}–{:.2}s, {} BPM",r.start,r.end,r.bpm));
        let a=(r.start*rate).round() as usize;
        let b=(r.end*rate).round() as usize;
        let pcm=RenderedAudio::new(audio.sample_rate(),0.0,audio.layout(),audio.samples()[a*channels..b*channels].to_vec()).map_err(|e|e.to_string())?;
        let clip=scratch.0.join(format!("region-{i}.wav"));
        save_wav(&clip,&pcm).map_err(|e|e.to_string())?;
        drop(pcm);
        let label_path=scratch.0.join(format!("region-{i}.json"));
        let external=if let Some(labels)=&labels {
            let local=crop_labels(labels,r.start,r.end);
            std::fs::write(&label_path,serde_json::to_vec(&local).map_err(|e|e.to_string())?).map_err(|e|e.to_string())?;
            Some(label_path.as_path())
        } else { None };
        let known=if config.enabled && external.is_none() && !r.lyrics.trim().is_empty() { Some(r.lyrics.trim()) } else { None };
        let mut local=options;
        local.bpm=r.bpm;
        local.min_ms=r.min_ms;
        let result=match qwen::transcribe(config,&clip,external,known,local,cancel) {
            Ok(result)=>Some(result),
            Err(error) if !cancel.load(Ordering::Relaxed) && is_empty_region(&error)=>{
                warnings.push(format!("Region {} ({:.2}–{:.2}s): {error}; kept as an empty track",i+1,r.start,r.end));
                None
            }
            Err(error)=>return Err(format!("Region {} ({:.2}–{:.2}s): {error}",i+1,r.start,r.end)),
        };
        let track=if let Some(result)=&result {
            let file=result.midi_for_export(false);
            warnings.extend(file.warnings.into_iter().map(|w|format!("Region {}: {w}",i+1)));
            let track=file.tracks.into_iter().next().ok_or("Missing vocal track")?;
            map_track(track,&file.time,&time,r,i)
        } else {
            map_track(MidiTrack {name:String::new(),source_index:i,channel:Some(0),instrument:"Voice".into(),notes:vec![]},&time,&time,r,i)
        };
        tracks.push(track);
        sections.push(RegionSection {start:r.start,transcription:result});
        let _=std::fs::remove_file(clip);
        let _=std::fs::remove_file(label_path);
    }
    if cancel.load(Ordering::Relaxed){return Err("Cancelled".into());}
    if tracks.iter().all(|t|t.notes.is_empty()){return Err("No stable pitched notes in any selected region".into());}
    Ok(RegionResult {midi:MidiFile { tracks,time,warnings },sections})
}

fn is_empty_region(error:&str)->bool{
    matches!(error,"No audible signal"|"No stable pitched notes detected; try a lower confidence or minimum duration"|"ROSVOT returned no usable notes")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::midi::MidiNote;
    fn region(start:f64,end:f64,bpm:f64)->Region { Region { start,end,bpm,min_ms:80,lyrics:String::new() } }
    #[test]
    fn tempo_and_absolute_positions_survive_multiple_tracks() {
        let regions=[region(0.0,4.0,120.0),region(6.0,10.0,180.0)];
        validate(&regions).unwrap();
        let time=tempo_map(&regions);
        assert_eq!(time.tempo.len(),2);
        assert!((time.seconds_at(time.tempo[1].position)-6.0).abs()<1e-6);
        let mut local=TimeAxis::default();local.tempo[0].bpm=180.0;
        let track=MidiTrack { name:"voice".into(),source_index:0,channel:Some(0),instrument:"Voice".into(),notes:vec![MidiNote {onset:local.position_at(0.5),duration:local.position_at(1.0)-local.position_at(0.5),pitch:60,lyrics:Some("la".into())}] };
        let a=map_track(track.clone(),&local,&time,&regions[0],0);
        let b=map_track(track,&local,&time,&regions[1],1);
        let file=MidiFile {time,tracks:vec![a,b],warnings:vec![]};
        assert!((file.time.seconds_at(file.tracks[1].notes[0].onset)-6.5).abs()<1e-6);
        let scratch=qwen::Scratch::new().unwrap();
        let p=scratch.0.join("regions.mid");
        super::super::export(&file,&p).unwrap();
        let loaded=crate::midi::load(&p).unwrap();
        let vocals:Vec<_>=loaded.tracks.iter().filter(|t|!t.notes.is_empty()).collect();
        assert_eq!(vocals.len(),2); // Format 1 also has a conductor-only track.
        assert_eq!(loaded.time.tempo.len(),2);
        assert!((loaded.time.seconds_at(vocals[1].notes[0].onset)-6.5).abs()<0.005);
    }
    #[test]
    fn silent_region_does_not_discard_other_regions_and_native_import_keeps_f0(){
        let scratch=qwen::Scratch::new().unwrap();
        let path=scratch.0.join("song.wav");
        let mut samples=vec![0.0_f32;48000*2];
        for i in 0..samples.len(){
            let t=i as f64/48000.0;
            if t<0.5 || t>=1.0 {
                samples[i]=0.4*(std::f64::consts::TAU*440.0*t).sin() as f32;
            }
        }
        let audio=RenderedAudio::new(48000,0.0,crate::synthesis::audio::ChannelLayout::Mono,samples).unwrap();
        save_wav(&path,&audio).unwrap();
        let regions=[region(0.0,0.5,120.0),region(0.5,1.0,150.0),region(1.003,2.0,180.0)];
        let result=transcribe(&qwen::Config::default(),&path,None,&regions,Options::default(),&AtomicBool::new(false)).unwrap();
        assert_eq!(result.midi.tracks.len(),3);
        assert!(result.midi.tracks[1].notes.is_empty());
        assert!(result.sections[1].transcription.is_none());
        assert!(result.midi.warnings.iter().any(|s|s.contains("Region 2")));
        let mut project=crate::model::Project::default();
        project.time.tempo[0].bpm=90.0;
        project.time.start_time_seconds=2.0;
        let before=project.clone();
        let mut editor=crate::editor::Editor::new(project);
        let summary=editor.import_vocal_regions(&result,1.0,false).unwrap();
        assert_eq!(summary.tracks,2);
        assert_eq!(editor.project.time,before.time);
        assert_eq!(editor.project.library.len(),before.library.len()+2);
        assert!(editor.project.library.iter().skip(before.library.len()).all(|g|!g.pitch_controls.is_empty()));
        let reference=&editor.project.tracks.last().unwrap().groups[0];
        assert!(editor.project.time.seconds_at(reference.blick_offset)>=3.0029);
        editor.undo();
        assert_eq!(editor.project,before);
        editor.redo();
        assert_eq!(editor.project.tracks.len(),before.tracks.len()+2);
    }

    #[test]
    fn invalid_regions_and_boundary_lyrics() {
        assert!(validate(&[region(0.0,4.0,120.0),region(3.0,6.0,120.0)]).is_err());
        assert!(validate(&[region(0.0,4.0,f64::NAN)]).is_err());
        let labels=[Label{start:3.8,end:4.4,text:"word".into()}];
        assert!(crop_labels(&labels,0.0,4.0).is_empty());
        assert_eq!(crop_labels(&labels,4.0,8.0)[0].start,0.0);
    }
}
