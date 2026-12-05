use super::Runtime;
use crate::{
    model::{Project, Take, TakeSet, Unison, member_seed, new_id},
    synthesis::{
        plan::{EnsembleVoice, OwnerId, OwnerOutputControls, OwnerRequest, RunEpoch},
        settings::VoiceSelection,
        voice::VoiceFamily,
    },
};
use std::{collections::BTreeMap, sync::Arc};

#[derive(Default)]
pub(super) struct Ensembles {
    pub quality_preference: bool,
    pub export_quality: bool,
    pub quality_active: bool,
    pub serial: u64,
    kernel: super::super::inference::quantized::Kernel,
    members: BTreeMap<(OwnerId, usize), OwnerId>,
}

impl Ensembles {
    pub fn clear(&mut self) {
        self.members.clear();
    }

    pub(super) fn member_owner(&self, owner: OwnerId, member: usize) -> Option<OwnerId> {
        self.members.get(&(owner, member)).copied()
    }
}

impl Runtime {
    pub fn set_render_preference(&mut self, quality: bool, export_quality: bool) {
        self.ensembles.quality_preference = quality;
        self.ensembles.export_quality = export_quality;
        self.update_render_mode();
    }

    pub(super) fn update_render_mode(&mut self) {
        let effective = self.ensembles.quality_preference
            || self.pending_quality_export.is_some()
            || self.export_override;
        let kernel = crate::synthesis::cpu::kernel(effective);
        if self.ensembles.quality_active != effective || self.ensembles.kernel != kernel {
            self.ensembles.quality_active = effective;
            self.ensembles.kernel = kernel;
            self.last_revision = None;
        }
    }

    pub(super) fn expand_ensembles(
        &mut self,
        project: &Project,
    ) -> BTreeMap<VoiceSelection, Vec<(Arc<OwnerRequest>, OwnerOutputControls)>> {
        let plan = self.planner.plan();
        let settings: BTreeMap<_, _> = project
            .tracks
            .iter()
            .filter(|track| !track.is_instrumental() && track.unison.members > 1)
            .map(|track| (track.id, track.unison))
            .collect();
        self.ensembles.members.retain(|(owner, member), _| {
            plan.output_controls
                .get(owner)
                .and_then(|controls| settings.get(&controls.track_id))
                .is_some_and(|settings| *member < usize::from(settings.members))
        });
        let mut by_voice = BTreeMap::<_, Vec<_>>::new();
        if !self.ensembles.quality_active {
            return by_voice;
        }
        for (&owner, request) in &plan.requests {
            let Some(key) = self.routes.get(&owner) else {
                continue;
            };
            let Some(slot) = self.voices.get(key) else {
                continue;
            };
            let Some(family) = self
                .inventory(key)
                .and_then(|inventory| inventory.configuration.as_ref().map(|config| config.family))
            else {
                continue;
            };
            let controls = &plan.output_controls[&owner];
            let Some(&unison) = settings.get(&controls.track_id) else {
                continue;
            };
            let items = by_voice.entry(key.clone()).or_default();
            items.push((request.clone(), stage(controls, unison, 0)));
            // Build the persisted note identity map once per owner, not per singer.
            let note_seeds: BTreeMap<_, _> = project.group(&request.input.group_id)
                .into_iter()
                .flat_map(|group| group.notes.iter())
                .map(|note| (note.id, stable_note_seed(&note.uuid)))
                .collect();
            for member in 1..usize::from(unison.members) {
                let id = *self
                    .ensembles
                    .members
                    .entry((owner, member))
                    .or_insert_with(|| OwnerId(new_id()));
                let mut input = (*request.input).clone();
                input.ensemble = Some(EnsembleVoice {
                    pitch: f64::from(unison.pitch_cents * (unison.random(member, 1) * 2.0 - 1.0))
                        / 100.0,
                    gender: f64::from(unison.gender * (unison.random(member, 4) * 2.0 - 1.0)),
                });
                input.tempo.origin_seconds += f64::from(unison.placement(member).1);
                for (index, note) in input.notes.iter_mut().enumerate() {
                    let note_seed = note_seeds.get(&note.id).copied().unwrap_or(index as u32);
                    let seed = member_seed(unison.seed ^ note_seed, member);
                    TakeSet {
                        active_take_id: 1,
                        takes: vec![
                            Take::default(),
                            Take {
                                id: 1,
                                seed_duration: if family == VoiceFamily::Sv2 {
                                    seed.max(1)
                                } else {
                                    0
                                },
                                seed_pitch: member_seed(seed, 1).max(1),
                                seed_timbre: member_seed(seed, 2).max(1),
                                liked: false,
                            },
                        ],
                        script_data: None,
                    }
                    .write_extra(&mut note.extensions);
                }
                let Some(coverage) = input.coverage() else {
                    continue;
                };
                let expanded = if let Some(previous) = slot.plan.requests.get(&id)
                    && *previous.input == input
                {
                    previous.clone()
                } else {
                    self.ensembles.serial = self.ensembles.serial.wrapping_add(1);
                    Arc::new(OwnerRequest {
                        owner: id,
                        epoch: RunEpoch(self.ensembles.serial),
                        input: Arc::new(input),
                        coverage,
                        ..(**request).clone()
                    })
                };
                items.push((expanded, stage(controls, unison, member)));
            }
        }
        by_voice
    }
}

