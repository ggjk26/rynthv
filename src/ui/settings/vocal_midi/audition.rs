//! Bounded source-audio audition on a separate device/control thread.
//! No project transport, model inference, temporary files, or callback decoding.
use crate::synthesis::{audio::{Player,RenderedAudio},instrumental::load_review_pcm};
use std::{path::{Path,PathBuf},sync::{Arc,atomic::{AtomicBool,Ordering},mpsc::{self,Receiver,TryRecvError}},time::{Duration,Instant}};
use eframe::egui::Context;

const MAX_SECONDS:f64=12.0;
type Source=(PathBuf,Arc<RenderedAudio>);
struct Outcome{source:Option<Source>,error:Option<String>}
#[derive(Default)]
pub(super) struct Audition{
    cached:Option<Source>,
    job:Option<(Receiver<Outcome>,Arc<AtomicBool>)>,
    pub error:Option<String>,
}
impl Drop for Audition{
    fn drop(&mut self){self.stop();}
}
impl Audition{
    pub fn active(&self)->bool{self.job.is_some()}
    pub fn stop(&mut self){
        if let Some((_,cancel))=&self.job{cancel.store(true,Ordering::Relaxed);}
    }
    pub fn poll(&mut self){
        let Some((rx,_))=&self.job else{return;};
        let outcome=match rx.try_recv(){
            Ok(v)=>v,
            Err(TryRecvError::Empty)=>return,
            Err(TryRecvError::Disconnected)=>Outcome{source:None,error:Some("Audio audition worker stopped".into())},
        };
        self.job=None;
        if let Some(source)=outcome.source{self.cached=Some(source);}
        self.error=outcome.error;
    }
    pub fn play(&mut self,path:&Path,start:f64,end:f64,ctx:&Context)->Result<(),String>{
        self.poll();
        if self.active(){return Err("Stop the current audition first".into());}
        if !start.is_finite()||!end.is_finite()||start<0.0||end<=start||end-start>MAX_SECONDS+1e-7{
            return Err("Invalid audition range (maximum 12 seconds)".into());
        }
        let path=path.to_owned();
        let source=self.cached.take().filter(|(p,_)|p==&path);
        let (tx,rx)=mpsc::channel();
        let cancel=Arc::new(AtomicBool::new(false));
        let worker_cancel=cancel.clone();
        let ctx=ctx.clone();
        std::thread::Builder::new().name("vocal-review-audio".into()).spawn(move||{
            let cancelled=||worker_cancel.load(Ordering::Relaxed);
            let mut source=source;
            let result=(||{
                if cancelled(){return Ok(());}
                if source.is_none(){source=Some((path.clone(),load_review_pcm(&path,&worker_cancel)?));}
                if cancelled(){return Ok(());}
                let audio=crop(&source.as_ref().expect("source loaded").1,start,end)?;
                let duration=audio.duration_seconds();
                let mut player=Player::new_default().map_err(|e|e.to_string())?;
                // Use a short PCM source rather than seeking the full song:
                // the device naturally stops at its exact final frame.
                player.load(Arc::new(audio)).map_err(|e|e.to_string())?;
                if cancelled(){return Ok(());}
                player.play().map_err(|e|e.to_string())?;
                let deadline=Instant::now()+Duration::from_secs_f64(duration+3.0);
                while !cancelled()&&player.is_playing(){
                    if Instant::now()>=deadline{player.pause();return Err("Audition output timed out".into());}
                    std::thread::sleep(Duration::from_millis(15));
                }
                player.pause();
                if let Some(error)=player.error(){return Err(error.to_string());}
                Ok::<(),String>(())
            })();
            let error=if cancelled(){None}else{result.err()};
            let _=tx.send(Outcome{source,error});
            ctx.request_repaint();
        }).map_err(|e|e.to_string())?;
        self.error=None;
        self.job=Some((rx,cancel));
        Ok(())
    }
}
fn crop(source:&RenderedAudio,start:f64,end:f64)->Result<RenderedAudio,String>{
    if source.sample_rate()!=48_000||!start.is_finite()||!end.is_finite()||start<0.0||end<=start||end-start>MAX_SECONDS+1e-7{
        return Err("Invalid audition PCM or range".into());
    }
    let a=(start*48_000.0).round() as usize;
    let b=((end*48_000.0).round() as usize).min(source.frames());
    if a>=b{return Err("Audition range is outside source audio".into());}
    let ch=source.layout().channels();
    let mut pcm=source.samples()[a*ch..b*ch].to_vec();
    // 5 ms edge fade avoids clicks without changing the source cache.
    let len=b-a;
    let fade=240.min(len/2);
    for i in 0..fade{
        let gain=i as f32/fade as f32;
        for c in 0..ch{pcm[i*ch+c]*=gain;pcm[(len-1-i)*ch+c]*=gain;}
    }
    RenderedAudio::new(48_000,0.0,source.layout(),pcm).map_err(|e|e.to_string())
}
#[cfg(test)]
mod tests{
    use super::*;
    use crate::synthesis::audio::ChannelLayout;
    #[test]
    fn clip_is_frame_exact_and_preserves_cached_source(){
        let source=RenderedAudio::new(48_000,0.0,ChannelLayout::Stereo,vec![0.5;96_000]).unwrap();
        let clip=crop(&source,0.25,0.75).unwrap();
        assert_eq!(clip.frames(),24_000);
        assert_eq!(clip.layout(),ChannelLayout::Stereo);
        assert_eq!(clip.samples()[0],0.0);
        assert_eq!(clip.samples()[480],0.5);
        assert_eq!(source.samples()[24_000],0.5);
        assert_eq!(crop(&source,0.9,1.1).unwrap().frames(),4800);
        assert!(crop(&source,1.1,1.2).is_err());
        assert!(crop(&source,0.0,13.0).is_err());
    }
}
