//! Multi-head attention core and learned relative positions.
//!
//! This scalar implementation adds relative-key scores after QK scaling.
//! Changing the accumulation order can change floating-point results.

use std::{fmt, sync::Arc};

use crate::synthesis::inference::matrix::DenseMatrix;

pub const RELATIVE_ATTENTION_TYPE_ID: [u8; 16] = [
    0x33, 0x10, 0xce, 0x95, 0x60, 0x7a, 0x3a, 0x07, 0x63, 0xef, 0xcf, 0xe7, 0x62, 0x7e, 0x01, 0x50,
];

#[derive(Clone, Copy, Debug, Default)]
pub struct AttentionOptions<'a> {
    /// None or zero disables the local window entirely.
    pub window: Option<usize>,
    /// Added to the query index before applying the window and relative index.
    pub position_offset: i32,
    /// One float per key frame; values greater than 0.5 mark padding.
    pub key_padding_mask: Option<&'a [f32]>,
}

#[derive(Clone)]
pub struct RelativeAttention {
    positions: Option<RelativePositions>,
}

#[derive(Clone)]
struct RelativePositions {
    key_channels: usize,
    value_channels: usize,
    entries: usize,
    key: Arc<[f32]>,
    value: Arc<[f32]>,
}

#[derive(Clone, Debug)]
pub enum AttentionError {
    RelativeShape,
    InvalidDimensions,
    InvalidLength(&'static str),
    NonFiniteInput,
    Cancelled,
    Softmax(String),
}

impl fmt::Display for AttentionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RelativeShape => f.write_str(
                "Relative attention requires two float matrices with matching odd position counts",
            ),
            Self::InvalidDimensions => {
                f.write_str("Attention dimensions are empty, unsupported, or overflow")
            }
            Self::InvalidLength(name) => write!(f, "Invalid attention {name} length"),
            Self::NonFiniteInput => f.write_str("Attention input contains a non-finite value"),
            Self::Cancelled => f.write_str("Attention execution cancelled"),
            Self::Softmax(error) => write!(f, "Attention softmax: {error}"),
        }
    }
}

impl std::error::Error for AttentionError {}

impl RelativeAttention {
    /// Matrix rows are channels and columns are relative positions. Preparation
    /// transposes both matrices once into contiguous position vectors.
    pub fn new(
        key: Option<&DenseMatrix>,
        value: Option<&DenseMatrix>,
    ) -> Result<Self, AttentionError> {
        let positions = match (key, value) {
            (None, None) => None,
            (Some(key), Some(value)) => {
                if key.columns() != value.columns()
                    || key.columns().is_multiple_of(2)
                    || key.quantization().is_some()
                    || value.quantization().is_some()
                {
                    return Err(AttentionError::RelativeShape);
                }
                Some(RelativePositions {
                    key_channels: key.rows(),
                    value_channels: value.rows(),
                    entries: key.columns(),
                    key: transpose(key),
                    value: transpose(value),
                })
            }
            _ => return Err(AttentionError::RelativeShape),
        };
        Ok(Self { positions })
    }

    /// Inputs and output are frame-major with contiguous heads within a frame.
    /// Key and value frame counts must match; an optional padding mask has one
    /// float per key frame. Appended extra keys are handled by the calling stage.
    #[allow(clippy::too_many_arguments)]
    pub fn execute(
        &self,
        query: &[f32],
        key: &[f32],
        value: &[f32],
        heads: usize,
        key_channels: usize,
        value_channels: usize,
        options: AttentionOptions<'_>,
    ) -> Result<Vec<f32>, AttentionError> {
        self.execute_with_distance_penalty(query,key,value,heads,key_channels,value_channels,options,0.0)
    }

