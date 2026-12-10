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
            let bytes = serde_json::to_vec(&acoustic.values)
                .map_err(|e| e.to_string())?;
            if bytes.len() > 16 * 1024 * 1024 {
                return Err("Acoustic dump exceeds 16 MiB; use a shorter score".into());
            }
            rynthv::storage::atomic_write(path, &bytes)?;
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
    let cross = component_cross(primary, secondary);
    let mixed_power = (total_power + 2.0 * cross).max(0.0);
    Ok(json!({
        "native_components": {
            "primary_rms": (primary_power / count).sqrt(),
            "secondary_rms": (secondary_power / count).sqrt(),
            "secondary_power_fraction": if total_power > 0.0 { secondary_power / total_power } else { 0.0 },
            "mixed_rms": (mixed_power / count).sqrt(),
            "primary_secondary_correlation": correlation(cross, primary_power, secondary_power),
            "mixed_to_incoherent_power_db": if total_power > 0.0 {
                Some(10.0 * (mixed_power / total_power).max(1e-12).log10())
            } else { None },
            "primary_difference_power_fraction": difference_power_fraction(primary, output.audio.layout().channels() as usize),
            "secondary_difference_power_fraction": difference_power_fraction(secondary, output.audio.layout().channels() as usize),
            "primary_peak": primary.iter().fold(0.0_f32, |p, v| p.max(v.abs())),
            "secondary_peak": secondary.iter().fold(0.0_f32, |p, v| p.max(v.abs())),
            "note": "Native components are not stereo channels. Secondary power fraction is computed before summation; correlation and mixed power reveal cancellation. Difference power fraction is mean squared first difference divided by four times mean squared signal, a broadband high-frequency proxy, not band energy or a quality score."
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

fn component_cross(a: &[f32], b: &[f32]) -> f64 {
    a.iter().zip(b).map(|(&a, &b)| f64::from(a) * f64::from(b)).sum()
}

fn correlation(cross: f64, a: f64, b: f64) -> Option<f64> {
    let norm = a.sqrt() * b.sqrt();
    (norm > 0.0).then(|| (cross / norm).clamp(-1.0, 1.0))
}

fn difference_power_fraction(samples: &[f32], channels: usize) -> Option<f64> {
    // Compare adjacent samples of the same channel, not interleaved L/R.
    if channels == 0 || samples.len() <= channels { return None; }
    let (mut delta, mut energy) = (0.0_f64, 0.0_f64);
    for (&a, &b) in samples.iter().zip(&samples[channels..]) {
        let (a, b) = (f64::from(a), f64::from(b));
        delta += (b - a).powi(2);
        energy += a*a + b*b;
    }
    (energy > 0.0).then(|| (delta / (2.0 * energy)).clamp(0.0, 1.0))
}

#[cfg(test)]
mod component_diagnostics_tests {
    use super::*;
    #[test]
    fn detects_cancellation_and_distinguishes_constant_from_alternating() {
        let a = [1.0, -1.0, 1.0, -1.0];
        let b = [-1.0, 1.0, -1.0, 1.0];
        assert_eq!(correlation(component_cross(&a, &b), 4.0, 4.0), Some(-1.0));
        assert_eq!(difference_power_fraction(&a, 1), Some(1.0));
        assert_eq!(difference_power_fraction(&[1., -1., 1., -1.], 2), Some(0.0));
        assert_eq!(difference_power_fraction(&[0.; 4], 1), None);
    }
}
