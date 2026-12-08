mod instrumental;
mod daw;
mod midi;
mod phoneme_freeze;
mod voice;
pub use midi::{MidiImport, MidiImportMode, MidiImportPhase};

use crate::{
    editor::Editor,
    model::*,
    storage, synthesis,
    ui::{self, settings::UiLanguage, state::ViewState},
};
use eframe::egui::*;
use std::{
    collections::BTreeSet,
    path::PathBuf,
    time::{Duration, Instant},
};

#[derive(Clone, Copy)]
pub enum FileAction {
    New,
    Open,
    ImportMidi,
    Close,
}
pub struct App {
    pub editor: Editor,
    pub daw: Option<daw::DawEditor>,
    pub synthesis: synthesis::runtime::Runtime,
    pub view: ViewState,
    pub preferences: ui::settings::Preferences,
    pub graphics: ui::settings::GraphicsInfo,
    pub path: Option<PathBuf>,
    pub error: Option<String>,
    pub settings: bool,
    pub voice_manager: bool,
    pub about: bool,
    pub cpu_tool: ui::cpu_tool::Tool,
    pub decoration: Option<ui::pitch_decoration::Draft>,
    pub piano_tool: ui::piano::Tool,
    pub piano_anchor: ui::piano::AnchorSelection,
    pub parameter_lane: ui::lanes::ParameterSelection,
    pub phoneme_editing: ui::phonemes::PhonemeEditing,
    pub show_pitch: bool,
    pub show_waveform: bool,
    pub show_retakes: bool,
    pub show_time_tracks: bool,
    pub piano_collapsed: bool,
    pub piano_audition: ui::piano::KeyboardAudition,
    pub view_pan: ui::view_pan::ViewPan,
    pub selected_tracks: BTreeSet<EntityId>,
    pub selected_groups: BTreeSet<EntityId>,
    /// UI gesture flag: while dragging the playing ruler the editor retains
    /// its playing state, but the audio device is stopped until release.
    pub scrubbing_playhead: bool,
    pub gesture: Option<ui::piano::Gesture>,
    pub group_gesture: Option<ui::group_edit::GroupGesture>,
    pub audio_drag: Option<ui::instrumental::AudioDrag>,
    pub audio_import: Option<instrumental::AudioImport>,
    pub midi_import: Option<MidiImport>,
    pub vocal_midi: ui::settings::VocalMidiTool,
    pub vocal_midi_clip: Option<ui::settings::ClipVocalMidi>,
    pub rename: Option<ui::rename::Rename>,
    pub time_edit: Option<ui::time_edit::TimeEdit>,
    pub bpm_edit: Option<ui::tempo_input::BpmEdit>,
    pub lyric: Option<ui::piano::LyricEdit>,
    pub phoneme_text: Option<ui::piano::PhonemeTextEdit>,
    pub fill_lyrics: Option<ui::fill_lyrics::FillLyrics>,
    pub pending: Option<FileAction>,
    pub allow_close: bool,
    pub status: String,
    settings_path: Option<PathBuf>,
    last_layout: String,
    last_preferences: String,
    last_persist: Instant,
}
impl App {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        path: Option<PathBuf>,
        backend: ui::settings::GraphicsBackend,
        preferences: ui::settings::Preferences,
        preferences_error: Option<String>,
    ) -> Self {
        ui::theme::install(&cc.egui_ctx);
        egui_extras::install_image_loaders(&cc.egui_ctx);
        let mut error = ui::theme::fonts(&cc.egui_ctx).err();
        let settings_path = match rynthv::platform::config_directory() {
            Ok(directory) => Some(directory.join("workspace.json")),
            Err(message) => {
                error = Some(message);
                None
            }
        };
        let mut view = ViewState::default();
        if let Some(path) = settings_path.as_ref().filter(|path| path.exists()) {
            match std::fs::read(path)
                .map_err(|e| e.to_string())
                .and_then(|b| serde_json::from_slice::<ViewState>(&b).map_err(|e| e.to_string()))
            {
                Ok(mut v) if v.valid() => {
                    for l in &mut v.lanes {
                        l.id = new_id();
                    }
                    view = v;
                }
                Ok(_) => error = Some("保存的工作区尺寸或结构无效，已重置布局".into()),
                Err(e) => error = Some(format!("无法读取工作区：{e}")),
            }
        }
        error = preferences_error.or(error);
        preferences.apply(&cc.egui_ctx);
        synthesis::tuning::configure(&preferences.tuning);
        // Scan bundled and external interpreters at startup without importing Torch.
        // Actual dependency/device checks remain on the background worker.
        for path in preferences.vocal_midi_qwen.discovered_python_paths() {
            eprintln!("Discovered vocal MIDI Python: {}", path.display());
        }
        // Start device discovery while the editor loads, rather than blocking
        // the first large acoustic projection on Python/Torch startup.
        if synthesis::tuning::active().backend != synthesis::tuning::Backend::Cpu {
            synthesis::inference::affine::device::probe();
        }
        cc.egui_ctx
            .options_mut(|options| options.zoom_with_keyboard = false);
        let last_preferences =
            serde_json::to_string_pretty(&preferences).expect("valid interface preferences");
        let graphics = ui::settings::GraphicsInfo::from_context(
            cc,
            backend,
            preferences.graphics_backend,
        );
        let mut app = Self {
            editor: Editor::new(Self::blank_project(preferences.language)),
            daw: None,
            synthesis: synthesis::runtime::Runtime::new(cc.egui_ctx.clone()),
            view,
            preferences,
            graphics,
            path: None,
            error,
            settings: false,
            voice_manager: false,
            about: false,
            cpu_tool: ui::cpu_tool::Tool::default(),
            decoration: None,
            piano_tool: ui::piano::Tool::NoteSelect,
            piano_anchor: ui::piano::AnchorSelection::default(),
            parameter_lane: ui::lanes::ParameterSelection::default(),
            phoneme_editing: ui::phonemes::PhonemeEditing::default(),
            show_pitch: true,
            show_waveform: true,
            show_retakes: true,
            show_time_tracks: true,
            piano_collapsed: false,
            piano_audition: ui::piano::KeyboardAudition::default(),
            view_pan: ui::view_pan::ViewPan::default(),
            selected_tracks: BTreeSet::new(),
            selected_groups: BTreeSet::new(),
            scrubbing_playhead: false,
            gesture: None,
            group_gesture: None,
            audio_drag: None,
            audio_import: None,
            midi_import: None,
            vocal_midi: Default::default(),
            vocal_midi_clip: None,
            rename: None,
            time_edit: None,
            bpm_edit: None,
            lyric: None,
            phoneme_text: None,
            fill_lyrics: None,
            pending: None,
            allow_close: false,
            status: String::new(),
            settings_path,
            last_layout: String::new(),
            last_preferences,
            last_persist: Instant::now(),
        };
        if let Some(path) = path {
            app.open_path(path);
        }
        app
    }
    pub fn open_path(&mut self, path: PathBuf) {
        ui::phonemes::phoneme_deactivate(self);
        ui::piano::cancel_audition(self);
        self.midi_import = None;
        match storage::load(&path) {
            Ok(project) => {
                self.vocal_midi_clip = None;
                self.editor = Editor::new(project);
                self.synthesis.reset_project();
                self.path = Some(path);
                self.gesture = None;
                self.selected_tracks.clear();
        self.selected_groups.clear();
                self.piano_anchor = ui::piano::AnchorSelection::default();
                self.parameter_lane = ui::lanes::ParameterSelection::default();
                self.phoneme_editing = ui::phonemes::PhonemeEditing::default();
                self.group_gesture = None;
                self.audio_drag = None;
                self.audio_import = None;
                self.view_pan = ui::view_pan::ViewPan::default();
                self.rename = None;
                self.time_edit = None;
                self.bpm_edit = None;
                self.lyric = None;
                self.phoneme_text = None;
                self.fill_lyrics = None;
                let reference = self.editor.active_ref();
                let first = reference.and_then(|r| {
                    self.editor.notes().iter().find_map(|n| {
                        r.note_range(n)
                            .map(|(start, _)| (start, n.pitch.saturating_add(r.pitch_offset)))
                    })
                });
                let start = beats(first.map_or_else(
                    || reference.map_or(0, |r| r.blick_absolute_begin),
                    |(start, _)| start,
                ))
                .floor()
                .max(0.0);
                self.view.arrangement.start = start;
                self.view.piano.start = start;
                if reference
                    .and_then(GroupRef::system_pitch_curve)
                    .is_some_and(|curve| !curve.points.is_empty())
                {
                    let pitch = AutomationTarget::Parameter(Parameter::Pitch);
                    if let Some(lane) = self.view.lanes.iter_mut().find(|lane| lane.foreground == pitch) {
                        lane.visible = true;
                    } else if self.view.lanes.len() < 16 {
                        self.view.lanes.push(ui::state::Lane::new());
                    }
                }
                if let Some((_, pitch)) = first {
                    self.view.top_pitch = pitch.saturating_add(9).clamp(12, 127) as f32;
                }
                if let Some(daw)=self.daw.as_mut() { daw.blocked=false; self.path=None; self.publish_daw(true); }
            }
            Err(e) => self.error = Some(e),
        }
    }
    fn finish_project_edits(&mut self) {
        ui::phonemes::phoneme_deactivate(self);
        ui::piano::cancel_audition(self);
        ui::tempo_input::finish(self);
        self.commit_lyric();
        self.commit_phoneme_text();
        self.editor.finish();
    }

    pub fn save_project(&mut self, save_as: bool) -> bool {
        self.finish_project_edits();
        if self.daw.is_some() && !save_as {
            if !self.publish_daw(true) { return false; }
            self.editor.mark_saved();
            self.status=self.preferences.language.text("已保存到宿主状态","Saved to host state","ホスト状態に保存しました").into();
            return true;
        }
        let lang = self.preferences.language;
        let path = if save_as || self.path.as_deref().is_none_or(|path| !storage::is_native_path(path)) {
            rfd::FileDialog::new()
                .add_filter(lang.text("RynthV 工程", "RynthV project", "RynthV プロジェクト"), &["rvp"])
                .set_file_name(self.project_file_name("rvp"))
                .save_file()
        } else {
            self.path.clone()
        };
        let Some(mut path) = path else {
            return false;
        };
        if !storage::is_native_path(&path) {
            path.set_extension("rvp");
        }
        match storage::save(&path, &self.editor.project) {
            Ok(()) => {
                self.editor.mark_saved();
                self.path = Some(path);
                self.status = self.preferences.language.text("工程已保存", "Project saved", "プロジェクトを保存しました").into();
                true
            }
            Err(e) => {
                self.error = Some(e);
                false
            }
        }
    }
    fn project_file_name(&self, extension: &str) -> String {
        let stem = self.path.as_ref().and_then(|path| path.file_stem())
            .and_then(|stem| stem.to_str())
            .unwrap_or(self.preferences.language.untitled());
        format!("{stem}.{extension}")
    }

    fn blank_project(lang: UiLanguage) -> Project {
        let mut project = Project::default();
        project.tracks[0].name = lang.track_name(1);
        project.render_config.insert("filename".into(), lang.untitled().into());
        project
    }

    pub fn add_track(&mut self) {
        let name = self.preferences.language.track_name(self.editor.project.tracks.len() + 1);
        self.editor.add_track(name);
    }

    pub fn export_svp(&mut self) {
        self.finish_project_edits();
        let lang = self.preferences.language;
        let Some(mut path) = rfd::FileDialog::new()
            .add_filter(lang.text("Synthesizer V 工程", "Synthesizer V project", "Synthesizer V プロジェクト"), &["svp"])
            .set_file_name(self.project_file_name("svp"))
            .save_file()
        else { return };
        if !path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("svp")) {
            path.set_extension("svp");
        }
        match storage::export_svp(&path, &self.editor.project) {
            Ok(()) => self.status = lang.text("已导出 SVP", "SVP exported", "SVP を書き出しました").into(),
            Err(error) => self.error = Some(error),
        }
    }

    pub fn request_file(&mut self, action: FileAction, ctx: &Context) {
        ui::phonemes::phoneme_deactivate(self);
        ui::piano::cancel_audition(self);
        ui::tempo_input::finish(self);
        self.time_edit = None;
        self.commit_lyric();
        self.commit_phoneme_text();
        self.fill_lyrics = None;
        self.editor.finish();
        if self.editor.dirty() {
            self.pending = Some(action);
        } else {
            self.perform_file(action, ctx);
        }
    }
    fn perform_file(&mut self, action: FileAction, ctx: &Context) {
        ui::phonemes::phoneme_deactivate(self);
        self.midi_import = None;
        self.gesture = None;
        self.selected_tracks.clear();
        self.selected_groups.clear();
        self.piano_anchor = ui::piano::AnchorSelection::default();
        self.parameter_lane = ui::lanes::ParameterSelection::default();
        self.phoneme_editing = ui::phonemes::PhonemeEditing::default();
        self.group_gesture = None;
        self.audio_drag = None;
        self.audio_import = None;
        self.synthesis.instrumentals.finish_import();
        self.view_pan.cancel(ctx);
        self.rename = None;
        self.time_edit = None;
        self.lyric = None;
        self.phoneme_text = None;
        self.fill_lyrics = None;
        self.bpm_edit = None;
        match action {
            FileAction::New => {
                self.vocal_midi_clip = None;
                self.editor = Editor::new(Self::blank_project(self.preferences.language));
                self.synthesis.reset_project();
                self.path = None;
                if let Some(daw)=self.daw.as_mut() {daw.blocked=false;}
                self.publish_daw(true);
            }
            FileAction::Open => {
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter(self.preferences.language.text("工程文件", "Project files", "プロジェクトファイル"), &["rvp", "svp"])
                    .pick_file()
                {
                    self.open_path(path);
                }
            }
            FileAction::ImportMidi => self.begin_midi_import(MidiImportMode::NewProject, ctx),
            FileAction::Close => {
                self.allow_close = true;
                self.persist_layout();
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
        }
    }
    pub fn edit_lyric(&mut self) {
        if let Some(note) = self
            .editor
            .notes()
            .iter()
            .find(|n| self.editor.selected.contains(&n.id))
        {
            self.lyric = Some(ui::piano::LyricEdit {
                id: note.id,
                text: note.lyrics.clone(),
                focus: true,
                composing: false,
            });
        }
    }
    pub fn commit_lyric(&mut self) {
        if let Some(lyric) = self.lyric.take() {
            self.editor.set_lyric(lyric.id, lyric.text);
        }
    }
    pub fn commit_phoneme_text(&mut self) {
        if let Some(edit) = self.phoneme_text.take()
            && self.editor.reference == Some(edit.reference)
        {
            self.editor.set_single_note_phonemes(edit.id, edit.text);
        }
    }
    fn persist_layout(&mut self) {
        self.last_persist = Instant::now();
        let Some(settings_path) = self.settings_path.as_ref() else {
            return;
        };
        if let Ok(json) = serde_json::to_string_pretty(&self.preferences)
            && json != self.last_preferences
        {
            let path = settings_path.with_file_name("preferences.json");
            let result = std::fs::create_dir_all(path.parent().unwrap())
                .map_err(|e| e.to_string())
                .and_then(|_| storage::atomic_write(&path, json.as_bytes()));
            match result {
                Ok(()) => self.last_preferences = json,
                Err(error) => self.error = Some(error),
            }
        }
        if let Ok(json) = serde_json::to_string_pretty(&self.view)
            && json != self.last_layout
        {
            let result = std::fs::create_dir_all(settings_path.parent().unwrap())
                .map_err(|e| e.to_string())
                .and_then(|_| storage::atomic_write(settings_path, json.as_bytes()));
            match result {
                Ok(()) => self.last_layout = json,
                Err(e) => self.error = Some(e),
            }
        }
    }
    fn dialogs(&mut self, ctx: &Context) {
        let lang = self.preferences.language;
        if let Some(action) = self.pending {
            Modal::new(Id::new("unsaved")).show(ctx, |ui| {
                ui.heading(lang.text("保存工程更改？", "Save project changes?", "プロジェクトの変更を保存しますか？"));
                ui.label(lang.text("当前工程包含尚未保存的编辑。", "The current project has unsaved changes.", "現在のプロジェクトには未保存の変更があります。"));
                ui.horizontal(|ui| {
                    if ui.button(lang.text("保存", "Save", "保存")).clicked() && self.save_project(false) {
                        self.pending = None;
                        self.perform_file(action, ctx);
                    }
                    if ui.button(lang.text("不保存", "Don't save", "保存しない")).clicked() {
                        self.pending = None;
                        self.perform_file(action, ctx);
                    }
                    if ui.button(lang.text("取消", "Cancel", "キャンセル")).clicked() {
                        self.pending = None;
                    }
                });
            });
        }
        if let Some(error) = self.error.clone() {
            Modal::new(Id::new("error")).show(ctx, |ui| {
                ui.set_max_width(480.0);
                ui.heading(lang.text("操作未完成", "Operation incomplete", "操作を完了できませんでした"));
                ui.label(lang.diagnostic(&error));
                if ui.button(lang.text("确定", "OK", "確認")).clicked() {
                    self.error = None;
                }
            });
        }
        if self.about {
            ui::about::show(self, ctx);
        }
        if self.settings {
            ui::settings::show(self, ctx);
        }else{self.vocal_midi.stop_review_audio();}
        ui::settings::show_clip_vocal_midi(self,ctx);
        ui::voice_library::dialogs(self, ctx);
    }
}
impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let lang = self.preferences.language;
        let ctx = ui.ctx().clone();
        ctx.data_mut(|data| data.insert_temp(
            Id::new("toolbar-hover-status"), String::new()
        ));
        ui::piano::begin_keyboard_frame(self, &ctx);
        self.synthesis.poll();
        self.vocal_midi.poll_downloads(&mut self.preferences.vocal_midi_qwen);
        self.poll_audio_import();
        self.poll_midi_import();
        if ctx.input(|i| i.viewport().close_requested()) && !self.allow_close {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.request_file(FileAction::Close, &ctx);
        }
        let audio_seconds = self.synthesis.playback_clock(self.editor.transport.playing);
        let was_scrubbing = self.scrubbing_playhead;
        let looped = if was_scrubbing {
            // The device has been silenced for an interactive seek. Do not
            // overwrite the user's cursor with a stale playback clock.
            false
        } else {
            self.editor.transport.update(
                &self.editor.project.time,
                self.editor.project.end().max(32 * QUARTER)
                    .max(self.editor.project.time.position_at(self.synthesis.playback_end_seconds())),
                audio_seconds,
            )
        };
        self.scrubbing_playhead = false;
        let transport_position = self.editor.transport.position;
        if self.editor.transport.playing {
            ctx.request_repaint_after(Duration::from_millis(16));
        }
        if self.pending.is_none()
            && self.error.is_none()
            && !self.settings
            && self.vocal_midi_clip.is_none()
            && !self.voice_manager
            && self.synthesis.context_import.dialog.is_none()
            && !self.about
            && self.decoration.is_none()
            && self.rename.is_none()
            && self.time_edit.is_none()
            && self.bpm_edit.is_none()
            && self.fill_lyrics.is_none()
            && self.midi_import.is_none()
            && !Popup::is_any_open(&ctx)
        {
            ui::chrome::shortcuts(self, &ctx);
        }
        let title = format!(
            "RynthV - {}{}",
            self.path
                .as_ref()
                .and_then(|p| p.file_stem())
                .and_then(|p| p.to_str())
                .unwrap_or(lang.untitled()),
            if self.editor.dirty() { " *" } else { "" }
        );
        ctx.send_viewport_cmd(ViewportCommand::Title(title));
        let rect = ui.max_rect();
        ui.painter().rect_filled(rect, 0, ui::theme::BACKGROUND);
        let menu = Rect::from_min_max(rect.min, pos2(rect.right(), rect.top() + 27.0));
        ui::chrome::menus(self, &mut ui::child(ui, menu, "menu"));
        let transport = Rect::from_min_max(
            pos2(rect.left(), menu.bottom()),
            pos2(rect.right(), menu.bottom() + 44.0),
        );
        ui::transport::show(self, &mut ui::child(ui, transport, "transport"));
        let status_height = if self.preferences.show_status_bar {
            23.0
        } else {
            0.0
        };
        let status = Rect::from_min_max(pos2(rect.left(), rect.bottom() - status_height), rect.max);
        let work = Rect::from_min_max(
            pos2(rect.left() + 5.0, transport.bottom()),
            pos2(rect.right() - 5.0, status.top() - 4.0),
        );
        ui::workspace::show(self, &mut ui::child(ui, work, "workspace"));
        ui::instrumental::update_drag(self, &ctx);
        if self.group_gesture.is_some()
            && ctx.input(|i| i.pointer.button_released(PointerButton::Primary))
        {
            ui::group_edit::finish(self);
        }
        if self.preferences.show_status_bar {
            let mut status_ui = ui::child(ui, status.shrink2(vec2(8.0, 1.0)), "status");
            status_ui.horizontal(|ui| {
                let hovered = ctx.data(|data| data.get_temp::<String>(Id::new("toolbar-hover-status")))
                    .unwrap_or_default();
                let hint = if !hovered.is_empty() {
                    hovered.as_str()
                } else if self.status.is_empty() && self.piano_tool == ui::piano::Tool::PitchAnchor {
                    lang.text("双击创建控制点 · 拖动框选 / 移动 · 四边手柄缩放 · Delete 删除 · Esc 取消 · Ctrl+Z 撤销", "Double-click to add control points · Drag to select / move · Resize by handles · Delete · Esc · Ctrl+Z", "ダブルクリックで制御点を追加 · ドラッグで選択／移動 · ハンドルで拡縮 · Delete · Esc · Ctrl+Z")
                } else if self.status.is_empty() && self.piano_tool == ui::piano::Tool::PitchDraw {
                    lang.text("左键拖动绘制音高 · 右键拖动擦除 · Esc 取消本次绘制 · Ctrl+Z 撤销 · 中键拖动视野", "Drag left button to draw pitch · Right button to erase · Esc cancel · Ctrl+Z undo · Middle button to pan", "左ドラッグでピッチ描画 · 右ドラッグで消去 · Esc キャンセル · Ctrl+Z 元に戻す · 中ドラッグで移動")
                } else if self.status.is_empty() {
                    lang.text("双击创建音符 · 拖动框选 · 中键拖动视野 · Shift+滚轮水平移动 · Ctrl+滚轮缩放", "Double-click to add notes · Drag to select · Middle-drag to pan · Shift+wheel horizontally · Ctrl+wheel zoom", "ダブルクリックでノート追加 · ドラッグで範囲選択 · 中ドラッグで移動 · Shift+ホイールで横移動 · Ctrl+ホイールでズーム")
                } else {
                    lang.editor_message(&self.status)
                };
                ui.label(RichText::new(hint).size(11.0).color(ui::theme::MUTED));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new(lang.runtime_status(self.synthesis.status()))
                            .size(11.0)
                            .color(ui::theme::MUTED),
                    );
                    ui.label(
                        RichText::new(format!("{} ·", self.graphics.active_backend))
                            .size(11.0)
                            .color(ui::theme::GREEN.gamma_multiply(0.75)),
                    ).on_hover_text(&self.graphics.gpu_name);
                });
            });
        }
        self.dialogs(&ctx);
        ui::rename::show(self, &ctx);
        ui::pitch_decoration::show(self, &ctx);
        ui::cpu_tool::show(self, &ctx);
        if self.pending.is_none() && self.error.is_none() {
            ui::time_edit::show(self, &ctx);
            ui::fill_lyrics::show(self, &ctx);
            ui::midi_import::show(self, &ctx);
        }
        self.view_pan.end_frame(&ctx);
        ui::piano::end_keyboard_frame(self, &ctx);
        ui::piano::end_pitch_frame(self, &ctx);
        ui::piano::end_anchor_frame(self, &ctx);
        ui::lanes::end_parameter_frame(self, &ctx);
        ui::phonemes::end_phoneme_frame(self, &ctx);
        ui::panels::end_performance_frame(self, &ctx);
        ui::panels::end_effect_frame(self, &ctx);
        ui::voice_library::end_parameter_frame(self, &ctx);
        self.synthesis.set_render_preference(self.preferences.quality_rendering, self.preferences.export_high_quality);
        if !self.editor.is_editing() {
            self.freeze_rendered_phonemes();
            self.synthesis
                .sync_project(&self.editor.project, self.editor.revision);
        }
        if self.editor.transport.playing {
            self.editor.transport.constrain_to_loop();
        }
        self.synthesis.set_loop_range(
            self.editor
                .transport
                .loop_seconds(&self.editor.project.time),
        );
        self.synthesis.sync_transport(
            self.editor.transport.playing && !self.scrubbing_playhead,
            self.editor
                .project
                .time
                .seconds_at(self.editor.transport.position)
                .max(0.0),
            looped || self.editor.transport.position != transport_position
                || was_scrubbing || self.scrubbing_playhead,
        );
        self.poll_daw(&ctx);
        if self.last_persist.elapsed() > Duration::from_secs(3) {
            self.persist_layout();
        }
    }
    fn on_exit(&mut self) {
        if self.daw.is_some() { self.finish_project_edits(); self.publish_daw(true); }
        ui::piano::cancel_audition(self);
        self.persist_layout();
    }
}
