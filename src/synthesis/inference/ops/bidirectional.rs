//! Complete-sequence bidirectional GRU.
//!
//! Child 0 consumes rows in order; child 1 consumes the same rows in reverse.
//! Their outputs are concatenated at each input row, without reversing
//! channels. Immutable GRU clones share weights with their source children.

use crate::synthesis::inference::{
    matrix::{MatrixError, check_length},
    recurrent::{Gru, GruState, RecurrentError},
};

pub const BIDIRECTIONAL_GRU_TYPE_ID: [u8; 16] = [
    0xef, 0x24, 0xbd, 0x14, 0x67, 0xa0, 0x69, 0x5f, 0x89, 0x55, 0xfa, 0xdd, 0xb2, 0x90, 0x50, 0xb8,
];

#[derive(Clone)]
pub struct BidirectionalGru {
    forward: Gru,
    backward: Gru,
    output_channels: usize,
}

impl BidirectionalGru {
    pub fn new(forward: Gru, backward: Gru) -> Result<Self, MatrixError> {
        if forward.input_channels() != backward.input_channels() {
            return Err(MatrixError::InvalidShape);
        }
        let output_channels = forward
            .output_channels()
            .checked_add(backward.output_channels())
            .ok_or(MatrixError::InvalidShape)?;
        Ok(Self {
            forward,
            backward,
            output_channels,
        })
    }

    pub fn input_channels(&self) -> usize {
        self.forward.input_channels()
    }

    pub fn output_channels(&self) -> usize {
        self.output_channels
    }

    pub fn new_state(&self) -> [GruState; 2] {
        [self.forward.new_state(), self.backward.new_state()]
    }

    /// Execute a full sequence; callers must not publish a prefix before flush.
    pub fn execute_sequence(
        &self,
        input: &[f32],
        output: &mut [f32],
        frames: usize,
        states: &mut [GruState; 2],
    ) -> Result<(), RecurrentError> {
        let inputs = frames
            .checked_mul(self.input_channels())
            .ok_or(MatrixError::InvalidShape)?;
        let outputs = frames
            .checked_mul(self.output_channels())
            .ok_or(MatrixError::InvalidShape)?;
        check_length("Bidirectional GRU input", inputs, input.len())?;
        check_length("Bidirectional GRU output", outputs, output.len())?;
        for (operator, state) in [&self.forward, &self.backward]
            .into_iter()
            .zip(states.iter())
        {
            check_length(
                "Bidirectional GRU hidden state",
                operator.output_channels(),
                state.hidden().len(),
            )?;
        }
        // Full-device paths are transactional for both directions. Reverse
        // chronological rows only for the backward sequence, never channels.
        if let Some(forward) = self.forward.try_full_device(input,frames,&states[0])? {
            let channels=self.input_channels();
            let mut reversed=Vec::with_capacity(input.len());
            for row in input.chunks_exact(channels).rev() {reversed.extend_from_slice(row);}
            if let Some(backward)=self.backward.try_full_device(&reversed,frames,&states[1])? {
                if crate::synthesis::execution::current().as_ref().is_some_and(crate::synthesis::execution::Cancellation::is_cancelled) {
                    return Err(MatrixError::Cancelled.into());
                }
                let left=self.forward.output_channels();
                let right=self.backward.output_channels();
                for i in 0..frames {
                    let row=&mut output[i*self.output_channels..(i+1)*self.output_channels];
                    row[..left].copy_from_slice(&forward[i*left..(i+1)*left]);
                    let reverse=frames-i-1;
                    row[left..].copy_from_slice(&backward[reverse*right..(reverse+1)*right]);
                }
                states[0].restore_hidden(&forward[(frames-1)*left..])?;
                states[1].restore_hidden(&backward[(frames-1)*right..])?;
                return Ok(());
            }
        }
        // Input projections are independent of recurrence direction.
        // Request them in the original chronological order, then index
        // the reverse rows only while stepping the backward hidden state.
        // If either direction cannot use GPU, preserve the entire original
        // CPU execution path rather than mixing device results by direction.
        let forward = self.forward.try_device_gates(input, frames)?;
        let backward = if forward.is_some() {
            self.backward.try_device_gates(input, frames)?
        } else {
            None
        };
        let gates = forward.as_deref().zip(backward.as_deref());
        self.execute_prepared(input, output, frames, states, gates)
    }

