//! Local, reference-free segmentation. The user's minimum is a target,
//! relaxed only where timed text or acoustic reattack corroborates a stable
//! pitch. Silence is never synthesized and measured F0 is not modified.
use super::{Label,MidiNote,TimeAxis,median};
use std::sync::atomic::{AtomicBool,Ordering};

pub(super) struct Boundaries{flags:Vec<bool>,reattacks:Vec<bool>,lyrics:Vec<bool>}
/// Local articulation regimes, not a semantic rap/genre classifier.
/// 10 ms input; analyse overlapping 1.6 s windows every 200 ms.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub(super) enum Passage{Sustained,Rapid,SpeechLike}
pub(super) struct PassageMap{blocks:Vec<Passage>}
impl PassageMap{
    const STEP:usize=20;
    pub(super) fn analyze(frames:&[Option<f32>],boundary:&Boundaries,cancel:&AtomicBool)->Result<Self,String>{
        let mut blocks=Vec::new();
        for center in (0..frames.len()).step_by(Self::STEP){
            if cancel.load(Ordering::Relaxed){return Err("Cancelled".into());}
            let a=center.saturating_sub(80);let b=(center+80).min(frames.len());
            let n=b-a;
            if n<40{blocks.push(Passage::Sustained);continue;}
            let rate=100.0/n as f64;
            let lyrics=boundary.lyrics[a..b].iter().filter(|&&v|v).count() as f64*rate;
            let attacks=boundary.reattacks[a..b].iter().filter(|&&v|v).count() as f64*rate;
            let voiced=frames[a..b].iter().flatten().count() as f64/n as f64;
            let mut steps=0;let mut motion=0;let mut adjacent=0;
            for k in (a+3)..b.saturating_sub(3){
                if let (Some(x),Some(y))=(frames[k-1],frames[k]){
                    adjacent+=1;
                    if (x-y).abs()>=0.35{motion+=1;}
                    if (x-y).abs()>=0.9
                        &&plateau(&frames[k-3..k],0.45).is_some()
                        &&plateau(&frames[k..k+3],0.45).is_some(){steps+=1;}
                }
            }
            let step_rate=steps as f64*rate;
            let rough=motion as f64/adjacent.max(1) as f64;
            // Require independent acoustic evidence before shortening notes.
            // A dense text string alone cannot turn a sustained note into rap.
            let dense=lyrics>=4.0&&(attacks>=1.5||step_rate>=2.5||(rough>=0.20&&voiced>=0.30));
            let fast=dense||step_rate>=4.0;
            blocks.push(if dense&&rough>=0.20&&voiced>=0.30&&step_rate<3.0{Passage::SpeechLike}
                else if fast{Passage::Rapid}else{Passage::Sustained});
        }
        // Reject isolated one-block classifications; no forced note cuts.
        let raw=blocks.clone();
        for i in 0..raw.len(){
            if raw[i]!=Passage::Sustained
                && !i.checked_sub(1).is_some_and(|j|raw[j]!=Passage::Sustained)
                && !raw.get(i+1).is_some_and(|p|*p!=Passage::Sustained){blocks[i]=Passage::Sustained;}
        }
        Ok(Self{blocks})
    }
    pub(super) fn at(&self,i:usize)->Passage{
        self.blocks.get(i/Self::STEP).copied().unwrap_or(Passage::Sustained)
    }
    pub(super) fn target(&self,i:usize,base:usize)->usize{
        match self.at(i){Passage::Sustained=>base,Passage::Rapid=>base.min(6),Passage::SpeechLike=>base.min(5)}
    }
    pub(super) fn rapid_seconds(&self)->f64{
        self.blocks.iter().filter(|&&p|p!=Passage::Sustained).count() as f64*0.2
    }
    pub(super) fn speech_seconds(&self)->f64{
        self.blocks.iter().filter(|&&p|p==Passage::SpeechLike).count() as f64*0.2
    }
}
impl Boundaries{
    pub(super) fn new(count:usize,labels:&[Label],onsets:Option<&[f32]>)->Self{
        let mut flags=vec![false;count];
        let mut reattacks=vec![false;count];
        let mut lyrics=vec![false;count];
        for label in labels{
            if label.end-label.start>=0.03{
                let i=(label.start*100.0).round() as usize;
                if let Some(flag)=flags.get_mut(i){*flag=true;lyrics[i]=true;}
            }
        }
        if let Some(onsets)=onsets{
            // Keep only a local peak, not every sample of a broad onset
            // cluster. The refractory window is 30 ms.
            let mut i=0;
            while i<onsets.len().min(count){
                if onsets[i]<0.65{i+=1;continue;}
                let end=(i+4).min(onsets.len()).min(count);
                let peak=(i..end).max_by(|&a,&b|onsets[a].total_cmp(&onsets[b])).unwrap();
                flags[peak]=true;
                // A stricter threshold for splitting same-pitch notes.
                // Only acoustic peaks, not word boundaries, qualify.
                if onsets[peak]>=0.85{reattacks[peak]=true;}
                i=peak+4;
            }
        }
        Self{flags,reattacks,lyrics}
    }
    pub(super) fn between(&self,a:usize,b:usize)->bool{
        if a>=self.flags.len()||a>b{return false;}
        self.flags[a..=b.min(self.flags.len()-1)].iter().any(|x|*x)
    }
    pub(super) fn near(&self,i:usize,radius:usize)->bool{
        self.between(i.saturating_sub(radius),i.saturating_add(radius))
    }
}

