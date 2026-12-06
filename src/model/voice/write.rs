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


#[cfg(test)]
mod preset_tests{
    use super::*;
    use serde_json::json;
    #[test]
    fn preset_preserves_unknown_modes_disabled_components_and_scalars(){
        let mut extra=Extra::default();
        extra.insert("voice".into(),json!({
            "paramTension":0.2,
            "vocalModePreset":"Imported",
            "vocalModeParams":{"Joyfu":50,"Soft":{"pitch":25,"timbre":40,"pronunciation":35,"extension":"preserve"}}
        }));
        let modes=BTreeMap::from([("Soft".into(),[0.0,80.0,0.0])]);
        let styles=vec!["Soft".to_owned()];
        VoiceSettings::apply_vocal_mode_preset(&mut extra,"My Soft",&modes,&styles,[false,true,false]).unwrap();
        let voice=&extra["voice"];
        assert_eq!(voice["vocalModeParams"]["Joyfu"],json!(50));
        let soft=&voice["vocalModeParams"]["Soft"];
        assert_eq!(soft["pitch"].as_f64(),Some(25.0));
        assert_eq!(soft["timbre"].as_f64(),Some(80.0));
        assert_eq!(soft["pronunciation"].as_f64(),Some(35.0));
        assert_eq!(soft["extension"],json!("preserve"));
        assert_eq!(voice["paramTension"],json!(0.2));
        assert_eq!(voice["vocalModePreset"],json!("My Soft"));
        let before=extra.clone();
        assert!(VoiceSettings::apply_vocal_mode_preset(&mut extra,"Bad",&modes,&["Other".into()],[true;3]).is_err());
        assert_eq!(extra,before);
    }
}
