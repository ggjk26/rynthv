use crate::model::*;
use std::{collections::HashSet, fs, io::Write, path::Path};

mod identity;
mod rvp;
mod svp;

pub fn is_native_path(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("rvp"))
}

pub fn load(path: &Path) -> Result<Project, String> {
    if fs::metadata(path).map_err(|e| e.to_string())?.len() > 64 * 1024 * 1024 {
        return Err("工程超过 64 MiB 读取上限".into());
    }
    let bytes = fs::read(path).map_err(|e| e.to_string())?;
    let mut project = if is_native_path(path) { rvp::decode(&bytes)? } else { svp::decode(&bytes)? };
    validate(&project)?;
    let base = std::path::absolute(path).map_err(|e| e.to_string())?;
    for track in &mut project.tracks {
        if let Some(clip) = track.instrumental.as_mut().and_then(|t| t.clip.as_mut())
            && clip.path.is_relative()
        {
            clip.path = base.parent().unwrap().join(&clip.path);
        }
    }
    project.tracks.sort_by_key(|t| t.disp_order);
    for group in project
        .library
        .iter_mut()
        .chain(project.tracks.iter_mut().map(|t| &mut t.main_group))
    {
        group.notes.sort_by_key(|n| n.onset);
    }
    Ok(project)
}

pub fn save(path: &Path, project: &Project) -> Result<(), String> {
    if !is_native_path(path) {
        return Err("原生工程文件扩展名必须为 .rvp".into());
    }
    atomic_write(path, &rvp::encode(&project_for_write(path, project)?)?)
}

pub fn export_svp(path: &Path, project: &Project) -> Result<(), String> {
    atomic_write(path, &svp::encode(project_for_write(path, project)?)?)
}

fn project_for_write(path: &Path, project: &Project) -> Result<Project, String> {
    validate(project)?;
    let mut ordered = project.clone();
    let base = std::path::absolute(path).map_err(|e| e.to_string())?;
    for track in &mut ordered.tracks {
        if let Some(clip) = track.instrumental.as_mut().and_then(|t| t.clip.as_mut())
            && let Ok(relative) = clip.path.strip_prefix(base.parent().unwrap())
        {
            clip.path = relative.to_owned();
        }
    }
    for group in ordered
        .library
        .iter_mut()
        .chain(ordered.tracks.iter_mut().map(|t| &mut t.main_group))
    {
        group.notes.sort_by_key(|n| n.onset);
    }
    Ok(ordered)
}

/// Encode self-contained score state for a DAW. External audio/voice resources
/// remain references; RVP retains editor-specific controls stripped by SVP.
pub fn encode_host_project(project: &Project) -> Result<(Vec<u8>, Vec<u8>), String> {
    validate(project)?;
    let native = rvp::encode(project)?;
    let compatible = svp::encode(project.clone())?;
    const MAX: usize = 32 * 1024 * 1024;
    if native.len() > MAX || compatible.len() > MAX {
        return Err("DAW project state exceeds 32 MiB per format".into());
    }
    Ok((native, compatible))
}

pub fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    write_staged(path, bytes, |temp, path| fs::rename(temp, path))
}

/// Publishes a complete file only if the destination does not already exist.
pub fn atomic_write_new(path: &Path, bytes: &[u8]) -> Result<bool, String> {
    write_staged(path, bytes, |temp, path| match fs::hard_link(temp, path) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(error) => Err(error),
    })
}

fn write_staged<T>(
    path: &Path,
    bytes: &[u8],
    publish: impl FnOnce(&Path, &Path) -> std::io::Result<T>,
) -> Result<T, String> {
    let temp = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
    let write_error = |error| format!("写入 {} 失败：{error}", path.display());
    let mut file = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&temp)
        .map_err(write_error)?;
    let result = (|| {
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        publish(&temp, path)
    })();
    let _ = fs::remove_file(&temp);
    result.map_err(write_error)
}

