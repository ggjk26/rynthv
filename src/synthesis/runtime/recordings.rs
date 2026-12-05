use super::{Runtime, mixer};
use crate::{
    model::{Project, Unison, VocalEffects},
    synthesis::audio::{
        ChannelLayout, PlaybackSource,
        fx::MixControl,
        piano::score::{PianoNote, PianoScore},
    },
};
use std::sync::Arc;

impl Runtime {
    pub(super) fn prepare_recordings(&mut self, project: &Project) {
        match mixer::recordings(project, &self.instrumentals, &self.solo_tracks) {
            Ok(mix) => {
                self.recordings = mix;
                self.recording_error = None;
            }
            Err(error) => {
                self.recordings = mixer::RecordingMix::default();
                self.recording_error = Some(error);
            }
        }
    }

    pub(super) fn prepare_effects(&mut self, project: &Project) {
        self.effects.retain(|id, _| {
            project
                .tracks
                .iter()
                .any(|track| track.id == *id && !track.is_instrumental())
        });
        for track in project
            .tracks
            .iter()
            .filter(|track| !track.is_instrumental())
        {
            let unison = if self.ensembles.quality_active {
                Unison::default()
            } else {
                track.unison
            };
            self.effects
                .entry(track.id)
                .or_insert_with(|| Arc::new(MixControl::new(track.effects, unison)))
                .set(track.effects, unison);
        }
    }

    pub fn preview_effects(&self, track: u64, effects: VocalEffects, unison: Unison) {
        if let Some(control) = self.effects.get(&track) {
            let unison = if self.ensembles.quality_active {
                Unison::default()
            } else {
                unison
            };
            control.set(effects, unison);
        }
    }

    pub fn effects_meter(&self, track: u64) -> [f32; 2] {
        self.effects
            .get(&track)
            .map_or([0.0; 2], |control| control.meter())
    }

    pub(super) fn prepare_piano(&mut self, project: &Project) {
        let frame = |ticks| (project.time.seconds_at(ticks).max(0.0) * 48_000.0).round() as usize;
        let mut notes = Vec::new();
        for track in &project.tracks {
            if track.is_instrumental()
                || (!self.solo_tracks.is_empty() && !self.solo_tracks.contains(&track.id))
            {
                continue;
            }
            let Ok(controls) = mixer::Controls::read(&track.mixer) else {
                continue;
            };
            if controls.mute {
                continue;
            }
            let (left, right) = controls.gains(ChannelLayout::Mono);
            for reference in track.visible_references().filter(|r| !r.mute) {
                let database =
                    crate::model::singer_database(&track.main_ref.database, &reference.database);
                if ["id", "name"].iter().any(|field| {
                    database
                        .get(field)
                        .and_then(serde_json::Value::as_str)
                        .is_some_and(|s| !s.is_empty())
                }) {
                    continue;
                }
                let Some(group) = project.group(&reference.group_id) else {
                    continue;
                };
                for note in group.notes.iter().filter(|note| !note.muted()) {
                    let Some((start, end)) = reference.note_range(note) else {
                        continue;
                    };
                    let Some(pitch) = note
                        .pitch
                        .checked_add(reference.pitch_offset)
                        .filter(|pitch| (0..=127).contains(pitch))
                    else {
                        continue;
                    };
                    let (start, end) = (frame(start), frame(end));
                    if end > start {
                        notes.push(PianoNote {
                            pitch: pitch as u8,
                            start,
                            end,
                            gain: [left as f32, right as f32],
                        });
                    }
                }
            }
        }
        self.piano = (!notes.is_empty()).then(|| Arc::new(PianoScore::new(notes)));
    }

    pub(super) fn refresh_playback(&self) {
        let mut pending = self.recordings.pending.clone();
        let mut end = self
            .recordings
            .end
            .max(self.piano.as_ref().map_or(0, |piano| piano.end_frame()));
        let plan = self.planner.plan();
        for (id, request) in &plan.requests {
            let coverage = request.coverage;
            let start = (coverage.sample_start.0.max(0) as f64 * 48_000.0
                / coverage.sample_rate as f64)
                .ceil() as usize;
            let last = (coverage.sample_end.0.max(0) as f64 * 48_000.0
                / coverage.sample_rate as f64)
                .ceil() as usize;
            end = end.max(last);
            let voice = self.routes.get(id).and_then(|key| self.voices.get(key));
            if voice.is_some_and(|v| v.source_reported) {
                continue;
            }
            // A missing or failed singer must not hold the entire project
            // transport in a permanent buffering state. It is reported in the
            // render panel; other singers and accompaniment remain playable.
            // Only a voice still loading/preparing can block its time span.
            if self.binding_errors.contains_key(id) {
                continue;
            }
            if let Some(voice) = voice {
                if matches!(voice.state, super::VoiceState::Failed(_))
                    || voice.worker.is_none()
                    || (voice.error.is_some()
                        && !voice.waiting
                        && voice.stats.running == 0
                        && voice.stats.queued == 0
                        && !voice.ready)
                {
                    continue;
                }
            } else if !self.pending_voices.contains(id) || !self.library.is_scanning() {
                continue;
            }
            let output = &plan.output_controls[id];
            let mute = output
                .mixer
                .get("mute")
                .and_then(serde_json::Value::as_bool)
                == Some(true);
            if !mute
                && !output.reference_muted
                && (self.solo_tracks.is_empty() || self.solo_tracks.contains(&output.track_id))
            {
                pending.push(start..last);
            }
        }
        if (end == 0 && !self.metronome_enabled() && self.loop_range.is_none())
            || self.recording_error.is_some()
        {
            self.source_end_seconds.set(0.0);
            self.playback.clear();
        } else {
            let mut tracks = std::collections::BTreeMap::<_, Vec<_>>::new();
            for sources in self.voices.values().filter_map(|voice| voice.live.as_ref()) {
                for (&track, audio) in sources.iter() {
                    tracks.entry(track).or_default().push(audio.clone());
                }
            }
            let source =
                PlaybackSource::new(
                    Vec::new(),
                    self.recordings.layers.clone(),
                    pending,
                    end.max(self.metronome.end_frames),
                )
                .with_tracks(tracks.into_iter().filter_map(|(track, sources)| {
                    Some((sources, self.effects.get(&track)?.clone()))
                }))
                .with_piano(self.piano.clone())
                .with_metronome(Arc::clone(&self.metronome.track));
            self.source_end_seconds
                .set(source.total_frames() as f64 / 48_000.0);
            let seconds = if self.desired_playing {
                self.playback
                    .snapshot()
                    .position_seconds
                    .unwrap_or(self.desired_seconds)
            } else {
                self.desired_seconds
            };
            self.playback
                .load_source(Arc::new(source), seconds, self.desired_playing);
        }
    }
}
