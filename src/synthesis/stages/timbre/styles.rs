use std::sync::Arc;

use crate::synthesis::{
    inference::Sequence,
    voice::{PreparedTree, Result, VoiceError},
};

/// Form each style vector as the neutral row plus weighted style rows.
pub struct TimbreStyles {
    pub neutral: Arc<[f32]>,
    pub variants: Vec<Arc<[f32]>>,
}

impl TimbreStyles {
    pub fn prepare(tree: &PreparedTree, node: usize) -> Result<Self> {
        let children = &tree.node(node)?.children;
        if children.len() != 2 {
            return Err(VoiceError::new(
                "Timbre style map requires the vector list and coefficients",
            ));
        }
        let vectors: Vec<Arc<[f32]>> = tree
            .node(children[0])?
            .children
            .iter()
            .map(|&index| {
                tree.tensor(index)?
                    .vector()
                    .map(Arc::from)
                    .ok_or_else(|| VoiceError::new("Timbre style row is not a float vector"))
            })
            .collect::<Result<_>>()?;
        let (neutral, variants) = vectors
            .split_first()
            .ok_or_else(|| VoiceError::new("Timbre style map has no neutral row"))?;
        if neutral.is_empty() || neutral.iter().any(|v|!v.is_finite())
            || variants.iter().any(|row| row.len() != neutral.len() || row.iter().any(|v|!v.is_finite())) {
            return Err(VoiceError::new(
                "Timbre style rows have incompatible dimensions",
            ));
        }
        Ok(Self {
            neutral: Arc::clone(neutral),
            variants: variants.to_vec(),
        })
    }

    /// Weights are the already resolved per-style coefficients for this branch.
    /// A primary and a secondary branch may use different weights.
    pub fn blend(&self, weights: &[f32]) -> Result<Vec<f32>> {
        if weights.len() != self.variants.len() || weights.iter().any(|x| !x.is_finite()) {
            return Err(VoiceError::new(
                "Timbre style coefficient count or value is invalid",
            ));
        }
        let mut output = self.neutral.to_vec();
        self.add_offsets(&mut output,weights);
        Ok(output)
    }

    fn add_offsets(&self,output:&mut [f32],weights:&[f32]){
        for (row,&weight) in self.variants.iter().zip(weights){
            if weight==0.0{continue;}
            for (target,&value) in output.iter_mut().zip(row.iter()){
                // Preserve serialized order and separate multiplication and
                // addition, as in aosumi-rena/rynthv's arithmetic tests (MIT).
                *target+=value*weight;
            }
        }
    }

    /// Read weights at absolute source frames, preserving the acoustic stride
    /// phase when a stream resumes partway through an owner.
    pub fn sample_frames(
        &self,
        weights: Option<&Sequence>,
        source_frames: usize,
        positions: &[usize],
    ) -> Result<Sequence> {
        if positions.iter().any(|&position| position >= source_frames) {
            return Err(VoiceError::new("Vocal-mode frame lies outside its owner"));
        }
        if let Some(weights) = weights {
            weights.validate()?;
            if weights.frames != source_frames
                || weights.channels != self.variants.len()
                || weights.values.iter().any(|value| !value.is_finite())
            {
                return Err(VoiceError::new(
                    "Vocal-mode weights differ from the acoustic timeline",
                ));
            }
        }
        let mut output = Sequence::zeros(positions.len(), self.neutral.len())?;
        // The common constant-mode case only needs one blend. Reuse adjacent
        // equal rows even for automation, without quantizing or smoothing.
        let mut previous:Option<&[f32]>=None;
        let mut cached=self.neutral.to_vec();
        for (target,&position) in output.values.chunks_exact_mut(self.neutral.len()).zip(positions){
            if let Some(weights)=weights{
                let current=weights.frame(position)?;
                if previous!=Some(current){
                    cached.copy_from_slice(&self.neutral);
                    self.add_offsets(&mut cached,current);
                    previous=Some(current);
                }
            }
            target.copy_from_slice(&cached);
        }
        Ok(output)
    }
}

#[cfg(test)]
mod upstream_arithmetic_tests{
    use super::*;
    #[test]
    fn ordered_addition_and_cached_rows_match_direct_blend(){
        let model=TimbreStyles{neutral:Arc::from([1.0e20_f32]),variants:vec![Arc::from([-1.0e20_f32]),Arc::from([3.0_f32])]};
        assert_eq!(model.blend(&[1.,1.]).unwrap(),vec![3.]);
        let weights=Sequence::new(4,2,vec![1.,1.,1.,1.,0.,0.,1.,1.]).unwrap();
        let positions=[1,0,2,3,1];
        let actual=model.sample_frames(Some(&weights),4,&positions).unwrap();
        let expected=positions.iter().flat_map(|&p|model.blend(weights.frame(p).unwrap()).unwrap()).collect::<Vec<_>>();
        assert_eq!(actual.values,expected);
    }
    #[test]
    fn no_fused_multiply_add(){
        let a=std::hint::black_box(1.0_f32+f32::EPSILON);
        let b=std::hint::black_box(1.0_f32-f32::EPSILON);
        let model=TimbreStyles{neutral:Arc::from([-1.0_f32]),variants:vec![Arc::from([a])]};
        assert_eq!(model.blend(&[b]).unwrap()[0].to_bits(),0.0_f32.to_bits());
        assert_ne!(a.mul_add(b,-1.0).to_bits(),0.0_f32.to_bits());
    }
}
