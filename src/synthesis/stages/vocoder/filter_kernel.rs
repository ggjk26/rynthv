//! Stateful CPU spectral filter.
//!
//! The network predicts liftered real cepstra, not FFT magnitudes. Each frame
//! becomes a complex exponential response applied to a centered Hann window.
//! Window history, the overlap buffer and partial output frames survive calls.

use std::{collections::VecDeque, f32::consts::TAU};

use super::{
    fourier::{fft, multiply, try_device_fft},
    voice_control::{Component, SpectralControl, SpectralControlFilter},
};
use crate::synthesis::{
    execution::checkpoint,
    inference::Sequence,
    voice::{Result, VoiceError},
};

#[derive(Debug)]
pub struct DynamicFilter {
    frame_samples: usize,
    reference: bool,
    independent_spectra: bool,
    window_frames: usize,
    fft_size: usize,
    parameter_channels: Option<usize>,
    window: Vec<f32>,
    roots: Vec<[f32; 2]>,
    spectrum: Vec<[f32; 2]>,
    response: Vec<[f32; 2]>,
    cached_response: Vec<[f32; 2]>,
    cached_response_valid: bool,
    overlap: Vec<f32>,
    output_taper: Vec<f32>,
    excitation: VecDeque<Vec<f32>>,
    parameters: VecDeque<Vec<f32>>,
    controls: VecDeque<SpectralControl>,
    last_parameters: Vec<f32>,
    last_control: Option<SpectralControl>,
    control_filter: SpectralControlFilter,
    output_partial: Vec<f32>,
    output_position: i64,
    accepted_frames: usize,
    emitted_frames: usize,
    finished: bool,
}

impl DynamicFilter {
    pub(crate) fn new(
        frame_samples: usize,
        window_samples: usize,
        fft_size: usize,
        sample_rate: u32,
        component: Component,
    ) -> Result<Self> {
        if frame_samples == 0
            || frame_samples
                .checked_mul(2)
                .is_none_or(|hop| !window_samples.is_multiple_of(hop))
            || window_samples == 0
            || !fft_size.is_power_of_two()
            || window_samples
                .checked_add(32)
                .is_none_or(|minimum| fft_size < minimum)
            || fft_size > i32::MAX as usize
        {
            return Err(VoiceError::new("Invalid vocoder dynamic filter dimensions"));
        }
        let window_frames = window_samples / frame_samples;
        let normalization: f32 = (0..window_samples)
            .step_by(frame_samples)
            .map(|sample| (1.0 - (sample as f32 / window_samples as f32 * TAU).cos()) * 0.5)
            .sum();
        let window = (0..window_samples)
            .map(|sample| {
                ((1.0 - (sample as f32 / window_samples as f32 * TAU).cos()) * 0.5) / normalization
            })
            .collect();
        let roots = (0..fft_size / 2)
            .map(|sample| {
                let angle = -std::f64::consts::TAU * sample as f64 / fft_size as f64;
                let (sin, cos) = angle.sin_cos();
                [cos as f32, sin as f32]
            })
            .collect();
        Ok(Self {
            frame_samples,
            reference: crate::synthesis::execution::reference_dsp(),
            // Capture the render's quality policy once, including GPU
            // staging. Precise inference must not mix source rounding
            // noise into the exponentiated learned cepstral response.
            independent_spectra: crate::synthesis::execution::kernel()
                == crate::synthesis::inference::quantized::Kernel::Precise,
            window_frames,
            fft_size,
            parameter_channels: None,
            window,
            roots,
            spectrum: vec![[0.0; 2]; fft_size],
            response: vec![[0.0; 2]; fft_size / 2 + 1],
            cached_response: Vec::new(),
            cached_response_valid: false,
            overlap: vec![0.0; fft_size],
            output_taper: (0..fft_size).map(|sample| {
                if sample < 16 {
                    (sample + 1) as f32 / 16.0
                } else if sample >= fft_size - 16 {
                    (fft_size - sample - 1) as f32 / 16.0
                } else {
                    1.0
                }
            }).collect(),
            excitation: (0..window_frames / 2)
                .map(|_| vec![0.0; frame_samples])
                .collect(),
            parameters: VecDeque::new(),
            controls: VecDeque::new(),
            last_parameters: Vec::new(),
            last_control: None,
            control_filter: SpectralControlFilter::new(component, sample_rate, fft_size),
            output_partial: Vec::with_capacity(frame_samples),
            output_position: -(fft_size as i64 / 2),
            accepted_frames: 0,
            emitted_frames: 0,
            finished: false,
        })
    }

