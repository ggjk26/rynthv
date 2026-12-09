use super::{Editor, SelectionState};
use crate::model::{EntityId, GroupRef, VocalModeValues, VoiceParameter, VoiceSettings};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum VoiceEditParameter {
    Scalar(VoiceParameter),
    VocalMode(String),
}

pub struct VoiceParameterState {
    pub values: VoiceSettings,
}

pub(super) struct VoiceEdit {
    parameter: VoiceEditParameter,
    selection: SelectionState,
    reference: EntityId,
}

impl Editor {
    pub fn voice_parameter_state(&self) -> Result<Option<VoiceParameterState>, String> {
        if self.current_track().is_instrumental() {
            return Ok(None);
        }
        Ok(Some(VoiceParameterState {
            values: VoiceSettings::resolve_with_track(&self.voice_target().extra,&self.current_track().main_ref.extra)?,
        }))
    }

    pub fn begin_voice_edit(&mut self, parameter: VoiceEditParameter) -> bool {
        if self.is_editing() || !matches!(self.voice_parameter_state(), Ok(Some(_))) {
            return false;
        }
        let reference = self.voice_target().id;
        self.begin(match parameter {
            VoiceEditParameter::Scalar(VoiceParameter::PitchShift | VoiceParameter::KeyShift) => {
                "调整调音参数"
            }
            VoiceEditParameter::Scalar(_) => "调整歌声参数",
            VoiceEditParameter::VocalMode(_) => "调整唱法",
        });
        self.voice_edit = Some(VoiceEdit {
            parameter,
            selection: self.selection(),
            reference,
        });
        true
    }

    pub fn update_voice_parameter(&mut self, parameter: VoiceParameter, value: f64) -> bool {
        if !parameter.valid(value) || !self.check_voice_edit(&VoiceEditParameter::Scalar(parameter))
        {
            return false;
        }
        if self
            .voice_parameter_state()
            .ok()
            .flatten()
            .is_some_and(|state| state.values.scalar(parameter) == Some(value))
        {
            return true;
        }
        VoiceSettings::write_scalar(&mut self.voice_target_mut().extra, parameter, Some(value))
            .is_ok()
    }

    pub fn update_vocal_mode(
        &mut self,
        name: &str,
        values: VocalModeValues,
        components: [bool; 3],
    ) -> bool {
        if !values.valid() || !self.check_voice_edit(&VoiceEditParameter::VocalMode(name.into())) {
            return false;
        }
        let Ok(Some(state)) = self.voice_parameter_state() else {
            return false;
        };
        if state.values.style(name, components) == values {
            return true;
        }
        // An edit to supported knobs must not discard the stored amounts
        // of unsupported components, including a previously shared weight.
        let mut merged=values.as_array();
        let previous=state.values.style(name,[true;3]).as_array();
        for i in 0..3 {if !components[i]{merged[i]=previous[i];}}
        if self.detach_inherited_modes().is_err(){return false;}
        let target = &mut self.voice_target_mut().extra;
        VoiceSettings::write_vocal_modes(
            target,
            &BTreeMap::from([(name.into(), VocalModeValues::from_array(merged))]),
            components,
        )
        .is_ok()
    }

    pub fn apply_vocal_mode_preset(&mut self,name:&str,modes:&BTreeMap<String,[f64;3]>,styles:&[String],components:[bool;3])->Result<(),String>{
        if self.is_editing(){return Err("请先完成当前编辑".into());}
        if self.current_track().is_instrumental(){return Err("伴奏轨不能设置唱法".into());}
        self.begin("应用唱法预设");
        let result=self.detach_inherited_modes().and_then(|_|VoiceSettings::apply_vocal_mode_preset(&mut self.voice_target_mut().extra,name,modes,styles,components));
        if result.is_ok(){self.finish();}else{self.cancel();}
        result
    }

    pub fn apply_vocal_mode_preset_components(&mut self,name:&str,modes:&BTreeMap<String,[f64;3]>,styles:&[String],support:&BTreeMap<String,[bool;3]>)->Result<(),String>{
        if self.is_editing(){return Err("请先完成当前编辑".into());}
        if self.current_track().is_instrumental(){return Err("伴奏轨不能设置唱法".into());}
        self.begin("应用唱法预设");
        let result=self.detach_inherited_modes().and_then(|_|VoiceSettings::apply_vocal_mode_preset_components(&mut self.voice_target_mut().extra,name,modes,styles,support));
        if result.is_ok(){self.finish();}else{self.cancel();}
        result
    }

