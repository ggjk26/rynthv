//! Explicitly selected Python environment, local model folders and cancellable worker.
use serde::{Deserialize, Serialize};
use std::{ffi::OsString, fs, io::{Read, Seek, SeekFrom}, path::{Path, PathBuf}, process::{Command, Stdio}, sync::atomic::{AtomicBool, Ordering}, time::{Duration, Instant}};

#[path="../inference/affine/device/python.rs"]
mod python_discovery;

/// Latest worker stage and bounded log excerpt. A job owns its own sink;
/// simultaneous editors never share a global progress stream.
#[derive(Clone,Debug,Default)]
pub struct WorkerProgress{
    pub stage:String,
    pub detail:String,
    pub metrics:Vec<StageMetric>,
    pub elapsed_seconds:f64,
}
#[derive(Clone,Debug)]
pub struct StageMetric{
    pub stage:String,
    pub seconds:f64,
    pub cache_hit:Option<bool>,
    pub success:bool,
    pub memory:String,
}
pub type ProgressSink=std::sync::Arc<std::sync::Mutex<WorkerProgress>>;
thread_local!{
    static PROGRESS:std::cell::RefCell<Option<ProgressSink>>=const{std::cell::RefCell::new(None)};
}
pub fn with_progress<T>(sink:ProgressSink,work:impl FnOnce()->T)->T{
    struct Restore(Option<ProgressSink>);
    impl Drop for Restore{
        fn drop(&mut self){PROGRESS.with(|p|{p.replace(self.0.take());});}
    }
    let _restore=Restore(PROGRESS.with(|p|p.replace(Some(sink))));
    let started=Instant::now();
    let result=work();
    PROGRESS.with(|p|{
        if let Some(sink)=p.borrow().as_ref(){
            if let Ok(mut state)=sink.lock(){state.elapsed_seconds=started.elapsed().as_secs_f64();}
        }
    });
    result
}
fn record_metric(stage:String,started:Instant,cache_hit:Option<bool>,success:bool,memory:String){
    PROGRESS.with(|p|{
        if let Some(sink)=p.borrow().as_ref(){
            if let Ok(mut state)=sink.lock(){
                if state.metrics.len()<128{
                    state.metrics.push(StageMetric{stage,seconds:started.elapsed().as_secs_f64(),cache_hit,success,memory});
                }
            }
        }
    });
}
fn publish(stage:&str,detail:&str){
    PROGRESS.with(|p|{
        if let Some(sink)=p.borrow().as_ref(){
            if let Ok(mut state)=sink.lock(){
                state.stage=stage.to_owned();
                state.detail=detail.chars().filter(|c|!c.is_control()).take(240).collect();
            }
        }
    });
}
fn log_tail(path:&Path,limit:u64)->Result<String,String>{
    let mut file=fs::File::open(path).map_err(|e|e.to_string())?;
    let size=file.metadata().map_err(|e|e.to_string())?.len();
    file.seek(SeekFrom::Start(size.saturating_sub(limit))).map_err(|e|e.to_string())?;
    let mut bytes=Vec::new();
    file.take(limit).read_to_end(&mut bytes).map_err(|e|e.to_string())?;
    Ok(String::from_utf8_lossy(&bytes).trim().to_owned())
}
fn worker_stage(args:&[OsString])->String{
    let action=args.first().map(|s|s.to_string_lossy()).unwrap_or_default();
    match action.as_ref(){
        "download"=>format!("Download: {}",args.get(1).map(|s|s.to_string_lossy()).unwrap_or_default()),
        "download_demucs"=>format!("Download: Demucs / {}",args.get(2).map(|s|s.to_string_lossy()).unwrap_or_default()),
        "download_rmvpe"=>"Download: RMVPE ONNX".into(),
        "separate"=>"Demucs: vocal separation".into(),
        "prepare_vocals"=>"Conditioning vocal audio".into(),
        "rmvpe"=>"RMVPE: pitch analysis".into(),
        "finalize_rmvpe"=>"RMVPE: finalizing pitch".into(),
        "transcribe"=>"Qwen: lyric recognition / alignment".into(),
        "converted_transcribe"=>"Vocal2Midi: converted Qwen lyric recognition".into(),
        "align_converted"=>"Qwen ForcedAligner: align converted ASR slices".into(),
        "align_text"=>"Qwen: aligning known lyrics".into(),
        _=>action.into_owned(),
    }
}

