//! Offline monophonic vocal transcription. No neural runtime required.
use crate::{midi::{MidiFile, MidiNote, MidiTrack}, model::TimeAxis};
use std::{path::Path, sync::atomic::{AtomicBool, Ordering}};
use serde::{Deserialize,Serialize};
pub mod qwen;
mod syllables;
mod expression;
mod timing;
mod evaluation;
mod calibration;
mod adaptive;
mod tempo;
mod lyric_mapping;
mod textgrid;
mod review;
pub use review::{NoteReview,NoteCorrection,RecoveryCandidate,ReviewHistory,SplitCandidate};
pub use calibration::{CalibrationReport,SegmentationSettings};
pub use evaluation::{NoteMetrics,PitchMetrics};
pub use expression::VocalTranscription;

const RATE: usize = 12_000;
const HOP: usize = 120;
const WINDOW: usize = 480;
const MAX_LAG: usize = 218;

#[derive(Clone, Copy, Debug,PartialEq)]
pub struct Options {
    pub bpm: f64,
    pub min_ms: u32,
    pub confidence: f32,
    pub stabilize: bool,
    pub english_syllables: bool,
    pub gap_ms:u32,
    pub adaptive:bool,
}
impl Default for Options {
    fn default() -> Self { Self { bpm: 120.0, min_ms: 80, confidence: 0.8, stabilize: true, english_syllables: false, gap_ms:20, adaptive:false } }
}

#[derive(Clone,Debug,Deserialize,Serialize)]
struct Label { start: f64, end: f64, text: String }

pub fn transcribe(path: &Path, labels: Option<&Path>, options: Options, cancel: &AtomicBool) -> Result<VocalTranscription, String> {
    if !options.bpm.is_finite() || !(30.0..=300.0).contains(&options.bpm)
        || !(30..=500).contains(&options.min_ms)
        || !options.confidence.is_finite() || !(0.5..=0.99).contains(&options.confidence) {
        return Err("Invalid transcription options".into());
    }
    let asset = super::instrumental::load_for_analysis(path)?;
    let audio = &asset.audio;
    if audio.sample_rate() != 48_000 || audio.duration_seconds() > 900.0 {
        return Err("Vocal transcription supports up to 15 minutes of audio per job".into());
    }
    let channels = audio.layout().channels();
    let mono: Vec<f32> = audio.samples().chunks_exact(4 * channels)
        .map(|s| s.iter().sum::<f32>() / s.len() as f32).collect();
    drop(asset);
    let peak = mono.iter().fold(0.0_f32, |a, &x| a.max(x.abs()));
    if peak < 0.00001 { return Err("No audible signal".into()); }
    let mut frames = Vec::with_capacity(mono.len() / HOP);
    // Center the YIN comparison window around each analysis frame.
    let mut padded = vec![0.0; WINDOW / 2];
    padded.extend_from_slice(&mono);
    padded.resize(padded.len() + WINDOW + MAX_LAG, 0.0);
    for offset in (0..mono.len()).step_by(HOP) {
        if cancel.load(Ordering::Relaxed) { return Err("Cancelled".into()); }
        let frame = &padded[offset..offset + WINDOW + MAX_LAG];
        frames.push(pitch(frame, peak, options.confidence));
    }
    finish(path,frames,mono.len() as f64 / RATE as f64,labels,options,cancel,None)
}

pub(super) fn from_f0(path: &Path, hz: Vec<Option<f32>>, duration: f64, labels: Option<&Path>, options: Options, cancel: &AtomicBool) -> Result<MidiFile,String> {
    from_f0_with_onsets(path,hz,duration,labels,options,cancel,None).map(|r|r.midi)
}
pub(super) fn from_f0_with_onsets(path: &Path, hz: Vec<Option<f32>>, duration: f64, labels: Option<&Path>, options: Options, cancel: &AtomicBool, onsets: Option<&[f32]>) -> Result<VocalTranscription,String> {
    if !duration.is_finite() || duration <= 0.0 || duration > 900.0 || hz.len() > 90_002
        || !options.bpm.is_finite() || !(30.0..=300.0).contains(&options.bpm)
        || !(30..=500).contains(&options.min_ms) { return Err("Invalid neural F0 output or options".into()); }
    if onsets.is_some_and(|o|o.len()!=hz.len() || o.iter().any(|x|!x.is_finite() || !(0.0..=1.0).contains(x))) {return Err("Invalid RMVPE onset evidence".into());}
    let frames = hz.into_iter().map(|v| v.and_then(|f| {
        if !f.is_finite() || f <= 0.0 { return None; }
        let key = 69.0 + 12.0 * (f / 440.0).log2();
        (0.0..=127.0).contains(&key).then_some(key)
    })).collect();
    finish(path,frames,duration,labels,options,cancel,onsets)
}