    pub fn reset_unsupported_vocal_modes(
        &mut self,
        supported_names: &[String],
        enabled_components: [bool; 3],
    ) -> Result<(), String> {
        if self.is_editing() {
            return Err("请先完成当前编辑".into());
        }
        let state = self.voice_parameter_state()?.ok_or("伴奏轨不能设置唱法")?;
        let changes = state
            .values
            .vocal_modes
            .iter()
            .filter_map(|(name, weight)| {
                let known = supported_names.contains(name);
                let values = weight.values(enabled_components);
                let mut changed = values.as_array();
                for (value, enabled) in changed.iter_mut().zip(enabled_components) {
                    if !known || !enabled {
                        *value = 0.0;
                    }
                }
                let changed = VocalModeValues::from_array(changed);
                (changed != values).then(|| (name.clone(), changed))
            })
            .collect::<BTreeMap<_, _>>();
        if changes.is_empty() {
            return Ok(());
        }
        self.begin("重置不支持的唱法参数");
        let result = self.detach_inherited_modes().and_then(|_|VoiceSettings::write_vocal_modes(
            &mut self.voice_target_mut().extra,
            &changes,
            enabled_components,
        ));
        if result.is_ok() {
            self.finish();
        } else {
            self.cancel();
        }
        result
    }

    /// Reset only components which the receiving model cannot execute.
    /// Shared weights retain supported components, including on partial modes.
    pub fn reset_unsupported_vocal_mode_components(
        &mut self,
        support:&BTreeMap<String,[bool;3]>,
        family_components:[bool;3],
    )->Result<(),String>{
        if self.is_editing(){return Err("请先完成当前编辑".into());}
        let state=self.voice_parameter_state()?.ok_or("伴奏轨不能设置唱法")?;
        let changes=state.values.vocal_modes.iter().filter_map(|(name,weight)|{
            let mask=support.get(name).copied().unwrap_or([false;3]);
            let known=mask.iter().any(|&v|v);
            let values=weight.values(if known{family_components}else{[true;3]});
            let mut next=values.as_array();
            for i in 0..3{if !mask[i]{next[i]=0.0;}}
            let next=VocalModeValues::from_array(next);
            (next!=values).then(||(name.clone(),next))
        }).collect::<BTreeMap<_,_>>();
        if changes.is_empty(){return Ok(());}
        self.begin("重置不支持的唱法参数");
        // Write explicit values for a partial mode so shared weights cannot
        // re-enable a deliberately cleared component on a later bank switch.
        let result=self.detach_inherited_modes().and_then(|_|VoiceSettings::write_vocal_modes(&mut self.voice_target_mut().extra,&changes,[true;3]));
        if result.is_ok(){self.finish();}else{self.cancel();}
        result
    }

    pub fn has_voice_edit(&self) -> bool {
        self.voice_edit.is_some()
    }

    pub fn voice_edit_matches_selection(&self) -> bool {
        self.voice_edit.as_ref().is_some_and(|edit| {
            self.is_editing()
                && self.track == edit.selection.track
                && self.reference == edit.selection.reference
                && self.selected == edit.selection.notes
                && !self.current_track().is_instrumental()
                && self.voice_target().id == edit.reference
        })
    }

    pub fn finish_voice_edit(&mut self) {
        if self.has_voice_edit() {
            self.finish();
        }
    }

    pub fn cancel_voice_edit(&mut self) {
        if self.has_voice_edit() {
            self.cancel();
        }
    }

    fn check_voice_edit(&mut self, parameter: &VoiceEditParameter) -> bool {
        if !self.voice_edit_matches_selection() {
            self.finish_voice_edit();
            return false;
        }
        self.voice_edit
            .as_ref()
            .is_some_and(|edit| &edit.parameter == parameter)
    }

    fn detach_inherited_modes(&mut self)->Result<(),String>{
        if self.voice_target().id==self.current_track().main_ref.id{return Ok(());}
        let track=self.current_track().main_ref.extra.clone();
        VoiceSettings::detach_vocal_modes(&mut self.voice_target_mut().extra,&track)
    }

    fn voice_target(&self) -> &GroupRef {
        self.active_ref().unwrap_or(&self.current_track().main_ref)
    }

    fn voice_target_mut(&mut self) -> &mut GroupRef {
        let target_id = self.voice_target().id;
        let track = self
            .project
            .tracks
            .iter_mut()
            .find(|track| track.id == self.track)
            .expect("selected track exists");
        std::iter::once(&mut track.main_ref)
            .chain(&mut track.groups)
            .find(|reference| reference.id == target_id)
            .expect("selected reference exists")
    }
}