pub const MODELS: [&str; 3] = ["Qwen3-ASR-1.7B", "Qwen3-ASR-0.6B", "Qwen3-ForcedAligner-0.6B"];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub enabled: bool,
    pub auto_tempo: bool,
    pub vocaloid_profile: bool,
    pub python: PathBuf,
    pub root: PathBuf,
    /// Read-only discovery root, e.g. an existing Vocal2Midi installation.
    pub shared_models: PathBuf,
    /// Optional, explicitly trusted Vocal2Midi ASR runtime. The original
    /// Qwen ForcedAligner remains in RynthV's independent Python environment.
    pub converted_asr: bool,
    pub converted_root: PathBuf,
    pub converted_python: PathBuf,
    pub converted_model: PathBuf,
    pub converted_device: String,
    pub auto_download:bool,
    pub reuse_models:bool,
    pub reuse_idle_seconds:u32,
    pub asr_batch_size:u32,
    pub asr: usize,
    pub device: String,
    pub language: String,
    pub overrides: [PathBuf; 3],
    pub separation: bool,
    pub demucs_model: String,
    pub demucs_cache: PathBuf,
    pub rmvpe: bool,
    pub rmvpe_model: PathBuf,
    pub rmvpe_device: String,
    pub rmvpe_threshold: f32,
    pub mixed_vocals: bool,
    pub center_strength: f32,
    pub slice_mode:String,
    pub slice_min:u32,
    pub slice_max:u32,
    pub sliced_reference:bool,
    pub aligner:String,
    pub tifa_python:PathBuf,
    pub tifa_root:PathBuf,
    pub tifa_model:PathBuf,
    pub tifa_device:String,
    pub rosvot: bool,
    pub rosvot_python: PathBuf,
    pub rosvot_root: PathBuf,
    pub rosvot_threshold: f32,
}
impl Default for Config {
    fn default() -> Self {
        Self { enabled: false, auto_tempo: true, vocaloid_profile: false, python: PathBuf::new(), root: PathBuf::new(), shared_models: PathBuf::new(), converted_asr:false, converted_root:PathBuf::new(), converted_python:PathBuf::new(), converted_model:PathBuf::new(), converted_device:"cpu".into(), auto_download:true, reuse_models:true, reuse_idle_seconds:300, asr_batch_size:2, asr: 0, device: "auto".into(), language: "auto".into(), overrides: Default::default(), separation: false, demucs_model: "htdemucs".into(), demucs_cache: PathBuf::new(), rmvpe: false, rmvpe_model: PathBuf::new(), rmvpe_device: "cpu".into(), rmvpe_threshold: 0.03, mixed_vocals: false, center_strength: 0.65, slice_mode:"off".into(), slice_min:8, slice_max:22, sliced_reference:false, aligner:"qwen".into(), tifa_python:PathBuf::new(), tifa_root:PathBuf::new(), tifa_model:PathBuf::new(), tifa_device:"cpu".into(), rosvot: false, rosvot_python: PathBuf::new(), rosvot_root: PathBuf::new(), rosvot_threshold: 0.85 }
    }
}
impl Config {
    pub fn model_root(&self)->Result<PathBuf,String>{
        if !self.root.as_os_str().is_empty(){return absolute_path(&self.root);}
        installation_models()
    }
    fn roots(&self)->Vec<PathBuf>{
        let mut roots=Vec::new();
        let mut add=|p:PathBuf|{if p.is_absolute()&&!roots.contains(&p){roots.push(p);}};
        if let Ok(p)=self.model_root(){add(p.clone());add(p.join("vocal-midi"));}
        if let Ok(p)=absolute_path(&self.shared_models){
            add(p.clone());add(p.join("models"));add(p.join("experiments"));add(p.join("vocal-midi"));
        }
        if let Ok(p)=installation_models(){add(p.clone());add(p.join("vocal-midi"));}
        if let Ok(p)=crate::platform::config_directory(){add(p.join("models").join("vocal-midi"));}
        roots
    }
    fn qwen_destination(&self,index:usize)->Result<PathBuf,String>{
        let name=MODELS.get(index).ok_or("Unknown Qwen model")?;
        if !self.overrides[index].as_os_str().is_empty(){return absolute_path(&self.overrides[index]);}
        Ok(self.model_root()?.join(name))
    }
    pub fn model(&self,index:usize)->Result<PathBuf,String>{
        let target=self.qwen_destination(index)?;
        if !self.overrides[index].as_os_str().is_empty(){
            return Ok(resolve_qwen_folder(&target,MODELS[index]).unwrap_or(target));
        }
        if model_files_present(&target){return Ok(target);}
        let roots=self.roots();
        for root in &roots{
            if let Some(p)=resolve_qwen_folder(&root.join(MODELS[index]),MODELS[index]){return Ok(p);}
        }
        let repo=format!("models--Qwen--{}",MODELS[index]);
        for cache in cache_roots(&roots){
            if let Some(p)=main_snapshot(&cache,&repo).filter(|p|model_files_present(p)){return Ok(p);}
        }
        Ok(target)
    }
    pub fn demucs_path(&self)->Result<PathBuf,String>{
        if !self.demucs_cache.as_os_str().is_empty(){return absolute_path(&self.demucs_cache);}
        let target=self.model_root()?.join("demucs-4.1.0");
        if demucs_present_at(&target,self.demucs_name()){return Ok(target);}
        let roots=self.roots();
        for root in &roots{
            for p in [root.join("demucs-4.1.0"),root.join("demucs"),root.clone()]{
                if demucs_present_at(&p,self.demucs_name()){return Ok(p);}
            }
        }
        for cache in cache_roots(&roots){
            if cache.file_name().is_some_and(|n|n=="hub"){
                if let Some(p)=cache.parent().filter(|p|demucs_present_at(p,self.demucs_name())){return Ok(p.to_owned());}
            }
        }
        Ok(target)
    }
    pub fn demucs_name(&self)->&str{if self.demucs_model=="htdemucs_ft"{"htdemucs_ft"}else{"htdemucs"}}
    pub fn demucs_present(&self)->bool{self.demucs_path().is_ok_and(|p|demucs_present_at(&p,self.demucs_name()))}
    pub fn rmvpe_path(&self)->Result<PathBuf,String>{
        if !self.rmvpe_model.as_os_str().is_empty(){
            let path=absolute_path(&self.rmvpe_model)?;
            return Ok(if path.is_dir(){path.join("rmvpe.onnx")}else{path});
        }
        let target=self.model_root()?.join("rmvpe").join("rmvpe.onnx");
        if nonempty_file(&target){return Ok(target);}
        let roots=self.roots();
        for root in &roots{
            for p in [root.join("RMVPE").join("rmvpe.onnx"),root.join("rmvpe").join("rmvpe.onnx"),root.join("rmvpe.onnx")]{
                if nonempty_file(&p){return Ok(p);}
            }
        }
        for cache in cache_roots(&roots){
            if let Some(p)=main_snapshot(&cache,"models--lj1995--VoiceConversionWebUI").map(|p|p.join("rmvpe.onnx")).filter(|p|nonempty_file(p)){return Ok(p);}
        }
        Ok(target)
    }
    pub fn rmvpe_present(&self)->bool{self.rmvpe_path().is_ok_and(|p|nonempty_file(&p))}
    pub fn rosvot_path(&self) -> Result<PathBuf,String> {
        if self.rosvot_root.as_os_str().is_empty() { Ok(self.model_root()?.join("ROSVOT")) } else { Ok(self.rosvot_root.clone()) }
    }
    pub fn rosvot_present(&self) -> bool {
        self.rosvot_path().is_ok_and(|root| root.is_absolute() && root.join("inference/rosvot.py").is_file()
            && ["rosvot","rwbd","rmvpe"].iter().all(|name| root.join("checkpoints").join(name).join("model.pt").metadata().is_ok_and(|m|m.len()>0))
            && ["rosvot","rwbd"].iter().all(|name| root.join("checkpoints").join(name).join("config.yaml").is_file()))
            && !self.rosvot_python.as_os_str().is_empty() && self.rosvot_config().python_path().is_ok()
    }
    pub fn rosvot_config(&self) -> Self { let mut c = self.clone(); c.python = self.rosvot_python.clone(); c }
    pub fn converted_root_path(&self)->Result<PathBuf,String>{
        let root=if self.converted_root.as_os_str().is_empty(){&self.shared_models}else{&self.converted_root};
        let root=absolute_path(root)?;
        let root=if root.join("inference/qwen3asr_dml/runtime.py").is_file(){root}
            else if let Some(parent)=root.parent().filter(|p|p.join("inference/qwen3asr_dml/runtime.py").is_file()){parent.to_owned()}
            else{return Err("Select the trusted Vocal2Midi installation containing inference/qwen3asr_dml/runtime.py".into());};
        Ok(root)
    }
    pub fn converted_asr_path(&self)->Result<PathBuf,String>{
        if !self.converted_model.as_os_str().is_empty(){
            let path=absolute_path(&self.converted_model)?;
            return resolve_converted_folder(&path).ok_or_else(||format!("Missing converted ASR graph/decoder files at {}",path.display()));
        }
        let mut roots=self.roots();
        if let Ok(root)=self.converted_root_path(){roots.insert(0,root.join("models"));roots.insert(1,root.join("experiments"));}
        for root in roots {
            for candidate in [root.clone(),root.join("Qwen3-ASR-1.7B-dml"),root.join("Qwen3-ASR-0.6B-dml"),root.join("Qwen3-ASR-1.7B"),root.join("Qwen3-ASR-0.6B")]{
                if let Some(path)=resolve_converted_folder(&candidate){return Ok(path);}
            }
        }
        Err("No complete Vocal2Midi ONNX/GGUF ASR bundle found; select the converted ASR folder".into())
    }
    pub fn converted_python_path(&self)->Result<PathBuf,String>{
        if !self.converted_python.as_os_str().is_empty(){
            let path=absolute_path(&self.converted_python)?;
            return if path.is_file(){Ok(path)}else{Err(format!("Vocal2Midi Python not found: {}",path.display()))};
        }
        let root=self.converted_root_path()?;
        for relative in ["python/python.exe","python/python","python/python3",".venv/Scripts/python.exe",".venv/bin/python","venv/Scripts/python.exe","venv/bin/python"]{
            let path=root.join(relative);if path.is_file(){return Ok(path);}
        }
        Err("Select Vocal2Midi's Python interpreter; no bundled or virtual environment was found".into())
    }
    pub fn converted_status(&self)->Result<(),String>{
        self.converted_root_path()?;
        self.converted_asr_path()?;
        self.converted_python_path()?;
        if !matches!(self.converted_device.as_str(),"cpu"|"dml"){return Err("Converted ASR device must be CPU or DirectML".into());}
        Ok(())
    }
    pub fn converted_language_ready(&self)->bool{
        matches!(self.language.as_str(),"Chinese"|"Cantonese"|"Japanese"|"English"|"Korean"|"Spanish"|"French"|"German"|"Russian"|"Italian"|"Portuguese")
    }
    fn converted_config(&self)->Result<Self,String>{
        let mut c=self.clone();c.python=self.converted_python_path()?;c.device="cpu".into();c.reuse_models=false;Ok(c)
    }
    pub fn uses_tifa(&self)->bool{!self.converted_asr&&self.aligner=="tifa"}
    pub fn tifa_config(&self)->Self{let mut c=self.clone();c.python=self.tifa_python.clone();c}
    pub fn tifa_present(&self)->bool{!self.tifa_python.as_os_str().is_empty()&&self.tifa_config().python_path().is_ok()&&self.tifa_root.is_absolute()&&self.tifa_root.join("inference/TiFA/aligner.py").is_file()&&self.tifa_model.is_absolute()&&["config.json","vocabulary.json","spectrogram.onnx","prepare.onnx","score.onnx","select.onnx","model.onnx"].iter().all(|x|self.tifa_model.join(x).metadata().is_ok_and(|m|m.is_file()&&m.len()>0))}
    pub fn uses_sliced_reference(&self)->bool{!self.converted_asr&&!self.uses_tifa()&&self.sliced_reference&&matches!(self.language.as_str(),"English"|"Chinese"|"Japanese")&&(matches!(self.slice_mode.as_str(),"smart"|"energy")||self.vocaloid_profile)}
    fn required_qwen(&self,external_labels:bool,known_text:bool)->Vec<usize>{
        if external_labels||!self.enabled{return vec![];}
        if self.converted_asr{return vec![2];}
        if self.uses_tifa(){return vec![self.selected()];}
        if known_text&&!self.uses_sliced_reference(){vec![2]}else{vec![self.selected(),2]}
    }
    pub fn environment_ready(&self,external_labels:bool,known_text:bool)->bool{
        if known_text&&!external_labels&&(!self.enabled||self.language=="auto"){return false;}
        if self.enabled&&!external_labels&&!known_text&&self.converted_asr
            &&(self.converted_status().is_err()||!self.converted_language_ready()){return false;}
        if self.enabled&&!external_labels&&self.uses_tifa()&&
            (!self.tifa_present()||!matches!(self.language.as_str(),"English"|"Chinese"|"Japanese")
                ||!matches!(self.tifa_device.as_str(),"cpu"|"dml"|"cuda")||(known_text&&self.language!="English")){return false;}
        if self.rosvot&&!self.rosvot_present(){return false;}
        let needs_python=!self.required_qwen(external_labels,known_text).is_empty()
            ||self.separation||self.mixed_vocals||(self.rmvpe&&!self.rosvot);
        !needs_python||self.python_path().is_ok()
    }
    pub fn missing_models(&self,external_labels:bool,known_text:bool)->Vec<String>{
        let mut missing=Vec::new();
        if self.enabled&&!external_labels&&!known_text&&self.converted_asr&&self.converted_asr_path().is_err(){missing.push("Vocal2Midi converted ASR (local bundle)".into());}
        for i in self.required_qwen(external_labels,known_text){
            if !self.model(i).is_ok_and(|p|model_files_present(&p)){missing.push(MODELS[i].into());}
        }
        if self.separation&&!self.demucs_present(){missing.push(format!("Demucs / {}",self.demucs_name()));}
        if self.rmvpe&&!self.rosvot&&!self.rmvpe_present(){missing.push("RMVPE ONNX".into());}
        missing
    }
    pub fn pipeline_can_start(&self,external_labels:bool,known_text:bool)->bool{
        self.environment_ready(external_labels,known_text)&&(self.auto_download||self.pipeline_ready(external_labels,known_text))
    }
    pub fn pipeline_ready(&self, external_labels: bool, known_text: bool) -> bool {
        (if external_labels||!self.enabled{!known_text||external_labels}else if self.uses_tifa(){self.ready()&&(!known_text||self.language=="English")}else{
            (!known_text || (self.python_path().is_ok() && self.language != "auto" && self.model(2).is_ok_and(|p| model_files_present(&p)) && (!self.uses_sliced_reference() || self.ready())))
            && (known_text || self.ready())
        })
            && (!self.separation || (self.python_path().is_ok() && self.demucs_present()))
            && (!self.mixed_vocals || self.python_path().is_ok())
            && (if self.rosvot { self.rosvot_present() } else { !self.rmvpe || (self.python_path().is_ok() && self.rmvpe_present()) })
    }
    pub fn selected(&self) -> usize { self.asr.min(1) }
    /// The downloader does not use the selected inference interpreter exclusively.
    pub fn downloader_python_paths(&self) -> Vec<PathBuf> {
        let mut paths=Vec::new();
        #[cfg(windows)]
        if let Ok(exe)=std::env::current_exe(){
            if let Some(dir)=exe.parent(){
                for folder in ["python314","python312"]{
                    paths.push(dir.join("runtime").join(folder).join("python.exe"));
                }
            }
        }
        paths.extend(python_discovery::candidates_for(&self.python,&self.device));
        paths.extend(python_discovery::candidates_for(Path::new(""),&self.device));
        let mut seen=std::collections::HashSet::new();
        paths.retain(|p|p.is_absolute()&&p.is_file()&&seen.insert(p.clone()));
        paths
    }
    pub fn discovered_python_paths(&self) -> Vec<PathBuf> {
        python_discovery::candidates_for(&self.python, &self.device).into_iter()
            .filter(|p|p.is_absolute()&&p.is_file()).collect()
    }
    pub fn python_path(&self) -> Result<PathBuf, String> {
        python_discovery::candidates_for(&self.python, &self.device).into_iter()
            .find(|p|p.is_absolute()&&p.is_file())
            .ok_or_else(||"No Python executable found. Select Python 3.10–3.13 or install a dedicated environment.".into())
    }
    pub fn ready(&self) -> bool {
        self.python_path().is_ok()
            && if self.converted_asr{self.converted_status().is_ok()&&self.converted_language_ready()&&self.model(2).is_ok_and(|p|model_files_present(&p))}
            else if self.model(self.selected()).is_err()||!self.model(self.selected()).is_ok_and(|p|model_files_present(&p)){false}
            else if self.uses_tifa(){self.tifa_present()&&matches!(self.language.as_str(),"English"|"Chinese"|"Japanese")&&matches!(self.tifa_device.as_str(),"cpu"|"dml"|"cuda")}else{self.model(2).is_ok_and(|p|model_files_present(&p))}
    }
}

