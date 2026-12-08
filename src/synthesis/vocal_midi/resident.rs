//! Bounded resident workers for local Qwen and Demucs inference.
//! One slot per backend, one executing Python stage at a time. CUDA weights
//! are parked on CPU before completion; unsafe models fall back to one-shot.
use super::{Config,Scratch,fingerprint,main_snapshot,publish,run_once,worker_stage,write_worker_scripts};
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
#[derive(Clone,Debug,PartialEq,Eq)]
struct Key{
    backend:Backend,
    action:String,
    python:FileStamp,
    python_path:PathBuf,
    device:String,
    roots:Vec<PathBuf>,
    models:Vec<FileStamp>,
}
fn worker_key(config:&Config,args:&[OsString])->Option<Key>{
    let action=args.first()?.to_str()?;
    let path=|i:usize|args.get(i).map(|value|PathBuf::from(value.as_os_str()));
    let (backend,roots,device_idx)=match action{
        "transcribe"=>(Backend::Qwen,vec![path(1)?,path(2)?],5),
        "align_text"=>{
            // Include the selected ASR identity when already installed so
            // direct alignment can share the ASR worker without loading ASR.
            let aligner=path(1)?;
            let roots=match config.model(config.selected()){
                Ok(asr) if super::model_files_present(&asr)=>vec![asr,aligner],
                _=>vec![aligner],
            };
            (Backend::Qwen,roots,5)
        },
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

// Output reuse is independent of the lifetime of the heavyweight workers.
// Only a single successful result per backend is retained in RAM. No
// persistent user-audio files or lyrics are written outside job scratch.
const STEM_LIMIT:u64=384*1024*1024;
const LABEL_LIMIT:u64=4*1024*1024;
// Large stems remain RAM-only. Require known physical memory headroom
// before reserving more than the original 128 MiB budget.
#[cfg(target_os="linux")]
fn available_memory()->Option<u64>{
    let text=fs::read_to_string("/proc/meminfo").ok()?;
    text.lines().find_map(|line|line.strip_prefix("MemAvailable:")?
        .split_whitespace().next()?.parse::<u64>().ok()?.checked_mul(1024))
}
#[cfg(windows)]
fn available_memory()->Option<u64>{
    #[repr(C)]
    struct MemoryStatus{length:u32,load:u32,total_phys:u64,avail_phys:u64,total_page:u64,avail_page:u64,total_virtual:u64,avail_virtual:u64,avail_extended:u64}
    #[link(name="kernel32")]
    unsafe extern "system"{fn GlobalMemoryStatusEx(buffer:*mut MemoryStatus)->i32;}
    let mut status=MemoryStatus{length:std::mem::size_of::<MemoryStatus>() as u32,load:0,total_phys:0,avail_phys:0,total_page:0,avail_page:0,total_virtual:0,avail_virtual:0,avail_extended:0};
    // SAFETY: the initialized C-compatible buffer is valid for the call.
    if unsafe{GlobalMemoryStatusEx(&mut status)}==0{None}else{Some(status.avail_phys.min(status.avail_page))}
}
#[cfg(not(any(windows,target_os="linux")))]
fn available_memory()->Option<u64>{None}
fn allow_stem_size(size:u64,available:Option<u64>)->bool{
    size<=128*1024*1024||available.is_some_and(|free|free>=size.saturating_add(1024*1024*1024))
}
#[derive(Debug,PartialEq,Eq)]
struct StageKey{
    model:Key,
    audio:[u8;32],
    settings:Vec<OsString>,
    auxiliary:Vec<Option<[u8;32]>>,
}
struct StageSpec{
    key:StageKey,
    output:PathBuf,
}
struct StageMemo{
    key:StageKey,
    bytes:Vec<u8>,
}
fn stage_spec(model:&Key,args:&[OsString],cancel:&AtomicBool)->Result<Option<StageSpec>,String>{
    let (audio,output,settings,extra)=match model.action.as_str(){
        "separate" if args.len()==6=>(3,4,&args[6..6],vec![]),
        "align_text" if args.len()==7=>(2,4,&args[6..7],vec![args.get(3)]),
        "transcribe" if (10..=13).contains(&args.len())=>(3,4,&args[6..10],vec![args.get(10),args.get(11)]),
        _=>return Ok(None),
    };
    let mut auxiliary=Vec::new();
    for value in extra{
        auxiliary.push(match value.filter(|v|!v.is_empty()){
            Some(path)=>Some(fingerprint(Path::new(path),cancel)?),
            None=>None,
        });
    }
    let mut settings=settings.to_vec();
    if model.action=="transcribe"{settings.push(args.get(12).cloned().unwrap_or_else(||"2".into()));}
    Ok(Some(StageSpec{
        key:StageKey{model:model.clone(),audio:fingerprint(Path::new(&args[audio]),cancel)?,
            settings,auxiliary},
        output:PathBuf::from(args[output].as_os_str()),
    }))
}
fn store_stage(spec:StageSpec,cancel:&AtomicBool)->Option<StageMemo>{
    let limit=match spec.key.model.backend{Backend::Qwen=>LABEL_LIMIT,Backend::Demucs=>STEM_LIMIT};
    let mut file=fs::File::open(&spec.output).ok()?;
    let size=file.metadata().ok()?.len();
    if size==0||size>limit{return None;}
    if spec.key.model.backend==Backend::Demucs&&!allow_stem_size(size,available_memory()){
        return None;
    }
    // Validate timed lyrics with the same parser used by final synthesis.
    if spec.key.model.backend==Backend::Qwen&&super::super::read_labels(&spec.output).ok()?.is_empty(){
        return None;
    }
    let mut bytes=Vec::new();
    bytes.try_reserve_exact(size as usize).ok()?;
    let mut buf=[0u8;64*1024];
    loop{
        if cancel.load(Ordering::Relaxed){return None;}
        let n=file.read(&mut buf).ok()?;
        if n==0{break;}
        if bytes.len() as u64+n as u64>size{return None;}
        bytes.extend_from_slice(&buf[..n]);
    }
    if bytes.len() as u64!=size{return None;}
    // The producer is the successful soundfile WAV writer. Check the
    // container marker; downstream audio decoding remains authoritative.
    if spec.key.model.backend==Backend::Demucs&&(bytes.len()<12||&bytes[..4]!=b"RIFF"||&bytes[8..12]!=b"WAVE"){
        return None;
    }
    Some(StageMemo{key:spec.key,bytes})
}
fn restore_stage(memo:&StageMemo,output:&Path,cancel:&AtomicBool)->Result<(),String>{
    if cancel.load(Ordering::Relaxed){return Err("Cancelled".into());}
    let mut file=fs::File::create(output).map_err(|e|e.to_string())?;
    for chunk in memo.bytes.chunks(256*1024){
        if cancel.load(Ordering::Relaxed){return Err("Cancelled".into());}
        file.write_all(chunk).map_err(|e|e.to_string())?;
    }
    if cancel.load(Ordering::Relaxed){return Err("Cancelled".into());}
    Ok(())
}

fn same_worker(a:&Key,b:&Key)->bool{
    a.backend==b.backend&&a.python==b.python&&a.python_path==b.python_path&&a.device==b.device
        &&a.roots==b.roots&&a.models==b.models&&(a.backend==Backend::Qwen||a.action==b.action)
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
    labels:Option<StageMemo>,
    stem:Option<StageMemo>,
}
impl Pool{
    fn slot(&mut self,backend:Backend)->&mut Option<Worker>{
        match backend{Backend::Qwen=>&mut self.qwen,Backend::Demucs=>&mut self.demucs}
    }
    fn stage(&mut self,backend:Backend)->&mut Option<StageMemo>{
        match backend{Backend::Qwen=>&mut self.labels,Backend::Demucs=>&mut self.stem}
    }
    fn clear(&mut self){
        self.qwen.take();self.demucs.take();self.probe.take();self.labels.take();self.stem.take();
    }
    fn reap(&mut self){
        if self.qwen.as_mut().is_some_and(|w|!w.alive()){self.qwen.take();}
        if self.demucs.as_mut().is_some_and(|w|!w.alive()){self.demucs.take();}
    }
}
static POOL:Mutex<Pool>=Mutex::new(Pool{qwen:None,demucs:None,probe:None,labels:None,stem:None});

struct Worker{
    key:Key,
    child:Child,
    stdin:ChildStdin,
    scratch:Scratch,
    last_used:Instant,
    idle_seconds:u32,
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
    fn start(key:Key,idle_seconds:u32)->Result<Self,String>{
        let scratch=Scratch::new()?;
        let script=write_worker_scripts(&scratch)?;
        let log=fs::File::create(scratch.0.join("resident.log")).map_err(|e|e.to_string())?;
        let err=log.try_clone().map_err(|e|e.to_string())?;
        let mut cmd=Command::new(&key.python_path);
        cmd.arg("-u").arg(script).arg("resident").arg(&scratch.0).arg(idle_seconds.to_string())
            .env("PYTHONIOENCODING","utf-8").env_remove("PYTHONPATH").env_remove("PYTHONHOME")
            .stdin(Stdio::piped()).stdout(Stdio::from(log)).stderr(Stdio::from(err));
        #[cfg(windows)]
        {use std::os::windows::process::CommandExt;cmd.creation_flags(0x08000000);}
        let mut child=cmd.spawn().map_err(|e|e.to_string())?;
        let Some(stdin)=child.stdin.take()else{
            let _=child.kill();let _=child.wait();
            return Err("Cannot open resident worker command pipe".into());
        };
        Ok(Self{key,child,stdin,scratch,last_used:Instant::now(),idle_seconds})
    }
    fn alive(&mut self)->bool{
        // Leave a margin before the Python idle timeout to avoid racing it.
        self.last_used.elapsed()<Duration::from_secs(u64::from(self.idle_seconds.saturating_sub(5)))
            &&matches!(self.child.try_wait(),Ok(None))
    }
    fn reusable(&mut self,key:&Key,idle_seconds:u32)->bool{
        // Qwen uses independent lazy ASR and aligner components. Model
        // identities still must match; action mode alone is not a mismatch.
        same_worker(&self.key,key)&&self.idle_seconds==idle_seconds&&self.alive()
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
    Ok("Released resident Qwen and Demucs models and cached stage results.".into())
}
pub(super) fn run(config:&Config,args:&[OsString],cancel:&AtomicBool,timeout:Duration)->Result<String,String>{
    // Serialize all vocal Python stages, including RMVPE and downloads.
    let mut pool=lock_pool(cancel)?;
    pool.reap();
    let action=args.first().and_then(|s|s.to_str()).unwrap_or("");
    // Package updates can change both workers' imports. Model updates only
    // invalidate the corresponding backend. RMVPE verification is frequent.
    match action{
        "install"|"install_extra"|"install_downloader"=>pool.clear(),
        "download"|"transcribe_for_tifa"|"tifa_align"=>{pool.qwen.take();pool.labels.take();},
        "download_demucs"=>{pool.demucs.take();pool.stem.take();},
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
                    return Ok(format!("Reused successful runtime probe: {}",memo.message));
                }
            }
            let message=run_once(config,args,cancel,timeout)?;
            pool.probe=Some(ProbeMemo{python,args:args.to_vec(),message:message.clone(),checked:Instant::now()});
            return Ok(message);
        }
    }
    let Some(key)=worker_key(config,args)else{
        // Unknown model layout: use a cold process instead of an unsafe key.
        match action{
            "transcribe"|"align_text"=>{pool.qwen.take();pool.labels.take();},
            "separate"=>{pool.demucs.take();pool.stem.take();},
            _=>{},
        }
        return run_once(config,args,cancel,timeout);
    };
    // One-shot supports platform-native OsString arguments; JSON does not.
    if args.iter().any(|a|a.to_str().is_none()){
        pool.slot(key.backend).take();
        return run_once(config,args,cancel,timeout);
    }
    let backend=key.backend;
    // An inaccessible input should still get the original worker's normal
    // diagnostics, not make optional caching a new hard requirement.
    let spec=match stage_spec(&key,args,cancel){
        Ok(spec)=>spec,
        Err(e) if cancel.load(Ordering::Relaxed)=>return Err(e),
        Err(_)=>None,
    };
    if let Some(spec)=spec.as_ref(){
        let memo=pool.stage(backend);
        if let Some(memo)=memo.as_ref().filter(|m|m.key==spec.key){
            restore_stage(memo,&spec.output,cancel)?;
            let detail=match backend{Backend::Qwen=>"Reused timed lyrics for identical input/settings",Backend::Demucs=>"Reused separated vocal audio for identical input/settings"};
            publish(&worker_stage(args),detail);
            return Ok(detail.into());
        }
        // Drop the previous large result before allocating a replacement.
        memo.take();
    }else{pool.stage(backend).take();}
    let idle_seconds=config.reuse_idle_seconds.clamp(30,600);
    let slot=pool.slot(backend);
    if !slot.as_mut().is_some_and(|w|w.reusable(&key,idle_seconds)){
        slot.take();
        match Worker::start(key,idle_seconds){
            Ok(worker)=>*slot=Some(worker),
            Err(error)=>{
                publish(&worker_stage(args),&format!("Resident startup unavailable: {error}; using isolated process"));
                return run_once(config,args,cancel,timeout);
            }
        }
    }
    let outcome=slot.as_mut().expect("worker initialized").execute(args,cancel,timeout);
    let message=match outcome{
        Ok(Outcome::Done(message,true))=>message,
        Ok(Outcome::Done(message,false))=>{slot.take();message},
        Ok(Outcome::ColdRetry)=>{
            // No audio inference occurred before the reported restore failure.
            slot.take();
            publish(&worker_stage(args),"Model restore unavailable; restarting isolated inference");
            run_once(config,args,cancel,timeout)?
        }
        Err(error)=>{slot.take();return Err(error);}
    };
    if cancel.load(Ordering::Relaxed){return Err("Cancelled".into());}
    if let Some(spec)=spec{
        // Do not publish results if model files changed during inference.
        if worker_key(config,args).as_ref()==Some(&spec.key.model){
            *pool.stage(backend)=store_stage(spec,cancel);
        }
    }
    if cancel.load(Ordering::Relaxed){pool.stage(backend).take();return Err("Cancelled".into());}
    Ok(message)
}