fn validate(p: &Project) -> Result<(), String> {
    let bad = |s: &str| Err(format!("工程校验失败：{s}"));
    identity::validate(p)?;
    if p.tracks.is_empty() {
        return bad("至少需要一条音轨");
    }
    for (name, dictionary) in &p.dictionaries {
        if name.trim().is_empty() || name != name.trim() {
            return bad("发音词典名称不能为空或包含首尾空白");
        }
        if dictionary.entries.iter().any(|(word, phones)| {
            word.trim().is_empty()
                || word != word.trim()
                || phones.split_whitespace().next().is_none()
        }) {
            return bad("发音词典的字词或音素无效");
        }
    }
    if p.time.tempo.first().is_none_or(|t| t.position != 0)
        || p.time.meter.first().is_none_or(|m| m.index != 0)
    {
        return bad("时间轴必须从 0 开始");
    }
    if !p.time.start_time_seconds.is_finite()
        || p.time
            .tempo
            .iter()
            .any(|t| !t.bpm.is_finite() || t.bpm <= 0.0 || t.position < 0)
        || p.time
            .tempo
            .windows(2)
            .any(|a| a[0].position >= a[1].position)
    {
        return bad("曲速必须为正数，标记按时间严格递增");
    }
    if p.time.meter.iter().any(|m| {
        m.index < 0
            || m.numerator == 0
            || m.numerator > 64
            || !m.denominator.is_power_of_two()
            || m.denominator > 64
    }) || p.time.meter.windows(2).any(|a| a[0].index >= a[1].index)
    {
        return bad("拍号或拍号位置无效");
    }
    let mut ids = HashSet::new();
    for g in p
        .library
        .iter()
        .chain(p.tracks.iter().map(|t| &t.main_group))
    {
        if g.uuid.is_empty() || !ids.insert(g.uuid.as_str()) {
            return bad("音符组 UUID 缺失或重复");
        }
        if g.notes.iter().any(|n| {
            n.duration <= 0
                || n.onset.checked_add(n.duration).is_none()
                || !(0..=127).contains(&n.pitch)
        }) {
            return bad("音符时间或 MIDI 音高无效");
        }
        for note in &g.notes {
            NotePerformance::from_note(note)
                .map_err(|error| format!("工程校验失败：音符 {}：{error}", note.lyrics))?;
            PhonemeAttributes::read(&note.attributes)
                .map_err(|error| format!("工程校验失败：音符 {}：{error}", note.lyrics))?;
            TakeSet::from_extra(&note.extra)
                .map_err(|error| format!("工程校验失败：音符 {}：{error}", note.lyrics))?;
        }
        for (name, curve) in g.parameters.iter().chain(&g.vocal_modes) {
            if name.trim().is_empty() {
                return bad("参数名称不能为空");
            }
            curve
                .validate()
                .map_err(|error| format!("工程校验失败：参数 {name}：{error}"))?;
        }
        for control in &g.pitch_controls {
            match control {
                PitchControl::Point(point) if !point.valid() => {
                    return bad("音高控制点的音高或标识无效");
                }
                PitchControl::Curve(curve) if !curve.valid() => {
                    return bad("手绘音高曲线必须包含至少两个按时间递增的有效控制点");
                }
                _ => {}
            }
        }
    }
    for track in &p.tracks {
        if !track.singing_style.valid() {
            return bad("RynthV 演唱风格强度超出范围");
        }
        if !track.effects.valid() || !track.unison.valid() { return bad("音轨效果或齐唱参数超出范围"); }
        if track.audio_clip().is_some_and(|c| !c.valid()) {
            return bad("伴奏文件路径或时间范围无效");
        }
        if track.is_instrumental()
            && (!track.groups.is_empty() || !track.main_group.notes.is_empty())
        {
            return bad("伴奏轨不能包含音符组");
        }
        if track.main_ref.group_id != track.main_group.uuid {
            return bad("主组引用不匹配");
        }
        for r in track.references() {
            TakeSet::from_extra(&r.extra)
                .map_err(|error| format!("工程校验失败：音轨 {}：{error}", track.name))?;
            let Some(group) = p.group(&r.group_id) else {
                return bad("存在悬空音符组引用");
            };
            if r.blick_absolute_begin < 0
                || (r.blick_absolute_end != -1 && r.blick_absolute_end < r.blick_absolute_begin)
            {
                return bad("片段可见范围无效");
            }
            if group.notes.iter().any(|n| {
                n.onset.checked_add(r.blick_offset).is_none()
                    || (n.onset + n.duration).checked_add(r.blick_offset).is_none()
            }) {
                return bad("实例时间溢出");
            }
            if group.pitch_controls.iter().any(|control| match control {
                PitchControl::Point(point) => point.pos.checked_add(r.blick_offset).is_none(),
                PitchControl::Curve(curve) => curve
                    .absolute_points()
                    .any(|(time, _)| time.checked_add(r.blick_offset).is_none()),
                PitchControl::Unsupported(_) => false,
            }) {
                return bad("实例音高控制时间溢出");
            }
        }
    }
    Ok(())
}