// ROSVOT's tempo is only a representation of absolute note timing.
pub(super) fn from_external_midi(path: &Path, midi: &Path, labels: Option<&Path>, options: Options, duration: f64) -> Result<MidiFile,String> {
    if !options.bpm.is_finite() || !(30.0..=300.0).contains(&options.bpm) || !(30..=500).contains(&options.min_ms)
        || !duration.is_finite() || !(0.0..=900.0).contains(&duration) { return Err("Invalid note transcription options".into()); }
    let source = crate::midi::load(midi)?;
    let mut time = TimeAxis::default();
    time.tempo[0].bpm = options.bpm;
    let mut notes: Vec<MidiNote> = source.tracks.iter().flat_map(|track| track.notes.iter()).filter_map(|note| {
        let start = source.time.seconds_at(note.onset).clamp(0.0,duration);
        let end = source.time.seconds_at(note.onset+note.duration).clamp(0.0,duration);
        if end-start < f64::from(options.min_ms)/1000.0 { return None; }
        let onset = time.position_at(start);
        let duration = time.position_at(end)-onset;
        (duration>0).then_some(MidiNote { onset, duration, pitch:note.pitch, lyrics:note.lyrics.clone() })
    }).collect();
    notes.sort_by_key(|n|(n.onset,n.pitch));
    if notes.is_empty() { return Err("ROSVOT returned no usable notes".into()); }
    if notes.windows(2).any(|w|w[0].onset+w[0].duration>w[1].onset) { return Err("ROSVOT returned overlapping notes; expected a monophonic sequence".into()); }
    let mut warnings = source.warnings;
    if let Some(path) = labels {
        let labels = read_labels(path)?;
        let matched = align_with_boundaries(&mut notes,&time,&labels,options.min_ms);
        if matched<labels.len() { warnings.push(format!("{} timed lyric entries could not be assigned",labels.len()-matched)); }
    }
    let name = path.file_stem().map(|s|s.to_string_lossy().into_owned()).unwrap_or_else(||"Vocal transcription".into());
    Ok(MidiFile { time, warnings, tracks:vec![MidiTrack { name, source_index:0, channel:Some(0), instrument:"Voice".into(), notes }] })
}

fn finish(path: &Path, frames: Vec<Option<f32>>, duration: f64, labels: Option<&Path>, options: Options, cancel: &AtomicBool, onsets: Option<&[f32]>) -> Result<VocalTranscription,String> {
    let labels=labels.map(read_labels).transpose()?;
    let name=path.file_stem().map(|s|s.to_string_lossy().into_owned()).unwrap_or_else(||"Vocal transcription".into());
    let evidence=std::sync::Arc::new(calibration::Evidence{frames,duration,labels,onsets:onsets.map(<[f32]>::to_vec),consonants:None,textgrid:None});
    let mut result=finish_cached(&name,&evidence,options,cancel)?;
    result.analysis=Some(evidence);
    Ok(result)
}

