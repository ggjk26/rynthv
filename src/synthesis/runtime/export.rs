use super::{Runtime, events::WakeOnExit, mixer};
use crate::{
    model::{Extra, Project, Unison, VocalEffects},
    synthesis::audio::{self, WaveFormat, WaveLayout},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ExportPart {
    Full,
    Primary,
    Secondary,
}

#[derive(Clone, Copy)]
enum AspirationMode {
    None,
    Separate,
    PrimaryOnly,
    SecondaryOnly,
}

pub struct ExportRequest {
    pub outputs: Vec<(PathBuf, Option<u64>, ExportPart)>,
    format: WaveFormat,
    processing: BTreeMap<u64, (VocalEffects, Unison)>,
}

pub(super) struct PendingQualityExport {
    request: ExportRequest,
    pub revision: u64,
    /// Audible sources proven exportable before switching kernels.
    required: BTreeSet<super::OwnerId>,
}

impl ExportRequest {
    fn targets(&self, track: u64) -> bool {
        self.outputs
            .iter()
            .any(|(_, id, _)| id.is_none_or(|id| track == id))
    }

    fn has_ensemble(&self, track: u64) -> bool {
        self.processing
            .get(&track)
            .is_some_and(|(_, unison)| unison.members > 1)
    }
}

fn add_outputs(
    outputs: &mut Vec<(PathBuf, Option<u64>, ExportPart)>,
    destination: &Path,
    stem: &str,
    track: Option<u64>,
    mode: AspirationMode,
) {
    let base = destination.join(format!("{stem}.wav"));
    let asp = destination.join(format!("{stem}_asp.wav"));
    match mode {
        AspirationMode::None => outputs.push((base, track, ExportPart::Full)),
        AspirationMode::Separate => {
            outputs.push((base, track, ExportPart::Primary));
            outputs.push((asp, track, ExportPart::Secondary));
        }
        AspirationMode::PrimaryOnly => outputs.push((base, track, ExportPart::Primary)),
        AspirationMode::SecondaryOnly => outputs.push((asp, track, ExportPart::Secondary)),
    }
}

struct ExportOptions<'a> {
    directory: &'a Path,
    stem: &'a str,
    format: WaveFormat,
    mode: AspirationMode,
    mixdown: bool,
}

impl<'a> ExportOptions<'a> {
    fn read(config: &'a Extra, has_tracks: bool) -> Result<Self, String> {
        let text = |key: &str| {
            config
                .get(key)
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
        };
        let number = |key: &str, default| {
            config
                .get(key)
                .map_or(Some(default), serde_json::Value::as_u64)
        };
        let directory = Path::new(text("destination"));
        if directory.as_os_str().is_empty() {
            return Err("请选择目标文件夹".into());
        }
        let name = text("filename").trim();
        let stem = match name.rsplit_once('.') {
            Some((stem, extension)) if extension.eq_ignore_ascii_case("wav") => stem,
            _ => name,
        };
        if stem.is_empty()
            || stem.ends_with(['.', ' '])
            || reserved_name(stem)
            || stem
                .chars()
                .any(|c| c.is_control() || "<>:\"/\\|?*".contains(c))
        {
            return Err("请输入有效的文件名称".into());
        }
        let sample_rate = match number("sampleRate", 44100) {
            Some(rate @ (44100 | 48000 | 96000)) => rate as u32,
            _ => return Err("请选择有效的采样率".into()),
        };
        let bit_depth = match number("bitDepth", 16) {
            Some(depth @ (16 | 24 | 32)) => depth as u16,
            _ => return Err("请选择有效的位深度".into()),
        };
        let virtualized = config
            .get("pseudoSurround")
            .map_or(Some(false), serde_json::Value::as_bool)
            .ok_or("导出选项 pseudoSurround 必须为布尔值")?;
        let layout = match number("numChannels", 1) {
            Some(1) => WaveLayout::Mono,
            Some(2) => WaveLayout::Stereo,
            Some(6) => WaveLayout::Surround51 { virtualized },
            Some(8) => WaveLayout::Surround71 { virtualized },
            _ => return Err("请选择有效的声道数".into()),
        };
        let mode = match config
            .get("aspirationFormat")
            .map(serde_json::Value::as_str)
        {
            None | Some(Some("" | "noAspiration")) => AspirationMode::None,
            Some(Some("separateAspiration")) => AspirationMode::Separate,
            Some(Some("onlyMain")) => AspirationMode::PrimaryOnly,
            Some(Some("onlyAspiration")) => AspirationMode::SecondaryOnly,
            _ => return Err("请选择有效的气声输出模式".into()),
        };
        let mixdown = export_mixdown(config);
        if !mixdown && !has_tracks {
            return Err("请勾选混音导出或至少一条音轨".into());
        }
        crate::synthesis::mixing_options::validate_export_bypass(config)?;
        Ok(Self {
            directory,
            stem,
            format: WaveFormat {
                sample_rate,
                layout,
                bit_depth,
            },
            mode,
            mixdown,
        })
    }
}