    /// The phonetic rotary attention schema declares a distance penalty.
    /// Existing callers retain exactly the original zero-penalty path.
    #[allow(clippy::too_many_arguments)]
    pub fn execute_with_distance_penalty(
        &self,query:&[f32],key:&[f32],value:&[f32],heads:usize,
        key_channels:usize,value_channels:usize,options:AttentionOptions<'_>,distance_penalty:f32,
    )->Result<Vec<f32>,AttentionError>{
        if !distance_penalty.is_finite()||distance_penalty<0.0{
            return Err(AttentionError::InvalidDimensions);
        }
        #[cfg(feature = "synth-profile")]
        let _profile = crate::synthesis::profiling::span("kernel.relative_attention");
        let query_width = checked_width(heads, key_channels)?;
        let output_width = checked_width(heads, value_channels)?;
        if !query.len().is_multiple_of(query_width) {
            return Err(AttentionError::InvalidLength("query"));
        }
        if !key.len().is_multiple_of(query_width) {
            return Err(AttentionError::InvalidLength("key"));
        }
        let query_frames = query.len() / query_width;
        let key_frames = key.len() / query_width;
        if query_frames != 0 && key_frames == 0 {
            return Err(AttentionError::InvalidLength(
                "empty keys for nonempty queries",
            ));
        }
        if let Some(mask) = options.key_padding_mask
            && mask.len() != key_frames
        {
            return Err(AttentionError::InvalidLength("padding mask"));
        }
        if key_frames.checked_mul(output_width) != Some(value.len()) {
            return Err(AttentionError::InvalidLength("value"));
        }
        if query_frames > i32::MAX as usize || key_frames > i32::MAX as usize {
            return Err(AttentionError::InvalidDimensions);
        }
        if let Some(positions) = &self.positions
            && (positions.key_channels != key_channels
                || positions.value_channels != value_channels)
        {
            return Err(AttentionError::RelativeShape);
        }
        if query.iter().chain(key).chain(value).any(|v| !v.is_finite()) {
            return Err(AttentionError::NonFiniteInput);
        }
        let output_len = query_frames
            .checked_mul(output_width)
            .ok_or(AttentionError::InvalidDimensions)?;
        let mut output = vec![0.0; output_len];
        let mut scores = vec![0.0; key_frames];
        let scale = 1.0 / (key_channels as f32).sqrt();
        let cancellation = crate::synthesis::execution::current();
        let check = || if cancellation.as_ref().is_some_and(crate::synthesis::execution::Cancellation::is_cancelled) {
            Err(AttentionError::Cancelled)
        } else { Ok(()) };
        // Clamped distances frequently share the same endpoint embedding.
        // Cache only per-query/head scalar dot products, never the softmax
        // or relative value accumulation (their order must remain intact).
        let mut relative_scores = self.positions.as_ref().filter(|p|
            p.entries < key_frames && p.entries <= 16_384
            && !crate::synthesis::execution::reference_dsp())
            .map(|p| vec![None; p.entries]);
        for query_index in 0..query_frames {
            check()?;
            for head in 0..heads {
                if let Some(cache) = &mut relative_scores { cache.fill(None); }
                let query_start = query_index * query_width + head * key_channels;
                let query = &query[query_start..query_start + key_channels];
                for (key_index, score) in scores.iter_mut().enumerate() {
                    if key_index.is_multiple_of(256) { check()?; }
                    let key_start = key_index * query_width + head * key_channels;
                    *score = dot(query, &key[key_start..key_start + key_channels]) * scale;
                    if options
                        .key_padding_mask
                        .is_some_and(|mask| mask[key_index] > 0.5)
                    {
                        *score = f32::from_bits(0xd015_02f9);
                    }
                    let distance =
                        query_index as i64 + i64::from(options.position_offset) - key_index as i64;
                    if distance_penalty!=0.0{
                        *score-=distance.unsigned_abs() as f32*distance_penalty;
                    }
                    if let Some(window) = options.window.filter(|&window| window != 0)
                        && distance.unsigned_abs() > window as u64
                    {
                        *score = f32::from_bits(0xd015_02f9);
                    }
                    if let Some(positions) = &self.positions {
                        let index = positions.index(distance);
                        let position = index * key_channels;
                        let calculate = || relative_dot(query, &positions.key[position..position + key_channels]);
                        // The relative dot product is not multiplied by scale.
                        *score += if let Some(cache) = &mut relative_scores {
                            *cache[index].get_or_insert_with(calculate)
                        } else { calculate() };
                    }
                }
                super::softmax::execute(&mut scores)
                    .map_err(|error| AttentionError::Softmax(error.to_string()))?;
                let output_start = query_index * output_width + head * value_channels;
                let frame = &mut output[output_start..output_start + value_channels];
                for (key_index, &probability) in scores.iter().enumerate() {
                    if key_index.is_multiple_of(256) { check()?; }
                    let value_start = key_index * output_width + head * value_channels;
                    for (channel, target) in frame.iter_mut().enumerate() {
                        *target += probability * value[value_start + channel];
                    }
                }
                // Keep the second accumulation separate to preserve rounding:
                // first A*V finishes, then relative value terms are added.
                if let Some(positions) = &self.positions {
                    for (key_index, &probability) in scores.iter().enumerate() {
                        if key_index.is_multiple_of(256) { check()?; }
                        let distance = query_index as i64 + i64::from(options.position_offset)
                            - key_index as i64;
                        let position = positions.index(distance) * value_channels;
                        for (channel, target) in frame.iter_mut().enumerate() {
                            *target += probability * positions.value[position + channel];
                        }
                    }
                }
            }
        }
        Ok(output)
    }
}