    /// Input parameters and excitation must have the same frame count. The
    /// final call flushes precisely the accepted sample count, never a tail.
    pub(crate) fn process(
        &mut self,
        parameters: &Sequence,
        excitation: &Sequence,
        controls: &[SpectralControl],
        final_batch: bool,
    ) -> Result<Sequence> {
        self.validate(parameters, excitation)?;
        if controls.len() != parameters.frames {
            return Err(VoiceError::new(
                "Vocoder filter voice controls do not align",
            ));
        }
        let accepted_frames = self
            .accepted_frames
            .checked_add(parameters.frames)
            .ok_or_else(|| VoiceError::new("Vocoder filter frame count overflows"))?;
        self.controls.extend(controls.iter().copied());
        self.parameter_channels = Some(parameters.channels);
        self.accepted_frames = accepted_frames;
        self.parameters.extend(
            parameters
                .values
                .chunks_exact(parameters.channels)
                .map(<[f32]>::to_vec),
        );
        self.excitation.extend(
            excitation
                .values
                .chunks_exact(self.frame_samples)
                .map(<[f32]>::to_vec),
        );
        let mut output = Vec::new();
        if final_batch {
            while self.emitted_frames < self.accepted_frames {
                while self.excitation.len() < self.window_frames {
                    self.excitation.push_back(vec![0.0; self.frame_samples]);
                }
                let available=self.ready_windows().min(self.accepted_frames-self.emitted_frames);
                let batch=self.device_window_count(available);
                if batch>=16 {self.process_windows(batch,&mut output)?;}
                else {self.process_window(&mut output)?;}
            }
        } else {
            while self.excitation.len() >= self.window_frames && !self.parameters.is_empty() {
                let batch=self.device_window_count(self.ready_windows());
                if batch>=16 {self.process_windows(batch,&mut output)?;}
                else {self.process_window(&mut output)?;}
            }
        }
        self.finished = final_batch;
        Sequence::from_values(self.frame_samples, output)
    }

    fn validate(&self, parameters: &Sequence, excitation: &Sequence) -> Result<()> {
        parameters.validate()?;
        excitation.validate()?;
        if self.finished {
            return Err(VoiceError::new(
                "Vocoder filter received input after its final batch",
            ));
        }
        if parameters.frames != excitation.frames || excitation.channels != self.frame_samples {
            return Err(VoiceError::new(
                "Vocoder filter input frame dimensions differ",
            ));
        }
        if parameters.channels < 2
            || !parameters.channels.is_multiple_of(2)
            || parameters.channels > self.fft_size
            || self
                .parameter_channels
                .is_some_and(|channels| channels != parameters.channels)
        {
            return Err(VoiceError::new(
                "Vocoder cepstrum width must be stable, even and no larger than the FFT",
            ));
        }
        if parameters
            .values
            .iter()
            .chain(&excitation.values)
            .any(|sample| !sample.is_finite())
        {
            return Err(VoiceError::new(
                "Vocoder filter input contains non-finite samples",
            ));
        }
        Ok(())
    }

    fn ready_windows(&self)->usize {
        self.excitation.len().checked_sub(self.window_frames).map_or(0,|n|n+1).min(self.parameters.len())
    }

    fn device_window_count(&self, available:usize)->usize{
        if self.reference || crate::synthesis::execution::reference_dsp()
            || crate::synthesis::tuning::active().backend!=crate::synthesis::tuning::Backend::Cuda {
            return 0;
        }
        available.min(128).min(1024*1024/self.fft_size)
    }

