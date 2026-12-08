//! Choose shared timing resources from the workspace without copying large model files.
use super::*;
use crate::synthesis::settings::DurationModelSlot;
use std::{fs, path::Path};

pub(super) struct Picker {
    slot: DurationModelSlot,
    directory: PathBuf,
    entries: Vec<(bool, PathBuf)>,
}

impl Picker {
    fn open(slot: DurationModelSlot, directory: PathBuf) -> std::io::Result<Self> {
        let mut entries = Vec::new();
        for entry in fs::read_dir(&directory)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            let path = entry.path();
            if kind.is_dir()
                || (kind.is_file()
                    && path
                        .extension()
                        .is_some_and(|s| s.eq_ignore_ascii_case("dnni")))
            {
                entries.push((kind.is_dir(), path));
            }
        }
        entries.sort_by(|(a, x), (b, y)| b.cmp(a).then_with(|| x.cmp(y)));
        Ok(Self {
            slot,
            directory,
            entries,
        })
    }
}

impl Mobile {
    fn browse_models(&mut self, slot: DurationModelSlot, directory: PathBuf) {
        match Picker::open(slot, directory) {
            Ok(picker) => self.model_picker = Some(picker),
            Err(e) => self.message = e.to_string(),
        }
    }

    pub(super) fn timing_models(&mut self, ui: &mut Ui) {
        let root = self.root.join("Models");
        for (label, slot) in [
            ("SV2 Duration", DurationModelSlot::Sv2),
            ("Flat Timing", DurationModelSlot::Flat),
        ] {
            let settings = &self.runtime.library.settings;
            let path = match slot {
                DurationModelSlot::Sv2 => &settings.sv2_duration_model,
                DurationModelSlot::Flat => &settings.flat_timing_model,
            };
            let chosen = path.is_some();
            ui.label(format!(
                "{label} · {}",
                path.as_deref()
                    .and_then(Path::file_name)
                    .and_then(|s| s.to_str())
                    .unwrap_or("自动")
            ));
            ui.horizontal(|ui| {
                if ui.button(format!("选择 {label}")).clicked() {
                    self.browse_models(slot, root.clone());
                }
                if chosen && ui.button("恢复自动").clicked() {
                    self.model_picker = None;
                    if let Err(e) = self.runtime.set_duration_file(slot, None) {
                        self.message = e;
                    }
                }
            });
        }
        let Some(picker) = &self.model_picker else {
            return;
        };
        let slot = picker.slot;
        let mut navigate = None;
        let mut select = None;
        let mut cancel = false;
        ui.label(
            picker
                .directory
                .strip_prefix(&self.root)
                .unwrap_or(&picker.directory)
                .display()
                .to_string(),
        );
        ui.horizontal(|ui| {
            if picker.directory != root && ui.button("上一级").clicked() {
                navigate = picker.directory.parent().map(Path::to_owned);
            }
            cancel = ui.button("关闭文件列表").clicked();
        });
        for (folder, path) in &picker.entries {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            let label = if *folder {
                format!("{name}/")
            } else {
                name.into_owned()
            };
            if ui.button(label).clicked() {
                if *folder {
                    navigate = Some(path.clone());
                } else {
                    select = Some(path.clone());
                }
            }
        }
        if cancel {
            self.model_picker = None;
        } else if let Some(path) = navigate {
            self.browse_models(slot, path);
        } else if let Some(path) = select {
            match self.runtime.set_duration_file(slot, Some(path)) {
                Ok(()) => self.model_picker = None,
                Err(e) => self.message = e,
            }
        }
    }
}
