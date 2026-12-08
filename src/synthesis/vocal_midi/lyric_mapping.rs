//! Time-constrained monotone lyric-to-note matching.
//! Independent implementation inspired by Vocal2Midi lyric_mapping.py.
//! Sparse weighted increasing matching (Fenwick prefix maxima) avoids an
//! O(notes * lyrics) dense matrix. Never use text as evidence of pitch.
use super::{Label,MidiNote,TimeAxis};
use std::sync::atomic::{AtomicBool,Ordering};

const MAX_EDGES:usize=1_000_000;
const EPS:f64=1e-7;

#[derive(Clone,Copy,Debug)]
struct Candidate{
    note:usize,
    tick:i64,
    start:f64,
    end:f64,
    split:bool,
}
#[derive(Clone,Copy,Default)]
struct Best{score:f64,edge:Option<usize>}
#[derive(Clone,Copy)]
struct Edge{label:usize,candidate:usize,previous:Option<usize>}

#[derive(Default,Debug)]
pub(super) struct Stats{
    pub matched:usize,
    pub splits:usize,
    pub unlabeled:usize,
}
fn overlap(a:f64,b:f64,l:&Label)->f64{(b.min(l.end)-a.max(l.start)).max(0.0)}
fn bounds(n:&MidiNote,time:&TimeAxis)->(f64,f64){
    (time.seconds_at(n.onset),time.seconds_at(n.onset+n.duration))
}
fn voiced_cut(frames:&[Option<f32>],at:f64,pitch:i32)->bool{
    let k=((at*100.0-1e-6).ceil().max(0.0) as usize).min(frames.len());
    let supported=|v:&[Option<f32>]|v.iter().filter(|v|v.is_some_and(|p|(p-pitch as f32).abs()<=2.0)).count()>=2;
    // Disjoint windows: the same voiced frame cannot justify both sides.
    supported(&frames[k.saturating_sub(5)..k])&&supported(&frames[k..k.saturating_add(5).min(frames.len())])
}
fn candidates(notes:&[MidiNote],time:&TimeAxis,labels:&[Label],frames:&[Option<f32>],onsets:Option<&[f32]>,base_min:f64,passages:Option<&super::adaptive::PassageMap>,cancel:&AtomicBool)->Result<Vec<Candidate>,String>{
    let mut result=Vec::with_capacity(notes.len());
    let mut cursor=0;
    for (i,n) in notes.iter().enumerate(){
        if i%128==0&&cancel.load(Ordering::Relaxed){return Err("Cancelled".into());}
        let (a,b)=bounds(n,time);
        result.push(Candidate{note:i,tick:n.onset,start:a,end:b,split:false});
        while cursor<labels.len()&&labels[cursor].end<=a{cursor+=1;}
        let mut previous_cut=a;
        for j in cursor.saturating_add(1)..labels.len(){
            let left=&labels[j-1];let right=&labels[j];
            if right.start>=b{break;}
            let target=right.start;
            let min=if passages.is_some_and(|p|p.at((target*100.0).round() as usize)!=super::adaptive::Passage::Sustained){base_min.min(0.03)}else{base_min};
            if right.start-left.end>0.12||target-previous_cut<min-EPS||b-target<min-EPS
                ||overlap(previous_cut,target,left)<min*0.5-EPS
                ||overlap(target,b,right)<min*0.5-EPS{continue;}
            // Only split a region with actual measured voicing on both
            // sides. A missing label or an unvoiced breath cannot create
            // another sung note. Prefer a nearby observed reattack.
            let mut cut=target;
            if let Some(onsets)=onsets{
                let lo=((target-0.04).max(previous_cut+min)*100.0).ceil().max(0.0) as usize;
                let hi=((target+0.04).min(b-min)*100.0).floor().max(0.0) as usize;
                if lo<=hi&&lo<onsets.len(){
                    if let Some(k)=(lo..=hi.min(onsets.len()-1)).filter(|&k|onsets[k]>=0.60&&voiced_cut(frames,k as f64*0.01,n.pitch))
                        .max_by(|&x,&y|{
                            let score=|k:usize|onsets[k] as f64-0.8*(k as f64*0.01-target).abs();
                            score(x).total_cmp(&score(y))
                        }){cut=k as f64*0.01;}
                }
            }
            if !voiced_cut(frames,cut,n.pitch){continue;}
            let tick=time.position_at(cut);
            let cut=time.seconds_at(tick);
            if cut-previous_cut<min-EPS||b-cut<min-EPS||tick<=n.onset||tick>=n.onset+n.duration{continue;}
            result.push(Candidate{note:i,tick,start:cut,end:b,split:true});
            previous_cut=cut;
        }
    }
    Ok(result)
}

