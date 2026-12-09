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

    /// Detach on an actual local edit, copying raw inherited modes (including
    /// unrecognized extension fields). Do not copy track scalar controls.
    pub fn detach_vocal_modes(extra:&mut Extra,track:&Extra)->Result<(),String>{
        Self::from_extra(extra)?;
        Self::from_extra(track)?;
        if !Self::inherits_vocal_modes(extra){
            // Explicit local snapshots are authoritative even with a stale
            // inherited flag. A local edit can clear the flag without copying.
            if Self::from_extra(extra)?.vocal_mode_inherited {
                voice_mut(extra)?.insert("vocalModeInherited".into(),false.into());
            }
            return Ok(());
        }
        let inherited=track.get("voice").and_then(Value::as_object);
        let voice=voice_mut(extra)?;
        for key in ["vocalModeParams","vocalModePreset"]{
            if let Some(value)=inherited.and_then(|v|v.get(key)){
                voice.insert(key.into(),value.clone());
            }else{voice.remove(key);}
        }
        voice.insert("vocalModeInherited".into(),false.into());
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

    /// Apply a preset against the actual per-mode component mask. Validate
    /// every entry first, then preserve unavailable values and extra fields.
    pub fn apply_vocal_mode_preset_components(extra:&mut Extra,name:&str,modes:&BTreeMap<String,[f64;3]>,styles:&[String],support:&BTreeMap<String,[bool;3]>)->Result<(),String>{
        if name.trim().is_empty()||name.len()>128||modes.len()!=styles.len()||modes.len()>256
            ||styles.iter().any(|style|!modes.contains_key(style)||!support.get(style).is_some_and(|mask|mask.iter().any(|&v|v)))
            ||modes.values().any(|values|!VocalModeValues::from_array(*values).valid()){
            return Err("Invalid or incompatible vocal mode preset".into());
        }
        let current=Self::from_extra(extra)?;
        let changes=styles.iter().map(|style|{
            let mask=support[style];
            let mut values=current.style(style,[true;3]).as_array();
            for i in 0..3{if mask[i]{values[i]=modes[style][i];}}
            (style.clone(),VocalModeValues::from_array(values))
        }).collect::<BTreeMap<_,_>>();
        Self::write_vocal_modes(extra,&changes,[true;3])?;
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
    fn per_mode_preset_keeps_unavailable_components_and_unknown_modes(){
        let mut extra=Extra::from([("voice".into(),json!({"vocalModeParams":{"Soft":50,"Powerful":{"pitch":12,"timbre":25,"pronunciation":30,"future":"keep"},"Joyfu":70}}))]);
        let modes=BTreeMap::from([("Soft".into(),[80.,0.,0.]),("Powerful".into(),[0.,90.,60.])]);
        let support=BTreeMap::from([("Soft".into(),[true,false,false]),("Powerful".into(),[false,true,true])]);
        VoiceSettings::apply_vocal_mode_preset_components(&mut extra,"Partial",&modes,&["Soft".into(),"Powerful".into()],&support).unwrap();
        let settings=VoiceSettings::from_extra(&extra).unwrap();
        assert_eq!(settings.style("Soft",[true;3]).as_array(),[80.,50.,50.]);
        assert_eq!(settings.style("Powerful",[true;3]).as_array(),[12.,90.,60.]);
        assert_eq!(extra["voice"]["vocalModeParams"]["Powerful"]["future"],json!("keep"));
        assert_eq!(extra["voice"]["vocalModeParams"]["Joyfu"],json!(70));
    }
    #[test]
    fn inheritance_preserves_raw_modes_without_copying_scalar_controls(){
        let track=Extra::from([("voice".into(),json!({"paramGender":0.7,"vocalModePreset":"Track",
            "vocalModeParams":{"Soft":{"pitch":20,"timbre":80,"extension":"keep"},"Joyfu":50}}))]);
        let mut group=Extra::from([("voice".into(),json!({"paramGender":-0.2,"vocalModeInherited":true,
            "vocalModeParams":{"Soft":10}}))]);
        let resolved=VoiceSettings::resolve_with_track(&group,&track).unwrap();
        assert_eq!(resolved.style("Soft",[true;3]).timbre,10.);
        assert_eq!(resolved.scalar(VoiceParameter::Gender),Some(-0.2));
        assert_eq!(group["voice"]["vocalModeParams"]["Soft"],json!(10));
        let mut snapshot=group.clone();
        VoiceSettings::detach_vocal_modes(&mut snapshot,&track).unwrap();
        assert_eq!(snapshot["voice"]["vocalModeInherited"],json!(false));
        assert_eq!(snapshot["voice"]["vocalModeParams"]["Soft"],json!(10));
        group.get_mut("voice").unwrap().as_object_mut().unwrap().remove("vocalModeParams");
        assert_eq!(VoiceSettings::resolve_with_track(&group,&track).unwrap().style("Soft",[true;3]).timbre,80.);
        VoiceSettings::detach_vocal_modes(&mut group,&track).unwrap();
        assert_eq!(group["voice"]["vocalModeInherited"],json!(false));
        assert_eq!(group["voice"]["vocalModeParams"]["Soft"]["extension"],json!("keep"));
        assert_eq!(group["voice"]["vocalModeParams"]["Joyfu"],json!(50));
        assert_eq!(group["voice"]["paramGender"],json!(-0.2));
        let empty=Extra::from([("voice".into(),json!({"vocalModeInherited":false}))]);
        assert!(VoiceSettings::resolve_with_track(&empty,&track).unwrap().vocal_modes.is_empty());
        let explicit_empty=Extra::from([("voice".into(),json!({"vocalModeInherited":true,"vocalModeParams":{}}))]);
        assert!(VoiceSettings::resolve_with_track(&explicit_empty,&track).unwrap().vocal_modes.is_empty());
        let legacy=Extra::from([("voice".into(),json!({"vocalModeParams":{"Soft":30}}))]);
        assert_eq!(VoiceSettings::resolve_with_track(&legacy,&track).unwrap().style("Soft",[true;3]).timbre,30.);
        assert_eq!(VoiceSettings::resolve_with_track(&Extra::default(),&track).unwrap().style("Soft",[true;3]).timbre,80.);
    }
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
