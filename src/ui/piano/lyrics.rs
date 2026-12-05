use super::LyricEdit;
use crate::{app::App, model::*, ui::child};
use eframe::egui::{
    text::{CCursor, CCursorRange},
    *,
};
use std::collections::BTreeSet;
pub(super) fn lyric(app: &mut App, ui: &mut Ui, rect: Rect, reference: &GroupRef) {
    let Some(mut edit) = app.lyric.take() else {
        return;
    };
    let Some(note) = app.editor.notes().iter().find(|n| n.id == edit.id) else {
        return;
    };
    let Some(mut r) = crate::ui::group_geometry::visible_note_rect(
        note,
        reference,
        rect,
        &app.view.piano,
        app.view.top_pitch,
        app.view.row_height,
    ) else {
        app.lyric = Some(edit);
        return;
    };
    let clip = crate::ui::group_geometry::clip_rect(reference, rect, &app.view.piano);
    r.max.x = r.max.x.max(r.min.x + 130.0).min(clip.right());
    let ime_consumes_keys = ui.input(|input| {
        let mut consumes_keys = edit.composing;
        for event in &input.raw.events {
            match event {
                Event::Ime(ImeEvent::Preedit { text, .. }) => {
                    edit.composing = !text.is_empty();
                    consumes_keys = true;
                }
                Event::Ime(ImeEvent::Commit(_)) => {
                    edit.composing = false;
                    consumes_keys = true;
                }
                _ => {}
            }
        }
        consumes_keys
    });
    let mut edit_ui = child(ui, r, ("lyric", edit.id));
    let response = edit_ui.add_sized(
        r.size(),
        TextEdit::singleline(&mut edit.text)
            .id(Id::new(("lyric-input", edit.id)))
            .return_key(None)
            .event_filter(EventFilter {
                tab: true,
                escape: true,
                ..Default::default()
            })
            .margin(vec2(4.0, 1.0))
            .vertical_align(Align::Center),
    );
    if edit.focus {
        response.request_focus();
        if let Some(mut state) = TextEdit::load_state(ui.ctx(), response.id) {
            state.cursor.set_char_range(Some(CCursorRange::two(
                CCursor::new(0),
                CCursor::new(edit.text.chars().count()),
            )));
            state.store(ui.ctx(), response.id);
        }
        edit.focus = false;
        ui.ctx().request_repaint();
    }
    // Enter, Tab and Escape may belong to the IME candidate window.
    let (escape, tab, enter) = ui.input(|input| {
        let pressed = |key| !ime_consumes_keys && input.key_pressed(key);
        (pressed(Key::Escape), pressed(Key::Tab), pressed(Key::Enter))
    });
    if escape {
        response.surrender_focus();
    } else if enter || tab || response.lost_focus() {
        app.editor.set_lyric(edit.id, edit.text);
        response.surrender_focus();
        if tab {
            let mut notes: Vec<_> = app
                .editor
                .notes()
                .iter()
                .filter(|n| reference.note_range(n).is_some())
                .collect();
            notes.sort_by_key(|n| n.onset);
            if let Some(next) = notes
                .iter()
                .position(|n| n.id == edit.id)
                .and_then(|i| notes.get(i + 1))
            {
                app.lyric = Some(LyricEdit {
                    id: next.id,
                    text: next.lyrics.clone(),
                    focus: true,
                    composing: false,
                });
                app.editor.selected = BTreeSet::from([next.id]);
            }
        }
    } else {
        app.lyric = Some(edit);
    }
}
