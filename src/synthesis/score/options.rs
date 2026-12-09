//! Validate synthesis options against the selected voice family's support.
//! Unknown options are reported. Legacy take metadata has an explicit,
//! non-destructive compatibility fallback.

use serde_json::Value;

use crate::{
    model::{
        Automation, Extra, Language, NoteMode, NotePerformance, Parameter, PhonemeAttributes,
        PhonemeParameter, VoiceParameter, VoiceSettings, database_language,
        pitch::PitchControl,
    },
    synthesis::{
        plan::{NoteInput, OwnerInput},
        voice::{Result, VoiceError, VoiceFamily},
    },
};

pub(super) fn validate_owner(input: &OwnerInput, family: VoiceFamily) -> Result<()> {
    for (name, curve) in input.automation.iter().chain(&input.track_automation) {
        let parameter = Parameter::from_key(name)
            .ok_or_else(|| VoiceError::new(format!("Unsupported automation {name}")))?;
        // Imported pitch deviations can exceed the editor's +/-12 semitone
        // lane. Validate their structure/finite values, then bound sampled
        // offsets in the render path instead of rejecting the whole group.
        let range = if parameter == Parameter::Pitch {
            (f64::NEG_INFINITY, f64::INFINITY)
        } else {
            parameter.range()
        };
        validate_automation(curve, range, name)?;
    }
    for (name, curve) in &input.vocal_modes {
        validate_automation(curve, (-150.0, 150.0), name)?;
    }
    for (name, curve) in &input.track_vocal_modes {
        validate_automation(curve, (-150.0, 150.0), name)?;
    }
    for control in &input.pitch_controls {
        if matches!(control, PitchControl::Point(_)) && family != VoiceFamily::Sv2 {
            return Err(VoiceError::new(
                "音高控制点仅支持二代歌声；当前歌声请改用手绘音高曲线。",
            ));
        }
        let extra = match control {
            PitchControl::Curve(curve) if curve.valid() => &curve.extra,
            PitchControl::Point(point) if point.valid() => &point.extra,
            PitchControl::Unsupported(_) => return unsupported("unknown pitch control"),
            _ => return Err(VoiceError::new("Invalid pitch control")),
        };
        if let Some(key) = extra.keys().find(|key| key.as_str() != "scriptData") {
            return unsupported(format!("pitch control option {key}"));
        }
    }
    if let Some(key) = input.group_options.keys().next() {
        return unsupported(format!("group option {key}"));
    }
    for (label, values) in [
        ("instance", &input.voice.instance_options),
        ("track default", &input.voice.track_default_options),
    ] {
        VoiceSettings::from_extra(values).map_err(VoiceError::new)?;
        for (key, value) in values {
            let supported = match key.as_str() {
                "isInstrumental" => value.as_bool() == Some(false),
                "dictionary" => value.is_string(),
                "voicePresetName" => value.as_str() == Some(""),
                "voice" => {
                    validate_voice(value, label)?;
                    true
                }
                "takes" => {
                    super::retakes::validate_instance(value)?;
                    true
                }
                "pitchTakes" | "timbreTakes" => {
                    legacy_take_fallback(key, value);
                    true
                }
                _ => false,
            };
            if !supported {
                return unsupported(format!("{label} option {key}"));
            }
        }
    }
    let dictionary = input
        .voice
        .instance_options
        .get("dictionary")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .or_else(|| {
            input
                .voice
                .track_default_options
                .get("dictionary")
                .and_then(Value::as_str)
        })
        .unwrap_or("");
    if !dictionary.is_empty() && input.voice.dictionary.is_none() {
        return Err(VoiceError::new(format!(
            "工程中找不到发音词典：{dictionary}"
        )));
    }
    if !input.voice.track_options.is_empty() || !input.project_options.is_empty() {
        return unsupported("additional track/project synthesis options");
    }
    if let Some(key) = input.output_options.keys().next() {
        return unsupported(format!("render option {key}"));
    }
    if !input.tempo.extensions.is_empty() || !input.tempo.event_extensions.is_empty() {
        return unsupported("additional tempo mapping options");
    }
    report_legacy_note_controls(input);
    Ok(())
}

