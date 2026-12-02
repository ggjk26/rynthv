use super::args::RenderArgs;
use rynthv::synthesis::{
    audio::save_wav,
    engine,
    score::ExplicitScore,
    voice::{PreparedVoice, VoiceInventory, session_identity},
};
use serde_json::{Value, json};
use std::{fs, time::Instant};

pub fn run(
    args: &RenderArgs,
    inventory: &VoiceInventory,
    voice: &PreparedVoice,
) -> Result<Value, String> {
    voice.ensure_renderable().map_err(|error| error.to_string())?;
    if fs::metadata(&args.input)
        .map_err(|error| error.to_string())?
        .len()
        > 16 * 1024 * 1024
    {
        return Err("Explicit score JSON exceeds 16 MiB".into());
    }
    let score: ExplicitScore =
        serde_json::from_slice(&fs::read(&args.input).map_err(|error| error.to_string())?)
            .map_err(|error| format!("Invalid explicit score: {error}"))?;
    let phrase = score
        .prepare(
            voice.model("duration").map_err(|error| error.to_string())?,
            voice.family,
        )
        .map_err(|error| error.to_string())?;
    let name = &inventory
        .configuration
        .as_ref()
        .ok_or("Voice metadata is unavailable")?
        .name;
    let identity = if voice.family.requires_identity() {
        Some(match args.duration_identity {
            Some(identity) => identity,
            None => session_identity::saved_identity(name, voice.family.model_version())
                .map_err(|error| error.to_string())?,
        })
    } else if args.duration_identity.is_some() {
        return Err("原生 SV1 时长模型不接受 --duration-identity 条件。".into());
    } else {
        None
    };
    #[cfg(feature = "synth-profile")]
    if args.profile.is_some() {
        rynthv::synthesis::profiling::start();
    }
    let started = Instant::now();
    let output = engine::synthesize_with_acoustic_observer(voice, identity, &phrase, |stage| {
        eprintln!("合成：{}", stage.label());
        Ok(())
    }, |acoustic| {
        if let Some(path) = &args.dump_acoustic {
            use rynthv::synthesis::voice::VoiceError;
            let bytes = serde_json::to_vec(&acoustic.values)
                .map_err(|e| VoiceError::new(e.to_string()))?;
            if bytes.len() > 16 * 1024 * 1024 {
                return Err(VoiceError::new("Acoustic dump exceeds 16 MiB; use a shorter score"));
            }
            rynthv::storage::atomic_write(path, &bytes).map_err(VoiceError::new)?;
        }
        Ok(())
    })
    .map_err(|error| error.to_string());
    let render_ms = started.elapsed().as_secs_f64() * 1000.0;
    #[cfg(feature = "synth-profile")]
    if let Some(path) = &args.profile {
        let profile = rynthv::synthesis::profiling::finish();
        let bytes = serde_json::to_vec_pretty(&profile).map_err(|error| error.to_string())?;
        rynthv::storage::atomic_write(path, &bytes)?;
    }
    let output = output?;
    if let Some(path) = &args.dump_duration {
        let duration = &output.state.duration;
        let report = json!({
            "schema": 1,
            "start_seconds": output.state.prepared.phrase.start_seconds,
            "frame_seconds": rynthv::synthesis::score::FRAME_SECONDS,
            "predicted": duration.default_durations,
            "applied": duration.durations,
            "phones": output.state.prepared.phones.iter().map(|phone| json!({
                "record_index": phone.note_index, "language": phone.language, "token": phone.token,
            })).collect::<Vec<_>>(),
        });
        let bytes = serde_json::to_vec_pretty(&report).map_err(|error| error.to_string())?;
        rynthv::storage::atomic_write(path, &bytes)?;
    }
    let started = Instant::now();
    save_wav(&args.wav, &output.audio).map_err(|error| error.to_string())?;
    let wav_write_ms = started.elapsed().as_secs_f64() * 1000.0;
    let peak = output
        .audio
        .samples()
        .iter()
        .fold(0.0_f32, |peak, value| peak.max(value.abs()));
    let rms = (output
        .audio
        .samples()
        .iter()
        .map(|&value| f64::from(value).powi(2))
        .sum::<f64>()
        / output.audio.samples().len() as f64)
        .sqrt();
    // Diagnose the native components on the same visible timeline without
    // the editor mixer, peak normalization or destructive postprocessing.
    let components = &output.state.components;
    let primary = components.component_samples(&output.audio, false)
        .map_err(|error| error.to_string())?;
    let secondary = components.component_samples(&output.audio, true)
        .map_err(|error| error.to_string())?;
    let power = |samples: &[f32]| samples.iter()
        .map(|&v| f64::from(v).powi(2)).sum::<f64>();
    let primary_power = power(primary);
    let secondary_power = power(secondary);
    let count = primary.len().max(1) as f64;
    let total_power = primary_power + secondary_power;
    Ok(json!({
        "native_components": {
            "primary_rms": (primary_power / count).sqrt(),
            "secondary_rms": (secondary_power / count).sqrt(),
            "secondary_power_fraction": if total_power > 0.0 { secondary_power / total_power } else { 0.0 },
            "primary_peak": primary.iter().fold(0.0_f32, |p, v| p.max(v.abs())),
            "secondary_peak": secondary.iter().fold(0.0_f32, |p, v| p.max(v.abs())),
            "note": "Native components are not stereo channels; fraction is computed before summation."
        },
        "wav": args.wav,
        "sample_rate": output.audio.sample_rate(),
        "channels": output.audio.layout().channels(),
        "frames": output.audio.frames(),
        "start_seconds": output.audio.start_seconds(),
        "duration_seconds": output.audio.duration_seconds(),
        "peak": peak,
        "rms": rms,
        "render_ms": render_ms,
        "wav_write_ms": wav_write_ms,
        "stage_timings": output.timings,
        "identity_source": if args.duration_identity.is_some() { "explicit model conditioning" } else if voice.family.requires_identity() { "saved RynthV context" } else { "not required" },
        "original_engine_bit_exact_verified": false,
    }))
}
