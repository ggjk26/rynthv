use super::{NotePreset, Voice};
use std::{collections::BTreeMap, sync::OnceLock};

const RATE: usize = 48_000;
const RELEASE: usize = RATE / 8;

/// Native timeline events. Piano sample tables run at half the mix rate and
/// are interpolated, so all tracks and notes share one waveform per pitch.
#[derive(Clone, Copy)]
pub(crate) struct PianoNote {
    pub pitch: u8,
    pub start: usize,
    pub end: usize,
    pub gain: [f32; 2],
}

pub(crate) struct PianoScore {
    blocks: BTreeMap<usize, Vec<PianoNote>>,
    end: usize,
}

impl PianoScore {
    pub(crate) fn new(notes: Vec<PianoNote>) -> Self {
        let mut score = Self {
            blocks: BTreeMap::new(),
            end: 0,
        };
        for note in notes {
            let end = note
                .end
                .saturating_add(RELEASE)
                .min(note.start.saturating_add(sound(note.pitch).len() * 2));
            for block in note.start / RATE..end.div_ceil(RATE) {
                score.blocks.entry(block).or_default().push(note);
            }
            score.end = score.end.max(end);
        }
        score
    }

    pub(crate) fn end_frame(&self) -> usize {
        self.end
    }

    pub(crate) fn sample(&self, position: f64) -> [f32; 2] {
        let frame = position as usize;
        let mut output = [0.0; 2];
        if let Some(notes) = self.blocks.get(&(frame / RATE)) {
            for note in notes {
                if frame < note.start || frame >= note.end.saturating_add(RELEASE) {
                    continue;
                }
                let local = (position - note.start as f64) * 0.5;
                let i = local as usize;
                let pcm = sound(note.pitch);
                let Some(&a) = pcm.get(i) else { continue };
                let b = pcm.get(i + 1).copied().unwrap_or(0.0);
                let release = (position - note.end as f64).max(0.0) as f32;
                let envelope = (1.0 - release / RELEASE as f32).max(0.0);
                let sample = (a + (b - a) * local.fract() as f32) * envelope.powi(3);
                output[0] += sample * note.gain[0];
                output[1] += sample * note.gain[1];
            }
        }
        output
    }
}

fn sound(pitch: u8) -> &'static [f32] {
    static PCM: [OnceLock<Vec<f32>>; 128] = [const { OnceLock::new() }; 128];
    PCM[usize::from(pitch)].get_or_init(|| {
        let preset = NotePreset::new(pitch, (RATE / 2) as f64);
        let mut voice = Voice::strike(&preset, u32::from(pitch));
        let mut samples = Vec::new();
        while voice.active() {
            if voice.age().is_multiple_of(256) {
                voice.prune_partials();
            }
            samples.push(voice.sample(48, 0, 1.0));
        }
        samples
    })
}