fn validate_automation(curve: &Automation, range: (f64, f64), name: &str) -> Result<()> {
    curve.validate().map_err(VoiceError::new)?;
    if let Some(key) = curve.extra.keys().find(|key| key.as_str() != "scriptData") {
        return unsupported(format!("automation {name} option {key}"));
    }
    if curve
        .points
        .iter()
        .any(|(_, value)| *value < range.0 || *value > range.1)
    {
        return Err(VoiceError::new(format!(
            "Automation {name} is outside its supported range"
        )));
    }
    Ok(())
}

pub(super) fn validate_note(note: &NoteInput, family: VoiceFamily) -> Result<()> {
    PhonemeAttributes::read(&note.attributes).map_err(VoiceError::new)?;
    validate_performance(
        NotePerformance::from_parts(&note.musical_type, &note.attributes)
            .map_err(VoiceError::new)?,
        family,
    )?;
    for (key, value) in &note.attributes {
        let supported = match key.as_str() {
            "muted" => value.is_boolean(),
            "evenSyllableDuration" => value.is_boolean(),
            "languageOverride" => value
                .as_str()
                .is_some_and(|id| id.is_empty() || Language::parse(id).is_some()),
            // The alphabet is checked after resolving the note's language.
            "phonesetOverride" | "phoneset" => value.as_str().is_some_and(|id| super::lyrics::Alphabet::parse(id).is_some()),
            "instantMode" => value.is_boolean(),
            // The typed performance parser above validates these values.
            "expValueX" | "expValueY" | "dF0VbrMod" | "rTone" | "rIntonation" => true,
            "phonemes" => {
                validate_phonemes(value, note.id)?;
                true
            }
            key if legacy_note_control(key) => valid_legacy_note_control(key, value),
            _ => false,
        };
        if !supported {
            return unsupported(format!("note {} attribute {key}", note.id));
        }
    }
    for (key, value) in &note.extensions {
        let supported = match key.as_str() {
            "accent" => matches!(value.as_str(), Some("" | "1" | "2" | "3" | "4" | "5")),
            "detune" => value.as_f64().is_some_and(f64::is_finite),
            // Studio's cached expression settings are regenerated by our
            // pitch model; user-authored attributes are validated separately.
            "instantMode" => value.is_boolean(),
            "systemAttributes" => value.is_object(),
            "takes" => {
                super::retakes::validate(value, family)?;
                true
            }
            "pitchTakes" | "timbreTakes" => {
                legacy_take_fallback(key, value);
                true
            }
            _ => false,
        };
        if !supported {
            return unsupported(format!("note {} option {key}", note.id));
        }
    }
    Ok(())
}

fn validate_phonemes(value: &Value, note_id: u64) -> Result<()> {
    let entries = value
        .as_array()
        .ok_or_else(|| VoiceError::new("Note phoneme attributes must be an array"))?;
    for (index, value) in entries.iter().enumerate() {
        let fields = value
            .as_object()
            .ok_or_else(|| VoiceError::new("Phoneme attributes must be objects"))?;
        if let Some(key) = fields.keys().find(|key| {
            !(key.as_str() == "alt" && fields.get(key.as_str()).and_then(Value::as_u64) == Some(0))
                && !PhonemeParameter::ALL
                    .iter()
                    .any(|parameter| parameter.key() == key.as_str())
        }) {
            return unsupported(format!("note {note_id} phoneme {index} attribute {key}"));
        }
    }
    Ok(())
}

