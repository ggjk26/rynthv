//! Compatibility DSP for documented SV1 manual pitch controls.
//! The exact Studio implementation is not public. This is an independent
//! smoothstep portamento and sinusoidal vibrato approximation.
use crate::{
    model::{Extra, NoteMode, SourcePhone},
    synthesis::{plan::{GlobalBlick, OwnerInput}, voice::{Result, VoiceError}},
};
use serde_json::Value;
use std::collections::BTreeMap;

const PITCH_KEYS: [&str; 11] = ["tF0Offset", "tF0Left", "tF0Right", "dF0Left", "dF0Right",
    "tF0VbrStart", "tF0VbrLeft", "tF0VbrRight", "dF0Vbr", "pF0Vbr", "fF0Vbr"];

#[derive(Clone, Debug)]
struct Span {
    begin: f64, end: f64, pitch: f64, manual: bool,
    offset: f64, left: f64, right: f64, depth_left: f64, depth_right: f64,
    vibrato_start: f64, fade_in: f64, fade_out: f64, depth: f64, phase: f64, frequency: f64,
}

#[derive(Clone, Debug, Default)]
pub(super) struct LegacyControls {
    notes: Vec<Span>,
    durations: BTreeMap<u64, Vec<Option<f64>>>,
    offsets: BTreeMap<u64, f64>,
}

fn number(attributes: &Extra, key: &str) -> Option<f64> {
    attributes.get(key).and_then(Value::as_f64).filter(|v| v.is_finite())
}

impl LegacyControls {
    pub(super) fn new(input: &OwnerInput) -> Result<Self> {
        let mut output = Self::default();
        for note in &input.notes {
            if super::super::options::muted(&note.attributes)? { continue; }
            let inherited = |key: &str| {
                [&input.voice.instance_options, &input.voice.track_default_options]
                    .into_iter().find_map(|options| options.get("voice")
                        .and_then(|voice| voice.get(key)).and_then(Value::as_f64)
                        .filter(|v| v.is_finite()))
            };
            let resolve = |key: &str| number(&note.attributes, key).or_else(|| inherited(key));
            if let Some(values) = note.attributes.get("dur").and_then(Value::as_array) {
                let values: Vec<_> = values.iter().map(|value| value.as_f64()
                    .filter(|v| v.is_finite() && *v >= 0.0).map(|v| v.min(100.0))).collect();
                if values.iter().any(|value| value.is_some_and(|v| v != 1.0)) {
                    output.durations.insert(note.id, values);
                }
            }
            if let Some(offset) = number(&note.attributes, "tNoteOffset").filter(|v| *v != 0.0) {
                output.offsets.insert(note.id, offset.clamp(-0.1, 0.1));
            }
            let auto = note.extensions.get("instantMode").or_else(|| note.attributes.get("instantMode")).and_then(Value::as_bool);
            let manual = NoteMode::parse(&note.musical_type).ok() == Some(NoteMode::Singing)
                && auto != Some(true)
                && PITCH_KEYS.into_iter().any(|key| resolve(key).is_some());
            let global = note.onset.0.checked_add(input.content_offset.0)
                .ok_or_else(|| VoiceError::new("Legacy note onset overflow"))?;
            let end = global.checked_add(note.duration)
                .ok_or_else(|| VoiceError::new("Legacy note end overflow"))?;
            let begin = input.tempo.seconds_at(GlobalBlick(global));
            let end = input.tempo.seconds_at(GlobalBlick(end));
            if !begin.is_finite() || !end.is_finite() || end <= begin {
                return Err(VoiceError::new("Invalid legacy note clock"));
            }
            let value = |key, default: f64, min: f64, max: f64| resolve(key).unwrap_or(default).clamp(min, max);
            output.notes.push(Span {
                begin, end,
                pitch: f64::from(note.pitch) + f64::from(input.pitch_offset)
                    + note.extensions.get("detune").and_then(Value::as_f64).unwrap_or(0.0) / 100.0,
                manual,
                offset: value("tF0Offset", 0.0, -0.5, 0.5),
                left: value("tF0Left", 0.1, 0.0, 0.5),
                right: value("tF0Right", 0.1, 0.0, 0.5),
                depth_left: value("dF0Left", 0.0, -12.0, 12.0),
                depth_right: value("dF0Right", 0.0, -12.0, 12.0),
                vibrato_start: value("tF0VbrStart", 0.25, 0.0, 600.0),
                fade_in: value("tF0VbrLeft", 0.1, 0.0, 10.0),
                fade_out: value("tF0VbrRight", 0.1, 0.0, 10.0),
                depth: value("dF0Vbr", 0.0, 0.0, 12.0),
                phase: value("pF0Vbr", 0.0, -std::f64::consts::PI, std::f64::consts::PI),
                frequency: value("fF0Vbr", 5.5, 0.0, 20.0),
            });
        }
        output.notes.sort_by(|a,b| a.begin.total_cmp(&b.begin));
        if !output.notes.iter().any(|note| note.manual) { output.notes.clear(); }
        Ok(output)
    }

    pub(super) fn is_active(&self) -> bool {
        !self.notes.is_empty() || !self.durations.is_empty() || !self.offsets.is_empty()
    }

