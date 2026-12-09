use super::Mobile;
use crate::editor::{Editor, split_lyrics};
use eframe::egui::{self, Ui};

impl Mobile {
    pub(super) fn note_actions(&mut self, ui: &mut Ui) {
        if self.roll.multi_select() {
            ui.menu_button("选区", |ui| {
                if ui
                    .add_enabled(
                        self.editor.selected.len() == 2,
                        egui::Button::new("选中两音之间"),
                    )
                    .clicked()
                    && let Some(r) = self.editor.active_ref()
                {
                    let mut endpoints = self
                        .editor
                        .notes()
                        .iter()
                        .filter(|n| self.editor.selected.contains(&n.id))
                        .map(|n| n.onset);
                    if let (Some(a), Some(b)) = (endpoints.next(), endpoints.next()) {
                        let range = a.min(b)..=a.max(b);
                        self.editor.selected = self
                            .editor
                            .notes()
                            .iter()
                            .filter(|n| range.contains(&n.onset) && r.note_range(n).is_some())
                            .map(|n| n.id)
                            .collect();
                        self.update_lyric();
                    }
                    ui.close();
                }
                if ui.button("全选本组").clicked() {
                    self.editor.select_all_notes();
                    self.update_lyric();
                    ui.close();
                }
                if ui.button("清除选择").clicked() {
                    self.editor.selected.clear();
                    self.update_lyric();
                    ui.close();
                }
            });
        }
        let count = self.editor.selected.len();
        if count == 0 {
            ui.label(self.roll.tool_hint());
            return;
        }
        if count > 1 {
            ui.label(format!("已选 {count}"));
        }
        let text = ui.add(
            egui::TextEdit::singleline(&mut self.lyrics).desired_width(if count > 1 {
                164.
            } else {
                96.
            }),
        );
        let enter = text.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        if count > 1 {
            ui.toggle_value(&mut self.by_character, "逐字");
            let words = split_lyrics(&self.lyrics, self.by_character);
            if ui
                .add_enabled(
                    !words.is_empty(),
                    egui::Button::new(format!("填入 {} 音", words.len().min(count))),
                )
                .clicked()
                || enter
            {
                if let Some((selection, _)) = self.editor.lyric_selection() {
                    self.editor.fill_lyrics(&selection, &words, false);
                    self.update_lyric();
                }
            }
        } else if (ui.button("填词").clicked() || enter)
            && let Some(&id) = self.editor.selected.iter().next()
            && self
                .editor
                .notes()
                .iter()
                .any(|n| n.id == id && n.lyrics != self.lyrics)
        {
            self.editor.set_lyric(id, self.lyrics.clone());
        }
        if count == 1
            && let Some(&id) = self.editor.selected.iter().next()
            && let Some(note) = self.editor.notes().iter().find(|n| n.id == id)
        {
            let current = note.phonemes.clone();
            let automatic = note.automatic_phonemes;
            let key = ui.id().with(("phone-edit", id, self.editor.revision));
            ui.menu_button("音素", |ui| {
                let mut value = ui.data(|d| d.get_temp::<String>(key)).unwrap_or(current.clone());
                ui.label("以空格分隔音素；留空时恢复自动发音");
                let response = ui.add(egui::TextEdit::singleline(&mut value).desired_width(200.));
                ui.data_mut(|d| d.insert_temp(key, value.clone()));
                let apply = ui.button("应用").clicked()
                    || (response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)));
                let reset = ui.add_enabled(!automatic || !current.is_empty(), egui::Button::new("恢复自动发音")).clicked();
                if apply || reset {
                    if reset || value.trim().is_empty() {
                        self.editor.begin("恢复自动发音");
                        if let Some(note) = self.editor.group_mut().and_then(|g| g.notes.iter_mut().find(|n| n.id == id)) {
                            note.phonemes.clear();
                            note.automatic_phonemes = true;
                            note.attributes.remove("phonemes");
                        }
                        self.editor.finish();
                    } else {
                        self.editor.set_single_note_phonemes(id, value);
                    }
                    ui.data_mut(|d| d.remove::<String>(key));
                    ui.close();
                }
            });
        }
        ui.menu_button("调整音符", |ui| {
            ui.horizontal(|ui| {
                for (label, delta) in [("升半音", 1), ("降半音", -1)] {
                    if ui.button(label).clicked() {
                        self.editor.transpose(delta);
                    }
                }
            });
            egui::Grid::new("note-steps").num_columns(2).show(ui, |ui| {
                for (label, direction, resize) in [
                    ("向前一格", -1, false),
                    ("向后一格", 1, false),
                    ("延长一格", 1, true),
                    ("缩短一格", -1, true),
                ] {
                    if ui.button(label).clicked() {
                        adjust(&mut self.editor, direction * self.roll.step(), resize);
                    }
                    if direction > 0 && !resize || direction < 0 && resize {
                        ui.end_row();
                    }
                }
            });
        });
        if ui.button("删除").clicked() {
            self.editor.delete_selected();
            self.update_lyric();
        }
    }
}

// Apply a common delta so that hitting an instance boundary preserves the selection's spacing.
fn adjust(editor: &mut Editor, requested: i64, resize: bool) {
    let Some(r) = editor.active_ref() else {
        return;
    };
    let start = r.blick_absolute_begin.saturating_sub(r.blick_offset);
    let end = r.visible_end().saturating_sub(r.blick_offset);
    let selected = editor.selected.clone();
    let mut delta = requested;
    for n in editor.notes().iter().filter(|n| selected.contains(&n.id)) {
        let min = if resize {
            1i64.saturating_sub(n.duration)
        } else {
            start.saturating_sub(n.onset)
        };
        let max = end.saturating_sub(n.onset).saturating_sub(n.duration);
        delta = delta.clamp(min.min(0), max.max(0));
    }
    if delta == 0 {
        return;
    }
    editor.begin("调整音符");
    if let Some(g) = editor.group_mut() {
        for n in g.notes.iter_mut().filter(|n| selected.contains(&n.id)) {
            if resize {
                n.duration = n.duration.saturating_add(delta);
            } else {
                n.onset = n.onset.saturating_add(delta);
            }
        }
    }
    editor.finish();
}
