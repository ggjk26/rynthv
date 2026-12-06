use super::{
    Extra, VocalModeComponent, VocalModeValues, VocalModeWeight, VoiceParameter, VoiceSettings,
};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

impl VoiceSettings {
    pub fn write_scalar(
        extra: &mut Extra,
        parameter: VoiceParameter,
        value: Option<f64>,
    ) -> Result<(), String> {
        if value.is_some_and(|value| !parameter.valid(value)) {
            return Err(format!("歌声参数 {} 超出有效范围", parameter.label()));
        }
        let voice = voice_mut(extra)?;
        if let Some(value) = value {
            voice.insert(parameter.key().into(), value.into());
        } else {
            voice.remove(parameter.key());
        }
        Ok(())
    }

    /// Apply only the active catalogue and supported model components.
    /// Existing unknown modes and disabled component values are preserved.
    pub fn apply_vocal_mode_preset(extra:&mut Extra,name:&str,modes:&BTreeMap<String,[f64;3]>,styles:&[String],enabled:[bool;3])->Result<(),String>{
        if name.trim().is_empty()||name.len()>128||modes.len()!=styles.len()||modes.len()>256
            ||styles.iter().any(|style|!modes.contains_key(style))
            ||modes.values().any(|values|!VocalModeValues::from_array(*values).valid()){
            return Err("Invalid or incompatible vocal mode preset".into());
        }
        let current=Self::from_extra(extra)?;
        let changes=styles.iter().map(|style|{
            let mut values=current.style(style,enabled).as_array();
            for i in 0..3{if enabled[i]{values[i]=modes[style][i];}}
            (style.clone(),VocalModeValues::from_array(values))
        }).collect::<BTreeMap<_,_>>();
        Self::write_vocal_modes(extra,&changes,enabled)?;
        voice_mut(extra)?.insert("vocalModePreset".into(),name.into());
        Ok(())
    }

    /// Changes only the supplied styles and preserves other fields in each object.
    pub fn write_vocal_modes(
        extra: &mut Extra,
        values: &BTreeMap<String, VocalModeValues>,
        enabled: [bool; 3],
    ) -> Result<(), String> {
        if values.values().any(|value| !value.valid()) {
            return Err("唱法参数必须为 0 到 150 之间的有限数值".into());
        }
        Self::from_extra(extra)?;
        let voice = voice_mut(extra)?;
        let modes = voice
            .entry("vocalModeParams")
            .or_insert_with(|| Value::Object(Map::new()))
            .as_object_mut()
            .expect("validated mode map");
        for (name, value) in values {
            let stored = modes
                .entry(name)
                .or_insert_with(|| Value::Object(Map::new()));
            if stored.is_number() {
                if *value == VocalModeWeight::Shared(value.timbre).values(enabled) {
                    *stored = value.timbre.into();
                    continue;
                }
                *stored = Value::Object(Map::new());
            }
            let fields = stored.as_object_mut().expect("validated mode value");
            for component in VocalModeComponent::ALL {
                fields.insert(component.key().into(), value.component(component).into());
            }
        }
        // A named preset no longer describes edited values. An imported
        // Customized marker already indicates that the weights are explicit.
        if voice.get("vocalModePreset").and_then(Value::as_str) != Some("Customized") {
            voice.insert("vocalModePreset".into(), "".into());
        }
        Ok(())
    }
}

fn voice_mut(extra: &mut Extra) -> Result<&mut Map<String, Value>, String> {
    extra
        .entry("voice".into())
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or_else(|| "歌声参数 voice 必须是对象".into())
}
