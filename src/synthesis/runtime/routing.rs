use super::{Runtime, voices::VoiceSlot, worker};
use crate::{
    model::{GroupRef, Project, Track},
    synthesis::{
        plan::{OwnerId, RenderPlan},
        settings::VoiceSelection,
    },
};
use std::collections::{BTreeMap, BTreeSet};

impl Runtime {
    pub fn resolve_voice(
        &self,
        track: &Track,
        reference: &GroupRef,
    ) -> Result<Option<VoiceSelection>, String> {
        if track.is_instrumental() {
            return Ok(None);
        }
        match self.library.catalog() {
            Some(catalog) => catalog.resolve(&track.main_ref.database, &reference.database),
            None => {
                let db =
                    crate::model::singer_database(&track.main_ref.database, &reference.database);
                let assigned = ["id", "name"].iter().any(|key| {
                    db.get(key)
                        .and_then(serde_json::Value::as_str)
                        .is_some_and(|s| !s.is_empty())
                });
                if assigned && !self.library.is_scanning() {
                    Err(self
                        .library
                        .settings_error()
                        .or_else(|| self.library.catalog_error())
                        .unwrap_or("请设置 databases 目录以加载音轨歌手")
                        .to_owned())
                } else {
                    Ok(None)
                }
            }
        }
    }

    fn reconcile_voices(&mut self, project: &Project) {
        self.routes.clear();
        self.binding_errors.clear();
        self.pending_voices.clear();
        let mut required = BTreeSet::new();
        for track in &project.tracks {
            if track.is_instrumental() {
                continue;
            }
            for reference in track.references() {
                match self.resolve_voice(track, reference) {
                    Ok(Some(key)) => {
                        required.insert(key.clone());
                        self.routes.insert(OwnerId(reference.id), key);
                    }
                    Ok(None) => {
                        let database = crate::model::singer_database(
                            &track.main_ref.database,
                            &reference.database,
                        );
                        if ["id", "name"].iter().any(|key| {
                            database
                                .get(key)
                                .and_then(serde_json::Value::as_str)
                                .is_some_and(|s| !s.is_empty())
                        }) {
                            self.pending_voices.insert(OwnerId(reference.id));
                        }
                    }
                    Err(error) => {
                        self.binding_errors
                            .insert(OwnerId(reference.id), format!("{}：{error}", track.name));
                    }
                }
            }
        }
        // Models are shared across tracks, but only while referenced by this project.
        self.voices.retain(|key, _| required.contains(key));
        for key in required {
            if self.voices.contains_key(&key) {
                continue;
            }
            let worker = (|| {
                let entry = self.library.entry(&key).ok_or("声库不在当前目录中")?;
                let dictionaries = self.dictionaries().map(|path| {
                    if path.is_dir() {
                        Ok(path.to_owned())
                    } else {
                        Err(format!("配置的词典目录无效：{}", path.display()))
                    }
                }).transpose()?;
                worker::Worker::spawn(
                    entry.directory.clone(),
                    dictionaries,
                    self.library.settings.voice_resources(),
                    self.library.settings.vocoder_override(&key).map(std::path::Path::to_path_buf),
                    self.repaint.clone(),
                )
            })();
            let slot = VoiceSlot::new(worker);
            if let Some(worker) = &slot.worker {
                worker.send(worker::Command::Demand {
                    seconds: self.desired_seconds,
                    playing: self.desired_playing,
                    seek: true,
                });
            }
            self.voices.insert(key, slot);
        }
    }

