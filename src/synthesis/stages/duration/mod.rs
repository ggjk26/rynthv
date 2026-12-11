//! Explicit-phone duration prediction and seeded duration sampling.
//!
//! A zero seed uses the deterministic scalar head. Other records use the
//! noise-conditioned head while retaining the same context and timing rules.

mod attention;
pub(crate) mod context;
mod controls;
pub(crate) mod encoding;
pub mod frontend;
mod heads;
mod sampling;

use crate::synthesis::voice::{
    DURATION_ROOT_TYPE_ID, DurationConfiguration, PreparedModule, PreparedTree, Result, VoiceError,
};

use serde::Serialize;

pub use frontend::{DurationNote, DurationRecord, ExplicitPhone, PhoneDuration, PhoneFeatures};

pub struct DurationStage<'a> {
    tree: &'a PreparedTree,
    children: [usize; 14],
    configuration: DurationConfiguration,
    identity_bias: Vec<f32>,
}

/// Model outputs before the frontend redistributes frames within each record.
#[derive(Clone, Debug, Serialize)]
pub struct DurationPrediction {
    pub phones: Vec<PhoneFeatures>,
    pub scalars: Vec<f32>,
    /// Discrete head index / (bins - 1). The timbre
    /// record consumer uses this as an impulse value; zero suppresses writeback.
    pub impulse_values: Vec<f64>,
    /// Softmax-weighted index / (bins - 1), used by timbre
    /// to place that impulse within the phoneme's frames.
    pub impulse_positions: Vec<f32>,
    pub default_impulse_values: Vec<f64>,
    pub default_impulse_positions: Vec<f32>,
}

#[derive(Clone, Debug, Serialize)]
pub struct DurationResult {
    pub durations: Vec<PhoneDuration>,
    pub default_durations: Vec<PhoneDuration>,
    pub supports_timing: bool,
    pub supports_strength: bool,
    pub prediction: DurationPrediction,
}

impl DurationResult {
    pub(crate) fn new(
        records: &[DurationRecord],
        mut prediction: DurationPrediction,
        default_durations: Vec<PhoneDuration>,
        durations: Vec<PhoneDuration>,
    ) -> Result<Self> {
        controls::apply_impulses(records, &mut prediction)?;
        Ok(Self {
            durations,
            default_durations,
            supports_timing: true,
            supports_strength: true,
            prediction,
        })
    }
}

impl<'a> DurationStage<'a> {
    /// `identity` is the 64-bit bank/session model condition, not a random
    /// synthesis seed.
    pub fn prepare(tree: &'a PreparedTree, identity: u64) -> Result<Self> {
        #[cfg(feature = "synth-profile")]
        let _profile = crate::synthesis::profiling::span("duration.prepare");
        let (configuration, children, width) = Self::validate_structure(tree)?;
        // Expand only the actual caller-supplied identity.
        let identity_bits: Vec<f32> = (0..64)
            .map(|index| ((identity >> (63 - index)) & 1) as f32)
            .collect();
        let identity_bias = tree.execute_node(children[6], &identity_bits)?;
        if identity_bias.len() != width || identity_bias.iter().any(|v| !v.is_finite()) {
            return Err(VoiceError::new(
                "Duration identity projection returned invalid conditioning",
            ));
        }
        Ok(Self { tree, children, configuration, identity_bias })
    }

    /// Validate the same structural contract in catalog diagnostics and
    /// actual inference, without executing a fabricated identity.
    pub fn validate(tree: &PreparedTree) -> Result<()> {
        Self::validate_structure(tree).map(|_| ())
    }

    fn validate_structure(tree: &PreparedTree) -> Result<(DurationConfiguration, [usize; 14], usize)> {
        let root = tree.node(tree.root_index())?;
        if root.type_id != DURATION_ROOT_TYPE_ID {
            return Err(VoiceError::new(
                "The supplied tree is not the local duration model",
            ));
        }
        let children: [usize; 14] = root.children.as_slice().try_into().map_err(|_| {
            VoiceError::new("Duration model requires its fourteen observed children")
        })?;
        let configuration = DurationConfiguration::parse(&tree.resource_bytes(tree.root_index())?)?;
        let PreparedModule::Affine(input) = &tree.node(children[5])?.module else {
            return Err(VoiceError::new("Duration input projection is not prepared"));
        };
        let constant_width = tree
            .tensor(children[1])?
            .vector()
            .ok_or_else(|| VoiceError::new("Duration fixed conditioning is not a float vector"))?
            .len();
        configuration.validate_input_projection(
            input.output_features,
            input.input_features,
            constant_width,
        )?;
        // The native encoder always uses paired sinusoidal features.
        for width in [configuration.duration_encoding_width, configuration.pitch_encoding_width] {
            if width < 2 || !width.is_multiple_of(2) {
                return Err(VoiceError::new("Duration sinusoidal widths must be positive and even"));
            }
        }
        // Exercise the very same embedding shape reader used in inference.
        // No real phoneme or voice condition is needed for the shape check.
        let mut scratch = Vec::new();
        for (child, width) in [
            (2, configuration.language_embedding_width),
            (3, configuration.phone_embedding_width),
            (4, configuration.position_embedding_width),
        ] {
            scratch.clear();
            encoding::embedding(tree, children[child], 0, usize::from(width), &mut scratch)?;
        }
        frontend::prepare_explicit(tree, &[])?;
        let node = tree.node(children[0])?;
        for &normalizer in &node.children[2..] {
            if tree.range_normalizer(normalizer)?.channels() != 1 {
                return Err(VoiceError::new("SV2 duration normalizer requires one channel"));
            }
        }
        Ok((configuration, children, input.output_features))
    }

