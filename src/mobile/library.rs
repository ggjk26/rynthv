use super::*;

#[derive(Clone)]
pub(super) enum ProjectAction {
    New,
    Example,
    Open(PathBuf),
}

impl Mobile {
    pub(super) fn files(&mut self, ui: &mut Ui) {
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.add(egui::TextEdit::singleline(&mut self.name).desired_width(150.));
                if ui.button("保存 RVP 副本").clicked() {
                    self.save_copy();
                }
                if ui.button("导出 SVP").clicked() {
                    self.export_svp_copy();
                }
                if ui.button("新建").clicked() {
                    self.request_project(ProjectAction::New);
                }
            });
            if let Some(action) = self.pending_open.clone() {
                ui.horizontal_wrapped(|ui| {
                    ui.label("当前工程有未保存的编辑。");
                    if ui.button("保存副本并继续").clicked() && self.save_copy() {
                        self.change_project(action.clone());
                    }
                    if ui.button("放弃编辑并继续").clicked() {
                        self.change_project(action);
                    }
                    if ui.button("取消").clicked() {
                        self.pending_open = None;
                    }
                });
            }
            if starter::has_example()
                && ui
                    .button(format!("打开示例 · {}", starter::TITLE))
                    .clicked()
            {
                self.request_project(ProjectAction::Example);
            }
            ui.collapsing("打开工程（Projects）", |ui| self.projects(ui));
            ui.collapsing("音轨", |ui| {
                let mut target = None;
                for track in &self.editor.project.tracks {
                    if !track.is_instrumental()
                        && ui
                            .selectable_label(track.id == self.editor.track, &track.name)
                            .clicked()
                    {
                        target = Some(track.id);
                    }
                }
                if let Some(id) = target {
                    self.switch_track(id);
                }
                if ui.button("添加歌声音轨").clicked() {
                    self.editor
                        .add_track(format!("音轨 {}", self.editor.project.tracks.len() + 1));
                    self.roll.focus(&self.editor);
                    self.update_lyric();
                }
            });
            ui.label(if platform::android_starter().is_some() {
                "洛天依 · 本机内置资源已安装（合成兼容性以引擎检查为准）"
            } else {
                "当前无内置资源；可通过启动界面导入声库"
            });
            egui::CollapsingHeader::new("当前音轨声库").default_open(true).show(ui, |ui| self.voices(ui));
            ui.collapsing("共享时长模型", |ui| self.timing_models(ui));
        });
    }

    fn save_copy(&mut self) -> bool {
        let name = self.name.trim();
        if name.is_empty() || name.contains(['/', '\\']) || matches!(name, "." | "..") {
            self.message = "请输入有效的文件名称".into();
            return false;
        }
        let dir = self.root.join("Projects");
        let mut target = dir.join(format!("{name}.rvp"));
        let mut index = 2;
        while target.exists() {
            target = dir.join(format!("{name}-{index}.rvp"));
            index += 1;
        }
        match storage::save(&target, &self.editor.project) {
            Ok(()) => {
                self.editor.mark_saved();
                self.message = format!("已保存 {}", target.file_name().unwrap().to_string_lossy());
                true
            }
            Err(e) => {
                self.message = e;
                false
            }
        }
    }

    fn export_svp_copy(&mut self) {
        let name = self.name.trim();
        if name.is_empty() || name.contains(['/', '\\']) || matches!(name, "." | "..") {
            self.message = "请输入有效的文件名称".into();
            return;
        }
        let dir = self.root.join("Projects");
        let mut target = dir.join(format!("{name}.svp"));
        let mut index = 2;
        while target.exists() {
            target = dir.join(format!("{name}-{index}.svp"));
            index += 1;
        }
        self.message = match storage::export_svp(&target, &self.editor.project) {
            Ok(()) => format!("已导出 {}", target.file_name().unwrap().to_string_lossy()),
            Err(e) => e,
        };
    }

    fn projects(&mut self, ui: &mut Ui) {
        let mut paths = Vec::new();
        match std::fs::read_dir(self.root.join("Projects")) {
            Ok(entries) => paths.extend(entries.flatten().map(|e| e.path()).filter(|p| {
                p.is_file()
                    && p.extension().and_then(|s| s.to_str()).is_some_and(|s| {
                        s.eq_ignore_ascii_case("rvp") || s.eq_ignore_ascii_case("svp")
                    })
            })),
            Err(e) => {
                ui.label(e.to_string());
            }
        }
        paths.sort();
        if paths.is_empty() {
            ui.label("在系统文件管理器中将工程复制到 RynthV / Projects。");
        }
        for path in paths {
            if ui
                .button(path.file_name().unwrap().to_string_lossy())
                .clicked()
            {
                self.request_project(ProjectAction::Open(path));
            }
        }
    }

    fn voices(&mut self, ui: &mut Ui) {
        if ui.button("重新扫描声库").clicked() {
            self.runtime.rescan_voices();
        }
        if let Some(err) = self.runtime.library.catalog_error() {
            ui.label(err);
        }
        if let Some(catalog) = self.runtime.library.catalog_snapshot() {
            if !catalog.warnings.is_empty() {
                ui.collapsing("扫描提示", |ui| {
                    for warning in &catalog.warnings {
                        ui.label(warning);
                    }
                });
            }
            for entry in &catalog.entries {
                let label = format!("{} · {}", entry.display_name, entry.project_version());
                if let crate::synthesis::voice::VoiceAvailability::Unsupported(reason) =
                    &entry.availability
                {
                    ui.collapsing(format!("{label} · 不可用"), |ui| {
                        ui.label(reason);
                        for dependency in &entry.model_dependencies {
                            ui.label(dependency);
                        }
                    });
                    continue;
                }
                let key = entry.selection();
                if self.runtime.can_import_context(&key)
                    && ui.small_button(format!("导入 {label} 的上下文…")).clicked()
                {
                    self.choose_context(key.clone());
                }
                if let Some(error) = self.runtime.voice_error(&key) {
                    ui.label(error);
                }
                let selected = self.editor.current_track().main_ref.database
                    .get("id").and_then(|v| v.as_str()) == Some(entry.database_id.as_str());
                if ui.selectable_label(selected, label).clicked() {
                    match self.editor.set_track_voice(Some((
                        &entry.database_id,
                        &entry.display_name,
                        &entry.project_version(),
                    ))) {
                        Ok(()) => self.message = format!("当前音轨声库：{}", entry.display_name),
                        Err(e) => self.message = e,
                    }
                }
            }
        }
        self.context_ui(ui);
        ui.label(
            "SFPK：返回启动界面，选择「导入外部 SFPK 声库」，然后进入编辑器并选择声库。也可在系统文件管理器的 RynthV 中放入已解包的 SV1、SV2 或 Flat 声库。Flat 的共享模型放在 Models。",
        );
    }

    fn request_project(&mut self, action: ProjectAction) {
        if self.editor.dirty() {
            self.pending_open = Some(action);
        } else {
            self.change_project(action);
        }
    }

    fn change_project(&mut self, action: ProjectAction) {
        self.pending_open = None;
        let (project, name) = match action {
            ProjectAction::New => (starter::blank(), "Untitled".into()),
            ProjectAction::Example => match starter::example() {
                Ok(project) => (project, starter::TITLE.into()),
                Err(e) => {
                    self.message = e;
                    return;
                }
            },
            ProjectAction::Open(path) => match storage::load(&path) {
                Ok(project) => (
                    project,
                    path.file_stem().unwrap().to_string_lossy().into_owned(),
                ),
                Err(e) => {
                    self.message = e;
                    return;
                }
            },
        };
        self.editor = Editor::new(project);
        self.mixer_open = false;
        self.editor.transport.return_on_pause = false;
        self.saved_revision = u64::MAX;
        self.draft_retry = None;
        self.runtime.reset_project();
        self.name = name;
        self.library = false;
        self.lyrics.clear();
        self.roll = Default::default();
        self.roll.focus(&self.editor);
        self.message.clear();
    }
}