fn finish_cached(name:&str,evidence:&calibration::Evidence,options:Options,cancel:&AtomicBool)->Result<VocalTranscription,String>{
    if !(30..=500).contains(&options.min_ms)||options.gap_ms>40||options.gap_ms%10!=0
        ||!options.bpm.is_finite()||!(30.0..=300.0).contains(&options.bpm){return Err("Invalid segmentation options".into());}
    let duration=evidence.duration;
    let labels=evidence.labels.as_deref();
    let onsets=evidence.onsets.as_deref();
    let frames=evidence.frames.clone();
    if cancel.load(Ordering::Relaxed) { return Err("Cancelled".into()); }
    let mut frames = frames;
    let boundary=options.adaptive.then(||adaptive::Boundaries::new(frames.len(),labels.unwrap_or(&[]),onsets));
    // The neural path already uses observed salience candidates; do not
    // overwrite unsupported neural pitches with a guessed octave.
    if options.stabilize && onsets.is_none() { repair_octaves(&mut frames); }
    // Ignore isolated octave/pitch spikes but preserve unvoiced frames.
    let mut smooth = frames.clone();
    for i in 2..frames.len().saturating_sub(2) {
        if i%1024==0 && cancel.load(Ordering::Relaxed){return Err("Cancelled".into());}
        if frames[i].is_none() { continue; }
        // In adaptive mode do not smooth across a plausible rearticulation
        // or across an actual voicing gap.
        if boundary.as_ref().is_some_and(|b|b.near(i,2)) {continue;}
        let mut values: Vec<f32> = if options.adaptive {
            let mut lo=i;
            while lo>i-2&&frames[lo-1].is_some(){lo-=1;}
            let mut hi=i+1;
            while hi<=i+2&&frames[hi].is_some(){hi+=1;}
            frames[lo..hi].iter().flatten().copied().collect()
        }else{frames[i-2..=i+2].iter().flatten().copied().collect()};
        if values.len() >= 3 {
            values.sort_by(f32::total_cmp);
            smooth[i] = Some(values[values.len()/2]);
        }
    }
    // Bridge only the selected small gap, when surrounding pitches match.
    let mut i = 1;
    while i < smooth.len() {
        if smooth[i].is_some() { i += 1; continue; }
        let start = i;
        while i < smooth.len() && smooth[i].is_none() { i += 1; }
        if i - start <= (options.gap_ms/10) as usize && i < smooth.len()
            && !boundary.as_ref().is_some_and(|b|b.between(start.saturating_sub(1),i.saturating_add(1))) {
            if let (Some(a), Some(b)) = (smooth[start-1], smooth[i]) {
                if (a-b).abs() < 0.75 { smooth[start..i].fill(Some((a+b)*0.5)); }
            }
        }
    }
    let mut time = TimeAxis::default();
    time.tempo[0].bpm = options.bpm;
    let min_frames = options.min_ms.div_ceil(10) as usize;
    let passages=boundary.as_ref().map(|b|adaptive::PassageMap::analyze(&evidence.frames,b,cancel)).transpose()?;
    let mut notes = if let (Some(b),Some(p))=(boundary.as_ref(),passages.as_ref()){
        adaptive::segment_with_passages(&smooth,min_frames,&time,duration,b,p,cancel)?
    } else if options.stabilize {
        stable_segment(&smooth,min_frames,&time,duration)
    } else { segment(&smooth,min_frames,&time,duration) };
    let recovered=if let Some(p)=passages.as_ref(){
        adaptive::recover_local_voiced_labels(&mut notes,&evidence.frames,labels.unwrap_or(&[]),&time,duration,if options.min_ms<=60{None}else{Some(p)},cancel)?
    }else{0};
    if notes.is_empty() { return Err("No stable pitched notes detected; try a lower confidence or minimum duration".into()); }
    let mut warnings = Vec::new();
    if let Some(p)=passages.as_ref(){if p.rapid_seconds()>0.0{warnings.push(format!("Local articulation: approximately {:.1}s rapid/ speech-like, including {:.1}s speech-like; note timing remains evidence-based.",p.rapid_seconds().min(duration),p.speech_seconds().min(duration)));}}
    if recovered>0{warnings.push(format!("{recovered} short voiced lyric intervals recovered as approximate pitch notes; review rap and spoken passages."));}
    if options.adaptive{warnings.push("Adaptive segmentation: minimum duration is a target; evidence-supported notes may be shorter (at least 30 ms). Review rapid passages.".into());}
    let mut syllable_metadata = std::collections::BTreeMap::new();
    if let Some(labels) = labels {
        let matched = if options.stabilize {
            let stats=lyric_mapping::map_local(&mut notes,&time,labels,&evidence.frames,onsets,options.min_ms,passages.as_ref(),cancel)?;
            if stats.splits>0{warnings.push(format!("{} lyric-supported splits of existing pitched notes",stats.splits));}
            if stats.unlabeled>0{warnings.push(format!("{} notes have no reliable lyric assignment; kept as melody only",stats.unlabeled));}
            stats.matched
        }else{
            align_with_boundaries(&mut notes,&time,labels,options.min_ms)
        };
        if options.english_syllables {
            let (split,unresolved,metadata)=syllables::distribute(&mut notes,&time,&labels,&evidence.frames,onsets,options.min_ms);
            syllable_metadata=metadata;
            if split>0 {warnings.push(format!("{split} English words assigned literal phonetic syllables; review voice compatibility."));}
            if unresolved>0 {warnings.push(format!("{unresolved} multi-syllable English words retained as text: insufficient note/onset evidence."));}
        }
        if matched < labels.len() { warnings.push(format!("{} timed lyric entries could not be assigned to distinct notes", labels.len()-matched)); }
    }
    let name=name.to_owned();
    // Preserve the measured contour before segmentation smoothing and gap filling.
    Ok(VocalTranscription { midi:MidiFile { time, warnings, tracks: vec![MidiTrack { name, source_index: 0, channel: Some(0), instrument: "Voice".into(), notes }] }, pitch_frames:evidence.frames.clone(), syllables:syllable_metadata, language:None, vowel_offsets:Default::default(), analysis:None, manual_pitch:Default::default(), options })
}