pub(super) fn validate_performance(value: NotePerformance, family: VoiceFamily) -> Result<()> {
    value.validate().map_err(VoiceError::new)?;
    if family == VoiceFamily::Sv1 && (value.expression_x != 0.0 || value.expression_y != 0.0) {
        return Err(VoiceError::new("原生一代歌声暂不支持二维演绎参数。"));
    }
    if family == VoiceFamily::Sv1 && value.mode == NoteMode::Rap {
        return Err(VoiceError::new("原生一代歌声暂不支持说唱合成。"));
    }
    Ok(())
}

pub(super) fn language(input: &OwnerInput, default: Language) -> Result<Language> {
    let mut selected = default;
    for database in [&input.voice.track_default_database, &input.voice.database] {
        selected = database_language(database, selected).map_err(VoiceError::new)?;
        validate_phone_set(database.get("phonesetOverride"), selected)?;
    }
    Ok(selected)
}

pub(super) fn note_language(note: &NoteInput, inherited: Language) -> Result<Language> {
    let language = match note.attributes.get("languageOverride") {
        None => inherited,
        Some(Value::String(id)) if id.is_empty() => inherited,
        Some(Value::String(id)) => Language::parse(id)
            .ok_or_else(|| VoiceError::new(format!("音符 {} 的语言无效：{id}", note.id)))?,
        Some(_) => return unsupported(format!("note {} non-string language override", note.id)),
    };
    validate_phone_set(note.attributes.get("phonesetOverride"), language)?;
    validate_phone_set(note.attributes.get("phoneset"), language)?;
    Ok(language)
}

/// Explicit note settings override group/track settings. No alphabet tag
/// keeps the existing native-input behavior for old projects.
pub(super) fn alphabet(input:&OwnerInput,note:&NoteInput)->super::lyrics::Alphabet{
    use super::lyrics::Alphabet;
    for value in [note.attributes.get("phoneset"),note.attributes.get("phonesetOverride"),
        input.voice.database.get("phonesetOverride"),input.voice.track_default_database.get("phonesetOverride")]{
        if let Some(id)=value.and_then(Value::as_str).filter(|id|!id.is_empty()){
            if let Some(alphabet)=Alphabet::parse(id){return alphabet;}
        }
    }
    Alphabet::Native
}

fn validate_phone_set(value: Option<&Value>, language: Language) -> Result<()> {
    match value {
        None => Ok(()),
        Some(Value::String(id)) if id.is_empty() || id == "system" || id == "xsampa" || id == language.phoneme_alphabet() => Ok(()),
        Some(value) => Err(VoiceError::new(format!(
            "{}的音素集应为 {}，当前为 {value}",
            language.label(),
            language.phoneme_alphabet()
        ))),
    }
}

pub(super) fn muted(attributes: &Extra) -> Result<bool> {
    match attributes.get("muted") {
        None => Ok(false),
        Some(Value::Bool(muted)) => Ok(*muted),
        _ => unsupported("non-boolean note mute"),
    }
}

fn validate_voice(value: &Value, scope: &str) -> Result<()> {
    let Some(object) = value.as_object() else {
        return unsupported(format!("{scope} non-object voice"));
    };
    for (key, value) in object {
        if VoiceParameter::ALL
            .iter()
            .any(|parameter| parameter.key() == key)
        {
            // The typed parser above validates the supported scalar range.
            continue;
        }
        let supported = match key.as_str() {
            "vocalModeInherited" => value.is_boolean(),
            "vocalModePreset" => value.is_string(), // Preserve presets from other voicebanks.
            "vocalModeParams" => {
                validate_vocal_modes(value, scope)?;
                true
            }
            // Accept both Studio's f32 representation and JSON decimal 0.7.
            "choirSeatingSeparation" => value.as_f64().is_some_and(|v| v as f32 == 0.7_f32),
            key if legacy_voice_control(key) => legacy_number(value),
            _ => false,
        };
        if !supported {
            return unsupported(format!("{scope} voice.{key} = {value}"));
        }
    }
    Ok(())
}

