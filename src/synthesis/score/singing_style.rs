//! Score-relative expression shared by pitch prediction and vocoder conditioning.

pub(super) mod guoyin;
mod profile;

use crate::model::{Language, NoteMode, SingingStyleSettings};
use profile::Profile;
use std::f64::consts::TAU;

use super::ExplicitScore;

#[derive(Clone, Copy, Debug)]
struct NoteShape {
    start: f64,
    end: f64,
    key: f32,
    vibrato: f64,
    tie: bool,
    scoop: f64,
    phrase_end: bool,
}

#[derive(Debug)]
pub(super) struct PreparedSingingStyle {
    notes: Vec<NoteShape>,
    profile: Profile,
    strength: f64,
}

#[derive(Default)]
pub(in crate::synthesis::score) struct VoiceShape {
    pub loudness: f64,
    pub tension: f64,
    pub breathiness: f64,
}

impl PreparedSingingStyle {
    pub(super) fn new(settings: SingingStyleSettings, score: &ExplicitScore) -> Option<Self> {
        let language = settings.preset.language()?;
        if !settings.applies_to(language) {
            return None;
        }
        let profile = Profile::get(settings.preset)?;
        let mut notes: Vec<NoteShape> = Vec::new();
        for note in score.notes.iter().filter(|note| note.part_index == 0) {
            let Some(phone) = note.phones.first().filter(|phone| {
                phone.source.is_some()
                    && Language::parse(&phone.language) == Some(language)
                    && !matches!(phone.token.as_str(), "sil" | "pau" | "br")
            }) else {
                continue;
            };
            let Some(start) = phone.source_note_onset_seconds else {
                continue;
            };
            if note.performance.mode != NoteMode::Singing {
                continue;
            }
            let end = start + note.duration_seconds;
            if !end.is_finite() || end <= start {
                continue;
            }
            let mut shape = NoteShape {
                start,
                end,
                key: note.pitch,
                vibrato: note.performance.vibrato,
                tie: note.kind == 2,
                scoop: -profile.scoop,
                phrase_end: true,
            };
            if let Some(previous) = notes.last_mut() {
                let gap = start - previous.end;
                if gap.abs() <= 0.008 {
                    let interval = f64::from(previous.key - shape.key);
                    shape.scoop = if shape.tie {
                        (interval * 0.40).clamp(-profile.scoop, profile.scoop)
                    } else {
                        (interval * 0.19).clamp(-profile.scoop, profile.scoop)
                    };
                }
                if gap < 0.07 {
                    previous.phrase_end = false;
                }
            }
            notes.push(shape);
        }
        (!notes.is_empty()).then_some(Self {
            notes,
            profile,
            strength: f64::from(settings.strength),
        })
    }

    pub(super) fn memory_bytes(&self) -> usize {
        std::mem::size_of::<Self>() + self.notes.capacity() * std::mem::size_of::<NoteShape>()
    }

    fn note_at(&self, seconds: f64) -> Option<&NoteShape> {
        let index = self.notes.partition_point(|note| note.start <= seconds);
        let note = &self.notes[index.checked_sub(1)?];
        (seconds < note.end).then_some(note)
    }

    pub(super) fn pitch_offset(&self, seconds: f64) -> f32 {
        let Some(note) = self.note_at(seconds) else {
            return 0.0;
        };
        let elapsed = seconds - note.start;
        let length = note.end - note.start;
        if length < 0.045 {
            return 0.0;
        }
        let remaining = note.end - seconds;
        let profile = self.profile;
        let glide = profile.glide.min(length * 0.46);
        let pickup = note.scoop * (1.0 - smooth(elapsed / glide));
        let release = if note.phrase_end {
            smooth(1.0 - remaining / (length * 0.30).min(0.16))
        } else {
            0.0
        };

        // A two-direction turn before the falling release leaves the written
        // notes in place. Existing melismas can carry the ornament on a tie.
        let turn = if length >= 0.35 && (note.phrase_end || note.tie) {
            let phase = if note.phrase_end { 0.80 } else { 0.68 };
            let width = (length * 0.22).min(0.17);
            let position = ((elapsed - length * phase + width) / width).clamp(0.0, 1.0);
            profile.turn * (TAU * position).sin() * (std::f64::consts::PI * position).sin()
        } else {
            0.0
        };
        let vibrato_time = (elapsed - profile.vibrato_delay).max(0.0);
        let vibrato = (TAU * profile.vibrato_hz * vibrato_time).sin()
            * smooth(vibrato_time / 0.105)
            * note.vibrato
            * profile.vibrato
            * (1.0 - release);
        let fade = smooth(elapsed / 0.012) * smooth(remaining / 0.018);
        ((pickup + turn + vibrato - profile.fall * release) * fade * self.strength) as f32
    }

    pub(super) fn voice_shape(&self, seconds: f64) -> VoiceShape {
        let Some(note) = self.note_at(seconds) else {
            return VoiceShape::default();
        };
        let elapsed = seconds - note.start;
        let remaining = note.end - seconds;
        let length = note.end - note.start;
        let attack = if note.tie {
            0.0
        } else {
            1.0 - smooth(elapsed / 0.10)
        };
        let release = if note.phrase_end {
            smooth(1.0 - remaining / (length * 0.42).min(0.22))
        } else {
            0.0
        };
        let strength = smooth(elapsed / 0.018) * smooth(remaining / 0.025) * self.strength;
        VoiceShape {
            loudness: (self.profile.attack_db * attack - self.profile.release_db * release)
                * strength,
            tension: self.profile.tension * (1.0 - release * 0.65) * strength,
            breathiness: self.profile.air * (0.7 + 0.35 * attack + 0.65 * release) * strength,
        }
    }
}

fn smooth(value: f64) -> f64 {
    let x = value.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}
