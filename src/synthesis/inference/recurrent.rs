//! Stateful reset-after GRU with prepared gate biases and reusable frame buffers.

#[path = "recurrent/tanh.rs"]
mod tanh;

use std::{fmt, sync::{Arc, OnceLock}};
use crate::synthesis::{execution, tuning};

use super::{
    InferenceError,
    activation::ActivationOperator,
    affine::{Affine, device},
    matrix::{DenseMatrix, MatrixError, check_length},
    quantized::Kernel,
};

pub const GRU_TYPE_ID: [u8; 16] = [
    0x06, 0xcb, 0x32, 0xfa, 0x71, 0xcd, 0x89, 0x69, 0x0b, 0x18, 0xa3, 0x8d, 0x38, 0xd7, 0xaa, 0x5d,
];

#[derive(Debug)]
pub enum RecurrentError {
    Matrix(MatrixError),
    Activation(InferenceError),
}

impl fmt::Display for RecurrentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Matrix(error) => error.fmt(f),
            Self::Activation(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for RecurrentError {}

impl From<MatrixError> for RecurrentError {
    fn from(error: MatrixError) -> Self {
        Self::Matrix(error)
    }
}

impl From<InferenceError> for RecurrentError {
    fn from(error: InferenceError) -> Self {
        Self::Activation(error)
    }
}

/// Immutable, shareable GRU weights. Runtime state belongs to each render stream.
#[derive(Clone)]
pub struct Gru {
    // Input reset, input update, input candidate; then recurrent reset,
    // recurrent update, recurrent candidate, exactly as stored in the tree.
    layers: [Affine; 6],
    input_gates: Arc<OnceLock<Affine>>,
}

/// A resumable frame-boundary state, including reusable execution buffers.
/// Cloning provides an independent checkpoint; immutable weights stay in Gru.
#[derive(Clone)]
pub struct GruState {
    hidden: Vec<f32>,
    reset: Vec<f32>,
    update: Vec<f32>,
    candidate: Vec<f32>,
    scratch: Vec<f32>,
}

impl GruState {
    pub fn hidden(&self) -> &[f32] {
        &self.hidden
    }

    pub fn reset(&mut self) {
        self.hidden.fill(0.0);
        self.reset.fill(0.0);
        self.update.fill(0.0);
        self.candidate.fill(0.0);
        self.scratch.fill(0.0);
    }

    pub fn restore_hidden(&mut self, hidden: &[f32]) -> Result<(), MatrixError> {
        check_length("GRU checkpoint", self.hidden.len(), hidden.len())?;
        self.reset();
        self.hidden.copy_from_slice(hidden);
        Ok(())
    }
}

impl Gru {
    /// Six affine pairs in serialized order: children (0,1), (2,3), ... (10,11).
    /// Every pair must include its bias. Gate biases 0+3 and 1+4 are merged
    /// once before execution.
    pub fn new(serialized_layers: [Affine; 6]) -> Result<Self, MatrixError> {
        let inputs = serialized_layers[0].input_channels();
        let hidden = serialized_layers[0].output_channels();
        for (index, layer) in serialized_layers.iter().enumerate() {
            if layer.output_channels() != hidden
                || layer.input_channels() != if index < 3 { inputs } else { hidden }
                || layer.bias().is_none()
            {
                return Err(MatrixError::InvalidShape);
            }
        }
        let merge = |first: usize, second: usize| -> Arc<[f32]> {
            serialized_layers[first]
                .bias()
                .expect("bias shapes validated")
                .iter()
                .zip(
                    serialized_layers[second]
                        .bias()
                        .expect("bias shapes validated"),
                )
                .map(|(left, right)| left + right)
                .collect()
        };
        let reset_bias = merge(0, 3);
        let update_bias = merge(1, 4);
        let [
            input_reset,
            input_update,
            input_candidate,
            hidden_reset,
            hidden_update,
            hidden_candidate,
        ] = serialized_layers;
        Ok(Self {
            layers: [
                Affine::new(input_reset.matrix().clone(), Some(reset_bias))?,
                Affine::new(input_update.matrix().clone(), Some(update_bias))?,
                input_candidate,
                Affine::new(hidden_reset.matrix().clone(), None)?,
                Affine::new(hidden_update.matrix().clone(), None)?,
                hidden_candidate,
            ],
            input_gates: Arc::new(OnceLock::new()),
        })
    }

    pub fn input_channels(&self) -> usize {
        self.layers[0].input_channels()
    }

    pub fn output_channels(&self) -> usize {
        self.layers[0].output_channels()
    }

    pub fn new_state(&self) -> GruState {
        let hidden = self.output_channels();
        GruState {
            hidden: vec![0.0; hidden],
            reset: vec![0.0; hidden],
            update: vec![0.0; hidden],
            candidate: vec![0.0; hidden],
            scratch: vec![0.0; hidden],
        }
    }

    /// Consume one frame without allocating. The new hidden state is the output.
    pub fn step(&self, input: &[f32], state: &mut GruState) -> Result<(), RecurrentError> {
        check_length("GRU input", self.input_channels(), input.len())?;
        self.check_state(state)?;
        self.step_validated(input, state)
    }

    /// Consume a contiguous, frame-major chunk, retaining the final hidden state
    /// for the next chunk. All shapes are checked before any state/output change.
    pub fn execute_sequence(
        &self,
        input: &[f32],
        output: &mut [f32],
        frames: usize,
        state: &mut GruState,
    ) -> Result<(), RecurrentError> {
        #[cfg(feature = "synth-profile")]
        let _profile = crate::synthesis::profiling::span("op.gru.sequence");
        let inputs = frames
            .checked_mul(self.input_channels())
            .ok_or(MatrixError::InvalidShape)?;
        let outputs = frames
            .checked_mul(self.output_channels())
            .ok_or(MatrixError::InvalidShape)?;
        check_length("GRU sequence input", inputs, input.len())?;
        check_length("GRU sequence output", outputs, output.len())?;
        self.check_state(state)?;
        if let Some(result) = self.try_full_device(input,frames,state)? {
            if execution::current().as_ref().is_some_and(execution::Cancellation::is_cancelled) {
                return Err(MatrixError::Cancelled.into());
            }
            state.restore_hidden(&result[(frames-1)*self.output_channels()..])?;
            output.copy_from_slice(&result);
            return Ok(());
        }
        // If full recurrence is unavailable, independent reset/update input projections are sent to
        // GPU. Candidate accumulation and all recurrent gates retain their
        // original CPU order. Do not mutate hidden state until all device
        // batches have succeeded and passed parity checks.
        let gates = self.try_device_gates(input, frames)?;
        let cancellation = execution::current();
        let width = self.output_channels().checked_mul(2).ok_or(MatrixError::InvalidShape)?;
        for (frame, (input, output)) in input
            .chunks_exact(self.input_channels())
            .zip(output.chunks_exact_mut(self.output_channels())).enumerate()
        {
            if frame.is_multiple_of(32) && cancellation.as_ref().is_some_and(execution::Cancellation::is_cancelled) {
                return Err(MatrixError::Cancelled.into());
            }
            if let Some(gates) = &gates {
                self.step_with_gates(input, state, Some(&gates[frame * width..(frame+1) * width]))?;
            } else {
                self.step_validated(input, state)?;
            }
            output.copy_from_slice(&state.hidden);
        }
        Ok(())
    }

    /// Try a complete reset-after recurrence. Nothing mutates the caller's
    /// checkpoint until the entire returned sequence passes the CPU checks.
    pub(super) fn try_full_device(&self, input: &[f32], frames: usize, state: &GruState)
        -> Result<Option<Vec<f32>>, RecurrentError> {
        let inputs = self.input_channels();
        let hidden = self.output_channels();
        if frames < 16 || execution::kernel()!=Kernel::Precise || execution::reference_dsp()
            || tuning::active().backend==tuning::Backend::Cpu
            || frames.saturating_mul(hidden).saturating_mul(inputs.saturating_add(hidden)).saturating_mul(3)<16*1024*1024 {
            return Ok(None);
        }
        let output_len=frames.checked_mul(hidden).ok_or(MatrixError::InvalidShape)?;
        let payload_len=input.len().saturating_add(hidden).saturating_add(
            hidden.saturating_mul(inputs.saturating_add(hidden)).saturating_mul(3))
            .saturating_add(hidden.saturating_mul(6));
        if payload_len>8*1024*1024 || output_len>4*1024*1024 { return Ok(None); }
        let cancellation=execution::current();
        let check=|| if cancellation.as_ref().is_some_and(execution::Cancellation::is_cancelled) {
            Err(MatrixError::Cancelled)
        } else { Ok(()) };
        check()?;
        let payload=self.full_device_payload(input,state,payload_len)?;
        let mut result=vec![0.0;output_len];
        let success=device::run_special(4,[frames as u64,inputs as u64,hidden as u64,0,0,0,0,0],&payload,&mut result);
        check()?;
        if !success || !self.validate_full_device(input,frames,state,&result)? { return Ok(None); }
        Ok(Some(result))
    }

    fn full_device_payload(&self,input:&[f32],state:&GruState,capacity:usize)->Result<Vec<f32>,MatrixError>{
        let hidden=self.output_channels();
        let mut payload=Vec::new();
        payload.try_reserve_exact(capacity).map_err(|_|MatrixError::InvalidShape)?;
        payload.extend_from_slice(input);
        payload.extend_from_slice(state.hidden());
        for layer in &self.layers {
            for row in 0..hidden { payload.extend(layer.matrix().row(row)); }
        }
        for layer in &self.layers {
            if let Some(bias)=layer.bias() {payload.extend_from_slice(bias);}
            else {payload.resize(payload.len()+hidden,0.0);}
        }
        Ok(payload)
    }

    fn validate_full_device(&self,input:&[f32],frames:usize,state:&GruState,result:&[f32])->Result<bool,RecurrentError>{
        let hidden=self.output_channels();
        let inputs=self.input_channels();
        if result.len()!=frames*hidden || result.iter().any(|x|!x.is_finite()) {return Ok(false);}
        let mut probe=state.clone();
        // Verify continuous prefixes at the beginning, middle and tail.
        // Reconstruct the preceding hidden state from the returned sequence
        // for late probes, and never overwrite the real render state here.
        for start in [0,frames/2,frames.saturating_sub(8)] {
            if start==0 {probe.restore_hidden(state.hidden())?;}
            else {probe.restore_hidden(&result[(start-1)*hidden..start*hidden])?;}
            for i in start..(start+8).min(frames) {
                self.step_validated(&input[i*inputs..(i+1)*inputs],&mut probe)?;
                if probe.hidden().iter().zip(&result[i*hidden..(i+1)*hidden]).any(|(&a,&b)|
                    !a.is_finite() || (a-b).abs()>2e-4+2e-4*a.abs()) {return Ok(false);}
            }
        }
        Ok(true)
    }

    pub(super) fn gate_projection(&self) -> Result<&Affine, MatrixError> {
        if let Some(op) = self.input_gates.get() { return Ok(op); }
        let inputs = self.input_channels();
        let hidden = self.output_channels();
        let rows = hidden.checked_mul(2).ok_or(MatrixError::InvalidShape)?;
        let count = inputs.checked_mul(rows).ok_or(MatrixError::InvalidShape)?;
        let mut weights = Vec::new();
        weights.try_reserve_exact(count).map_err(|_| MatrixError::InvalidShape)?;
        let mut bias = Vec::new();
        bias.try_reserve_exact(rows).map_err(|_| MatrixError::InvalidShape)?;
        for layer in &self.layers[..2] {
            for row in 0..hidden {
                weights.extend(layer.matrix().row(row));
            }
            bias.extend_from_slice(layer.bias().expect("prepared input gate bias"));
        }
        let projection = Affine::new(DenseMatrix::from_float(rows, inputs, weights.into())?, Some(bias.into()))?;
        let _ = self.input_gates.set(projection);
        Ok(self.input_gates.get().expect("initialized GRU gate projection"))
    }

    /// Caller validates the complete input shape before requesting a batch.
    pub(super) fn try_device_gates(&self, input: &[f32], frames: usize) -> Result<Option<Vec<f32>>, MatrixError> {
        if frames < 8 || execution::kernel() != Kernel::Precise || execution::reference_dsp()
            || tuning::active().backend == tuning::Backend::Cpu {
            return Ok(None);
        }
        let inputs = self.input_channels();
        let hidden = self.output_channels();
        let width = hidden.checked_mul(2).ok_or(MatrixError::InvalidShape)?;
        let macs = width.checked_mul(inputs).ok_or(MatrixError::InvalidShape)?;
        let length = frames.checked_mul(width).ok_or(MatrixError::InvalidShape)?;
        if macs > 8*1024*1024 || length > 4*1024*1024
            || frames.saturating_mul(macs) < 16*1024*1024 {
            return Ok(None);
        }
        let cancellation = execution::current();
        let check = || if cancellation.as_ref().is_some_and(execution::Cancellation::is_cancelled) {
            Err(MatrixError::Cancelled)
        } else { Ok(()) };
        check()?;
        let projection = self.gate_projection()?;
        let chunk = (4*1024*1024 / inputs.max(width)).max(1).min(frames);
        let mut result = vec![0.0; length];
        let mut expected = vec![0.0; hidden];
        for first in (0..frames).step_by(chunk) {
            check()?;
            let count = chunk.min(frames-first);
            let x = &input[first*inputs..(first+count)*inputs];
            let y = &mut result[first*width..(first+count)*width];
            let success = device::run(projection, x, y);
            check()?;
            if !success { return Ok(None); }
            // Compare against both original gate operators, not only the
            // decoded fused matrix (especially for compact INT8 weights).
            for local in [0, count/2, count-1] {
                let row = &x[local*inputs..(local+1)*inputs];
                for gate in 0..2 {
                    self.layers[gate].execute(row, &mut expected)?;
                    let offset = local*width + gate*hidden;
                    if expected.iter().zip(&y[offset..offset+hidden]).any(|(&a,&b)|
                        !a.is_finite() || !b.is_finite() || (a-b).abs() > 2e-4 + 2e-4*a.abs()) {
                        return Ok(None);
                    }
                }
            }
        }
        Ok(Some(result))
    }

    /// Advance with one chronological row of a validated device projection.
    /// The absent projection follows the existing diagnostic/CPU dispatch.
    pub(super) fn step_projected(&self, input: &[f32], state: &mut GruState, gates: Option<&[f32]>) -> Result<(), RecurrentError> {
        if let Some(gates) = gates {
            check_length("GRU input", self.input_channels(), input.len())?;
            self.check_state(state)?;
            self.step_with_gates(input, state, Some(gates))
        } else {
            self.step(input, state)
        }
    }

    fn check_state(&self, state: &GruState) -> Result<(), MatrixError> {
        check_length(
            "GRU hidden state",
            self.output_channels(),
            state.hidden.len(),
        )
    }

    fn step_validated(&self, input: &[f32], state: &mut GruState) -> Result<(), RecurrentError> {
        if crate::synthesis::execution::kernel() == super::quantized::Kernel::NativeFixed {
            // TrainSV2 uses ordinary floating-point torch GRU weights, not
            // MatrixParameter.linear's fixed-point contract for these gates.
            return crate::synthesis::execution::with_kernel(super::quantized::Kernel::Precise, || self.step_validated(input, state));
        }
        self.step_with_gates(input, state, None)
    }

    fn step_with_gates(&self, input: &[f32], state: &mut GruState, gates: Option<&[f32]>) -> Result<(), RecurrentError> {
        let hidden = self.output_channels();
        if let Some(gates) = gates {
            check_length("GRU projected gates", hidden*2, gates.len())?;
            state.scratch.copy_from_slice(&gates[..hidden]);
        } else {
            self.layers[0].execute(input, &mut state.scratch)?;
        }
        self.layers[3].execute_accumulate(&state.hidden, &mut state.scratch)?;
        sigmoid(&state.scratch, &mut state.reset)?;

        if let Some(gates) = gates {
            state.scratch.copy_from_slice(&gates[hidden..]);
        } else {
            self.layers[1].execute(input, &mut state.scratch)?;
        }
        self.layers[4].execute_accumulate(&state.hidden, &mut state.scratch)?;
        sigmoid(&state.scratch, &mut state.update)?;

        // Reset is applied AFTER the recurrent candidate affine, including its
        // bias, not to h before the matrix multiply.
        self.layers[5].execute(&state.hidden, &mut state.candidate)?;
        for (candidate, reset) in state.candidate.iter_mut().zip(&state.reset) {
            *candidate *= reset;
        }
        self.layers[2].execute_accumulate(input, &mut state.candidate)?;
        tanh::apply(&state.candidate, &mut state.scratch);

        for ((hidden, update), candidate) in state
            .hidden
            .iter_mut()
            .zip(&state.update)
            .zip(&state.scratch)
        {
            // Keep this multiply, subtraction, multiply, add sequence for stable rounding.
            *hidden *= update;
            let remaining = 1.0 - update;
            let contribution = candidate * remaining;
            *hidden += contribution;
        }
        Ok(())
    }
}

fn sigmoid(input: &[f32], output: &mut [f32]) -> Result<(), InferenceError> {
    #[cfg(target_arch = "x86_64")]
    {
        ActivationOperator::Sigmoid.execute_baseline(input, output)
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        ActivationOperator::Sigmoid.execute_reference(input, output)
    }
}


#[cfg(test)]
mod gate_projection_tests {
    use super::*;

    #[test]
    fn full_sequence_payload_has_reset_after_gate_order_and_validation() {
        let (inputs,hidden,frames)=(3,4,21);
        let layers=std::array::from_fn(|gate|{
            let cols=if gate<3 {inputs}else{hidden};
            let weights=vec![(gate+1) as f32*0.01;hidden*cols];
            Affine::new(DenseMatrix::from_float(hidden,cols,weights.into()).unwrap(),
                Some(vec![(gate+1) as f32*0.02;hidden].into())).unwrap()
        });
        let gru=Gru::new(layers).unwrap();
        let input=vec![0.1;frames*inputs];
        let mut state=gru.new_state();
        state.restore_hidden(&vec![0.2;hidden]).unwrap();
        let payload=gru.full_device_payload(&input,&state,0).unwrap();
        let weights=frames*inputs+hidden;
        let bias=weights+3*hidden*(inputs+hidden);
        assert_eq!(payload.len(),bias+6*hidden);
        assert_eq!(&payload[weights..weights+hidden*inputs],&vec![0.01;hidden*inputs]);
        assert_eq!(&payload[bias..bias+hidden],&vec![0.02_f32+0.08;hidden]);
        assert_eq!(&payload[bias+3*hidden..bias+5*hidden],&vec![0.0;2*hidden]);
        let mut copy=state.clone();
        let mut output=vec![0.0;frames*hidden];
        for (x,y) in input.chunks_exact(inputs).zip(output.chunks_exact_mut(hidden)){
            gru.step(x,&mut copy).unwrap();
            y.copy_from_slice(copy.hidden());
        }
        assert!(gru.validate_full_device(&input,frames,&state,&output).unwrap());
        output[(frames-1)*hidden]=100.0;
        assert!(!gru.validate_full_device(&input,frames,&state,&output).unwrap());
        assert_eq!(state.hidden(),&vec![0.2;hidden]);
    }

    #[test]
    fn fused_input_gates_preserve_recurrence_with_nonzero_checkpoint() {
        for compact in [false, true] {
            let (inputs, hidden, frames) = (7, 11, 23);
            let layers = std::array::from_fn(|gate| {
                let cols = if gate < 3 { inputs } else { hidden };
                let matrix = if compact {
                    let weights: Vec<u8> = (0..hidden*cols).map(|i| ((i*37+gate*19)%251) as u8).collect();
                    DenseMatrix::from_quantized(hidden, cols, 8, 7, &vec![0.08;hidden], &weights).unwrap()
                } else {
                    let weights: Vec<f32> = (0..hidden*cols).map(|i| ((i+gate*13) as f32*0.37).sin()*0.08).collect();
                    DenseMatrix::from_float(hidden, cols, weights.into()).unwrap()
                };
                let bias: Vec<f32> = (0..hidden).map(|i| (i+gate) as f32*0.003 - 0.02).collect();
                Affine::new(matrix, Some(bias.into())).unwrap()
            });
            let gru = Gru::new(layers).unwrap();
            let input: Vec<f32> = (0..frames*inputs).map(|i| (i as f32*0.11).sin()).collect();
            let mut baseline = gru.new_state();
            baseline.restore_hidden(&vec![0.13;hidden]).unwrap();
            let mut projected_state = baseline.clone();
            let affine = gru.gate_projection().unwrap();
            let clone = gru.clone();
            assert!(std::ptr::eq(affine, clone.gate_projection().unwrap()));
            for first in (0..frames).step_by(5) {
                let count = 5.min(frames-first);
                let x = &input[first*inputs..(first+count)*inputs];
                let mut gates = vec![0.0; count*hidden*2];
                affine.execute_batch(x, &mut gates, count).unwrap();
                for (row, gate) in x.chunks_exact(inputs).zip(gates.chunks_exact(hidden*2)) {
                    gru.step(row, &mut baseline).unwrap();
                    gru.step_with_gates(row, &mut projected_state, Some(gate)).unwrap();
                    assert!(baseline.hidden().iter().zip(projected_state.hidden()).all(|(a,b)| (a-b).abs()<1e-5),
                        "compact={compact}");
                }
            }
        }
    }
}
