//! Mix only completely available timeline blocks. Missing synthesis is never
//! inferred to be silence, including gaps inside an owner's requested span.

mod spans;

use super::{Controls, native_bound};
use crate::synthesis::{
    audio::{
        LiveAudio, RenderedAudio,
        live::{LIVE_BLOCK_FRAMES, LIVE_CHANNELS, LIVE_SAMPLE_RATE},
    },
    plan::{OwnerId, RenderPlan},
};
use spans::ReadySpans;
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
    sync::Arc,
};

struct Owner {
    coverage: Range<usize>,
    controls: Controls,
    ready: ReadySpans,
    completed: Option<Arc<RenderedAudio>>,
}

struct LiveTrack {
    source: Option<Arc<LiveAudio>>,
    owners: BTreeMap<OwnerId, Owner>,
}

pub(crate) type TrackSources = Arc<BTreeMap<u64, Arc<LiveAudio>>>;

pub(crate) struct LiveMixer {
    tracks: BTreeMap<u64, LiveTrack>,
    owners: BTreeMap<OwnerId, u64>,
    sources: TrackSources,
}

impl LiveMixer {
    pub(crate) fn new(plan: &RenderPlan, solo: &BTreeSet<u64>) -> Result<Self, String> {
        let mut subsets = BTreeMap::<u64, RenderPlan>::new();
        let mut owners = BTreeMap::new();
        for (&id, request) in &plan.requests {
            let output = plan
                .output_controls
                .get(&id)
                .ok_or_else(|| format!("音符组 {} 缺少混音控制", id.0))?;
            let subset = subsets.entry(output.track_id).or_default();
            subset.requests.insert(id, request.clone());
            subset.output_controls.insert(id, output.clone());
            owners.insert(id, output.track_id);
        }
        let tracks: BTreeMap<_, _> = subsets
            .into_iter()
            .map(|(id, plan)| LiveTrack::new(&plan, solo).map(|live| (id, live)))
            .collect::<Result<_, _>>()?;
        let sources = Arc::new(
            tracks
                .iter()
                .filter_map(|(&id, track)| track.source().map(|source| (id, source)))
                .collect(),
        );
        Ok(Self {
            tracks,
            owners,
            sources,
        })
    }

    pub(crate) fn source(&self) -> Option<TrackSources> {
        (!self.sources.is_empty()).then(|| self.sources.clone())
    }

    fn track(&self, id: OwnerId) -> Option<&LiveTrack> {
        self.tracks.get(self.owners.get(&id)?)
    }
    fn track_mut(&mut self, id: OwnerId) -> Option<&mut LiveTrack> {
        self.tracks.get_mut(self.owners.get(&id)?)
    }

    pub(crate) fn publish_for(
        &mut self,
        ids: &[OwnerId],
        audio: Arc<RenderedAudio>,
    ) -> Result<(), String> {
        let mut groups = BTreeMap::<u64, Vec<OwnerId>>::new();
        for &id in ids {
            if let Some(&track) = self.owners.get(&id) {
                groups.entry(track).or_default().push(id);
            }
        }
        for (track, owners) in groups {
            self.tracks
                .get_mut(&track)
                .expect("track owns group")
                .publish_for(&owners, audio.clone())?;
        }
        Ok(())
    }

    pub(crate) fn complete(
        &mut self,
        id: OwnerId,
        audio: Arc<RenderedAudio>,
    ) -> Result<(), String> {
        self.track_mut(id)
            .map_or(Ok(()), |track| track.complete(id, audio))
    }
    pub(crate) fn prepared(&mut self, id: OwnerId, model: Range<i64>) -> Result<(), String> {
        self.track_mut(id)
            .map_or(Ok(()), |track| track.prepared(id, model))
    }
    pub(crate) fn fail(&mut self, id: OwnerId) -> Result<(), String> {
        self.track_mut(id).map_or(Ok(()), |track| track.fail(id))
    }
    pub(crate) fn needs(&self, id: OwnerId, seconds: f64) -> bool {
        self.track(id).is_some_and(|track| track.needs(id, seconds))
    }
    pub(crate) fn next_needed(&self, id: OwnerId, seconds: f64) -> Option<f64> {
        self.track(id)?.next_needed(id, seconds)
    }
}

