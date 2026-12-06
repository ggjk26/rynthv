use crate::model::{AudioClip, InstrumentalTrack, PitchControl, Project};
use serde_json::Value;

mod fields;

pub(super) fn decode(bytes: &[u8]) -> Result<Project, String> {
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    let end = bytes
        .iter()
        .rposition(|&byte| byte != 0 && !byte.is_ascii_whitespace())
        .map_or(0, |index| index + 1);
    let parse_error = |error| format!("SVP 解析失败：{error}");
    let mut document = serde_json::from_slice(&bytes[..end]).map_err(parse_error)?;
    fields::import(&mut document).map_err(|error| format!("SVP 兼容处理失败：{error}"))?;
    let mut project: Project = serde_json::from_value(document).map_err(parse_error)?;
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
    project.render_config.remove("pseudoSurround");
    if matches!(
        project.render_config.get("numChannels").and_then(Value::as_u64),
        Some(6 | 8)
    ) {
        project.render_config.insert("numChannels".into(), 2.into());
    }
    for track in &mut project.tracks {
        track.effects = Default::default();
        track.unison = Default::default();
        track.singing_style = Default::default();
        track.extra.retain(|key, _| !key.starts_with("rynthv"));
        if let Some(instrumental) = track.instrumental.take() {
            track
                .main_ref
                .extra
                .insert("isInstrumental".into(), true.into());
            if let Some(clip) = instrumental.clip {
                let reference = &mut track.main_ref;
                // Keep the imported blick exactly when the clip hasn't moved.
                let original_onset = project.time.seconds_at(reference.blick_offset).max(0.0);
                if original_onset != clip.onset_seconds {
                    reference.blick_offset = project.time.position_at(clip.onset_seconds);
                }
                let mut audio = match reference.extra.remove("audio") {
                    Some(Value::Object(audio)) => audio,
                    _ => Default::default(),
                };
                let filename =
                    serde_json::to_value(&clip.path).map_err(|error| error.to_string())?;
                audio.insert("filename".into(), filename);
                audio.insert("duration".into(), clip.duration_seconds.into());
                reference.extra.insert("audio".into(), Value::Object(audio));
            } else {
                track.main_ref.extra.remove("audio");
            }
        }
    }
    for group in project
        .library
        .iter_mut()
        .chain(project.tracks.iter_mut().map(|track| &mut track.main_group))
    {
        for note in &mut group.notes {
            note.automatic_phonemes = false;
        }
        for control in &mut group.pitch_controls {
            if let PitchControl::Curve(curve) = control {
                curve.extra.remove("rynthvDecorationNote");
            }
        }
    }
    let serialize_error = |error| format!("SVP 序列化失败：{error}");
    let mut document = serde_json::to_value(project).map_err(serialize_error)?;
    fields::export(&mut document);
    let mut bytes = serde_json::to_vec_pretty(&document).map_err(serialize_error)?;
    bytes.push(0);
    Ok(bytes)
}


#[cfg(test)]
mod vocal_mode_roundtrip_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn unsupported_mode_and_named_preset_survive_svp_roundtrip(){
        let mut project=Project::default();
        let voice=json!({
            "vocalModePreset":"Joyfu",
            "vocalModeParams":{
                "Joyfu":{"pitch":35.0,"timbre":70.0,"pronunciation":45.0},
                "Soft":25.0
            }
        });
        project.tracks[0].main_ref.extra.insert("voice".into(),voice.clone());
        let bytes=encode(project).unwrap();
        let decoded=decode(&bytes).unwrap();
        let settings=decoded.tracks[0].main_ref.extra.get("voice").unwrap();
        assert_eq!(settings.get("vocalModeParams"),voice.get("vocalModeParams"));
        assert_eq!(settings.get("vocalModePreset"),voice.get("vocalModePreset"));
    }
}
