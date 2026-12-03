//! Explicitly selected Python environment, local model folders and cancellable worker.
use serde::{Deserialize, Serialize};
use std::{ffi::OsString, fs, io::{Read, Seek, SeekFrom}, path::{Path, PathBuf}, process::{Command, Stdio}, sync::atomic::{AtomicBool, Ordering}, time::{Duration, Instant}};

pub const MODELS: [&str; 3] = ["Qwen3-ASR-1.7B", "Qwen3-ASR-0.6B", "Qwen3-ForcedAligner-0.6B"];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub enabled: bool,
    pub python: PathBuf,
    pub root: PathBuf,
    pub asr: usize,
    pub device: String,
    pub language: String,
    pub overrides: [PathBuf; 3],
}
impl Default for Config {
    fn default() -> Self {
        Self { enabled: false, python: PathBuf::new(), root: PathBuf::new(), asr: 0, device: "auto".into(), language: "auto".into(), overrides: Default::default() }
    }
}
impl Config {
    pub fn model(&self, index: usize) -> Result<PathBuf, String> {
        let name = MODELS.get(index).ok_or("Unknown Qwen model")?;
        if !self.overrides[index].as_os_str().is_empty() { return Ok(self.overrides[index].clone()); }
        let root = if self.root.as_os_str().is_empty() { crate::platform::config_directory()?.join("models").join("vocal-midi") } else { self.root.clone() };
        Ok(root.join(name))
    }
    pub fn selected(&self) -> usize { self.asr.min(1) }
    pub fn python_path(&self) -> Result<PathBuf, String> {
        let path = &self.python;
        let path = if path.file_name().is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case("pythonw.exe")) { path.with_file_name("python.exe") } else { path.clone() };
        if !path.is_absolute() || !path.is_file() { return Err("Select an existing absolute Python executable (prefer a dedicated Python 3.12 virtual environment).".into()); }
        Ok(path)
    }
    pub fn ready(&self) -> bool {
        self.python_path().is_ok() && [self.selected(), 2].into_iter().all(|i| self.model(i).is_ok_and(|p| model_files_present(&p)))
    }
}

// Presence check, not an integrity or successful inference guarantee.
pub fn model_files_present(path: &Path) -> bool {
    if !path.join("config.json").is_file() { return false; }
    if path.join("model.safetensors").metadata().is_ok_and(|m| m.len() > 0) { return true; }
    let Ok(index) = fs::read(path.join("model.safetensors.index.json")) else { return false; };
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(&index) else { return false; };
    let Some(weights) = value.get("weight_map").and_then(|v| v.as_object()) else { return false; };
    !weights.is_empty() && weights.values().all(|v| v.as_str().is_some_and(|name| {
        let name = Path::new(name);
        name.components().count() == 1 && name.extension().is_some_and(|e| e == "safetensors")
            && path.join(name).metadata().is_ok_and(|m| m.len() > 0)
    }))
}

#[derive(Clone, Copy, Debug)]
pub enum Action { Probe, Install, Download(usize), DownloadPair }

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
fn run(config: &Config, args: &[OsString], cancel: &AtomicBool, timeout: Duration) -> Result<String,String> {
    if cancel.load(Ordering::Relaxed) { return Err("Cancelled".into()); }
    let python = config.python_path()?;
    let scratch = Scratch::new()?;
    let log = scratch.0.join("worker.log");
    let stdout = fs::File::create(&log).map_err(|e| e.to_string())?;
    let stderr = stdout.try_clone().map_err(|e| e.to_string())?;
    let mut cmd = Command::new(python);
    cmd.arg("-u").arg("-c").arg(include_str!("qwen.py")).args(args)
        .env("PYTHONIOENCODING","utf-8").env_remove("PYTHONPATH").env_remove("PYTHONHOME")
        .stdin(Stdio::null()).stdout(Stdio::from(stdout)).stderr(Stdio::from(stderr));
    #[cfg(windows)]
    { use std::os::windows::process::CommandExt; cmd.creation_flags(0x08000000); }
    let mut child = cmd.spawn().map_err(|e| format!("Cannot start Qwen Python: {e}"))?;
    let start = Instant::now();
    let status = loop {
        if cancel.load(Ordering::Relaxed) || start.elapsed() > timeout {
            let _ = child.kill(); let _ = child.wait();
            return Err(if cancel.load(Ordering::Relaxed) { "Cancelled".into() } else { "Qwen worker timed out".into() });
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(e) => { let _ = child.kill(); let _ = child.wait(); return Err(e.to_string()); }
        }
    };
    let mut file = fs::File::open(log).map_err(|e| e.to_string())?;
    let size = file.metadata().map_err(|e| e.to_string())?.len();
    file.seek(SeekFrom::Start(size.saturating_sub(16_384))).map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    file.take(16_384).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    let message = String::from_utf8_lossy(&bytes).trim().to_string();
    if !status.success() { Err(format!("Qwen worker failed ({status}):\n{message}")) } else { Ok(message) }
}

pub fn manage(config: &Config, action: Action, cancel: &AtomicBool) -> Result<String,String> {
    let download = |index: usize| -> Result<String,String> {
        let path = config.model(index)?;
        let name = MODELS.get(index).ok_or("Unknown model")?;
        let message = run(config, &[arg("download"),arg(name),path.as_os_str().to_owned()],cancel,Duration::from_secs(7200))?;
        if !model_files_present(&path) { return Err("Download ended but model weights/config are incomplete".into()); }
        Ok(message)
    };
    match action {
        Action::Probe => run(config,&[arg("probe"),arg(&config.device)],cancel,Duration::from_secs(120)),
        Action::Install => run(config,&[arg("install")],cancel,Duration::from_secs(1800)),
        Action::Download(i) => download(i),
        Action::DownloadPair => Ok(format!("{}\n{}",download(config.selected())?,download(2)?)),
    }
}

pub fn transcribe(config: &Config, path: &Path, options: super::Options, cancel: &AtomicBool) -> Result<crate::midi::MidiFile,String> {
    if !config.ready() { return Err("Select Python and download the selected ASR and aligner models first.".into()); }
    let asr = config.model(config.selected())?;
    let aligner = config.model(2)?;
    let scratch = Scratch::new()?;
    let output = scratch.0.join("labels.json");
    let _ = run(config,&[arg("transcribe"),asr.into_os_string(),aligner.into_os_string(),path.as_os_str().to_owned(),output.as_os_str().to_owned(),arg(&config.device),arg(&config.language)],cancel,Duration::from_secs(3600))?;
    super::transcribe(path,Some(&output),options,cancel)
}

#[cfg(test)]
mod tests {
    use super::*;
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
    fn config_defaults_to_high_quality_and_requires_explicit_enable() {
        let c: Config = serde_json::from_str("{}").unwrap();
        assert_eq!(c.selected(),0);
        assert!(!c.enabled);
        assert!(c.python_path().is_err());
    }
}