impl LiveTrack {
    pub(crate) fn new(plan: &RenderPlan, solo_tracks: &BTreeSet<u64>) -> Result<Self, String> {
        let mut owners = BTreeMap::new();
        let mut total_frames = 0;
        for (id, request) in &plan.requests {
            let coverage = request.coverage;
            if coverage.sample_rate == 0 || coverage.sample_end.0 < coverage.sample_start.0 {
                return Err(format!("音符组 {} 的音频覆盖范围无效", id.0));
            }
            let coverage = native_bound(coverage.sample_start.0, coverage.sample_rate)?
                ..native_bound(coverage.sample_end.0, coverage.sample_rate)?;
            let output = plan
                .output_controls
                .get(id)
                .ok_or_else(|| format!("音符组 {} 缺少混音控制", id.0))?;
            let controls = Controls::read(&output.mixer)
                .map_err(|error| format!("音轨 {}：{error}", output.track_id))?;
            if controls.solo != solo_tracks.contains(&output.track_id) {
                return Err(format!(
                    "音轨 {} 的独奏状态与项目混音快照不一致",
                    output.track_id
                ));
            }
            if coverage.is_empty()
                || output.reference_muted
                || controls.mute
                || (!solo_tracks.is_empty() && !controls.solo)
            {
                continue;
            }
            total_frames = total_frames.max(coverage.end);
            owners.insert(
                *id,
                Owner {
                    coverage,
                    controls,
                    ready: ReadySpans::default(),
                    completed: None,
                },
            );
        }
        let source = (total_frames > 0).then(|| Arc::new(LiveAudio::new(total_frames)));
        let mixer = Self { source, owners };
        // Regions with no audible dependency are known immediately, even when
        // an earlier/later owner is still preparing its acoustic context.
        mixer.publish_blocks(0..total_frames)?;
        Ok(mixer)
    }

    pub(crate) fn source(&self) -> Option<Arc<LiveAudio>> {
        self.source.clone()
    }

    /// Equivalent inputs share one numerical result. Update every matching
    /// owner before mixing so a seam replacement cannot briefly combine the
    /// new contribution from one instance with the old contribution of another.
    pub(crate) fn publish_for(
        &mut self,
        ids: &[OwnerId],
        audio: Arc<RenderedAudio>,
    ) -> Result<(), String> {
        let mut dirty: Option<Range<usize>> = None;
        for id in ids {
            let Some(owner) = self.owners.get_mut(id) else {
                continue;
            };
            let range = owner
                .ready
                .insert_audio(Arc::clone(&audio), &owner.coverage)?;
            if !range.is_empty() {
                dirty = Some(match dirty {
                    Some(previous) => previous.start.min(range.start)..previous.end.max(range.end),
                    None => range,
                });
            }
        }
        match dirty {
            Some(range) => self.publish_blocks(range),
            None => Ok(()),
        }
    }

    /// Completing an owner confirms that requested coverage outside the
    /// actual voice result is silent. Publish once after both updates, never
    /// expose a temporary all-silent version of already available PCM.
    pub(crate) fn complete(
        &mut self,
        id: OwnerId,
        audio: Arc<RenderedAudio>,
    ) -> Result<(), String> {
        let Some(owner) = self.owners.get_mut(&id) else {
            return Ok(());
        };
        if owner
            .completed
            .as_ref()
            .is_some_and(|old| Arc::ptr_eq(old, &audio))
        {
            return Ok(());
        }
        let range = owner.coverage.clone();
        let mut ready = ReadySpans::default();
        ready.insert_silence(range.clone());
        ready.insert_audio(Arc::clone(&audio), &range)?;
        owner.ready = ready;
        owner.completed = Some(audio);
        self.publish_blocks(range)
    }

    fn fail(&mut self, id: OwnerId) -> Result<(), String> {
        let Some(owner) = self.owners.get_mut(&id) else {
            return Ok(());
        };
        let range = owner.coverage.clone();
        owner.ready = ReadySpans::default();
        owner.completed = None;
        owner.ready.insert_silence(range.clone());
        self.publish_blocks(range)
    }

