//! Prepared dense weights for CPU execution.

use std::{fmt, sync::Arc};

/// Structural errors are reported before an operator writes its output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MatrixError {
    InvalidShape,
    InvalidLength {
        buffer: &'static str,
        expected: usize,
        actual: usize,
    },
    UnsupportedBits(u32),
    InvalidScale,
    Parallel(String),
    Cancelled,
}

impl fmt::Display for MatrixError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidShape => f.write_str("Dense matrix dimensions are empty or overflow"),
            Self::InvalidLength {
                buffer,
                expected,
                actual,
            } => write!(
                f,
                "Invalid {buffer} length: expected {expected}, got {actual}"
            ),
            Self::UnsupportedBits(bits) => {
                write!(f, "Unsupported integer matrix precision: {bits}")
            }
            Self::InvalidScale => {
                f.write_str("Integer matrix scale must be finite and nonnegative")
            }
            Self::Parallel(message) => f.write_str(message),
            Self::Cancelled => f.write_str("合成任务已由更新的编辑替代。"),
        }
    }
}

impl std::error::Error for MatrixError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Quantization {
    pub bits: u32,
    /// The signed fixed-point input exponent used by integer execution paths.
    /// It does not enter the dense float weight conversion.
    pub input_exponent: i32,
}

/// The prepared representation is row-major: output channel, then input channel.
/// Clones share immutable weights; execution performs no decoding or allocation.
#[derive(Clone)]
pub struct DenseMatrix {
    rows: usize,
    columns: usize,
    weights: Weights,
    quantization: Option<Quantization>,
    // Keep original 16-bit codes for the opt-in native arithmetic path.
    native_i16: Option<(Arc<[i16]>, Arc<[f32]>)>,
}

#[derive(Clone)]
enum Weights {
    Float(Arc<[f32]>),
    I8 {
        values: Arc<[i8]>,
        scales: Arc<[f32]>,
    },
}

impl DenseMatrix {
    /// Float matrix resources are already row-major.
    pub fn from_float(
        rows: usize,
        columns: usize,
        values: Arc<[f32]>,
    ) -> Result<Self, MatrixError> {
        check_length("float weights", elements(rows, columns)?, values.len())?;
        Ok(Self {
            rows,
            columns,
            weights: Weights::Float(values),
            quantization: None,
            native_i16: None,
        })
    }

    /// Integer resources are column-major, unlike float resources.
    ///
    /// The dense float path first computes scale / 2^(bits-1),
    /// then multiplies the signed stored integer. This conversion is cached
    /// once; it is not an emulation of an integer dot-product backend.
    pub fn from_quantized(
        rows: usize,
        columns: usize,
        bits: u32,
        input_exponent: i32,
        scales: &[f32],
        values: &[u8],
    ) -> Result<Self, MatrixError> {
        let count = elements(rows, columns)?;
        let (bytes, divisor) = match bits {
            8 => (1, 1.0 / 128.0),
            16 => (2, 1.0 / 32768.0),
            _ => return Err(MatrixError::UnsupportedBits(bits)),
        };
        let expected = count.checked_mul(bytes).ok_or(MatrixError::InvalidShape)?;
        check_length("integer weights", expected, values.len())?;
        check_length("row scales", rows, scales.len())?;
        if scales
            .iter()
            .any(|scale| !scale.is_finite() || *scale < 0.0)
        {
            return Err(MatrixError::InvalidScale);
        }
        let mut native_i16 = None;
        let weights = if bits == 8 {
            let mut packed = vec![0_i8; count];
            for output in 0..rows {
                for input in 0..columns {
                    packed[output * columns + input] = values[input * rows + output] as i8;
                }
            }
            Weights::I8 {
                values: packed.into(),
                scales: scales.iter().map(|scale| scale * divisor).collect(),
            }
        } else {
            let mut decoded = vec![0.0; count];
            let mut codes = vec![0_i16; count];
            for (output, &scale) in scales.iter().enumerate() {
                let factor = scale * divisor;
                for input in 0..columns {
                    let index = (input * rows + output) * bytes;
                    let signed = i16::from_le_bytes([values[index], values[index + 1]]);
                    codes[output * columns + input] = signed;
                    decoded[output * columns + input] = f32::from(signed) * factor;
                }
            }
            native_i16 = Some((codes.into(), scales.to_vec().into()));
            Weights::Float(decoded.into())
        };
        Ok(Self {
            rows,
            columns,
            weights,
            native_i16,
            quantization: Some(Quantization {
                bits,
                input_exponent,
            }),
        })
    }

    pub fn rows(&self) -> usize {
        self.rows
    }

    pub fn columns(&self) -> usize {
        self.columns
    }

    pub fn quantization(&self) -> Option<Quantization> {
        self.quantization
    }

    pub(super) fn compact(&self, output: usize) -> Option<(&[i8], f32)> {
        let Weights::I8 { values, scales } = &self.weights else {
            return None;
        };
        let start = output * self.columns;
        Some((&values[start..start + self.columns], scales[output]))
    }

    pub(super) fn native_i16_row(&self, output: usize) -> Option<(&[i16], f32)> {
        let (codes, scales) = self.native_i16.as_ref()?;
        let start = output * self.columns;
        Some((&codes[start..start + self.columns], scales[output]))
    }

    pub(super) fn float_weights(&self) -> Option<&[f32]> {
        match &self.weights {
            Weights::Float(values) => Some(values),
            Weights::I8 { .. } => None,
        }
    }

    pub(super) fn float_row(&self, output: usize) -> Option<&[f32]> {
        let Weights::Float(values) = &self.weights else {
            return None;
        };
        let start = output * self.columns;
        Some(&values[start..start + self.columns])
    }

    pub(super) fn row(&self, output: usize) -> impl Iterator<Item = f32> + '_ {
        let float = self.float_row(output);
        let compact = self.compact(output);
        (0..self.columns).map(move |i| match float {
            Some(values) => values[i],
            None => {
                let (weights, scale) = compact.expect("matrix row storage");
                f32::from(weights[i]) * scale
            }
        })
    }
}

pub(super) fn check_length(
    buffer: &'static str,
    expected: usize,
    actual: usize,
) -> Result<(), MatrixError> {
    if actual != expected {
        return Err(MatrixError::InvalidLength {
            buffer,
            expected,
            actual,
        });
    }
    Ok(())
}

fn elements(rows: usize, columns: usize) -> Result<usize, MatrixError> {
    if rows == 0 || columns == 0 {
        return Err(MatrixError::InvalidShape);
    }
    rows.checked_mul(columns).ok_or(MatrixError::InvalidShape)
}