#[cfg(test)]
mod tests{
    use super::*;
    fn fake_key(scratch:&Scratch,backend:Backend,action:&str)->Key{
        let python=scratch.0.join("fake-python");
        fs::write(&python,b"test").unwrap();
        Key{backend,action:action.into(),python:stamp(&python).unwrap(),python_path:python,
            device:"cpu".into(),roots:vec![],models:vec![]}
    }
    #[test]
    fn qwen_modes_share_worker_but_not_result_identity(){
        let scratch=Scratch::new().unwrap();
        let a=fake_key(&scratch,Backend::Qwen,"transcribe");
        let mut b=a.clone();
        b.action="align_text".into();
        assert!(same_worker(&a,&b));
        assert_ne!(a,b);
        b.device="cuda".into();
        assert!(!same_worker(&a,&b));
    }
    #[test]
    fn large_stem_requires_known_headroom(){
        assert!(allow_stem_size(128*1024*1024,None));
        assert!(!allow_stem_size(256*1024*1024,None));
        assert!(!allow_stem_size(256*1024*1024,Some(1024*1024*1024)));
        assert!(allow_stem_size(384*1024*1024,Some(2*1024*1024*1024)));
    }
    #[test]
    fn stage_identity_ignores_scratch_paths_but_tracks_actual_inputs(){
        let scratch=Scratch::new().unwrap();
        let model=fake_key(&scratch,Backend::Qwen,"transcribe");
        let audio=scratch.0.join("audio.wav");
        let same_audio=scratch.0.join("copy.wav");
        let pitch=scratch.0.join("pitch.npz");
        let lyrics=scratch.0.join("reference.txt");
        fs::write(&audio,b"audio").unwrap();
        fs::copy(&audio,&same_audio).unwrap();
        fs::write(&pitch,b"pitch").unwrap();
        fs::write(&lyrics,b"hello").unwrap();
        let cancel=AtomicBool::new(false);
        let mut args:Vec<OsString>=["transcribe","asr","aligner","","","cpu","English","smart","8","22","",""].into_iter().map(OsString::from).collect();
        args[3]=audio.into_os_string();
        args[4]=scratch.0.join("out.json").into_os_string();
        args[10]=pitch.clone().into_os_string();
        args[11]=lyrics.clone().into_os_string();
        let first=stage_spec(&model,&args,&cancel).unwrap().unwrap();
        args[3]=same_audio.into_os_string();
        args[4]=scratch.0.join("new-out.json").into_os_string();
        assert_eq!(first.key,stage_spec(&model,&args,&cancel).unwrap().unwrap().key);
        args[8]="9".into();
        assert_ne!(first.key,stage_spec(&model,&args,&cancel).unwrap().unwrap().key);
        args[8]="8".into();
        fs::write(&lyrics,b"world").unwrap();
        assert_ne!(first.key,stage_spec(&model,&args,&cancel).unwrap().unwrap().key);
        fs::write(&lyrics,b"hello").unwrap();
        fs::write(&pitch,b"other").unwrap();
        assert_ne!(first.key,stage_spec(&model,&args,&cancel).unwrap().unwrap().key);
        cancel.store(true,Ordering::Relaxed);
        assert!(stage_spec(&model,&args,&cancel).is_err());
    }
    #[test]
    fn stage_cache_validates_labels_and_never_publishes_cancelled_result(){
        let scratch=Scratch::new().unwrap();
        let model=fake_key(&scratch,Backend::Qwen,"align_text");
        let audio=scratch.0.join("audio.wav");
        let lyrics=scratch.0.join("lyrics.txt");
        let output=scratch.0.join("labels.json");
        fs::write(&audio,b"audio").unwrap();
        fs::write(&lyrics,b"hello").unwrap();
        let args=vec!["align_text".into(),"aligner".into(),audio.into_os_string(),lyrics.into_os_string(),
            output.clone().into_os_string(),"cpu".into(),"English".into()];
        let cancel=AtomicBool::new(false);
        let spec=||stage_spec(&model,&args,&cancel).unwrap().unwrap();
        fs::write(&output,b"not json").unwrap();
        assert!(store_stage(spec(),&cancel).is_none());
        fs::write(&output,br#"[{"start":0.0,"end":0.5,"text":"hello"}]"#).unwrap();
        let memo=store_stage(spec(),&cancel).unwrap();
        let restored=scratch.0.join("restored.json");
        restore_stage(&memo,&restored,&cancel).unwrap();
        assert_eq!(fs::read(&output).unwrap(),fs::read(&restored).unwrap());
        let pending=spec();
        cancel.store(true,Ordering::Relaxed);
        assert!(store_stage(pending,&cancel).is_none());
        assert!(restore_stage(&memo,&scratch.0.join("cancelled.json"),&cancel).is_err());
        assert!(!scratch.0.join("cancelled.json").exists());
    }
    #[test]
    fn stem_cache_rejects_non_wave_and_oversized_results(){
        let scratch=Scratch::new().unwrap();
        let model=fake_key(&scratch,Backend::Demucs,"separate");
        let audio=scratch.0.join("audio.wav");
        let output=scratch.0.join("vocals.wav");
        fs::write(&audio,b"audio").unwrap();
        let args=vec!["separate".into(),"root".into(),"htdemucs".into(),audio.into_os_string(),
            output.clone().into_os_string(),"cpu".into()];
        let cancel=AtomicBool::new(false);
        let spec=||stage_spec(&model,&args,&cancel).unwrap().unwrap();
        fs::write(&output,b"invalid audio").unwrap();
        assert!(store_stage(spec(),&cancel).is_none());
        fs::File::create(&output).unwrap().set_len(STEM_LIMIT+1).unwrap();
        assert!(store_stage(spec(),&cancel).is_none());
    }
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
