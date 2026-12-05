//! Content-edit invalidation with distinct source, model and PCM ranges.
mod input;
mod records;

use crate::{
    model::QUARTER,
    synthesis::{
        plan::OwnerInput,
        score::{FRAME_SECONDS, PreparedPhrase},
        voice::Result,
    },
};
use records::RecordLayout;
use std::ops::Range;

#[derive(Clone, Debug)]
pub struct IncrementalEdit {
    pub previous_records: Range<usize>,
    pub work_records: Range<usize>,
    pub write_frames: Range<usize>,
    pub first_block: usize,
    pub stop_block: usize,
}

impl IncrementalEdit {
    /// Classify before execution. Source timing, placement and voice changes
    /// invalidate the owner; an error during an admitted local job is reported.
    pub fn between(
        old: &OwnerInput,
        new: &OwnerInput,
        previous: &PreparedPhrase,
        phrase: &PreparedPhrase,
    ) -> Result<Option<Self>> {
        // Legacy timing and manual pitch depend on neighboring notes.
        if [previous, phrase].iter().any(|phrase|
            phrase.performance_controls.as_ref().is_some_and(|controls| controls.has_legacy_controls()))
        {
            return Ok(None);
        }
        // Style controls depend on the adjacent pitches and phrase breaks.
        // Rebuild the styled owner when its score or pronunciation changes.
        if [previous, phrase].iter().any(|phrase| {
            phrase.voice_controls.as_ref().is_some_and(|voice| voice.has_singing_style())
        }) {
            return Ok(None);
        }
        // Row reuse keeps each record's phone allocation on the score clock.
        // Manual boundaries can cross records, so prepare the complete owner.
        if previous
            .records
            .iter()
            .chain(&phrase.records)
            .flat_map(|record| &record.phones)
            .any(|phone| phone.attributes.left_offset.is_some())
        {
            return Ok(None);
        }
        let Some(mut changed) = input::changed_notes(old, new) else {
            return Ok(None);
        };
        let notes = &new.notes;
        // Every following continuation may depend on the edited syllable,
        // even when a long melisma exceeds the ordinary context window.
        while changed.end < notes.len() && crate::model::is_sustain_lyric(&notes[changed.end].lyrics) {
            changed.end += 1;
        }
        let start = notes[changed.start].onset.0;
        let end = notes[changed.end - 1]
            .onset
            .0
            .saturating_add(notes[changed.end - 1].duration);
        // Invalidate whole events, including the event crossing either
        // two-quarter boundary.
        let mut first = changed.start.saturating_sub(1);
        let mut left_time = start;
        while first > 0 && left_time >= start.saturating_sub(2 * QUARTER) {
            first -= 1;
            left_time = notes[first].onset.0;
        }
        let mut last = changed.end - 1;
        let mut right_time = end;
        while last + 1 < notes.len() && right_time <= end.saturating_add(2 * QUARTER) {
            last += 1;
            right_time = notes[last].onset.0.saturating_add(notes[last].duration);
        }
        let core_begin = notes[first].onset.0;
        let core_end = notes[last].onset.0.saturating_add(notes[last].duration);
        // The second expansion supplies model input, not a PCM write range.
        let mut input_first = first;
        while input_first > 0 {
            input_first -= 1;
            let note = &notes[input_first];
            if !crate::model::is_sustain_lyric(&note.lyrics) && note.lyrics.trim() != "+"
                && note.onset.0.saturating_add(note.duration)
                    < core_begin.saturating_sub(2 * QUARTER)
            {
                break;
            }
        }
        let mut input_last = last;
        while input_last + 1 < notes.len() {
            input_last += 1;
            let note = &notes[input_last];
            if !crate::model::is_sustain_lyric(&note.lyrics) && note.lyrics.trim() != "+"
                && note.onset.0 > core_end.saturating_add(2 * QUARTER)
            {
                break;
            }
        }
        let previous_layout = RecordLayout::new(previous, &old.notes)?;
        let layout = RecordLayout::new(phrase, notes)?;
        let previous_records = previous_layout.records(input_first..input_last + 1);
        let work_records = layout.records(input_first..input_last + 1);
        let write_frames = layout.frames(&layout.records(first..last + 1));
        // Different syllable counts may change row counts, never absolute time.
        if previous.start_seconds != phrase.start_seconds
            || previous.visible_begin_seconds != phrase.visible_begin_seconds
            || previous.visible_end_seconds != phrase.visible_end_seconds
            || previous_layout.frames(&previous_records) != layout.frames(&work_records)
            || previous_layout.total_frames() != layout.total_frames()
        {
            return Ok(None);
        }
        // Edge records can contain an audible pickup or release outside
        // the first and last note. Invalidate the PCM that is actually written.
        let seconds = |frame: usize| phrase.start_seconds + frame as f64 * FRAME_SECONDS;
        let first_block = (seconds(write_frames.start).max(0.0) * 2.0).floor() as usize;
        let stop_block = (seconds(write_frames.end).max(0.0) * 2.0).ceil() as usize;
        if work_records.is_empty() || write_frames.is_empty() || first_block >= stop_block {
            return Ok(None);
        }
        Ok(Some(Self {
            previous_records,
            work_records,
            write_frames,
            first_block,
            stop_block,
        }))
    }
}
