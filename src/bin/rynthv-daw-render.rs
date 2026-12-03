//! Offline, isolated DAW renderer. A plug-in must never run model loading,
//! Python discovery or neural inference on its real-time audio callback.
//! First version renders a dry, single selected voice on the project clock.
use rynthv::{storage, synthesis::{
    audio::{ChannelLayout, RenderedAudio, save_wav},
    engine, plan::Planner, score::{LyricFrontend, SAMPLE_RATE, prepare_owner, validate_voice},
    settings::SynthesisSettings, voice::{VoiceInventory, session_identity},
}};
use std::{path::PathBuf, process::ExitCode};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => { eprintln!("{e}"); ExitCode::FAILURE }
    }
}

fn run() -> Result<(), String> {
    let mut args = std::env::args_os().skip(1);
    let (mut project, mut output, mut voice) = (None,None,None);
    while let Some(key) = args.next() {
        let dest = match key.to_str() {
            Some("--project") => &mut project,
            Some("--wav") => &mut output,
            Some("--voice") => &mut voice,
            _ => return Err("Usage: rynthv-daw-render --project FILE.svp|.rvp --wav FILE.wav [--voice PATH]".into()),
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
    let settings = SynthesisSettings::load()?.0;
    let resources = settings.voice_resources();
    let voice_path = match voice { Some(path) => path, None => settings.selected_directory(&resources)? };
    let inventory = VoiceInventory::load_with_resources(&voice_path,&resources).map_err(|e| e.to_string())?;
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
        let phrase = prepare_owner(&request.input,&frontend,voice.model("duration").map_err(|e| e.to_string())?,voice.family)
            .map_err(|e| e.to_string())?;
        if phrase.visible_end_seconds.unwrap_or_else(|| request.input.tempo.seconds_at(request.input.notes.last().map(|n|
            rynthv::synthesis::plan::GlobalBlick(n.onset.0.saturating_add(n.duration).saturating_add(request.input.content_offset.0)))
            .unwrap_or(request.input.visible_begin))) > 600.0 {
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
