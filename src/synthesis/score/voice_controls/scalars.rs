use super::{PreparedVoiceControls, control_buffer, validate_clock};
use crate::{
    model::{Parameter, VoiceParameter},
    synthesis::{
        stages::{timbre::records::FrameControl, vocoder::VoiceControl},
        voice::{Result, VoiceError, VoiceFamily},
    },
};

impl PreparedVoiceControls {
    pub fn sample_timbre_controls(
        &self,
        start_seconds: f64,
        frame_seconds: f64,
        frames: usize,
    ) -> Result<Option<Vec<FrameControl>>> {
        validate_clock(start_seconds, frame_seconds, frames)?;
        if self.scalar(VoiceParameter::ToneShift) == 0.0
            && !self.has_curve(Parameter::ToneShift)
            && !self.has_curve(Parameter::Mouth)
        {
            return Ok(None);
        }
        let cents =
            self.sample_parameter(Parameter::ToneShift, start_seconds, frame_seconds, frames)?;
        let mouth =
            self.sample_parameter(Parameter::Mouth, start_seconds, frame_seconds, frames)?;
        let mut values = control_buffer(frames)?;
        let mut active = false;
        for (cents, mouth) in cents.into_iter().zip(mouth) {
            let mouth = mouth as f32;
            let mouth = if (-0.01..0.01).contains(&mouth) {
                0.0
            } else {
                mouth
            };
            if self.family != VoiceFamily::Sv2 && mouth != 0.0 {
                return Err(VoiceError::new(
                    "一代及一代兼容歌声暂不支持口型参数曲线；请使用二代歌声或清除口型曲线。",
                ));
            }
            let pitch_ratio = ((cents / 1200.0).exp2() as f32)
                .clamp(f32::from_bits(0x3f35_0481), f32::from_bits(0x3fb5_0481));
            if !pitch_ratio.is_finite() || !mouth.is_finite() {
                return Err(VoiceError::new("音色参数曲线产生了无效数值。"));
            }
            active |= pitch_ratio != 1.0 || mouth != 0.0;
            values.push(FrameControl {
                pitch_ratio,
                scalars: [mouth, 0.0],
            });
        }
        Ok(active.then_some(values))
    }

    pub fn sample_vocoder_controls(
        &self,
        start_seconds: f64,
        frame_seconds: f64,
        frames: usize,
    ) -> Result<Option<Vec<VoiceControl>>> {
        validate_clock(start_seconds, frame_seconds, frames)?;
        if [
            VoiceParameter::Loudness,
            VoiceParameter::Tension,
            VoiceParameter::Breathiness,
            VoiceParameter::Gender,
        ]
        .into_iter()
        .all(|parameter| self.scalar(parameter) == 0.0)
            && [
                Parameter::Loudness,
                Parameter::Tension,
                Parameter::Breathiness,
                Parameter::Voicing,
                Parameter::Gender,
            ]
            .into_iter()
            .all(|parameter| !self.has_curve(parameter))
            && self.singing_style.is_none()
            && self.ensemble_gender == 0.0
        {
            return Ok(None);
        }
        let loudness =
            self.sample_parameter(Parameter::Loudness, start_seconds, frame_seconds, frames)?;
        let tension =
            self.sample_parameter(Parameter::Tension, start_seconds, frame_seconds, frames)?;
        let breathiness =
            self.sample_parameter(Parameter::Breathiness, start_seconds, frame_seconds, frames)?;
        let voicing =
            self.sample_parameter(Parameter::Voicing, start_seconds, frame_seconds, frames)?;
        let gender =
            self.sample_parameter(Parameter::Gender, start_seconds, frame_seconds, frames)?;
        let mut values = control_buffer(frames)?;
        let mut active = false;
        for i in 0..frames {
            let mut loudness = loudness[i];
            let mut tension = tension[i];
            let mut breathiness = breathiness[i];
            if let Some(style) = &self.singing_style {
                let shape = style.voice_shape(start_seconds + i as f64 * frame_seconds);
                loudness += shape.loudness;
                tension = (tension + shape.tension).clamp(-1.0, 1.0);
                breathiness = (breathiness + shape.breathiness).clamp(-1.0, 1.0);
            }
            // Ensemble offsets are relative to both the base voice and the
            // time-varying envelope, rather than being lost when a curve exists.
            let gender = (gender[i] + self.ensemble_gender).clamp(-2.0, 2.0);
            let value = VoiceControl {
                tension: -tension.clamp(-1.0, 1.0) as f32,
                primary_gain: (voicing[i].max(0.0)
                    * 10.0_f64.powf((loudness - 6.0 * tension - 5.5 * breathiness.max(0.0)) / 20.0))
                    as f32,
                secondary_gain: 10.0_f64.powf((loudness + 7.5 * breathiness) / 20.0) as f32,
                formant_ratio: gender_ratio(gender),
            };
            if [
                value.tension,
                value.primary_gain,
                value.secondary_gain,
                value.formant_ratio,
            ]
            .iter()
            .any(|value| !value.is_finite())
            {
                return Err(VoiceError::new("歌声参数曲线产生了无效数值。"));
            }
            active |= value.tension != 0.0
                || value.primary_gain != 1.0
                || value.secondary_gain != 1.0
                || value.formant_ratio != 1.0;
            values.push(value);
        }
        Ok(active.then_some(values))
    }

