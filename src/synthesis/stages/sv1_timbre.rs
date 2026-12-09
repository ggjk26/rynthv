//! Shared DDS acoustic model with distinct SV1 and SV2-compatible adapters.

mod decoder;
mod frontend;
mod noise;
mod pitch;
mod prepared;
mod queue;
mod records;
mod sampling;
mod stream;
mod styles;

use std::sync::Arc;

pub use prepared::PreparedSv1TimbreFrames;
pub use stream::Sv1TimbreStream;

use crate::synthesis::{
    stages::{
        f0::PitchResult,
        timbre::{TimbreOutput, TimbreRequest, TimbreStyles},
    },
    voice::{PreparedTree, Result, VoiceError, embedded::types},
};
use frontend::{Context, Frontend};
use sampling::Sampler;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Contract {
    Native,
    Compatible,
}

pub struct Sv1TimbreNetwork<'a> {
    contract: Contract,
    tree: &'a PreparedTree,
    frontend: Frontend<'a>,
    context: Context<'a>,
    sampler: Sampler,
    bank: Vec<f32>,
    styles: TimbreStyles,
    flat_targets: Option<Vec<Arc<[f32]>>>,
    decoder: [usize; 4],
}

impl<'a> Sv1TimbreNetwork<'a> {
    pub fn frame_seconds(&self) -> f64 {
        f64::from(self.frontend.frame_seconds)
    }

    pub fn prepare(tree: &'a PreparedTree) -> Result<Self> {
        Self::prepare_contract(tree, Contract::Compatible)
    }

    pub fn prepare_native(tree: &'a PreparedTree) -> Result<Self> {
        let mut network = Self::prepare_contract(tree, Contract::Native)?;
        // Native DDS stores absolute vocal-mode vectors. TimbreStyles blends deltas.
        for mode in &mut network.styles.variants {
            for (value, &neutral) in Arc::make_mut(mode).iter_mut().zip(&*network.styles.neutral) {
                *value -= neutral;
            }
        }
        Ok(network)
    }

    pub(crate) fn prepare_flat_conditioning(
        tree: &'a PreparedTree,
        speaker: Option<&[f32]>,
        style: &[f32],
    ) -> Result<Self> {
        let mut network = Self::prepare_contract(tree, Contract::Native)?;
        if let Some(speaker) = speaker {
            if speaker.len() != network.bank.len() || speaker.iter().any(|v| !v.is_finite()) {
                return Err(VoiceError::new(
                    "Flat (base) vector does not match the DDS speaker input",
                ));
            }
            network.bank.copy_from_slice(speaker);
        }
        network.styles.variants.clear();
        if style.len() != network.styles.neutral.len()
            || style.iter().any(|value| !value.is_finite())
        {
            return Err(VoiceError::new(
                "Flat acoustic style does not match the DDS timbre style vector",
            ));
        }
        network.styles.neutral = Arc::from(style);
        Ok(network)
    }

    pub(crate) fn prepare_flat_styles(
        tree: &'a PreparedTree,
        profile: &crate::synthesis::voice::FlatRenderProfile,
    ) -> Result<Self> {
        let mut network =
            Self::prepare_flat_conditioning(tree, profile.speaker.as_deref(), &profile.neutral)?;
        let mut targets=Vec::with_capacity(profile.variants.len());
        let mut offsets=Vec::with_capacity(profile.variants.len());
        for (_,target) in &profile.variants{
            if target.len()!=profile.neutral.len()||target.iter().any(|v|!v.is_finite()){
                return Err(VoiceError::new("Flat 唱法向量与 DDS 声学模型不匹配"));
            }
            let delta:Vec<f32>=target.iter().zip(&profile.neutral).map(|(v,b)|v-b).collect();
            if delta.iter().any(|v|!v.is_finite()){
                return Err(VoiceError::new("Flat 唱法增量超出有限范围"));
            }
            targets.push(Arc::from(target.as_slice()));
            offsets.push(Arc::from(delta));
        }
        network.styles.variants=offsets;
        network.flat_targets=Some(targets);
        Ok(network)
    }

    pub(crate) fn verify_phone_mapping(
        &self,
        language: &str,
        token: &str,
        mapped: &str,
    ) -> Result<()> {
        self.frontend.verify_phone_mapping(language, token, mapped)
    }

    fn prepare_contract(tree: &'a PreparedTree, contract: Contract) -> Result<Self> {
        let root = tree.node(tree.root_index())?;
        if root.type_id != types::TIMBRE_TYPE_ID
            || !tree.payload(tree.root_index())?.is_empty()
            || root.children.len() != 2
        {
            return Err(VoiceError::new(
                "Not a supported version-1 compatible timbre root",
            ));
        }
        let program = tree.node(root.children[0])?;
        if program.type_id != types::TIMBRE_SAMPLER_TYPE_ID
            || !tree.payload(root.children[0])?.is_empty()
        {
            return Err(VoiceError::new("Unsupported compatible acoustic program"));
        }
        let nodes: [usize; 8] =
            program.children.as_slice().try_into().map_err(|_| {
                VoiceError::new("Compatible acoustic program requires eight children")
            })?;
        let bank = tree
            .tensor(nodes[1])?
            .vector()
            .ok_or_else(|| VoiceError::new("Compatible acoustic bank is not a vector"))?
            .to_vec();
        Ok(Self {
            contract,
            tree,
            frontend: Frontend::prepare(tree, nodes[0], contract)?,
            context: Context::prepare(tree, nodes[2])?,
            sampler: Sampler::prepare(tree, nodes[3])?,
            bank,
            styles: TimbreStyles::prepare(tree, root.children[1])?,
            flat_targets: None,
            decoder: nodes[4..].try_into().unwrap(),
        })
    }

    /// Phone projection uses the complete owner, as in SV2's duration pass.
    /// Framewise context, latent and decoder networks run only when requested.
    pub fn prepare_frame_features(
        &self,
        request: &TimbreRequest<'_>,
        pitch: &PitchResult,
    ) -> Result<PreparedSv1TimbreFrames> {
        PreparedSv1TimbreFrames::prepare(self, request, pitch)
    }

    pub fn start_prepared<'network>(
        &'network self,
        request: TimbreRequest<'_>,
        frames: Arc<PreparedSv1TimbreFrames>,
    ) -> Result<Sv1TimbreStream<'network, 'a>> {
        Sv1TimbreStream::new(self, &request, frames)
    }

    /// Exports and preview share the same persistent numerical program.
    pub fn render(&self, request: &TimbreRequest<'_>, pitch: &PitchResult) -> Result<TimbreOutput> {
        let frames = Arc::new(self.prepare_frame_features(request, pitch)?);
        Sv1TimbreStream::new(self, request, frames)?.collect()
    }
}
