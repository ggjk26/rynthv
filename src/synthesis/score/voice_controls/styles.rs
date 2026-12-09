use super::{PreparedVoiceControls, control_buffer, validate_clock};
use crate::{
    model::VocalModeComponent,
    synthesis::{
        inference::Sequence,
        voice::{Result, VoiceError, VoiceFamily},
    },
};

impl PreparedVoiceControls {
    pub fn sample_styles(
        &self,
        names: &[String],
        component: VocalModeComponent,
        start_seconds: f64,
        frame_seconds: f64,
        frames: usize,
    ) -> Result<Option<Sequence>> {
        validate_clock(start_seconds, frame_seconds, frames)?;
        if self.family != VoiceFamily::Sv2 && component != VocalModeComponent::Timbre {
            return Ok(None);
        }
        // A project may carry modes from another bank or a newer revision.
        // Sample only the receiving model's named columns. The project and
        // all fixed/automated settings remain intact for round-trip or switching.
        let configured = names.iter().any(|name| {
            self.styles.get(name).is_some_and(|value|value.component(component)!=0.0)
                || self.automations.as_ref().is_some_and(|curves|curves.has_vocal_mode_for(name,component))
        });
        if !configured { return Ok(None); }
        let count = frames
            .checked_mul(names.len())
            .ok_or_else(|| VoiceError::new("Voice style frame count overflows"))?;
        let mut values = control_buffer(count)?;
        values.resize(count, 0.0);
        let mut active = false;
        for (column, name) in names.iter().enumerate() {
            let baseline = self
                .styles
                .get(name)
                .map_or(0.0, |value| value.component(component));
            let sampled = self
                .automations
                .as_ref()
                .filter(|curves| curves.has_vocal_mode_for(name, component))
                .map(|curves| {
                    if component == VocalModeComponent::Pitch {
                        curves.sample_pitch_vocal_mode(name, start_seconds, frame_seconds, frames)
                    } else {
                        curves.sample_vocal_mode(name, start_seconds, frame_seconds, frames)
                    }
                })
                .transpose()?;
            if sampled
                .as_ref()
                .is_some_and(|sampled| sampled.len() != frames)
            {
                return Err(VoiceError::new("唱法曲线的帧数与音频时间线不一致。"));
            }
            for row in 0..frames {
                let offset = sampled.as_ref().map_or(0.0, |values| values[row]);
                let value = mode_coefficient(baseline,offset,component);
                if !value.is_finite() {
                    return Err(VoiceError::new("唱法曲线产生了无效数值。"));
                }
                values[row * names.len() + column] = value;
                active |= value != 0.0;
            }
        }
        if !active {
            return Ok(None);
        }
        Ok(Some(Sequence::new(frames, names.len(), values)?))
    }
}

 // Match the fractional API conversion in aosumi-rena/rynthv (MIT,
 // db458cd): cast the percentage to f32 before division, not after.
 // Keep RynthV's existing signed pitch-curve contract.
fn mode_coefficient(baseline:f64,offset:f32,component:VocalModeComponent)->f32{
    let value=(baseline as f32)/100.0_f32+offset/100.0_f32;
    if component==VocalModeComponent::Pitch {value}else{value.clamp(0.0,1.5)}
}

#[cfg(test)]
mod tests{
    use super::*;
    use crate::model::VocalModeValues;
    use std::collections::BTreeMap;
    #[test]
    fn fractional_weights_match_upstream_api_rounding(){
        assert_eq!(mode_coefficient(25.123456,0.0,VocalModeComponent::Timbre).to_bits(),1048617425);
        assert_eq!(mode_coefficient(12.34567,0.0,VocalModeComponent::Pronunciation).to_bits(),1039980253);
        assert_eq!(mode_coefficient(150.,0.0,VocalModeComponent::Timbre),1.5);
        assert_eq!(mode_coefficient(80.,-200.,VocalModeComponent::Timbre),0.0);
    }
    #[test]
    fn inherited_modes_and_combined_automation_reach_the_same_stage(){
        use crate::{model::{Automation,Note,Project,QUARTER},synthesis::{plan::Planner,score::PreparedAutomations}};
        let mut project=Project::default();
        project.tracks[0].main_ref.extra.insert("voice".into(),serde_json::json!({"vocalModeParams":{"Soft":100,"Joyfu":150}}));
        project.tracks[0].main_group.notes.push(Note::new(0,QUARTER,60));
        let mut planner=Planner::default();
        let plan=planner.update(&project,1,|_|None);
        let mut input=plan.requests.values().next().unwrap().input.as_ref().clone();
        input.voice.instance_options.insert("voice".into(),serde_json::json!({"vocalModeInherited":true}));
        let curve=|value|Automation{points:vec![(0,value),(QUARTER,value)],..Automation::default()};
        input.vocal_modes.insert("Soft".into(),curve(30.));
        input.track_vocal_modes.insert("Soft".into(),curve(-30.));
        let curves=PreparedAutomations::new(&input).unwrap().map(std::sync::Arc::new);
        let controls=PreparedVoiceControls::new(&input,VoiceFamily::Sv2,curves,None).unwrap().unwrap();
        let names=["Soft".into()];
        assert_eq!(controls.sample_styles(&names,VocalModeComponent::Timbre,0.1,0.005,2).unwrap().unwrap().values,vec![1.;2]);
        assert!(controls.sample_styles(&names,VocalModeComponent::Pitch,0.1,0.005,2).unwrap().unwrap().values.iter().all(|v|(*v-1.3).abs()<1e-6));
        input.voice.instance_options.insert("voice".into(),serde_json::json!({"vocalModeInherited":true,"vocalModeParams":{"Soft":20}}));
        let curves=PreparedAutomations::new(&input).unwrap().map(std::sync::Arc::new);
        let controls=PreparedVoiceControls::new(&input,VoiceFamily::Sv2,curves,None).unwrap().unwrap();
        assert_eq!(controls.sample_styles(&names,VocalModeComponent::Timbre,0.1,0.005,2).unwrap().unwrap().values,vec![0.2;2]);
        input.voice.instance_options.insert("voice".into(),serde_json::json!({"vocalModeInherited":false}));
        let curves=PreparedAutomations::new(&input).unwrap().map(std::sync::Arc::new);
        let controls=PreparedVoiceControls::new(&input,VoiceFamily::Sv2,curves,None).unwrap().unwrap();
        assert!(controls.sample_styles(&names,VocalModeComponent::Timbre,0.1,0.005,2).unwrap().is_none());
        assert_eq!(controls.sample_styles(&names,VocalModeComponent::Pitch,0.1,0.005,2).unwrap().unwrap().values,vec![0.3;2]);
    }