fn installation_models()->Result<PathBuf,String>{
    let exe=std::env::current_exe().map_err(|e|format!("Cannot locate RynthV executable: {e}"))?;
    Ok(exe.parent().ok_or("RynthV executable has no parent directory")?.join("models"))
}
fn absolute_path(path:&Path)->Result<PathBuf,String>{
    if !path.is_absolute(){return Err("Model path must be absolute".into());}
    Ok(path.to_owned())
}
fn nonempty_file(path:&Path)->bool{path.metadata().is_ok_and(|m|m.is_file()&&m.len()>0)}
fn cache_roots(roots:&[PathBuf])->Vec<PathBuf>{
    let mut out=Vec::new();
    let mut add=|p:PathBuf|{if p.is_absolute()&&!out.contains(&p){out.push(p);}};
    for r in roots{add(r.clone());add(r.join("hub"));}
    for key in ["HF_HUB_CACHE","HUGGINGFACE_HUB_CACHE"]{
        if let Some(p)=std::env::var_os(key){add(PathBuf::from(p));}
    }
    if let Some(p)=std::env::var_os("HF_HOME"){add(PathBuf::from(p).join("hub"));}
    if let Some(p)=std::env::var_os("XDG_CACHE_HOME"){add(PathBuf::from(p).join("huggingface").join("hub"));}
    for key in ["HOME","USERPROFILE"]{
        if let Some(p)=std::env::var_os(key){add(PathBuf::from(p).join(".cache").join("huggingface").join("hub"));}
    }
    out
}
fn main_snapshot(cache:&Path,repo:&str)->Option<PathBuf>{
    let root=cache.join(repo);
    let mut data=String::new();
    fs::File::open(root.join("refs/main")).ok()?.take(128).read_to_string(&mut data).ok()?;
    let hash=data.trim();
    if hash.len()!=40||!hash.bytes().all(|b|b.is_ascii_hexdigit()){return None;}
    let snapshot=root.join("snapshots").join(hash);
    snapshot.is_dir().then_some(snapshot)
}
fn demucs_present_at(root:&Path,name:&str)->bool{
    let repo=if name=="htdemucs_ft"{"models--adefossez--HTDemucs-ft"}else{"models--adefossez--HTDemucs"};
    main_snapshot(&root.join("hub"),repo).is_some_and(|snapshot|
        snapshot.join(format!("{name}.yaml")).is_file()
        &&(if name=="htdemucs_ft"{&["f7e0c4bc","d12395a8","92cfc3b6","04573f0d"][..]}else{&["955717e8"][..]})
            .iter().all(|sig|nonempty_file(&snapshot.join(format!("{sig}.safetensors")))))
}

/// Resolve only well-known layouts (no arbitrary recursive filesystem scan).
/// An explicit HF repository directory or snapshots directory is accepted.
fn resolve_qwen_folder(path:&Path,name:&str)->Option<PathBuf>{
    for candidate in [path.to_owned(),path.join(name),path.join("models").join(name)]{
        if model_files_present(&candidate){return Some(candidate);}
    }
    let repo=format!("models--Qwen--{name}");
    for candidate in [path.to_owned(),path.join(&repo),path.join("hub").join(&repo)]{
        if candidate.file_name().is_some_and(|n|n==repo.as_str()){
            if let Some(parent)=candidate.parent(){
                if let Some(p)=main_snapshot(parent,&repo).filter(|p|model_files_present(p)){return Some(p);}
            }
        }
        let snapshots=if candidate.file_name().is_some_and(|n|n=="snapshots"){candidate}else{candidate.join("snapshots")};
        let mut matches:Vec<_>=fs::read_dir(snapshots).ok().into_iter().flatten().take(256).filter_map(Result::ok)
            .filter(|e|e.file_name().to_str().is_some_and(|n|n.len()==40&&n.bytes().all(|b|b.is_ascii_hexdigit())))
            .map(|e|e.path()).filter(|p|model_files_present(p)).collect();
        if matches.len()==1{return matches.pop();}
    }
    None
}

/// Match the actual graph names consumed by Vocal2Midi's Qwen runtime.
fn resolve_converted_folder(path:&Path)->Option<PathBuf>{
    let path=if path.is_file(){path.parent()?}else{path};
    let complete=|p:&Path|{
        let has=|name:&str|nonempty_file(&p.join(name));
        let gguf=["qwen3_asr_llm.f16.gguf","qwen3_asr_llm.q4_k.gguf"].iter().any(|x|has(x))
            && ["fp16","int4"].iter().any(|suffix|has(&format!("qwen3_asr_encoder_frontend.{suffix}.onnx"))&&has(&format!("qwen3_asr_encoder_backend.{suffix}.onnx")));
        let split=has("embed_tokens.bin")&&has("tokenizer.json")
            && ["encoder.int4.onnx","encoder.int8.onnx","encoder.fp16.onnx","encoder.onnx"].iter().any(|x|has(x))
            && ["int4","int8","fp16",""].iter().any(|suffix|has(&format!("decoder_init.{suffix}.onnx"))&&has(&format!("decoder_step.{suffix}.onnx")));
        gguf||split
    };
    let sibling=path.file_name().map(|name|path.with_file_name(format!("{}-dml",name.to_string_lossy())));
    [Some(path.to_owned()),Some(path.join("dml_cpu")),sibling].into_iter().flatten().find(|p|complete(p))
}

/// Distinguish a converted inference graph from an incomplete original model.
pub fn model_status(path:&Path)->String{
    if model_files_present(path){return "PyTorch weights/config found".into();}
    if resolve_converted_folder(path).is_some(){return "Vocal2Midi ONNX/GGUF ASR bundle found. Select the converted ASR backend to use it.".into();}
    if !path.exists(){return "Model directory does not exist".into();}
    if fs::read_dir(path).ok().into_iter().flatten().take(256).filter_map(Result::ok)
        .any(|e|e.path().extension().is_some_and(|x|x=="onnx"||x=="gguf")){
        return "ONNX/GGUF model detected (Vocal2Midi converted runtime); this Qwen PyTorch backend requires original weights".into();
    }
    if !path.join("config.json").is_file(){return "Missing config.json; select the actual model directory or HF snapshot".into();}
    let index=path.join("model.safetensors.index.json");
    if let Ok(value)=bounded_json(&index){
        if let Some(weights)=value.get("weight_map").and_then(|v|v.as_object()){
            let missing:std::collections::BTreeSet<_>=weights.values().filter_map(|v|v.as_str())
                .filter(|name|Path::new(name).components().count()==1&&!nonempty_file(&path.join(name))).collect();
            if !missing.is_empty(){return format!("Missing weight shards: {}",missing.into_iter().take(12).collect::<Vec<_>>().join(", "));}
        }
    }
    "Missing model.safetensors or valid weight index".into()
}