    /// The prepared model's exact native sample range proves the silence
    /// outside it. Intersect with the mixer's own converted coverage bounds so
    /// independently rounded project seconds cannot leave a sample pending.
    pub(crate) fn prepared(&mut self, id: OwnerId, model: Range<i64>) -> Result<(), String> {
        let Some(owner) = self.owners.get_mut(&id) else {
            return Ok(());
        };
        if model.end < model.start {
            return Err(format!("音符组 {} 的模型采样范围无效", id.0));
        }
        let start = usize::try_from(model.start.max(0)).map_err(|_| "模型开始位置超出地址范围")?;
        let end = usize::try_from(model.end.max(0)).map_err(|_| "模型结束位置超出地址范围")?;
        let before = owner.coverage.start..owner.coverage.end.min(start);
        let after = owner.coverage.start.max(end)..owner.coverage.end;
        // Set both regions before mixing either boundary block. A short model
        // can have both silent sides inside the very same playback block.
        owner.ready.insert_silence(before.clone());
        owner.ready.insert_silence(after.clone());
        self.publish_blocks(before)?;
        self.publish_blocks(after)
    }

    /// Whether this owner prevents the requested half-second block playing.
    pub(crate) fn needs(&self, id: OwnerId, seconds: f64) -> bool {
        let Some(owner) = self.owners.get(&id) else {
            return false;
        };
        let frame = frame_at(seconds);
        let start = frame / LIVE_BLOCK_FRAMES * LIVE_BLOCK_FRAMES;
        let range = intersection(
            &(start..start.saturating_add(LIVE_BLOCK_FRAMES)),
            &owner.coverage,
        );
        !range.is_empty() && owner.ready.first_missing(range).is_some()
    }

    /// Find this owner's next unresolved interval in playback order, then
    /// wrap to an earlier gap so background work eventually completes.
    pub(crate) fn next_needed(&self, id: OwnerId, seconds: f64) -> Option<f64> {
        let owner = self.owners.get(&id)?;
        let frame = frame_at(seconds);
        let start = (frame / LIVE_BLOCK_FRAMES * LIVE_BLOCK_FRAMES)
            .clamp(owner.coverage.start, owner.coverage.end);
        owner
            .ready
            .first_missing(start..owner.coverage.end)
            .or_else(|| owner.ready.first_missing(owner.coverage.start..start))
            .map(|frame| frame as f64 / f64::from(LIVE_SAMPLE_RATE))
    }

    fn publish_blocks(&self, dirty: Range<usize>) -> Result<(), String> {
        let Some(source) = &self.source else {
            return Ok(());
        };
        if dirty.is_empty() {
            return Ok(());
        }
        let end = dirty.end.min(source.total_frames());
        let first_block = dirty.start / LIVE_BLOCK_FRAMES;
        let last_block = end.div_ceil(LIVE_BLOCK_FRAMES);
        if first_block >= last_block {
            return Ok(());
        }
        // Include the whole boundary blocks: overlapping owners outside the
        // dirty sample interval still contribute to those blocks.
        let affected = first_block * LIVE_BLOCK_FRAMES
            ..last_block.saturating_mul(LIVE_BLOCK_FRAMES).min(source.total_frames());
        let candidates: Vec<_> = self.owners.values()
            .filter(|owner| !intersection(&owner.coverage, &affected).is_empty())
            .collect();
        let mut relevant = Vec::with_capacity(candidates.len());
        for index in first_block..last_block {
            let start = index * LIVE_BLOCK_FRAMES;
            let frames = source.block_frames(index).ok_or("混音块超出项目范围")?;
            let range = start..start + frames;
            relevant.clear();
            relevant.extend(candidates.iter().copied()
                .filter(|owner| !intersection(&owner.coverage, &range).is_empty()));
            if relevant.iter().any(|owner| {
                owner
                    .ready
                    .first_missing(intersection(&owner.coverage, &range))
                    .is_some()
            }) {
                continue;
            }
            if relevant
                .iter()
                .all(|owner| !owner.ready.has_audio(range.clone()))
            {
                source.silence(index).map_err(|error| error.to_string())?;
                continue;
            }
            let mut samples = vec![0.0; frames * LIVE_CHANNELS];
            // Preserve BTreeMap owner order and the original PCM arithmetic.
            for owner in &relevant {
                owner.ready.mix_into(&range, &owner.controls, &mut samples);
            }
            source
                .publish(index, samples.into())
                .map_err(|error| error.to_string())?;
        }
        Ok(())
    }
}

fn intersection(left: &Range<usize>, right: &Range<usize>) -> Range<usize> {
    left.start.max(right.start)..left.end.min(right.end)
}

fn frame_at(seconds: f64) -> usize {
    if seconds.is_finite() {
        (seconds.max(0.0) * f64::from(LIVE_SAMPLE_RATE)).floor() as usize
    } else {
        0
    }
}
