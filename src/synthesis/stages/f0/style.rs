//! Stored vocal-mode basis and additive frame embedding.

use std::sync::Arc;

use crate::synthesis::{
    inference::Sequence,
    voice::{PreparedTree, Result, VoiceError},
};

pub(crate) const STYLE_TYPE: [u8; 16] = [
    0x04, 0x12, 0x46, 0xa2, 0xe5, 0x5c, 0xb3, 0x12, 0x2b, 0xb6, 0xb8, 0x27, 0x1c, 0x2a, 0x10, 0xff,
];
const LIST_TYPE: [u8; 16] = [
    0x48, 0xe2, 0xd2, 0x83, 0xee, 0xc6, 0x08, 0x1c, 0xb5, 0x6f, 0x7f, 0xb7, 0x9b, 0x51, 0xb9, 0xc3,
];

pub struct StyleBasis {
    pub names: Vec<String>,
    pub dimensions: usize,
    base: Arc<[f32]>,
    offsets: Vec<Arc<[f32]>>,
    /// Preserved stored values; root frame embedding does not implicitly apply them.
    pub stored_defaults: Arc<[f32]>,
}

impl StyleBasis {
    pub fn prepare(tree: &PreparedTree, index: usize) -> Result<Self> {
        let node = tree.node(index)?;
        if node.type_id != STYLE_TYPE || node.children.len() != 2 {
            return Err(VoiceError::new("F0 vocal-mode basis has unexpected layout"));
        }
        let bytes = tree.payload(index)?;
        let names = parse_style_names(&bytes)?;
        let count = names.len();
        let list = tree.node(node.children[0])?;
        if list.type_id != LIST_TYPE || list.children.len() != count + 1 {
            return Err(VoiceError::new(
                "Vocal-mode vectors do not match their names",
            ));
        }
        let base = vector(tree, list.children[0])?;
        let dimensions = base.len();
        let offsets: Vec<_> = list.children[1..]
            .iter()
            .map(|&id| vector(tree, id))
            .collect::<Result<_>>()?;
        let stored_defaults = vector(tree, node.children[1])?;
        if dimensions == 0
            || base.iter().any(|v|!v.is_finite())
            || offsets.iter().any(|v| v.len() != dimensions || v.iter().any(|x|!x.is_finite()))
            || stored_defaults.len() != count
            || stored_defaults.iter().any(|v|!v.is_finite())
        {
            return Err(VoiceError::new("Vocal-mode basis dimensions differ"));
        }
        Ok(Self {
            names,
            dimensions,
            base,
            offsets,
            stored_defaults,
        })
    }

    /// `coefficients` are already mapped to the model names and scaled by the
    /// selected voice configuration. Zero coefficients reproduce the base vector.
    pub fn frame(&self, coefficients: &[f32]) -> Result<Vec<f32>> {
        if coefficients.len() != self.names.len() || coefficients.iter().any(|v| !v.is_finite()) {
            return Err(VoiceError::new("Invalid vocal-mode coefficient vector"));
        }
        let mut output = self.base.to_vec();
        self.add_offsets(&mut output, coefficients);
        Ok(output)
    }

    pub(super) fn validate_weights(&self, frames: usize, weights: Option<&Sequence>) -> Result<()> {
        let Some(weights) = weights else {
            return Ok(());
        };
        weights.validate()?;
        if weights.frames != frames
            || weights.channels != self.names.len()
            || weights.values.iter().any(|value| !value.is_finite())
        {
            return Err(VoiceError::new(
                "F0 vocal-mode weights do not match the complete note timeline or model styles",
            ));
        }
        Ok(())
    }

    /// Build the complete owner embedding before a bounded sampler interval is cropped.
    pub fn weighted_frames(&self, frames: usize, weights: Option<&Sequence>) -> Result<Vec<f32>> {
        self.validate_weights(frames, weights)?;
        let mut output = self.neutral_frames(frames)?;
        if let Some(weights) = weights.filter(|weights|weights.channels!=0) {
            // Reuse consecutive equal coefficient rows on the complete owner
            // clock. No approximate comparisons or frame-clock changes.
            let mut previous:Option<&[f32]>=None;
            let mut cached=self.base.to_vec();
            for (frame, coefficients) in output
                .chunks_exact_mut(self.dimensions)
                .zip(weights.values.chunks_exact(weights.channels))
            {
                if previous!=Some(coefficients){
                    cached.copy_from_slice(&self.base);
                    self.add_offsets(&mut cached,coefficients);
                    previous=Some(coefficients);
                }
                frame.copy_from_slice(&cached);
            }
        }
        Ok(output)
    }