    pub fn sync_project(&mut self, project: &Project, revision: u64) {
        if self.pending_quality_export.as_ref().is_some_and(|queued| queued.revision != revision) {
            self.pending_quality_export = None;
            self.export_result = Some(Err("工程在高音质导出准备期间发生更改，请重新导出。".into()));
            self.update_render_mode();
        }
        self.instrumentals.reconcile(project, &self.repaint);
        if self.last_revision == Some(revision)
            && self.last_audio_generation == self.instrumentals.generation
        {
            return;
        }
        self.reconcile_voices(project);
        let identities: BTreeMap<_, _> = self
            .routes
            .iter()
            .filter_map(|(&owner, key)| {
                self.inventory(key)
                    .map(|voice| (owner, voice.content_hash.clone()))
            })
            .collect();
        self.metronome.update(project);
        self.planner
            .update_with_kernel(project, revision, crate::synthesis::cpu::kernel(self.ensembles.quality_active),
                |owner| identities.get(&owner).cloned());
        self.sync_visuals();
        self.sync_phonemes();
        let solo = crate::synthesis::mixing_options::validate_project_mixer(
            project.extra.get("projectMixer"),
        )
        .and_then(|()| {
            project
                .tracks
                .iter()
                .try_fold(BTreeSet::new(), |mut solo, track| {
                    crate::synthesis::mixing_options::validate_mixer(&track.mixer)
                        .map_err(|error| format!("音轨 {}：{error}", track.name))?;
                    match track.mixer.get("solo").and_then(serde_json::Value::as_bool) {
                        Some(true) => {
                            solo.insert(track.id);
                        }
                        Some(false) => {}
                        None => {
                            return Err(format!("音轨 {} 的独奏字段缺失或类型无效。", track.name));
                        }
                    }
                    Ok(solo)
                })
        });
        self.last_revision = Some(revision);
        self.last_audio_generation = self.instrumentals.generation;
        self.request_serial = self.request_serial.wrapping_add(1);
        self.project_error = None;
        match solo {
            Ok(solo) => self.solo_tracks = solo,
            Err(error) => {
                self.project_error = Some(error);
                self.recordings = super::mixer::RecordingMix::default();
                for voice in self.voices.values_mut() {
                    if let Some(worker) = &voice.worker {
                        worker.send(worker::Command::Reset);
                    }
                    voice.live = None;
                    voice.source_reported = false;
                    voice.owners.clear();
                    voice.waiting = false;
                    voice.stats = Default::default();
                    voice.failures.clear();
                    voice.progress = None;
                    voice.plan = RenderPlan::default();
                    voice.revision = self.request_serial;
                }
                self.piano = None;
                self.source_end_seconds.set(0.0);
                self.playback.clear();
                self.aggregate_voices();
                return;
            }
        }
        self.prepare_effects(project);
        self.dispatch_voices(project);
        self.aggregate_voices();
        self.prepare_recordings(project);
        self.prepare_piano(project);
        self.refresh_playback();
    }

    fn dispatch_voices(&mut self, project: &Project) {
        let mut ensembles = self.expand_ensembles(project);
        let plan = self.planner.plan();
        for (key, voice) in &mut self.voices {
            let mut requests: BTreeMap<_, _> = plan
                .requests
                .iter()
                .filter(|(id, _)| self.routes.get(id) == Some(key))
                .map(|(&id, r)| (id, r.clone()))
                .collect();
            let mut output_controls: BTreeMap<_, _> = plan
                .output_controls
                .iter()
                .filter(|(id, _)| requests.contains_key(id))
                .map(|(&id, c)| (id, c.clone()))
                .collect();
            for (request, controls) in ensembles.remove(key).into_iter().flatten() {
                output_controls.insert(request.owner, controls);
                requests.insert(request.owner, request);
            }
            let unchanged = voice.solo == self.solo_tracks
                && voice.plan.output_controls == output_controls
                && voice.plan.requests.len() == requests.len()
                && requests.iter().all(|(id, r)| {
                    voice
                        .plan
                        .requests
                        .get(id)
                        .is_some_and(|old| old.epoch == r.epoch)
                });
            if unchanged {
                continue;
            }
            let subset = RenderPlan {
                changes: plan
                    .changes
                    .iter()
                    .filter(|c| {
                        requests.contains_key(&c.owner)
                            || voice.plan.requests.contains_key(&c.owner)
                    })
                    .cloned()
                    .collect(),
                obsolete_clear: plan
                    .obsolete_clear
                    .iter()
                    .filter(|(id, _)| voice.plan.requests.contains_key(id))
                    .map(|(&id, &c)| (id, c))
                    .collect(),
                requests,
                output_controls,
            };
            voice.revision = self.request_serial;
            voice.solo = self.solo_tracks.clone();
            voice.live = None;
            voice.source_reported = false;
            voice.owners.clear();
            voice.failures.clear();
            voice.stats = Default::default();
            voice.progress = None;
            if voice.ready {
                voice.error = None;
            }
            // Dispatch only after the inventory supplies a model identity.
            if let Some(worker) = &voice.worker
                && !matches!(voice.state, super::VoiceState::Loading)
            {
                voice.waiting = worker.send(worker::Command::Plan {
                    plan: subset.clone(),
                    revision: voice.revision,
                    solo_tracks: self.solo_tracks.clone(),
                });
            }
            voice.plan = subset;
        }
    }
}
