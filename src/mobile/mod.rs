//! Android NativeActivity entry and the landscape touch workspace.
mod arrangement;
mod context;
mod gesture;
mod library;
mod mixer;
mod notes;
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
use std::{path::PathBuf, time::{Duration, Instant}};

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
    by_character: bool,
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
    draft_retry: Option<Instant>,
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
        } else if starter::has_example() {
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
            draft_retry: None,
            runtime,
            root,
            name: name.into(),
            lyrics: String::new(),
            by_character: false,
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
            .lyric_selection()
            .map(|(_, text)| text)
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
        if self.library || self.mixer_open {
            self.roll.release_audition(&self.runtime);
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
                        self.note_actions(ui);
                    })
                });
            if self.roll.show(ui, &mut self.editor, &self.runtime) {
                self.update_lyric();
            }
        }
        if self.saved_revision != self.editor.revision {
            if self.draft_retry.is_none_or(|at| Instant::now() >= at) {
                match storage::save(&self.draft, &self.editor.project) {
                    Ok(()) => {
                        self.saved_revision = self.editor.revision;
                        self.draft_retry = None;
                    }
                    Err(e) => {
                        self.message = format!("自动保存失败，将重试：{e}");
                        self.draft_retry = Some(Instant::now() + Duration::from_secs(3));
                    }
                }
            }
            if let Some(at) = self.draft_retry {
                ui.ctx().request_repaint_after(at.saturating_duration_since(Instant::now()));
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
