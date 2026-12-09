use std::sync::Arc;
use crate::synthesis::{
    inference::Sequence,
    stages::timbre::{TimbreRequest, TimbreStyles},
    voice::{Result, VoiceError},
};

pub(super) fn prepare(
    styles: &TimbreStyles,
    flat_targets: Option<&[Arc<[f32]>]>,
    request: &TimbreRequest<'_>,
    frames: usize,
) -> Result<Option<Sequence>> {
    for weights in [
        request.primary_style_weights,
        request.secondary_style_weights,
    ]
    .into_iter()
    .flatten()
    {
        weights.validate()?;
        if weights.frames != frames
            || weights.channels != styles.variants.len()
            || weights.values.iter().any(|value| !value.is_finite())
        {
            return Err(VoiceError::new(
                "DDS style weights do not match the acoustic timeline or voice styles",
            ));
        }
    }
    if request
        .primary_style_weights
        .is_some_and(|weights| weights.values.iter().any(|&weight| weight != 0.0))
    {
        return Err(VoiceError::new(
            "DDS voices do not support pronunciation style weights",
        ));
    }
    let Some(weights) = request.secondary_style_weights else {
        return Ok(None);
    };
    if weights.values.iter().all(|&weight| weight == 0.0) {
        return Ok(None);
    }
    if let Some(targets)=flat_targets{
        return blend_flat_rows(&styles.neutral,targets,weights).map(Some);
    }
    // Native DDS retains the serialized f32 delta arithmetic.
    let positions:Vec<_>=(0..frames).collect();
    styles.sample_frames(Some(weights),frames,&positions).map(Some)
}

/// Flat stores absolute rows. Evaluate the equivalent affine expression
/// in f64, avoiding rounding a difference to f32 before re-adding the base.
/// There is no weight normalization or discontinuous endpoint override.
/// The neutral coefficient is 1 - sum(weights), including extrapolation.
fn blend_flat_rows(neutral:&[f32],targets:&[Arc<[f32]>],weights:&Sequence)->Result<Sequence>{
    weights.validate()?;
    if neutral.is_empty()||neutral.iter().any(|v|!v.is_finite())
        ||targets.len()!=weights.channels||weights.values.iter().any(|v|!v.is_finite())
        ||targets.iter().any(|row|row.len()!=neutral.len()||row.iter().any(|v|!v.is_finite())){
        return Err(VoiceError::new("Flat absolute style dimensions or values differ"));
    }
    let mut output=Sequence::zeros(weights.frames,neutral.len())?;
    let mut last:Option<&[f32]>=None;
    let mut cached=neutral.to_vec();
    for (frame,row) in output.values.chunks_exact_mut(neutral.len()).enumerate(){
        if weights.channels!=0{
            let coefficients=weights.frame(frame)?;
            if last!=Some(coefficients){
                let base_weight=1.0-coefficients.iter().map(|&w|f64::from(w)).sum::<f64>();
                for (i,value) in cached.iter_mut().enumerate(){
                    let mut blended=f64::from(neutral[i])*base_weight;
                    for (target,&weight) in targets.iter().zip(coefficients){
                        if weight!=0.0{blended+=f64::from(target[i])*f64::from(weight);}
                    }
                    *value=blended as f32;
                    if !value.is_finite(){return Err(VoiceError::new("Flat style blend exceeds finite range"));}
                }
                last=Some(coefficients);
            }
        }
        row.copy_from_slice(&cached);
    }
    Ok(output)
}

#[cfg(test)]
mod flat_endpoint_tests{
    use super::*;
    #[test]
    fn absolute_vectors_interpolate_continuously_and_keep_exact_endpoints(){
        let neutral=[1.0e8_f32,0.5];
        let targets:Vec<Arc<[f32]>>=vec![Arc::from([1.0_f32,0.75]),Arc::from([1.0e8_f32,1.0])];
        let near=f32::from_bits(1.0_f32.to_bits()-1);
        let weights=Sequence::new(8,2,vec![0.,0.,1.,0.,0.,1.,1.,1.,0.5,0.,near,0.,1.5,0.,1.,0.]).unwrap();
        let rows=blend_flat_rows(&neutral,&targets,&weights).unwrap();
        assert_eq!(rows.frame(0).unwrap(),&neutral);
        assert_eq!(rows.frame(1).unwrap(),targets[0].as_ref());
        assert_eq!(rows.frame(2).unwrap(),targets[1].as_ref());
        assert_eq!(rows.frame(3).unwrap(),&[1.,1.25]);
        assert_eq!(rows.frame(4).unwrap(),&[50_000_000.,0.625]);
        let expected=((1.0-f64::from(near))*1.0e8+f64::from(near)) as f32;
        assert_eq!(rows.frame(5).unwrap()[0],expected);
        assert_eq!(rows.frame(6).unwrap(),&[-50_000_000.,0.875]);
        assert_eq!(rows.frame(7).unwrap(),targets[0].as_ref());
    }

    #[test]
    fn repeated_and_partitioned_automation_match(){
        let targets:Vec<Arc<[f32]>>=vec![Arc::from([0.5_f32,-1.0])];
        let weights=Sequence::new(5,1,vec![0.2,0.2,1.,1.2,0.2]).unwrap();
        let all=blend_flat_rows(&[0.2,2.],&targets,&weights).unwrap();
        let mut partitioned=Vec::new();
        for range in [0..2,2..3,3..5]{
            let part=weights.slice_frames(range).unwrap();
            partitioned.extend(blend_flat_rows(&[0.2,2.],&targets,&part).unwrap().values);
        }
        assert_eq!(all.values,partitioned);
    }
}
