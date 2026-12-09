use crate::{editor::Editor, model::QUARTER};
use eframe::egui::*;

use super::theme;
use crate::synthesis::runtime::Runtime;
pub(super) const KEYS: f32 = 48.;
use super::gesture::{Drag, ROW, Tool};

pub(super) struct Roll {
    tool: Tool,
    audition: Option<u8>,
    divisions: i64,
    drag: Option<Drag>,
    follow: bool,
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
            audition: None,
            tool: Tool::Move,
            divisions: 4,
            drag: None,
            follow: false,
            beat: 0.,
            top_pitch: 72,
            beat_width: 84.,
            vertical_drag: 0.,
        }
    }
}
impl Roll {
    pub(super) fn locate(&mut self, tick: i64) {
        self.beat = (tick as f64 / QUARTER as f64 - 1.).max(0.) as f32;
        self.seek = true;
    }
    pub(super) fn rewind(&mut self) {
        self.beat = 0.;
        self.seek = true;
    }
    pub(super) fn tools(&mut self, ui: &mut Ui, editor: &Editor) {
        ui.menu_button(self.tool.label(), |ui| {
            for tool in [Tool::Move, Tool::Draw, Tool::Resize, Tool::Pan, Tool::Select] {
                if ui
                    .selectable_value(&mut self.tool, tool, tool.label())
                    .clicked()
                {
                    ui.close();
                }
            }
        });
        ui.menu_button(format!("网格 1/{} 拍", self.divisions), |ui| {
            for div in [1, 2, 3, 4, 8] {
                if ui
                    .selectable_value(&mut self.divisions, div, format!("1/{div} 拍"))
                    .clicked()
                {
                    ui.close();
                }
            }
        });
        ui.toggle_value(&mut self.follow, "跟随");
        ui.menu_button("视图", |ui| {
            for (label, factor) in [("横向放大", 1.5), ("横向缩小", 1. / 1.5)] {
                if ui.button(label).clicked() {
                    self.beat_width = (self.beat_width * factor).clamp(32., 240.);
                    ui.close();
                }
            }
            if ui.button("定位当前音符组").clicked() {
                self.focus(editor);
                ui.close();
            }
        });
    }
    pub(super) fn release_audition(&mut self, runtime: &Runtime) {
        if self.audition.take().is_some() {
            runtime.audition_key(None);
        }
        self.drag = None;
    }
    pub(super) fn tool_hint(&self) -> &'static str {
        match self.tool {
            Tool::Draw => "点按空白处绘制网格时值音符",
            Tool::Move => "双击空白处添加音符；拖动音符移动",
            Tool::Resize => "拖动音符调整时值",
            Tool::Pan => "拖动画面平移；双指缩放",
            Tool::Select => "点按音符可加入或移出选区",
        }
    }
    pub(super) fn multi_select(&self) -> bool {
        self.tool == Tool::Select
    }
    pub(super) fn step(&self) -> i64 {
        QUARTER / self.divisions
    }
    pub(super) fn take_seek(&mut self) -> bool {
        std::mem::take(&mut self.seek)
    }
    pub(super) fn focus(&mut self, editor: &Editor) {
        self.drag = None;
        self.beat = 0.;
        self.top_pitch = 72;
        if let Some(r) = editor.active_ref() {
            self.beat = (r.blick_absolute_begin as f32 / QUARTER as f32).max(0.);
            if let Some(n) = editor.notes().iter()
                .filter(|n| r.note_range(n).is_some())
                .min_by_key(|n| n.onset)
            {
                self.beat = (r.note_range(n).unwrap().0 as f32 / QUARTER as f32).max(0.);
                self.top_pitch = (n.pitch + r.pitch_offset + 3).clamp(0, 127);
            }
        }
    }
    pub(super) fn show(&mut self, ui: &mut Ui, editor: &mut Editor, runtime: &Runtime) -> bool {
        if self.follow && editor.transport.playing && self.drag.is_none() {
            let now = editor.transport.position as f32 / QUARTER as f32;
            let span = (ui.available_width() - KEYS).max(1.) / self.beat_width;
            if now < self.beat || now > self.beat + span * 0.9 {
                self.beat = (now - span * 0.1).max(0.);
            }
        }
        if super::ruler::show(ui, editor, self.beat, self.beat_width) {
            self.seek = true;
        }
        let (id, outer) = ui.allocate_space(ui.available_size().max(vec2(1., 1.)));
        let split = (outer.left() + KEYS).min(outer.right());
        let keys = Rect::from_min_max(outer.min, pos2(split, outer.bottom()));
        let rect = Rect::from_min_max(pos2(split, outer.top()), outer.max);
        let keyboard = ui.interact(keys, id.with("keyboard"), Sense::click_and_drag());
        let response = ui.interact(rect, id.with("notes"), Sense::click_and_drag());
        let row = ROW;
        let touch = ui.input(|i| i.multi_touch());
        if touch.is_some() || !ui.input(|i| i.focused) {
            self.drag = None;
        }
        let origin = ui.input(|i| i.pointer.press_origin());
        let mut changed = false;
        if response.drag_started()
            && matches!(self.tool, Tool::Move | Tool::Resize)
            && touch.is_none()
            && let Some(pt) = origin
        {
            let tick = ((self.beat + (pt.x - rect.left()) / self.beat_width) as f64
                * QUARTER as f64) as i64;
            let pitch = self.top_pitch - ((pt.y - rect.top()) / row).floor() as i32;
            let target = editor
                .current_track()
                .visible_references()
                .rev()
                .find_map(|r| {
                    let g = editor.project.group(&r.group_id)?;
                    let n = g.notes.iter().rev().find(|n| {
                        n.pitch + r.pitch_offset == pitch
                            && r.note_range(n).is_some_and(|(s, e)| s <= tick && tick < e)
                    })?;
                    Some(Drag::new(r, n, pt, self.tool))
                });
            if let Some(d) = target {
                editor.select_reference(editor.track, d.reference);
                editor.selected.clear();
                editor.selected.insert(d.note);
                self.drag = Some(d);
                changed = true;
            }
        }
        if let Some(d) = self.drag.as_mut()
            && let Some(pt) = response.interact_pointer_pos()
            && let Some(r) = editor.active_ref()
            && let Some(n) = editor.notes().iter().find(|n| n.id == d.note)
        {
            d.update(r, n, pt, self.beat_width, self.divisions);
        }
        let pan = if let Some(t) = touch.filter(|t| rect.contains(t.center_pos)) {
            let x = t.center_pos.x - rect.left();
            let anchor = self.beat + x / self.beat_width;
            self.beat_width = (self.beat_width * t.zoom_delta).clamp(32., 240.);
            self.beat = (anchor - x / self.beat_width).max(0.);
            t.translation_delta
        } else if response.dragged() && self.drag.is_none() {
            response.drag_delta()
        } else {
            Vec2::ZERO
        };
        self.beat = (self.beat - pan.x / self.beat_width).clamp(0., 1_000_000.);
        self.vertical_drag += pan.y;
        let steps = (self.vertical_drag / row) as i32;
        self.top_pitch = (self.top_pitch + steps).clamp(0, 127);
        self.vertical_drag -= steps as f32 * row;
        let key = keyboard
            .interact_pointer_pos()
            .filter(|pt| {
                keys.contains(*pt)
                    && keyboard.is_pointer_button_down_on()
                    && touch.is_none()
                    && ui.input(|i| i.focused)
            })
            .and_then(|pt| {
                u8::try_from(self.top_pitch - ((pt.y - keys.top()) / row).floor() as i32)
                    .ok().filter(|pitch| *pitch <= 127)
            });
        if self.audition != key {
            runtime.audition_key(key);
            self.audition = key;
        }
        let kp = ui.painter_at(keys);
        kp.rect_filled(keys, 0, theme::EDGE);
        let p = ui.painter_at(rect);
        p.rect_filled(rect, 0, theme::ROW);
        for i in 0..=(rect.height() / row).ceil() as i32 {
            let y = rect.top() + i as f32 * row;
            let pitch = self.top_pitch - i;
            if matches!(pitch.rem_euclid(12), 1 | 3 | 6 | 8 | 10) {
                p.rect_filled(
                    Rect::from_min_size(pos2(rect.left(), y), vec2(rect.width(), row)),
                    0,
                    theme::BLACK_ROW,
                );
            }
            p.hline(rect.x_range(), y, Stroke::new(1., Color32::from_gray(53)));
            if pitch >= 0 {
                let black = matches!(pitch % 12, 1 | 3 | 6 | 8 | 10);
                let cell =
                    Rect::from_min_size(pos2(keys.left(), y), vec2(keys.width() - 1., row - 1.));
                let fill = if key == Some(pitch as u8) {
                    theme::GREEN
                } else if black {
                    theme::PANEL
                } else {
                    theme::TEXT
                };
                kp.rect_filled(cell, 1, fill);
            }
            if pitch >= 0 && pitch % 12 == 0 {
                kp.text(
                    pos2(keys.right() - 5., y + row / 2.),
                    Align2::RIGHT_CENTER,
                    format!("C{}", pitch / 12 - 1),
                    FontId::proportional(12.),
                    theme::EDGE,
                );
            }
        }
        let x = |beat: f32| rect.left() + (beat - self.beat) * self.beat_width;
        let div = self.divisions as f32;
        let right = self.beat + rect.width() / self.beat_width;
        for step in (self.beat * div).floor() as i64..=(right * div).ceil() as i64 {
            let major = step % self.divisions == 0;
            if major || self.beat_width / div >= 8. {
                p.vline(
                    x(step as f32 / div),
                    rect.y_range(),
                    Stroke::new(1., Color32::from_gray(if major { 60 } else { 40 })),
                );
            }
        }
        let time = &editor.project.time;
        let (start, _) = time.bar_at((self.beat as f64 * QUARTER as f64) as i64);
        let (end, _) = time.bar_at((right as f64 * QUARTER as f64) as i64);
        for bar in start..=end {
            p.vline(
                x(time.bar_position(bar) as f32 / QUARTER as f32),
                rect.y_range(),
                Stroke::new(1., Color32::from_gray(100)),
            );
        }
        let pointer = response.interact_pointer_pos();
        let [red, green, blue, _] = editor.current_track().disp_color.rgba();
        let note_color = Color32::from_rgb(red, green, blue);
        let mut hit = None;
        for reference in editor.current_track().visible_references() {
            let Some(group) = editor.project.group(&reference.group_id) else {
                continue;
            };
            for n in &group.notes {
                let preview = self
                    .drag
                    .filter(|d| d.note == n.id && d.reference == reference.id);
                let range = if let Some(d) = preview {
                    let start = d.onset.saturating_add(reference.blick_offset);
                    Some((
                        start.max(reference.blick_absolute_begin),
                        start
                            .saturating_add(d.duration)
                            .min(reference.visible_end()),
                    ))
                } else {
                    reference.note_range(n)
                };
                let Some((s, e)) = range else {
                    continue;
                };
                let y = rect.top()
                    + (self.top_pitch
                        - preview.map_or(n.pitch, |d| d.pitch)
                        - reference.pitch_offset) as f32
                        * row;
                let r = Rect::from_min_max(
                    pos2(x(s as f32 / QUARTER as f32), y),
                    pos2(x(e as f32 / QUARTER as f32), y + row - 1.),
                );
                if !rect.intersects(r) {
                    continue;
                }
                let selected =
                    editor.reference == Some(reference.id) && editor.selected.contains(&n.id);
                p.rect_filled(r, 3, if selected { Color32::WHITE } else { note_color });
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
                if self.tool == Tool::Select {
                    if !editor.selected.remove(&note) {
                        editor.selected.insert(note);
                    }
                } else {
                    editor.selected.clear();
                    editor.selected.insert(note);
                }
            } else if self.tool == Tool::Select {
                return false;
            } else if self.tool == Tool::Draw || (self.tool == Tool::Move && response.double_clicked()) {
                let beat =
                    (self.beat + (pt.x - rect.left()) / self.beat_width) * self.divisions as f32;
                let pitch = self.top_pitch - ((pt.y - rect.top()) / row) as i32;
                if (0..=127).contains(&pitch) {
                    editor.begin("添加音符");
                    let onset = beat.floor() as i64 * (QUARTER / self.divisions);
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
                    let duration = if self.tool == Tool::Draw { self.step() } else { QUARTER / 2 };
                    editor.add_note(onset, duration, pitch);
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
        if response.drag_stopped()
            && let Some(d) = self.drag.take()
        {
            d.commit(editor);
            changed = true;
        }
        if !ui.input(|i| i.pointer.primary_down()) {
            self.drag = None;
        }
        changed
    }
}