// Edges must overlap in actual time, and the lyric onset must be close to
// the proposed note start. Do not attach a missed word to a distant note.
fn weight(l:&Label,c:Candidate)->Option<f64>{
    let common=overlap(c.start,c.end,l);
    let duration=(l.end-l.start).min(c.end-c.start);
    if common<0.015_f64.min(duration*0.5)||common<=0.0{return None;}
    let delta=c.start-l.start;
    if !(-0.15..=0.35).contains(&delta){return None;}
    let coverage=(common/duration.max(1e-9)).min(1.0);
    let score=1.0+0.25*coverage-2.0*delta.abs()-if c.split{0.14}else{0.0};
    (score>0.0).then_some(score)
}

fn query(tree:&[Best],mut index:usize)->Best{
    let mut best=Best::default();
    while index>0{
        if tree[index].score>best.score+EPS{best=tree[index];}
        index&=index-1;
    }
    best
}
fn update(tree:&mut [Best],mut index:usize,best:Best){
    while index<tree.len(){
        if best.score>tree[index].score+EPS{tree[index]=best;}
        index+=index&index.wrapping_neg();
    }
}
fn solve(labels:&[Label],candidates:&[Candidate],cancel:&AtomicBool)->Result<Vec<Option<usize>>,String>{
    let mut tree=vec![Best::default();candidates.len()+1];
    let mut edges=Vec::new();
    let mut cursor=0;
    for (j,l) in labels.iter().enumerate(){
        if j%64==0&&cancel.load(Ordering::Relaxed){return Err("Cancelled".into());}
        while cursor<candidates.len()&&candidates[cursor].start<l.start-0.15-EPS{cursor+=1;}
        let mut pending=Vec::new();
        for (k,&c) in candidates.iter().enumerate().skip(cursor).take_while(|(_,c)|c.start<=l.start+0.35+EPS&&c.start<l.end){
            let Some(score)=weight(l,c)else{continue;};
            if edges.len()>=MAX_EDGES{return Err("Too many lyric matching candidates; split the audio".into());}
            // Query strictly earlier candidates. Delay updates for the
            // whole label so it cannot be matched to two candidates.
            let prior=query(&tree,k);
            let best=Best{score:prior.score+score,edge:Some(edges.len())};
            edges.push(Edge{label:j,candidate:k,previous:prior.edge});
            pending.push((k+1,best));
        }
        for (k,best) in pending{update(&mut tree,k,best);}
    }
    let mut assigned=vec![None;candidates.len()];
    let mut edge=query(&tree,candidates.len()).edge;
    while let Some(i)=edge{
        let e=edges[i];
        assigned[e.candidate]=Some(e.label);
        edge=e.previous;
    }
    Ok(assigned)
}