fn validate_vocal_modes(value: &Value, scope: &str) -> Result<()> {
    let Some(modes) = value.as_object() else {
        return unsupported(format!("{scope} non-object vocal mode parameters"));
    };
    for (name, values) in modes {
        // The typed settings parser already validated shared percentages.
        if values.is_number() {
            continue;
        }
        if !values.is_object(){
            return unsupported(format!("{scope} non-object vocal mode {name}"));
        }
        // VoiceSettings validates the known numeric components. Unknown
        // per-mode extensions survive SVP/RVP roundtrips but are never
        // forwarded to the model; they must not mute an entire phrase.
    }
    Ok(())
}

// Documented Studio 1 note and voice attributes. These are not equivalent
// to the native neural expression controls. The compatibility DSP consumes
// pitch, vibrato and timing. Remaining fields are preserved for round-tripping.
// Do not whitelist arbitrary dF0/tF0 prefixes.
fn legacy_voice_control(key: &str) -> bool {
    matches!(key, "tF0Left" | "tF0Right" | "dF0Left" | "dF0Right"
        | "tF0VbrStart" | "tF0VbrLeft" | "tF0VbrRight" | "dF0Vbr" | "fF0Vbr")
}

fn legacy_note_control(key: &str) -> bool {
    legacy_voice_control(key) || matches!(key,
        "tF0Offset" | "pF0Vbr" | "tNoteOffset" | "exprGroup" | "dur" | "alt")
}

fn legacy_number(value: &Value) -> bool {
    // A null optional override uses the inherited/default behavior.
    value.is_null() || value.as_f64().is_some_and(f64::is_finite)
}

fn valid_legacy_note_control(key: &str, value: &Value) -> bool {
    match key {
        "exprGroup" => value.is_null() || value.is_string(),
        "dur" => value.is_null() || value.as_array().is_some_and(|entries| {
            entries.iter().all(|entry| entry.is_null()
                || entry.as_f64().is_some_and(|v| v.is_finite() && v >= 0.0))
        }),
        "alt" => value.is_null() || value.as_array().is_some_and(|entries| {
            entries.iter().all(|entry| entry.is_null() || entry.as_u64().is_some())
        }),
        _ => legacy_number(value),
    }
}

fn report_legacy_note_controls(input: &OwnerInput) {
    let mut keys = std::collections::BTreeSet::new();
    for note in &input.notes {
        for key in note.attributes.keys() {
            if matches!(key.as_str(), "exprGroup" | "alt") {
                keys.insert(key.as_str());
            }
        }
    }
     if !keys.is_empty() {
        eprintln!(
            "RynthV: group {} uses legacy SV1 controls {:?}; unsupported legacy fields preserved; native defaults used",
            input.group_id, keys
        );
    }
}

fn unsupported<T>(feature: impl std::fmt::Display) -> Result<T> {
    Err(VoiceError::new(format!(
        "Synthesis does not yet support {feature}"
    )))
}


/// Legacy SVP stores pitch and timbre takes separately as expression records,
/// not as the integer seeds used by the native TakeSet. Do not reinterpret
/// expression values as random seeds. The original fields remain in Extra
/// for project round-tripping; only synthesis falls back to native takes
/// (or their default seeds when absent).
fn legacy_take_fallback(key: &str, value: &Value) {
    if !legacy_take_is_default(value) {
        eprintln!(
            "RynthV: legacy {key} selection is not supported; using native/default take for synthesis (original data preserved)"
        );
    }
}

fn legacy_take_is_default(value: &Value) -> bool {
    value.get("activeTakeId").and_then(Value::as_u64) == Some(0)
        && value.get("takes").and_then(Value::as_array).is_some_and(|takes| {
            takes.iter().any(|take| {
                take.get("id").and_then(Value::as_u64) == Some(0)
                    && take.get("expr").and_then(Value::as_f64) == Some(0.0)
            })
        })
}

#[cfg(test)]
mod legacy_take_tests {
    use super::*;
    use crate::{model::{Note, Project, QUARTER}, synthesis::plan::Planner};
    use serde_json::json;