fn pitch(frame: &[f32], peak: f32, confidence: f32) -> Option<f32> {
    let mean = frame[..WINDOW].iter().sum::<f32>() / WINDOW as f32;
    let rms = (frame[..WINDOW].iter().map(|&x| (x-mean).powi(2)).sum::<f32>() / WINDOW as f32).sqrt();
    if rms < (peak * 0.012).max(0.00001) { return None; }
    let mut d = [0.0_f32; MAX_LAG+1];
    let mut cumulative = 0.0;
    for lag in 1..=MAX_LAG {
        let diff: f32 = frame[..WINDOW].iter().zip(&frame[lag..lag+WINDOW])
            .map(|(&a,&b)| (a-b)*(a-b)).sum();
        cumulative += diff;
        d[lag] = if cumulative > 1e-15 { diff * lag as f32 / cumulative } else { 1.0 };
    }
    let limit = 1.0 - confidence;
    let mut lag = 10; // 55–1200 Hz
    while lag < MAX_LAG && d[lag] > limit { lag += 1; }
    if lag == MAX_LAG { return None; }
    while lag < MAX_LAG && d[lag+1] < d[lag] { lag += 1; }
    let refined = if lag < MAX_LAG {
        let (a,b,c) = (d[lag-1],d[lag],d[lag+1]);
        let denom = a - 2.0*b + c;
        lag as f32 + if denom.abs() > 1e-8 { (0.5*(a-c)/denom).clamp(-0.5,0.5) } else { 0.0 }
    } else { lag as f32 };
    let key = 69.0 + 12.0 * (RATE as f32 / refined / 440.0).log2();
    (0.0..=127.0).contains(&key).then_some(key)
}

// Repair only brief, octave-sized excursions enclosed by matching pitches.
// A sustained octave change or a new phrase is never folded into another octave.
fn repair_octaves(frames: &mut [Option<f32>]) {
    let source=frames.to_vec();
    let mut i=1;
    while i+1<source.len() {
        let (Some(left),Some(v))=(source[i-1],source[i]) else {i+=1;continue};
        let jump=v-left;
        let octave=(jump/12.0).round()*12.0;
        if octave.abs()<12.0 || (jump-octave).abs()>1.0 {i+=1;continue}
        let mut end=i;
        while end<source.len() && end-i<12 && source[end].is_some_and(|x|(x-left-octave).abs()<1.5) {end+=1;}
        if end>i && end-i<=10 && end<source.len() && source[end].is_some_and(|x|(x-left).abs()<1.0)
            && i>=3 && source[i-3..i].iter().all(|x|x.is_some_and(|p|(p-left).abs()<1.2))
            && end+3<=source.len() && source[end..end+3].iter().all(|x|x.is_some_and(|p|(p-left).abs()<1.2)) {
            for p in frames[i..end].iter_mut().flatten(){*p-=octave;}
        }
        i=end.max(i+1);
    }
}
fn median(mut values: Vec<f32>) -> Option<f32> {
    if values.is_empty(){return None;}
    values.sort_by(f32::total_cmp);
    Some((values[(values.len()-1)/2]+values[values.len()/2])*0.5)
}

// Segment each voiced island with a sustained, internally stable pitch change.
// A 160 ms minimum evidence window suppresses oscillatory vibrato boundaries;
// short notes are still kept when separated by a real unvoiced interval.
fn stable_segment(frames:&[Option<f32>], min_frames:usize,time:&TimeAxis,duration:f64)->Vec<MidiNote>{
    let mut notes=Vec::new();
    let mut i=0;
    let hold=min_frames.clamp(16,24);
    let fast_hold=min_frames.clamp(3,16);
    while i<frames.len(){
        if frames[i].is_none(){i+=1;continue;}
        let island=i;
        while i<frames.len() && frames[i].is_some(){i+=1;}
        let end=i;
        let mut start=island;
        while start<end {
            let initial_end=(start+fast_hold).min(end);
            let center=median(frames[start..initial_end].iter().flatten().copied().collect()).unwrap();
            let mut boundary=end;
            let mut j=(start+min_frames).min(end);
            while j+fast_hold<=end {
                // Abrupt, stable transitions are also allowed at the user's
                // shorter note duration, without accepting smooth vibrato.
                let before=frames[j-1].unwrap();
                let after=frames[j].unwrap();
                if (after-before).abs()>=0.8 && (after-center).abs()>=0.85
                    && frames[j.saturating_sub(fast_hold).max(start)..j].iter().all(|v|v.is_some_and(|p|(p-before).abs()<=0.35))
                    && frames[j..j+fast_hold].iter().all(|v|v.is_some_and(|p|(p-after).abs()<=0.35)) {
                    boundary=j;break;
                }
                if j+hold>end { j+=1; continue; }
                let window=&frames[j..j+hold];
                let mut values:Vec<_>=window.iter().flatten().copied().collect();
                values.sort_by(f32::total_cmp);
                let candidate=(values[(values.len()-1)/2]+values[values.len()/2])*0.5;
                let spread=values[values.len()-1]-values[0];
                let direction=(candidate-center).signum();
                if (candidate-center).abs()>=0.85 && spread<=1.1 &&
                    values.iter().filter(|&&p|(p-center)*direction>=0.55).count()*5>=hold*4 {
                    // Refine a slow transition to its halfway crossing without
                    // stealing the previous note's minimum duration.
                    let halfway=(candidate+center)*0.5;
                    let lo=j.saturating_sub(hold/2).max(start+min_frames);
                    boundary=(lo..=j).find(|&k|frames[k].is_some_and(|p|(p-halfway)*direction>=0.0)).unwrap_or(j);
                    break;
                }
                j+=1;
            }
            if boundary-start<min_frames{break;}
            let pitch=median(frames[start..boundary].iter().flatten().copied().collect()).unwrap().round() as i32;
            let onset=time.position_at(start as f64*0.01);
            let finish=time.position_at((boundary as f64*0.01).min(duration));
            if finish>onset{notes.push(MidiNote{onset,duration:finish-onset,pitch,lyrics:None});}
            start=boundary;
        }
    }
    notes
}