fn plateau(frames:&[Option<f32>],max_spread:f32)->Option<f32>{
    if frames.len()<3||frames.iter().any(Option::is_none){return None;}
    let mut lo=f32::INFINITY;let mut hi=f32::NEG_INFINITY;
    for p in frames.iter().flatten(){lo=lo.min(*p);hi=hi.max(*p);}
    if hi-lo>max_spread{return None;}
    median(frames.iter().flatten().copied().collect())
}

// Prefer a stable pitch core over a median dominated by an expressive
// scoop or release. This only affects note pitch, never the measured F0.
fn note_center(frames:&[Option<f32>])->f32{
    let base=median(frames.iter().flatten().copied().collect()).unwrap();
    if frames.len()<12{return base;}
    let mut best=(0usize,base);
    let mut i=0;
    while i+8<=frames.len(){
        let Some(center)=plateau(&frames[i..i+8],0.55)else{i+=1;continue;};
        let mut end=i+8;
        while end<frames.len()&&frames[end].is_some_and(|p|(p-center).abs()<=0.35){end+=1;}
        if end-i>best.0{best=(end-i,center);}
        i=end;
    }
    // Require a substantial core; do not quantize wide vibrato according
    // to a brief turning point or a passing portamento pitch.
    if best.0>=12&&best.0*2>=frames.len()&&(best.1-base).abs()<=2.0{best.1}else{base}
}

// A returning excursion is a stronger indication of vibrato/ornament
// than a new note when it has no matching acoustic or lyric attack.
// A sustained destination (or any corroborated boundary) still splits.
fn returning_excursion(frames:&[Option<f32>],j:usize,end:usize,center:f32,candidate:f32,boundary:&Boundaries)->bool{
    if (candidate-center).abs()>2.5||boundary.near(j,3){return false;}
    let look=(j+36).min(end);
    let direction=(candidate-center).signum();
    let mut departed=false;
    let mut back=0;
    // Reject a stepped return; distinct legato notes can share a vowel.
    // Only a smooth excursion qualifies for expression preservation.
    let mut previous=frames[j.saturating_sub(1)];
    for k in j..look{
        if boundary.near(k,1){return false;}
        let Some(p)=frames[k]else{return false;};
        if previous.is_some_and(|last|(p-last).abs()>0.60){return false;}
        previous=Some(p);
        if (p-center)*direction>=0.75{departed=true;}
        if departed&&(p-center).abs()<=0.40{back+=1;if back>=3{return true;}}
        else{back=0;}
    }
    false
}

