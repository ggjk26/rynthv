//! Bounded resident workers for local Qwen and Demucs inference.
//! One slot per backend, one executing Python stage at a time. CUDA weights
//! are parked on CPU before completion; unsafe models fall back to one-shot.
use super::{Config,Scratch,main_snapshot,publish,run_once,worker_stage,write_worker_scripts};
use serde::Deserialize;
use std::{
    ffi::OsString,fs,io::{Read,Seek,SeekFrom,Write},path::{Path,PathBuf},
    process::{Child,ChildStdin,Command,Stdio},
    sync::{Mutex,MutexGuard,TryLockError,atomic::{AtomicBool,Ordering}},
    time::{Duration,Instant,SystemTime},
};

#[derive(Clone,Debug,PartialEq,Eq)]
struct FileStamp{
    path:PathBuf,
    target:PathBuf,
    size:u64,
    modified:SystemTime,
}
fn stamp(path:&Path)->Option<FileStamp>{
    let target=fs::canonicalize(path).ok()?;
    let meta=fs::metadata(&target).ok()?;
    if !meta.is_file(){return None;}
    Some(FileStamp{path:path.to_owned(),target,size:meta.len(),modified:meta.modified().ok()?})
}
fn model_stamps(root:&Path)->Option<Vec<FileStamp>>{
    let mut pending=vec![(root.to_owned(),0usize)];
    let mut files=Vec::new();
    let mut count=0usize;
    while let Some((dir,depth))=pending.pop(){
        for entry in fs::read_dir(dir).ok()?{
            let entry=entry.ok()?;
            count+=1;
            if count>4096{return None;}
            let name=entry.file_name();
            // HF download staging is not read by the offline inference loader.
            if name==".cache"{continue;}
            let path=entry.path();
            let ty=entry.file_type().ok()?;
            if ty.is_dir(){
                if depth>=4{return None;}
                pending.push((path,depth+1));
            }else{
                files.push(stamp(&path)?);
            }
        }
    }
    files.sort_by(|a,b|a.path.cmp(&b.path));
    if files.is_empty(){None}else{Some(files)}
}

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
enum Backend{Qwen,Demucs}
#[derive(Debug,PartialEq,Eq)]
struct Key{
    backend:Backend,
    action:String,
    python:FileStamp,
    python_path:PathBuf,
    device:String,
    roots:Vec<PathBuf>,
    models:Vec<FileStamp>,
}
fn key(config:&Config,args:&[OsString])->Option<Key>{
    let action=args.first()?.to_str()?;
    let path=|i:usize|args.get(i).map(|value|PathBuf::from(value.as_os_str()));
    let (backend,roots,device_idx)=match action{
        "transcribe"=>(Backend::Qwen,vec![path(1)?,path(2)?],5),
        "align_text"=>(Backend::Qwen,vec![path(1)?],5),
        "separate"=>{
            let root=path(1)?;
            let repo=match args.get(2)?.to_str()?{
                "htdemucs"=>"models--adefossez--HTDemucs",
                "htdemucs_ft"=>"models--adefossez--HTDemucs-ft",
                _=>return None,
            };
            let snapshot=main_snapshot(&root.join("hub"),repo)?;
            (Backend::Demucs,vec![root,snapshot],5)
        }
        _=>return None,
    };
    let python_path=config.python_path().ok()?;
    let python=stamp(&python_path)?;
    let mut models=Vec::new();
    if backend==Backend::Demucs{
        models.extend(model_stamps(roots.last()?)?);
    }else{
        for root in &roots{models.extend(model_stamps(root)?);}
    }
    Some(Key{backend,action:action.into(),python,python_path,device:args.get(device_idx)?.to_str()?.into(),roots,models})
}

struct ProbeMemo{
    python:FileStamp,
    args:Vec<OsString>,
    message:String,
    checked:Instant,
}
#[derive(Default)]
struct Pool{
    qwen:Option<Worker>,
    demucs:Option<Worker>,
    probe:Option<ProbeMemo>,
}
impl Pool{
    fn slot(&mut self,backend:Backend)->&mut Option<Worker>{
        match backend{Backend::Qwen=>&mut self.qwen,Backend::Demucs=>&mut self.demucs}
    }
    fn clear(&mut self){self.qwen.take();self.demucs.take();self.probe.take();}
}
static POOL:Mutex<Pool>=Mutex::new(Pool{qwen:None,demucs:None,probe:None});

