//! Voice-family dispatch for the shared demand-driven PCM pipeline.
use crate::synthesis::{
    engine::{PreparedRenderAcoustics, models, voice_controls::AcousticControls},
    stages::{
        sv1_timbre::{PreparedSv1TimbreFrames, Sv1TimbreNetwork, Sv1TimbreStream},
        timbre::{
            LegacyTimbreNetwork, PreparedTimbreFrames, TimbreNetwork, TimbreOutput, TimbreRequest, TimbreStream,
            records::RecordsConfig,
        },
    },
    voice::{PreparedVoice, Result, VoiceError, VoiceFamily},
};
use std::sync::Arc;

pub enum Network<'tree> {
    Dds(Box<Sv1TimbreNetwork<'tree>>),
    Sv2(Box<TimbreNetwork<'tree>>),
    Sv2Legacy(Box<LegacyTimbreNetwork<'tree>>),
}

pub(super) enum PreparedFrames {
    Dds(Arc<PreparedSv1TimbreFrames>),
    Sv2Legacy(Arc<TimbreOutput>),
    Sv2 {
        features: Arc<PreparedTimbreFrames>,
        controls: AcousticControls,
        records_config: RecordsConfig,
    },
}

pub(super) enum Stream<'network, 'tree> {
    Dds(Box<Sv1TimbreStream<'network, 'tree>>),
    Sv2(Box<TimbreStream<'network, 'tree>>),
    Sv2Legacy { output: Arc<TimbreOutput>, next: usize },
}

impl<'tree> Network<'tree> {
    pub fn prepare(voice: &'tree PreparedVoice) -> Result<Self> {
        let tree = voice.model("timbre")?;
        match voice.family {
            VoiceFamily::Sv1 | VoiceFamily::Sv2Compatible => {
                Ok(Self::Dds(Box::new(models::dds_timbre(voice)?)))
            }
            VoiceFamily::Sv2 if LegacyTimbreNetwork::matches(tree)? => Ok(Self::Sv2Legacy(Box::new(LegacyTimbreNetwork::prepare(tree)?))),
            VoiceFamily::Sv2 => Ok(Self::Sv2(Box::new(TimbreNetwork::prepare(tree)?))),
        }
    }

    pub(super) fn prepare_frames(
        &self,
        acoustic: &PreparedRenderAcoustics,
        voice: &PreparedVoice,
    ) -> Result<PreparedFrames> {
        let prepared = &acoustic.prepared;
        match self {
            Self::Dds(network) => {
                let modulation = acoustic.modulation()?;
                let controls = AcousticControls::sample(
                    acoustic,
                    &voice.acoustic_style_names()?,
                    network.frame_seconds(),
                    prepared.phones.iter().map(|phone| phone.frames).sum(),
                )?;
                let frames = network.prepare_frame_features(
                    &TimbreRequest {
                        notes: &prepared.phrase.notes,
                        phones: &prepared.phones,
                        midi_pitch: &acoustic.pitch.pitch,
                        note_modulation: &modulation,
                        phone_impulses: None,
                        frame_controls: controls.frames.as_deref(),
                        primary_style_weights: controls.pronunciation.as_ref(),
                        secondary_style_weights: controls.timbre.as_ref(),
                        requested_frame: 0,
                    },
                    &acoustic.pitch,
                )?;
                Ok(PreparedFrames::Dds(Arc::new(frames)))
            }
            Self::Sv2Legacy(network) => {
                let modulation = acoustic.modulation()?;
                let impulses = acoustic.impulses();
                let controls = AcousticControls::sample(
                    acoustic, &voice.acoustic_style_names()?,
                    crate::synthesis::score::FRAME_SECONDS, acoustic.pitch.pitch.len(),
                )?;
                let output = network.render_prepared(&TimbreRequest {
                    notes: &prepared.phrase.notes,
                    phones: &prepared.phones,
                    midi_pitch: &acoustic.pitch.pitch,
                    note_modulation: &modulation,
                    phone_impulses: Some(&impulses),
                    frame_controls: controls.frames.as_deref(),
                    primary_style_weights: controls.style_branches(true).0,
                    secondary_style_weights: controls.style_branches(true).1,
                    requested_frame: 0,
                }, prepared.sv2_features()?.1)?;
                Ok(PreparedFrames::Sv2Legacy(Arc::new(output)))
            }
            Self::Sv2(network) => {
                let controls = AcousticControls::sample(
                    acoustic,
                    &voice.acoustic_style_names()?,
                    crate::synthesis::score::FRAME_SECONDS,
                    acoustic.pitch.pitch.len(),
                )?;
                let features = network.prepare_frame_features_with_styles(
                    &prepared.phrase.notes,
                    &prepared.phones,
                    prepared.sv2_features()?.1,
                    controls.style_branches(false).0,
                )?;
                Ok(PreparedFrames::Sv2 {
                    features: Arc::new(features),
                    controls,
                    records_config:voice.acoustic_records_config(),
                })
            }
        }
    }

    pub(super) fn start<'network>(
        &'network self,
        acoustic: &PreparedRenderAcoustics,
        frames: &PreparedFrames,
        requested_frame: usize,
    ) -> Result<Stream<'network, 'tree>> {
        let prepared = &acoustic.prepared;
        let modulation = acoustic.modulation()?;
        let impulses = acoustic.impulses();
        let request = TimbreRequest {
            notes: &prepared.phrase.notes,
            phones: &prepared.phones,
            midi_pitch: &acoustic.pitch.pitch,
            note_modulation: &modulation,
            phone_impulses: None,
            frame_controls: None,
            primary_style_weights: None,
            secondary_style_weights: None,
            requested_frame,
        };
        match (self, frames) {
            (Self::Sv2Legacy(_), PreparedFrames::Sv2Legacy(output)) => Ok(Stream::Sv2Legacy { output: Arc::clone(output), next: 0 }),
            (Self::Dds(network), PreparedFrames::Dds(frames)) => network
                .start_prepared(request, Arc::clone(frames))
                .map(|stream| Stream::Dds(Box::new(stream))),
            (Self::Sv2(network), PreparedFrames::Sv2 { features, controls, records_config }) => network
                .start_prepared(
                    &TimbreRequest {
                        phone_impulses: Some(&impulses),
                        frame_controls: controls.frames.as_deref(),
                        primary_style_weights: controls.style_branches(false).0,
                        secondary_style_weights: controls.style_branches(false).1,
                        ..request
                    },
                    records_config,
                    Arc::clone(features),
                )
                .map(|stream| Stream::Sv2(Box::new(stream))),
            _ => Err(VoiceError::new(
                "Progressive frame conditions belong to another model family",
            )),
        }
    }
}

impl Stream<'_, '_> {
    pub fn first_frame(&self) -> usize {
        match self {
            Self::Dds(stream) => stream.first_frame(),
            Self::Sv2(stream) => stream.first_frame(),
            Self::Sv2Legacy { output, .. } => output.first_frame,
        }
    }

    pub fn is_finished(&self) -> bool {
        match self {
            Self::Dds(stream) => stream.is_finished(),
            Self::Sv2(stream) => stream.is_finished(),
            Self::Sv2Legacy { output, next } => *next == output.acoustics.frames,
        }
    }

    pub fn next(&mut self, max_frames: usize) -> Result<TimbreOutput> {
        match self {
            Self::Dds(stream) => stream.next(max_frames),
            Self::Sv2(stream) => stream.next(max_frames),
            Self::Sv2Legacy { output, next } => {
                crate::synthesis::execution::checkpoint()?;
                if max_frames == 0 || *next >= output.acoustics.frames {
                    return Err(VoiceError::new("Acoustic A stream cannot advance an empty or finished range"));
                }
                let start = *next;
                let end = start.saturating_add(max_frames).min(output.acoustics.frames);
                let acoustics = output.acoustics.slice_frames(start..end)?;
                let controls = output.controls.as_ref().map(|c| c.slice_frames(start..end)).transpose()?;
                *next = end;
                Ok(TimbreOutput { first_frame: output.first_frame + start, acoustics, controls })
            }
        }
    }
}

#[cfg(test)]
mod legacy_stream_tests {
    use super::*;
    use crate::synthesis::inference::Sequence;

    #[test]
    fn complete_acoustic_a_output_is_partitioned_without_restarting_model() {
        let full = Sequence::from_values(72, (0..7*72).map(|i| i as f32 / 1000.0).collect()).unwrap();
        let expected = full.values.clone();
        let mut stream = Stream::Sv2Legacy {
            output: Arc::new(TimbreOutput { first_frame: 0, acoustics: full, controls: None }),
            next: 0,
        };
        let mut rows = Vec::new();
        for (first, frames) in [(0,3),(3,3),(6,1)] {
            let output = stream.next(3).unwrap();
            assert_eq!(output.first_frame, first);
            assert_eq!(output.acoustics.frames, frames);
            assert!(output.controls.is_none());
            rows.extend(output.acoustics.values);
        }
        assert_eq!(rows,expected);
        assert!(stream.is_finished());
        assert!(stream.next(1).is_err());
    }
}