// Presence check, not an integrity or successful inference guarantee.
pub fn model_files_present(path: &Path) -> bool {
    if !path.join("config.json").is_file() { return false; }
    if nonempty_file(&path.join("model.safetensors")) { return true; }
    let Ok(index) = fs::read(path.join("model.safetensors.index.json")) else { return false; };
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(&index) else { return false; };
    let Some(weights) = value.get("weight_map").and_then(|v| v.as_object()) else { return false; };
    !weights.is_empty() && weights.values().all(|v| v.as_str().is_some_and(|name| {
        let name = Path::new(name);
        name.components().count() == 1 && name.extension().is_some_and(|e| e == "safetensors")
            && nonempty_file(&path.join(name))
    }))
}

// Structural check on the worker only: never read multi-MB headers
// each GUI frame. Does not hash tensor payloads or execute model code.
fn check_safetensors(path:&Path)->Result<(),String>{
    let mut file=fs::File::open(path).map_err(|e|e.to_string())?;
    let size=file.metadata().map_err(|e|e.to_string())?.len();
    let mut raw=[0u8;8];
    file.read_exact(&mut raw).map_err(|e|e.to_string())?;
    let len=u64::from_le_bytes(raw);
    if !(2..=16*1024*1024).contains(&len)||size<8+len{return Err("Invalid or truncated safetensors header".into());}
    let mut bytes=vec![0u8;len as usize];
    file.read_exact(&mut bytes).map_err(|e|e.to_string())?;
    let value:serde_json::Value=serde_json::from_slice(&bytes).map_err(|e|e.to_string())?;
    let tensors=value.as_object().ok_or("Invalid tensor header")?;
    let payload=size-8-len;
    let mut ranges=Vec::new();
    for (name,tensor) in tensors{
        if name=="__metadata__"{continue;}
        let offsets=tensor.get("data_offsets").and_then(|v|v.as_array()).filter(|v|v.len()==2).ok_or("Missing tensor offsets")?;
        let a=offsets[0].as_u64().ok_or("Invalid tensor start")?;
        let b=offsets[1].as_u64().ok_or("Invalid tensor end")?;
        if a>b||b>payload{return Err("Tensor extends outside weight file".into());}
        ranges.push((a,b));
    }
    if ranges.is_empty(){return Err("No tensors in weight file".into());}
    ranges.sort_unstable();
    let mut end=0;
    for (a,b) in ranges{if a!=end{return Err("Overlapping or noncontiguous tensor payload".into());}end=b;}
    if end!=payload{return Err("Weight payload size does not match tensor offsets".into());}
    Ok(())
}
fn bounded_json(path:&Path)->Result<serde_json::Value,String>{
    let mut bytes=Vec::new();
    fs::File::open(path).map_err(|e|e.to_string())?.take(16*1024*1024+1).read_to_end(&mut bytes).map_err(|e|e.to_string())?;
    if bytes.len()>16*1024*1024{return Err("Model JSON exceeds 16 MiB".into());}
    let value:serde_json::Value=serde_json::from_slice(&bytes).map_err(|e|e.to_string())?;
    if !value.is_object(){return Err("Model JSON must be an object".into());}
    Ok(value)
}
fn verify_qwen(path:&Path,cancel:&AtomicBool)->Result<(),String>{
    let check=||{
        if !model_files_present(path){return Err(model_status(path));}
        bounded_json(&path.join("config.json"))?;
        let single=path.join("model.safetensors");
        if single.is_file(){return check_safetensors(&single);}
        let index=bounded_json(&path.join("model.safetensors.index.json"))?;
        let map=index.get("weight_map").and_then(|v|v.as_object()).filter(|v|!v.is_empty()).ok_or("Missing weight map")?;
        let mut shards=std::collections::BTreeSet::new();
        for value in map.values(){
            let name=Path::new(value.as_str().ok_or("Invalid shard name")?);
            if !matches!(name.components().next(),Some(std::path::Component::Normal(_)))||name.components().count()!=1||name.extension().is_none_or(|e|e!="safetensors"){
                return Err("Invalid shard path".into());
            }
            shards.insert(name);
        }
        for name in shards{
            if cancel.load(Ordering::Relaxed){return Err("Cancelled".into());}
            check_safetensors(&path.join(name))?;
        }
        Ok::<(),String>(())
    };
    check().map_err(|e|if cancel.load(Ordering::Relaxed){"Cancelled".into()}else{format!("Model structure check failed at {}: {e}. Select a complete model or download into a fresh directory; existing files were not overwritten.",path.display())})
}
fn verify_required(config:&Config,external_labels:bool,known_text:bool,cancel:&AtomicBool)->Result<(),String>{
    for i in config.required_qwen(external_labels,known_text){
        if cancel.load(Ordering::Relaxed){return Err("Cancelled".into());}
        publish(&format!("Verify: {}",MODELS[i]),"");
        verify_qwen(&config.model(i)?,cancel)?;
    }
    Ok(())
}

#[derive(Clone, Copy, Debug)]
pub enum Action { ReleaseResident, PrepareEnabled, TifaProbe, Probe, Install, InstallDownloader, Download(usize), DownloadManaged(usize), DownloadPair, ProbeExtra, InstallDemucs, DownloadDemucs, DownloadDemucsManaged, InstallRmvpe, DownloadRmvpe, DownloadRmvpeManaged, RosvotSource, RosvotWeights, RosvotHelper, RosvotProbe }

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Result<Self, String> {
        let path = std::env::temp_dir().join(format!("rynthv-qwen-{}",uuid::Uuid::new_v4()));
        fs::create_dir(&path).map_err(|e| e.to_string())?;
        Ok(Self(path))
    }
}
impl Drop for Scratch { fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); } }

fn arg(s: &str) -> OsString { s.into() }
#[path="resident.rs"]
mod resident;

fn run(config: &Config, args: &[OsString], cancel: &AtomicBool, timeout: Duration) -> Result<String,String> {
    let start=Instant::now();
    let result=resident::run(config,args,cancel,timeout);
    let action=args.first().and_then(|s|s.to_str()).unwrap_or("");
    if action!="rmvpe"{
        let eligible=matches!(action,"separate"|"transcribe"|"align_text"|"probe_runtime");
        let message=result.as_ref().map(String::as_str).unwrap_or("");
        let hit=eligible.then(||message.starts_with("Reused ")||message.starts_with("Reusing recent successful runtime check"));
        let memory=message.lines().rev().find_map(|line|line.strip_prefix("RYNTHV_METRICS ")).unwrap_or("").chars().take(240).collect();
        record_metric(worker_stage(args),start,hit,result.is_ok(),memory);
    }
    result
}

fn write_worker_scripts(scratch:&Scratch)->Result<PathBuf,String>{
    let script=scratch.0.join("qwen.py");
    fs::write(&script,include_bytes!("qwen.py")).map_err(|e|e.to_string())?;
    fs::write(scratch.0.join("slicing.py"),include_bytes!("slicing.py")).map_err(|e|e.to_string())?;
    fs::write(scratch.0.join("lyrics_match.py"),include_bytes!("lyrics_match.py")).map_err(|e|e.to_string())?;
    fs::write(scratch.0.join("tifa_bridge.py"),include_bytes!("tifa_bridge.py")).map_err(|e|e.to_string())?;
    Ok(script)
}

fn run_once(config: &Config, args: &[OsString], cancel: &AtomicBool, timeout: Duration) -> Result<String,String> {
    if cancel.load(Ordering::Relaxed) { return Err("Cancelled".into()); }
    let python = config.python_path()?;
    let scratch = Scratch::new()?;
    let log = scratch.0.join("worker.log");
    let stdout = fs::File::create(&log).map_err(|e| e.to_string())?;
    let stderr = stdout.try_clone().map_err(|e| e.to_string())?;
    let mut cmd = Command::new(python);
    // Windows CreateProcess limits the command line to 32767 UTF-16
    // characters. The embedded worker already exceeds that size.
    let script=write_worker_scripts(&scratch)?;
    cmd.arg("-u").arg(&script).args(args)
        .env("PYTHONIOENCODING","utf-8").env_remove("PYTHONPATH").env_remove("PYTHONHOME")
        .stdin(Stdio::null()).stdout(Stdio::from(stdout)).stderr(Stdio::from(stderr));
    #[cfg(windows)]
    { use std::os::windows::process::CommandExt; cmd.creation_flags(0x08000000); }
    let stage=worker_stage(args);
    publish(&stage,"");
    let mut child = cmd.spawn().map_err(|e| format!("Cannot start Qwen Python: {e}"))?;
    let start = Instant::now();
    let mut last_progress=start;
    let status = loop {
        if cancel.load(Ordering::Relaxed) || start.elapsed() > timeout {
            let _ = child.kill(); let _ = child.wait();
            return Err(if cancel.load(Ordering::Relaxed) { "Cancelled".into() } else { "Qwen worker timed out".into() });
        }
        if last_progress.elapsed()>=Duration::from_millis(750){
            last_progress=Instant::now();
            if let Ok(log)=log_tail(&log,4096){
                let last=log.lines().rev().map(str::trim).find(|s|!s.is_empty()).unwrap_or("");
                publish(&stage,last);
            }
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(e) => { let _ = child.kill(); let _ = child.wait(); return Err(e.to_string()); }
        }
    };
    let message=log_tail(&log,16_384)?;
    if !status.success() { Err(format!("Qwen worker failed ({status}):\n{message}")) } else { Ok(message) }
}

