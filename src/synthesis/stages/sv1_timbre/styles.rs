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
    // Share the exact SV2 blend path; constant and repeated rows no longer
    // allocate a separate embedding for every DDS frame.
    let positions:Vec<_>=(0..frames).collect();
    let mut output=styles.sample_frames(Some(weights),frames,&positions)?;
    if let Some(targets)=flat_targets{
        restore_flat_endpoints(&mut output,weights,targets)?;
    }
    Ok(Some(output))
}

// Flat records absolute embeddings. Subtraction and re-addition in f32 can
// lose the original value, particularly near cancellation. Only exact
// one-hot 100% rows take this path; all mixed rows use native additive math.
fn restore_flat_endpoints(output:&mut Sequence,weights:&Sequence,targets:&[Arc<[f32]>])->Result<()>{
    if targets.len()!=weights.channels||output.frames!=weights.frames||
        targets.iter().any(|row|row.len()!=output.channels){
        return Err(VoiceError::new("Flat endpoint dimensions differ from style timeline"));
    }
    if weights.channels==0{return Ok(());}
    for (row,coefficients) in output.values.chunks_exact_mut(output.channels)
        .zip(weights.values.chunks_exact(weights.channels)){
        let mut selected=None;
        for (i,&weight) in coefficients.iter().enumerate(){
            if weight==0.0{continue;}
            if weight!=1.0||selected.is_some(){selected=None;break;}
            selected=Some(i);
        }
        if let Some(i)=selected{row.copy_from_slice(&targets[i]);}
    }
    Ok(())
}

#[cfg(test)]
mod flat_endpoint_tests{
    use super::*;
    #[test]
    fn exact_single_style_preserves_source_vector_and_mixed_rows(){
        let styles=TimbreStyles{neutral:Arc::from([1.0e8_f32,0.5]),variants:vec![Arc::from([-1.0e8_f32,0.25]),Arc::from([0.0_f32,0.5])]};
        let targets:Vec<Arc<[f32]>>=vec![Arc::from([1.0_f32,0.75]),Arc::from([1.0e8_f32,1.0])];
        let weights=Sequence::new(5,2,vec![0.,0.,1.,0.,0.,1.,1.,1.,0.5,0.]).unwrap();
        let mut rows=styles.sample_frames(Some(&weights),5,&[0,1,2,3,4]).unwrap();
        let old=rows.values.clone();
        assert_eq!(old[2],0.);
        restore_flat_endpoints(&mut rows,&weights,&targets).unwrap();
        assert_eq!(&rows.values[..2],&old[..2]);
        assert_eq!(&rows.values[2..4],targets[0].as_ref());
        assert_eq!(&rows.values[4..6],targets[1].as_ref());
        assert_eq!(&rows.values[6..],&old[6..]);
    }
}
