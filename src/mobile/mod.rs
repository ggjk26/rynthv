//! Android NativeActivity entry and the landscape touch workspace.
mod arrangement;
mod context;
mod gesture;
mod library;
mod mixer;
mod roll;
mod ruler;
pub(crate) mod starter;
#[path = "../ui/theme/palette.rs"]
#[allow(dead_code)]
mod theme;
mod timing;
mod toolbar;

use crate::{
    editor::Editor,
    model::{Project, QUARTER},
    platform, storage,
    synthesis::runtime::Runtime,
};
use eframe::egui::{self, Button, Ui};
use std::{path::PathBuf, time::Duration};

#[unsafe(no_mangle)]
fn android_main(app: android_activity::AndroidApp) {
    let Some(files) = app.internal_data_path() else {
        return;
    };
    let _ = platform::ANDROID_FILES.set(files.clone());
    let root = files.join("Workspace");
    let mut gpu = eframe::egui_wgpu::WgpuSetupCreateNew::without_display_handle();
    gpu.instance_descriptor.backends =
        match std::fs::read_to_string(files.join("graphics")).as_deref() {
            Ok("vulkan") => wgpu::Backends::VULKAN,
            Ok("gles") => wgpu::Backends::GL,
            _ => wgpu::Backends::VULKAN | wgpu::Backends::GL,
        };
    let descriptor = gpu.device_descriptor.clone();
    gpu.device_descriptor = std::sync::Arc::new(move |adapter| {
        let mut desc = descriptor(adapter);
        desc.required_limits.max_texture_dimension_2d = adapter.limits().max_texture_dimension_2d;
        desc
    });
    let options = eframe::NativeOptions {
        android_app: Some(app),
        renderer: eframe::Renderer::Wgpu,
        wgpu_options: eframe::egui_wgpu::WgpuConfiguration {
            wgpu_setup: eframe::egui_wgpu::WgpuSetup::CreateNew(gpu),
            ..Default::default()
        },
        ..Default::default()
    };
    eframe::run_native(
        "RynthV",
        options,
        Box::new(move |cc| Ok(Box::new(Mobile::new(cc, root)?))),
    )
    .expect("Android graphics initialization failed");
}

struct Mobile {
    editor: Editor,
    runtime: Runtime,
    root: PathBuf,
    name: String,
    lyrics: String,
    roll: roll::Roll,
    library: bool,
    arrangement: bool,
    mixer_open: bool,
    message: String,
    adapter: String,
    pending_open: Option<library::ProjectAction>,
    model_picker: Option<timing::Picker>,
    context_files: Vec<PathBuf>,
    draft: PathBuf,
    saved_revision: u64,
}

impl Mobile {
    fn new(cc: &eframe::CreationContext<'_>, root: PathBuf) -> Result<Self, std::io::Error> {
        for dir in ["Projects", "SV1", "SV2", "Flat", "Models", "Contexts"] {
            std::fs::create_dir_all(root.join(dir))?;
        }
        let ctx = &cc.egui_ctx;
        theme::install(ctx);
        ctx.style_mut_of(egui::Theme::Dark, |style| {
            for kind in [egui::TextStyle::Body, egui::TextStyle::Button] {
                style
                    .text_styles
                    .insert(kind, egui::FontId::proportional(14.));
            }
            style.spacing.item_spacing = egui::vec2(4., 2.);
        });
        if let Ok(bytes) = std::fs::read("/system/fonts/NotoSansCJK-Regular.ttc") {
            let mut fonts = egui::FontDefinitions::default();
            fonts
                .font_data
                .insert("CJK".into(), egui::FontData::from_owned(bytes).into());
            fonts
                .families
                .entry(egui::FontFamily::Proportional)
                .or_default()
                .push("CJK".into());
            ctx.set_fonts(fonts);
        }
        let mut runtime = Runtime::new(ctx.clone());
        let mut errors = Vec::new();
        for result in [
            runtime.set_flat_models(root.join("Models")),
            runtime.set_flat_databases(root.join("Flat")),
            runtime.set_sv1_databases(root.join("SV1")),
            runtime.set_databases(root.join("SV2")),
        ] {
            if let Err(reason) = result {
                errors.push(reason);
            }
        }
        let adapter = cc
            .wgpu_render_state
            .as_ref()
            .map(|s| match s.adapter.get_info().backend {
                wgpu::Backend::Gl => "OpenGL ES",
                wgpu::Backend::Vulkan => "Vulkan",
                _ => "Unknown",
            })
            .unwrap_or("Unknown")
            .to_string();
        let draft = root.parent().unwrap().join("session.rvp");
        let (initial, name) = if draft.exists() {
            (storage::load(&draft), "Untitled")
        } else if platform::android_starter().is_some() {
            (starter::example(), starter::TITLE)
        } else {
            (Ok(starter::blank()), "Untitled")
        };
        let mut editor = Editor::new(initial.unwrap_or_else(|error| {
            errors.push(error);
            starter::blank()
        }));
        editor.transport.return_on_pause = false;
        let mut roll = roll::Roll::default();
        roll.focus(&editor);
        Ok(Self {
            editor,
            draft,
            saved_revision: 0,
            runtime,
            root,
            name: name.into(),
            lyrics: String::new(),
            roll,
            library: false,
            arrangement: true,
            mixer_open: false,
            message: errors.join("\n"),
            adapter,
            pending_open: None,
            model_picker: None,
            context_files: Vec::new(),
        })
    }
    fn update_lyric(&mut self) {
        self.lyrics = self
            .editor
            .notes()
            .iter()
            .find(|n| self.editor.selected.contains(&n.id))
            .map(|n| n.lyrics.clone())
            .unwrap_or_default();
    }
}