    fn process_windows(&mut self,count:usize,output:&mut Vec<f32>)->Result<()>{
        // Stage spectral windows in their original order; phase/control
        // history advances here, while overlap-add remains sequential.
        let mut forward=self.forward_windows(count)?;
        let forward_ok=try_device_fft(&mut forward,self.fft_size,&self.roots,false)?;
        let mut spectra=Vec::with_capacity(count*self.fft_size);
        let mut active=Vec::with_capacity(count);
        for row in 0..count{
            let input=forward_ok.then(|| &forward[row*self.fft_size..(row+1)*self.fft_size]);
            active.push(self.prepare_window(input)?);
            spectra.extend_from_slice(&self.spectrum);
        }
        let transformed=if active.iter().filter(|&&a|a).count()>=16{
            try_device_fft(&mut spectra,self.fft_size,&self.roots,true)?
        }else{false};
        for (row,active) in spectra.chunks_exact_mut(self.fft_size).zip(active){
            checkpoint()?;
            if active && !transformed && row.iter().any(|v|v[0]!=0.0||v[1]!=0.0){
                fft(row,&self.roots,true);
            }
            self.spectrum.copy_from_slice(row);
            self.emit_window(active,output)?;
        }
        Ok(())
    }

    /// Prepare exact packed/independent forward input before consuming
    /// any state. Separate response FFTs still use the existing coefficient
    /// cache, avoiding needless repeated transforms when coefficients hold.
    fn forward_windows(&self,count:usize)->Result<Vec<[f32;2]>>{
        let mut result=vec![[0.0;2];count*self.fft_size];
        let padding=(self.fft_size-self.window.len())/2;
        for (index, spectrum) in result.chunks_exact_mut(self.fft_size).enumerate(){
            checkpoint()?;
            let parameters=&self.parameters[index];
            let excitation=self.excitation.iter().skip(index).take(self.window_frames);
            let excitation_peak=excitation.clone().zip(self.window.chunks_exact(self.frame_samples))
                .flat_map(|(frame,window)| frame.iter().zip(window).map(|(&sample,&weight)|(sample*weight).abs()))
                .fold(0.0_f32,f32::max);
            let cepstrum_peak=parameters.iter().enumerate().map(|(i,&coefficient)|{
                let order=i.min(parameters.len()-i);
                coefficient.abs()*(10.0/(order+1) as f32)
            }).fold(0.0_f32,f32::max);
            if !self.reference && !self.independent_spectra
                && !separate_spectral_inputs(excitation_peak,cepstrum_peak) && !parameters.is_empty(){
                let half=parameters.len()/2;
                for (i,&coefficient) in parameters[..=half].iter().enumerate(){
                    spectrum[i][1]=coefficient*10.0/(i+1) as f32;
                }
                for (i,&coefficient) in parameters[half+1..].iter().enumerate(){
                    spectrum[self.fft_size-half+1+i][1]=coefficient*10.0/(half-i) as f32;
                }
            }
            for (frame,row) in excitation.enumerate(){
                for (sample,&value) in row.iter().enumerate(){
                    let i=frame*self.frame_samples+sample;
                    spectrum[padding+i][0]=value*self.window[i];
                }
            }
        }
        Ok(result)
    }

    fn process_window(&mut self,output:&mut Vec<f32>)->Result<()>{
        let active=self.prepare_window(None)?;
        if active && self.spectrum.iter().any(|v|v[0]!=0.0||v[1]!=0.0){
            fft(&mut self.spectrum,&self.roots,true);
        }
        self.emit_window(active,output)
    }

