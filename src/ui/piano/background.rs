use crate::{
    app::App,
    ui::{theme::*, track_color::TrackColors, voice_library},
};
use eframe::egui::{
    load::{SizeHint, TexturePoll},
    *,
};

pub fn draw(app: &App, ui: &Ui, canvas: Rect) {
    let top_pitch = app.view.top_pitch;
    let row_height = app.view.row_height;
    let scale = super::scale_guide::effective(app);
    let accent = TrackColors::new(app.editor.current_track()).accent;
    let scale_color =
        BLACK_ROW.lerp_to_gamma(Color32::from_rgb(accent.r(), accent.g(), accent.b()), 0.09);
    let painter = ui
        .painter()
        .with_clip_rect(canvas.intersect(ui.clip_rect()));
    let count = (canvas.height() / row_height).ceil() as i32 + 2;
    let rows = (-2..count).map(|row| {
        let pitch = top_pitch.floor() as i32 - row;
        let y = canvas.top() + (top_pitch - pitch as f32) * row_height;
        (pitch, y)
    });
    for (pitch, y) in rows.clone() {
        let r = Rect::from_min_max(pos2(canvas.left(), y), pos2(canvas.right(), y + row_height));
        let fill = if scale.enabled {
            if scale.contains(pitch) {
                scale_color
            } else {
                BLACK_ROW
            }
        } else if super::keyboard::white_index(pitch).is_some() {
            ROW
        } else {
            BLACK_ROW
        };
        painter.rect_filled(r, 0, fill);
    }
    draw_voice_illustration(app, ui, &painter, canvas);
    for (pitch, y) in rows {
        painter.hline(
            canvas.x_range(),
            y,
            if pitch.rem_euclid(12) == 0 {
                Stroke::new(1.3, Color32::from_rgb(105, 104, 116))
            } else {
                Stroke::new(0.5, Color32::from_rgb(43, 42, 45))
            },
        );
    }
}

fn draw_voice_illustration(app: &App, ui: &Ui, painter: &Painter, canvas: Rect) {
    let opacity = app.preferences.voice_illustration_opacity;
    let uri = if opacity > 0 && !app.editor.current_track().is_instrumental() {
        voice_library::selected_entry(app)
            .and_then(|entry| entry.background_path.as_deref())
            .map(voice_library::artwork::file_uri)
    } else {
        None
    };
    // Keep one full-size illustration in the image cache across repaints.
    let id = Id::new("piano-voice-illustration");
    let previous = ui.data(|data| data.get_temp::<String>(id));
    if previous != uri {
        if let Some(previous) = previous {
            ui.ctx().forget_image(&previous);
        }
        ui.data_mut(|data| {
            if let Some(uri) = &uri {
                data.insert_temp(id, uri.clone());
            } else {
                data.remove::<String>(id);
            }
        });
    }
    let limit = vec2(canvas.width() * 0.40 - 20.0, canvas.height() - 16.0);
    if limit.x <= 0.0 || limit.y <= 0.0 || !ui.is_rect_visible(canvas) {
        return;
    }
    let Some(uri) = uri else { return };
    let Ok(TexturePoll::Ready { texture }) =
        ui.ctx()
            .try_load_texture(&uri, TextureOptions::LINEAR, SizeHint::default())
    else {
        return;
    };
    let size = texture.size;
    let size = size * (limit.x / size.x).min(limit.y / size.y);
    let bottom_right = canvas.right_bottom() - vec2(20.0, 8.0);
    painter.image(
        texture.id,
        Rect::from_min_max(bottom_right - size, bottom_right),
        Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)),
        Color32::from(Rgba::from_white_alpha(f32::from(opacity) / 100.0)),
    );
}