impl eframe::App for Mobile {
    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        ui.spacing_mut().interact_size.y = 48.;
        self.runtime.poll();
        if !ui.input(|i| i.focused) && self.editor.transport.playing {
            self.editor.transport.toggle();
        }
        let clock = self.runtime.playback_clock(self.editor.transport.playing);
        self.editor.transport.update(
            &self.editor.project.time,
            self.editor.project.end().max(4 * QUARTER),
            clock,
        );
        self.transport_bar(ui);
        if let Some(e) = self.runtime.error.take() {
            self.message = e;
        }
        if !self.message.is_empty() {
            ui.horizontal(|ui| {
                if ui.small_button("×").clicked() {
                    self.message.clear();
                }
                ui.label(&self.message);
            });
        }
        if self.library {
            self.files(ui);
        } else if self.mixer_open {
            mixer::show(ui, &mut self.editor);
        } else {
            if self.arrangement && ui.available_height() >= 195. {
                self.arrange(ui);
            }
            egui::ScrollArea::horizontal()
                .id_salt("note-controls")
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        self.roll.tools(ui, &self.editor);
                        let selected = self.editor.selected.iter().next().copied();
                        if let Some(id) = selected {
                            let text = ui.add(
                                egui::TextEdit::singleline(&mut self.lyrics).desired_width(96.),
                            );
                            let enter =
                                text.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                            if (ui.button("填词").clicked() || enter)
                                && self
                                    .editor
                                    .notes()
                                    .iter()
                                    .any(|n| n.id == id && n.lyrics != self.lyrics)
                            {
                                self.editor.set_lyric(id, self.lyrics.clone());
                            }
                            if ui.button("删除").clicked() {
                                self.editor.delete_selected();
                                self.update_lyric();
                            }
                            ui.menu_button("调整音符", |ui| {
                                for (label, delta) in [("升半音", 1), ("降半音", -1)] {
                                    if ui.button(label).clicked() {
                                        self.editor.transpose(delta);
                                    }
                                }
                                for (label, move_by, length) in [
                                    ("向前 ¼ 拍", -1, 0),
                                    ("向后 ¼ 拍", 1, 0),
                                    ("延长 ¼ 拍", 0, 1),
                                    ("缩短 ¼ 拍", 0, -1),
                                ] {
                                    if ui.button(label).clicked() {
                                        let Some(r) = self.editor.active_ref() else {
                                            continue;
                                        };
                                        let min =
                                            r.blick_absolute_begin.saturating_sub(r.blick_offset);
                                        let max = r.visible_end().saturating_sub(r.blick_offset);
                                        self.editor.begin("调整音符");
                                        if let Some(n) = self
                                            .editor
                                            .group_mut()
                                            .and_then(|g| g.notes.iter_mut().find(|n| n.id == id))
                                        {
                                            if move_by != 0 {
                                                n.onset = n
                                                    .onset
                                                    .saturating_add(move_by * (QUARTER / 4))
                                                    .clamp(
                                                        min,
                                                        max.saturating_sub(n.duration).max(min),
                                                    );
                                            }
                                            if length != 0 {
                                                n.duration = n
                                                    .duration
                                                    .saturating_add(length * (QUARTER / 4))
                                                    .clamp(1, max.saturating_sub(n.onset).max(1));
                                            }
                                        }
                                        self.editor.finish();
                                    }
                                }
                            });
                        } else {
                            ui.label("双击空白处添加音符");
                        }
                    })
                });
            if self.roll.show(ui, &mut self.editor, &self.runtime) {
                self.update_lyric();
            }
        }
        if self.saved_revision != self.editor.revision {
            match storage::save(&self.draft, &self.editor.project) {
                Ok(()) => self.saved_revision = self.editor.revision,
                Err(e) => {
                    self.message = e;
                    self.saved_revision = self.editor.revision;
                }
            }
        }
        self.runtime
            .sync_project(&self.editor.project, self.editor.revision);
        self.runtime.sync_transport(
            self.editor.transport.playing,
            self.editor
                .project
                .time
                .seconds_at(self.editor.transport.position)
                .max(0.),
            self.roll.take_seek(),
        );
        if self.editor.transport.playing {
            ui.ctx().request_repaint_after(Duration::from_millis(24));
        }
    }
}