    fn prepare_window(&mut self,forward:Option<&[[f32;2]]>)->Result<bool>{
        checkpoint()?;
        // Pack the real excitation and real cepstrum into one complex FFT.
        self.spectrum.fill([0.0; 2]);
        let has_parameters = if let Some(parameters) = self.parameters.pop_front() {
            // The independent cepstrum response depends only on these
            // exact coefficients, never on excitation or automation.
            if self.cached_response_valid && !same_coefficients(&self.last_parameters, &parameters) {
                self.cached_response_valid = false;
            }
            self.last_parameters = parameters;
            true
        } else { false };
        // A final overlap window can still contain the previous excitation
        // frame even after the parameter queue is exhausted. Hold the last
        // learned filter instead of mixing an unfiltered identity response
        // into that audible tail.
        if let Some(control) = self.controls.pop_front() {
            self.last_control = Some(control);
        }
        // Filtering an all-zero analysis window cannot create energy.
        // Avoid both FFTs and spectral exponentiation, but still emit and
        // shift any existing overlap and consume the aligned control rows.
        let active = self.excitation.iter().take(self.window_frames)
            .zip(self.window.chunks_exact(self.frame_samples))
            .any(|(frame, window)| frame.iter().zip(window)
                .any(|(&sample, &weight)| sample != 0.0 && weight != 0.0));
        if active && (!self.reference || has_parameters) {
            let parameters = &self.last_parameters;
            // Packed FFT separation loses precision when one real input is
            // much quieter than the other. Keep the fast path for comparable
            // scales and use independent transforms for imbalanced windows.
            let excitation_peak = self.excitation.iter().take(self.window_frames)
                .zip(self.window.chunks_exact(self.frame_samples))
                .flat_map(|(frame, window)| frame.iter().zip(window)
                    .map(|(&sample, &weight)| (sample * weight).abs()))
                .fold(0.0_f32, f32::max);
            let cepstrum_peak = parameters.iter().enumerate().map(|(i, &coefficient)| {
                let order = i.min(parameters.len() - i);
                coefficient.abs() * (10.0 / (order + 1) as f32)
            }).fold(0.0_f32, f32::max);
            let separate_fft = self.reference || self.independent_spectra
                || separate_spectral_inputs(excitation_peak, cepstrum_peak);
            let reuse_response = separate_fft && !self.reference && self.cached_response_valid;
            if !reuse_response && !parameters.is_empty() {
                let half = parameters.len() / 2;
                for (sample, &coefficient) in parameters[..=half].iter().enumerate() {
                    if self.reference {
                        self.spectrum[sample][0] = coefficient * (10.0 / (sample + 1) as f32);
                    } else if separate_fft {
                        self.spectrum[sample][0] = coefficient * 10.0 / (sample + 1) as f32;
                    } else {
                        self.spectrum[sample][1] = coefficient * 10.0 / (sample + 1) as f32;
                    }
                }
                for (sample, &coefficient) in parameters[half + 1..].iter().enumerate() {
                    let index = self.fft_size - half + 1 + sample;
                    if self.reference {
                        self.spectrum[index][0] = coefficient * (10.0 / (half - sample) as f32);
                    } else if separate_fft {
                        self.spectrum[index][0] = coefficient * 10.0 / (half - sample) as f32;
                    } else {
                        self.spectrum[index][1] = coefficient * 10.0 / (half - sample) as f32;
                    }
                }
            }
            // A separate real cepstrum transform avoids cross-talk from
            // the packed FFT when the excitation is small relative to the
            // filter coefficients, as in the independent reference.
            if separate_fft {
                if reuse_response {
                    self.response.copy_from_slice(&self.cached_response);
                } else {
                    fft(&mut self.spectrum, &self.roots, false);
                    for (response, &[real, imag]) in self.response.iter_mut().zip(&self.spectrum) {
                        let (sin, cos) = imag.sin_cos();
                        let amplitude = real.exp();
                        *response = [amplitude * cos, amplitude * sin];
                    }
                    // Cache only the learned response, before per-frame
                    // tension, formant or loudness modifies the scratch.
                    // A packed transform depends on both inputs and must
                    // never populate this independent-response cache.
                    if !self.reference && self.response.iter().flatten().all(|x| x.is_finite()) {
                        self.cached_response.clone_from(&self.response);
                        self.cached_response_valid = true;
                    }
                }
                self.spectrum.fill([0.0; 2]);
            }
            if let Some(forward)=forward {
                self.spectrum.copy_from_slice(forward);
            } else {
                let padding = (self.fft_size - self.window.len()) / 2;
                for (frame, excitation) in self.excitation.iter().take(self.window_frames).enumerate() {
                    for (sample, &value) in excitation.iter().enumerate() {
                        let index = frame * self.frame_samples + sample;
                        self.spectrum[padding + index][0] = value * self.window[index];
                    }
                }
                fft(&mut self.spectrum, &self.roots, false);
            }
            let nyquist = self.fft_size / 2;
            let wrap = self.fft_size - 1;
            // Split by conjugate symmetry while the negative frequencies still
            // contain the original packed spectrum.
            for bin in 0..=nyquist {
                if separate_fft { break; }
                let [real, imag] = self.spectrum[bin];
                let [mirror_real, mirror_imag] = self.spectrum[(self.fft_size - bin) & wrap];
                self.spectrum[bin] = [
                    0.5 * real + 0.5 * mirror_real,
                    0.5 * imag - 0.5 * mirror_imag,
                ];
                let amplitude = (0.5 * imag + 0.5 * mirror_imag).exp();
                let (sin, cos) = (0.5 * mirror_real - 0.5 * real).sin_cos();
                self.response[bin] = [amplitude * cos, amplitude * sin];
            }
            if let Some(control) = self.last_control {
                self.control_filter.apply(&mut self.response, control)?;
            }
            for bin in 0..=nyquist {
                let filtered = multiply(self.spectrum[bin], self.response[bin]);
                self.spectrum[bin] = filtered;
                if bin > 0 && bin < nyquist {
                    self.spectrum[self.fft_size - bin] = [filtered[0], -filtered[1]];
                }
            }
        }
        self.excitation.pop_front();
        Ok(active && (!self.reference || has_parameters))
    }

