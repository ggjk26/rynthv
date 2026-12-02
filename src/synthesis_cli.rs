//! Headless resource preparation and individual model-module execution.
#[path = "synthesis_cli/args.rs"]
mod args;
#[path = "synthesis_cli/context.rs"]
mod context;
#[path = "synthesis_cli/render.rs"]
mod render;

use args::{Args, Command};
use rynthv::{
    storage,
    synthesis::{plan::Planner, voice::VoiceInventory},
};
use serde_json::json;
use std::{
    fs,
    io::{self, Write},
    process::ExitCode,
    time::Instant,
};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let Some(args) = Args::parse()? else {
        print!("{}", args::HELP);
        return Ok(());
    };
    let start = Instant::now();
    let inventory = VoiceInventory::load_with_resources(&args.voice, &args.resources)
        .map_err(|e| e.to_string())?;
    let load_ms = start.elapsed().as_secs_f64() * 1000.0;
    if let Some(import) = args.context {
        return write_report(args.output, &import.run(&inventory)?);
    }
    let mut preparation_ms = None;
    let preparation = if matches!(
        args.command,
        Command::Prepare | Command::RunModule | Command::ResolvePhone | Command::RenderScore
            | Command::RenderVocoder
    ) {
        let start = Instant::now();
        let model = inventory.prepare().map_err(|e| e.to_string())?;
        preparation_ms = Some(start.elapsed().as_secs_f64() * 1000.0);
        Some(model)
    } else {
        None
    };
    let plan = if let Some(path) = args.project {
        let project = storage::load(&path)?;
        let mut planner = Planner::default();
        planner.update(&project, 0, |_| Some(inventory.identity().to_owned()));
        Some(planner.summary())
    } else {
        None
    };
    let execution = if let Some(module) = args.module {
        let metadata = fs::metadata(&module.input).map_err(|e| e.to_string())?;
        if metadata.len() > 16 * 1024 * 1024 {
            return Err("Module input JSON exceeds 16 MiB".into());
        }
        let input: Vec<f32> = serde_json::from_slice(
            &fs::read(&module.input).map_err(|e| e.to_string())?,
        )
        .map_err(|e| format!("Input must be a flat JSON array of finite f32 values: {e}"))?;
        if input.is_empty() || input.iter().any(|value| !value.is_finite()) {
            return Err("Module input must be nonempty and finite".into());
        }
        let start = Instant::now();
        let output = preparation
            .as_ref()
            .expect("RunModule prepares a voice")
            .execute_module(module.file, module.tree, module.node, &input)
            .map_err(|e| e.to_string())?;
        if output.iter().any(|value| !value.is_finite()) {
            return Err(
                "Module returned nonfinite values; refusing JSON's lossy null conversion".into(),
            );
        }
        Some(json!({
            "file_index": module.file, "tree_index": module.tree, "node_index": module.node,
            "input_elements": input.len(), "output_elements": output.len(),
            "execution_ms": start.elapsed().as_secs_f64() * 1000.0,
            "values": output,
            "scope": "individual recovered CPU module; intermediate features, not audio",
            "original_engine_bit_exact_verified": false,
        }))
    } else {
        None
    };
    let phone_lookup = if let Some(phone) = args.phone {
        let model = preparation.as_ref().expect("ResolvePhone prepares a voice");
        let result = model
            .tree(phone.file, phone.tree)
            .and_then(|tree| tree.resolve_phone(&phone.language, &phone.token))
            .map_err(|e| e.to_string())?;
        Some(json!({ "language": phone.language, "token": phone.token, "resolved": result }))
    } else {
        None
    };
    let audio = if let Some(render_args) = &args.render {
        Some(render::run(
            render_args,
            &inventory,
            preparation.as_ref().expect("RenderScore prepares a voice"),
        )?)
    } else if let Some(vocoder_args) = &args.vocoder {
        let voice = preparation.as_ref().expect("RenderVocoder prepares a voice");
        let render = || {
            if let Some(reference) = vocoder_args.reference_dsp {
                rynthv::synthesis::execution::with_reference_dsp(reference, || render_vocoder(vocoder_args, voice))
            } else {
                render_vocoder(vocoder_args, voice)
            }
        };
        Some(if vocoder_args.native_fixedpoint {
            rynthv::synthesis::execution::with_native_fixedpoint(render)?
        } else {
            render()?
        })
    } else {
        None
    };
    let report = json!({
        "schema": 2,
        "voice_load_ms": load_ms,
        "preparation_ms": preparation_ms,
        "voice": inventory,
        "preparation": preparation.as_ref().map(|model| model.summary()),
        "plan": plan,
        "execution": execution,
        "phone_lookup": phone_lookup,
        "audio_generated": audio.is_some(),
        "audio": audio,
    });
    write_report(args.output, &report)
}