fn export_mixdown(config: &Extra) -> bool {
    config
        .get("exportMixDown")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(true)
}

impl ExportRequest {
    pub fn check_options(config: &Extra, has_tracks: bool) -> Result<(), String> {
        ExportOptions::read(config, has_tracks).map(|_| ())
    }

    pub fn from_project(project: &Project) -> Result<Self, String> {
        let enabled = |track: &crate::model::Track| {
            track
                .extra
                .get("renderEnabled")
                .and_then(serde_json::Value::as_bool)
                == Some(true)
        };
        let options =
            ExportOptions::read(&project.render_config, project.tracks.iter().any(enabled))?;
        match std::fs::metadata(options.directory) {
            Ok(metadata) if metadata.is_dir() => {}
            Ok(_) => return Err("导出目标路径不是文件夹".into()),
            Err(error) => {
                return Err(format!(
                    "无法访问目标文件夹 {}：{error}",
                    options.directory.display()
                ));
            }
        }
        crate::synthesis::mixing_options::validate_project_mixer(
            project.extra.get("projectMixer"),
        )?;
        for track in &project.tracks {
            crate::synthesis::mixing_options::validate_mixer(&track.mixer)
                .map_err(|error| format!("音轨 {}：{error}", track.name))?;
        }
        let mut outputs = Vec::new();
        if options.mixdown {
            add_outputs(
                &mut outputs,
                options.directory,
                &format!("{}_mixdown", options.stem),
                None,
                options.mode,
            );
        }
        for (index, track) in project
            .tracks
            .iter()
            .enumerate()
            .filter(|(_, track)| enabled(track))
        {
            let safe: String = track
                .name
                .chars()
                .map(|c| {
                    if c.is_control() || "<>:\"/\\|?*".contains(c) {
                        '_'
                    } else {
                        c
                    }
                })
                .collect();
            add_outputs(
                &mut outputs,
                options.directory,
                &format!(
                    "{}_{:02}_{}",
                    options.stem,
                    index + 1,
                    safe.trim_end_matches(['.', ' '])
                ),
                Some(track.id),
                options.mode,
            );
        }
        let bypass = project
            .render_config
            .get("bypassEffects")
            .and_then(serde_json::Value::as_bool)
            == Some(true);
        let processing = project
            .tracks
            .iter()
            .filter(|track| !track.is_instrumental())
            .filter_map(|track| {
                let effects = if bypass {
                    VocalEffects::bypassed()
                } else {
                    track.effects
                };
                (effects.active() || track.unison.members > 1)
                    .then_some((track.id, (effects, track.unison)))
            })
            .collect();
        Ok(Self {
            outputs,
            format: options.format,
            processing,
        })
    }
}

fn reserved_name(name: &str) -> bool {
    let base = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (1..=9).any(|n| base == format!("COM{n}") || base == format!("LPT{n}"))
}