fn refine_labeled_notes(notes:&mut [MidiNote], frames:&[Option<f32>], time:&TimeAxis, labels:&[Label], duration:f64){
    let mut cursor=0;
    let mut previous_end=0;
    for note in notes{
        let start=time.seconds_at(note.onset);
        let end=time.seconds_at(note.onset+note.duration);
        let a=((start*100.0).round() as usize).min(frames.len());
        let b=((end*100.0).round() as usize).min(frames.len());
        if b>a {
            if let Some(p)=median(frames[a..b].iter().flatten().copied().collect()){note.pitch=p.round().clamp(0.0,127.0) as i32;}
        }
        while cursor<labels.len() && labels[cursor].end<=start{cursor+=1;}
        if let Some(lyric)=note.lyrics.as_deref().filter(|s|*s!="-"){
            if let Some(label)=labels[cursor..].iter().take_while(|l|l.start<end).filter(|l|l.text.trim()==lyric)
                .max_by(|a,b|(a.end.min(end)-a.start.max(start)).total_cmp(&(b.end.min(end)-b.start.max(start)))) {
                if label.start<start && start-label.start<=0.08 {
                    let new=time.position_at(label.start.max(0.0).min(duration)).max(previous_end);
                    if new<note.onset{note.duration+=note.onset-new;note.onset=new;}
                }
            }
        }
        previous_end=note.onset+note.duration;
    }
}

fn segment(frames: &[Option<f32>], min_frames: usize, time: &TimeAxis, duration: f64) -> Vec<MidiNote> {
    let mut notes = Vec::new();
    let mut i = 0;
    while i < frames.len() {
        let Some(first) = frames[i] else { i += 1; continue; };
        let start = i;
        let mut center = first.round();
        i += 1;
        while i < frames.len() {
            let Some(key) = frames[i] else { break; };
            if (key-center).abs() > 0.9 {
                // Require a sustained change; brief vibrato excursions stay in this note.
                let sustained = frames[i..(i+min_frames.min(5)).min(frames.len())].iter()
                    .all(|v| v.is_some_and(|k| (k-center).abs() > 0.9 && (k-key).abs() < 1.0));
                if sustained { break; }
            }
            if (key-center).abs() < 0.65 { center = center*0.95 + key*0.05; }
            i += 1;
        }
        if i-start < min_frames { continue; }
        let mut values: Vec<f32> = frames[start..i].iter().flatten().copied().collect();
        values.sort_by(f32::total_cmp);
        let pitch = values[values.len()/2].round() as i32;
        let onset = time.position_at(start as f64 * 0.01);
        let end = time.position_at((i as f64 * 0.01).min(duration));
        if end > onset { notes.push(MidiNote { onset, duration: end-onset, pitch, lyrics: None }); }
    }
    notes
}

fn read_labels(path: &Path) -> Result<Vec<Label>, String> {
    use std::io::Read;
    let mut data = Vec::new();
    std::fs::File::open(path).map_err(|e| e.to_string())?.take(4*1024*1024+1)
        .read_to_end(&mut data).map_err(|e| e.to_string())?;
    if data.len() > 4*1024*1024 { return Err("Timed lyrics JSON exceeds 4 MiB".into()); }
    let mut labels: Vec<Label> = serde_json::from_slice(&data).map_err(|e| format!("Invalid timed lyrics JSON: {e}"))?;
    for l in &labels {
        if !l.start.is_finite() || !l.end.is_finite() || l.start < 0.0 || l.end <= l.start
            || l.text.trim().is_empty() || l.text.len() > 4096 {
            return Err("Timed lyrics require positive nonempty intervals and text (up to 4096 bytes)".into());
        }
    }
    labels.sort_by(|a,b| a.start.total_cmp(&b.start));
    if labels.windows(2).any(|w| w[0].end > w[1].start) { return Err("Timed lyric intervals must not overlap".into()); }
    Ok(labels)
}