struct Worker{
    key:Key,
    child:Child,
    stdin:ChildStdin,
    scratch:Scratch,
    last_used:Instant,
}
impl Drop for Worker{
    fn drop(&mut self){
        let _=self.child.kill();
        let _=self.child.wait();
    }
}
#[derive(Deserialize)]
struct Reply{
    id:String,
    success:bool,
    reusable:bool,
    retry_cold:bool,
}
enum Outcome{
    Done(String,bool),
    ColdRetry,
}
fn tail_since(path:&Path,offset:u64,limit:u64)->Result<String,String>{
    let mut file=fs::File::open(path).map_err(|e|e.to_string())?;
    let size=file.metadata().map_err(|e|e.to_string())?.len();
    file.seek(SeekFrom::Start(offset.min(size).max(size.saturating_sub(limit)))).map_err(|e|e.to_string())?;
    let mut bytes=Vec::new();
    file.take(limit).read_to_end(&mut bytes).map_err(|e|e.to_string())?;
    Ok(String::from_utf8_lossy(&bytes).trim().to_owned())
}
impl Worker{
    fn start(key:Key)->Result<Self,String>{
        let scratch=Scratch::new()?;
        let script=write_worker_scripts(&scratch)?;
        let log=fs::File::create(scratch.0.join("resident.log")).map_err(|e|e.to_string())?;
        let err=log.try_clone().map_err(|e|e.to_string())?;
        let mut cmd=Command::new(&key.python_path);
        cmd.arg("-u").arg(script).arg("resident").arg(&scratch.0)
            .env("PYTHONIOENCODING","utf-8").env_remove("PYTHONPATH").env_remove("PYTHONHOME")
            .stdin(Stdio::piped()).stdout(Stdio::from(log)).stderr(Stdio::from(err));
        #[cfg(windows)]
        {use std::os::windows::process::CommandExt;cmd.creation_flags(0x08000000);}
        let mut child=cmd.spawn().map_err(|e|e.to_string())?;
        let Some(stdin)=child.stdin.take()else{
            let _=child.kill();let _=child.wait();
            return Err("Cannot open resident worker command pipe".into());
        };
        Ok(Self{key,child,stdin,scratch,last_used:Instant::now()})
    }
    fn reusable(&mut self,key:&Key)->bool{
        // The Python worker expires at 120 seconds. Leave a safety margin.
        &self.key==key&&self.last_used.elapsed()<Duration::from_secs(105)
            &&matches!(self.child.try_wait(),Ok(None))
    }
    fn execute(&mut self,args:&[OsString],cancel:&AtomicBool,timeout:Duration)->Result<Outcome,String>{
        let log=self.scratch.0.join("resident.log");
        let offset=fs::metadata(&log).map_err(|e|e.to_string())?.len();
        let result=self.scratch.0.join("result.json");
        match fs::remove_file(&result){
            Ok(())=>{},
            Err(e) if e.kind()==std::io::ErrorKind::NotFound=>{},
            Err(e)=>return Err(e.to_string()),
        }
        let id=uuid::Uuid::new_v4().to_string();
        let strings:Vec<&str>=args.iter().map(|s|s.to_str().ok_or("Non-Unicode resident argument")).collect::<Result<_,_>>()?;
        let mut message=serde_json::to_vec(&serde_json::json!({"id":id,"args":strings})).map_err(|e|e.to_string())?;
        message.push(b'\n');
        if message.len()>131072{return Err("Resident request exceeds 128 KiB".into());}
        if cancel.load(Ordering::Relaxed){return Err("Cancelled".into());}
        let stage=worker_stage(args);
        publish(&stage,"Resident worker: preparing model");
        self.stdin.write_all(&message).and_then(|_|self.stdin.flush()).map_err(|e|format!("Resident worker command failed: {e}"))?;
        let start=Instant::now();
        let mut last=start;
        loop{
            if cancel.load(Ordering::Relaxed){return Err("Cancelled".into());}
            if start.elapsed()>timeout{return Err("Resident worker timed out".into());}
            let status=self.child.try_wait().map_err(|e|e.to_string())?;
            match fs::File::open(&result){
                Ok(file)=>{
                    let mut bytes=Vec::new();
                    file.take(4097).read_to_end(&mut bytes).map_err(|e|e.to_string())?;
                    if bytes.len()>4096{return Err("Invalid resident worker reply".into());}
                    let reply:Reply=serde_json::from_slice(&bytes).map_err(|e|e.to_string())?;
                    if reply.id!=id{return Err("Resident worker reply identity mismatch".into());}
                    let detail=tail_since(&log,offset,16384)?;
                    if cancel.load(Ordering::Relaxed){return Err("Cancelled".into());}
                    if reply.retry_cold&&!reply.success&&!reply.reusable{return Ok(Outcome::ColdRetry);}
                    if !reply.success{return Err(format!("Resident worker failed:\n{detail}"));}
                    self.last_used=Instant::now();
                    let bounded=fs::metadata(&log).is_ok_and(|m|m.len()<16*1024*1024);
                    return Ok(Outcome::Done(detail,reply.reusable&&status.is_none()&&bounded));
                }
                Err(e) if e.kind()==std::io::ErrorKind::NotFound=>{},
                Err(e)=>return Err(e.to_string()),
            }
            if let Some(status)=status{
                return Err(format!("Resident worker exited ({status}):\n{}",tail_since(&log,offset,16384).unwrap_or_default()));
            }
            if last.elapsed()>=Duration::from_millis(750){
                last=Instant::now();
                if let Ok(detail)=tail_since(&log,offset,4096){
                    publish(&stage,detail.lines().rev().map(str::trim).find(|s|!s.is_empty()).unwrap_or(""));
                }
            }
            std::thread::sleep(Duration::from_millis(80));
        }
    }
}