impl Runtime {
    /// Headless DAW bounce uses the same resolved singers, owner cache,
    /// mixer and effects as the full editor, not the legacy one-voice CLI.
    /// Called from the isolated renderer process, never from an audio callback.
    pub fn write_daw_mix(&self, project: &Project, revision: u64, path: &Path) -> Result<bool, String> {
        if self.last_revision != Some(revision) || self.is_busy() || !self.recordings.pending.is_empty() {
            return Ok(false);
        }
        if let Some(error) = self.error.as_ref().or(self.recording_error.as_ref()) {
            return Err(error.clone());
        }
        if !self.pending_voices.is_empty() {
            return Err("DAW project contains unresolved singer assignments".into());
        }
        if let Some((_, error)) = self.failures.first() {
            return Err(error.clone());
        }
        if self.audio_duration().is_some_and(|end| !end.is_finite() || end > 600.0) {
            return Err("DAW bridge audio exceeds 600 seconds".into());
        }
        let processing = project.tracks.iter()
            .filter(|track| !track.is_instrumental())
            .filter_map(|track| (track.effects.active() || track.unison.members > 1)
                .then_some((track.id, (track.effects, track.unison))))
            .collect();
        let mix = mixer::Mix::prepare(self.export_owners.iter(), &self.solo_tracks, self.recordings.layers.iter())?;
        let rendered = mix.render_tracks(ExportPart::Full, &processing)?;
        if let Some(rendered) = rendered {
            if rendered.frames() > 48_000 * 600 {
                return Err("DAW bridge audio exceeds 600 seconds after effects".into());
            }
            audio::save_wav(path, &rendered).map_err(|e| e.to_string())?;
        } else {
            let silence = audio::RenderedAudio::new(48_000, 0.0, audio::ChannelLayout::Stereo, vec![0.0; 2])
                .map_err(|e| e.to_string())?;
            audio::save_wav(path, &silence).map_err(|e| e.to_string())?;
        }
        Ok(true)
    }

    pub fn export_ready(&self, revision: u64) -> bool {
        self.last_revision == Some(revision)
            && !self.is_exporting()
            && self.project_error.is_none()
            && self.recording_error.is_none()
            && self.recordings.pending.is_empty()
            // Missing/unresolvable singer assignments must not globally
            // block the finished vocal tracks or instrumental recordings.
            // Only active synthesis/loading still prevents an incomplete export.
            && !self.is_busy()
            && (self.export_owners.iter().any(|owner| self.audible(&owner.controls))
                || !self.recordings.layers.is_empty())
    }

    pub fn export_project(&mut self, request: ExportRequest, revision: u64) {
        if !self.export_ready(revision) {
            self.export_result = Some(Err("请等待当前工程合成完成后再导出".into()));
            return;
        }
        let mut request = request;
        let selected = self.export_owners.iter().filter(|owner| {
            request.targets(owner.controls.track_id) && self.audible(&owner.controls)
        });
        let needs_quality = self.ensembles.export_quality
            && !self.ensembles.quality_active
            && selected.clone().any(|owner| {
                request.has_ensemble(owner.controls.track_id)
                    || crate::synthesis::cpu::kernel(false) != crate::synthesis::cpu::kernel(true)
            });
        if needs_quality {
            let required = selected.map(|owner| owner.owner).collect();
            self.export_result = None;
            self.pending_quality_export = Some(PendingQualityExport {
                request,
                revision,
                required,
            });
            self.update_render_mode();
            return;
        }
        if self.ensembles.quality_active
            && let Err(error) = self.prepare_quality_mix(&mut request, &BTreeSet::new())
        {
            self.export_result = Some(Err(error));
            return;
        }
        self.write_export(request);
    }

    pub(super) fn poll_quality_export(&mut self) {
        let Some(queued) = &self.pending_quality_export else {
            return;
        };
        if self.last_revision != Some(queued.revision) || self.is_busy() {
            return;
        }
        let PendingQualityExport {
            mut request,
            required,
            ..
        } = self
            .pending_quality_export
            .take()
            .expect("quality export queued");
        if let Err(error) = self.prepare_quality_mix(&mut request, &required) {
            self.export_result = Some(Err(error));
            self.update_render_mode();
            return;
        }
        self.export_override = true;
        self.write_export(request);
        if self.export.is_none() {
            self.export_override = false;
            self.update_render_mode();
        }
    }