fn requirements(config:&Config, external_labels:bool,known_text:bool)->String{
    let mut req=Vec::new();
    if !config.required_qwen(external_labels,known_text).is_empty(){req.push("qwen");}
    if config.separation{req.push("demucs");}
    if config.rmvpe&&!config.rosvot{req.push("rmvpe_onnx");}
    if config.mixed_vocals||config.separation||config.rmvpe{req.extend(["soundfile","scipy"]);}
    req.join(",")
}
fn diagnostic_tail(error:&str)->String{
    // Keep the final exception rather than truncating it halfway through the traceback.
    let tail: String=error.chars().rev().take(1200).collect::<Vec<_>>().into_iter().rev().collect();
    tail
}
fn resolve_downloader(config:&Config,install:bool,cancel:&AtomicBool)->Result<Config,String>{
    let mut errors=Vec::new();
    for path in config.downloader_python_paths(){
        if cancel.load(Ordering::Relaxed){return Err("Cancelled".into());}
        let mut selected=config.clone();
        selected.python=path.clone();
        publish("Discover model downloader",&path.display().to_string());
        match run(&selected,&[arg("probe_downloader"),arg(if install{"install"}else{"download"})],cancel,Duration::from_secs(30)){
            Ok(message)=>{publish("Model downloader",&message);return Ok(selected);}
            Err(error)=>errors.push(format!("{}: {}",path.display(),diagnostic_tail(&error))),
        }
    }
    Err(format!("No model downloader available. Python 3.10–3.14 is supported for downloads independently of inference. In Runtime settings click Install model downloader; inference still requires a compatible Python 3.12 environment.\n{}",errors.join("\n")))
}
fn resolve_runtime(config:&Config,required:&str,cancel:&AtomicBool)->Result<Config,String>{
    let mut errors=Vec::new();
    for path in python_discovery::candidates_for(&config.python,&config.device){
        if cancel.load(Ordering::Relaxed){return Err("Cancelled".into());}
        if !path.is_absolute()||!path.is_file(){continue;}
        let mut selected=config.clone();
        selected.python=path.clone();
        publish("Discover Python",&path.display().to_string());
        match run(&selected,&[arg("probe_runtime"),arg(&config.device),arg(&config.rmvpe_device),arg(required)],cancel,Duration::from_secs(30)){
            Ok(message)=>{publish("Python environment",&message);return Ok(selected);}
            Err(error)=>errors.push(format!("{}: {}",path.display(),diagnostic_tail(&error))),
        }
    }
    Err(format!("No compatible Python environment (requirements: {required}). Select Python 3.12 or clear the manual interpreter to enable automatic discovery. Windows packages include runtime\\python312\\python.exe and optional runtime\\cuda312\\python.exe.\n{}",errors.join("\n")))
}
pub fn manage(config: &Config, action: Action, cancel: &AtomicBool) -> Result<String,String> {
    let resolved;
    let config={
        let required=match action{
            Action::PrepareEnabled=>return prepare_models(config,false,false,cancel),
            Action::ReleaseResident|Action::TifaProbe|Action::RosvotSource|Action::RosvotWeights|Action::RosvotHelper|Action::RosvotProbe=>None,
            Action::Probe=>Some("qwen"),
            Action::Install|Action::InstallDemucs=>Some("torch"),
            Action::InstallDownloader|Action::Download(_)|Action::DownloadManaged(_)|Action::DownloadPair|
            Action::DownloadRmvpe|Action::DownloadRmvpeManaged|Action::DownloadDemucs|Action::DownloadDemucsManaged=>{
                resolved=resolve_downloader(config,matches!(action,Action::InstallDownloader),cancel)?;
                return manage_resolved(&resolved,action,cancel);
            },
            Action::ProbeExtra=>Some(""),
            Action::InstallRmvpe=>Some(""),
        };
        if let Some(required)=required{resolved=resolve_runtime(config,required,cancel)?;&resolved}else{config}
    };
    manage_resolved(config,action,cancel)
}
fn manage_resolved(config:&Config,action:Action,cancel:&AtomicBool)->Result<String,String>{
    let download = |index: usize, managed:bool| -> Result<String,String> {
        let name = MODELS.get(index).ok_or("Unknown model")?;
        let path=if managed{config.model_root()?.join(name)}else{config.qwen_destination(index)?};
        let found=if managed{path.clone()}else{config.model(index)?};
        if model_files_present(&found){
            publish(&format!("Verify: {name}"),"");
            match verify_qwen(&found,cancel){
                Ok(())=>return Ok(format!("Model structure verified: {}",found.display())),
                Err(error)=>{
                    if cancel.load(Ordering::Relaxed)||found!=path||(!managed&&!config.overrides[index].as_os_str().is_empty())
                        ||fs::symlink_metadata(&path).map_or(true,|m|!m.is_dir()||m.file_type().is_symlink()){return Err(error);}
                    // Repair only the default managed destination; never rewrite external caches.
                    let staging=path.with_file_name(format!("{name}.repair"));
                    if fs::symlink_metadata(&staging).is_ok_and(|m|!m.is_dir()||m.file_type().is_symlink()){return Err("Unsafe repair staging directory".into());}
                    run(config,&[arg("download"),arg(name),staging.as_os_str().to_owned()],cancel,Duration::from_secs(7200))?;
                    verify_qwen(&staging,cancel)?;
                    if cancel.load(Ordering::Relaxed){return Err("Cancelled".into());}
                    let backup=path.with_file_name(format!("{name}.corrupt-{}",uuid::Uuid::new_v4()));
                    fs::rename(&path,&backup).map_err(|e|e.to_string())?;
                    if let Err(e)=fs::rename(&staging,&path){
                        let restored=fs::rename(&backup,&path);
                        return Err(format!("Repair publication failed: {e}; rollback: {restored:?}; backup: {}",backup.display()));
                    }
                    return Ok(format!("Repaired {name}; original preserved at {}",backup.display()));
                }
            }
        }
        if !managed&&!config.overrides[index].as_os_str().is_empty(){
            return Err(format!("{}: {}. Select a compatible existing model, or choose a managed download folder.",found.display(),model_status(&found)));
        }
        if fs::symlink_metadata(&path).is_ok_and(|m|!m.is_dir()||m.file_type().is_symlink()){
            return Err(format!("Unsafe download destination: {}",path.display()));
        }
        fs::create_dir_all(&path).map_err(|e|format!("Cannot create download directory {}: {e}. Choose a writable custom directory.",path.display()))?;
        let message = run(config, &[arg("download"),arg(name),path.as_os_str().to_owned()],cancel,Duration::from_secs(7200))
            .map_err(|e|format!("Download {name} to {} failed: {e}",path.display()))?;
        if !model_files_present(&path) { return Err(format!("Download ended at {}: {}",path.display(),model_status(&path))); }
        publish(&format!("Verify: {name}"),"");
        verify_qwen(&path,cancel)?;
        Ok(message)
    };
    match action {
        Action::ReleaseResident=>{
            let message=resident::release(cancel)?;
            if let Ok(mut cache)=PITCH_CACHE.lock(){cache.take();}
            Ok(message)
        },
        Action::PrepareEnabled=>prepare_models(config,false,false,cancel),
        Action::TifaProbe => run(&config.tifa_config(),&[arg("tifa_probe"),config.tifa_root.as_os_str().to_owned(),config.tifa_model.as_os_str().to_owned(),arg(&config.tifa_device)],cancel,Duration::from_secs(600)),
        Action::Probe => run(config,&[arg("probe"),arg(&config.device)],cancel,Duration::from_secs(120)),
        Action::Install => run(config,&[arg("install")],cancel,Duration::from_secs(1800)),
        Action::InstallDownloader => run(config,&[arg("install_downloader")],cancel,Duration::from_secs(600)),
        Action::Download(i) => download(i,false),
        Action::DownloadManaged(i) => download(i,true),
        Action::DownloadPair => if config.uses_tifa(){download(config.selected(),true)}else{Ok(format!("{}\n{}",download(config.selected(),true)?,download(2,true)?))},
        Action::ProbeExtra => run(config,&[arg("probe_extra")],cancel,Duration::from_secs(120)),
        Action::InstallDemucs => run(config,&[arg("install_extra"),arg("demucs")],cancel,Duration::from_secs(1800)),
        Action::InstallRmvpe => run(config,&[arg("install_extra"),arg("rmvpe")],cancel,Duration::from_secs(1800)),
        Action::DownloadDemucs|Action::DownloadDemucsManaged => {
            let path=if matches!(action,Action::DownloadDemucsManaged){config.model_root()?.join("demucs-4.1.0")}else{config.demucs_path()?};
            fs::create_dir_all(&path).map_err(|e|format!("Cannot create Demucs download folder {}: {e}",path.display()))?;
            let message=run(config,&[arg("download_demucs"),path.as_os_str().to_owned(),arg(config.demucs_name())],cancel,Duration::from_secs(7200))
                .map_err(|e|format!("Demucs download to {} failed: {e}",path.display()))?;
            if !demucs_present_at(&path,config.demucs_name()){return Err(format!("Demucs download ended but required YAML / safetensors files are missing at {}",path.display()));}
            Ok(message)
        },
        Action::DownloadRmvpe|Action::DownloadRmvpeManaged => {
            let force=matches!(action,Action::DownloadRmvpeManaged);
            let path=if force{config.model_root()?.join("rmvpe").join("rmvpe.onnx")}else{config.rmvpe_path()?};
            if !force&&!config.rmvpe_model.as_os_str().is_empty()&&!path.is_file(){return Err("Explicit RMVPE model path is missing; choose a managed download folder.".into());}
            let managed=force||(config.rmvpe_model.as_os_str().is_empty()&&path==config.model_root()?.join("rmvpe").join("rmvpe.onnx"));
            if path.is_file(){
                publish("Verify: RMVPE ONNX","Checking SHA-256 locally");
                let hash=fingerprint(&path,cancel)?;
                let hex:String=hash.iter().map(|byte|format!("{byte:02x}")).collect::<Vec<_>>().join("");
                if hex=="5370e71ac80af8b4b7c793d27efd51fd8bf962de3a7ede0766dac0befa3660fd"{
                    return Ok(format!("RMVPE verified: {}",path.display()));
                }
            }
            run(config,&[arg("download_rmvpe"),path.as_os_str().to_owned(),arg(if managed{"1"}else{"0"})],cancel,Duration::from_secs(7200))
                .map_err(|e|format!("RMVPE download to {} failed: {e}",path.display()))
        },
        Action::RosvotSource => run(&config.rosvot_config(),&[arg("rosvot_setup"),config.rosvot_path()?.into_os_string(),arg("source")],cancel,Duration::from_secs(1800)),
        Action::RosvotWeights => run(&config.rosvot_config(),&[arg("rosvot_setup"),config.rosvot_path()?.into_os_string(),arg("weights")],cancel,Duration::from_secs(7200)),
        Action::RosvotHelper => run(&config.rosvot_config(),&[arg("rosvot_install_helper")],cancel,Duration::from_secs(1800)),
        Action::RosvotProbe => run(&config.rosvot_config(),&[arg("rosvot_probe"),config.rosvot_path()?.into_os_string()],cancel,Duration::from_secs(120)),
    }
}

