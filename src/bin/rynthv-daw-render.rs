//! Offline, isolated DAW renderer. A plug-in must never run model loading,
//! Python discovery or neural inference on its real-time audio callback.
//! Native projects use the editor runtime and mixer; explicit voice overrides
//! retain the legacy dry render path.
use rynthv::{storage, synthesis::{
    audio::{ChannelLayout, RenderedAudio, save_wav},
    engine, plan::Planner, score::{LyricFrontend, SAMPLE_RATE, prepare_owner, validate_voice},
    settings::SynthesisSettings, tuning::{self, Tuning}, voice::{VoiceInventory, session_identity},
}};
use std::{path::PathBuf, process::ExitCode};

fn main() -> ExitCode {
    // The DAW's private scratch job can request a bounded diagnostic file.
    // No inherited host handles, shell commands or stdout redirection needed.
    let mut args = std::env::args_os().skip(1);
    let mut forwarded = Vec::new();
    let mut report = None;
    while let Some(key) = args.next() {
        if key == "--report" {
            if report.is_some() { eprintln!("Duplicate report option"); return ExitCode::FAILURE; }
            report = args.next().map(PathBuf::from);
            if report.is_none() { eprintln!("Missing report path"); return ExitCode::FAILURE; }
        } else {
            forwarded.push(key);
            if let Some(value) = args.next() { forwarded.push(value); }
        }
    }
    // Create a new report only, and reject a collision with the WAV output.
    if let Some(path) = report.as_ref() {
        if !path.extension().is_some_and(|x| x.eq_ignore_ascii_case("txt")) || !path.is_absolute()
            || path.exists() {
            eprintln!("Report must be a new absolute .txt file"); return ExitCode::FAILURE;
        }
    }
    let result = run(forwarded.into_iter());
    if let Some(path) = report.as_ref() {
        use std::io::Write;
        let text = match &result { Ok(()) => "OK".to_owned(), Err(e) => e.chars().take(4096).collect() };
        if let Ok(mut file) = std::fs::OpenOptions::new().write(true).create_new(true).open(path) {
            let _ = file.write_all(text.as_bytes());
        }
    }
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => { eprintln!("{e}"); ExitCode::FAILURE }
    }
}