    fn execute_prepared(
        &self, input: &[f32], output: &mut [f32], frames: usize,
        states: &mut [GruState; 2], gates: Option<(&[f32], &[f32])>,
    ) -> Result<(), RecurrentError> {
        let channels = self.input_channels();
        let split = self.forward.output_channels();
        let forward_width = split.checked_mul(2).ok_or(MatrixError::InvalidShape)?;
        let backward_width = self.backward.output_channels().checked_mul(2).ok_or(MatrixError::InvalidShape)?;
        if let Some((forward, backward)) = gates {
            check_length("Forward GRU projected gates", frames.checked_mul(forward_width).ok_or(MatrixError::InvalidShape)?, forward.len())?;
            check_length("Backward GRU projected gates", frames.checked_mul(backward_width).ok_or(MatrixError::InvalidShape)?, backward.len())?;
        }
        let cancellation = crate::synthesis::execution::current();
        for frame in 0..frames {
            if frame.is_multiple_of(32)
                && cancellation
                    .as_ref()
                    .is_some_and(|token| token.is_cancelled())
            {
                return Err(MatrixError::Cancelled.into());
            }
            self.forward.step_projected(
                &input[frame * channels..(frame + 1) * channels],
                &mut states[0],
                gates.map(|(forward, _)| &forward[frame * forward_width..(frame + 1) * forward_width]),
            )?;
            let start = frame * self.output_channels;
            output[start..start + split].copy_from_slice(states[0].hidden());

            let reverse = frames - frame - 1;
            self.backward.step_projected(
                &input[reverse * channels..(reverse + 1) * channels],
                &mut states[1],
                gates.map(|(_, backward)| &backward[reverse * backward_width..(reverse + 1) * backward_width]),
            )?;
            let start = reverse * self.output_channels;
            output[start + split..start + self.output_channels].copy_from_slice(states[1].hidden());
        }
        Ok(())
    }
}


#[cfg(test)]
mod device_tests {
    use super::*;
    use crate::synthesis::inference::{affine::Affine, matrix::DenseMatrix};

    fn fixture(inputs: usize, hidden: usize, salt: usize, compact: bool) -> Gru {
        Gru::new(std::array::from_fn(|gate| {
            let cols = if gate < 3 { inputs } else { hidden };
            let matrix = if compact {
                let data: Vec<u8> = (0..hidden*cols).map(|i| ((i*37+gate*19+salt)%251) as u8).collect();
                DenseMatrix::from_quantized(hidden, cols, 8, 7, &vec![0.08;hidden], &data).unwrap()
            } else {
                let data: Vec<f32> = (0..hidden*cols).map(|i| ((i+gate*13+salt) as f32*0.37).sin()*0.08).collect();
                DenseMatrix::from_float(hidden, cols, data.into()).unwrap()
            };
            let bias: Vec<f32> = (0..hidden).map(|i| (i+gate+salt) as f32*0.003-0.02).collect();
            Affine::new(matrix, Some(bias.into())).unwrap()
        })).unwrap()
    }

    #[test]
    fn chronological_projections_preserve_both_directions_and_checkpoint() {
        let (inputs, forward, backward) = (7, 11, 5);
        for compact in [false, true] {
            let op = BidirectionalGru::new(fixture(inputs, forward, 3, compact),
                fixture(inputs, backward, 17, compact)).unwrap();
            for frames in [0, 1, 23] {
                let input: Vec<f32> = (0..frames*inputs).map(|i| (i as f32*0.11).sin()).collect();
                let mut reference = op.new_state();
                reference[0].restore_hidden(&vec![0.13;forward]).unwrap();
                reference[1].restore_hidden(&vec![-0.21;backward]).unwrap();
                let mut actual = reference.clone();
                let mut expected = vec![0.0; frames*(forward+backward)];
                let mut output = expected.clone();
                op.execute_prepared(&input, &mut expected, frames, &mut reference, None).unwrap();
                let mut left = vec![0.0; frames*forward*2];
                let mut right = vec![0.0; frames*backward*2];
                // Exercise the real prepared weight layout without requiring
                // a physical GPU in CI.
                op.forward.gate_projection().unwrap().execute_batch(&input, &mut left, frames).unwrap();
                op.backward.gate_projection().unwrap().execute_batch(&input, &mut right, frames).unwrap();
                op.execute_prepared(&input, &mut output, frames, &mut actual, Some((&left, &right))).unwrap();
                assert!(expected.iter().zip(&output).all(|(a,b)| (a-b).abs()<1e-5));
                for (a,b) in reference.iter().zip(&actual) {
                    assert!(a.hidden().iter().zip(b.hidden()).all(|(a,b)| (a-b).abs()<1e-5));
                }
                if frames != 0 {
                    let before = actual.clone();
                    let before_output = output.clone();
                    assert!(op.execute_prepared(&input, &mut output, frames, &mut actual,
                        Some((&left, &right[..right.len()-1]))).is_err());
                    assert_eq!(output, before_output);
                    for (a,b) in before.iter().zip(&actual) { assert_eq!(a.hidden(), b.hidden()); }
                }
            }
        }
    }
}