    pub(super) fn memory_bytes(&self) -> usize {
        self.notes.capacity() * std::mem::size_of::<Span>() + self.durations.values()
            .map(|v| v.capacity() * std::mem::size_of::<Option<f64>>()).sum::<usize>()
            + self.offsets.len() * std::mem::size_of::<(u64, f64)>()
    }

    pub(super) fn has_phone_timing(&self,note_id:u64)->bool{
        self.durations.contains_key(&note_id)||self.offsets.contains_key(&note_id)
    }

    pub(super) fn duration(&self, source: SourcePhone) -> Option<f64> {
        self.durations.get(&source.note_id)?.get(source.phone_index).copied().flatten()
    }

    pub(super) fn offset(&self, source: SourcePhone) -> Option<f64> {
        if source.phone_index != 0 { return None; }
        self.offsets.get(&source.note_id).copied()
    }

    pub(super) fn pitch(&self, seconds: f64, tuning: f64, modulation: f64) -> Option<f32> {
        let index = self.notes.partition_point(|note| note.end <= seconds);
        let note = self.notes.get(index)?;
        if !note.manual || seconds < note.begin || seconds >= note.end { return None; }
        let previous = index.checked_sub(1).and_then(|i| self.notes.get(i))
            .filter(|previous| (previous.end - note.begin).abs() < 1e-6);
        let next = self.notes.get(index + 1)
            .filter(|next| (note.end - next.begin).abs() < 1e-6);
        let mut pitch = note.pitch;
        if let Some(previous) = previous {
            pitch += transition(previous, note, seconds) - note.pitch;
        }
        if let Some(next) = next {
            pitch += transition(note, next, seconds) - note.pitch;
        }
        let age = seconds - note.begin;
        let remaining = note.end - seconds;
        pitch += note.depth_left * lobe(age, note.left.min((note.end-note.begin)*0.5));
        pitch += note.depth_right * lobe(remaining, note.right.min((note.end-note.begin)*0.5));
        let vibrato_age = age - note.vibrato_start;
        if vibrato_age >= 0.0 {
            let fade = |time: f64, duration: f64| if duration <= 0.0 { 1.0 } else { smooth(time/duration) };
            pitch += note.depth * fade(vibrato_age, note.fade_in) * fade(remaining, note.fade_out)
                * modulation.clamp(0.0, 2.0)
                * (std::f64::consts::TAU * note.frequency * vibrato_age + note.phase).sin();
        }
        Some((pitch + tuning).clamp(0.0, 127.0) as f32)
    }
}

fn smooth(x: f64) -> f64 {
    let x = x.clamp(0.0, 1.0);
    x*x*(3.0-2.0*x)
}
fn lobe(time: f64, width: f64) -> f64 {
    if width <= 0.0 || time < 0.0 || time >= width { 0.0 }
    else { (std::f64::consts::PI * time / width).sin().powi(2) }
}
fn transition(left: &Span, right: &Span, seconds: f64) -> f64 {
    let boundary = right.begin + right.offset;
    let before = left.right.min((left.end-left.begin)*0.5);
    let after = right.left.min((right.end-right.begin)*0.5);
    let width = before + after;
    let weight = if width <= 0.0 { if seconds >= boundary { 1.0 } else { 0.0 } }
        else { smooth((seconds - (boundary-before))/width) };
    left.pitch + (right.pitch-left.pitch)*weight
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{model::{Note, Project, QUARTER}, synthesis::plan::Planner};
    use serde_json::json;

    #[test]
    fn manual_transition_vibrato_and_duration_are_real_controls() {
        let mut project = Project::default();
        let mut first = Note::new(0, QUARTER, 60);
        let mut second = Note::new(QUARTER, QUARTER, 64);
        first.attributes.insert("tF0Right".into(), json!(0.1));
        second.attributes.insert("tF0Left".into(), json!(0.1));
        second.attributes.insert("tF0VbrStart".into(), json!(0.0));
        second.attributes.insert("tF0VbrLeft".into(), json!(0.0));
        second.attributes.insert("tF0VbrRight".into(), json!(0.0));
        second.attributes.insert("dF0Vbr".into(), json!(1.0));
        second.attributes.insert("fF0Vbr".into(), json!(5.0));
        second.attributes.insert("dur".into(), json!([2.0, 0.5]));
        second.attributes.insert("tNoteOffset".into(), json!(-0.025));
        let id = second.id;
        project.tracks[0].main_group.notes = vec![first, second];
        let mut planner = Planner::default();
        let plan = planner.update(&project, 1, |_| None);
        let controls = LegacyControls::new(&plan.requests.values().next().unwrap().input).unwrap();
        assert_eq!(controls.duration(SourcePhone {note_id:id,phone_index:0}), Some(2.0));
        assert_eq!(controls.offset(SourcePhone {note_id:id,phone_index:0}), Some(-0.025));
        assert_eq!(controls.offset(SourcePhone {note_id:id,phone_index:1}), None);
        assert_eq!(controls.pitch(0.5, 0.0, 0.0), Some(62.0));
        assert_eq!(controls.pitch(0.75, 0.0, 0.0), Some(64.0));
        assert!((controls.pitch(0.75, 0.0, 1.0).unwrap()-65.0).abs() < 1e-4);
        assert_eq!(controls.pitch(1.1, 0.0, 1.0), None);
    }
}
