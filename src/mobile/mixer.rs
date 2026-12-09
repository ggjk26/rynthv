use crate::{
    editor::Editor,
    model::{EntityId, TrackColor},
};
use eframe::egui::*;
use serde_json::Value;

// Keep drag previews in the widget. A completed gesture makes one undo entry
// and one project revision, so moving a fader never schedules a render per pixel.
fn fader(
    ui: &mut Ui,
    key: Id,
    value: f64,
    range: std::ops::RangeInclusive<f64>,
    step: f64,
    label: &str,
) -> Option<f64> {
    let mut preview = ui.data(|d| d.get_temp::<f64>(key)).unwrap_or(value);
    let response = ui.add(
        Slider::new(&mut preview, range)
            .clamping(SliderClamping::Edits)
            .step_by(step)
            .text(label),
    );
    if response.dragged() {
        ui.data_mut(|d| d.insert_temp(key, preview));
        return None;
    }
    ui.data_mut(|d| d.remove::<f64>(key));
    ((response.changed() || response.drag_stopped()) && preview != value).then_some(preview)
}

enum Edit {
    Field(&'static str, Value),
    Move(isize),
    Color(TrackColor),
}

pub(super) fn show(ui: &mut Ui, editor: &mut Editor) {
    let mut edit: Option<(EntityId, Edit)> = None;
    ScrollArea::vertical()
        .id_salt("track-mixer")
        .show(ui, |ui| {
            for (index, track) in editor.project.tracks.iter().enumerate() {
                let id = track.id;
                ui.push_id(id, |ui| {
                    let mute = track
                        .mixer
                        .get("mute")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let solo = track
                        .mixer
                        .get("solo")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let gain = track
                        .mixer
                        .get("gainDecibel")
                        .and_then(Value::as_f64)
                        .unwrap_or(0.);
                    let pan = track.mixer.get("pan").and_then(Value::as_f64).unwrap_or(0.);
                    let [r, g, b, _] = track.disp_color.rgba();
                    let color = Color32::from_rgb(r, g, b);
                    ui.horizontal_wrapped(|ui| {
                        ui.menu_button(
                            RichText::new(format!("{} ▾", track.name)).color(color),
                            |ui| {
                                for (label, delta, enabled) in [
                                    ("上移音轨", -1, index > 0),
                                    ("下移音轨", 1, index + 1 < editor.project.tracks.len()),
                                ] {
                                    if ui.add_enabled(enabled, Button::new(label)).clicked() {
                                        edit = Some((id, Edit::Move(delta)));
                                        ui.close();
                                    }
                                }
                                ui.menu_button("轨道颜色", |ui| {
                                    Grid::new("colors").show(ui, |ui| {
                                        for (i, (name, c)) in
                                            TrackColor::PALETTE.into_iter().enumerate()
                                        {
                                            if ui
                                                .selectable_label(c == track.disp_color, name)
                                                .clicked()
                                            {
                                                edit = Some((id, Edit::Color(c)));
                                                ui.close();
                                            }
                                            if i % 3 == 2 {
                                                ui.end_row();
                                            }
                                        }
                                    });
                                });
                            },
                        );
                        if ui.selectable_label(mute, "静音").clicked() {
                            edit = Some((id, Edit::Field("mute", (!mute).into())));
                        }
                        if ui.selectable_label(solo, "独听").clicked() {
                            edit = Some((id, Edit::Field("solo", (!solo).into())));
                        }
                        let key = ui.id().with(editor.revision);
                        if let Some(v) = fader(ui, key.with("gain"), gain, -60.0..=12.0, 0.5, "dB")
                        {
                            edit = Some((id, Edit::Field("gainDecibel", v.into())));
                        }
                        if let Some(v) = fader(ui, key.with("pan"), pan, -1.0..=1.0, 0.01, "声像")
                        {
                            edit = Some((id, Edit::Field("pan", v.into())));
                        }
                    });
                    ui.separator();
                });
            }
        });
    if let Some((id, edit)) = edit {
        match edit {
            Edit::Move(delta) => editor.reorder_track(id, delta),
            Edit::Color(color) => editor.set_track_color(id, color),
            Edit::Field(field, value) => {
                if let Some(index) = editor.project.tracks.iter().position(|t| t.id == id) {
                    editor.begin("调整轨道混音");
                    editor.project.tracks[index]
                        .mixer
                        .insert(field.into(), value);
                    editor.finish();
                }
            }
        }
    }
}
