//! Physical LF excitation inputs, separate from learned spectral parameters.

use crate::synthesis::{
    inference::Sequence,
    voice::{Result, VoiceError},
};

use super::{condition::CHANNELS, excitation::ExcitationFrame};

/// The root's optional one-channel network predicts the LF shape logit.
/// It is mapped to [0.1, 3] before applying the frame control.
/// F0 and voicing come directly from physical features, before normalization.
pub fn excitation_frames(
    physical: &Sequence,
    shape_logits: &Sequence,
    control: f32,
    voicing_bias: f32,
) -> Result<Vec<ExcitationFrame>> {
    excitation_frames_with_gate(physical, shape_logits, control, voicing_bias, false)
}

/// Select the source gate independently of the learned voicing condition.
/// A binary model decision controls LF excitation; its two-hop Hann window
/// still provides a continuous attack/release. Soft confidence-to-amplitude
/// conversion remains available for isolated A/B experiments.
pub(super) fn excitation_frames_with_gate(
    physical: &Sequence, shape_logits: &Sequence, control: f32,
    voicing_bias: f32, binary_gate: bool,
) -> Result<Vec<ExcitationFrame>> {
    #[cfg(feature = "synth-profile")]
    let _profile = crate::synthesis::profiling::span("vocoder.source.excitation_frames");
    let reference = crate::synthesis::execution::reference_dsp();
    physical.validate()?;
    shape_logits.validate()?;
    if physical.channels != CHANNELS
        || shape_logits.channels != 1
        || shape_logits.frames != physical.frames
        || !voicing_bias.is_finite()
    {
        return Err(VoiceError::new(
            "Vocoder LF source inputs have different frame shapes",
        ));
    }
    physical
        .values
        .as_chunks::<CHANNELS>()
        .0
        .iter()
        .zip(&shape_logits.values)
        .map(|(frame, &logit)| {
            if !logit.is_finite()
                || !control.is_finite()
                || !frame[0].is_finite()
                || !frame[1].is_finite()
                || frame[1] <= 0.0
            {
                return Err(VoiceError::new(
                    "Vocoder LF source inputs are not finite or F0 is nonpositive",
                ));
            }
            let exponent = if reference { f64::from(-logit).exp() as f32 } else { (-logit).exp() };
            let mut shape = (0.1 + 2.9 / (1.0 + exponent)).clamp(0.1, 3.0);
            shape += control
                * if control > 0.0 {
                    3.0 - shape
                } else {
                    shape - 0.1
                };
            // Binary model flags retain their full range. Intermediate
            // acoustic predictions taper into one another through overlap-add.
            let voicing = if reference {
                if frame[0] >= 0.5 { 1.0 } else { 0.0 }
            } else if binary_gate {
                binary_voicing(frame[0],voicing_bias)
            } else {
                source_voicing(frame[0], voicing_bias)
            };
            Ok(ExcitationFrame {
                f0_hz: frame[1],
                shape: shape.clamp(0.1, 3.0),
                voicing,
            })
        })
        .collect()
}

fn binary_voicing(confidence:f32,bias:f32)->f32 {
    if confidence+bias>=0.5 {1.0}else{0.0}
}