    #[test]
    fn partial_catalogues_keep_stage_order_and_neutral_for_missing_modes(){
        let styles=BTreeMap::from([
            ("Soft".into(),VocalModeValues{pitch:30.,timbre:50.,pronunciation:70.}),
            ("Powerful".into(),VocalModeValues{pitch:90.,timbre:80.,pronunciation:60.}),
            ("Joyfu".into(),VocalModeValues::uniform(150.)),
        ]);
        let controls=PreparedVoiceControls{scalars:[0.;5],ensemble_gender:0.,tuning_semitones:0.,styles,automations:None,family:VoiceFamily::Sv2,singing_style:None};
        let pitch=controls.sample_styles(&["Soft".into()],VocalModeComponent::Pitch,0.,0.005,2).unwrap().unwrap();
        assert_eq!(pitch.values,vec![0.3;2]);
        let acoustic=["Powerful".into(),"Other".into(),"Soft".into()];
        let timbre=controls.sample_styles(&acoustic,VocalModeComponent::Timbre,0.,0.005,2).unwrap().unwrap();
        assert_eq!(timbre.values,vec![0.8,0.,0.5,0.8,0.,0.5]);
        let pronunciation=controls.sample_styles(&acoustic,VocalModeComponent::Pronunciation,0.,0.005,2).unwrap().unwrap();
        assert_eq!(pronunciation.values,vec![0.6,0.,0.7,0.6,0.,0.7]);
        let mut dds=controls.clone();
        dds.family=VoiceFamily::Sv2Compatible;
        assert!(dds.sample_styles(&acoustic,VocalModeComponent::Pitch,0.,0.005,2).unwrap().is_none());
        assert!(dds.sample_styles(&acoustic,VocalModeComponent::Pronunciation,0.,0.005,2).unwrap().is_none());
        assert_eq!(dds.sample_styles(&acoustic,VocalModeComponent::Timbre,0.,0.005,2).unwrap().unwrap().values,timbre.values);
        assert!(controls.sample_styles(&[],VocalModeComponent::Timbre,0.,0.005,2).unwrap().is_none());
        // Verify the actual acoustic embedding, not just the coefficient
        // matrix: Joyfu cannot alter the neutral row or either supported mode.
        let basis=crate::synthesis::stages::timbre::TimbreStyles{
            neutral:std::sync::Arc::from([1.0f32,2.0]),
            variants:vec![
                std::sync::Arc::from([2.0f32,0.0]),
                std::sync::Arc::from([100.0f32,100.0]),
                std::sync::Arc::from([0.0f32,4.0]),
            ],
        };
        let rendered=basis.sample_frames(Some(&timbre),2,&[0,1]).unwrap();
        assert!((rendered.values[0]-2.6).abs()<1e-6);
        assert_eq!(rendered.values[1],4.0);
        assert_eq!(basis.sample_frames(None,2,&[0,1]).unwrap().values,vec![1.,2.,1.,2.]);
        let mut supported_only=controls.clone();
        supported_only.styles.remove("Joyfu");
        let weights=supported_only.sample_styles(&acoustic,VocalModeComponent::Timbre,0.,0.005,2).unwrap().unwrap();
        assert_eq!(basis.sample_frames(Some(&weights),2,&[0,1]).unwrap().values,rendered.values);
    }
    #[test]
    fn unsupported_modes_do_not_block_or_change_supported_columns(){
        let mut styles=BTreeMap::new();
        styles.insert("Joyfu".into(),VocalModeValues{pitch:100.,timbre:100.,pronunciation:100.});
        styles.insert("Soft".into(),VocalModeValues{pitch:20.,timbre:40.,pronunciation:60.});
        let controls=PreparedVoiceControls{scalars:[0.;5],ensemble_gender:0.,tuning_semitones:0.,styles,automations:None,family:VoiceFamily::Sv2,singing_style:None};
        for component in VocalModeComponent::ALL{
            assert!(controls.sample_styles(&["Other".into()],component,0.,0.005,4).unwrap().is_none());
            assert!(controls.sample_styles(&[],component,0.,0.005,4).unwrap().is_none());
            let rows=controls.sample_styles(&["Soft".into()],component,0.,0.005,4).unwrap().unwrap();
            assert_eq!(rows.values,vec![(controls.styles["Soft"].component(component)/100.) as f32;4]);
        }
        assert!(controls.styles.contains_key("Joyfu"));
        assert!(controls.sample_styles(&["Joyfu".into()],VocalModeComponent::Timbre,0.,0.005,4).unwrap().is_some());
    }
}