    fn legacy_default() -> Value {
        json!({"activeTakeId": 0, "takes": [{"id": 0, "expr": 0.0, "liked": false}]})
    }

    #[test]
    fn legacy_take_fields_do_not_block_owner_or_note_synthesis() {
        let mut project = Project::default();
        let track = &mut project.tracks[0];
        let mut note = Note::new(0, QUARTER, 60);
        note.extra.remove("takes");
        for key in ["pitchTakes", "timbreTakes"] {
            track.main_ref.extra.insert(key.into(), legacy_default());
            note.extra.insert(key.into(), legacy_default());
        }
        track.main_ref.extra.remove("takes");
        track.main_group.notes.push(note);
        let mut planner = Planner::default();
        let plan = planner.update(&project, 1, |_| None);
        let input = &plan.requests.values().next().unwrap().input;
        for family in [VoiceFamily::Sv1, VoiceFamily::Sv2Compatible, VoiceFamily::Sv2] {
            validate_owner(input, family).unwrap();
            validate_note(&input.notes[0], family).unwrap();
            assert_eq!(
                super::super::retakes::note_seeds(&input.notes[0], family).unwrap(),
                crate::model::RetakeSeeds::default()
            );
        }
        assert_eq!(project.tracks[0].main_ref.extra["pitchTakes"], legacy_default());
        assert_eq!(project.tracks[0].main_group.notes[0].extra["timbreTakes"], legacy_default());
    }

    #[test]
    fn nondefault_and_malformed_legacy_take_data_falls_back_without_mutation() {
        let mut note = Note::new(0, QUARTER, 60);
        let selected = json!({"activeTakeId": 1, "takes": [
            {"id": 0, "expr": 0, "liked": false},
            {"id": 1, "expr": 0.75, "liked": true}
        ]});
        assert!(legacy_take_is_default(&legacy_default()));
        assert!(!legacy_take_is_default(&selected));
        assert!(!legacy_take_is_default(&Value::Null));
        note.extra.insert("pitchTakes".into(), selected.clone());
        note.extra.insert("timbreTakes".into(), Value::Null);
        let input = NoteInput::from(&note);
        validate_note(&input, VoiceFamily::Sv1).unwrap();
        assert_eq!(note.extra["pitchTakes"], selected);
        assert_eq!(note.extra["timbreTakes"], Value::Null);
    }

    #[test]
    fn default_choir_seating_accepts_decimal_and_f32_encoding() {
        for separation in [0.7_f64, f64::from(0.7_f32)] {
            assert!(validate_voice(&json!({"choirSeatingSeparation": separation}), "instance").is_ok());
        }
        assert!(validate_voice(&json!({"choirSeatingSeparation": 0.5}), "instance").is_err());
    }

    #[test]
    fn documented_sv1_attributes_do_not_block_native_synthesis() {
        let mut project = Project::default();
        let track = &mut project.tracks[0];
        let mut note = Note::new(0, QUARTER, 60);
        let attributes = json!({
            "tF0Offset": -0.02, "tF0Left": 0.1, "tF0Right": 0.12,
            "dF0Left": 0.4, "dF0Right": 0.15,
            "tF0VbrStart": 0.25, "tF0VbrLeft": 0.1, "tF0VbrRight": 0.1,
            "dF0Vbr": 0.3, "pF0Vbr": -0.2, "fF0Vbr": 5.5,
            "tNoteOffset": -0.01, "exprGroup": "legacy",
            "dur": [1.0, 0.8], "alt": [0, 1],
            "dF0VbrMod": 1.2
        });
        for (key, value) in attributes.as_object().unwrap() {
            note.attributes.insert(key.clone(), value.clone());
        }
        track.main_ref.extra.insert("voice".into(), json!({
            "dF0Left": 0.3, "dF0Right": null,
            "tF0Left": 0.1, "tF0Right": 0.1, "tF0VbrStart": 0.25,
            "tF0VbrLeft": 0.1, "tF0VbrRight": 0.1,
            "dF0Vbr": 0.3, "fF0Vbr": 5.5
        }));
        track.main_group.notes.push(note);
        let mut planner = Planner::default();
        let plan = planner.update(&project, 1, |_| None);
        let input = &plan.requests.values().next().unwrap().input;
        for family in [VoiceFamily::Sv1, VoiceFamily::Sv2Compatible, VoiceFamily::Sv2] {
            validate_owner(input, family).unwrap();
            validate_note(&input.notes[0], family).unwrap();
        }
        assert_eq!(input.notes[0].attributes["dF0VbrMod"], json!(1.2));
        for (key, value) in attributes.as_object().unwrap() {
            assert_eq!(&project.tracks[0].main_group.notes[0].attributes[key], value);
        }
    }

