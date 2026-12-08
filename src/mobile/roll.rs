use crate::{editor::Editor, model::QUARTER};
use eframe::egui::*;

pub(super) struct Roll {
    seek: bool,
    beat: f32,
    top_pitch: i32,
    beat_width: f32,
    vertical_drag: f32,
}
impl Default for Roll {
    fn default() -> Self {
        Self {
            seek: false,
            beat: 0.,
            top_pitch: 72,
            beat_width: 84.,
            vertical_drag: 0.,
        }
    }
}
impl Roll {
    pub(super) fn take_seek(&mut self) -> bool {
        std::mem::take(&mut self.seek)
    }
    pub(super) fn focus(&mut self, editor: &Editor) {
        if let Some(r) = editor.active_ref()
            && let Some(n) = editor.notes().iter().find(|n| r.note_range(n).is_some())
        {
            self.beat = r.note_range(n).unwrap().0 as f32 / QUARTER as f32;
            self.top_pitch = (n.pitch + r.pitch_offset + 3).clamp(0, 127);
        }
    }
    pub(super) fn show(&mut self, ui: &mut Ui, editor: &mut Editor) -> bool {
        let (rect, response) = ui.allocate_exact_size(
            ui.available_size().max(vec2(1., 1.)),
            Sense::click_and_drag(),
        );
        let row = 27.;
        let touch = ui.input(|i| i.multi_touch());
        let pan = if let Some(t) = touch.filter(|t| rect.contains(t.center_pos)) {
            let x = t.center_pos.x - rect.left();
            let anchor = self.beat + x / self.beat_width;
            self.beat_width = (self.beat_width * t.zoom_delta).clamp(32., 240.);
            self.beat = (anchor - x / self.beat_width).max(0.);
            t.translation_delta
        } else if response.dragged() {
            response.drag_delta()
        } else {
            Vec2::ZERO
        };
        self.beat = (self.beat - pan.x / self.beat_width).clamp(0., 1_000_000.);
        self.vertical_drag += pan.y;
        let steps = (self.vertical_drag / row) as i32;
        self.top_pitch = (self.top_pitch + steps).clamp(0, 127);
        self.vertical_drag -= steps as f32 * row;
        let p = ui.painter_at(rect);
        p.rect_filled(rect, 0, Color32::from_rgb(24, 28, 35));
        for i in 0..=(rect.height() / row).ceil() as i32 {
            let y = rect.top() + i as f32 * row;
            p.hline(rect.x_range(), y, Stroke::new(1., Color32::from_gray(53)));
            let pitch = self.top_pitch - i;
            if pitch >= 0 && pitch % 12 == 0 {
                p.text(
                    pos2(rect.left() + 3., y),
                    Align2::LEFT_TOP,
                    format!("C{}", pitch / 12 - 1),
                    FontId::proportional(12.),
                    Color32::GRAY,
                );
            }
        }
        let x = |beat: f32| rect.left() + (beat - self.beat) * self.beat_width;
        for beat in
            self.beat.floor() as i32..=(self.beat + rect.width() / self.beat_width).ceil() as i32
        {
            p.vline(
                x(beat as f32),
                rect.y_range(),
                Stroke::new(1., Color32::from_gray(if beat % 4 == 0 { 95 } else { 54 })),
            );
        }
        let pointer = response.interact_pointer_pos();
        let mut hit = None;
        for reference in editor.current_track().visible_references() {
            let Some(group) = editor.project.group(&reference.group_id) else {
                continue;
            };
            for n in &group.notes {
                let Some((s, e)) = reference.note_range(n) else {
                    continue;
                };
                let y =
                    rect.top() + (self.top_pitch - n.pitch - reference.pitch_offset) as f32 * row;
                let r = Rect::from_min_max(
                    pos2(x(s as f32 / QUARTER as f32), y),
                    pos2(x(e as f32 / QUARTER as f32), y + row - 1.),
                );
                if !rect.intersects(r) {
                    continue;
                }
                let selected =
                    editor.reference == Some(reference.id) && editor.selected.contains(&n.id);
                p.rect_filled(
                    r,
                    3,
                    if selected {
                        Color32::LIGHT_BLUE
                    } else {
                        Color32::from_rgb(85, 175, 146)
                    },
                );
                p.with_clip_rect(r.intersect(rect)).text(
                    r.left_center() + vec2(3., 0.),
                    Align2::LEFT_CENTER,
                    &n.lyrics,
                    FontId::proportional(15.),
                    Color32::BLACK,
                );
                if pointer.is_some_and(|pt| r.contains(pt)) {
                    hit = Some((reference.id, n.id));
                }
            }
        }
        p.vline(
            x(editor.transport.position as f32 / QUARTER as f32),
            rect.y_range(),
            Stroke::new(2., Color32::GOLD),
        );
        if let Some(pt) = pointer
            && touch.is_none()
            && (response.clicked() || response.double_clicked())
        {
            if let Some((reference, note)) = hit {
                editor.select_reference(editor.track, reference);
                editor.selected.clear();
                editor.selected.insert(note);
            } else if response.double_clicked() {
                let beat = (self.beat + (pt.x - rect.left()) / self.beat_width) * 4.;
                let pitch = self.top_pitch - ((pt.y - rect.top()) / row) as i32;
                if (0..=127).contains(&pitch) {
                    editor.begin("添加音符");
                    let onset = beat.floor() as i64 * (QUARTER / 4);
                    if editor.group_at(onset).is_none()
                        && !editor.current_track().is_instrumental()
                        && editor.current_track().visible_references().next().is_some()
                    {
                        let next = editor
                            .current_track()
                            .visible_references()
                            .map(|r| r.blick_absolute_begin)
                            .filter(|&s| s > onset)
                            .min();
                        let span = next.map_or(32 * QUARTER, |s| (s - onset).min(32 * QUARTER));
                        editor.insert_group(editor.track, onset, span);
                    }
                    editor.add_note(onset, QUARTER / 2, pitch);
                    editor.finish();
                }
            } else {
                editor.selected.clear();
                let beat = self.beat + (pt.x - rect.left()) / self.beat_width;
                editor.transport.position = (beat as f64 * QUARTER as f64) as i64;
                self.seek = true;
            }
            return true;
        }
        false
    }
}