    fn emit_window(&mut self,active:bool,output:&mut Vec<f32>)->Result<()>{
        if active{
            for ((accumulated, value), &taper) in
                self.overlap.iter_mut().zip(&self.spectrum).zip(&self.output_taper)
            {
                *accumulated += value[0] / self.fft_size as f32 * taper;
                if !accumulated.is_finite() {
                    return Err(VoiceError::new(
                        "Vocoder dynamic filtering produced a non-finite sample",
                    ));
                }
            }
        }
        for (sample, &value) in self.overlap[..self.frame_samples].iter().enumerate() {
            if self.output_position + sample as i64 >= 0
                && self.emitted_frames < self.accepted_frames
            {
                self.output_partial.push(value);
                if self.output_partial.len() == self.frame_samples {
                    output.extend_from_slice(&self.output_partial);
                    self.output_partial.clear();
                    self.emitted_frames += 1;
                }
            }
        }
        self.output_position += self.frame_samples as i64;
        self.overlap.copy_within(self.frame_samples.., 0);
        self.overlap[self.fft_size - self.frame_samples..].fill(0.0);
        Ok(())
    }
}

fn same_coefficients(a: &[f32], b: &[f32]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.to_bits() == b.to_bits())
}

/// Select by individual analysis window, independently of batch boundaries.
fn separate_spectral_inputs(excitation_peak: f32, cepstrum_peak: f32) -> bool {
    let largest = excitation_peak.max(cepstrum_peak);
    let smallest = excitation_peak.min(cepstrum_peak);
    largest > 0.0 && smallest < largest / 256.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synthesis::stages::vocoder::VoiceControl;

    #[test]
    fn staged_inverse_windows_preserve_original_cpu_overlap_and_tail(){
        let hop=240;
        let frames=37;
        let params=Sequence::from_values(4,(0..frames*4).map(|i| (i as f32*0.03).sin()*0.02).collect()).unwrap();
        let source=Sequence::from_values(hop,(0..frames*hop).map(|i| if (12*hop..17*hop).contains(&i){0.0}else{(i as f32*0.03).sin()*0.1}).collect()).unwrap();
        let controls=vec![SpectralControl{voice:VoiceControl::default(),f0_hz:220.0,shape:1.0};frames];
        let mut baseline=DynamicFilter::new(hop,hop*2,1024,48_000,Component::Primary).unwrap();
        let expected=baseline.process(&params,&source,&controls,true).unwrap();
        let mut staged=DynamicFilter::new(hop,hop*2,1024,48_000,Component::Primary).unwrap();
        staged.parameter_channels=Some(params.channels);
        staged.accepted_frames=frames;
        staged.parameters.extend(params.values.chunks_exact(params.channels).map(<[f32]>::to_vec));
        staged.excitation.extend(source.values.chunks_exact(hop).map(<[f32]>::to_vec));
        staged.controls.extend(controls.iter().copied());
        let mut actual=Vec::new();
        // Exercise the precomputed forward path with the exact CPU FFT
        // on CI even without CUDA, then use the same sequential emission.
        let mut forward=staged.forward_windows(17).unwrap();
        for row in forward.chunks_exact_mut(staged.fft_size){fft(row,&staged.roots,false);}
        for row in forward.chunks_exact(staged.fft_size){
            let active=staged.prepare_window(Some(row)).unwrap();
            if active && staged.spectrum.iter().any(|v|v[0]!=0.0||v[1]!=0.0){
                fft(&mut staged.spectrum,&staged.roots,true);
            }
            staged.emit_window(active,&mut actual).unwrap();
        }
        staged.process_windows(17,&mut actual).unwrap();
        while staged.emitted_frames<staged.accepted_frames{
            while staged.excitation.len()<staged.window_frames{staged.excitation.push_back(vec![0.0;hop]);}
            staged.process_window(&mut actual).unwrap();
        }
        assert_eq!(actual,expected.values);
        assert_eq!(actual.len(),frames*hop);
    }

    #[test]
    fn independent_response_cache_survives_automation_but_not_coefficient_changes() {
        let hop = 240;
        let mut cached = DynamicFilter::new(hop, hop * 2, 1024, 48_000, Component::Primary).unwrap();
        let mut uncached = DynamicFilter::new(hop, hop * 2, 1024, 48_000, Component::Primary).unwrap();
        let mut original_response = Vec::new();
        for (i, gain) in [1.0, 0.5, 0.25, 1.0, 0.8, 0.3].into_iter().enumerate() {
            let coefficient = if i == 5 { 3.0_f32.ln() } else { 2.0_f32.ln() } / 10.0;
            let params = Sequence::from_values(2, vec![coefficient, 0.0]).unwrap();
            let source = Sequence::from_values(hop, vec![1e-9; hop]).unwrap();
            let controls = [SpectralControl {
                voice: VoiceControl { primary_gain: gain, ..VoiceControl::default() },
                f0_hz: 220.0, shape: 1.0,
            }];
            uncached.cached_response_valid = false;
            let a = cached.process(&params, &source, &controls, false).unwrap();
            let b = uncached.process(&params, &source, &controls, false).unwrap();
            assert_eq!(a.values, b.values);
            assert!(cached.cached_response_valid);
            if i == 0 {
                original_response = cached.cached_response.clone();
            } else if i < 5 {
                assert_eq!(cached.cached_response, original_response);
            } else {
                assert_ne!(cached.cached_response, original_response);
            }
        }
        let params = Sequence::zeros(0, 2).unwrap();
        let source = Sequence::zeros(0, hop).unwrap();
        uncached.cached_response_valid = false;
        assert_eq!(cached.process(&params, &source, &[], true).unwrap().values,
            uncached.process(&params, &source, &[], true).unwrap().values);
        assert!(!same_coefficients(&[0.0], &[-0.0]));
    }

    #[test]
    fn quality_response_does_not_depend_on_excitation_amplitude() {
        use crate::synthesis::{execution, inference::quantized::Kernel};
        let hop = 240;
        let params = Sequence::from_values(4, vec![0.11, -0.17, 0.04, 0.09]).unwrap();
        let control = [SpectralControl {
            voice: VoiceControl::default(), f0_hz: 220.0, shape: 1.0,
        }];
        let render = |gain: f32| {
            let mut filter = execution::with_kernel(Kernel::Precise, ||
                DynamicFilter::new(hop, hop * 2, 1024, 48_000, Component::Primary)
            ).unwrap();
            assert!(filter.independent_spectra);
            let source = Sequence::from_values(hop, (0..hop)
                .map(|i| (i as f32 * 0.13).sin() * gain).collect()).unwrap();
            let _ = filter.process(&params, &source, &control, false).unwrap();
            filter.response
        };
        assert_eq!(render(0.1), render(1.0));
        let fast = execution::with_kernel(Kernel::Fixed14, ||
            DynamicFilter::new(hop, hop * 2, 1024, 48_000, Component::Primary)
        ).unwrap();
        assert!(!fast.independent_spectra);
    }

    #[test]
    fn highly_imbalanced_fft_inputs_use_separate_transforms() {
        assert!(separate_spectral_inputs(1e-9, 0.5));
        assert!(separate_spectral_inputs(0.5, 1e-9));
        assert!(separate_spectral_inputs(0.5, 0.0));
        assert!(!separate_spectral_inputs(0.1, 0.2));
    }

    #[test]
    fn quiet_spectral_tail_preserves_gain_and_stream_alignment() {
        let hop = 240;
        let frames = 8;
        let params = Sequence::from_values(2, [2.0_f32.ln() / 10.0, 0.0].repeat(frames)).unwrap();
        let source = Sequence::from_values(hop, vec![1e-9; frames * hop]).unwrap();
        let controls = vec![SpectralControl {
            voice: VoiceControl::default(), f0_hz: 220.0, shape: 1.0,
        }; frames];
        let mut whole = DynamicFilter::new(hop, hop * 2, 1024, 48_000, Component::Primary).unwrap();
        let expected = whole.process(&params, &source, &controls, true).unwrap();
        assert_eq!(expected.frames, frames);
        for &value in &expected.values {
            assert!((value - 2e-9).abs() < 2e-13, "{value}");
        }
        let mut split = DynamicFilter::new(hop, hop * 2, 1024, 48_000, Component::Primary).unwrap();
        let mut actual = Vec::new();
        for i in 0..frames {
            actual.extend(split.process(
                &params.slice_frames(i..i+1).unwrap(), &source.slice_frames(i..i+1).unwrap(),
                &controls[i..i+1], false,
            ).unwrap().values);
        }
        actual.extend(split.process(&Sequence::zeros(0, 2).unwrap(),
            &Sequence::zeros(0, hop).unwrap(), &[], true).unwrap().values);
        assert_eq!(actual, expected.values);
    }

    #[test]
    fn silent_windows_are_exactly_silent_and_do_not_drop_frames() {
        let hop = 240;
        let frames = 8;
        let mut filter = DynamicFilter::new(hop, hop * 2, 1024, 48_000, Component::Primary).unwrap();
        let params = Sequence::from_values(4, [0.11, -0.17, 0.04, 0.09].repeat(frames)).unwrap();
        let excitation = Sequence::zeros(frames, hop).unwrap();
        let controls = vec![SpectralControl {
            voice: VoiceControl { primary_gain: 0.8, formant_ratio: 1.1, ..VoiceControl::default() },
            f0_hz: 220.0, shape: 1.0,
        }; frames];
        let output = filter.process(&params, &excitation, &controls, true).unwrap();
        assert_eq!(output.frames, frames);
        assert!(output.values.iter().all(|&x| x == 0.0));
    }

    #[test]
    fn automated_gender_is_identical_across_stream_partitions() {
        let hop=240;
        let frames=24;
        let params=Sequence::from_values(4,(0..frames).flat_map(|i|{
            [0.06+(i as f32)*0.001,-0.12,0.05,0.02]
        }).collect()).unwrap();
        let excitation=Sequence::from_values(hop,(0..frames*hop).map(|i|{
            if (8*hop..12*hop).contains(&i){0.0}else{
                0.1*(TAU*220.0*i as f32/48000.0).sin()
            }
        }).collect()).unwrap();
        let controls:Vec<_>=(0..frames).map(|i|SpectralControl{
            voice:VoiceControl{formant_ratio:((i as f32/(frames-1) as f32-0.5)*1.0).exp(),..VoiceControl::default()},
            f0_hz:220.0,shape:1.0
        }).collect();
        for component in [Component::Primary,Component::Secondary]{
            let mut whole=DynamicFilter::new(hop,hop*2,1024,48000,component).unwrap();
            let expected=whole.process(&params,&excitation,&controls,true).unwrap();
            for size in [1,3,7,13]{
                let mut split=DynamicFilter::new(hop,hop*2,1024,48000,component).unwrap();
                let mut actual=Vec::new();
                for start in (0..frames).step_by(size){
                    let end=(start+size).min(frames);
                    actual.extend(split.process(&params.slice_frames(start..end).unwrap(),&excitation.slice_frames(start..end).unwrap(),&controls[start..end],false).unwrap().values);
                }
                actual.extend(split.process(&Sequence::zeros(0,4).unwrap(),&Sequence::zeros(0,hop).unwrap(),&[],true).unwrap().values);
                assert_eq!(actual,expected.values,"chunk size {size}");
                assert!(actual.iter().all(|v|v.is_finite()));
            }
        }
    }

    #[test]
    fn final_overlap_retains_last_learned_filter_and_controls() {
        let hop = 240;
        let frames = 4;
        let mut filter = DynamicFilter::new(hop, hop * 2, 1024, 48_000, Component::Primary).unwrap();
        let params = Sequence::from_values(2, [2.0_f32.ln() / 10.0, 0.0].repeat(frames)).unwrap();
        let excitation = Sequence::from_values(hop, vec![0.1; frames * hop]).unwrap();
        let controls = vec![SpectralControl {
            voice: VoiceControl { primary_gain: 0.75, ..VoiceControl::default() },
            f0_hz: 220.0,
            shape: 1.0,
        }; frames];
        let whole = filter.process(&params, &excitation, &controls, true).unwrap();
        assert_eq!(whole.frames, frames);
        for &value in &whole.values {
            assert!((value - 0.15).abs() < 2e-5, "{value}");
        }
        let mut split = DynamicFilter::new(hop, hop * 2, 1024, 48_000, Component::Primary).unwrap();
        let mut actual = split.process(
            &params, &excitation, &controls, false,
        ).unwrap().values;
        actual.extend(split.process(
            &Sequence::zeros(0, 2).unwrap(), &Sequence::zeros(0, hop).unwrap(),
            &[], true,
        ).unwrap().values);
        assert_eq!(actual, whole.values);
    }
}

