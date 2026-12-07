//! Multi-head attention core and learned relative positions.
//!
//! This scalar implementation adds relative-key scores after QK scaling.
//! Changing the accumulation order can change floating-point results.

use std::{fmt, sync::Arc};

use crate::synthesis::{execution, tuning, inference::{affine::{Affine, device}, matrix::DenseMatrix, quantized::Kernel}};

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
        if let Some(output)=self.try_fused_device(query,key,value,heads,key_channels,value_channels,options,distance_penalty)? {
            return Ok(output);
        }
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
        let mut device_keys = DeviceKeys::eligible(key, heads, key_channels, query_frames);
        // AV can share the existing bounded QK score storage after softmax.
        // If value preparation is too large, retain CPU AV with GPU QK.
        let mut device_values = if device_keys.is_some() {
            DeviceValues::eligible(value, heads, value_channels, query_frames)
        } else { None };
        let mut first = 0;
        while first < query_frames {
            check()?;
            let count = device_keys.as_ref().map_or(query_frames - first, |keys|
                keys.block_frames().min(query_frames - first));
            let mut block_scores = if let Some(keys) = &device_keys {
                let result = keys.score_block(query, first, count, device::run_transient);
                check()?;
                match result {
                    Some(scores) => Some(scores),
                    None => {
                        // Recompute every output row using CPU scores rather
                        // than publish a mixture after a rejected GPU block.
                        device_keys = None;
                        device_values = None;
                        output.fill(0.0);
                        first = 0;
                        continue;
                    }
                }
            } else { None };
            for query_index in first..first+count {
            check()?;
            for head in 0..heads {
                if let Some(cache) = &mut relative_scores { cache.fill(None); }
                let query_start = query_index * query_width + head * key_channels;
                let query = &query[query_start..query_start + key_channels];
                for (key_index, score) in scores.iter_mut().enumerate() {
                    if key_index.is_multiple_of(256) { check()?; }
                    let key_start = key_index * query_width + head * key_channels;
                    let raw = if let Some(block) = &block_scores {
                        block[head][(query_index-first)*key_frames + key_index]
                    } else {
                        dot(query, &key[key_start..key_start + key_channels])
                    };
                    *score = raw * scale;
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
                if device_values.is_some() {
                    // Overwrite only this completed score row; no other
                    // query or head uses it before AV.
                    let offset = (query_index-first)*key_frames;
                    block_scores.as_mut().expect("device values require score block")[head]
                        [offset..offset+key_frames].copy_from_slice(&scores);
                    continue;
                }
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
            if let Some(values) = &device_values {
                let probabilities = block_scores.as_ref().expect("device probability block");
                let context = values.context_block(probabilities, count, device::run_transient);
                check()?;
                if let Some(context) = context {
                    for local in 0..count {
                        check()?;
                        let query_index = first+local;
                        for head in 0..heads {
                            let offset = query_index*output_width+head*value_channels;
                            let target = &mut output[offset..offset+value_channels];
                            target.copy_from_slice(&context[head][local*value_channels..(local+1)*value_channels]);
                            if let Some(positions) = &self.positions {
                                for (key_index, &probability) in probabilities[head]
                                    [local*key_frames..(local+1)*key_frames].iter().enumerate() {
                                    if key_index.is_multiple_of(256) { check()?; }
                                    let distance = query_index as i64 + i64::from(options.position_offset) - key_index as i64;
                                    let position = positions.index(distance)*value_channels;
                                    for (channel, dst) in target.iter_mut().enumerate() {
                                        *dst += probability*positions.value[position+channel];
                                    }
                                }
                            }
                        }
                    }
                } else {
                    // Reject the entire accelerated attention, including
                    // earlier blocks, when any AV projection fails.
                    device_keys = None;
                    device_values = None;
                    output.fill(0.0);
                    first = 0;
                    continue;
                }
            }
            first += count;
        }
        Ok(output)
    }

    // Plain (including rotary) attention can keep QK, normalization and AV
    // on the device for one bounded query block. Learned relative-key/value
    // attention retains the separate GPU projections and CPU relative terms.
    #[allow(clippy::too_many_arguments)]
    fn try_fused_device(&self,q:&[f32],k:&[f32],v:&[f32],heads:usize,kc:usize,vc:usize,
        options:AttentionOptions<'_>,penalty:f32)->Result<Option<Vec<f32>>,AttentionError>{
        if self.positions.is_some() || execution::kernel()!=Kernel::Precise || execution::reference_dsp()
            || tuning::active().backend==tuning::Backend::Cpu
            || (options.key_padding_mask.is_some() && penalty!=0.0) {return Ok(None);}
        let qw=heads*kc;
        let vw=heads*vc;
        let queries=q.len()/qw;
        let keys=k.len()/qw;
        if queries<8 || keys==0 || queries.saturating_mul(k.len().saturating_add(v.len()))<16*1024*1024
            || k.len().saturating_add(v.len())>4*1024*1024 {return Ok(None);}
        let per_row=qw.saturating_add(heads.saturating_mul(keys));
        if per_row>1024*1024 || vw>1024*1024 {return Ok(None);}
        let chunk=(1024*1024/per_row.max(vw)).clamp(1,256);
        let cancellation=execution::current();
        let check=||if cancellation.as_ref().is_some_and(execution::Cancellation::is_cancelled){
            Err(AttentionError::Cancelled)
        }else{Ok(())};
        let packed_k=pack_heads(k,heads,kc);
        let packed_v=pack_heads(v,heads,vc);
        let mut output=vec![0.0;queries*vw];
        for first in (0..queries).step_by(chunk){
            check()?;
            let count=chunk.min(queries-first);
            let local_q=&q[first*qw..(first+count)*qw];
            let mut payload=pack_heads(local_q,heads,kc);
            payload.extend_from_slice(&packed_k);
            payload.extend_from_slice(&packed_v);
            for _ in 0..heads {
                for query in first..first+count {
                    for key in 0..keys {
                        let distance=query as i64+i64::from(options.position_offset)-key as i64;
                        let masked=options.key_padding_mask.is_some_and(|mask|mask[key]>0.5)
                            || options.window.filter(|&w|w!=0).is_some_and(|w|distance.unsigned_abs()>w as u64);
                        payload.push(if masked{f32::NAN}else{-(distance.unsigned_abs() as f32*penalty)});
                    }
                }
            }
            payload.push(1.0/(kc as f32).sqrt());
            let mut result=vec![0.0;count*vw];
            let ok=device::run_special(3,[heads as u64,count as u64,keys as u64,kc as u64,vc as u64,0,0,0],&payload,&mut result);
            check()?;
            if !ok {return Ok(None);}
            for local in [0,count/2,count-1] {
                let Some(offset)=options.position_offset.checked_add((first+local) as i32) else{return Ok(None);};
                let reference=execution::with_reference_dsp(true,||self.execute_with_distance_penalty(
                    &local_q[local*qw..(local+1)*qw],k,v,heads,kc,vc,
                    AttentionOptions{position_offset:offset,..options},penalty))?;
                for head in 0..heads {
                    let actual=&result[(head*count+local)*vc..(head*count+local+1)*vc];
                    if reference[head*vc..(head+1)*vc].iter().zip(actual).any(|(&a,&b)|
                        !a.is_finite()||!b.is_finite()||(a-b).abs()>2e-4+2e-4*a.abs()){
                        return Ok(None);
                    }
                }
            }
            for local in 0..count {
                for head in 0..heads {
                    let start=(first+local)*vw+head*vc;
                    output[start..start+vc].copy_from_slice(&result[(head*count+local)*vc..(head*count+local+1)*vc]);
                }
            }
        }
        Ok(Some(output))
    }
}

fn pack_heads(data:&[f32],heads:usize,channels:usize)->Vec<f32>{
    let mut packed=Vec::with_capacity(data.len());
    for head in 0..heads{
        for row in data.chunks_exact(heads*channels){
            packed.extend_from_slice(&row[head*channels..(head+1)*channels]);
        }
    }
    packed
}

// Dynamic K is not a model parameter. Prepare one host-side matrix per head
// and dispatch bounded query blocks as transient device requests.
struct DeviceKeys {
    matrices: Vec<Affine>,
    heads: usize,
    channels: usize,
    frames: usize,
}

impl DeviceKeys {
    const MAX_FLOATS: usize = 1024 * 1024;

    fn eligible(key: &[f32], heads: usize, channels: usize, queries: usize) -> Option<Self> {
        if queries < 8 || execution::kernel() != Kernel::Precise || execution::reference_dsp()
            || tuning::active().backend == tuning::Backend::Cpu {
            return None;
        }
        let width = heads.checked_mul(channels)?;
        let frames = key.len()/width;
        if key.len() > 4*Self::MAX_FLOATS || frames.checked_mul(heads)? > Self::MAX_FLOATS/8
            || queries.saturating_mul(key.len()) < 16*Self::MAX_FLOATS {
            return None;
        }
        Self::prepare(key, heads, channels)
    }

    fn prepare(key: &[f32], heads: usize, channels: usize) -> Option<Self> {
        let width = heads.checked_mul(channels)?;
        if width == 0 || !key.len().is_multiple_of(width) || key.is_empty() { return None; }
        let frames = key.len()/width;
        let mut matrices = Vec::new();
        matrices.try_reserve_exact(heads).ok()?;
        for head in 0..heads {
            let mut weights = Vec::new();
            weights.try_reserve_exact(frames.checked_mul(channels)?).ok()?;
            for row in key.chunks_exact(width) {
                weights.extend_from_slice(&row[head*channels..(head+1)*channels]);
            }
            matrices.push(Affine::new(DenseMatrix::from_float(frames, channels, weights.into()).ok()?, None).ok()?);
        }
        Some(Self { matrices, heads, channels, frames })
    }

    fn block_frames(&self) -> usize {
        (Self::MAX_FLOATS / (self.frames*self.heads).max(self.channels)).clamp(1,256)
    }

    fn score_block(&self, query: &[f32], first: usize, count: usize,
        mut run: impl FnMut(&Affine, &[f32], &mut [f32]) -> bool) -> Option<Vec<Vec<f32>>> {
        let width = self.heads*self.channels;
        let block = query.get(first.checked_mul(width)?..first.checked_add(count)?.checked_mul(width)?)?;
        if count == 0 || count > self.block_frames() { return None; }
        let cancellation = execution::current();
        let mut result = Vec::with_capacity(self.heads);
        let mut packed = Vec::new();
        packed.try_reserve_exact(count.checked_mul(self.channels)?).ok()?;
        for (head, matrix) in self.matrices.iter().enumerate() {
            if cancellation.as_ref().is_some_and(execution::Cancellation::is_cancelled) { return None; }
            packed.clear();
            for row in block.chunks_exact(width) {
                packed.extend_from_slice(&row[head*self.channels..(head+1)*self.channels]);
            }
            let mut scores = vec![0.0; count*self.frames];
            if !run(matrix, &packed, &mut scores) { return None; }
            // Compare against the original sequential dot, not just the
            // affine worker's four-input reduction. Bound rounding drift
            // before applying the unchanged CPU masks and softmax.
            for row in [0,count/2,count-1] {
                let x = &packed[row*self.channels..(row+1)*self.channels];
                for k in [0,self.frames/4,self.frames/2,self.frames-1] {
                    let expected = dot(x, matrix.matrix().float_row(k)?);
                    let actual = scores[row*self.frames+k];
                    if !expected.is_finite() || !actual.is_finite()
                        || (expected-actual).abs() > 2e-4 + 2e-4*expected.abs() { return None; }
                }
            }
            result.push(scores);
        }
        Some(result)
    }
}

// V is transposed independently per head, so the shared matrix worker
// evaluates A*V without persisting sequence-dependent activations.
struct DeviceValues {
    matrices: Vec<Affine>,
    channels: usize,
    frames: usize,
}

impl DeviceValues {
    fn eligible(value: &[f32], heads: usize, channels: usize, queries: usize) -> Option<Self> {
        if value.len() > 4*DeviceKeys::MAX_FLOATS
            || queries.saturating_mul(value.len()) < 16*DeviceKeys::MAX_FLOATS
            || heads.checked_mul(channels)?.checked_mul(256)? > DeviceKeys::MAX_FLOATS {
            return None;
        }
        Self::prepare(value, heads, channels)
    }

    fn prepare(value: &[f32], heads: usize, channels: usize) -> Option<Self> {
        let width = heads.checked_mul(channels)?;
        if width == 0 || value.is_empty() || !value.len().is_multiple_of(width) { return None; }
        let frames = value.len()/width;
        let mut matrices = Vec::new();
        matrices.try_reserve_exact(heads).ok()?;
        for head in 0..heads {
            let mut weights = Vec::new();
            weights.try_reserve_exact(frames.checked_mul(channels)?).ok()?;
            for channel in 0..channels {
                weights.extend(value.chunks_exact(width).map(|row| row[head*channels+channel]));
            }
            matrices.push(Affine::new(DenseMatrix::from_float(channels,frames,weights.into()).ok()?,None).ok()?);
        }
        Some(Self { matrices, channels, frames })
    }

    fn context_block(&self, probabilities: &[Vec<f32>], count: usize,
        mut run: impl FnMut(&Affine,&[f32],&mut [f32])->bool) -> Option<Vec<Vec<f32>>> {
        if count == 0 || count > 256 || probabilities.len()!=self.matrices.len()
            || count.checked_mul(self.channels)?.checked_mul(self.matrices.len())? > DeviceKeys::MAX_FLOATS {
            return None;
        }
        let cancellation = execution::current();
        let mut result = Vec::with_capacity(self.matrices.len());
        for (matrix, weights) in self.matrices.iter().zip(probabilities) {
            if weights.len()!=count.checked_mul(self.frames)?
                || cancellation.as_ref().is_some_and(execution::Cancellation::is_cancelled) { return None; }
            let mut context = vec![0.0;count*self.channels];
            if !run(matrix,weights,&mut context) || context.iter().any(|x| !x.is_finite()) { return None; }
            for row in [0,count/2,count-1] {
                let x = &weights[row*self.frames..(row+1)*self.frames];
                // Compare against sequential A*V accumulation, not the
                // generic affine reduction order alone.
                for channel in 0..self.channels {
                    let expected = dot(x,matrix.matrix().float_row(channel)?);
                    let actual = context[row*self.channels+channel];
                    if !expected.is_finite() || (expected-actual).abs()>2e-4+2e-4*expected.abs() { return None; }
                }
            }
            result.push(context);
        }
        Some(result)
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


#[cfg(test)]
mod device_score_tests {
    use super::*;

    #[test]
    fn batched_scores_preserve_head_and_cross_attention_row_order() {
        let (heads,channels,keys,queries) = (3,5,19,11);
        let k: Vec<_> = (0..keys*heads*channels).map(|i| (i as f32*0.19).cos()).collect();
        let q: Vec<_> = (0..queries*heads*channels).map(|i| (i as f32*0.31).sin()).collect();
        let prepared = DeviceKeys::prepare(&k,heads,channels).unwrap();
        for (first,count) in [(0,4),(4,4),(8,3)] {
            let scores = prepared.score_block(&q,first,count,|op,x,y| op.execute_batch(x,y,count).is_ok()).unwrap();
            for h in 0..heads {
                for row in 0..count {
                    let start = ((first+row)*heads+h)*channels;
                    for col in 0..keys {
                        let ks = (col*heads+h)*channels;
                        let expected = dot(&q[start..start+channels], &k[ks..ks+channels]);
                        assert!((scores[h][row*keys+col]-expected).abs()<1e-5);
                    }
                }
            }
        }
        assert!(prepared.score_block(&q,0,4,|_,_,_| false).is_none());
        assert!(prepared.score_block(&q,0,4,|_,_,y| { y.fill(42.0); true }).is_none());
        assert!(prepared.score_block(&q,queries,1,|_,_,_| true).is_none());
    }
}


#[cfg(test)]
mod device_value_tests {
    use super::*;

    #[test]
    fn av_projection_matches_headwise_reference_and_rejects_failed_blocks() {
        let (heads,channels,keys,queries) = (3,7,19,11);
        let v: Vec<_> = (0..keys*heads*channels).map(|i| (i as f32*0.19).cos()).collect();
        let prepared = DeviceValues::prepare(&v,heads,channels).unwrap();
        for count in [1,4,queries] {
            let weights: Vec<Vec<f32>> = (0..heads).map(|head| {
                let mut weights: Vec<_> = (0..count*keys).map(|i| ((i+head*13) as f32*0.17).sin()).collect();
                for row in weights.chunks_exact_mut(keys) {
                    super::super::softmax::execute(row).unwrap();
                }
                weights
            }).collect();
            let result = prepared.context_block(&weights,count,|op,x,y| op.execute_batch(x,y,count).is_ok()).unwrap();
            for head in 0..heads {
                for row in 0..count {
                    for channel in 0..channels {
                        let expected = (0..keys).fold(0.0,|sum,k| sum+weights[head][row*keys+k]*v[(k*heads+head)*channels+channel]);
                        assert!((result[head][row*channels+channel]-expected).abs()<1e-5);
                    }
                }
            }
            assert!(prepared.context_block(&weights,count,|_,_,_| false).is_none());
            assert!(prepared.context_block(&weights,count,|_,_,y| {y.fill(42.0);true}).is_none());
            let mut invalid = weights.clone();
            invalid[1].pop();
            assert!(prepared.context_block(&invalid,count,|op,x,y| op.execute_batch(x,y,count).is_ok()).is_none());
        }
    }
}


#[cfg(test)]
mod fused_layout_tests {
    use super::*;
    #[test]
    fn frame_major_heads_pack_in_device_order(){
        assert_eq!(pack_heads(&[1.,2.,3.,4.,5.,6.,7.,8.,9.,10.,11.,12.],2,3),
            vec![1.,2.,3.,7.,8.,9.,4.,5.,6.,10.,11.,12.]);
    }
}