    #[test]
    fn invalid_legacy_values_and_unknown_attributes_still_fail() {
        let mut note = Note::new(0, QUARTER, 60);
        for (key, value) in [
            ("dF0Left", json!("invalid")),
            ("dur", json!([1.0, -1.0])),
            ("alt", json!([0, "bad"])),
            ("dF0Unrecognized", json!(0.0)),
        ] {
            note.attributes.insert(key.into(), value);
            assert!(validate_note(&NoteInput::from(&note), VoiceFamily::Sv1).is_err());
            note.attributes.remove(key);
        }
        note.attributes.insert("dF0Left".into(), Value::Null);
        validate_note(&NoteInput::from(&note), VoiceFamily::Sv1).unwrap();
    }

    #[test]
    fn vocal_audio_metadata_does_not_block_main_or_library_groups() {
        use crate::model::{Group, GroupRef};
        let mut project = Project::default();
        let mut group = Group::new("shared");
        group.notes.push(Note::new(0, QUARTER, 64));
        let mut reference = GroupRef::new(&group, QUARTER);
        reference.extra.remove("isInstrumental");
        reference.extra.insert("audio".into(), json!({"filename":"missing.wav","duration":2.0}));
        project.library.push(group);
        let track = &mut project.tracks[0];
        track.main_ref.extra.insert("audio".into(), json!({}));
        track.main_group.notes.push(Note::new(0, QUARTER, 60));
        track.groups.push(reference);

        let mut planner = Planner::default();
        let plan = planner.update(&project, 1, |_| None);
        assert_eq!(plan.requests.len(), 2);
        for request in plan.requests.values() {
            let input = &request.input;
            assert!(!input.voice.instance_options.contains_key("audio"));
            assert!(!input.voice.track_default_options.contains_key("audio"));
            for family in [VoiceFamily::Sv1, VoiceFamily::Sv2Compatible, VoiceFamily::Sv2] {
                validate_owner(input, family).unwrap();
            }
        }
        assert_eq!(project.tracks[0].main_ref.extra["audio"], json!({}));
        assert_eq!(project.tracks[0].groups[0].extra["audio"]["filename"], json!("missing.wav"));

        // Changing only non-neural metadata must not invalidate rendered PCM.
        project.tracks[0].main_ref.extra.insert("audio".into(), Value::Null);
        project.tracks[0].groups[0].extra.insert("audio".into(), json!({"filename":"other.wav"}));
        let plan = planner.update(&project, 2, |_| None);
        assert!(plan.changes.is_empty());

        // Actual or malformed instrumental flags are not silently accepted.
        for flag in [json!(true), json!("false")] {
            project.tracks[0].groups[0].extra.insert("isInstrumental".into(), flag);
            let plan = planner.update(&project, 3, |_| None);
            let input = &plan.requests.values().find(|r| r.input.group_id == project.library[0].uuid).unwrap().input;
            assert!(input.voice.instance_options.contains_key("audio"));
            assert!(validate_owner(input, VoiceFamily::Sv1).is_err());
        }
    }

