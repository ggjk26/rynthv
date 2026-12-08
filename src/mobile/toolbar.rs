use super::*;

impl Mobile {
    pub(super) fn transport_bar(&mut self, ui: &mut Ui) {
        egui::ScrollArea::horizontal()
            .id_salt("transport-bar")
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    if ui
                        .selectable_label(
                            self.library,
                            if self.library {
                                "返回编辑"
                            } else {
                                "工程 / 声库"
                            },
                        )
                        .clicked()
                    {
                        self.library = !self.library;
                    }
                    ui.menu_button("音轨", |ui| {
                        let mut choice = None;
                        egui::ScrollArea::vertical()
                            .max_height(170.)
                            .show(ui, |ui| {
                                for t in &self.editor.project.tracks {
                                    if !t.is_instrumental()
                                        && ui
                                            .selectable_label(t.id == self.editor.track, &t.name)
                                            .clicked()
                                    {
                                        choice = Some(t.id);
                                        ui.close();
                                    }
                                }
                            });
                        if let Some(id) = choice {
                            self.switch_track(id);
                            self.library = false;
                        }
                        if ui.button("添加歌声音轨").clicked() {
                            self.editor.add_track(format!(
                                "音轨 {}",
                                self.editor.project.tracks.len() + 1
                            ));
                            self.update_lyric();
                            self.library = false;
                            ui.close();
                        }
                    });
                    if ui
                        .button(if self.editor.transport.playing {
                            "暂停"
                        } else {
                            "播放"
                        })
                        .clicked()
                    {
                        self.editor.transport.toggle();
                    }
                    if ui.button("停止").clicked() {
                        self.editor.transport.stop();
                        self.roll.rewind();
                    }
                    let at = self.editor.transport.position;
                    let sec = self.editor.project.time.seconds_at(at).max(0.) as u64;
                    ui.monospace(format!("{:02}:{:02}", sec / 60, sec % 60));
                    if ui
                        .add_enabled(self.editor.can_undo(), Button::new("撤销"))
                        .clicked()
                    {
                        self.editor.undo();
                        self.update_lyric();
                    }
                    if ui
                        .add_enabled(self.editor.can_redo(), Button::new("重做"))
                        .clicked()
                    {
                        self.editor.redo();
                        self.update_lyric();
                    }
                    if self.library {
                        ui.label(&self.adapter);
                    } else {
                        ui.label(&self.editor.current_track().name);
                    }
                });
            });
    }

    pub(super) fn switch_track(&mut self, id: crate::model::EntityId) {
        self.editor.select_track(id);
        let first = self
            .editor
            .current_track()
            .visible_references()
            .min_by_key(|r| r.blick_absolute_begin)
            .map(|r| r.id);
        if let Some(reference) = first {
            self.editor.select_reference(id, reference);
        }
        self.roll.focus(&self.editor);
        self.update_lyric();
    }
}
