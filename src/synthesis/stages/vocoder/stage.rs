//! Voice-specific vocoder programs over shared prepared model weights.

use crate::synthesis::tuning::Calibration;
use crate::synthesis::{
    inference::Sequence,
    voice::{PreparedModule, PreparedTree, Result, VoiceError},
};

use super::{
    condition::VocoderCondition,
    configuration::{Configuration, Modules},
    excitation::ExcitationFrame,
    output::FrameMetadata,
    sampling::PositionalGru,
    stream_parameters::ParameterStream,
    voice_control::{SpectralControl, VoiceControl},
};

#[derive(Clone)]
pub struct VocoderStage<'a> {
    pub(super) calibration: Calibration,
    pub(super) binary_voicing_condition: bool,
    pub(crate) tree: &'a PreparedTree,
    pub(crate) config: Configuration,
    pub(crate) modules: Modules,
    pub(crate) condition: VocoderCondition,
    pub(crate) positional: Option<PositionalGru>,
}

/// Independently materialized neural outputs used by the signal processors.
/// These are not PCM and do not bypass the learned frequency responses.
pub struct VocoderParameters {
    pub normalized: Sequence,
    pub spectra: [Sequence; 3],
    pub harmonic_parameters: Sequence,
    pub excitation: Vec<ExcitationFrame>,
    pub metadata: Vec<FrameMetadata>,
    pub(crate) voice_controls: Vec<SpectralControl>,
}

impl<'a> VocoderStage<'a> {
    /// Apply the process calibration and the voice family's conditioning contract.
    pub fn calibrated(mut self, family: crate::synthesis::voice::VoiceFamily) -> Self {
        self.calibration = Calibration::for_family(family);
        self.binary_voicing_condition = family != crate::synthesis::voice::VoiceFamily::Sv2;
        self
    }

    pub fn prepare(tree: &'a PreparedTree) -> Result<Self> {
        #[cfg(feature = "synth-profile")]
        let _profile = crate::synthesis::profiling::span("vocoder.prepare");
        let root = tree.root_index();
        let config = Configuration::parse(&tree.payload(root)?)?;
        let modules = Modules::prepare(tree, root, config)?;
        let mut condition = VocoderCondition::prepare(tree, modules.conditions)?;
        if config.bands != 8 || modules.input_projection.is_none() {
            return Err(VoiceError::new("Unsupported vocoder source variant"));
        }
        let main = match &tree.node(modules.conditioned_network)?.module {
            PreparedModule::Conditional(config) => *config,
            _ => {
                return Err(VoiceError::new(
                    "Vocoder main network must be a prepared conditional stack",
                ));
            }
        };
        let positional = modules
            .recurrent_sampler
            .map(|sampler| PositionalGru::prepare(tree, sampler))
            .transpose()?;
        // SV1 executes its [72, 256, 0] main network
        // directly. SV2's additional positional child supplies the real 192
        // condition channels. A missing child must never become zero padding.
        let condition_channels = match &positional {
            None => 0,
            Some(positional) if positional.output_channels() == 192 => 192,
            Some(_) => {
                return Err(VoiceError::new(
                    "Unsupported vocoder positional condition width",
                ));
            }
        };
        if main.input_channels != 72
            || main.output_channels != 256
            || main.condition_channels != condition_channels
            || condition.frame_samples != 240
        {
            return Err(VoiceError::new("Unexpected vocoder condition dimensions"));
        }
        // Both supplied TrainSV versions select MinMax for the 13-child
        // NHV graph and RangeNormalizer for the positional SV2 graph.
        condition.legacy_minmax = positional.is_none();
        Ok(Self {
            calibration: Default::default(),
            binary_voicing_condition: positional.is_none(),
            tree,
            config,
            modules,
            condition,
            positional,
        })
    }

    /// Strict structural compatibility for an explicitly selected alternate
    /// vocoder. This is not a guarantee of acoustic training-distribution match.
    pub(crate) fn validate_override(original:&'a PreparedTree,replacement:&'a PreparedTree)->Result<()>{
        let old=Self::prepare(original)?;
        let new=Self::prepare(replacement)?;
        let old_root=original.node(original.root_index())?;
        let new_root=replacement.node(replacement.root_index())?;
        let old_condition=original.node(old.modules.conditions)?;
        let new_condition=replacement.node(new.modules.conditions)?;
        if old_root.type_id!=new_root.type_id
            || old.config.bands!=new.config.bands
            || old.positional.is_some()!=new.positional.is_some()
            || old.condition.sample_rate!=new.condition.sample_rate
            || old.condition.frame_seconds.to_bits()!=new.condition.frame_seconds.to_bits()
            || old.condition.frame_samples!=new.condition.frame_samples
            || old.condition.force_voiced!=new.condition.force_voiced
            || old.condition.legacy_minmax!=new.condition.legacy_minmax
            || old_condition.type_id!=new_condition.type_id
            || original.payload(old.modules.conditions)?.as_ref()!=replacement.payload(new.modules.conditions)?.as_ref()
        {
            return Err(VoiceError::new("External vocoder does not match the original conditioning contract"));
        }
        // Validate the DSP/filterbank/parameter stream too, not just the root.
        new.into_stream()?;
        Ok(())
    }

    pub fn parameters(
        &self,
        physical: &Sequence,
        controls: Option<&Sequence>,
        voice_controls: Option<&[VoiceControl]>,
    ) -> Result<VocoderParameters> {
        ParameterStream::new(self.clone())?.process(physical, controls, voice_controls, true)
    }
}