/// Similar sustained-pitch rule to the conservative baseline, with an
/// evidence-supported fast path. A minimum note duration is never relaxed
/// solely because the audio contains fast vibrato.
pub(super) fn segment(frames:&[Option<f32>],target:usize,time:&TimeAxis,duration:f64,boundary:&Boundaries,cancel:&AtomicBool)->Result<Vec<MidiNote>,String>{
    let passages=PassageMap::analyze(frames,boundary,cancel)?;
    segment_with_passages(frames,target,time,duration,boundary,&passages,cancel)
}
pub(super) fn segment_with_passages(frames:&[Option<f32>],target:usize,time:&TimeAxis,duration:f64,boundary:&Boundaries,passages:&PassageMap,cancel:&AtomicBool)->Result<Vec<MidiNote>,String>{
    let base=target.max(3);
    let mut notes=Vec::new();
    let mut i=0;
    while i<frames.len(){
        if cancel.load(Ordering::Relaxed){return Err("Cancelled".into());}
        if frames[i].is_none(){i+=1;continue;}
        let island=i;
        while i<frames.len()&&frames[i].is_some(){i+=1;}
        let end=i;
        let mut start=island;
        let mut supported=boundary.near(start,2);
        while start<end{
            let target=passages.target(start,base);
            let short=target.div_ceil(2).clamp(3,8).min(target);
            let fast=target.clamp(3,16);
            let slow=target.clamp(16,24);
            let initial=(start+if supported{short}else{fast}).min(end);
            let center=median(frames[start..initial].iter().flatten().copied().collect()).unwrap();
            let mut cut=end;
            let mut cut_supported=false;
            let mut cut_required=short;
            // The beginning of a long note may be in a sustained region,
            // while a later candidate boundary is already in a rapid one.
            // Scan all possible three-frame boundaries and evaluate the
            // local window at the boundary, not only at the note start.
            let mut j=start+3;
            while j+3<=end{
                let edge_target=passages.target(j,base);
                let edge_short=edge_target.div_ceil(2).clamp(3,8).min(short);
                if j%1024==0&&cancel.load(Ordering::Relaxed){return Err("Cancelled".into());}
                // Same-pitch rearticulation: an isolated strong acoustic
                // attack with two stable voiced plateaus. Require full
                // target duration on each side, never split vibrato solely
                // on pitch motion or an ASR timestamp.
                if j>=start+target&&j+target<=end&&boundary.reattacks[j]{
                    if let (Some(a),Some(b))=(plateau(&frames[j-target..j],0.65),plateau(&frames[j..j+target],0.65)){
                        if (a-b).abs()<=0.45&&a.round()==b.round(){cut=j;cut_supported=true;break;}
                    }
                }
                // Fast synthetic-vocal rearticulation needs both a lyric
                // onset and an acoustic attack. No split on ASR alone.
                if j>=start+edge_short&&j+edge_short<=end&&boundary.reattacks[j]
                    &&boundary.lyrics[j.saturating_sub(3)..=(j+3).min(boundary.lyrics.len()-1)].iter().any(|v|*v){
                    if let (Some(a),Some(b))=(plateau(&frames[j-edge_short..j],0.75),plateau(&frames[j..j+edge_short],0.75)){
                        if (a-b).abs()<=0.5&&a.round()==b.round(){cut=j;cut_supported=true;cut_required=edge_short;break;}
                    }
                }
                let attack=boundary.near(j,2);
                if attack&&j-start>=edge_short&&j+edge_short<=end{
                    let a=plateau(&frames[j-edge_short..j],0.55);
                    let b=plateau(&frames[j..j+edge_short],0.55);
                    if let (Some(a),Some(b))=(a,b){
                        if (a-b).abs()>=0.85{
                            cut=j;cut_supported=true;cut_required=edge_short;break;
                        }
                    }
                }
                // Fast mode: retain abrupt 30–60 ms stable steps even if ASR
                // misses a syllable. Smooth vibrato cannot satisfy this step.
                if (target<=6||passages.at(j)!=Passage::Sustained)&&j>=start+edge_short&&j+edge_short<=end {
                    if let (Some(a),Some(b))=(plateau(&frames[j-edge_short..j],0.45),plateau(&frames[j..j+edge_short],0.45)){
                        if (a-b).abs()>=1.0&&(frames[j].unwrap()-frames[j-1].unwrap()).abs()>=0.9{
                            cut=j;cut_supported=true;cut_required=edge_short;break;
                        }
                    }
                }
                if j-start<target&&!(supported&&j-start>=short){j+=1;continue;}
                // Ordinary sharp changes do not require a lyric boundary.
                if j+fast<=end && j>=start+fast{
                    let a=plateau(&frames[j-fast..j],0.70);
                    let b=plateau(&frames[j..j+fast],0.70);
                    if let (Some(a),Some(b))=(a,b){
                        if (frames[j].unwrap()-frames[j-1].unwrap()).abs()>=0.8&&(b-a).abs()>=0.85{
                            cut=j;break;
                        }
                    }
                }
                if j+slow<=end{
                    let mut values:Vec<_>=frames[j..j+slow].iter().flatten().copied().collect();
                    values.sort_by(f32::total_cmp);
                    let candidate=(values[(values.len()-1)/2]+values[values.len()/2])*0.5;
                    let direction=(candidate-center).signum();
                    if (candidate-center).abs()>=0.85&&values[values.len()-1]-values[0]<=1.1
                        &&values.iter().filter(|&&p|(p-center)*direction>=0.55).count()*5>=slow*4{
                        if returning_excursion(frames,j,end,center,candidate,boundary){j+=1;continue;}
                        let halfway=(candidate+center)*0.5;
                        let lo=j.saturating_sub(slow/2).max(start+if supported{short}else{target});
                        cut=(lo..=j).find(|&k|frames[k].is_some_and(|p|(p-halfway)*direction>=0.0)).unwrap_or(j);
                        break;
                    }
                }
                j+=1;
            }
            let length=cut-start;
            let short_supported=(supported||cut_supported)&&length>=cut_required
                &&plateau(&frames[start..cut],0.8).is_some();
            if length>=target||short_supported{
                let pitch=note_center(&frames[start..cut]).round().clamp(0.0,127.0) as i32;
                let onset=time.position_at(start as f64*0.01);
                let finish=time.position_at((cut as f64*0.01).min(duration));
                if finish>onset{notes.push(MidiNote{onset,duration:finish-onset,pitch,lyrics:None});}
            }
            start=cut;
            supported=cut_supported||boundary.near(start,2);
        }
    }
    Ok(notes)
}

