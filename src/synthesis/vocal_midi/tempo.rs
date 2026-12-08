//! Estimate a conservative, piecewise tempo map from the original mix.
//! Vocal syllable rate is not used as a proxy for musical tempo.
use crate::model::{TimeAxis,Tempo};
use std::sync::atomic::{AtomicBool,Ordering};

const HOP:usize=480; // 10 ms at 48 kHz
const WINDOW:usize=600; // 6 seconds
const STEP:usize=100; // 1 second

/// Positive multiband energy flux (bass, mid and high residual).
pub(super) fn onset_envelope(samples:&[f32],channels:usize,cancel:&AtomicBool)->Result<Vec<f32>,String>{
    if channels==0{return Ok(vec![]);}
    let mut env=Vec::new();
    // Keep channel energy separate: a wide stereo mix can cancel in mono.
    let mut low=vec![0.0f32;channels];let mut mid=vec![0.0f32;channels];
    let mut previous=[0.0f32;3];
    for (i,block) in samples.chunks(HOP*channels).enumerate(){
        if i%128==0&&cancel.load(Ordering::Relaxed){return Err("Cancelled".into());}
        let mut energy=[0.0f32;3];
        let mut count=0;
        for frame in block.chunks_exact(channels){
            for (ch,&x) in frame.iter().enumerate(){
                if !x.is_finite(){continue;}
                low[ch]+=0.014*(x-low[ch]);
                mid[ch]+=0.10*(x-mid[ch]);
                for (e,v) in energy.iter_mut().zip([low[ch],mid[ch]-low[ch],x-mid[ch]]){*e+=v*v;}
                count+=1;
            }
        }
        if count==0{continue;}
        let levels=energy.map(|e|(1.0+100.0*(e/count as f32).sqrt()).ln());
        let flux=(0..3).map(|j|(levels[j]-previous[j]).max(0.0)*[1.8,0.8,0.45][j]).sum::<f32>();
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
        let prior=0.075*(bpm/reference).log2().abs();
        // If the same periodicity also occurs at twice the lag, inspect
        // alternating accents before preferring a faster subdivision.
        let subdivision=(harmonic-fundamental).max(0.0);
        let quality=0.78*fundamental+0.22*harmonic-0.16*subdivision-prior;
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
fn refine_change(env:&[f32],center:usize,before:f64,after:f64)->usize{
    let a=(6000.0/before).round() as usize;
    let b=(6000.0/after).round() as usize;
    let left=center.saturating_sub(150).max(200);
    let right=(center+150).min(env.len().saturating_sub(200));
    if left>=right{return center;}
    let quality=|i:usize|{
        let x=&env[i-200..i];let y=&env[i..i+200];
        score(x,a)-score(x,b)+score(y,b)-score(y,a)
            -0.015*(i.abs_diff(center) as f64/150.0)
    };
    let best=(left..=right).step_by(5).max_by(|&i,&j|quality(i).total_cmp(&quality(j))).unwrap_or(center);
    // Only snap the boundary itself to a nearby onset (not vocal notes).
    let lo=best.saturating_sub(12);let hi=(best+12).min(env.len()-1);
    (lo..=hi).max_by(|&i,&j|{
        let rank=|k:usize|env[k]-0.0001*k.abs_diff(best) as f32;
        rank(i).total_cmp(&rank(j))
    }).unwrap_or(best)
}
pub(super) fn estimate(env:&[f32],fallback:f64,cancel:&AtomicBool)->Result<Option<TimeAxis>,String>{
    if env.len()<400{return Ok(None);}
    let window=WINDOW.min(env.len());
    let mut observations=Vec::new();
    let mut reference=fallback.clamp(60.0,240.0);
    for start in (0..=env.len()-window).step_by(STEP){
        if cancel.load(Ordering::Relaxed){return Err("Cancelled".into());}
        if let Some((bpm,quality))=local(&env[start..start+window],reference){
            observations.push((start+window/2,bpm,quality));
            reference=bpm;
        }
    }
    if observations.len()==1 && env.len()<WINDOW+STEP{
        let mut time=TimeAxis::default();
        time.tempo[0].bpm=(observations[0].1*10.0).round()/10.0;
        return Ok(Some(time));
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
        // Refine the transition by comparing periodicity on the two sides.
        // This avoids the several-second lag from overlapping long windows.
        let center=(previous.last().unwrap().0+group[0].0)/2;
        let peak=refine_change(env,center,time.tempo.last().unwrap().bpm,bpm);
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
    fn weak_double_time_subdivisions_do_not_change_tempo(){
        let mut env=vec![0.0;2400];
        for i in (0..2400).step_by(50){env[i]=1.0;}
        for i in (1225..2400).step_by(50){env[i]=0.22;}
        let map=estimate(&env,120.0,&AtomicBool::new(false)).unwrap().unwrap();
        assert_eq!(map.tempo.len(),1);
        assert!((map.tempo[0].bpm-120.0).abs()<3.0);
    }
    #[test]
    fn stereo_antiphase_is_not_silence(){
        let samples:Vec<_>=(0..4800).flat_map(|i| {
            let x=if i<2400{0.0}else{(i as f32*0.1).sin()};
            [x,-x]
        }).collect();
        let env=onset_envelope(&samples,2,&AtomicBool::new(false)).unwrap();
        assert!(env.iter().any(|x|*x>0.1));
    }
    #[test]
    fn silence_and_short_audio_do_not_invent_tempo(){
        let cancel=AtomicBool::new(false);
        assert!(estimate(&vec![0.0;2000],120.0,&cancel).unwrap().is_none());
        assert!(estimate(&vec![1.0;100],120.0,&cancel).unwrap().is_none());
    }
}
