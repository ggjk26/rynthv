use super::{Mobile, theme};
use crate::model::QUARTER;
use eframe::egui::*;

impl Mobile {
    pub(super) fn arrange(&mut self, ui: &mut Ui) {
        let project = &self.editor.project;
        let end = project.end().max(4 * QUARTER) as f64;
        let mut choice = None;
        let height = (ui.available_height() * 0.26).clamp(40., 128.);
        ScrollArea::vertical()
            .id_salt("arrange-tracks")
            .max_height(height)
            .show(ui, |ui| {
                for track in &project.tracks {
                    let (row, response) =
                        ui.allocate_exact_size(vec2(ui.available_width(), 40.), Sense::click());
                    if !ui.is_rect_visible(row) {
                        continue;
                    }
                    let label_width = (row.width() * 0.2).clamp(72., 136.);
                    let lane = Rect::from_min_max(row.min + vec2(label_width, 0.), row.max);
                    let header = Rect::from_min_max(row.min, pos2(lane.left(), row.bottom()));
                    let p = ui.painter_at(row);
                    let [r, g, b, _] = track.disp_color.rgba();
                    let color = Color32::from_rgb(r, g, b);
                    p.rect_filled(row, 0, theme::CANVAS);
                    p.rect_filled(
                        header,
                        0,
                        if self.editor.track == track.id {
                            theme::BUTTON
                        } else {
                            theme::PANEL
                        },
                    );
                    p.rect_filled(
                        Rect::from_min_size(row.min, vec2(4., row.height())),
                        0,
                        color,
                    );
                    p.with_clip_rect(header).text(
                        header.left_center() + vec2(9., 0.),
                        Align2::LEFT_CENTER,
                        &track.name,
                        FontId::proportional(14.),
                        theme::TEXT,
                    );
                    let x = |tick: i64| lane.left() + lane.width() * (tick as f64 / end) as f32;
                    let pointer = response.interact_pointer_pos();
                    let mut hit = None;
                    let mut clip =
                        |s: i64, e: i64, name: &str, id: Option<crate::model::EntityId>| {
                            let block = Rect::from_min_max(
                                pos2(x(s), row.top() + 4.),
                                pos2(x(e).max(x(s) + 2.), row.bottom() - 4.),
                            )
                            .intersect(lane);
                            if !block.is_positive() {
                                return;
                            }
                            p.rect_filled(block, 2, color.gamma_multiply(0.55));
                            if id.is_some()
                                && self.editor.track == track.id
                                && self.editor.reference == id
                            {
                                p.rect_stroke(
                                    block,
                                    2,
                                    Stroke::new(1.5, color),
                                    StrokeKind::Inside,
                                );
                            }
                            if block.width() > 24. {
                                p.with_clip_rect(block).text(
                                    block.left_center() + vec2(4., 0.),
                                    Align2::LEFT_CENTER,
                                    name,
                                    FontId::proportional(13.),
                                    Color32::WHITE,
                                );
                            }
                            if pointer.is_some_and(|pt| block.contains(pt)) {
                                hit = id;
                            }
                        };
                    for reference in track.visible_references() {
                        if let Some(group) = project.group(&reference.group_id) {
                            let range = group
                                .notes
                                .iter()
                                .filter_map(|n| reference.note_range(n))
                                .reduce(|(a, b), (c, d)| (a.min(c), b.max(d)));
                            let (s, e) = range.unwrap_or((
                                reference.blick_absolute_begin,
                                reference.visible_end().min(end as i64),
                            ));
                            clip(s, e, &group.name, Some(reference.id));
                        }
                    }
                    if let Some(audio) = track.audio_clip() {
                        clip(
                            project.time.position_at(audio.onset_seconds),
                            project.time.position_at(audio.end_seconds()),
                            audio.name(),
                            None,
                        );
                    }
                    p.vline(
                        x(self.editor.transport.position),
                        lane.y_range(),
                        Stroke::new(1.5, Color32::WHITE),
                    );
                    if response.clicked()
                        && let Some(pt) = pointer
                    {
                        let tick = lane.contains(pt).then(|| {
                            (((pt.x - lane.left()) / lane.width()) as f64 * end).round() as i64
                        });
                        choice = Some((track.id, track.is_instrumental(), hit, tick));
                    }
                }
            });
        if let Some((track, instrumental, reference, tick)) = choice {
            if !instrumental {
                if let Some(id) = reference {
                    self.editor.select_reference(track, id);
                    self.roll.focus(&self.editor);
                    self.update_lyric();
                } else if track != self.editor.track {
                    self.switch_track(track);
                }
            }
            if let Some(tick) = tick {
                self.editor.transport.position = tick;
                self.roll.locate(tick);
            }
        }
    }
}
