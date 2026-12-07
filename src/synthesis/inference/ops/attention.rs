//! Projected multi-head attention.
//!
//! Children are ordered as Q, K, V affine projections, optional extra K/V
//! vectors, output projection, and attention core. This implementation supports
//! four projections and rejects extra bias/zero tokens.

use std::{fmt, sync::{Arc, OnceLock}};

use crate::synthesis::{execution, tuning, inference::{affine::{Affine, device}, matrix::{DenseMatrix, MatrixError}, quantized::Kernel}};

use super::attention_relative::{AttentionOptions, RelativeAttention};

pub const MULTI_HEAD_ATTENTION_TYPE_ID: [u8; 16] = [
    0x6e, 0xf1, 0xa8, 0x15, 0xba, 0x55, 0xa5, 0x27, 0x62, 0x77, 0x3c, 0xaf, 0x41, 0x1a, 0x0a, 0x42,
];

/// Configuration encoded as eight little-endian u32 values.
#[derive(Clone, Copy, Debug)]
pub struct AttentionConfig {
    pub flags: u32,
    pub query_channels: usize,
    pub key_channels: usize,
    pub value_channels: usize,
    pub output_channels: usize,
    pub key_head_channels: usize,
    pub value_head_channels: usize,
    pub heads: usize,
}