pub fn prepare_models(config:&Config,external_labels:bool,known_text:bool,cancel:&AtomicBool)->Result<String,String>{
    // Preparation acquires files only. Inference dependencies are checked when a conversion starts.
    let mut messages=Vec::new();
    let check=||if cancel.load(Ordering::Relaxed){Err("Cancelled".to_owned())}else{Ok(())};
    for i in config.required_qwen(external_labels,known_text){
        check()?;
        let found=config.model(i)?;
        if !model_files_present(&found)||verify_qwen(&found,cancel).is_err(){messages.push(manage(config,Action::Download(i),cancel)?);}
    }
    check()?;
    if config.separation&&!config.demucs_present(){
        messages.push(manage(config,Action::DownloadDemucs,cancel)?);
        if !config.demucs_present(){return Err("Demucs download finished but its cache is incomplete".into());}
    }
    check()?;
    // A local ONNX model is not necessarily byte-identical to the
    // canonical download. Let the RMVPE runtime validate its graph.
    if config.rmvpe&&!config.rosvot&&!config.rmvpe_present(){
        messages.push(manage(config,Action::DownloadRmvpe,cancel)?);
        if !config.rmvpe_present(){return Err("RMVPE download finished but the ONNX file is missing".into());}
    }
    check()?;
    if !config.missing_models(external_labels,known_text).is_empty(){return Err("Required models are still incomplete; check the configured paths".into());}
    verify_required(config,external_labels,known_text,cancel)?;
    if messages.is_empty(){Ok("All required models are present; no downloads needed.".into())}else{Ok(messages.join("\n"))}
}