// Split sustained notes only when two distinct aligned lyric intervals have
// meaningful overlap on opposite sides of the boundary. Do not create notes
// in rests or split a melisma that belongs to a single lyric.
fn align_with_boundaries(notes: &mut Vec<MidiNote>, time: &TimeAxis, labels: &[Label], min_ms: u32) -> usize {
    let min = f64::from(min_ms) / 1000.0;
    let mut output = Vec::with_capacity(notes.len());
    let mut cursor = 0;
    for note in notes.drain(..) {
        let start = time.seconds_at(note.onset);
        let end = time.seconds_at(note.onset + note.duration);
        while cursor < labels.len() && labels[cursor].end <= start { cursor += 1; }
        let mut last = start;
        let mut last_tick = note.onset;
        for j in cursor.saturating_add(1)..labels.len() {
            let left = &labels[j-1];
            let right = &labels[j];
            if right.start >= end { break; }
            let boundary = right.start;
            if boundary-last < min || end-boundary < min { continue; }
            // Large gaps are not evidence of a sung syllable transition.
            if right.start-left.end > 0.12 || left.end.min(boundary)-left.start.max(last) < min*0.5
                || right.end.min(end)-right.start < min*0.5 { continue; }
            let tick = time.position_at(boundary);
            if tick <= last_tick || tick >= note.onset+note.duration { continue; }
            output.push(MidiNote { onset:last_tick, duration:tick-last_tick, pitch:note.pitch, lyrics:None });
            last = boundary;
            last_tick = tick;
        }
        output.push(MidiNote { onset:last_tick, duration:note.onset+note.duration-last_tick, pitch:note.pitch, lyrics:note.lyrics });
    }
    *notes = output;
    align(notes,time,labels)
}

// Attach each syllable to the note with the strongest temporal overlap per note.
// Subsequent contiguous notes in the same syllable use the standard melisma marker.
fn align(notes: &mut [MidiNote], time: &TimeAxis, labels: &[Label]) -> usize {
    let mut cursor = 0;
    let mut seen = std::collections::BTreeSet::new();
    let mut previous = None;
    let mut previous_end = 0.0;
    for note in notes {
        let start = time.seconds_at(note.onset);
        let end = time.seconds_at(note.onset + note.duration);
        while cursor < labels.len() && labels[cursor].end <= start { cursor += 1; }
        let mut best = None;
        let mut overlap = 0.0;
        for j in cursor..labels.len() {
            let l = &labels[j];
            if l.start >= end { break; }
            let amount = end.min(l.end) - start.max(l.start);
            if amount > overlap { overlap = amount; best = Some(j); }
        }
        if let Some(j) = best {
            note.lyrics = Some(if previous == Some(j) && start-previous_end < crate::synthesis::score::FRAME_SECONDS { "-".into() } else { labels[j].text.trim().into() });
            seen.insert(j);
        }
        previous = best;
        previous_end = end;
    }
    seen.len()
}

/// Existing MIDI track import preserves beats; adapt to project seconds first.
pub fn at_project_time(file: &MidiFile, target: &TimeAxis) -> MidiFile {
    let mut result = file.clone();
    for track in &mut result.tracks {
        for note in &mut track.notes {
            let start = target.position_at(target.start_time_seconds + file.time.seconds_at(note.onset));
            let end = target.position_at(target.start_time_seconds + file.time.seconds_at(note.onset+note.duration));
            note.onset = start;
            note.duration = (end-start).max(1);
        }
    }
    result.time = target.clone();
    result
}