    fn sample_parameter(
        &self,
        parameter: Parameter,
        start_seconds: f64,
        frame_seconds: f64,
        frames: usize,
    ) -> Result<Vec<f64>> {
        let baseline = match parameter {
            Parameter::Loudness => self.scalar(VoiceParameter::Loudness),
            Parameter::Tension => self.scalar(VoiceParameter::Tension),
            Parameter::Breathiness => self.scalar(VoiceParameter::Breathiness),
            Parameter::Gender => self.scalar(VoiceParameter::Gender),
            Parameter::ToneShift => self.scalar(VoiceParameter::ToneShift),
            _ => 0.0,
        };
        let sampled = self
            .automations
            .as_ref()
            .filter(|curves| curves.has_parameter(parameter))
            .map(|curves| curves.sample_parameter(parameter, start_seconds, frame_seconds, frames))
            .transpose()?;
        let mut values = control_buffer(frames)?;
        if let Some(sampled) = sampled {
            if sampled.len() != frames {
                return Err(VoiceError::new("参数曲线的帧数与音频时间线不一致。"));
            }
            values.extend(sampled.into_iter().map(f64::from));
        } else {
            let default = if parameter == Parameter::Voicing {
                1.0
            } else {
                0.0
            };
            values.resize(frames, baseline + default);
        }
        Ok(values)
    }

    fn has_curve(&self, parameter: Parameter) -> bool {
        self.automations
            .as_ref()
            .is_some_and(|curves| curves.has_parameter(parameter))
    }
}

fn gender_ratio(gender:f64)->f32{
    // Positive gender lowers vocal-tract resonances, not the excitation F0.
    (-0.5*gender.clamp(-2.0,2.0)).exp() as f32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{model::{Automation, Note, Project, QUARTER}, synthesis::{plan::Planner, score::PreparedAutomations}};
    #[test]
    fn gender_scalar_and_curve_sum_without_saturating_at_one(){
        let mut project=Project::default();
        project.tracks[0].main_ref.extra.insert("voice".into(),serde_json::json!({"paramGender":0.8}));
        let group=&mut project.tracks[0].main_group;
        group.notes.push(Note::new(0,QUARTER,60));
        group.parameters.insert("gender".into(),Automation{points:vec![(0,0.7),(QUARTER,0.7)],..Automation::default()});
        let mut planner=Planner::default();
        let plan=planner.update(&project,1,|_|None);
        let input=&plan.requests.values().next().unwrap().input;
        for family in [VoiceFamily::Sv1,VoiceFamily::Sv2Compatible,VoiceFamily::Sv2]{
            let curves=PreparedAutomations::new(input).unwrap().map(std::sync::Arc::new);
            let mut controls=PreparedVoiceControls::new(input,family,curves,None).unwrap().unwrap();
            let result=controls.sample_vocoder_controls(0.1,0.005,2).unwrap().unwrap();
            assert!((result[0].formant_ratio-gender_ratio(1.5)).abs()<1e-6);
            controls.ensemble_gender=-0.2;
            let result=controls.sample_vocoder_controls(0.1,0.005,2).unwrap().unwrap();
            assert!((result[0].formant_ratio-gender_ratio(1.3)).abs()<1e-6);
        }
    }
    #[test]
    fn gender_combination_clamps_only_after_ensemble_offset(){
        let mut project=Project::default();
        project.tracks[0].main_ref.extra.insert("voice".into(),serde_json::json!({"paramGender":1.0}));
        let group=&mut project.tracks[0].main_group;
        group.notes.push(Note::new(0,QUARTER,60));
        group.parameters.insert("gender".into(),Automation{points:vec![(0,1.0),(QUARTER,1.0)],..Automation::default()});
        let mut planner=Planner::default();
        let plan=planner.update(&project,1,|_|None);
        // Clone the owned test input, not its shared Arc handle. Mutating
        // this fixture must never alter the planner's cached request.
        let mut input = plan.requests.values().next().unwrap().input.as_ref().clone();
        input.track_automation.insert("gender".into(),Automation{points:vec![(0,0.8),(QUARTER,0.8)],..Automation::default()});
        let curves=PreparedAutomations::new(&input).unwrap().map(std::sync::Arc::new);
        let mut controls=PreparedVoiceControls::new(&input,VoiceFamily::Sv2,curves,None).unwrap().unwrap();
        controls.ensemble_gender=-0.9;
        let result=controls.sample_vocoder_controls(0.1,0.005,1).unwrap().unwrap();
        assert!((result[0].formant_ratio-gender_ratio(1.9)).abs()<1e-6);
    }

    #[test]
    fn gender_ratio_is_monotone_and_neutral(){
        assert_eq!(gender_ratio(0.0),1.0);
        assert!(gender_ratio(1.0)<1.0&&gender_ratio(-1.0)>1.0);
        assert!(gender_ratio(2.0)<gender_ratio(1.0));
        assert!((gender_ratio(-1.0)*gender_ratio(1.0)-1.0).abs()<1e-6);
    }
}
