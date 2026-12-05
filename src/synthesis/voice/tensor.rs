use std::sync::Arc;

use serde::Serialize;

use super::{Result, VoiceError, array, product, sum, u32_at};

/// File storage metadata. The inference layer separately defines execution layout.
#[derive(Clone, Debug, Serialize)]
pub struct TensorLayout {
    pub storage: &'static str,
    pub rows: usize,
    pub columns: usize,
    pub elements: usize,
    pub scales: usize,
    pub stored_bits: u32,
}

/// Owned immutable tensor values. Only `TensorLayout`, never weights, is serialized.
/// Quantized bytes remain in file order; execution applies the decoding formula.
#[derive(Clone)]
pub enum TensorStorage {
    FloatMatrix {
        rows: usize,
        columns: usize,
        stored_bits: u32,
        values: Arc<[f32]>,
    },
    FloatVector {
        values: Arc<[f32]>,
    },
    QuantizedMatrix {
        rows: usize,
        columns: usize,
        bits: u32,
        input_exponent: i32,
        scales: Arc<[f32]>,
        values: Arc<[u8]>,
    },
}

impl TensorStorage {
    pub fn dense(&self) -> Result<crate::synthesis::inference::matrix::DenseMatrix> {
        use crate::synthesis::inference::matrix::DenseMatrix;
        let result = match self {
            Self::FloatMatrix {
                rows,
                columns,
                values,
                ..
            } => DenseMatrix::from_float(*rows, *columns, Arc::clone(values)),
            Self::QuantizedMatrix {
                rows,
                columns,
                bits,
                input_exponent,
                scales,
                values,
            } => {
                DenseMatrix::from_quantized(*rows, *columns, *bits, *input_exponent, scales, values)
            }
            Self::FloatVector { .. } => return Err(VoiceError::new("Expected matrix storage")),
        };
        result.map_err(|error| VoiceError::new(error.to_string()))
    }
    pub fn layout(&self) -> TensorLayout {
        match self {
            Self::FloatMatrix {
                rows,
                columns,
                values,
                stored_bits,
            } => TensorLayout {
                storage: if *stored_bits==16 {"float16_matrix"} else {"float32_matrix"},
                rows: *rows,
                columns: *columns,
                elements: values.len(),
                scales: 0,
                stored_bits: *stored_bits,
            },
            Self::FloatVector { values } => TensorLayout {
                storage: "float32_vector",
                rows: 1,
                columns: values.len(),
                elements: values.len(),
                scales: 0,
                stored_bits: 32,
            },
            Self::QuantizedMatrix {
                rows,
                columns,
                bits,
                scales,
                ..
            } => TensorLayout {
                storage: "integer_matrix_with_row_scales",
                rows: *rows,
                columns: *columns,
                elements: rows.saturating_mul(*columns),
                scales: scales.len(),
                stored_bits: *bits,
            },
        }
    }

    pub fn vector(&self) -> Option<&[f32]> {
        match self {
            Self::FloatVector { values } => Some(values),
            _ => None,
        }
    }

    pub fn matrix_shape(&self) -> Option<(usize, usize)> {
        match self {
            Self::FloatMatrix { rows, columns, .. }
            | Self::QuantizedMatrix { rows, columns, .. } => Some((*rows, *columns)),
            Self::FloatVector { .. } => None,
        }
    }
}

