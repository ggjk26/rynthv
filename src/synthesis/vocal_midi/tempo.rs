//! Estimate a conservative, piecewise tempo map from the original mix.
//! Vocal syllable rate is not used as a proxy for musical tempo.
use crate::model::{TimeAxis,Tempo};
use std::sync::atomic::{AtomicBool,Ordering};

const HOP:usize=480; // 10 ms at 48 kHz
const WINDOW:usize=800; // 8 seconds
const STEP:usize=200;

/// Positive multiband energy flux (bass, mid and high residual).
pub(super) fn onset_envelope(samples:&[f32],channels:usize,cancel:&AtomicBool)->Result<Vec<f32>,String>{
    if channels==0{return Ok(vec![]);}
    let mut env=Vec::new();
    let mut low=0.0f32;let mut mid=0.0f32;
    let mut previous=[0.0f32;3];
    for (i,block) in samples.chunks(HOP*channels).enumerate(){
        if i%128==0&&cancel.load(Ordering::Relaxed){return Err("Cancelled".into());}
        let mut energy=[0.0f32;3];
        let mut count=0;
        for frame in block.chunks_exact(channels).step_by(4){
            let x=frame.iter().copied().sum::<f32>()/channels as f32;
            if !x.is_finite(){continue;}
            low+=0.055*(x-low);
            mid+=0.35*(x-mid);
            for (e,v) in energy.iter_mut().zip([low,mid-low,x-mid]){*e+=v*v;}
            count+=1;
        }
        if count==0{continue;}
        let levels=energy.map(|e|(1.0+100.0*(e/count as f32).sqrt()).ln());
        let flux=(0..3).map(|j|(levels[j]-previous[j]).max(0.0)*[1.4,0.8,0.7][j]).sum::<f32>();
        previous=levels;
        env.push(flux);
    }
    Ok(env)
}
fn score(x:&[f32],lag:usize)->f64{
    if lag>=x.len(){return 0.0;}
    let (mut ab,mut aa,mut bb)=(0.0,0.0,0.0);
    for (&a,&b) in x.iter().zip(&x[lag..]){
        let a=f64::from(a);let b=f64::from(b);
        ab+=a*b;aa+=a*a;bb+=b*b;
    }
    if aa*bb<1e-12{0.0}else{ab/(aa*bb).sqrt()}
}
fn local(x:&[f32],reference:f64)->Option<(f64,f64)>{
    if x.len()<400{return None;}
    let mean=x.iter().sum::<f32>()/x.len() as f32;
    let x:Vec<_>=x.iter().map(|v|(v-mean*1.3).max(0.0)).collect();
    let peaks=x.iter().filter(|&&v|v>mean.max(1e-5)).count();
    if peaks<6{return None;}
    let mut best=None;
    for lag in 25..=100{
        let fundamental=score(&x,lag);
        if fundamental<0.18{continue;}
        let harmonic=score(&x,lag*2);
        let bpm=6000.0/lag as f64;
        // A small prior resolves half/double-time ambiguity, not true changes.
        let prior=0.035*(bpm/reference).log2().abs();
        let quality=0.78*fundamental+0.22*harmonic-prior;
        if best.is_none_or(|(_,q)|quality>q){best=Some((lag,quality));}
    }
    let (lag,q)=best?;
    if q<0.24{return None;}
    // Parabolic interpolation reduces integer-lag BPM rounding.
    let a=score(&x,lag-1);let b=score(&x,lag);let c=score(&x,lag+1);
    let d=a-2.0*b+c;
    let correction=if d.abs()>1e-8{(0.5*(a-c)/d).clamp(-0.5,0.5)}else{0.0};
    Some((6000.0/(lag as f64+correction),q))
}
pub(super) fn estimate(env:&[f32],fallback:f64,cancel:&AtomicBool)->Result<Option<TimeAxis>,String>{
    if env.len()<WINDOW{return Ok(None);}
    let mut observations=Vec::new();
    let mut reference=fallback;
    for start in (0..=env.len()-WINDOW).step_by(STEP){
        if cancel.load(Ordering::Relaxed){return Err("Cancelled".into());}
        if let Some((bpm,quality))=local(&env[start..start+WINDOW],reference){
            observations.push((start+WINDOW/2,bpm,quality));
            reference=bpm;
        }
    }
    if observations.len()<2{return Ok(None);}
    let close=|a:f64,b:f64| (a/b).ln().abs()<0.055;
    let mut groups:Vec<Vec<(usize,f64,f64)>>=Vec::new();
    for obs in observations{
        if let Some(group)=groups.last_mut(){
            let last=group.last().unwrap();
            if close(last.1,obs.1)&&obs.0-last.0<=STEP*2{group.push(obs);continue;}
        }
        groups.push(vec![obs]);
    }
    // Require at least two consecutive supported estimates; sparse or
    // ambiguous windows cannot create isolated tempo events.
    let groups:Vec<_>=groups.into_iter().filter(|g|g.len()>=2).collect();
    if groups.is_empty(){return Ok(None);}
    let avg=|g:&[(usize,f64,f64)]|g.iter().map(|(_,b,q)|b*q).sum::<f64>()/g.iter().map(|(_,_,q)|q).sum::<f64>();
    let mut time=TimeAxis::default();
    time.tempo[0].bpm=(avg(&groups[0])*10.0).round()/10.0;
    let mut previous=&groups[0];
    for group in &groups[1..]{
        let bpm=(avg(group)*10.0).round()/10.0;
        if close(time.tempo.last().unwrap().bpm,bpm){previous=group;continue;}
        // Locate the transition between the nearest supported window centres.
        // Do not snap notes: all timing is remapped by absolute seconds.
        let center=(previous.last().unwrap().0+group[0].0)/2;
        let lo=center.saturating_sub(25);let hi=(center+25).min(env.len()-1);
        let peak=(lo..=hi).max_by(|&a,&b|env[a].total_cmp(&env[b])).unwrap_or(center);
        let pos=time.position_at(peak as f64*0.01);
        if pos>time.tempo.last().unwrap().position{
            time.tempo.push(Tempo{position:pos,bpm,extra:Default::default()});
        }
        previous=group;
    }
    Ok(Some(time))
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]
    fn finds_piecewise_tempo_from_distinct_pulse_trains(){
        let mut env=vec![0.0;3200];
        for i in (0..1600).step_by(50){env[i]=1.0;}
        for i in (1600..3200).step_by(40){env[i]=1.0;}
        let map=estimate(&env,120.0,&AtomicBool::new(false)).unwrap().unwrap();
        assert!((map.tempo[0].bpm-120.0).abs()<3.0);
        assert!(map.tempo.iter().any(|t|(t.bpm-150.0).abs()<3.0));
        assert!(map.tempo.windows(2).all(|w|w[0].position<w[1].position));
    }
    #[test]
    fn silence_and_short_audio_do_not_invent_tempo(){
        let cancel=AtomicBool::new(false);
        assert!(estimate(&vec![0.0;2000],120.0,&cancel).unwrap().is_none());
        assert!(estimate(&vec![1.0;100],120.0,&cancel).unwrap().is_none());
    }
}
