//! Owner-wide voice conditions shared by export and preview cursors.

mod phonemes;

use crate::{
    model::VocalModeComponent,
    synthesis::{
        inference::Sequence, score::PreparedPhrase, stages::timbre::records::FrameControl,
        voice::Result,
    },
};

use super::PreparedRenderAcoustics;

#[derive(Default)]
pub(super) struct AcousticControls {
    pub pronunciation: Option<Sequence>,
    pub timbre: Option<Sequence>,
    pub frames: Option<Vec<FrameControl>>,
}

impl AcousticControls {
    /// Modern SV2 follows aosumi-rena/rynthv (MIT): primary PPG is
    /// pronunciation, secondary refinement is timbre. Acoustic A retains
    /// its separate established feature/refinement request convention.
    pub(super) fn style_branches(&self,legacy_a:bool)->(Option<&Sequence>,Option<&Sequence>){
        if legacy_a {(self.timbre.as_ref(),self.pronunciation.as_ref())}
        else {(self.pronunciation.as_ref(),self.timbre.as_ref())}
    }

    pub fn sample(
        acoustic: &PreparedRenderAcoustics,
        names: &[String],
        frame_seconds: f64,
        frames: usize,
    ) -> Result<Self> {
        let phrase = &acoustic.prepared.phrase;
        let mut frame_controls = phrase
            .voice_controls
            .as_ref()
            .map(|controls| {
                controls.sample_timbre_controls(phrase.start_seconds, frame_seconds, frames)
            })
            .transpose()?
            .flatten();
        phonemes::apply(acoustic, frame_seconds, frames, &mut frame_controls)?;
        Ok(Self {
            pronunciation: sample_styles(
                phrase,
                names,
                VocalModeComponent::Pronunciation,
                frame_seconds,
                frames,
            )?,
            timbre: sample_styles(
                phrase,
                names,
                VocalModeComponent::Timbre,
                frame_seconds,
                frames,
            )?,
            frames: frame_controls,
        })
    }
}

pub(super) fn sample_styles(
    phrase: &PreparedPhrase,
    names: &[String],
    component: VocalModeComponent,
    frame_seconds: f64,
    frames: usize,
) -> Result<Option<Sequence>> {
    phrase.voice_controls.as_ref().map_or(Ok(None), |controls| {
        controls.sample_styles(
            names,
            component,
            phrase.start_seconds,
            frame_seconds,
            frames,
        )
    })
}

#[cfg(test)]
mod routing_tests{
    use super::*;
    #[test]
    fn modern_and_legacy_branches_keep_independent_components(){
        let mut controls=AcousticControls{
            pronunciation:Some(Sequence::new(2,1,vec![0.2,0.4]).unwrap()),
            timbre:Some(Sequence::new(2,1,vec![0.8,1.0]).unwrap()),frames:None,
        };
        let (p,s)=controls.style_branches(false);
        assert_eq!(p.unwrap().values,[0.2,0.4]);
        assert_eq!(s.unwrap().values,[0.8,1.0]);
        let (p,s)=controls.style_branches(true);
        assert_eq!(p.unwrap().values,[0.8,1.0]);
        assert_eq!(s.unwrap().values,[0.2,0.4]);
        controls.pronunciation=None;
        assert!(controls.style_branches(false).0.is_none());
        assert_eq!(controls.style_branches(false).1.unwrap().values,[0.8,1.0]);
    }
}
