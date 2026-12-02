//! Parallelize independent frames, retaining the reduction order of every dot.

use super::{Affine, FixedInput, Kernel, MatrixError};
use crate::synthesis::{
    execution::{self, Cancellation},
    inference::parallel,
};
use rayon::prelude::*;

const MIN_PARALLEL_MACS: usize = 2 * 1024 * 1024;
const MIN_TASK_MACS: usize = 256 * 1024;

impl Affine {
    pub(super) fn execute_frames(
        &self,
        input: &[f32],
        output: &mut [f32],
        frames: usize,
    ) -> Result<(), MatrixError> {
        // GRU/sample loops call one frame at a time. Keep them free of pool
        // dispatch and per-call TLS cloning; their outer loops check cancellation.
        let kernel = execution::kernel();
        if frames < 8 {
            return self.execute_block(input, output, None, kernel);
        }
        let cancellation = execution::current();
        let macs = self.input_channels().saturating_mul(self.output_channels());
        if frames.saturating_mul(macs) < MIN_PARALLEL_MACS {
            return self.execute_block(input, output, cancellation.as_ref(), kernel);
        }
        if cancellation
            .as_ref()
            .is_some_and(Cancellation::is_cancelled)
        {
            return Err(MatrixError::Cancelled);
        }
        if kernel == Kernel::Precise
            && frames.saturating_mul(macs) >= 16 * 1024 * 1024
            && macs <= 16 * 1024 * 1024
            && crate::synthesis::tuning::active().backend != crate::synthesis::tuning::Backend::Cpu
        {
            // Bound temporary device tensors even for a full-song projection.
            let width = self.input_channels().max(self.output_channels());
            let chunk = (4 * 1024 * 1024 / width).max(1).min(frames);
            let mut complete = true;
            for (x, y) in input
                .chunks(chunk * self.input_channels())
                .zip(output.chunks_mut(chunk * self.output_channels()))
            {
                let success = super::device::run(self, x, y);
                if cancellation
                    .as_ref()
                    .is_some_and(Cancellation::is_cancelled)
                {
                    return Err(MatrixError::Cancelled);
                }
                if !success {
                    complete = false;
                    break;
                }
            }
            if complete {
                return Ok(());
            }
            // Recompute the whole layer on CPU after any failed chunk.
        }
        let pool = parallel::pool().map_err(MatrixError::Parallel)?;
        let grain = frames
            .div_ceil(pool.current_num_threads() * 2)
            .max(MIN_TASK_MACS.div_ceil(macs))
            .next_multiple_of(8)
            .min(frames);
        if pool.current_num_threads() == 1 || grain == frames {
            return self.execute_block(input, output, cancellation.as_ref(), kernel);
        }
        #[cfg(feature = "synth-profile")]
        let work = crate::synthesis::profiling::parallel_work("kernel.affine.blocks");
        pool.install(|| {
            output
                .par_chunks_mut(grain * self.output_channels())
                .enumerate()
                .try_for_each(|(index, target)| {
                    let first = index * grain * self.input_channels();
                    let count = target.len() / self.output_channels() * self.input_channels();
                    #[cfg(feature = "synth-profile")]
                    return work.measure(|| {
                        self.execute_block(
                            &input[first..first + count],
                            target,
                            cancellation.as_ref(),
                            kernel,
                        )
                    });
                    #[cfg(not(feature = "synth-profile"))]
                    self.execute_block(
                        &input[first..first + count],
                        target,
                        cancellation.as_ref(),
                        kernel,
                    )
                })
        })
    }

    fn execute_block(
        &self,
        input: &[f32],
        output: &mut [f32],
        cancellation: Option<&Cancellation>,
        kernel: Kernel,
    ) -> Result<(), MatrixError> {
        #[cfg(target_arch = "x86_64")]
        let (input, output) = {
            let frames = input.len() / self.input_channels();
            let mut done = 0;
            if frames >= 8
                && self.output_channels() >= 8
                && !(kernel == Kernel::NativeFixed && self.matrix.quantization().is_some())
                && self.matrix.float_row(0).is_some()
                && std::arch::is_x86_feature_detected!("avx2")
            {
                let mut packed = vec![[0.0; 8]; self.input_channels()];
                while done + 8 <= frames {
                    if cancellation.is_some_and(Cancellation::is_cancelled) {
                        return Err(MatrixError::Cancelled);
                    }
                    unsafe {
                        super::lanes::eight(
                            self,
                            &input[done * self.input_channels()..],
                            &mut output[done * self.output_channels()..],
                            &mut packed,
                        )
                    };
                    done += 8;
                }
            }
            (
                &input[done * self.input_channels()..],
                &mut output[done * self.output_channels()..],
            )
        };
        let mut scratch = FixedInput::default();
        for (input, output) in input
            .chunks_exact(self.input_channels())
            .zip(output.chunks_exact_mut(self.output_channels()))
        {
            if cancellation.is_some_and(Cancellation::is_cancelled) {
                return Err(MatrixError::Cancelled);
            }
            let fixed = self.fixed(input, kernel, &mut scratch);
            for (channel, target) in output.iter_mut().enumerate() {
                let mut value = self.dot(channel, input, fixed, 0.0);
                // Bias remains after the dot product, matching the scalar path.
                if let Some(bias) = &self.bias {
                    value += bias[channel];
                }
                *target = value;
            }
        }
        Ok(())
    }
}
