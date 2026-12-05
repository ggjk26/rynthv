use super::fx::{self, MixControl, VocalChain};
use super::piano::score::PianoScore;
use super::{LiveAudio, RenderedAudio, metronome::Metronome};
use std::{
    ops::Range,
    sync::{Arc, Mutex},
};

/// A decoded recording and cheap placement/mixer metadata. Moving or mixing a
/// recording never copies its PCM or recomputes its waveform index.
#[derive(Clone)]
pub struct AudioLayer {
    pub track_id: u64,
    pub audio: Arc<RenderedAudio>,
    pub start_frame: usize,
    pub frames: usize,
    pub gains: [f32; 2],
}

impl AudioLayer {
    pub fn end_frame(&self) -> usize {
        self.start_frame.saturating_add(self.frames)
    }

    pub(crate) fn sample(&self, position: f64) -> [f32; 2] {
        if position < self.start_frame as f64 || position >= self.end_frame() as f64 {
            return [0.0; 2];
        }
        let local = position - self.start_frame as f64;
        let a = local.floor() as usize;
        let b = (a + 1).min(self.frames - 1);
        let channels = self.audio.layout().channels();
        let fraction = local.fract() as f32;
        std::array::from_fn(|c| {
            let channel = c.min(channels - 1);
            let first = self.audio.samples()[a * channels + channel];
            let last = self.audio.samples()[b * channels + channel];
            (first + (last - first) * fraction) * self.gains[c]
        })
    }
}

/// Both sources share one device clock. Pending vocal/recording regions stop
/// the whole mix, so accompaniment cannot run ahead while vocals are loading.
pub(crate) struct VocalTrack {
    pub sources: Vec<Arc<LiveAudio>>,
    pub control: Arc<MixControl>,
    pub render: Mutex<TrackPlayback>,
}

pub(crate) struct TrackPlayback {
    pub chain: VocalChain,
    pub position: Option<usize>,
    pub seek_serial: Option<u64>,
    pub previous: [f32; 2],
    pub current: [f32; 2],
}

pub struct PlaybackSource {
    pub(crate) metronome: Option<Arc<Metronome>>,
    pub(crate) vocals: Vec<Arc<LiveAudio>>,
    pub(crate) tracks: Vec<VocalTrack>,
    pub(crate) layers: Vec<AudioLayer>,
    pub(crate) pending: Vec<Range<usize>>,
    pub(crate) piano: Option<Arc<PianoScore>>,
    total_frames: usize,
}

impl PlaybackSource {
    pub fn new(
        vocals: Vec<Arc<LiveAudio>>,
        layers: Vec<AudioLayer>,
        pending: Vec<Range<usize>>,
        end: usize,
    ) -> Self {
        let total_frames = end
            .max(vocals.iter().map(|v| v.total_frames()).max().unwrap_or(0))
            .max(layers.iter().map(AudioLayer::end_frame).max().unwrap_or(0));
        Self {
            metronome: None,
            piano: None,
            vocals,
            tracks: Vec::new(),
            layers,
            pending,
            total_frames,
        }
    }

    pub fn total_frames(&self) -> usize {
        self.total_frames
    }

    pub(crate) fn with_tracks(
        mut self,
        tracks: impl Iterator<Item = (Vec<Arc<LiveAudio>>, Arc<MixControl>)>,
    ) -> Self {
        for (sources, control) in tracks {
            let (effects, unison) = control.settings().unwrap_or_default();
            let end = sources
                .iter()
                .map(|source| source.total_frames())
                .max()
                .unwrap_or(0);
            self.total_frames = self
                .total_frames
                .max(end.saturating_add(fx::tail(effects, unison)));
            self.tracks.push(VocalTrack {
                sources,
                control,
                render: Mutex::new(TrackPlayback {
                    chain: VocalChain::new(effects, unison),
                    position: None,
                    seek_serial: None,
                    previous: [0.0; 2],
                    current: [0.0; 2],
                }),
            });
        }
        self
    }

    pub(crate) fn with_piano(mut self, piano: Option<Arc<PianoScore>>) -> Self {
        if let Some(score) = &piano {
            self.total_frames = self.total_frames.max(score.end_frame());
        }
        self.piano = piano;
        self
    }

    pub fn with_metronome(mut self, metronome: Arc<Metronome>) -> Self {
        self.metronome = Some(metronome);
        self
    }
}