// Cache just one immutable raw RMVPE result, not resident GPU models.
#[derive(PartialEq, Eq)]
struct PitchKey{
    audio:[u8;32], model:[u8;32], python:PathBuf, provider:String, threshold:u32, mixed:bool, synthetic:bool,
}
static PITCH_CACHE:std::sync::Mutex<Option<(PitchKey,Vec<u8>)>>=std::sync::Mutex::new(None);
fn fingerprint(path:&Path,cancel:&AtomicBool)->Result<[u8;32],String>{
    use sha2::{Digest,Sha256};
    let mut file=fs::File::open(path).map_err(|e|e.to_string())?;
    let mut hash=Sha256::new();
    let mut buf=vec![0;256*1024];
    loop{
        if cancel.load(Ordering::Relaxed){return Err("Cancelled".into());}
        let n=file.read(&mut buf).map_err(|e|e.to_string())?;
        if n==0{break;}
        hash.update(&buf[..n]);
    }
    Ok(hash.finalize().into())
}
fn cached_rmvpe(config:&Config,source:&Path,f0:&Path,cache:&Path,threshold:f32,cancel:&AtomicBool)->Result<(),String>{
    let started=Instant::now();
    let result=cached_rmvpe_inner(config,source,f0,cache,threshold,cancel);
    let hit=result.as_ref().ok().copied();
    record_metric("RMVPE: pitch analysis".into(),started,hit,result.is_ok(),String::new());
    result.map(|_|())
}
fn cached_rmvpe_inner(config:&Config,source:&Path,f0:&Path,cache:&Path,threshold:f32,cancel:&AtomicBool)->Result<bool,String>{
    let model=config.rmvpe_path()?;
    let key=PitchKey{audio:fingerprint(source,cancel)?,model:fingerprint(&model,cancel)?,python:config.python_path()?,
        provider:config.rmvpe_device.clone(),threshold:threshold.to_bits(),mixed:config.mixed_vocals,synthetic:config.vocaloid_profile};
    if let Ok(slot)=PITCH_CACHE.lock(){
        if let Some((old,bytes))=slot.as_ref(){
            if old==&key{
                if cancel.load(Ordering::Relaxed){return Err("Cancelled".into());}
                fs::write(cache,bytes).map_err(|e|e.to_string())?;
                publish("RMVPE: cached pitch evidence","Reused identical input/model/settings; no model reload");
                return Ok(true);
            }
        }
    }
    run(config,&[arg("rmvpe"),model.into_os_string(),source.as_os_str().to_owned(),f0.as_os_str().to_owned(),
        arg(&config.rmvpe_device),arg(&threshold.to_string()),arg(if config.mixed_vocals{"1"}else{"0"}),
        OsString::new(),cache.as_os_str().to_owned(),arg(if config.vocaloid_profile{"1"}else{"0"})],cancel,Duration::from_secs(3600))?;
    if cancel.load(Ordering::Relaxed){return Err("Cancelled".into());}
    // 90k frames, four candidates and five evidence arrays are below this bound.
    let mut bytes=Vec::new();
    fs::File::open(cache).map_err(|e|e.to_string())?.take(8*1024*1024+1).read_to_end(&mut bytes).map_err(|e|e.to_string())?;
    if bytes.len()<=8*1024*1024{
        if let Ok(mut slot)=PITCH_CACHE.lock(){*slot=Some((key,bytes));}
    }
    Ok(false)
}
pub fn transcribe(config: &Config, path: &Path, external_labels: Option<&Path>, known_text: Option<&str>, mut options: super::Options, cancel: &AtomicBool) -> Result<super::VocalTranscription,String> {
    if config.vocaloid_profile {options.adaptive=true;options.stabilize=true;options.min_ms=options.min_ms.min(60);options.gap_ms=options.gap_ms.min(10);}
    if !config.pipeline_can_start(external_labels.is_some(),known_text.is_some()) { return Err("Configure the required environment/models first.".into()); }
    if !path.is_file(){return Err("Input audio file is missing".into());}
    let resolved;
    let req=requirements(config,external_labels.is_some(),known_text.is_some());
    let config=if !req.is_empty(){resolved=resolve_runtime(config,&req,cancel)?;&resolved}else{config};
    let mut grid=external_labels.filter(|p|super::textgrid::is_textgrid(p)).map(super::textgrid::load).transpose()?;
    let scratch = Scratch::new()?;
    let normalized=scratch.0.join("textgrid-labels.json");
    let external_labels=if let Some(grid)=&grid{
        let data=serde_json::to_vec(&grid.labels()).map_err(|e|e.to_string())?;
        if data.len()>4*1024*1024{return Err("TextGrid word labels exceed 4 MiB".into());}
        fs::write(&normalized,data).map_err(|e|e.to_string())?;
        Some(normalized.as_path())
    }else{external_labels};
    if let Some(path) = external_labels { super::read_labels(path)?; }
    if config.auto_download{prepare_models(config,external_labels.is_some(),known_text.is_some(),cancel)?;}else{verify_required(config,external_labels.is_some(),known_text.is_some(),cancel)?;}
    publish("Decode input audio","");
    if !config.separation && !config.rmvpe && !config.rosvot && !config.mixed_vocals && (!config.enabled || external_labels.is_some()) {
        let mut result=super::transcribe(path,external_labels,options,cancel)?;
        if config.auto_tempo {
            let asset=super::super::instrumental::load_for_analysis(path)?;
            let env=super::tempo::onset_envelope(asset.audio.samples(),asset.audio.layout().channels(),cancel)?;
            apply_detected_tempo(&mut result,&env,options.bpm,cancel)?;
        }
        result.set_language(&config.language);
        if let Some(grid)=grid{result.attach_textgrid(grid)?;}
        return Ok(result);
    }
    // Decode once with the native decoder, then hand all Python backends WAV.
    let asset = super::super::instrumental::load_for_analysis(path)?;
    let duration = asset.audio.duration_seconds();
    if let Some(grid)=&grid{grid.validate_duration(duration)?;}
    if duration > 900.0 { return Err("Vocal transcription supports up to 15 minutes per job".into()); }
    if config.rosvot && duration > 150.0 { return Err("ROSVOT supports up to 150 seconds per file; split the audio or select RMVPE.".into()); }
    let tempo_env=if config.auto_tempo {
        publish("Analyze source tempo","Estimating beat periodicity from original mix");
        Some(super::tempo::onset_envelope(asset.audio.samples(),asset.audio.layout().channels(),cancel)?)
    }else{None};
    let source = scratch.0.join("input.wav");
    super::super::audio::save_wav(&source,&asset.audio).map_err(|e|e.to_string())?;
    drop(asset);
    let vocals = scratch.0.join("vocals.wav");
    let source = if config.separation {
        run(config,&[arg("separate"),config.demucs_path()?.into_os_string(),arg(config.demucs_name()),source.into_os_string(),vocals.as_os_str().to_owned(),arg(&config.device)],cancel,Duration::from_secs(3600))?;
        vocals
    } else { source };
    // Both ASR and F0 consume exactly the same conditioned timeline.
    let source = if config.mixed_vocals {
        let focused = scratch.0.join("focused.wav");
        let strength = if config.center_strength.is_finite() {config.center_strength.clamp(0.0,1.0)} else {0.65};
        run(config,&[arg("prepare_vocals"),source.into_os_string(),focused.as_os_str().to_owned(),arg(&strength.to_string())],cancel,Duration::from_secs(600))?;
        focused
    } else {source};
    let output = scratch.0.join("labels.json");
    let f0=scratch.0.join("f0.json");
    let pitch_cache=scratch.0.join("pitch.npz");
    let slice_mode=match config.slice_mode.as_str(){"smart"=>"smart","energy"=>"energy",_ if config.vocaloid_profile&&!config.rosvot=>if config.rmvpe{"smart"}else{"energy"},_=>"off"};
    let slice_min=if config.vocaloid_profile{config.slice_min.clamp(2,6)}else{config.slice_min.clamp(2,30)};
    let slice_max=if config.vocaloid_profile{config.slice_max.clamp(slice_min,14)}else{config.slice_max.clamp(slice_min,30)};
    let batch=config.asr_batch_size.clamp(1,4).to_string();
    // Smart slicing reuses the actual RMVPE voiced mask. Run ONNX once,
    // release the process, then ASR, then lyric-aware F0 finalization.
    let sliced_reference=known_text.is_some()&&external_labels.is_none()&&config.uses_sliced_reference();
    let tifa=config.enabled&&external_labels.is_none()&&config.uses_tifa();
    let converted=config.enabled&&config.converted_asr&&external_labels.is_none()&&known_text.is_none();
    let precompute=config.enabled&&(known_text.is_none()||sliced_reference||tifa)&&external_labels.is_none()
        &&config.rmvpe&&!config.rosvot&&(slice_mode=="smart"||((tifa||converted)&&slice_mode=="off"));
    let threshold=if config.rmvpe_threshold.is_finite(){config.rmvpe_threshold.clamp(0.01,0.99)}else{0.03};
    if precompute{
        cached_rmvpe(config,&source,&f0,&pitch_cache,threshold,cancel)?;
    }
    let labels = if converted {
        let manifest=scratch.0.join("converted-asr.json");
        let runtime=config.converted_config()?;
        run_once(&runtime,&[arg("converted_transcribe"),config.converted_root_path()?.into_os_string(),
            config.converted_asr_path()?.into_os_string(),source.as_os_str().to_owned(),
            manifest.as_os_str().to_owned(),arg(&config.converted_device),arg(&config.language),
            arg(&slice_min.to_string()),arg(&slice_max.to_string()),
            if precompute{pitch_cache.as_os_str().to_owned()}else{OsString::new()}],cancel,Duration::from_secs(3600))?;
        run_once(config,&[arg("align_converted"),config.model(2)?.into_os_string(),
            source.as_os_str().to_owned(),manifest.into_os_string(),output.as_os_str().to_owned(),
            arg(&config.device),arg(&config.language)],cancel,Duration::from_secs(3600))?;
        Some(output.as_path())
    } else if tifa {
        // Separate processes ensure the ASR model is released before TiFA
        // loads its five graphs. Never initialize Qwen ForcedAligner here.
        let manifest=scratch.0.join("tifa-manifest.json");
        let transcript=scratch.0.join("lyrics.txt");
        let reference=if let Some(text)=known_text{
            if config.language!="English"||text.trim().is_empty()||text.len()>65536{return Err("TiFA known-reference mode requires 1–65536 UTF-8 bytes of English lyrics".into());}
            fs::write(&transcript,text).map_err(|e|e.to_string())?;
            transcript.into_os_string()
        }else{OsString::new()};
        run(config,&[arg("transcribe_for_tifa"),config.model(config.selected())?.into_os_string(),source.as_os_str().to_owned(),manifest.as_os_str().to_owned(),arg(&config.device),arg(&config.language),arg(&slice_min.to_string()),arg(&slice_max.to_string()),if precompute{pitch_cache.as_os_str().to_owned()}else{OsString::new()},reference],cancel,Duration::from_secs(3600))?;
        let aligned=scratch.0.join("tifa.TextGrid");
        run(&config.tifa_config(),&[arg("tifa_align"),config.tifa_root.as_os_str().to_owned(),config.tifa_model.as_os_str().to_owned(),arg(&config.tifa_device),arg(&config.language),source.as_os_str().to_owned(),manifest.into_os_string(),aligned.as_os_str().to_owned()],cancel,Duration::from_secs(3600))?;
        let parsed=super::textgrid::load(&aligned)?;
        parsed.validate_duration(duration)?;
        let data=serde_json::to_vec(&parsed.labels()).map_err(|e|e.to_string())?;
        if data.len()>4*1024*1024{return Err("TiFA word labels exceed 4 MiB".into());}
        fs::write(&output,data).map_err(|e|e.to_string())?;
        grid=Some(parsed);
        Some(output.as_path())
    } else if sliced_reference {
        let text=known_text.ok_or("Missing reference lyrics")?;
        if text.trim().is_empty()||text.len()>65536{return Err("Known lyrics must contain 1–65536 UTF-8 bytes.".into());}
        let transcript=scratch.0.join("lyrics.txt");
        fs::write(&transcript,text).map_err(|e|e.to_string())?;
        run(config,&[arg("transcribe"),config.model(config.selected())?.into_os_string(),config.model(2)?.into_os_string(),source.as_os_str().to_owned(),output.as_os_str().to_owned(),arg(&config.device),arg(&config.language),arg(slice_mode),arg(&slice_min.to_string()),arg(&slice_max.to_string()),if precompute{pitch_cache.as_os_str().to_owned()}else{OsString::new()},transcript.into_os_string(),arg(&batch)],cancel,Duration::from_secs(3600))?;
        Some(output.as_path())
    } else if let Some(text)=known_text.filter(|_|external_labels.is_none()) {
        if duration>280.0 {return Err("Known-lyrics alignment supports up to 280 seconds; split longer recordings.".into());}
        if text.trim().is_empty() || text.len()>65536 {return Err("Known lyrics must contain 1–65536 UTF-8 bytes.".into());}
        let transcript=scratch.0.join("lyrics.txt");
        fs::write(&transcript,text).map_err(|e|e.to_string())?;
        run(config,&[arg("align_text"),config.model(2)?.into_os_string(),source.as_os_str().to_owned(),transcript.into_os_string(),output.as_os_str().to_owned(),arg(&config.device),arg(&config.language)],cancel,Duration::from_secs(3600))?;
        Some(output.as_path())
    } else if config.enabled && external_labels.is_none() {
        run(config,&[arg("transcribe"),config.model(config.selected())?.into_os_string(),config.model(2)?.into_os_string(),source.as_os_str().to_owned(),output.as_os_str().to_owned(),arg(&config.device),arg(&config.language),arg(slice_mode),arg(&slice_min.to_string()),arg(&slice_max.to_string()),if precompute{pitch_cache.as_os_str().to_owned()}else{OsString::new()},OsString::new(),arg(&batch)],cancel,Duration::from_secs(3600))?;
        Some(output.as_path())
    } else { external_labels };
    let mut consonant_evidence=None;
    let mut file = if config.rosvot {
        let output = scratch.0.join("rosvot");
        let threshold = if config.rosvot_threshold.is_finite() { config.rosvot_threshold.clamp(0.1,0.99) } else { 0.85 };
        run(&config.rosvot_config(),&[arg("rosvot"),config.rosvot_path()?.into_os_string(),source.as_os_str().to_owned(),output.as_os_str().to_owned(),arg(&threshold.to_string()),labels.map(|p|p.as_os_str().to_owned()).unwrap_or_default()],cancel,Duration::from_secs(3600))?;
        let midi = output.join("midi").join("output.mid");
        if !midi.is_file() { return Err("ROSVOT produced no output MIDI. Check the upstream checkpoints and CUDA environment.".into()); }
        super::VocalTranscription::plain(super::from_external_midi(path,&midi,labels,options,duration)?)
    } else if config.rmvpe {
        let label_arg=labels.map(|p|p.as_os_str().to_owned()).unwrap_or_default();
        if !precompute{
            cached_rmvpe(config,&source,&f0,&pitch_cache,threshold,cancel)?;
        }
        run(config,&[arg("finalize_rmvpe"),source.as_os_str().to_owned(),pitch_cache.as_os_str().to_owned(),f0.as_os_str().to_owned(),label_arg],cancel,Duration::from_secs(3600))?;
        let mut data = Vec::new();
        fs::File::open(&f0).map_err(|e|e.to_string())?.take(12*1024*1024+1).read_to_end(&mut data).map_err(|e|e.to_string())?;
        if data.len()>12*1024*1024 { return Err("RMVPE F0 output exceeds 12 MiB".into()); }
        #[derive(Deserialize)]
        struct PitchOutput { hz:Vec<Option<f32>>,onsets:Vec<f32>,consonants:Vec<f32> }
        let pitch:PitchOutput=serde_json::from_slice(&data).map_err(|e|e.to_string())?;
        if pitch.consonants.len()!=pitch.hz.len() || pitch.consonants.iter().any(|v|!v.is_finite()||!(0.0..=1.0).contains(v)){return Err("Invalid consonant evidence".into());}
        consonant_evidence=Some(pitch.consonants);
        super::from_f0_with_onsets(path,pitch.hz,duration,labels,options,cancel,Some(&pitch.onsets))?
    } else { super::transcribe(&source,labels,options,cancel)? };
    publish("Finalize notes and lyrics","");
    file.set_language(&config.language);
    if let Some(evidence)=consonant_evidence{file.attach_consonants(evidence);}
    if let Some(grid)=grid{file.attach_textgrid(grid)?;}
    if config.mixed_vocals {file.midi.warnings.push("Mixed-vocal conditioning enabled; centered harmonies may remain. Review the extracted melody.".into());}
    if let Some(env)=tempo_env{apply_detected_tempo(&mut file,&env,options.bpm,cancel)?;}
    if let Some(track) = file.midi.tracks.first_mut() {
        track.name = path.file_stem().map(|s|s.to_string_lossy().into_owned()).unwrap_or_else(||"Vocal transcription".into());
    }
    Ok(file)
}

