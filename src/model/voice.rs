mod parameter;
mod write;

use super::Extra;
use serde_json::Value;
use std::collections::BTreeMap;

pub use parameter::VoiceParameter;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VocalModeComponent {
    Pitch,
    Timbre,
    Pronunciation,
}

impl VocalModeComponent {
    pub const ALL: [Self; 3] = [Self::Pitch, Self::Timbre, Self::Pronunciation];

    pub fn key(self) -> &'static str {
        match self {
            Self::Pitch => "pitch",
            Self::Timbre => "timbre",
            Self::Pronunciation => "pronunciation",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Pitch => "音高",
            Self::Timbre => "音色",
            Self::Pronunciation => "发音",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct VocalModeValues {
    pub pitch: f64,
    pub timbre: f64,
    pub pronunciation: f64,
}

impl VocalModeValues {
    pub const DEFAULT: Self = Self::uniform(0.0);
    pub const MIN: f64 = 0.0;
    pub const MAX: f64 = 150.0;

    pub const fn uniform(value: f64) -> Self {
        Self::from_array([value; 3])
    }

    pub const fn from_array(values: [f64; 3]) -> Self {
        Self {
            pitch: values[0],
            timbre: values[1],
            pronunciation: values[2],
        }
    }

    pub const fn as_array(self) -> [f64; 3] {
        [self.pitch, self.timbre, self.pronunciation]
    }

    pub fn component(self, component: VocalModeComponent) -> f64 {
        match component {
            VocalModeComponent::Pitch => self.pitch,
            VocalModeComponent::Timbre => self.timbre,
            VocalModeComponent::Pronunciation => self.pronunciation,
        }
    }

    pub fn set_component(&mut self, component: VocalModeComponent, value: f64) {
        match component {
            VocalModeComponent::Pitch => self.pitch = value,
            VocalModeComponent::Timbre => self.timbre = value,
            VocalModeComponent::Pronunciation => self.pronunciation = value,
        }
    }

    pub fn valid(self) -> bool {
        self.as_array().into_iter().all(Self::valid_weight)
    }

    fn valid_weight(value: f64) -> bool {
        (Self::MIN..=Self::MAX).contains(&value)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum VocalModeWeight {
    Shared(f64),
    Separate(VocalModeValues),
}

impl VocalModeWeight {
    /// A shared amount applies only to the components the engine provides.
    /// Explicit component values are retained for validation and editing.
    pub fn values(self, enabled: [bool; 3]) -> VocalModeValues {
        match self {
            Self::Shared(weight) => VocalModeValues::from_array(
                enabled.map(|enabled| if enabled { weight } else { 0.0 }),
            ),
            Self::Separate(values) => values,
        }
    }

    fn from_value(name: &str, value: &Value) -> Result<Self, String> {
        // Studio 2 projects can store a single shared percentage per style.
        if let Some(weight) = value.as_f64() {
            return VocalModeValues::valid_weight(weight)
                .then_some(Self::Shared(weight))
                .ok_or_else(|| format!("唱法 {name} 的强度必须为 0 到 150"));
        }
        let fields = value
            .as_object()
            .ok_or_else(|| format!("唱法 {name} 的参数必须是数值或对象"))?;
        let mut values = VocalModeValues::DEFAULT;
        for component in VocalModeComponent::ALL {
            if let Some(value) = fields.get(component.key()) {
                let value = value
                    .as_f64()
                    .filter(|&value| VocalModeValues::valid_weight(value))
                    .ok_or_else(|| format!("唱法 {name} 的{}必须为 0 到 150", component.label()))?;
                values.set_component(component, value);
            }
        }
        Ok(Self::Separate(values))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct VoiceSettings {
    scalars: BTreeMap<VoiceParameter, f64>,
    pub vocal_mode_inherited: bool,
    pub vocal_mode_preset: String,
    pub vocal_modes: BTreeMap<String, VocalModeWeight>,
}

impl Default for VoiceSettings {
    fn default() -> Self {
        Self {
            scalars: BTreeMap::new(),
            vocal_mode_inherited: true,
            vocal_mode_preset: String::new(),
            vocal_modes: BTreeMap::new(),
        }
    }
}

impl VoiceSettings {
    /// Reads one reference and keeps absent scalar fields distinguishable from explicit values.
    pub fn from_extra(extra: &Extra) -> Result<Self, String> {
        let Some(value) = extra.get("voice") else {
            return Ok(Self::default());
        };
        let voice = value.as_object().ok_or("歌声参数 voice 必须是对象")?;
        let mut settings = Self::default();
        for parameter in VoiceParameter::ALL {
            if let Some(value) = voice.get(parameter.key()) {
                let value = value
                    .as_f64()
                    .filter(|value| parameter.valid(*value))
                    .ok_or_else(|| format!("歌声参数 {} 超出有效范围", parameter.label()))?;
                settings.scalars.insert(parameter, value);
            }
        }
        if let Some(value) = voice.get("vocalModeInherited") {
            settings.vocal_mode_inherited = value.as_bool().ok_or("唱法继承标记必须是布尔值")?;
        }
        if let Some(value) = voice.get("vocalModePreset") {
            settings.vocal_mode_preset = value.as_str().ok_or("唱法预设必须是字符串")?.into();
        }
        if let Some(value) = voice.get("vocalModeParams") {
            let modes = value.as_object().ok_or("唱法参数必须是对象")?;
            for (name, value) in modes {
                settings
                    .vocal_modes
                    .insert(name.clone(), VocalModeWeight::from_value(name, value)?);
            }
        }
        Ok(settings)
    }

    pub fn scalar(&self, parameter: VoiceParameter) -> Option<f64> {
        self.scalars.get(&parameter).copied()
    }

    pub fn tuning_semitones(&self) -> f64 {
        self.scalar(VoiceParameter::PitchShift).unwrap_or_default() / 100.0
            + self.scalar(VoiceParameter::KeyShift).unwrap_or_default()
    }

    pub fn style(&self, name: &str, enabled: [bool; 3]) -> VocalModeValues {
        self.vocal_modes
            .get(name)
            .map_or(VocalModeValues::DEFAULT, |weight| weight.values(enabled))
    }

    /// Resolve vocal-mode inheritance independently of other voice controls.
    /// A serialized local map, including an explicitly empty map, is the
    /// effective snapshot even with vocalModeInherited=true (aosumi-rena's
    /// native_inherited_true_does_not_erase_local_mode regression, MIT).
    /// Only absent local maps can fall back to the track's modes.
    pub fn inherits_vocal_modes(extra:&Extra)->bool {
        let voice=extra.get("voice").and_then(Value::as_object);
        if voice.is_some_and(|v|v.contains_key("vocalModeParams")){return false;}
        voice.and_then(|v|v.get("vocalModeInherited")).and_then(Value::as_bool)
            .unwrap_or_else(||voice.is_none_or(|v|!v.contains_key("vocalModePreset")))
    }

    pub fn resolve_with_track(extra:&Extra,track:&Extra)->Result<Self,String>{
        let mut result=Self::resolve(extra)?;
        if Self::inherits_vocal_modes(extra){
            let inherited=Self::from_extra(track)?;
            result.vocal_modes=inherited.vocal_modes;
            result.vocal_mode_preset=inherited.vocal_mode_preset;
        }
        Ok(result)
    }

    /// Missing values use the neutral setting for this reference.
    pub fn resolve(extra: &Extra) -> Result<Self, String> {
        let mut result = Self::from_extra(extra)?;
        for parameter in VoiceParameter::ALL {
            result
                .scalars
                .entry(parameter)
                .or_insert_with(|| parameter.default_value());
        }
        Ok(result)
    }
}
