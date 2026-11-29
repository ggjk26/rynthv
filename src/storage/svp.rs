use crate::model::{AudioClip, InstrumentalTrack, PitchControl, Project};
use serde_json::{Value, json};

pub(super) fn decode(bytes: &[u8]) -> Result<Project, String> {
    let bytes = bytes.trim_ascii_end();
    let bytes = bytes.strip_suffix(&[0]).unwrap_or(bytes);
    let mut project: Project =
        serde_json::from_slice(bytes).map_err(|error| format!("SVP 解析失败：{error}"))?;
    super::normalize_legacy_project(&mut project);
    for track in &mut project.tracks {
        let reference = &mut track.main_ref;
        if track.instrumental.is_some()
            || reference
                .extra
                .get("isInstrumental")
                .and_then(Value::as_bool)
                != Some(true)
        {
            continue;
        }
        let clip = reference.extra.get("audio").and_then(|audio| {
            let clip = AudioClip {
                path: audio.get("filename")?.as_str()?.into(),
                onset_seconds: project.time.seconds_at(reference.blick_offset).max(0.0),
                duration_seconds: audio.get("duration")?.as_f64()?,
            };
            clip.valid().then_some(clip)
        });
        track.instrumental = Some(InstrumentalTrack { clip });
    }
    Ok(project)
}

pub(super) fn encode(mut project: Project) -> Result<Vec<u8>, String> {
    project.dictionaries.clear();
    project.extra.retain(|key, _| !key.starts_with("rynthv"));
    for track in &mut project.tracks {
        track.effects = Default::default();
        track.unison = Default::default();
        track.extra.retain(|key, _| !key.starts_with("rynthv"));
        if let Some(instrumental) = track.instrumental.take() {
            track
                .main_ref
                .extra
                .insert("isInstrumental".into(), true.into());
            track.main_ref.extra.remove("audio");
            if let Some(clip) = instrumental.clip {
                track.main_ref.blick_offset = project.time.position_at(clip.onset_seconds);
                track.main_ref.extra.insert(
                    "audio".into(),
                    json!({
                        "filename": clip.path,
                        "duration": clip.duration_seconds,
                    }),
                );
            }
        }
    }
    for group in project
        .library
        .iter_mut()
        .chain(project.tracks.iter_mut().map(|track| &mut track.main_group))
    {
        for control in &mut group.pitch_controls {
            if let PitchControl::Curve(curve) = control {
                curve.extra.remove("rynthvDecorationNote");
            }
        }
    }
    let mut bytes = serde_json::to_vec_pretty(&project).map_err(|error| error.to_string())?;
    bytes.push(0);
    Ok(bytes)
}