    fn prepare_quality_mix(
        &self,
        request: &mut ExportRequest,
        required: &BTreeSet<super::OwnerId>,
    ) -> Result<(), String> {
        if let Some(error) = &self.project_error {
            return Err(error.clone());
        }
        if let Some(error) = &self.recording_error {
            return Err(error.clone());
        }
        if !self.recordings.pending.is_empty() {
            return Err("伴奏文件尚未准备就绪，无法完成高音质导出。".into());
        }
        let published: BTreeSet<_> = self.export_owners.iter().map(|owner| owner.owner).collect();
        // Require the earlier audible groups and every member of a selected,
        // planned ensemble, including its lead. Check before writing any file.
        let ensembles = self
            .voices
            .values()
            .flat_map(|voice| voice.plan.output_controls.iter())
            .filter(|(_, controls)| {
                request.targets(controls.track_id)
                    && request.has_ensemble(controls.track_id)
                    && self.audible(controls)
            })
            .map(|(&id, _)| id);
        if let Some(missing) = required
            .iter()
            .copied()
            .chain(ensembles)
            .find(|id| !published.contains(id))
        {
            return Err(self
                .failures
                .iter()
                .find(|(id, _)| *id == missing)
                .map_or_else(
                    || format!("高音质重录未完成：音符组 {} 没有可导出的音频。", missing.0),
                    |(_, error)| format!("高音质重录失败：{error}"),
                ));
        }
        // Checking only expanded requests misses a singer whose expansion
        // was skipped altogether. Verify the expected member count against
        // the original audible owners before disabling the preview choir.
        for (&owner, controls) in &self.planner.plan().output_controls {
            if !request.targets(controls.track_id)
                || !self.audible(controls)
                || (!published.contains(&owner) && !required.contains(&owner))
            {
                continue;
            }
            let Some((_, settings)) = request.processing.get(&controls.track_id) else {
                continue;
            };
            for member in 1..usize::from(settings.members) {
                let id = self.ensembles.member_owner(owner, member);
                if !id.is_some_and(|id| published.contains(&id)) {
                    return Err(format!(
                        "高音质齐唱未完成：音符组 {} 的第 {} 名成员缺少音频。",
                        owner.0,
                        member + 1,
                    ));
                }
            }
        }
        request.processing.retain(|_, (effects, unison)| {
            *unison = Unison::default();
            effects.active()
        });
        Ok(())
    }

    fn write_export(&mut self, request: ExportRequest) {
        let owners = self.export_owners.clone();
        let recordings = self.recordings.layers.clone();
        let solo = self.solo_tracks.clone();
        let repaint = self.repaint.clone();
        let (tx, rx) = mpsc::sync_channel(1);
        self.export_result = None;
        match thread::Builder::new()
            .name("audio-export".into())
            .spawn(move || {
                let _wake = WakeOnExit(repaint);
                let sender = tx;
                let result = (|| {
                    // Validate all selected sources before writing the first file.
                    let mut sources = Vec::new();
                    for target in request.outputs.chunk_by(|a, b| a.1 == b.1) {
                        let track = target[0].1;
                        let stems = owners
                            .iter()
                            .filter(|owner| track.is_none_or(|id| owner.controls.track_id == id));
                        let backing = recordings
                            .iter()
                            .filter(|layer| track.is_none_or(|id| layer.track_id == id));
                        let mix = mixer::Mix::prepare(stems, &solo, backing)?;
                        for (path, _, part) in target {
                            if let Some(audio) = mix.render_tracks(*part, &request.processing)? {
                                sources.push((path, audio));
                            }
                        }
                    }
                    if sources.is_empty() {
                        return Err("所选音轨均没有可导出的音频。".into());
                    }
                    let mut written = Vec::new();
                    for (path, audio) in sources {
                        audio::save_wav_as(path, &audio, request.format)
                            .map_err(|e| format!("{e}（此前已完成 {} 个文件）", written.len()))?;
                        written.push(path.clone());
                    }
                    Ok(written)
                })();
                let _ = sender.send(result);
            }) {
            Ok(_) => self.export = Some(rx),
            Err(error) => self.export_result = Some(Err(format!("无法启动音频导出：{error}"))),
        }
    }
}