impl RelativePositions {
    fn index(&self, distance: i64) -> usize {
        (distance + (self.entries / 2) as i64).clamp(0, (self.entries - 1) as i64) as usize
    }
}

fn checked_width(heads: usize, channels: usize) -> Result<usize, AttentionError> {
    heads
        .checked_mul(channels)
        .filter(|&n| n != 0)
        .ok_or(AttentionError::InvalidDimensions)
}

fn transpose(matrix: &DenseMatrix) -> Arc<[f32]> {
    let mut output = vec![0.0; matrix.rows() * matrix.columns()];
    for channel in 0..matrix.rows() {
        for (position, value) in matrix.row(channel).enumerate() {
            output[position * matrix.rows() + channel] = value;
        }
    }
    output.into()
}

fn dot(left: &[f32], right: &[f32]) -> f32 {
    left.iter()
        .zip(right)
        .fold(0.0, |sum, (&a, &b)| sum + a * b)
}

/// Accumulate eight lanes, reduce them in a fixed pairwise order, then add the
/// scalar remainder. Preserve this order for consistent floating-point results.
fn relative_dot(left: &[f32], right: &[f32]) -> f32 {
    let mut lanes = [0.0; 8];
    let blocks = left.len() / 8 * 8;
    for start in (0..blocks).step_by(8) {
        for lane in 0..8 {
            lanes[lane] += left[start + lane] * right[start + lane];
        }
    }
    let mut sum = ((lanes[7] + lanes[3]) + (lanes[5] + lanes[1]))
        + ((lanes[6] + lanes[2]) + (lanes[4] + lanes[0]));
    for index in blocks..left.len() {
        sum += left[index] * right[index];
    }
    sum
}

#[cfg(test)]
mod distance_penalty_tests{
    use super::*;
    #[test]
    fn penalty_prefers_nearby_keys_without_changing_default(){
        let attention=RelativeAttention::new(None,None).unwrap();
        let q=[0.0,0.0];let k=[0.0,0.0];let v=[1.0,9.0];
        let normal=attention.execute(&q,&k,&v,1,1,1,AttentionOptions::default()).unwrap();
        assert_eq!(normal,attention.execute_with_distance_penalty(&q,&k,&v,1,1,1,AttentionOptions::default(),0.0).unwrap());
        let penalized=attention.execute_with_distance_penalty(&q,&k,&v,1,1,1,AttentionOptions::default(),4.0).unwrap();
        assert!(penalized[0]<normal[0]&&penalized[1]>normal[1]);
        assert!(attention.execute_with_distance_penalty(&q,&k,&v,1,1,1,AttentionOptions::default(),f32::NAN).is_err());
    }
}


#[cfg(test)]
mod relative_cache_tests {
    use super::*;
    use crate::synthesis::execution;

    #[test]
    fn clamped_relative_scores_keep_reference_bits_with_masks_and_offsets() {
        let key_positions = DenseMatrix::from_float(3, 3,
            vec![0.1,0.2,-0.3,0.04,0.7,0.2,-0.2,0.5,0.1].into()).unwrap();
        let value_positions = DenseMatrix::from_float(2, 3,
            vec![0.2,-0.1,0.3,0.4,0.2,-0.5].into()).unwrap();
        let op = RelativeAttention::new(Some(&key_positions),Some(&value_positions)).unwrap();
        let q: Vec<_> = (0..7*6).map(|i| (i as f32*0.17).sin()).collect();
        let k: Vec<_> = (0..19*6).map(|i| (i as f32*0.23).cos()).collect();
        let v: Vec<_> = (0..19*4).map(|i| (i as f32*0.31).sin()).collect();
        let mask: Vec<_> = (0..19).map(|i| if i%4==0 { 1.0 } else { 0.0 }).collect();
        for window in [None, Some(3), Some(0)] {
            for position_offset in [-5,0,8] {
                let options = AttentionOptions { window, position_offset, key_padding_mask: Some(&mask) };
                let run = || op.execute_with_distance_penalty(&q,&k,&v,2,3,2,options,0.2).unwrap();
                let expected = execution::with_reference_dsp(true, run);
                let actual = execution::with_reference_dsp(false, run);
                assert!(actual.iter().zip(expected).all(|(a,b)| a.to_bits()==b.to_bits()));
            }
        }
    }

    #[test]
    fn cancelled_attention_rejects_work() {
        let op = RelativeAttention::new(None,None).unwrap();
        let token = execution::Cancellation::from_flag(Arc::new(std::sync::atomic::AtomicBool::new(true)));
        let result = execution::scope(token, || op.execute(&[1.0],&[1.0],&[1.0],1,1,1,AttentionOptions::default()));
        assert!(matches!(result,Err(AttentionError::Cancelled)));
    }
}