fn source_voicing(confidence: f32, bias: f32) -> f32 {
    let v = ((confidence + bias - 0.25) * 2.0).clamp(0.0, 1.0);
    v * v * (3.0 - 2.0 * v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn continuous_voicing_and_bias_preserve_binary_endpoints() {
        for bias in [-0.2, 0.0, 0.2] {
            assert_eq!(source_voicing(0.0, bias), 0.0);
            assert_eq!(source_voicing(1.0, bias), 1.0);
            let mut previous = 0.0;
            for i in 0..=100 {
                let value = source_voicing(i as f32 / 100.0, bias);
                assert!(value >= previous && value <= 1.0);
                previous = value;
            }
        }
        assert!(source_voicing(0.5, -0.1) < source_voicing(0.5, 0.0));
        assert!(source_voicing(0.5, 0.0) < source_voicing(0.5, 0.1));
    }

    #[test]
    fn legacy_gate_preserves_full_periodic_energy_and_threshold(){
        let mut physical=Sequence::zeros(7,CHANNELS).unwrap();
        for (row,value) in physical.values.chunks_exact_mut(CHANNELS).zip([0.0,0.25,0.49,0.5,0.51,0.65,1.0]){
            row[0]=value;row[1]=220.0;
        }
        let logits=Sequence::zeros(7,1).unwrap();
        let render=|legacy|crate::synthesis::execution::with_reference_dsp(false,||
            excitation_frames_with_gate(&physical,&logits,0.0,0.0,legacy).unwrap());
        assert_eq!(render(true).iter().map(|f|f.voicing).collect::<Vec<_>>(),[0.,0.,0.,1.,1.,1.,1.]);
        let smooth=render(false);
        assert_eq!(smooth[3].voicing,0.5);
        assert!(smooth[4].voicing<1.0);
        assert_eq!(binary_voicing(0.49,0.02),1.0);
        assert_eq!(binary_voicing(0.51,-0.02),0.0);
    }

    #[test]
    fn lf_source_preserves_partial_voicing() {
        let mut physical = Sequence::zeros(3, CHANNELS).unwrap();
        for (i, confidence) in [0.0, 0.5, 1.0].into_iter().enumerate() {
            physical.values[i * CHANNELS] = confidence;
            physical.values[i * CHANNELS + 1] = 220.0;
        }
        let logits = Sequence::zeros(3, 1).unwrap();
        let frames = excitation_frames(&physical, &logits, 0.0, 0.0).unwrap();
        assert_eq!(frames[0].voicing, 0.0);
        assert_eq!(frames[1].voicing, 0.5);
        assert_eq!(frames[2].voicing, 1.0);
    }
}

#[cfg(test)]
mod reference_tests {
    use super::*;
    #[test]
    fn reference_voicing_threshold_is_independent_of_smoothed_preview() {
        let mut input = Sequence::zeros(4, CHANNELS).unwrap();
        for (row, confidence) in input.values.chunks_exact_mut(CHANNELS).zip([0.49, 0.5, 0.51, 0.0]) {
            row[0] = confidence;
            row[1] = 220.0;
        }
        let logits = Sequence::zeros(4, 1).unwrap();
        let frames = crate::synthesis::execution::with_native_fixedpoint(|| excitation_frames(&input, &logits, 0.0, 0.0)).unwrap();
        assert_eq!(frames.iter().map(|f| f.voicing).collect::<Vec<_>>(), vec![0.0,1.0,1.0,0.0]);
    }
}

#[cfg(test)]
mod source_gate_tests {
    use super::*;

    #[test]
    fn model_gate_avoids_reusing_confidence_as_amplitude() {
        let confidence = [0.0, 0.35, 0.49, 0.5, 0.55, 0.65, 1.0];
        let mut physical = Sequence::zeros(confidence.len(), CHANNELS).unwrap();
        for (row, value) in physical.values.chunks_exact_mut(CHANNELS).zip(confidence) {
            row[0] = value;
            row[1] = 220.0;
        }
        let logits = Sequence::zeros(confidence.len(), 1).unwrap();
        crate::synthesis::execution::with_reference_dsp(false, || {
            let hard = excitation_frames_with_gate(&physical, &logits, 0.0, 0.0, true).unwrap();
            let soft = excitation_frames_with_gate(&physical, &logits, 0.0, 0.0, false).unwrap();
            assert_eq!(hard.iter().map(|f| f.voicing).collect::<Vec<_>>(),
                       [0., 0., 0., 1., 1., 1., 1.]);
            assert!(soft[1].voicing > 0.0 && soft[4].voicing < 1.0);
            assert!(hard.iter().zip(&soft).all(|(a,b)| a.f0_hz == b.f0_hz && a.shape == b.shape));
            assert_eq!(binary_voicing(0.49, 0.02), 1.0);
            assert_eq!(binary_voicing(0.51, -0.02), 0.0);
        });
    }
}
