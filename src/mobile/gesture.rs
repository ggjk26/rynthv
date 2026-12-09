use crate::{
    editor::Editor,
    model::{EntityId, GroupRef, Note, QUARTER},
};
use eframe::egui::{Pos2, Vec2};

pub(super) const ROW: f32 = 27.0;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Tool {
    Move,
    Draw,
    Resize,
    Pan,
    Select,
}

impl Tool {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Move => "移动",
            Self::Draw => "绘制",
            Self::Resize => "时值",
            Self::Select => "多选",
            Self::Pan => "平移",
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Drag {
    pub reference: EntityId,
    pub note: EntityId,
    pub onset: i64,
    pub duration: i64,
    pub pitch: i32,
    origin: Pos2,
    tool: Tool,
}

impl Drag {
    pub fn new(r: &GroupRef, n: &Note, origin: Pos2, tool: Tool) -> Self {
        Self {
            reference: r.id,
            note: n.id,
            onset: n.onset,
            duration: n.duration,
            pitch: n.pitch,
            origin,
            tool,
        }
    }

    pub fn update(&mut self, r: &GroupRef, n: &Note, pointer: Pos2, width: f32, divisions: i64) {
        let Vec2 { x, y } = pointer - self.origin;
        let delta = (x / width * divisions as f32).round() as i64 * (QUARTER / divisions);
        let start = r.blick_absolute_begin.saturating_sub(r.blick_offset);
        let end = r.visible_end().saturating_sub(r.blick_offset);
        if self.tool == Tool::Resize {
            let change = delta.clamp(
                1 - n.duration,
                end.saturating_sub(n.onset)
                    .saturating_sub(n.duration)
                    .max(0),
            );
            self.duration = n.duration.saturating_add(change);
        } else {
            let change = delta.clamp(
                start.saturating_sub(n.onset).min(0),
                end.saturating_sub(n.onset)
                    .saturating_sub(n.duration)
                    .max(0),
            );
            self.onset = n.onset.saturating_add(change);
            self.pitch = (n.pitch - (y / ROW).round() as i32).clamp(0, 127);
        }
    }

    pub fn commit(self, editor: &mut Editor) {
        if editor.reference != Some(self.reference) {
            return;
        }
        editor.begin("拖动音符");
        if let Some(n) = editor
            .group_mut()
            .and_then(|g| g.notes.iter_mut().find(|n| n.id == self.note))
        {
            n.onset = self.onset;
            n.duration = self.duration;
            n.pitch = self.pitch;
        }
        editor.finish();
    }
}