    #[test]
    fn unrelated_unsupported_options_still_fail() {
        let mut note = Note::new(0, QUARTER, 60);
        note.extra.insert("unknownSynthesisOption".into(), json!(true));
        assert!(validate_note(&NoteInput::from(&note), VoiceFamily::Sv1).is_err());
    }
}


#[cfg(test)]
mod pitch_automation_compat_tests {
    use super::*;
    use crate::{model::{Note, Project, QUARTER}, synthesis::plan::Planner};

    #[test]
    fn wide_pitch_delta_is_preserved_and_sampled_for_all_voice_families() {
        for cents in [-2400.0, 1800.0, 2400.0, 20000.0] {
            let mut project = Project::default();
            let group = &mut project.tracks[0].main_group;
            group.notes.push(Note::new(0, QUARTER, 60));
            group.parameters.insert(Parameter::Pitch.key().into(), Automation {
                points: vec![(0, cents), (QUARTER, cents)],
                ..Automation::default()
            });
            let mut planner = Planner::default();
            let plan = planner.update(&project, 1, |_| None);
            let input = &plan.requests.values().next().unwrap().input;
            for family in [VoiceFamily::Sv1, VoiceFamily::Sv2Compatible, VoiceFamily::Sv2] {
                validate_owner(input, family).unwrap();
            }
            let prepared = super::super::PreparedAutomations::new(input).unwrap().unwrap();
            let sampled = prepared.sample_parameter(Parameter::Pitch, 0.0, 0.005, 3).unwrap();
            assert_eq!(sampled, vec![cents.clamp(-12700.0, 12700.0) as f32; 3]);
            assert_eq!(project.tracks[0].main_group.parameters[Parameter::Pitch.key()].points[0].1, cents);
        }
    }

    #[test]
    fn pitch_automation_still_rejects_nonfinite_values_and_invalid_times() {
        for points in [vec![(0, f64::NAN)], vec![(0, 1800.0), (0, 2400.0)]] {
            let curve = Automation { points, ..Automation::default() };
            assert!(validate_automation(&curve, (f64::NEG_INFINITY, f64::INFINITY), Parameter::Pitch.key()).is_err());
        }
        let curve = Automation { points: vec![(0, 3.0)], ..Automation::default() };
        assert!(validate_automation(&curve, Parameter::Tension.range(), Parameter::Tension.key()).is_err());
    }
}

#[cfg(test)]
mod mode_extension_tests{
    use super::*;
    use crate::{model::{Project,Note,QUARTER},synthesis::plan::Planner};
    #[test]
    fn future_mode_fields_are_preserved_but_not_sent_to_synthesis(){
        let mut project=Project::default();
        project.tracks[0].main_group.notes.push(Note::new(0,QUARTER,60));
        let voice=serde_json::json!({"vocalModeParams":{"Soft":{"pitch":20,"timbre":70,"futureComponent":{"weight":40}},"Unknown":{"futureComponent":true}}});
        project.tracks[0].main_ref.extra.insert("voice".into(),voice.clone());
        let mut planner=Planner::default();
        let plan=planner.update(&project,1,|_|None);
        let input=&plan.requests.values().next().unwrap().input;
        for family in [VoiceFamily::Sv1,VoiceFamily::Sv2Compatible,VoiceFamily::Sv2]{
            validate_owner(input,family).unwrap();
        }
        let settings=VoiceSettings::from_extra(&input.voice.instance_options).unwrap();
        assert_eq!(settings.style("Soft",[true;3]).timbre,70.);
        assert_eq!(settings.style("Unknown",[true;3]),crate::model::VocalModeValues::DEFAULT);
        assert_eq!(project.tracks[0].main_ref.extra["voice"],voice);
        let mut malformed=input.as_ref().clone();
        malformed.voice.instance_options.get_mut("voice").unwrap()["vocalModeParams"]["Soft"]["pitch"]=serde_json::json!("bad");
        assert!(validate_owner(&malformed,VoiceFamily::Sv2).is_err());
    }
}