/// Recover only short, otherwise-unrepresented voiced lyric intervals.
/// Never synthesize a MIDI pitch for fully unvoiced speech or a rest.
pub(super) fn recover_voiced_labels(notes:&mut Vec<MidiNote>,frames:&[Option<f32>],labels:&[Label],time:&TimeAxis,duration:f64,cancel:&AtomicBool)->Result<usize,String>{
    recover_local_voiced_labels(notes,frames,labels,time,duration,None,cancel)
}
pub(super) fn recover_local_voiced_labels(notes:&mut Vec<MidiNote>,frames:&[Option<f32>],labels:&[Label],time:&TimeAxis,duration:f64,passages:Option<&PassageMap>,cancel:&AtomicBool)->Result<usize,String>{
    let mut added=Vec::new();
    for label in labels{
        if cancel.load(Ordering::Relaxed){return Err("Cancelled".into());}
        if label.end-label.start<0.03||label.end-label.start>0.25{continue;}
        let a=((label.start*100.0).ceil() as usize).min(frames.len());
        let b=((label.end*100.0).floor() as usize).min(frames.len());
        if b<a+3{continue;}
        if passages.is_some_and(|p|p.at(a+(b-a)/2)==Passage::Sustained){continue;}
        let mut best=(a,a);let mut i=a;
        while i<b{
            if frames[i].is_none(){i+=1;continue;}
            let start=i;while i<b&&frames[i].is_some(){i+=1;}
            if i-start>best.1-best.0{best=(start,i);}
        }
        if best.1-best.0<3||(best.1-best.0)*5<(b-a)*3{continue;}
        let mut values:Vec<_>=frames[best.0..best.1].iter().flatten().copied().collect();
        values.sort_by(f32::total_cmp);
        let center=values[values.len()/2];
        if values[values.len()*4/5]-values[values.len()/5]>2.5{continue;}
        let start=time.position_at(best.0 as f64*0.01);
        let end=time.position_at((best.1 as f64*0.01).min(duration));
        if end<=start{continue;}
        let overlap=|n:&MidiNote|n.onset<end&&n.onset+n.duration>start;
        let at=notes.partition_point(|n|n.onset+n.duration<=start);
        if notes.get(at).is_some_and(overlap)||added.iter().any(overlap){continue;}
        added.push(MidiNote{onset:start,duration:end-start,pitch:center.round().clamp(0.0,127.0) as i32,lyrics:None});
    }
    let count=added.len();notes.extend(added);notes.sort_by_key(|n|n.onset);Ok(count)
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]
    fn passage_map_distinguishes_rapid_steps_from_sustained_vibrato(){
        let mut frames:Vec<_>=(0..300).map(|i|Some(60.0+0.5*(i as f32*std::f32::consts::TAU/20.0).sin())).collect();
        frames.extend((0..300).map(|i|Some(if (i/5)%2==0{62.0}else{64.0})));
        let boundary=Boundaries::new(frames.len(),&[],None);
        let map=PassageMap::analyze(&frames,&boundary,&AtomicBool::new(false)).unwrap();
        assert_eq!(map.at(140),Passage::Sustained);
        assert_eq!(map.at(440),Passage::Rapid);
        assert_eq!(map.target(140,12),12);
        assert_eq!(map.target(440,12),6);
        let notes=segment(&frames,12,&TimeAxis::default(),6.0,&boundary,&AtomicBool::new(false)).unwrap();
        // Preserve the long vibrato note and every 50 ms step, including
        // the very first transition from a sustained to a rapid region.
        let time=TimeAxis::default();
        assert_eq!(notes.len(),61,"unexpected segmentation: {notes:?}");
        assert_eq!(notes[0].pitch,60);
        assert!((time.seconds_at(notes[0].onset+notes[0].duration)-3.0).abs()<1e-6);
        for (i,n) in notes[1..].iter().enumerate(){
            assert_eq!(n.pitch,if i%2==0{62}else{64});
            assert!((time.seconds_at(n.onset)-(3.0+i as f64*0.05)).abs()<1e-6);
            assert!((time.seconds_at(n.onset+n.duration)-time.seconds_at(n.onset)-0.05).abs()<1e-6);
        }
    }
    #[test]
    fn speech_like_voicing_uses_local_short_threshold_without_filling_rests(){
        // Smooth but strongly inflected measured pitch, with dense labels.
        // No discrete semitone steps and no synthetic pitch in the rests.
        let frames:Vec<_>=(0..300).map(|i|if i%20<4{None}else{Some(60.0+(i%20) as f32*0.42)}).collect();
        let labels:Vec<_>=(0..20).map(|i|Label{start:i as f64*0.15,end:i as f64*0.15+0.12,text:"a".into()}).collect();
        let boundary=Boundaries::new(frames.len(),&labels,None);
        let cancel=AtomicBool::new(false);
        let map=PassageMap::analyze(&frames,&boundary,&cancel).unwrap();
        assert_eq!(map.at(140),Passage::SpeechLike);
        assert_eq!(map.target(140,12),5);
        let time=TimeAxis::default();
        let notes=segment_with_passages(&frames,12,&time,3.0,&boundary,&map,&cancel).unwrap();
        assert!(!notes.is_empty());
        for note in notes{
            let a=(time.seconds_at(note.onset)*100.0).round() as usize;
            let b=(time.seconds_at(note.onset+note.duration)*100.0).round() as usize;
            assert!(frames[a..b].iter().all(Option::is_some));
        }
    }
    #[test]
    fn dense_text_without_acoustic_evidence_does_not_trigger_rapid_mode(){
        let frames=vec![Some(60.0);300];
        let labels:Vec<_>=(0..20).map(|i|Label{start:i as f64*0.12,end:i as f64*0.12+0.1,text:"a".into()}).collect();
        let boundary=Boundaries::new(frames.len(),&labels,None);
        let map=PassageMap::analyze(&frames,&boundary,&AtomicBool::new(false)).unwrap();
        assert_eq!(map.rapid_seconds(),0.0);
    }
    #[test]
    fn voiced_label_recovery_preserves_silence_and_existing_notes(){
        let time=TimeAxis::default();
        let frames=vec![Some(60.0),Some(60.4),Some(60.7),Some(61.1),None,None,None,None];
        let labels=[Label{start:0.0,end:0.04,text:"a".into()},Label{start:0.04,end:0.08,text:"b".into()}];
        let mut notes=vec![];
        let cancel=AtomicBool::new(false);
        assert_eq!(recover_voiced_labels(&mut notes,&frames,&labels,&time,0.08,&cancel).unwrap(),1);
        assert_eq!(notes.len(),1);
        assert_eq!(recover_voiced_labels(&mut notes,&frames,&labels,&time,0.08,&cancel).unwrap(),0);
        assert!(time.seconds_at(notes[0].onset+notes[0].duration)<=0.040001);
    }
    #[test]
    fn fast_profile_retains_short_stepped_notes_and_same_key_attacks(){
        let mut f=vec![Some(60.0);4];
        f.extend([Some(62.0);4]);f.extend([Some(64.0);4]);f.extend([Some(64.0);4]);
        let labels=[Label{start:0.12,end:0.16,text:"a".into()}];
        let mut onsets=vec![0.0;f.len()];onsets[12]=1.0;
        let b=Boundaries::new(f.len(),&labels,Some(&onsets));
        let notes=segment(&f,6,&TimeAxis::default(),0.16,&b,&AtomicBool::new(false)).unwrap();
        assert_eq!(notes.iter().map(|n|n.pitch).collect::<Vec<_>>(),vec![60,62,64,64]);
    }
    #[test]
    fn stable_core_resists_long_scoop_and_release(){
        let mut f=(0..10).map(|i|Some(58.0+i as f32*0.2)).collect::<Vec<_>>();
        f.extend([Some(60.0);24]);
        f.extend((0..10).map(|i|Some(60.0-i as f32*0.2)));
        assert_eq!(note_center(&f).round(),60.0);
    }
    #[test]
    fn returning_excursion_guard_respects_attacks_and_sustained_destination(){
        let mut f=vec![Some(60.0);20];
        f.extend((0..6).map(|i|Some(60.0+i as f32*0.2)));
        f.extend([Some(61.0);16]);
        f.extend((0..6).map(|i|Some(61.0-i as f32*0.2)));
        f.extend([Some(60.0);20]);
        let b=Boundaries::new(f.len(),&[],None);
        assert!(returning_excursion(&f,25,f.len(),60.0,61.0,&b));
        let mut onset=vec![0.0;f.len()];onset[25]=0.9;
        let b=Boundaries::new(f.len(),&[],Some(&onset));
        assert!(!returning_excursion(&f,25,f.len(),60.0,61.0,&b));
        let mut stepped=f.clone();
        stepped[42..].fill(Some(60.0));
        let b=Boundaries::new(stepped.len(),&[],None);
        assert!(!returning_excursion(&stepped,25,stepped.len(),60.0,61.0,&b));
        f[42..].fill(Some(61.0));
        let b=Boundaries::new(f.len(),&[],None);
        assert!(!returning_excursion(&f,25,f.len(),60.0,61.0,&b));
    }
    #[test]
    fn short_plateaus_require_evidence(){
        let mut f=vec![Some(60.0);20];f.extend([None;5]);f.extend([Some(64.0);4]);f.extend([None;5]);
        let cancel=AtomicBool::new(false);let time=TimeAxis::default();
        let bare=Boundaries::new(f.len(),&[],None);
        assert_eq!(segment(&f,8,&time,0.34,&bare,&cancel).unwrap().len(),1);
        let labels=[Label{start:0.25,end:0.29,text:"a".into()}];
        let supported=Boundaries::new(f.len(),&labels,None);
        assert_eq!(segment(&f,8,&time,0.34,&supported,&cancel).unwrap().iter().map(|n|n.pitch).collect::<Vec<_>>(),vec![60,64]);
    }
    #[test]
    fn fast_connected_notes_and_rests(){
        let mut f=vec![Some(60.0);12];f.extend([Some(64.0);4]);f.extend([Some(62.0);12]);f.extend([None;6]);f.extend([Some(67.0);12]);
        let mut onset=vec![0.0;f.len()];onset[12]=0.9;onset[16]=0.9;
        let b=Boundaries::new(f.len(),&[],Some(&onset));
        let notes=segment(&f,8,&TimeAxis::default(),0.46,&b,&AtomicBool::new(false)).unwrap();
        assert_eq!(notes.iter().map(|n|n.pitch).collect::<Vec<_>>(),vec![60,64,62,67]);
        assert!(notes[2].onset+notes[2].duration<notes[3].onset);
    }
    #[test]
    fn boundaries_block_bridging_but_do_not_spread_across_audio(){
        let b=Boundaries::new(100,&[Label{start:0.25,end:0.4,text:"a".into()}],None);
        assert!(b.between(24,27));assert!(!b.between(30,40));assert!(!b.between(100,200));
    }
    #[test]
    fn same_pitch_reattack_requires_strong_acoustic_evidence(){
        let f=vec![Some(60.0);60];
        let t=TimeAxis::default();let c=AtomicBool::new(false);
        let mut onset=vec![0.0;60];onset[30]=0.92;
        let b=Boundaries::new(f.len(),&[],Some(&onset));
        let notes=segment(&f,8,&t,0.6,&b,&c).unwrap();
        assert_eq!(notes.len(),2);
        assert_eq!(notes[0].pitch,notes[1].pitch);
        assert_eq!(notes[0].onset+notes[0].duration,notes[1].onset);
        onset[30]=0.7;
        assert_eq!(segment(&f,8,&t,0.6,&Boundaries::new(f.len(),&[],Some(&onset)),&c).unwrap().len(),1);
        let label=[Label{start:0.30,end:0.60,text:"a".into()}];
        assert_eq!(segment(&f,8,&t,0.6,&Boundaries::new(f.len(),&label,None),&c).unwrap().len(),1);
    }
    #[test]
    fn vibrato_without_attack_stays_one_note(){
        let f:Vec<_>=(0..100).map(|i|Some(60.0+1.1*(i as f32*std::f32::consts::TAU/20.0).sin())).collect();
        let b=Boundaries::new(f.len(),&[],None);
        let notes=segment(&f,8,&TimeAxis::default(),1.0,&b,&AtomicBool::new(false)).unwrap();
        assert_eq!(notes.len(),1);
        assert_eq!(notes[0].pitch,60);
    }
}