fn run(mut args: impl Iterator<Item = std::ffi::OsString>) -> Result<(), String> {
    let (mut project, mut output, mut voice, mut vocoder) = (None,None,None,None);
    while let Some(key) = args.next() {
        let dest = match key.to_str() {
            Some("--project") => &mut project,
            Some("--wav") => &mut output,
            Some("--voice") => &mut voice,
            Some("--vocoder") => &mut vocoder,
            _ => return Err("Usage: rynthv-daw-render --project FILE.svp|.rvp --wav FILE.wav [--voice PATH [--vocoder MODEL.dnni]]".into()),
        };
        if dest.is_some() { return Err("Duplicate option".into()); }
        *dest = Some(PathBuf::from(args.next().ok_or("Missing option value")?));
    }
    let project_path = project.ok_or("Missing project")?;
    let output = output.ok_or("Missing output")?;
    if output.exists() { return Err("Output already exists; refusing to overwrite".into()); }
    if !output.extension().is_some_and(|x| x.eq_ignore_ascii_case("wav")) {
        return Err("Output must be WAV".into());
    }
    // Share the editor's saved inference selection; environment overrides still win.
    if let Some(root) = std::env::var_os("LOCALAPPDATA") {
        if let Ok(data) = std::fs::read(PathBuf::from(root).join("RynthV").join("preferences.json")) {
            if let Ok(value) = serde_json::from_slice::<serde_json::Value>(&data) {
                if let Some(tuning_value) = value.get("tuning") {
                    if let Ok(config) = serde_json::from_value::<Tuning>(tuning_value.clone()) {
                        tuning::configure(&config);
                    }
                }
            }
        }
    }
    if voice.is_none() {
        if vocoder.is_some(){return Err("--vocoder requires explicit --voice PATH".into());}
        return render_editor_mix(&project_path, &output);
    }
    let settings = SynthesisSettings::load()?.0;
    let resources = settings.voice_resources();
    let voice_path = match voice { Some(path) => path, None => settings.selected_directory(&resources)? };
    let mut inventory = VoiceInventory::load_with_resources(&voice_path,&resources).map_err(|e| e.to_string())?;
    if let Some(path)=vocoder.as_deref(){inventory.apply_vocoder_override(path).map_err(|e|e.to_string())?;}
    let config = inventory.configuration.as_ref().ok_or("Missing voice configuration")?;
    let voice = inventory.prepare().map_err(|e| e.to_string())?;
    voice.ensure_renderable().map_err(|e| e.to_string())?;
    let frontend = LyricFrontend::new(settings.dictionaries.as_deref(),&config.default_language,&config.supported_languages)
        .map_err(|e| e.to_string())?;
    let identity = if voice.family.requires_identity() {
        Some(session_identity::saved_identity(&config.name,voice.family.model_version()).map_err(|e| e.to_string())?)
    } else { None };
    let project = storage::load(&project_path)?;
    let mut planner = Planner::default();
    let plan = planner.update(&project,0, |_| Some(inventory.identity().to_owned()));
    // A fixed 10-minute limit bounds the cached audio in the host.
    const MAX_FRAMES: usize = SAMPLE_RATE as usize * 600;
    let mut mix = Vec::<f32>::new();
    for request in plan.requests.values() {
        if plan.output_controls.get(&request.owner).is_some_and(|x| x.reference_muted) { continue; }
        validate_voice(&request.input,&config.name,&config.version,&inventory.database_id).map_err(|e| e.to_string())?;
        for n in &request.input.notes {
            let end = request.input.tempo.seconds_at(rynthv::synthesis::plan::GlobalBlick(n.onset.0.saturating_add(n.duration).saturating_add(request.input.content_offset.0)));
            if !end.is_finite() || end > 600.0 {
                return Err("DAW bridge supports up to 600 seconds of rendered timeline".into());
            }
        }
        let phrase = prepare_owner(&request.input,&frontend,voice.model("duration").map_err(|e| e.to_string())?,voice.family)
            .map_err(|e| e.to_string())?;
        if phrase.visible_end_seconds.is_some_and(|end| !end.is_finite() || end > 600.0) {
            return Err("DAW bridge supports up to 600 seconds of rendered timeline".into());
        }
        let rendered = engine::synthesize(&voice,identity,&phrase, |_| Ok(())).map_err(|e| e.to_string())?.audio;
        let start = (rendered.start_seconds()*f64::from(SAMPLE_RATE)).round() as usize;
        let end = start.checked_add(rendered.frames()).filter(|&n| n<=MAX_FRAMES).ok_or("DAW bridge audio exceeds 600 seconds")?;
        if mix.len()<end { mix.resize(end,0.0); }
        for (dst,src) in mix[start..end].iter_mut().zip(rendered.samples()) { *dst += src; }
    }
    if mix.is_empty() { return Err("No audible vocal owners".into()); }
    let audio = RenderedAudio::new(SAMPLE_RATE,0.0,ChannelLayout::Mono,mix).map_err(|e| e.to_string())?;
    save_wav(&output,&audio).map_err(|e| e.to_string())?;
    Ok(())
}

fn render_editor_mix(project_path: &std::path::Path, output: &std::path::Path) -> Result<(),String> {
    use std::time::{Duration,Instant};
    use rynthv::synthesis::runtime::Runtime;
    let project=storage::load(project_path)?;
    let end=project.time.seconds_at(project.end());
    if !end.is_finite() || end > 600.0 {
        return Err("DAW bridge supports up to 600 seconds of rendered timeline".into());
    }
    let mut runtime=Runtime::new(eframe::egui::Context::default());
    runtime.set_render_preference(true,false);
    let deadline=Instant::now()+Duration::from_secs(1800);
    loop {
        runtime.poll();
        runtime.sync_project(&project,1);
        if runtime.write_daw_mix(&project,1,output)? {return Ok(());}
        if Instant::now()>=deadline {return Err("DAW rendering timed out".into());}
        std::thread::sleep(Duration::from_millis(20));
    }
}