#[cfg(test)]
mod reference_tests {
    use super::*;
    use crate::synthesis::stages::vocoder::VoiceControl;

    #[test]
    fn reference_uses_only_the_input_analysis_windows() {
        let hop = 240;
        let mut filter = crate::synthesis::execution::with_native_fixedpoint(|| DynamicFilter::new(hop, hop * 2, 1024, 48_000, Component::Primary)).unwrap();
        let params = Sequence::zeros(3, 2).unwrap();
        let source = Sequence::from_values(hop, vec![0.1; 3*hop]).unwrap();
        let controls = vec![SpectralControl { voice: VoiceControl::default(), f0_hz: 220.0, shape: 1.0 }; 3];
        let output = filter.process(&params, &source, &controls, true).unwrap();
        assert_eq!(output.frames, 3);
        for (i, &value) in output.values.iter().enumerate() {
            let weight = if i < 2*hop { 1.0 } else { filter.window[hop+i-2*hop] };
            assert!((value - 0.1*weight).abs() < 2e-5, "{i}: {value}");
        }
        let mut split = crate::synthesis::execution::with_native_fixedpoint(|| DynamicFilter::new(hop, hop * 2, 1024, 48_000, Component::Primary)).unwrap();
        let mut actual = Vec::new();
        for i in 0..3 {
            actual.extend(split.process(&params.slice_frames(i..i+1).unwrap(), &source.slice_frames(i..i+1).unwrap(), &controls[i..i+1], false).unwrap().values);
        }
        actual.extend(split.process(&Sequence::zeros(0,2).unwrap(), &Sequence::zeros(0,hop).unwrap(), &[], true).unwrap().values);
        assert_eq!(actual, output.values);
    }
}
