use super::*;

impl Mobile {
    pub(super) fn transport_bar(&mut self, ui: &mut Ui) {
        // Playback controls remain reachable when the remaining tools scroll.
        ui.horizontal(|ui| {
            let playing = self.editor.transport.playing;
            let play = if playing {
                TransportButton::Pause
            } else {
                TransportButton::Play
            };
            if play.show(ui) {
                self.editor.transport.toggle();
            }
            if TransportButton::Stop.show(ui) {
                self.editor.transport.stop();
                self.roll.rewind();
            }
            let at = self.editor.transport.position;
            let sec = self.editor.project.time.seconds_at(at).max(0.) as u64;
            ui.vertical(|ui| {
                ui.monospace(format!("{:02}:{:02}", sec / 60, sec % 60));
                let time = &self.editor.project.time;
                ui.small(format!(
                    "第 {} 小节  ·  {:.1} BPM",
                    time.bar_at(at).0 + 1,
                    time.bpm_at(at)
                ));
            });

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
                        if !self.library {
                            if !self.mixer_open {
                                ui.toggle_value(&mut self.arrangement, "编曲");
                            }
                            let label = if self.mixer_open {
                                "返回卷帘"
                            } else {
                                "混音台"
                            };
                            ui.toggle_value(&mut self.mixer_open, label);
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
                                self.mixer_open = false;
                            }
                            if ui.button("添加歌声音轨").clicked() {
                                self.editor.add_track(format!(
                                    "音轨 {}",
                                    self.editor.project.tracks.len() + 1
                                ));
                                self.roll.focus(&self.editor);
                                self.update_lyric();
                                self.library = false;
                                self.mixer_open = false;
                                ui.close();
                            }
                        });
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

enum TransportButton {
    Play,
    Pause,
    Stop,
}

impl TransportButton {
    fn show(self, ui: &mut Ui) -> bool {
        use egui::*;
        let (rect, response) = ui.allocate_exact_size(vec2(48., 48.), Sense::click());
        let label = match self {
            Self::Play => "播放",
            Self::Pause => "暂停",
            Self::Stop => "停止",
        };
        response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, label));
        let p = ui.painter();
        let c = rect.center();
        p.rect_filled(
            rect.shrink(2.),
            3,
            ui.style().interact(&response).weak_bg_fill,
        );
        match self {
            Self::Play => {
                p.add(Shape::convex_polygon(
                    vec![c + vec2(-6., -9.), c + vec2(9., 0.), c + vec2(-6., 9.)],
                    theme::GREEN,
                    Stroke::NONE,
                ));
            }
            Self::Pause => {
                for x in [-5., 5.] {
                    p.rect_filled(
                        Rect::from_center_size(c + vec2(x, 0.), vec2(5., 17.)),
                        1,
                        theme::GREEN,
                    );
                }
            }
            Self::Stop => {
                p.rect_filled(Rect::from_center_size(c, vec2(15., 15.)), 1, theme::TEXT);
            }
        }
        response.on_hover_text(label).clicked()
    }
}