/// Parse once into typed storage after the exact-size and overflow checks.
pub(super) fn load(bytes: &[u8]) -> Result<TensorStorage> {
    let layout = parse(bytes)?;
    let payload = &bytes[16..];
    match array(bytes, 0)? {
        FLOAT_MATRIX => Ok(TensorStorage::FloatMatrix {
            rows: layout.rows,
            columns: layout.columns,
            stored_bits: 32,
            values: floats(&payload[8..]),
        }),
        HALF_MATRIX => {
            let values: Vec<f32> = payload[8..].as_chunks::<2>().0.iter()
                .map(|chunk| half_to_float(u16::from_le_bytes(*chunk))).collect();
            if values.iter().any(|v| !v.is_finite()) {
                return Err(VoiceError::new("Float16 matrix contains non-finite weights"));
            }
            Ok(TensorStorage::FloatMatrix {
                rows: layout.rows,
                columns: layout.columns,
                stored_bits: 16,
                values: values.into(),
            })
        },
        FLOAT_VECTOR => Ok(TensorStorage::FloatVector {
            values: floats(&payload[4..]),
        }),
        QUANTIZED => {
            let matrix = sum(16, product(layout.scales, 4)?)?;
            Ok(TensorStorage::QuantizedMatrix {
                rows: layout.rows,
                columns: layout.columns,
                bits: layout.stored_bits,
                input_exponent: u32_at(payload, 4)? as i32,
                scales: floats(&payload[16..matrix]),
                values: Arc::from(&payload[matrix + 8..]),
            })
        }
        _ => unreachable!("validated tensor identity"),
    }
}

fn floats(bytes: &[u8]) -> Arc<[f32]> {
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|chunk| f32::from_le_bytes(*chunk))
        .collect()
}

// IEEE binary16 decoding, adapted from aosumi-rena/rynthv
// src/synthesis/voice/tensor/half.rs (MIT, copyright 2026 rynthv).
fn half_to_float(bits:u16)->f32 {
    let sign = u32::from(bits & 0x8000) << 16;
    let exponent = u32::from((bits >> 10) & 31);
    let fraction = u32::from(bits & 1023);
    let magnitude = match exponent {
        0 if fraction == 0 => 0,
        0 => {
            let shift = fraction.leading_zeros() - 21;
            ((113 - shift) << 23) | (((fraction << shift) & 1023) << 13)
        }
        31 => 0x7f80_0000 | (fraction << 13),
        _ => ((exponent + 112) << 23) | (fraction << 13),
    };
    f32::from_bits(sign | magnitude)
}

// Tensor type identities in DNNI v3 resources.
const FLOAT_MATRIX: [u8; 16] = [
    0x16, 0xff, 0x49, 0x6e, 0xfa, 0x84, 0x6a, 0x4f, 0xd8, 0xf6, 0xcb, 0xce, 0x85, 0x85, 0x6b, 0x3d,
];
// FP16 matrix identity observed in aosumi-rena/rynthv.
const HALF_MATRIX: [u8;16] = [
    0x3a,0xf7,0x90,0xfd,0x2c,0x5b,0xd8,0x40,0x48,0x34,0x48,0x1c,0xf6,0x11,0x34,0x01,
];
const FLOAT_VECTOR: [u8; 16] = [
    0x19, 0xd7, 0x8b, 0x4c, 0x9d, 0x82, 0x95, 0xbe, 0x5d, 0x83, 0x3b, 0x1e, 0x99, 0x97, 0x82, 0x44,
];
const QUANTIZED: [u8; 16] = [
    0xce, 0x8d, 0x62, 0x7e, 0x89, 0x87, 0xe6, 0x38, 0xf9, 0x4d, 0xeb, 0xca, 0xa7, 0x70, 0x46, 0xdc,
];

pub(super) fn is_known(prefix: &[u8]) -> bool {
    prefix.len() >= 16
        && [FLOAT_MATRIX, HALF_MATRIX, FLOAT_VECTOR, QUANTIZED]
            .contains(&prefix[..16].try_into().expect("16-byte prefix"))
}