fn lock_pool(cancel:&AtomicBool)->Result<MutexGuard<'static,Pool>,String>{
    loop{
        if cancel.load(Ordering::Relaxed){return Err("Cancelled".into());}
        match POOL.try_lock(){
            Ok(pool)=>return Ok(pool),
            Err(TryLockError::WouldBlock)=>std::thread::sleep(Duration::from_millis(80)),
            Err(TryLockError::Poisoned(_))=>return Err("Resident worker coordinator unavailable; restart RynthV".into()),
        }
    }
}
pub(super) fn release(cancel:&AtomicBool)->Result<String,String>{
    publish("Release cached models","Waiting for active Python stage");
    lock_pool(cancel)?.clear();
    Ok("Released resident Qwen and Demucs models.".into())
}
pub(super) fn run(config:&Config,args:&[OsString],cancel:&AtomicBool,timeout:Duration)->Result<String,String>{
    // Serialize all vocal Python stages, including RMVPE and downloads.
    let mut pool=lock_pool(cancel)?;
    let action=args.first().and_then(|s|s.to_str()).unwrap_or("");
    // Package updates can change both workers' imports. Model updates only
    // invalidate the corresponding backend. RMVPE verification is frequent.
    match action{
        "install"|"install_extra"=>pool.clear(),
        "download"|"transcribe_for_tifa"|"tifa_align"=>{pool.qwen.take();},
        "download_demucs"=>{pool.demucs.take();},
        "rosvot"|"rosvot_setup"|"rosvot_install_helper"=>pool.clear(),
        _=>{},
    }
    if !config.reuse_models || matches!(std::env::var("RYNTHV_VOCAL_MODEL_REUSE").as_deref(),Ok("0")){
        pool.clear();
        return run_once(config,args,cancel,timeout);
    }
    if action=="probe_runtime"{
        // Automatic discovery otherwise imports PyTorch/CUDA in a fresh
        // process on every conversion, even when the models are still warm.
        // User-requested Probe/ProbeExtra remain real checks.
        if let Some(python)=config.python_path().ok().and_then(|p|stamp(&p)){
            if let Some(memo)=pool.probe.as_ref(){
                if memo.python==python&&memo.args.as_slice()==args&&memo.checked.elapsed()<Duration::from_secs(60){
                    publish("Python environment","Reusing recent successful runtime check");
                    return Ok(memo.message.clone());
                }
            }
            let message=run_once(config,args,cancel,timeout)?;
            pool.probe=Some(ProbeMemo{python,args:args.to_vec(),message:message.clone(),checked:Instant::now()});
            return Ok(message);
        }
    }
    let Some(key)=key(config,args)else{
        // Unknown model layout: use a cold process instead of an unsafe key.
        match action{
            "transcribe"|"align_text"=>{pool.qwen.take();},
            "separate"=>{pool.demucs.take();},
            _=>{},
        }
        return run_once(config,args,cancel,timeout);
    };
    // One-shot supports platform-native OsString arguments; JSON does not.
    if args.iter().any(|a|a.to_str().is_none()){
        pool.slot(key.backend).take();
        return run_once(config,args,cancel,timeout);
    }
    let slot=pool.slot(key.backend);
    if !slot.as_mut().is_some_and(|w|w.reusable(&key)){
        slot.take();
        match Worker::start(key){
            Ok(worker)=>*slot=Some(worker),
            Err(error)=>{
                publish(&worker_stage(args),&format!("Resident startup unavailable: {error}; using isolated process"));
                return run_once(config,args,cancel,timeout);
            }
        }
    }
    let outcome=slot.as_mut().expect("worker initialized").execute(args,cancel,timeout);
    match outcome{
        Ok(Outcome::Done(message,true))=>Ok(message),
        Ok(Outcome::Done(message,false))=>{slot.take();Ok(message)},
        Ok(Outcome::ColdRetry)=>{
            // No audio inference occurred before the reported restore failure.
            slot.take();
            publish(&worker_stage(args),"Model restore unavailable; restarting isolated inference");
            run_once(config,args,cancel,timeout)
        }
        Err(error)=>{slot.take();Err(error)},
    }
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]
    fn model_signature_tracks_replacement_and_ignores_download_staging(){
        let scratch=Scratch::new().unwrap();
        let path=scratch.0.join("model.safetensors");
        fs::write(&path,b"first").unwrap();
        let before=model_stamps(&scratch.0).unwrap();
        fs::create_dir(scratch.0.join(".cache")).unwrap();
        fs::write(scratch.0.join(".cache/partial"),b"ignored").unwrap();
        assert_eq!(before,model_stamps(&scratch.0).unwrap());
        fs::write(&path,b"replacement").unwrap();
        assert_ne!(before,model_stamps(&scratch.0).unwrap());
    }
    #[test]
    fn job_log_excludes_previous_job(){
        let scratch=Scratch::new().unwrap();
        let path=scratch.0.join("log");
        fs::write(&path,b"old error\nnew stage\n").unwrap();
        assert_eq!(tail_since(&path,10,4096).unwrap(),"new stage");
    }
}
