// Adapted from aosumi-rena/rynthv (MIT, copyright 2026 rynthv).
use crate::synthesis::{
    inference::ops::attention_relative::{AttentionOptions, RelativeAttention},
    voice::{PreparedTree, Result, VoiceError},
};

const TYPE: [u8; 16] = [
    0x06, 0x29, 0xd0, 0x1b, 0xcd, 0xd4, 0x69, 0x27, 0xef, 0xd5, 0xaa, 0x5c, 0xa4, 0x4f, 0xb0, 0xe8,
];

pub(super) fn execute(
    tree: &PreparedTree,
    index: usize,
    input: &[f32],
    width: usize,
) -> Result<Vec<f32>> {
    let node = tree.node(index)?;
    let [query, key, value, output] = node.children.as_slice() else {
        return Err(VoiceError::new(
            "Phonetic self attention requires four projections",
        ));
    };
    let payload = tree.payload(index)?;
    if node.type_id != TYPE || payload.len() != 21 || payload[20] != 0 {
        return Err(VoiceError::new("Unsupported phonetic attention schema"));
    }
    let word = |offset| u32::from_le_bytes(payload[offset..offset + 4].try_into().unwrap());
    let window = word(0) as usize;
    let channels = word(4) as usize;
    let heads = word(8) as usize;
    let distance_penalty = f32::from_bits(word(16));
    if channels != width
        || heads == 0
        || !channels.is_multiple_of(heads)
        || width == 0
        || !distance_penalty.is_finite() || distance_penalty < 0.0
        || !input.len().is_multiple_of(width)
    {
        return Err(VoiceError::new("Phonetic attention dimensions disagree"));
    }
    let head_width = channels / heads;
    if head_width == 0 || !head_width.is_multiple_of(2) {
        return Err(VoiceError::new(
            "Unsupported odd phonetic rotary head width",
        ));
    }
    let mut q = tree.execute_node(*query, input)?;
    let mut k = tree.execute_node(*key, input)?;
    let v = tree.execute_node(*value, input)?;
    if q.len() != input.len() || k.len() != input.len() || v.len() != input.len() {
        return Err(VoiceError::new(
            "Phonetic attention projections changed width",
        ));
    }
    if crate::synthesis::execution::reference_dsp() {
        rotate(&mut q, width, head_width);
        rotate(&mut k, width, head_width);
    } else {
        rotate_pair(&mut q, &mut k, width, head_width)?;
    }
    let attended = RelativeAttention::new(None, None)
        .map_err(error)?
        .execute_with_distance_penalty(
            &q,
            &k,
            &v,
            heads,
            head_width,
            head_width,
            AttentionOptions {
                window: Some(window),
                ..Default::default()
            },
            distance_penalty,
        )
        .map_err(error)?;
    let mut result = tree.execute_node(*output, &attended)?;
    super::add(&mut result, input)?;
    Ok(result)
}

fn rotate(values: &mut [f32], width: usize, head_width: usize) {
    let half = head_width / 2;

    for (position, row) in values.chunks_exact_mut(width).enumerate() {
        for head in row.chunks_exact_mut(head_width) {
            for i in 0..half {
                let exponent = -((2 * i) as f32) / head_width as f32;
                let phase = 10000.0_f32.powf(exponent) * position as f32;
                let cosine = phase.cos();
                let sine = phase.sin();
                let a = head[i];
                let b = head[i + half];
                head[i] = a * cosine - b * sine;
                head[i + half] = a * sine + b * cosine;
            }
        }
    }
}

/// Q and K use identical phases at every position and across every head.
/// Reuse the frequency and trigonometric terms without changing the original
/// f32 powf, multiplication, sin and cos expressions or introducing FMA.
fn rotate_pair(q: &mut [f32], k: &mut [f32], width: usize, head_width: usize) -> Result<()> {
    let half = head_width / 2;
    let frequencies: Vec<_> = (0..half).map(|i| {
        let exponent = -((2*i) as f32) / head_width as f32;
        10000.0_f32.powf(exponent)
    }).collect();
    let mut phases = vec![(0.0_f32,0.0_f32);half];
    for (position, (qrow,krow)) in q.chunks_exact_mut(width).zip(k.chunks_exact_mut(width)).enumerate() {
        if position.is_multiple_of(32) {
            crate::synthesis::execution::checkpoint()?;
        }
        for (&frequency, pair) in frequencies.iter().zip(&mut phases) {
            let phase = frequency * position as f32;
            *pair = (phase.cos(),phase.sin());
        }
        for row in [qrow,krow] {
            for head in row.chunks_exact_mut(head_width) {
                for (i,&(cosine,sine)) in phases.iter().enumerate() {
                    let a = head[i];
                    let b = head[i+half];
                    head[i] = a*cosine-b*sine;
                    head[i+half] = a*sine+b*cosine;
                }
            }
        }
    }
    Ok(())
}

fn error(e: impl std::fmt::Display) -> VoiceError {
    VoiceError::new(e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shared_phases_keep_query_and_key_rotation_bits() {
        for (heads, head_width, frames) in [(1,2,0),(3,6,1),(4,32,257),(2,10,99)] {
            let width = heads*head_width;
            let mut q: Vec<_> = (0..frames*width).map(|i| (i as f32*0.17).sin()).collect();
            let mut k: Vec<_> = (0..frames*width).map(|i| (i as f32*0.31).cos()).collect();
            let mut expected_q = q.clone();
            let mut expected_k = k.clone();
            rotate(&mut expected_q,width,head_width);
            rotate(&mut expected_k,width,head_width);
            rotate_pair(&mut q,&mut k,width,head_width).unwrap();
            assert!(q.iter().zip(expected_q).all(|(a,b)| a.to_bits()==b.to_bits()));
            assert!(k.iter().zip(expected_k).all(|(a,b)| a.to_bits()==b.to_bits()));
        }
    }

    #[test]
    fn rotation_preserves_norm_and_position_zero(){
        let mut x=vec![1.0,2.0,3.0,4.0,1.0,2.0,3.0,4.0];
        let initial=x.clone();
        rotate(&mut x,4,4);
        assert_eq!(&x[..4],&initial[..4]);
        assert_ne!(&x[4..],&initial[4..]);
        let energy=|v:&[f32]|v.iter().map(|x|x*x).sum::<f32>();
        assert!((energy(&x[4..])-energy(&initial[4..])).abs()<1e-5);
    }
}