    pub fn predict_explicit(
        &self,
        records: &[DurationRecord],
        phrase_start_seconds: f64,
    ) -> Result<DurationResult> {
        let phones = frontend::prepare_explicit(self.tree, records)?;
        let prediction = self.predict(phones)?;
        let allocation = frontend::postprocess(
            self.tree,
            records,
            &prediction.scalars,
            phrase_start_seconds,
        )?;
        DurationResult::new(
            records,
            prediction,
            allocation.default_durations,
            allocation.durations,
        )
    }

    /// Each record has an independent duration seed; zero selects its default
    /// prediction. Seeds remain attached to records with no phonemes as well.
    pub fn predict_explicit_seeded(
        &self,
        records: &[DurationRecord],
        seeds: &[u32],
        phrase_start_seconds: f64,
    ) -> Result<DurationResult> {
        if records.len() != seeds.len() {
            return Err(VoiceError::new(
                "Duration seed count differs from the explicit record count",
            ));
        }
        let phones = frontend::prepare_explicit(self.tree, records)?;
        let prediction = self.predict_with_seeds(phones, Some(seeds))?;
        let allocation = frontend::postprocess(
            self.tree,
            records,
            &prediction.scalars,
            phrase_start_seconds,
        )?;
        DurationResult::new(
            records,
            prediction,
            allocation.default_durations,
            allocation.durations,
        )
    }

    /// Execute real explicit-phone conditions on the default, non-retake path.
    pub fn predict(&self, phones: Vec<PhoneFeatures>) -> Result<DurationPrediction> {
        self.predict_with_seeds(phones, None)
    }

    fn predict_with_seeds(
        &self,
        phones: Vec<PhoneFeatures>,
        seeds: Option<&[u32]>,
    ) -> Result<DurationPrediction> {
        if phones.is_empty() {
            return Ok(DurationPrediction {
                phones,
                scalars: Vec::new(),
                impulse_values: Vec::new(),
                impulse_positions: Vec::new(),
                default_impulse_values: Vec::new(),
                default_impulse_positions: Vec::new(),
            });
        }
        let features = encoding::encode(self.tree, &self.children, self.configuration, &phones)?;
        let width = self.identity_bias.len();
        let mut encoded = self.tree.execute_node(self.children[5], &features)?;
        if encoded.len() != phones.len() * width {
            return Err(VoiceError::new("Duration projection frame count changed"));
        }
        for frame in encoded.chunks_exact_mut(width) {
            for (value, bias) in frame.iter_mut().zip(&self.identity_bias) {
                *value += bias;
            }
        }
        for node in &self.tree.node(self.children[7])?.children {
            encoded = context::encode(self.tree, *node, &encoded, width)?;
        }
        let scalars =
            sampling::predict(self.tree, &self.children, &encoded, width, &phones, seeds)?;
        if scalars.len() != phones.len() || scalars.iter().any(|v| !v.is_finite()) {
            return Err(VoiceError::new(
                "Duration prediction is not one finite scalar per phone",
            ));
        }
        // Project the scalar back into context space before both heads.
        let mut head_input = self.tree.execute_node(self.children[11], &scalars)?;
        if head_input.len() != encoded.len() {
            return Err(VoiceError::new(
                "Duration scalar projection width differs from context",
            ));
        }
        for (value, context) in head_input.iter_mut().zip(encoded) {
            *value += context;
        }
        let boundary = self.tree.execute_node(self.children[12], &head_input)?;
        let transition = self.tree.execute_node(self.children[13], &head_input)?;
        let impulse_values = heads::maximum_index(
            &boundary,
            self.configuration.unassigned_words[1] as usize,
            phones.len(),
        )?;
        let impulse_positions = heads::expected_index(
            &transition,
            self.configuration.unassigned_words[2] as usize,
            phones.len(),
        )?;
        Ok(DurationPrediction {
            phones,
            scalars,
            default_impulse_values: impulse_values.clone(),
            default_impulse_positions: impulse_positions.clone(),
            impulse_values,
            impulse_positions,
        })
    }
}