#[derive(Clone, Debug)]
pub enum MultiHeadAttentionError {
    Configuration(&'static str),
    UnsupportedFlags(u32),
    ProjectionShape(&'static str),
    InputShape(&'static str),
    Operator(String),
}

impl fmt::Display for MultiHeadAttentionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Configuration(message) => write!(f, "Attention configuration: {message}"),
            Self::UnsupportedFlags(flags) => write!(
                f,
                "Attention flags {flags:#x} require an unimplemented projection/token variant"
            ),
            Self::ProjectionShape(name) => write!(
                f,
                "Attention {name} projection dimensions differ from the configuration"
            ),
            Self::InputShape(name) => write!(f, "Attention {name} input has an invalid shape"),
            Self::Operator(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for MultiHeadAttentionError {}

impl AttentionConfig {
    pub fn from_payload(payload: &[u8]) -> Result<Self, MultiHeadAttentionError> {
        if payload.len() != 32 {
            return Err(MultiHeadAttentionError::Configuration("expected 32 bytes"));
        }
        let mut words = [0_u32; 8];
        for (word, bytes) in words.iter_mut().zip(payload.as_chunks::<4>().0.iter()) {
            *word = u32::from_le_bytes(*bytes);
        }
        let config = Self {
            flags: words[0],
            query_channels: words[1] as usize,
            key_channels: words[2] as usize,
            value_channels: words[3] as usize,
            output_channels: words[4] as usize,
            key_head_channels: words[5] as usize,
            value_head_channels: words[6] as usize,
            heads: words[7] as usize,
        };
        config.validate()?;
        Ok(config)
    }

    fn validate(self) -> Result<(), MultiHeadAttentionError> {
        // Bits 3, 4, 5 and 6 enable Q/K/V/output projections. Bit 2 is
        // preserved in the configuration but does not affect execution.
        if !matches!(self.flags, 0x78 | 0x7c) {
            return Err(MultiHeadAttentionError::UnsupportedFlags(self.flags));
        }
        if [
            self.query_channels,
            self.key_channels,
            self.value_channels,
            self.output_channels,
            self.key_head_channels,
            self.value_head_channels,
            self.heads,
        ]
        .contains(&0)
        {
            return Err(MultiHeadAttentionError::Configuration("zero dimension"));
        }
        if self.heads.checked_mul(self.key_head_channels).is_none()
            || self.heads.checked_mul(self.value_head_channels).is_none()
        {
            return Err(MultiHeadAttentionError::Configuration("dimension overflow"));
        }
        Ok(())
    }
}

#[derive(Clone)]
pub struct MultiHeadAttention {
    config: AttentionConfig,
    query: Affine,
    key: Affine,
    value: Affine,
    output: Affine,
    attention: RelativeAttention,
    fused_qkv: Arc<OnceLock<Affine>>,
}

impl MultiHeadAttention {
    pub fn new(
        config: AttentionConfig,
        query: Affine,
        key: Affine,
        value: Affine,
        output: Affine,
        attention: RelativeAttention,
    ) -> Result<Self, MultiHeadAttentionError> {
        config.validate()?;
        let keys = config.heads * config.key_head_channels;
        let values = config.heads * config.value_head_channels;
        for (name, projection, inputs, outputs) in [
            ("query", &query, config.query_channels, keys),
            ("key", &key, config.key_channels, keys),
            ("value", &value, config.value_channels, values),
            ("output", &output, values, config.output_channels),
        ] {
            if projection.input_channels() != inputs || projection.output_channels() != outputs {
                return Err(MultiHeadAttentionError::ProjectionShape(name));
            }
        }
        Ok(Self {
            config,
            query,
            key,
            value,
            output,
            attention,
            fused_qkv: Arc::new(OnceLock::new()),
        })
    }

    fn fused_projection(&self) -> Result<&Affine, MatrixError> {
        if let Some(op) = self.fused_qkv.get() { return Ok(op); }
        let inputs = self.query.input_channels();
        let layers = [&self.query, &self.key, &self.value];
        if layers.iter().any(|layer| layer.input_channels() != inputs) {
            return Err(MatrixError::InvalidShape);
        }
        let rows = layers.iter().try_fold(0_usize, |sum, layer| sum.checked_add(layer.output_channels()))
            .ok_or(MatrixError::InvalidShape)?;
        let count = rows.checked_mul(inputs).ok_or(MatrixError::InvalidShape)?;
        let mut weights = Vec::new();
        weights.try_reserve_exact(count).map_err(|_| MatrixError::InvalidShape)?;
        let mut bias = Vec::new();
        bias.try_reserve_exact(rows).map_err(|_| MatrixError::InvalidShape)?;
        for layer in layers {
            for row in 0..layer.output_channels() {
                weights.extend(layer.matrix().row(row));
                bias.push(layer.bias().map_or(0.0, |b| b[row]));
            }
        }
        let op = Affine::new(DenseMatrix::from_float(rows, inputs, weights.into())?, Some(bias.into()))?;
        let _ = self.fused_qkv.set(op);
        Ok(self.fused_qkv.get().expect("initialized attention projection"))
    }

    fn try_fused_projection(&self, input: &[f32], frames: usize)
        -> Result<Option<(Vec<f32>, Vec<f32>, Vec<f32>)>, MultiHeadAttentionError> {
        if frames < 8 || execution::kernel() != Kernel::Precise || execution::reference_dsp()
            || tuning::active().backend == tuning::Backend::Cpu { return Ok(None); }
        let inputs = self.query.input_channels();
        let widths = [self.query.output_channels(), self.key.output_channels(), self.value.output_channels()];
        let rows = widths.iter().try_fold(0_usize, |sum, &width| sum.checked_add(width))
            .ok_or(MultiHeadAttentionError::Configuration("fused QKV width overflow"))?;
        let macs = rows.saturating_mul(inputs);
        let length = frames.saturating_mul(rows);
        if macs > 8*1024*1024 || length > 4*1024*1024
            || frames.saturating_mul(macs) < 16*1024*1024 { return Ok(None); }
        let cancellation = execution::current();
        let check = || if cancellation.as_ref().is_some_and(execution::Cancellation::is_cancelled) {
            Err(MultiHeadAttentionError::Operator(MatrixError::Cancelled.to_string()))
        } else { Ok(()) };
        check()?;
        let projection = self.fused_projection().map_err(|e| MultiHeadAttentionError::Operator(e.to_string()))?;
        let chunk = (4*1024*1024 / inputs.max(rows)).max(1).min(frames);
        let mut projected = vec![0.0; length];
        let mut expected = Vec::new();
        for first in (0..frames).step_by(chunk) {
            check()?;
            let count = chunk.min(frames-first);
            let x = &input[first*inputs..(first+count)*inputs];
            let y = &mut projected[first*rows..(first+count)*rows];
            let success = device::run(projection, x, y);
            check()?;
            if !success { return Ok(None); }
            for local in [0, count/2, count-1] {
                let row = &x[local*inputs..(local+1)*inputs];
                let mut offset = local*rows;
                for layer in [&self.query, &self.key, &self.value] {
                    let width = layer.output_channels();
                    expected.resize(width, 0.0);
                    layer.execute(row, &mut expected).map_err(|e| MultiHeadAttentionError::Operator(e.to_string()))?;
                    if expected.iter().zip(&y[offset..offset+width]).any(|(&a,&b)|
                        !a.is_finite() || !b.is_finite() || (a-b).abs() > 2e-4 + 2e-4*a.abs()) {
                        return Ok(None);
                    }
                    offset += width;
                }
            }
        }
        Ok(Some(split_qkv(&projected, widths)))
    }

    pub fn config(&self) -> AttentionConfig {
        self.config
    }

    /// Contiguous frames containing all heads. Queries may have a different
    /// frame count from keys/values (the streaming wrapper uses this).
    pub fn execute(
        &self,
        queries: &[f32],
        keys: &[f32],
        values: &[f32],
        options: AttentionOptions<'_>,
    ) -> Result<Vec<f32>, MultiHeadAttentionError> {
        #[cfg(feature = "synth-profile")]
        let _profile = crate::synthesis::profiling::span("op.attention");
        let query_frames = frames(queries, self.config.query_channels, "query")?;
        let key_frames = frames(keys, self.config.key_channels, "key")?;
        if frames(values, self.config.value_channels, "value")? != key_frames {
            return Err(MultiHeadAttentionError::InputShape(
                "key/value frame counts",
            ));
        }
        let fused = if std::ptr::eq(queries, keys) && std::ptr::eq(queries, values)
            && self.config.query_channels == self.config.key_channels
            && self.config.query_channels == self.config.value_channels {
            self.try_fused_projection(queries, query_frames)?
        } else { None };
        let (queries, keys, values) = match fused {
            Some(qkv) => qkv,
            None => (project(&self.query, queries, query_frames)?,
                project(&self.key, keys, key_frames)?,
                project(&self.value, values, key_frames)?),
        };
        let context = self
            .attention
            .execute(
                &queries,
                &keys,
                &values,
                self.config.heads,
                self.config.key_head_channels,
                self.config.value_head_channels,
                options,
            )
            .map_err(|error| MultiHeadAttentionError::Operator(error.to_string()))?;
        project(&self.output, &context, query_frames)
    }
}

fn split_qkv(projected: &[f32], [q, k, v]: [usize; 3]) -> (Vec<f32>, Vec<f32>, Vec<f32>) {
    let width = q+k+v;
    let frames = projected.len()/width;
    let mut queries = Vec::with_capacity(frames*q);
    let mut keys = Vec::with_capacity(frames*k);
    let mut values = Vec::with_capacity(frames*v);
    for row in projected.chunks_exact(width) {
        queries.extend_from_slice(&row[..q]);
        keys.extend_from_slice(&row[q..q+k]);
        values.extend_from_slice(&row[q+k..]);
    }
    (queries, keys, values)
}

fn frames(
    input: &[f32],
    channels: usize,
    name: &'static str,
) -> Result<usize, MultiHeadAttentionError> {
    if !input.len().is_multiple_of(channels) {
        return Err(MultiHeadAttentionError::InputShape(name));
    }
    Ok(input.len() / channels)
}

fn project(
    operator: &Affine,
    input: &[f32],
    frames: usize,
) -> Result<Vec<f32>, MultiHeadAttentionError> {
    let size = frames.checked_mul(operator.output_channels()).ok_or(
        MultiHeadAttentionError::Configuration("output size overflow"),
    )?;
    let mut output = vec![0.0; size];
    operator
        .execute_batch(input, &mut output, frames)
        .map_err(|error| MultiHeadAttentionError::Operator(error.to_string()))?;
    Ok(output)
}


#[cfg(test)]
mod fused_tests {
    use super::*;
    #[test]
    fn fused_qkv_preserves_different_value_width_and_optional_bias() {
        let inputs = 5;
        let frames = 11;
        for compact in [false,true] {
            let make = |rows: usize, cols: usize, salt: usize, bias: bool| {
                let matrix = if compact {
                    let weights: Vec<u8> = (0..rows*cols).map(|i| ((i*37+salt)%251) as u8).collect();
                    DenseMatrix::from_quantized(rows,cols,8,7,&vec![0.08;rows],&weights).unwrap()
                } else {
                    let weights: Vec<f32> = (0..rows*cols).map(|i| ((i+salt) as f32*0.37).sin()*0.08).collect();
                    DenseMatrix::from_float(rows,cols,weights.into()).unwrap()
                };
                Affine::new(matrix, bias.then(|| vec![0.012;rows].into())).unwrap()
            };
            let config = AttentionConfig { flags:0x78, query_channels:inputs,key_channels:inputs,
                value_channels:inputs,output_channels:inputs,key_head_channels:3,value_head_channels:2,heads:2 };
            let op = MultiHeadAttention::new(config,make(6,inputs,3,true),make(6,inputs,5,false),
                make(4,inputs,11,true),make(inputs,4,17,false),RelativeAttention::new(None,None).unwrap()).unwrap();
            let input: Vec<f32> = (0..frames*inputs).map(|i| (i as f32*0.11).sin()).collect();
            let fused = op.fused_projection().unwrap();
            let clone = op.clone();
            assert!(std::ptr::eq(fused,clone.fused_projection().unwrap()));
            let projected = project(fused,&input,frames).unwrap();
            let (q,k,v) = split_qkv(&projected,[6,6,4]);
            for (actual,layer) in [(&q,&op.query),(&k,&op.key),(&v,&op.value)] {
                let expected = project(layer,&input,frames).unwrap();
                assert_eq!(actual.len(),expected.len());
                assert!(actual.iter().zip(expected).all(|(a,b)| (a-b).abs()<1e-5));
            }
        }
    }
}
