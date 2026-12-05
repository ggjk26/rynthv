use super::App;
use crate::model::{AudioClip, EntityId};
use eframe::egui::Context;
use std::path::PathBuf;

pub struct AudioImport {
    pub track: EntityId,
    path: PathBuf,
    onset: f64,
}

impl App {
    pub fn add_instrumental_track(&mut self) -> EntityId {
        let lang = self.preferences.language;
        let label = lang.text("伴奏", "Instrumental", "伴奏");
        let name = format!("{label} {}", self.editor.project.tracks.len() + 1);
        self.editor.add_instrumental_track(name)
    }

    pub fn import_audio(&mut self, target: Option<EntityId>, ctx: &Context) {
        crate::ui::phonemes::phoneme_deactivate(self);
        let Some(path) = rfd::FileDialog::new()
            .set_title(self.preferences.language.text("导入伴奏", "Import instrumental audio", "伴奏をインポート"))
            .add_filter(self.preferences.language.text("音频文件", "Audio files", "オーディオファイル"), &["wav", "mp3", "flac", "ogg", "aif", "aiff"])
            .pick_file()
        else {
            return;
        };
        self.commit_lyric();
        self.editor.finish();
        let track = target.unwrap_or_else(|| self.add_instrumental_track());
        self.begin_audio_import(track, path, ctx);
    }

    pub fn reload_audio(&mut self, track: EntityId, ctx: &Context) {
        if let Some(path) = self
            .editor
            .project
            .tracks
            .iter()
            .find(|t| t.id == track)
            .and_then(|t| t.audio_clip())
            .map(|c| c.path.clone())
        {
            self.begin_audio_import(track, path, ctx);
        }
    }

    fn begin_audio_import(&mut self, track: EntityId, path: PathBuf, ctx: &Context) {
        let onset = self
            .editor
            .project
            .tracks
            .iter()
            .find(|t| t.id == track)
            .and_then(|t| t.audio_clip())
            .map_or(0.0, |c| c.onset_seconds);
        self.synthesis.instrumentals.begin_import(path.clone(), ctx);
        self.audio_import = Some(AudioImport { track, path, onset });
        self.status = self.preferences.language.text("正在导入伴奏…", "Importing instrumental audio…", "伴奏をインポート中…").into();
    }

    pub(super) fn poll_audio_import(&mut self) {
        let Some(import) = &self.audio_import else {
            return;
        };
        if !self
            .editor
            .project
            .tracks
            .iter()
            .any(|t| t.id == import.track && t.is_instrumental())
        {
            self.audio_import = None;
            self.synthesis.instrumentals.finish_import();
            self.status.clear();
            return;
        }
        if let Some(error) = self.synthesis.instrumentals.error(&import.path) {
            self.error = Some(error.to_owned());
            self.audio_import = None;
            self.synthesis.instrumentals.finish_import();
            self.status = self.preferences.language.text("伴奏导入失败", "Instrumental import failed", "伴奏のインポートに失敗しました").into();
            return;
        }
        let Some(asset) = self.synthesis.instrumentals.asset(&import.path) else {
            return;
        };
        // Never combine completion with an unrelated in-progress gesture.
        if self.editor.is_editing() {
            return;
        }
        let duration = asset.audio.duration_seconds();
        let import = self.audio_import.take().unwrap();
        self.editor.set_audio_clip(
            import.track,
            Some(AudioClip {
                path: import.path,
                onset_seconds: import.onset,
                duration_seconds: duration,
            }),
        );
        self.synthesis.instrumentals.finish_import();
        self.status = self.preferences.language.text("伴奏已导入，可拖动片段调整位置", "Instrumental imported; drag the clip to reposition it", "伴奏をインポートしました。クリップをドラッグして位置を調整できます").into();
    }
}
