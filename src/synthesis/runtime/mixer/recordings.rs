use super::Controls;
use crate::{
    model::Project,
    synthesis::{audio::AudioLayer, instrumental::AudioLibrary},
};
use std::{collections::BTreeSet, ops::Range, sync::Arc};

#[derive(Default)]
pub(crate) struct RecordingMix {
    pub layers: Vec<AudioLayer>,
    pub pending: Vec<Range<usize>>,
    pub unavailable: Vec<String>,
    pub end: usize,
}

pub(crate) fn recordings(
    project: &Project,
    library: &AudioLibrary,
    solo: &BTreeSet<u64>,
) -> Result<RecordingMix, String> {
    let mut mix = RecordingMix::default();
    for track in &project.tracks {
        let Some(clip) = track.audio_clip() else {
            continue;
        };
        let start = (clip.onset_seconds * 48_000.0).round() as usize;
        let end = (clip.end_seconds() * 48_000.0).ceil() as usize;
        mix.end = mix.end.max(end);
        let controls = Controls::read(&track.mixer)?;
        if controls.mute || (!solo.is_empty() && !solo.contains(&track.id)) {
            continue;
        }
        if let Some(asset) = library.asset(&clip.path) {
            let (left, right) = controls.gains(asset.audio.layout());
            let gains = [left as f32, right as f32];
            if gains.iter().any(|gain| !gain.is_finite()) {
                return Err(format!("音轨 {} 的音量超出有效范围", track.name));
            }
            mix.layers.push(AudioLayer {
                track_id: track.id,
                audio: Arc::clone(&asset.audio),
                start_frame: start,
                frames: asset
                    .audio
                    .frames()
                    .min((clip.duration_seconds * 48_000.0).round() as usize),
                gains,
            });
        } else if let Some(error)=library.error(&clip.path) {
            // A failed file cannot become ready without a retry or relink.
            // Preserve its project coordinates, but mix its absence as silence.
            mix.unavailable.push(format!("{}: {error}",track.name));
        } else {
            mix.pending.push(start..end);
        }
    }
    Ok(mix)
}

#[cfg(test)]
mod tests{
    use super::*;
    use crate::model::{AudioClip,InstrumentalTrack,Track};
    #[test]
    fn failed_recording_no_longer_blocks_mix_and_keeps_project_clip(){
        let path=std::env::temp_dir().join(format!("rynthv-missing-{}.wav",uuid::Uuid::new_v4()));
        assert!(!path.exists());
        let clip=AudioClip{path:path.clone(),onset_seconds:1.0,duration_seconds:2.0};
        let mut project=Project::default();
        let mut track=Track::new(1);
        track.instrumental=Some(InstrumentalTrack{clip:Some(clip.clone())});
        project.tracks.push(track);
        let mut library=AudioLibrary::default();
        let ctx=eframe::egui::Context::default();
        let solo=BTreeSet::new();
        library.reconcile(&project,&ctx);
        // Before the worker's completion is polled, the clip is pending.
        let loading=recordings(&project,&library,&solo).unwrap();
        assert_eq!(loading.pending,vec![48_000..144_000]);
        assert!(loading.unavailable.is_empty());
        let deadline=std::time::Instant::now()+std::time::Duration::from_secs(5);
        while library.error(&path).is_none()&&std::time::Instant::now()<deadline{
            library.poll();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(library.error(&path).is_some());
        let failed=recordings(&project,&library,&solo).unwrap();
        assert!(failed.pending.is_empty());
        assert!(failed.layers.is_empty());
        assert_eq!(failed.unavailable.len(),1);
        assert_eq!(failed.end,144_000);
        assert_eq!(project.tracks[1].audio_clip(),Some(&clip));
        library.retry(&path,&ctx);
        assert_eq!(recordings(&project,&library,&solo).unwrap().pending,vec![48_000..144_000]);
    }
}