fn apply_detected_tempo(file:&mut super::VocalTranscription,env:&[f32],fallback:f64,cancel:&AtomicBool)->Result<(),String>{
    match super::tempo::estimate(env,fallback,cancel)?{
        Some(map)=>{
            let n=map.tempo.len();
            file.apply_tempo_map(map);
            file.midi.warnings.push(format!("Tempo analysis: {n} estimated tempo segment(s); verify beat grid and half/double-time ambiguity. Absolute note timing preserved."));
        },
        None=>file.midi.warnings.push("Tempo analysis: insufficient periodic evidence; retained manual BPM.".into()),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cache_fingerprint_changes_with_same_length_content(){
        let scratch=Scratch::new().unwrap();
        let path=scratch.0.join("audio.wav");
        let cancel=AtomicBool::new(false);
        fs::write(&path,b"abc").unwrap();
        let old=fingerprint(&path,&cancel).unwrap();
        fs::write(&path,b"abd").unwrap();
        assert_ne!(old,fingerprint(&path,&cancel).unwrap());
        cancel.store(true,Ordering::Relaxed);
        assert!(fingerprint(&path,&cancel).is_err());
    }
    #[test]
    fn safetensors_check_rejects_truncation_and_bad_offsets(){
        let scratch=Scratch::new().unwrap();
        let path=scratch.0.join("model.safetensors");
        let header=br#"{"x":{"dtype":"F32","shape":[1],"data_offsets":[0,4]}}"#;
        let mut data=(header.len() as u64).to_le_bytes().to_vec();
        data.extend_from_slice(header);data.extend_from_slice(&[0;4]);
        fs::write(&path,&data).unwrap();
        assert!(check_safetensors(&path).is_ok());
        data.pop();fs::write(&path,&data).unwrap();
        assert!(check_safetensors(&path).is_err());
        fs::write(&path,u64::MAX.to_le_bytes()).unwrap();
        assert!(check_safetensors(&path).is_err());
    }
    #[test]
    fn worker_progress_is_scoped_and_bounded(){
        let outer=ProgressSink::default();
        let inner=ProgressSink::default();
        with_progress(outer.clone(),||{
            publish("outer","hello");
            with_progress(inner.clone(),||publish("inner",&"x".repeat(300)));
            publish("outer2","done");
        });
        publish("ignored","");
        assert_eq!(outer.lock().unwrap().stage,"outer2");
        assert_eq!(inner.lock().unwrap().detail.len(),240);
    }
    #[test]
    fn model_presence_requires_every_shard() {
        let scratch = Scratch::new().unwrap();
        fs::write(scratch.0.join("config.json"), "{}").unwrap();
        fs::write(scratch.0.join("model.safetensors.index.json"),r#"{"weight_map":{"a":"one.safetensors","b":"two.safetensors"}}"#).unwrap();
        fs::write(scratch.0.join("one.safetensors"),"x").unwrap();
        assert!(!model_files_present(&scratch.0));
        fs::write(scratch.0.join("two.safetensors"),"x").unwrap();
        assert!(model_files_present(&scratch.0));
    }
    #[test]
    fn local_model_discovery_and_requirements(){
        let scratch=Scratch::new().unwrap();
        let root=scratch.0.join("models");
        let mut c=Config{root:root.clone(),enabled:true,language:"English".into(),..Config::default()};
        assert_eq!(c.qwen_destination(0).unwrap(),root.join(MODELS[0]));
        let local=root.join("vocal-midi").join(MODELS[0]);
        fs::create_dir_all(&local).unwrap();
        fs::write(local.join("config.json"),"{}").unwrap();
        fs::write(local.join("model.safetensors"),"x").unwrap();
        assert_eq!(c.model(0).unwrap(),local);
        let repo=root.join("hub").join("models--Qwen--Qwen3-ForcedAligner-0.6B");
        let hash="0123456789abcdef0123456789abcdef01234567";
        let snapshot=repo.join("snapshots").join(hash);
        fs::create_dir_all(&snapshot).unwrap();fs::create_dir_all(repo.join("refs")).unwrap();
        fs::write(repo.join("refs/main"),hash).unwrap();
        fs::write(snapshot.join("config.json"),"{}").unwrap();
        fs::write(snapshot.join("model.safetensors"),"x").unwrap();
        assert_eq!(main_snapshot(&root.join("hub"),"models--Qwen--Qwen3-ForcedAligner-0.6B"),Some(snapshot));
        fs::write(repo.join("refs/main"),"../../outside").unwrap();
        assert!(main_snapshot(&root.join("hub"),"models--Qwen--Qwen3-ForcedAligner-0.6B").is_none());
        fs::write(root.join("rmvpe.onnx"),"x").unwrap();
        assert_eq!(c.rmvpe_path().unwrap(),root.join("rmvpe.onnx"));
        c.overrides[0]=root.join("manual");
        assert_eq!(c.model(0).unwrap(),root.join("manual"));
        assert!(c.auto_download);
        assert_eq!(c.required_qwen(false,false),vec![0,2]);
        assert_eq!(c.required_qwen(false,true),vec![2]);
        assert!(c.required_qwen(true,false).is_empty());
        c.sliced_reference=true;c.slice_mode="smart".into();
        assert_eq!(c.required_qwen(false,true),vec![0,2]);
        c.aligner="tifa".into();
        assert_eq!(c.required_qwen(false,false),vec![0]);
        assert_eq!(Config::default().model_root().unwrap(),std::env::current_exe().unwrap().parent().unwrap().join("models"));
    }
    #[test]
    fn shared_vocal2midi_models_and_snapshot_paths_are_read_only(){
        let scratch=Scratch::new().unwrap();
        let shared=scratch.0.join("Vocal2Midi");
        let root=shared.join("models");
        let original=root.join(MODELS[0]);
        fs::create_dir_all(&original).unwrap();
        fs::write(original.join("config.json"),"{}").unwrap();
        fs::write(original.join("model.safetensors"),"x").unwrap();
        let onnx=root.join("Qwen3-ASR-1.7B-dml");
        fs::create_dir_all(&onnx).unwrap();
        fs::write(onnx.join("encoder.onnx"),"x").unwrap();
        let pitch=root.join("RMVPE");fs::create_dir_all(&pitch).unwrap();
        fs::write(pitch.join("rmvpe.onnx"),"x").unwrap();
        let mut config=Config{root:scratch.0.join("download"),shared_models:shared,..Default::default()};
        assert_eq!(config.model(0).unwrap(),original);
        assert_eq!(config.rmvpe_path().unwrap(),pitch.join("rmvpe.onnx"));
        assert_eq!(config.qwen_destination(0).unwrap(),config.root.join(MODELS[0]));
        config.overrides[0]=onnx.clone();
        assert!(model_status(&config.model(0).unwrap()).contains("ONNX/GGUF"));
        assert!(!model_files_present(&onnx));
        config.overrides[0]=root.clone();
        assert_eq!(config.model(0).unwrap(),original);
    }

    #[test]
    fn converted_bundle_has_distinct_backend_and_requires_original_aligner_only(){
        let scratch=Scratch::new().unwrap();let path=scratch.0.join("Qwen3-ASR-1.7B-dml");
        fs::create_dir_all(&path).unwrap();
        for name in ["qwen3_asr_llm.q4_k.gguf","qwen3_asr_encoder_frontend.int4.onnx"]{fs::write(path.join(name),"x").unwrap();}
        assert!(resolve_converted_folder(&path).is_none());
        fs::write(path.join("qwen3_asr_encoder_backend.int4.onnx"),"x").unwrap();
        assert_eq!(resolve_converted_folder(&path),Some(path.clone()));
        assert!(!model_files_present(&path));
        let config=Config{converted_asr:true,enabled:true,converted_model:path,language:"Japanese".into(),aligner:"tifa".into(),..Default::default()};
        assert_eq!(config.required_qwen(false,false),vec![2]);
        assert!(config.converted_language_ready());
        assert!(!config.uses_tifa());
    }

    #[test]
    fn config_defaults_to_high_quality_and_requires_explicit_enable() {
        let c: Config = serde_json::from_str("{}").unwrap();
        assert_eq!(c.selected(),0);
        assert!(!c.enabled);
        assert!(c.python.as_os_str().is_empty());
        if let Ok(path)=c.python_path(){assert!(path.is_absolute()&&path.is_file());}
        let manual=Config{python:PathBuf::from("not-an-existing-python"),..c};
        assert!(manual.python_path().is_err());
    }
}
