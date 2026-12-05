use crate::synthesis::{
    stages::f0::{
        TimedPhone,
        features::{FeatureEncoding, FeatureNetwork},
        frontend::{FrontendNote, NoteFeatures, NoteFrontend},
    },
    voice::{Result, VoiceError},
};

use super::TimbreNetwork;

/// Encoded note/phone rows, before duration expansion or acoustic sampling.
pub type PreparedTimbreFeatures = FeatureEncoding;

pub(super) struct TimbreFeatureInputs<'a> {
    pub network: &'a FeatureNetwork<'a>,
    pub notes: NoteFeatures,
    pub normalized_notes: Vec<f32>,
    pub phone_to_note: Vec<usize>,
    pub phone_durations: Vec<u32>,
}

impl TimbreNetwork<'_> {
    /// Prepare the dense note/phone features independently of frame rendering.
    pub fn prepare_features(
        &self,
        notes: &[FrontendNote],
        phones: &[TimedPhone],
    ) -> Result<PreparedTimbreFeatures> {
        #[cfg(feature = "synth-profile")]
        let _profile = crate::synthesis::profiling::span("timbre.prepare_features");
        let input = self.feature_inputs(notes, phones)?;
        let style=self.feature_style(notes.len())?;
        input.network.encode_timed(&input.normalized_notes,style.as_deref(),&input.phone_to_note,phones)
    }

    pub(super) fn feature_style(&self,notes:usize)->Result<Option<Vec<f32>>>{
        let width=self.feature_network.configuration().style_channels;
        if width==0{return Ok(None);}
        if !self.feature_network.uses_phonetic_descriptors(){return Err(VoiceError::new("Feature note style presence or shape differs from model"));}
        let vector=self.tree.tensor(self.layout.default_style)?.vector()
            .ok_or_else(||VoiceError::new("Timbre note identity is not a float vector"))?;
        if vector.len()!=width{return Err(VoiceError::new("Timbre note identity differs from feature style width"));}
        Ok(Some(vector.repeat(notes)))
    }

    /// Rebuild the scalar conditions and validate the current note/phone timing.
    pub(super) fn feature_inputs(
        &self,
        notes: &[FrontendNote],
        phones: &[TimedPhone],
    ) -> Result<TimbreFeatureInputs<'_>> {
        let frontend = NoteFrontend::prepare(self.tree, self.layout.frontend)?;
        let network = &self.feature_network;
        let notes = frontend.encode(notes)?;
        let mut normalized_notes = vec![0.0; notes.values.len()];
        self.tree
            .range_normalizer(frontend.normalizer_node)?
            .normalize(&notes.values, &mut normalized_notes, true)
            .map_err(|error| VoiceError::new(error.to_string()))?;
        let mut phone_to_note = Vec::with_capacity(phones.len());
        let mut phone_durations = Vec::with_capacity(phones.len());
        let mut total_phone_frames = 0_usize;
        let mut last_note = 0;
        for phone in phones {
            if phone.note_index >= notes.frame_counts.len() || phone.note_index < last_note {
                return Err(VoiceError::new(
                    "Timbre phones do not follow their note records",
                ));
            }
            last_note = phone.note_index;
            total_phone_frames = total_phone_frames
                .checked_add(phone.frames)
                .ok_or_else(|| VoiceError::new("Timbre phone length overflows"))?;
            phone_to_note.push(phone.note_index);
            phone_durations.push(
                u32::try_from(phone.frames)
                    .map_err(|_| VoiceError::new("Timbre phone exceeds frame index range"))?,
            );
        }
        if notes.frame_positions.len() != total_phone_frames {
            return Err(VoiceError::new(
                "Timbre notes, phones and F0 do not cover the same frames",
            ));
        }
        Ok(TimbreFeatureInputs {
            network,
            notes,
            normalized_notes,
            phone_to_note,
            phone_durations,
        })
    }
}