fn stage(base: &OwnerOutputControls, unison: Unison, member: usize) -> OwnerOutputControls {
    use serde_json::Value;
    let mut controls = base.clone();
    let (stage, _, attenuation) = unison.placement(member);
    let pan = controls
        .mixer
        .get("pan")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    let gain = controls
        .mixer
        .get("gainDecibel")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    // The preview choir scales the two channels after the track's
    // equal-power mono pan. Represent that same pair of channel gains as
    // an equivalent mono pan and gain for independently rendered singers.
    // Adding two pan coordinates instead would leak a hard-panned track
    // into its opposite channel in quality mode.
    let (pan, gain_scale) = compose_pan(pan, f64::from(stage));
    controls.mixer.insert("pan".into(), pan.into());
    controls.mixer.insert(
        "gainDecibel".into(),
        (gain + (f64::from(attenuation) * gain_scale).max(1e-12).log10() * 20.0).into(),
    );
    controls
}

fn compose_pan(track_pan: f64, seat_pan: f64) -> (f64, f64) {
    let angle = (track_pan.clamp(-1.0, 1.0) + 1.0) * std::f64::consts::FRAC_PI_4;
    let seat_pan = seat_pan.clamp(-1.0, 1.0);
    let left = angle.cos() * (1.0 - seat_pan).sqrt();
    let right = angle.sin() * (1.0 + seat_pan).sqrt();
    let gain = left.hypot(right);
    if gain < 1e-12 {
        // Opposite hard pans have no common channel.
        return (track_pan, 0.0);
    }
    let pan = (right.atan2(left) / std::f64::consts::FRAC_PI_4 - 1.0).clamp(-1.0, 1.0);
    (pan, gain)
}

fn stable_note_seed(uuid: &str) -> u32 {
    xxhash_rust::xxh32::xxh32(uuid.as_bytes(), 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quality_pan_matches_preview_channel_gains() {
        for track in [-1.0, -0.5, 0.0, 0.5, 1.0] {
            for seat in [-1.0, -0.4, 0.0, 0.4, 1.0] {
                let (pan, gain) = compose_pan(track, seat);
                let angle = (track + 1.0) * std::f64::consts::FRAC_PI_4;
                let composed = (pan + 1.0) * std::f64::consts::FRAC_PI_4;
                let left = angle.cos() * (1.0 - seat).sqrt();
                let right = angle.sin() * (1.0 + seat).sqrt();
                assert!((gain * composed.cos() - left).abs() < 1e-12);
                assert!((gain * composed.sin() - right).abs() < 1e-12);
            }
        }
    }

    #[test]
    fn member_seed_follows_note_identity_not_index() {
        let first = stable_note_seed("note-a");
        let second = stable_note_seed("note-b");
        assert_ne!(first, second);
        let original = member_seed(12 ^ second, 2);
        let reordered = ["new", "note-a", "note-b"].map(stable_note_seed);
        assert_eq!(original, member_seed(12 ^ reordered[2], 2));
        assert_ne!(original, member_seed(12 ^ reordered[2], 3));
        assert_ne!(original, member_seed(13 ^ reordered[2], 2));
    }
}
