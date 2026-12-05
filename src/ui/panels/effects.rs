mod canvas;
mod layout;
mod reverb;
mod stage;

use crate::{
    app::App,
    model::{EntityId, Unison, VocalEffects},
    ui::{theme::*, track_color::TrackColors},
};
use eframe::egui::*;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Control {
    Effects,
    Unison,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Edit {
    track: EntityId,
    control: Control,
}

#[derive(Clone, Copy)]
struct PendingEdit {
    target: Edit,
    revision: u64,
}

fn edit_id() -> Id {
    Id::new("vocal-track-controls-edit")
}

impl Edit {
    fn enabled(self, app: &App, ui: &Ui) -> bool {
        !app.editor.is_editing() || self.pending(app, ui.ctx())
    }

    fn pending(self, app: &App, ctx: &Context) -> bool {
        ctx.data(|data| data.get_temp::<PendingEdit>(edit_id()))
            .is_some_and(|pending| {
                pending.target == self && pending.revision == app.editor.revision
            })
    }

    fn apply(self, app: &mut App, ui: &Ui, effects: VocalEffects, unison: Unison, dragging: bool) {
        if !self.enabled(app, ui) {
            return;
        }
        let track = app.editor.current_track();
        if (track.effects, track.unison) != (effects, unison) && effects.valid() && unison.valid() {
            let label = match self.control {
                Control::Effects => "调整人声效果",
                Control::Unison => "调整齐唱",
            };
            app.editor.begin(label);
            let track = app
                .editor
                .project
                .tracks
                .iter_mut()
                .find(|track| track.id == self.track)
                .expect("selected track exists");
            track.effects = effects;
            track.unison = unison;
            app.synthesis.preview_effects(self.track, effects, unison);
            ui.data_mut(|data| {
                data.insert_temp(
                    edit_id(),
                    PendingEdit {
                        target: self,
                        revision: app.editor.revision,
                    },
                )
            });
        }
        if !dragging && self.pending(app, ui.ctx()) {
            finish_edit(app, ui.ctx());
        }
    }
}

pub(crate) fn show_unison(app: &mut App, ui: &mut Ui) {
    let track = app.editor.current_track();
    let edit = Edit {
        track: track.id,
        control: Control::Unison,
    };
    let (effects, mut unison) = (track.effects, track.unison);
    let accent = TrackColors::new(track).accent;
    let dragging = ui
        .add_enabled_ui(edit.enabled(app, ui), |ui| {
            stage::show(
                ui,
                edit.track,
                &mut unison,
                accent,
                app.preferences.language,
            )
        })
        .inner;
    edit.apply(app, ui, effects, unison, dragging);
}

pub(super) fn show(app: &mut App, ui: &mut Ui) {
    let lang = app.preferences.language;
    let track = app.editor.current_track();
    let edit = Edit {
        track: track.id,
        control: Control::Effects,
    };
    let accent = TrackColors::new(track).accent;
    let (mut effects, unison) = (track.effects, track.unison);
    let enabled = edit.enabled(app, ui);
    let mut dragging = false;
    super::controls::padded(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 8.0;
        Frame::new()
            .fill(CANVAS)
            .corner_radius(4)
            .inner_margin(Margin::symmetric(8, 5))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let (indicator, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                    ui.painter().circle_filled(indicator.center(), 3.0, accent);
                    ui.add_sized(
                        vec2(ui.available_width(), 16.0),
                        Label::new(&track.name).truncate(),
                    )
                    .on_hover_text(&track.name);
                });
            });
        dragging = ui
            .add_enabled_ui(enabled, |ui| {
                ui.push_id(edit.track, |ui| {
                    layout::show(
                        ui,
                        &mut effects,
                        accent,
                        lang,
                        app.synthesis.effects_meter(edit.track),
                        app.editor.transport.playing,
                    )
                })
                .inner
            })
            .inner;
    });
    edit.apply(app, ui, effects, unison, dragging);
}

pub(crate) fn end_frame(app: &mut App, ctx: &Context) {
    let Some(pending) = ctx.data(|data| data.get_temp::<PendingEdit>(edit_id())) else {
        return;
    };
    if pending.revision != app.editor.revision || !app.editor.is_editing() {
        ctx.data_mut(|data| data.remove::<PendingEdit>(edit_id()));
    } else if pending.target.track != app.editor.track
        || ctx.input(|input| !input.pointer.primary_down())
    {
        finish_edit(app, ctx);
    }
}

fn finish_edit(app: &mut App, ctx: &Context) {
    app.editor.finish();
    ctx.data_mut(|data| data.remove::<PendingEdit>(edit_id()));
}