fn write_report(
    output: Option<std::path::PathBuf>,
    report: &serde_json::Value,
) -> Result<(), String> {
    let mut bytes = serde_json::to_vec_pretty(report).map_err(|e| e.to_string())?;
    bytes.push(b'\n');
    if let Some(path) = output {
        storage::atomic_write(&path, &bytes)?;
    } else {
        io::stdout()
            .lock()
            .write_all(&bytes)
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn render_vocoder(
    args: &args::VocoderArgs,
    voice: &rynthv::synthesis::voice::PreparedVoice,
) -> Result<serde_json::Value, String> {
    use rynthv::synthesis::{
        audio::{ChannelLayout, RenderedAudio, save_wav},
        inference::Sequence,
        stages::vocoder::{VocoderStage, condition::CHANNELS, output::{SAMPLE_RATE, FRAME_SAMPLES}},
    };
    if fs::metadata(&args.input).map_err(|e| e.to_string())?.len() > 16 * 1024 * 1024 {
        return Err("Vocoder input JSON exceeds 16 MiB".into());
    }
    let values: Vec<f32> = serde_json::from_slice(&fs::read(&args.input).map_err(|e| e.to_string())?)
        .map_err(|e| format!("Expected a flat physical acoustic frame array: {e}"))?;
    if values.is_empty() || values.iter().any(|v| !v.is_finite()) {
        return Err("Vocoder input must be nonempty and finite".into());
    }
    let physical = Sequence::from_values(CHANNELS, values).map_err(|e| e.to_string())?;
    let mut stage = VocoderStage::prepare(voice.model("vocoder").map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?.calibrated(voice.family);
    // Diagnostics run a separate full parameter pass; ordinary renders pay
    // no additional inference or tensor storage cost.
    let mut stage_dump = if args.dump_stages.is_some() {
        if physical.frames > 2048 {
            return Err("Stage diagnostics are limited to 2048 acoustic frames".into());
        }
        let p = stage.parameters(&physical, None, None).map_err(|e| e.to_string())?;
        Some(json!({
            "schema": 1,
            "frames": physical.frames,
            "normalized": p.normalized.values,
            "rd": p.excitation.iter().map(|f| f.shape).collect::<Vec<_>>(),
            "spectra0": p.spectra[0].values,
            "spectra1": p.spectra[1].values,
            "spectra2": p.spectra[2].values,
            "modulation_parameters": p.harmonic_parameters.values,
        }))
    } else {
        None
    };
    let started = Instant::now();
    let (primary, secondary) = if let Some(chunk) = args.chunk_frames {
        let mut stream = stage.into_stream().map_err(|e| e.to_string())?;
        let mut primary = Vec::new();
        let mut secondary = Vec::new();
        for start in (0..physical.frames).step_by(chunk) {
            let end = (start + chunk).min(physical.frames);
            let rows = physical.slice_frames(start..end).map_err(|e| e.to_string())?;
            let out = stream.process(&rows, None, None, end == physical.frames)
                .map_err(|e| e.to_string())?;
            primary.extend(out.primary.values);
            secondary.extend(out.secondary.values);
        }
        (primary, secondary)
    } else {
        let out = stage.render_components(&physical, None, None).map_err(|e| e.to_string())?;
        (out.primary.values, out.secondary.values)
    };
    let render_ms = started.elapsed().as_secs_f64() * 1000.0;
    let expected = physical.frames.checked_mul(FRAME_SAMPLES).ok_or("PCM length overflow")?;
    if primary.len() != expected || secondary.len() != expected {
        return Err("Vocoder output length does not match physical acoustic frames".into());
    }
    let power = |v: &[f32]| v.iter().map(|&x| f64::from(x).powi(2)).sum::<f64>();
    let p = power(&primary);
    let s = power(&secondary);
    let mono: Vec<_> = primary.iter().zip(&secondary).map(|(&a, &b)| a+b).collect();
    if mono.iter().any(|x| !x.is_finite()) {
        return Err("Vocoder produced a non-finite sample".into());
    }
    if let (Some(path), Some(dump)) = (&args.dump_stages, &mut stage_dump) {
        dump["periodic"] = json!(primary);
        dump["aperiodic"] = json!(secondary);
        dump["samples"] = json!(mono);
        let bytes = serde_json::to_vec(dump).map_err(|e| e.to_string())?;
        if bytes.len() > 96 * 1024 * 1024 {
            return Err("Vocoder stage dump exceeds 96 MiB".into());
        }
        storage::atomic_write(path, &bytes)?;
    }
    let audio = RenderedAudio::new(SAMPLE_RATE, 0.0, ChannelLayout::Mono, mono)
        .map_err(|e| e.to_string())?;
    save_wav(&args.wav, &audio).map_err(|e| e.to_string())?;
    Ok(json!({
        "scope": "isolated vocoder, physical acoustic input, no score prediction or mixer",
        "wav": args.wav,
        "acoustic_frames": physical.frames,
        "sample_rate": SAMPLE_RATE,
        "samples": expected,
        "chunk_frames": args.chunk_frames,
        "quantization": if args.native_fixedpoint { "native_fixedpoint_experimental" } else { "float" },
        "dsp": if args.reference_dsp.unwrap_or(args.native_fixedpoint) { "reference" } else { "smooth" },
        "primary_rms": (p / expected as f64).sqrt(),
        "secondary_rms": (s / expected as f64).sqrt(),
        "secondary_power_fraction": if p+s > 0.0 { s/(p+s) } else { 0.0 },
        "render_ms": render_ms,
        "original_engine_bit_exact_verified": false,
    }))
}
