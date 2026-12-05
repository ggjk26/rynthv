// Adapted from aosumi-rena/rynthv (MIT, copyright 2026 rynthv).
use crate::synthesis::inference::matrix::{MatrixError, check_length};
use std::sync::Arc;

pub const RMS_NORM_TYPE_ID: [u8; 16] = [
    0x81, 0x22, 0x33, 0xb4, 0xd8, 0xf7, 0x67, 0x9d, 0x9b, 0xc8, 0x6c, 0xaf, 0xa2, 0x22, 0x0e, 0x25,
];

#[derive(Clone)]
pub struct RmsNorm {
    channels: usize,
    epsilon: f32,
    gain: Arc<[f32]>,
}
impl RmsNorm {
    pub fn new(payload: &[u8], gain: Arc<[f32]>) -> Result<Self, MatrixError> {
        check_length("RMS normalization configuration", 8, payload.len())?;

        if payload[4] != 1 || payload[5] != 1 {
            return Err(MatrixError::InvalidShape);
        }
        let channels = u16::from_le_bytes([payload[6], payload[7]]) as usize;
        let epsilon = f32::from_le_bytes(payload[..4].try_into().unwrap());
        if channels == 0 || !epsilon.is_finite() || epsilon < 0.0 {
            return Err(MatrixError::InvalidShape);
        }
        check_length("RMS normalization gain", channels, gain.len())?;
        if gain.iter().any(|v| !v.is_finite()) {
            return Err(MatrixError::InvalidScale);
        }
        Ok(Self {
            channels,
            epsilon,
            gain,
        })
    }
    pub fn channels(&self) -> usize {
        self.channels
    }
    pub fn execute_batch(
        &self,
        input: &[f32],
        output: &mut [f32],
        frames: usize,
    ) -> Result<(), MatrixError> {
        let length = frames
            .checked_mul(self.channels)
            .ok_or(MatrixError::InvalidShape)?;
        check_length("RMS normalization input", length, input.len())?;
        check_length("RMS normalization output", length, output.len())?;
        for (input, output) in input
            .chunks_exact(self.channels)
            .zip(output.chunks_exact_mut(self.channels))
        {
            let mut squares = 0.0_f32;
            for value in input {
                squares += value * value;
            }
            let denom = (squares / self.channels as f32 + self.epsilon).sqrt();
            // Zero input with zero epsilon is not a defined normalization.
            if !denom.is_finite() || denom == 0.0 { return Err(MatrixError::InvalidScale); }
            let scale = 1.0 / denom;
            for ((&value, &gain), out) in input.iter().zip(self.gain.iter()).zip(output) {
                *out = (value * scale) * gain;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn config(epsilon:f32,width:u16)->[u8;8]{
        let mut b=[0;8];b[..4].copy_from_slice(&epsilon.to_le_bytes());
        b[4]=1;b[5]=1;b[6..].copy_from_slice(&width.to_le_bytes());b
    }
    #[test]
    fn rms_is_row_local_and_does_not_subtract_mean(){
        let op=RmsNorm::new(&config(0.0,2),vec![1.0,2.0].into()).unwrap();
        let mut out=[0.0;4];
        op.execute_batch(&[3.0,3.0,-2.0,2.0],&mut out,2).unwrap();
        assert_eq!(out,[1.0,2.0,-1.0,2.0]);
        assert!(op.execute_batch(&[0.0,0.0],&mut out[..2],1).is_err());
    }
    #[test]
    fn invalid_config_and_nonfinite_gain_are_rejected(){
        assert!(RmsNorm::new(&config(-1.0,2),vec![1.0,1.0].into()).is_err());
        assert!(RmsNorm::new(&config(0.0,2),vec![f32::NAN,1.0].into()).is_err());
        assert!(RmsNorm::new(&config(0.0,2),vec![1.0].into()).is_err());
    }
}