pub fn export(file: &MidiFile, path: &Path) -> Result<(), String> {
    use midly::{Format, Header, Timing, Smf, TrackEvent, TrackEventKind, MetaMessage, MidiMessage};
    let track = file.tracks.first().ok_or("No vocal track")?;
    let tick = |blick: i64| (crate::model::beats(blick) * 480.0).round() as u32;
    // Build absolute-time events first: a tempo change may fall inside a
    // sustained note. Never serialize the whole note before the tempo event.
    let mut absolute=Vec::new();
    absolute.push((0u32,0u8,TrackEventKind::Meta(MetaMessage::TrackName(track.name.as_bytes()))));
    for tempo in &file.time.tempo{
        if !tempo.bpm.is_finite()||tempo.bpm<=0.0{return Err("Invalid MIDI tempo".into());}
        let micros=(60_000_000.0/tempo.bpm).round().clamp(1.0,16_777_215.0) as u32;
        absolute.push((tick(tempo.position),1,TrackEventKind::Meta(MetaMessage::Tempo(micros.into()))));
    }
    let mut previous=0;
    for note in &track.notes {
        let start = tick(note.onset).max(previous);
        let end = tick(note.onset+note.duration).max(start+1);
        if let Some(lyric) = &note.lyrics {
            absolute.push((start,3,TrackEventKind::Meta(MetaMessage::Lyric(lyric.as_bytes()))));
        }
        let key = (note.pitch as u8).into();
        absolute.push((start,4,TrackEventKind::Midi { channel: 0.into(), message: MidiMessage::NoteOn { key, vel: 80.into() } }));
        absolute.push((end,2,TrackEventKind::Midi { channel: 0.into(), message: MidiMessage::NoteOff { key, vel: 0.into() } }));
        previous = end;
    }
    absolute.sort_by_key(|e|(e.0,e.1));
    previous=0;
    let mut events=Vec::with_capacity(absolute.len()+1);
    for (at,_,kind) in absolute{
        events.push(TrackEvent{delta:(at-previous).into(),kind});
        previous=at;
    }
    events.push(TrackEvent { delta: 0.into(), kind: TrackEventKind::Meta(MetaMessage::EndOfTrack) });
    let smf = Smf { header: Header::new(Format::SingleTrack, Timing::Metrical(480.into())), tracks: vec![events] };
    smf.save(path).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn corrected_tempo_preserves_seconds_and_cached_segmentation(){
        let cancel=AtomicBool::new(false);
        let hz=vec![Some(440.0);100];
        let mut result=from_f0_with_onsets(Path::new("tempo.wav"),hz,1.0,None,Options::default(),&cancel,None).unwrap();
        let source=result.midi.tracks[0].notes[0].clone();
        let start=result.midi.time.seconds_at(source.onset);
        let end=result.midi.time.seconds_at(source.onset+source.duration);
        assert!(result.set_tempo_markers(&[(0.0,100.0),(0.5,180.0)]).is_ok());
        let note=&result.midi.tracks[0].notes[0];
        assert!((result.midi.time.seconds_at(note.onset)-start).abs()<1e-6);
        assert!((result.midi.time.seconds_at(note.onset+note.duration)-end).abs()<1e-6);
        let resegmented=result.resegment(result.segmentation_settings(),&cancel).unwrap();
        assert_eq!(resegmented.midi.time,result.midi.time);
        assert!(result.set_tempo_markers(&[(0.0,100.0),(0.5,0.0)]).is_err());
        assert!(result.set_tempo_markers(&[(0.0,100.0),(0.7,120.0),(0.6,130.0)]).is_err());
        assert_eq!(result.midi.time,resegmented.midi.time);
    }
    #[test]
    fn midi_export_retains_tempo_events_inside_notes(){
        let mut time=TimeAxis::default();
        let change=time.position_at(0.5);
        time.tempo.push(crate::model::Tempo{position:change,bpm:150.0,extra:Default::default()});
        let file=MidiFile{time:time.clone(),warnings:vec![],tracks:vec![MidiTrack{name:"tempo".into(),source_index:0,channel:Some(0),instrument:"Voice".into(),notes:vec![MidiNote{onset:0,duration:time.position_at(1.0),pitch:60,lyrics:Some("a".into())}]}]};
        let path=std::env::temp_dir().join(format!("rynthv-tempo-{}.mid",uuid::Uuid::new_v4()));
        export(&file,&path).unwrap();
        let loaded=crate::midi::load(&path);
        let _=std::fs::remove_file(&path);
        let loaded=loaded.unwrap();
        assert_eq!(loaded.time.tempo.len(),2);
        assert!((loaded.time.tempo[1].bpm-150.0).abs()<0.01);
        let note=loaded.tracks.iter().flat_map(|t|&t.notes).next().unwrap();
        assert!((loaded.time.seconds_at(note.onset+note.duration)-1.0).abs()<0.003);
    }
    #[test]
    fn octave_repair_preserves_real_leaps() {
        let mut frames=vec![Some(60.0);20];
        frames.extend([Some(72.0);6]);frames.extend([Some(60.0);20]);
        frames.extend([Some(72.0);25]);
        repair_octaves(&mut frames);
        assert!(frames[20..26].iter().all(|p|*p==Some(60.0)));
        assert!(frames[46..].iter().all(|p|*p==Some(72.0)));
    }
    #[test]
    fn vibrato_does_not_create_extra_notes() {
        for period in [14.0,18.0,20.0,24.0,26.0] {
            for phase in [0.0,0.5,1.5,3.0] {
                let frames:Vec<_>=(0..100).map(|i|Some(60.0+1.1*(i as f32*std::f32::consts::TAU/period+phase).sin())).collect();
                let notes=stable_segment(&frames,8,&TimeAxis::default(),1.0);
                assert_eq!(notes.len(),1,"period {period}, phase {phase}");
                assert_eq!(notes[0].pitch,60);
            }
        }
    }
    #[test]
    fn abrupt_short_notes_are_preserved() {
        let mut frames=vec![Some(60.0);8];
        frames.extend([Some(64.0);8]);
        frames.extend([Some(62.0);8]);
        let notes=stable_segment(&frames,8,&TimeAxis::default(),0.24);
        assert_eq!(notes.iter().map(|n|n.pitch).collect::<Vec<_>>(),vec![60,64,62]);
    }
    #[test]
    fn stable_semitone_and_rest_are_preserved() {
        let mut frames=vec![Some(60.0);24];frames.extend([Some(61.0);24]);frames.extend([None;10]);frames.extend([Some(64.0);8]);
        let notes=stable_segment(&frames,8,&TimeAxis::default(),0.66);
        assert_eq!(notes.iter().map(|n|n.pitch).collect::<Vec<_>>(),vec![60,61,64]);
    }
    #[test]
    fn repeated_pitch_is_split_by_distinct_lyrics() {
        let time=TimeAxis::default();
        let mut notes=segment(&[Some(60.0);60],8,&time,0.6);
        let labels=[Label{start:0.0,end:0.3,text:"你".into()},Label{start:0.3,end:0.6,text:"好".into()}];
        assert_eq!(align_with_boundaries(&mut notes,&time,&labels,80),2);
        assert_eq!(notes.len(),2);
        assert_eq!(notes[0].pitch,notes[1].pitch);
        assert_eq!(notes[1].lyrics.as_deref(),Some("好"));
        assert_eq!(notes[0].onset+notes[0].duration,notes[1].onset);
    }
    #[test]
    fn single_lyric_keeps_melisma() {
        let time=TimeAxis::default();
        let mut frames=vec![Some(60.0);30];
        frames.extend([Some(64.0);30]);
        let mut notes=segment(&frames,8,&time,0.6);
        let labels=[Label{start:0.0,end:0.6,text:"あ".into()}];
        assert_eq!(align_with_boundaries(&mut notes,&time,&labels,80),1);
        assert_eq!(notes.len(),2);
        assert_eq!(notes[1].lyrics.as_deref(),Some("-"));
    }
    #[test]
    fn neural_frames_keep_note_timing() {
        let mut f0=vec![Some(440.0);20];
        f0.extend([None;10]);
        f0.extend([Some(523.251);20]);
        let file=from_f0(Path::new("voice.wav"),f0,0.5,None,Options::default(),&AtomicBool::new(false)).unwrap();
        let notes=&file.tracks[0].notes;
        assert_eq!(notes.iter().map(|n|n.pitch).collect::<Vec<_>>(),vec![69,72]);
        assert!((file.time.seconds_at(notes[1].onset)-0.3).abs()<0.001);
    }
    #[test]
    fn tone_and_silence() {
        let wave: Vec<f32> = (0..WINDOW+MAX_LAG).map(|i| (i as f32 * 440.0 * std::f32::consts::TAU / RATE as f32).sin()).collect();
        assert!((pitch(&wave,1.0,0.8).unwrap()-69.0).abs()<0.15);
        assert!(pitch(&vec![0.0;WINDOW+MAX_LAG],1.0,0.8).is_none());
    }
    #[test]
    fn separates_notes_and_ignores_short_glitch() {
        let mut frames = vec![Some(60.0); 20];
        frames[5] = Some(72.0);
        frames.extend([None;10]);
        frames.extend([Some(64.0);20]);
        let time = TimeAxis::default();
        let notes = segment(&frames,8,&time,0.5);
        assert_eq!(notes.iter().map(|n|n.pitch).collect::<Vec<_>>(),vec![60,64]);
        assert!(notes[0].onset+notes[0].duration < notes[1].onset);
    }
    #[test]
    fn melisma_does_not_inherit_across_real_rest() {
        let time=TimeAxis::default();
        let mut notes=segment(&[Some(60.0);20].into_iter().chain([None;5]).chain([Some(64.0);20]).collect::<Vec<_>>(),8,&time,0.45);
        let labels=[Label{start:0.0,end:0.45,text:"love".into()}];
        assert_eq!(align(&mut notes,&time,&labels),1);
        assert_eq!(notes.len(),2);
        assert_eq!(notes[1].lyrics.as_deref(),Some("love"));
    }
    #[test]
    fn midi_roundtrip_lyrics_and_timing() {
        let time = TimeAxis::default();
        let mut notes = segment(&[Some(60.0);20],8,&time,0.2);
        let labels = [Label{start:0.0,end:0.2,text:"歌".into()}];
        assert_eq!(align(&mut notes,&time,&labels),1);
        let file = MidiFile { time, warnings:vec![], tracks:vec![MidiTrack{name:"voice".into(),source_index:0,channel:Some(0),instrument:"Voice".into(),notes}] };
        let path = std::env::temp_dir().join(format!("rynthv-vocal-{}.mid", uuid::Uuid::new_v4()));
        export(&file,&path).unwrap();
        let loaded = crate::midi::load(&path);
        let _ = std::fs::remove_file(path);
        let loaded = loaded.unwrap();
        assert_eq!(loaded.tracks[0].notes[0].lyrics.as_deref(),Some("歌"));
        assert_eq!(loaded.tracks[0].notes[0].pitch,60);
        assert!((loaded.time.seconds_at(loaded.tracks[0].notes[0].duration)-0.2).abs()<0.002);
    }
}
