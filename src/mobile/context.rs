//! Explicitly import a matching RynthV model context into private app storage.
use super::*;
use crate::synthesis::{runtime::ContextImportPhase, settings::VoiceSelection};

impl Mobile {
    pub(super) fn choose_context(&mut self, key: VoiceSelection) {
        self.runtime.open_context_import(key);
        self.context_files.clear();
        match std::fs::read_dir(self.root.join("Contexts")) {
            Ok(entries) => {
                self.context_files
                    .extend(entries.flatten().map(|e| e.path()).filter(|p| {
                        p.is_file()
                            && p.extension()
                                .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
                    }));
                self.context_files.sort();
            }
            Err(e) => self.message = e.to_string(),
        }
    }

    pub(super) fn context_ui(&mut self, ui: &mut Ui) {
        if let Some(result) = self.runtime.context_import.feedback.take() {
            self.message = result.unwrap_or_else(|error| error);
        }
        let Some(dialog) = self.runtime.context_import.dialog.as_mut() else {
            return;
        };
        ui.label(format!("{} · 模型上下文", dialog.voice_name));
        if dialog.phase == ContextImportPhase::Importing {
            ui.spinner();
            return;
        }
        if self.context_files.is_empty() {
            ui.label("请将此声库的 RynthV 上下文 JSON 复制到 Contexts，再重新选择导入。");
        }
        let mut import = false;
        for path in &self.context_files {
            if ui
                .button(path.file_name().unwrap_or_default().to_string_lossy())
                .clicked()
            {
                dialog.file_path = Some(path.clone());
                import = true;
            }
        }
        if import {
            self.runtime.import_context();
        } else if ui.button("取消导入").clicked() {
            self.runtime.cancel_context_import();
        }
    }
}
