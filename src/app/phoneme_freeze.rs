//! Commit automatic pronunciation only after the current voice has produced
//! a matching phoneme snapshot. Do not guess pronunciation from lyrics here.
use super::App;
use crate::{
    model::{EntityId, Group, GroupRef},
    synthesis::{plan::OwnerId, rendered::PhonemeSnapshot},
};
use std::collections::BTreeMap;

impl App {
    pub(crate) fn matching_phonemes(
        &self,
        reference: &GroupRef,
        group: &Group,
    ) -> Option<&PhonemeSnapshot> {
        let owner = OwnerId(reference.id);
        if !self.editor.is_editing()
            && let Some(snapshot) = self.synthesis.phonemes_current(owner, self.editor.revision)
        {
            return Some(snapshot);
        }
        let snapshot = self.synthesis.phonemes(owner)?;
        snapshot
            .input
            .matches_project(
                &self.editor.project,
                self.editor.current_track(),
                reference,
                group,
            )
            .then_some(snapshot)
    }

    pub(super) fn freeze_rendered_phonemes(&mut self) {
        // Accent variants are derived from the current style; freezing one
        // would prevent the same note from returning to its baseline reading.
        if self.editor.current_track().singing_style.uses_older_initials()
            || self.editor.is_editing()
            || self.editor.transport.playing
            || self.gesture.is_some()
            || self.group_gesture.is_some()
            || self.lyric.is_some()
            || self.phoneme_text.is_some()
        {
            return;
        }
        let Some(reference) = self.editor.active_ref() else {
            return;
        };
        let Some(group) = self.editor.group() else {
            return;
        };
        let Some(snapshot) = self.matching_phonemes(reference, group) else {
            return;
        };
        let updates: BTreeMap<EntityId, String> = group
            .notes
            .iter()
            .filter(|note| !crate::model::is_sustain_lyric(&note.lyrics) &&
                (note.phonemes.trim().is_empty() ||
                    (note.automatic_phonemes && !note.attributes.contains_key("phonemes"))))
            // A native snapshot is not necessarily written in the project's
            // explicitly selected alphabet. Preserve the original input.
            .filter(|note| !crate::model::language::has_phoneme_alphabet(
                &note.attributes,&reference.database,&self.editor.current_track().main_ref.database))
            // Literal lyric spans already fix the pronunciation and may mark
            // syllable boundaries that a flat phone label cannot retain.
            .filter(|note| {
                !note
                    .lyrics
                    .split('\u{3000}')
                    .any(|span| span.trim_start().starts_with('.'))
            })
            .filter_map(|note| {
                let text = snapshot.data.label(note.id)?;
                // Temporary dictionary/voice misses must be retried on a later edit.
                (text!=note.phonemes.trim() && text.split_whitespace()
                    .any(|token| !matches!(token, "sil" | "pau")))
                    .then(|| (note.id, text.to_owned()))
            })
            .collect();
        if updates.is_empty() {
            return;
        }
        // A linked group shared by multiple instances may have different
        // singer overrides. Do not bake one instance's phonemes into the
        // shared group, as that would silently change the other singers.
        let shared = self
            .editor
            .project
            .tracks
            .iter()
            .flat_map(|track| track.references())
            .filter(|item| item.group_id == reference.group_id)
            .count()
            > 1;
        if shared {
            return;
        }
        self.editor.begin("固定首次渲染音素");
        if let Some(group) = self.editor.group_mut() {
            for note in &mut group.notes {
                if let Some(text) = updates.get(&note.id) {
                    note.phonemes.clone_from(text);
                    note.automatic_phonemes = true;
                }
            }
        }
        self.editor.finish();
    }
}