pub(super) fn parse(bytes: &[u8]) -> Result<TensorLayout> {
    let kind: [u8; 16] = array(bytes, 0)?;
    let payload = &bytes[16..];
    match kind {
        FLOAT_MATRIX | HALF_MATRIX => {
            let rows = u32_at(payload, 0)? as usize;
            let columns = u32_at(payload, 4)? as usize;
            let elements = product(rows, columns)?;
            let stored_bits=if kind==HALF_MATRIX {16} else {32};
            exact_length(payload, sum(8, product(elements, stored_bits as usize/8)?)?)?;
            Ok(TensorLayout {
                storage: if stored_bits==16 {"float16_matrix"} else {"float32_matrix"},
                rows,
                columns,
                elements,
                scales: 0,
                stored_bits,
            })
        }
        FLOAT_VECTOR => {
            let elements = u32_at(payload, 0)? as usize;
            exact_length(payload, sum(4, product(elements, 4)?)?)?;
            Ok(TensorLayout {
                storage: "float32_vector",
                rows: 1,
                columns: elements,
                elements,
                scales: 0,
                stored_bits: 32,
            })
        }
        QUANTIZED => {
            let stored_bits = u32_at(payload, 0)?;
            if ![8, 16].contains(&stored_bits) || u32_at(payload, 8)? != 0 {
                return Err(VoiceError::new("Invalid observed integer matrix header"));
            }
            let scales = u32_at(payload, 12)? as usize;
            let matrix = sum(16, product(scales, 4)?)?;
            let rows = u32_at(payload, matrix)? as usize;
            let columns = u32_at(payload, sum(matrix, 4)?)? as usize;
            if rows != scales {
                return Err(VoiceError::new("Integer matrix row/scale count mismatch"));
            }
            let elements = product(rows, columns)?;
            exact_length(
                payload,
                sum(
                    sum(matrix, 8)?,
                    product(elements, stored_bits as usize / 8)?,
                )?,
            )?;
            for offset in (16..matrix).step_by(4) {
                let scale = f32::from_le_bytes(array(payload, offset)?);
                if !scale.is_finite() || scale < 0.0 {
                    return Err(VoiceError::new("Integer matrix contains an invalid scale"));
                }
            }
            Ok(TensorLayout {
                storage: "integer_matrix_with_row_scales",
                rows,
                columns,
                elements,
                scales,
                stored_bits,
            })
        }
        _ => Err(VoiceError::new("Unknown tensor storage identity")),
    }
}

fn exact_length(bytes: &[u8], expected: usize) -> Result<()> {
    if bytes.len() != expected {
        return Err(VoiceError::new(
            "Tensor storage does not exactly consume its resource",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn half_matrix(rows:u32,columns:u32,words:&[u16])->Vec<u8>{
        let mut out=HALF_MATRIX.to_vec();
        out.extend(rows.to_le_bytes());
        out.extend(columns.to_le_bytes());
        for word in words{out.extend(word.to_le_bytes());}
        out
    }

    #[test]
    fn binary16_conversion_preserves_normals_subnormals_and_sign(){
        for (bits,expected) in [(0x0000,0.0f32),(0x8000,-0.0),(0x3c00,1.0),
            (0xc000,-2.0),(0x0001,2.0f32.powi(-24)),(0x0400,2.0f32.powi(-14)),
            (0x7bff,65504.0)] {
            assert_eq!(half_to_float(bits).to_bits(),expected.to_bits());
        }
        assert!(half_to_float(0x7c00).is_infinite());
        assert!(half_to_float(0x7e00).is_nan());
    }

    #[test]
    fn fp16_matrix_uses_existing_float_inference_and_retains_storage_metadata(){
        let bytes=half_matrix(2,2,&[0x3c00,0x4000,0xc200,0x0001]);
        assert!(is_known(&bytes));
        let tensor=load(&bytes).unwrap();
        assert_eq!(tensor.matrix_shape(),Some((2,2)));
        assert_eq!(tensor.layout().stored_bits,16);
        assert_eq!(tensor.layout().storage,"float16_matrix");
        let TensorStorage::FloatMatrix{values,..}=&tensor else{panic!("expected float matrix")};
        assert_eq!(&**values,&[1.0,2.0,-3.0,2.0f32.powi(-24)]);
        assert!(tensor.dense().is_ok());
    }

    #[test]
    fn malformed_or_nonfinite_half_weights_are_rejected(){
        let mut bytes=half_matrix(1,2,&[0x3c00,0x4000]);
        bytes.pop();
        assert!(load(&bytes).is_err());
        assert!(load(&half_matrix(1,1,&[0x7c00])).is_err());
        assert!(load(&half_matrix(1,1,&[0x7e00])).is_err());
        assert!(parse(&half_matrix(u32::MAX,u32::MAX,&[])).is_err());
        let mut trailing=half_matrix(1,1,&[0x3c00]);
        trailing.push(0);
        assert!(load(&trailing).is_err());
    }
}