/// Supply missing legacy export defaults without modifying authored controls.
/// Unsupported legacy controls are excluded only from the synthesis projection.
fn normalize_legacy_project(project: &mut Project) {
    // Older SVP revisions can omit render settings entirely. Supply only
    // absent keys, leaving any explicitly configured export options intact.
    for (key, value) in Project::default().render_config {
        project.render_config.entry(key).or_insert(value);
    }
    // Keep legacy dF0Vbr / dF0VbrEnv values in the project, including RVP
    // saves and SVP exports. They are not equivalent to dF0VbrMod.
}

#[cfg(test)]
mod legacy_compat_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn host_snapshot_contains_native_and_portable_score() {
        let mut project = Project::default();
        let mut note = Note::new(QUARTER, QUARTER, 67);
        note.lyrics = "あ".into();
        project.tracks[0].main_group.notes.push(note);
        project.extra.insert("rynthvHostTest".into(), json!({"retained":true}));
        let (native, compatible) = encode_host_project(&project).unwrap();
        let restored = rvp::decode(&native).unwrap();
        validate(&restored).unwrap();
        assert_eq!(restored.extra["rynthvHostTest"], json!({"retained":true}));
        assert_eq!(restored.tracks[0].main_group.notes[0].lyrics, "あ");
        let portable = svp::decode(&compatible).unwrap();
        validate(&portable).unwrap();
        assert_eq!(portable.tracks[0].main_group.notes[0].pitch, 67);
        assert_eq!(portable.tracks[0].main_group.notes[0].onset, QUARTER);
        assert!(!portable.extra.contains_key("rynthvHostTest"));
        assert_eq!(compatible.last(), Some(&0));
    }

    #[test]
    fn accepts_svp_113_and_missing_optional_fields() {
        let mut value = serde_json::to_value(Project::default()).unwrap();
        value["version"] = json!(113);
        let note = Note::new(0, QUARTER, 60);
        let mut note = serde_json::to_value(note).unwrap();
        note.as_object_mut().unwrap().remove("phonemes");
        note.as_object_mut().unwrap().remove("attributes");
        note.as_object_mut().unwrap().remove("musicalType");
        value["tracks"][0]["mainGroup"]["notes"] = json!([note]);
        value.as_object_mut().unwrap().remove("library");
        value.as_object_mut().unwrap().remove("renderConfig");
        value["time"].as_object_mut().unwrap().remove("startTimeSeconds");
        let project: Project = serde_json::from_value(value).unwrap();
        assert_eq!(project.version, 113);
        assert_eq!(project.tracks[0].main_group.notes[0].musical_type, "singing");
        validate(&project).unwrap();
    }

    fn decode_svp_fixture(value: &serde_json::Value) -> Result<Project, String> {
        let mut bytes = vec![0xef, 0xbb, 0xbf];
        bytes.extend(serde_json::to_vec(value).unwrap());
        bytes.extend_from_slice(b"\0\r\n");
        let project = svp::decode(&bytes)?;
        validate(&project)?;
        Ok(project)
    }

    #[test]
    fn imports_missing_main_reference_fields_for_both_svp_generations() {
        for version in [113, 153] {
            let mut project = Project::default();
            project.version = version;
            project.tracks[0].main_group.notes.push(Note::new(QUARTER, QUARTER, 60));
            let mut value = serde_json::to_value(project).unwrap();
            let track = value["tracks"][0].as_object_mut().unwrap();
            track.remove("dispOrder");
            track.remove("dispColor");
            let reference = track["mainRef"].as_object_mut().unwrap();
            for key in ["uuid", "groupID", "blickAbsoluteBegin", "blickAbsoluteEnd",
                        "blickOffset", "pitchOffset", "mute", "database"] {
                reference.remove(key);
            }
            let decoded = decode_svp_fixture(&value).unwrap();
            let track = &decoded.tracks[0];
            assert_eq!(track.main_ref.group_id, track.main_group.uuid);
            assert_eq!(track.main_ref.blick_absolute_begin, 0);
            assert_eq!(track.main_ref.blick_absolute_end, -1);
            assert_eq!(track.main_ref.blick_offset, 0);
            assert_eq!(track.main_ref.pitch_offset, 0);
            assert!(!track.main_ref.mute);
            assert_eq!(track.main_ref.database, json!({}));
            assert_eq!(track.main_ref.note_range(&track.main_group.notes[0]), Some((QUARTER, 2 * QUARTER)));
            assert_eq!(decoded.end(), 2 * QUARTER);
        }
    }

    #[test]
    fn derives_finite_library_bounds_and_preserves_explicit_crops() {
        let mut project = Project::default();
        let mut group = Group::new("shared");
        group.notes.push(Note::new(-QUARTER, QUARTER, 60));
        group.notes.push(Note::new(QUARTER, 2 * QUARTER, 62));
        let mut inferred = GroupRef::new(&group, -1);
        inferred.blick_offset = 4 * QUARTER;
        inferred.pitch_offset = 3;
        let mut cropped = inferred.clone();
        cropped.renew_identity();
        cropped.blick_absolute_begin = 5 * QUARTER;
        cropped.blick_absolute_end = 6 * QUARTER;
        cropped.mute = true;
        let empty = Group::new("empty");
        let mut empty_ref = GroupRef::new(&empty, -1);
        empty_ref.blick_offset = 8 * QUARTER;
        project.tracks[0].groups = vec![inferred, cropped, empty_ref];
        project.library = vec![group, empty];
        let mut value = serde_json::to_value(project).unwrap();
        for index in [0, 2] {
            let reference = value["tracks"][0]["groups"][index].as_object_mut().unwrap();
            reference.remove("blickAbsoluteBegin");
            reference.remove("blickAbsoluteEnd");
        }
        let decoded = decode_svp_fixture(&value).unwrap();
        let refs = &decoded.tracks[0].groups;
        assert_eq!((refs[0].blick_absolute_begin, refs[0].blick_absolute_end), (3 * QUARTER, 7 * QUARTER));
        assert_eq!(refs[0].pitch_offset, 3);
        assert_eq!((refs[1].blick_absolute_begin, refs[1].blick_absolute_end), (5 * QUARTER, 6 * QUARTER));
        assert!(refs[1].mute);
        assert_eq!((refs[2].blick_absolute_begin, refs[2].blick_absolute_end), (8 * QUARTER, 9 * QUARTER));
        let exported = svp::decode(&svp::encode(decoded).unwrap()).unwrap();
        validate(&exported).unwrap();
        assert_eq!(exported.tracks[0].groups[0].blick_absolute_end, 7 * QUARTER);
    }

    #[test]
    fn explicit_invalid_bounds_and_dangling_group_are_not_repaired() {
        let mut value = serde_json::to_value(Project::default()).unwrap();
        value["tracks"][0]["mainRef"]["blickAbsoluteBegin"] = json!("invalid");
        assert!(decode_svp_fixture(&value).is_err());
        value["tracks"][0]["mainRef"]["blickAbsoluteBegin"] = json!(10);
        value["tracks"][0]["mainRef"]["blickAbsoluteEnd"] = json!(5);
        assert!(decode_svp_fixture(&value).is_err());
        value["tracks"][0]["mainRef"]["blickAbsoluteEnd"] = json!(-1);
        value["tracks"][0]["mainRef"]["groupID"] = json!("missing-group");
        assert!(decode_svp_fixture(&value).is_err());
    }

    #[test]
    fn vocal_audio_metadata_roundtrips_without_becoming_instrumental() {
        use crate::synthesis::plan::Planner;
        for version in [113, 153] {
            let mut project = Project::default();
            project.version = version;
            project.tracks[0].main_group.notes.push(Note::new(0, QUARTER, 60));
            let audio = json!({"filename":"missing.wav","duration":2.0});
            project.tracks[0].main_ref.extra.insert("audio".into(), audio.clone());
            let imported = svp::decode(&svp::encode(project).unwrap()).unwrap();
            let native = rvp::decode(&rvp::encode(&imported).unwrap()).unwrap();
            let exported = svp::decode(&svp::encode(native).unwrap()).unwrap();
            validate(&exported).unwrap();
            assert!(!exported.tracks[0].is_instrumental());
            assert_eq!(exported.tracks[0].main_ref.extra["audio"], audio);
            let mut planner = Planner::default();
            let plan = planner.update(&exported, 1, |_| None);
            assert_eq!(plan.requests.len(), 1);
            assert!(!plan.requests.values().next().unwrap().input.voice.instance_options.contains_key("audio"));
        }
    }

    #[test]
    fn actual_instrumental_reference_remains_an_audio_clip() {
        use crate::synthesis::plan::Planner;
        let mut value = serde_json::to_value(Project::default()).unwrap();
        value["tracks"][0]["mainRef"]["isInstrumental"] = json!(true);
        value["tracks"][0]["mainRef"]["audio"] = json!({"filename":"missing.wav","duration":2.0});
        let project = decode_svp_fixture(&value).unwrap();
        assert!(project.tracks[0].is_instrumental());
        assert_eq!(project.tracks[0].audio_clip().unwrap().duration_seconds, 2.0);
        let mut planner = Planner::default();
        assert!(planner.update(&project, 1, |_| None).requests.is_empty());
    }

    #[test]
    fn legacy_vibrato_survives_svp_rvp_svp_but_is_not_a_model_input() {
        use crate::synthesis::plan::Planner;
        let mut project = Project::default();
        project.version = 113;
        let group = &mut project.tracks[0].main_group;
        let legacy_curve = Automation {
            points: vec![(0, 0.3), (QUARTER, 0.8)],
            ..Automation::default()
        };
        group.parameters.insert("dF0Vbr".into(), legacy_curve.clone());
        group.parameters.insert("dF0VbrEnv".into(), legacy_curve.clone());
        let mut note = Note::new(0, QUARTER, 60);
        note.attributes.insert("dF0Vbr".into(), json!(0.3));
        note.attributes.insert("dF0VbrMod".into(), json!(1.2));
        note.extra.insert("dF0VbrEnv".into(), json!(0.8));
        group.notes.push(note);
        let imported = svp::decode(&svp::encode(project).unwrap()).unwrap();
        let native = rvp::decode(&rvp::encode(&imported).unwrap()).unwrap();
        let roundtrip = svp::decode(&svp::encode(native).unwrap()).unwrap();
        validate(&roundtrip).unwrap();
        let group = &roundtrip.tracks[0].main_group;
        assert_eq!(group.parameters["dF0Vbr"], legacy_curve);
        assert_eq!(group.parameters["dF0VbrEnv"], legacy_curve);
        assert_eq!(group.notes[0].attributes["dF0Vbr"], json!(0.3));
        assert_eq!(group.notes[0].extra["dF0VbrEnv"], json!(0.8));
        assert_eq!(group.notes[0].attributes["dF0VbrMod"], json!(1.2));
        let mut planner = Planner::default();
        let plan = planner.update(&roundtrip, 1, |_| None);
        let input = &plan.requests.values().next().unwrap().input;
        assert!(!input.automation.contains_key("dF0Vbr"));
        assert!(!input.automation.contains_key("dF0VbrEnv"));
        assert_eq!(input.notes[0].attributes["dF0Vbr"], json!(0.3));
        assert!(!input.notes[0].extensions.contains_key("dF0VbrEnv"));
        assert_eq!(input.notes[0].attributes["dF0VbrMod"], json!(1.2));
    }

    #[test]
    fn legacy_takes_and_numeric_vocal_mode_survive_roundtrip() {
        let mut project = Project::default();
        project.version = 153;
        let reference = &mut project.tracks[0].main_ref;
        let takes = json!({"activeTakeId": 1, "takes": [
            {"id": 0, "expr": 0.0, "liked": false},
            {"id": 1, "expr": 0.5, "liked": true}
        ]});
        reference.extra.remove("takes");
        reference.extra.insert("pitchTakes".into(), takes.clone());
        reference.extra.insert("timbreTakes".into(), takes.clone());
        reference.extra.insert("voice".into(), json!({
            "vocalModeInherited": false, "vocalModePreset": "",
            "vocalModeParams": {"Ballade": 150.0}
        }));
        let imported = svp::decode(&svp::encode(project).unwrap()).unwrap();
        let native = rvp::decode(&rvp::encode(&imported).unwrap()).unwrap();
        let exported = svp::decode(&svp::encode(native).unwrap()).unwrap();
        validate(&exported).unwrap();
        let extra = &exported.tracks[0].main_ref.extra;
        assert_eq!(extra["pitchTakes"], takes);
        assert_eq!(extra["timbreTakes"], takes);
        assert_eq!(extra["voice"]["vocalModeParams"]["Ballade"], json!(150.0));
        assert_eq!(VoiceSettings::from_extra(extra).unwrap().style("Ballade", [true; 3]).as_array(),
            [150.0; 3]);
    }
}