pub(super) fn map(notes:&mut Vec<MidiNote>,time:&TimeAxis,labels:&[Label],frames:&[Option<f32>],onsets:Option<&[f32]>,min_ms:u32,cancel:&AtomicBool)->Result<Stats,String>{
    map_local(notes,time,labels,frames,onsets,min_ms,None,cancel)
}
pub(super) fn map_local(notes:&mut Vec<MidiNote>,time:&TimeAxis,labels:&[Label],frames:&[Option<f32>],onsets:Option<&[f32]>,min_ms:u32,passages:Option<&super::adaptive::PassageMap>,cancel:&AtomicBool)->Result<Stats,String>{
    let min=f64::from(min_ms.max(60))/1000.0;
    let candidates=candidates(notes,time,labels,frames,onsets,min,passages,cancel)?;
    let assigned=solve(labels,&candidates,cancel)?;
    let mut stats=Stats::default();
    let mut out:Vec<MidiNote>=Vec::with_capacity(notes.len());
    let mut active:Option<usize>=None;
    let mut cursor=0;
    for (i,n) in notes.iter().enumerate(){
        if i%128==0&&cancel.load(Ordering::Relaxed){return Err("Cancelled".into());}
        let end=n.onset+n.duration;
        let start=cursor;
        while cursor<candidates.len()&&candidates[cursor].note==i{cursor+=1;}
        let mut cuts:Vec<(i64,Option<usize>)>=(start..cursor)
            .filter(|&k|!candidates[k].split||assigned[k].is_some())
            .map(|k|(candidates[k].tick,assigned[k])).collect();
        if cuts.is_empty(){return Err("Invalid lyric candidate list".into());}
        let contiguous=out.last().is_some_and(|last|{
            let gap=time.seconds_at(n.onset)-time.seconds_at(last.onset+last.duration);
            gap<crate::synthesis::score::FRAME_SECONDS&&gap>=-EPS
        });
        if !contiguous{active=None;}
        // When the first matched lyric lands inside a note and the
        // leading fragment has no preceding lyric to continue, prefer
        // its real onset over manufacturing an orphan prefix.
        if cuts.len()>1&&cuts[0].1.is_none(){
            let first=cuts[0].0;
            let a=time.seconds_at(first);
            let b=time.seconds_at(cuts[1].0);
            let can_continue=active.is_some_and(|j|overlap(a,b,&labels[j])>=0.015);
            if !can_continue{
                // A label far from the true onset cannot be moved onto
                // it: retain the unlabeled fragment in that case.
                if cuts[1].1.is_some_and(|j|labels[j].start-a<=0.15){
                    cuts[1].0=first;cuts.remove(0);
                }
            }
        }
        stats.splits+=cuts.len().saturating_sub(1);
        for k in 0..cuts.len(){
            let (tick,label)=cuts[k];
            let stop=cuts.get(k+1).map(|v|v.0).unwrap_or(end);
            if stop<=tick{return Err("Invalid lyric split".into());}
            let a=time.seconds_at(tick);let b=time.seconds_at(stop);
            let lyric=if let Some(j)=label{
                stats.matched+=1;
                active=Some(j);
                Some(labels[j].text.trim().to_owned())
            }else if active.is_some_and(|j|overlap(a,b,&labels[j])>=0.015
                && a<labels[j].end&&a>=labels[j].start-0.15){
                Some("-".into())
            }else{
                active=None;stats.unlabeled+=1;None
            };
            out.push(MidiNote{onset:tick,duration:stop-tick,pitch:n.pitch,lyrics:lyric});
        }
    }
    // Preserve the legacy bounded consonant lead-in only for matched
    // heads and only where no measured voiced frames would be stolen.
    let mut last_end=0;
    let mut label_cursor=0;
    for n in &mut out{
        let (a,b)=bounds(n,time);
        while label_cursor<labels.len()&&labels[label_cursor].end<=a{label_cursor+=1;}
        if let Some(text)=n.lyrics.as_deref().filter(|s|*s!="-"){
            if let Some(l)=labels[label_cursor..].iter().take_while(|l|l.start<b)
                .filter(|l|l.text.trim()==text&&l.start<a&&a-l.start<=0.08&&overlap(a,b,l)>0.0)
                .max_by(|x,y|overlap(a,b,x).total_cmp(&overlap(a,b,y))){
                let new=time.position_at(l.start).max(last_end);
                let lo=(time.seconds_at(new)*100.0).ceil().max(0.0) as usize;
                let hi=(a*100.0).ceil().max(0.0) as usize;
                if new<n.onset&&hi<=frames.len()&&lo<=hi&&frames[lo..hi].iter().all(Option::is_none){
                    n.duration+=n.onset-new;n.onset=new;
                }
            }
        }
        last_end=n.onset+n.duration;
    }
    *notes=out;
    Ok(stats)
}