    fn add_offsets(&self, output: &mut [f32], coefficients: &[f32]) {
        for (values, &scale) in self.offsets.iter().zip(coefficients) {
            if scale == 0.0 {
                continue;
            }
            for (target, &value) in output.iter_mut().zip(values.iter()) {
                *target += value * scale;
            }
        }
    }

    pub fn neutral_frames(&self, frames: usize) -> Result<Vec<f32>> {
        let capacity = frames
            .checked_mul(self.dimensions)
            .ok_or_else(|| VoiceError::new("Vocal-mode frame count overflow"))?;
        let mut output = Vec::with_capacity(capacity);
        for _ in 0..frames {
            output.extend_from_slice(&self.base);
        }
        Ok(output)
    }
}

fn vector(tree: &PreparedTree, index: usize) -> Result<Arc<[f32]>> {
    tree.tensor(index)?
        .vector()
        .map(Arc::from)
        .ok_or_else(|| VoiceError::new("Vocal-mode child is not a float vector"))
}

/// Model-owned style labels are shared by F0 and acoustic style maps.
/// Adapted from aosumi-rena/rynthv's speakers::style_names (MIT).
pub(crate) fn parse_style_names(bytes: &[u8]) -> Result<Vec<String>> {
    let mut offset = 0;
    let count = read_u32(bytes, &mut offset)? as usize;
    if count > (bytes.len().saturating_sub(offset))/4 || count > 4096 {
        return Err(VoiceError::new("Vocal-mode count exceeds its payload or limit"));
    }
    let mut names = Vec::with_capacity(count);
    let mut seen = std::collections::HashSet::new();
    for _ in 0..count {
        let length = read_u32(bytes, &mut offset)? as usize;
        let end = offset.checked_add(length).filter(|&end| end<=bytes.len())
            .ok_or_else(||VoiceError::new("Truncated vocal-mode name"))?;
        let name = std::str::from_utf8(&bytes[offset..end])
            .map_err(|_|VoiceError::new("Invalid vocal-mode name"))?;
        if name.trim().is_empty() || name.len()>4096 || !seen.insert(name) {
            return Err(VoiceError::new("Empty, oversized or duplicate vocal-mode name"));
        }
        names.push(name.to_owned());
        offset=end;
    }
    if offset!=bytes.len(){return Err(VoiceError::new("Trailing vocal-mode configuration"));}
    Ok(names)
}

fn read_u32(bytes: &[u8], offset: &mut usize) -> Result<u32> {
    let end = offset
        .checked_add(4)
        .filter(|&end| end <= bytes.len())
        .ok_or_else(|| VoiceError::new("Truncated vocal-mode configuration"))?;
    let value = u32::from_le_bytes(bytes[*offset..end].try_into().expect("checked length"));
    *offset = end;
    Ok(value)
}

#[cfg(test)]
mod name_tests {
    use super::*;
    fn labels(names:&[&str])->Vec<u8>{
        let mut bytes=(names.len() as u32).to_le_bytes().to_vec();
        for name in names{
            bytes.extend((name.len() as u32).to_le_bytes());
            bytes.extend(name.as_bytes());
        }
        bytes
    }
    #[test]
    fn model_name_order_and_exact_payload(){
        assert_eq!(parse_style_names(&labels(&["Soft","Powerful"])).unwrap(),["Soft","Powerful"]);
        assert!(parse_style_names(&labels(&[])).unwrap().is_empty());
        assert!(parse_style_names(&labels(&["Soft","Soft"])).is_err());
        assert!(parse_style_names(&labels(&[""])).is_err());
        let mut data=labels(&["Soft"]);data.push(0);
        assert!(parse_style_names(&data).is_err());
        assert!(parse_style_names(&data[..7]).is_err());
    }
}