#[cfg(test)]
mod tests{
    use super::*;
    fn note(t:&TimeAxis,a:f64,b:f64,pitch:i32)->MidiNote{
        let onset=t.position_at(a);
        MidiNote{onset,duration:t.position_at(b)-onset,pitch,lyrics:None}
    }
    fn label(a:f64,b:f64,text:&str)->Label{Label{start:a,end:b,text:text.into()}}
    #[test]
    fn missed_word_does_not_shift_later_lyrics(){
        let t=TimeAxis::default();
        let mut notes=vec![note(&t,0.0,0.3,60),note(&t,0.8,1.1,64),note(&t,1.1,1.4,65)];
        let labels=[label(0.0,0.3,"we"),label(0.4,0.6,"missed"),label(0.8,1.1,"go"),label(1.1,1.4,"home")];
        let stats=map(&mut notes,&t,&labels,&vec![None;140],None,80,&AtomicBool::new(false)).unwrap();
        assert_eq!(stats.matched,3);
        assert_eq!(notes.iter().map(|n|n.lyrics.as_deref()).collect::<Vec<_>>(),vec![Some("we"),Some("go"),Some("home")]);
        assert_eq!(notes.iter().map(|n|n.pitch).collect::<Vec<_>>(),vec![60,64,65]);
    }
    #[test]
    fn same_pitch_two_words_split_only_with_voicing(){
        let t=TimeAxis::default();
        let original=note(&t,0.0,0.6,60);
        let labels=[label(0.0,0.3,"go"),label(0.3,0.6,"go")];
        let mut notes=vec![original.clone()];
        let stats=map(&mut notes,&t,&labels,&[Some(60.0);60],None,80,&AtomicBool::new(false)).unwrap();
        assert_eq!((stats.matched,stats.splits),(2,1));
        assert_eq!(notes[0].lyrics.as_deref(),Some("go"));
        assert_eq!(notes[1].lyrics.as_deref(),Some("go"));
        assert_eq!(notes[0].onset+notes[0].duration,notes[1].onset);
        assert_eq!(notes[1].onset+notes[1].duration,original.onset+original.duration);
        let mut notes=vec![original];
        let stats=map(&mut notes,&t,&labels,&[None;60],None,80,&AtomicBool::new(false)).unwrap();
        assert_eq!(stats.splits,0);
        assert_eq!(notes.len(),1);
    }
    #[test]
    fn unsupported_onset_does_not_hide_supported_lyric_boundary(){
        let t=TimeAxis::default();
        let mut frames=[None;60];
        frames[25..32].fill(Some(60.0));
        let mut onsets=[0.0;60];onsets[34]=0.95;
        let mut notes=vec![note(&t,0.0,0.6,60)];
        let labels=[label(0.0,0.3,"a"),label(0.3,0.6,"b")];
        let stats=map(&mut notes,&t,&labels,&frames,Some(&onsets),80,&AtomicBool::new(false)).unwrap();
        assert_eq!(stats.splits,1);
        assert_eq!(notes[1].onset,t.position_at(0.3));
        let mut frames=[None;60];frames[29..31].fill(Some(60.0));
        assert!(!voiced_cut(&frames,0.3,60));
    }
    #[test]
    fn continuation_does_not_cross_real_rest(){
        let t=TimeAxis::default();
        let mut notes=vec![note(&t,0.0,0.2,60),note(&t,0.2,0.4,62),note(&t,0.5,0.7,64)];
        let labels=[label(0.0,0.7,"love")];
        let stats=map(&mut notes,&t,&labels,&[Some(60.0);70],None,80,&AtomicBool::new(false)).unwrap();
        assert_eq!(stats.matched,1);
        assert_eq!(notes.iter().map(|n|n.lyrics.as_deref()).collect::<Vec<_>>(),vec![Some("love"),Some("-"),None]);
    }
    #[test]
    fn a_label_cannot_match_twice_and_order_is_monotone(){
        let c=|note,start,end|Candidate{note,tick:0,start,end,split:false};
        let cs=[c(0,0.0,0.2),c(1,0.2,0.4),c(2,0.4,0.6)];
        let labels=[label(0.0,0.4,"a"),label(0.4,0.6,"b")];
        let matched=solve(&labels,&cs,&AtomicBool::new(false)).unwrap();
        assert_eq!(matched,vec![Some(0),None,Some(1)]);
        assert!(solve(&labels,&cs,&AtomicBool::new(true)).is_err());
    }
}
