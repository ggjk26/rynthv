mod plan;

use super::Editor;
use crate::{
    midi::MidiFile,
    model::{Group, GroupRef, Project, Track},
};
use plan::ImportPlan;

#[derive(Clone, Copy, Debug)]
pub struct ImportSummary {
    /// Total number of vocal tracks created, including polyphonic lanes.
    pub tracks: usize,
    pub notes: usize,
    /// Additional tracks needed to preserve overlapping notes.
    pub split_tracks: usize,
}

impl Editor {
    /// Adds the chosen MIDI entries at their original beat positions. The
    /// current project's tempo and meter are deliberately left unchanged.
    pub fn import_midi_tracks(
        &mut self,
        midi: &MidiFile,
        selected: &[usize],
    ) -> Result<ImportSummary, String> {
        let plan = ImportPlan::prepare(midi, selected, &self.project)?;
        self.finish();
        self.begin("导入 MIDI 音轨");
        let summary = self.append_midi(plan);
        self.finish();
        Ok(summary)
    }

    /// Import a transcription and its expression in one undoable operation.
    /// Validate and materialize everything before modifying the project.
    pub fn import_vocal_transcription(&mut self,result:&crate::synthesis::vocal_midi::VocalTranscription,strength:f32,estimated_timing:bool)->Result<ImportSummary,String>{
        self.import_vocal_transcription_at(result,strength,estimated_timing,self.project.time.start_time_seconds,true)
    }

    /// Import against the selected audio clip's absolute project seconds,
    /// including tempo changes. Keep original project timing and the audio
    /// track untouched. Round controls the note centre, not the F0 contour.
    pub fn import_vocal_transcription_at(&mut self,result:&crate::synthesis::vocal_midi::VocalTranscription,
        strength:f32,estimated_timing:bool,origin_seconds:f64,round:bool)->Result<ImportSummary,String>{
        if !origin_seconds.is_finite() || origin_seconds<0.0{return Err("Invalid vocal clip start".into());}
        let mut midi=result.midi.clone();
        for track in &mut midi.tracks{
            for note in &mut track.notes{
                let start=origin_seconds+result.midi.time.seconds_at(note.onset)-result.midi.time.start_time_seconds;
                let end=origin_seconds+result.midi.time.seconds_at(note.onset+note.duration)-result.midi.time.start_time_seconds;
                if !start.is_finite()||!end.is_finite()||start<self.project.time.start_time_seconds||end<=start{
                    return Err("Vocal notes fall outside the project timeline".into());
                }
                note.onset=self.project.time.position_at(start);
                note.duration=(self.project.time.position_at(end)-note.onset).max(1);
            }
        }
        midi.time=self.project.time.clone();
        let mut plan=ImportPlan::prepare(&midi,&[0],&self.project)?;
        if plan.lanes.len()!=1{return Err("Expected a monophonic vocal lane".into());}
        let lane=&mut plan.lanes[0];
        result.apply_lyrics(&mut lane.notes)?;
        if !round{result.apply_fractional_centres(&mut lane.notes)?;}
        if estimated_timing {result.apply_estimated_timing(&mut lane.notes)?;}
        lane.pitch_controls=result.curves_at(&self.project.time,lane.start,strength,origin_seconds)?;
        self.finish();
        self.begin("导入人声识别与音高曲线");
        let summary=self.append_midi(plan);
        self.finish();
        Ok(summary)
    }

    /// A full import starts a new unsaved project, including the MIDI time
    /// map. Undo returns to a valid blank project rather than zero tracks.
    pub fn from_midi(
        midi: &MidiFile,
        selected: &[usize],
        blank: Project,
    ) -> Result<(Self, ImportSummary), String> {
        let mut empty = blank.clone();
        empty.tracks.clear();
        let plan = ImportPlan::prepare(midi, selected, &empty)?;
        let mut editor = Self::new(blank);
        editor.begin("导入 MIDI");
        editor.project.tracks.clear();
        editor.project.time = midi.time.clone();
        let summary = editor.append_midi(plan);
        editor.finish();
        Ok((editor, summary))
    }

    fn append_midi(&mut self, plan: ImportPlan) -> ImportSummary {
        let mut first = None;
        for lane in plan.lanes {
            let mut track = Track::new(self.project.tracks.len());
            track.name = lane.name;
            track.disp_color = self.project.next_track_color();
            let mut group = Group::new(&track.name);
            group.notes = lane.notes;
            group.pitch_controls = lane.pitch_controls;
            let mut reference = GroupRef::new(&group, lane.end);
            reference.blick_absolute_begin = lane.start;
            reference.blick_offset = lane.start;
            first.get_or_insert((track.id, reference.id));
            track.groups.push(reference);
            self.project.library.push(group);
            self.project.tracks.push(track);
        }
        let (track, reference) = first.expect("import plan has at least one nonempty lane");
        self.track = track;
        self.reference = Some(reference);
        self.selected.clear();
        plan.summary
    }
}

#[cfg(test)]
mod vocal_tests{
    use super::*;
    use std::{io::Write,sync::atomic::AtomicBool};
    #[test]
    fn transcription_import_undo_redo(){
        // A local generated PCM WAV, no models or external fixture required.
        let path=std::env::temp_dir().join(format!("rynthv-import-{}.wav",uuid::Uuid::new_v4()));
        let mut w=std::fs::File::create(&path).unwrap();
        let rate=48000u32;let count=24000u32;let bytes=count*2;
        w.write_all(b"RIFF").unwrap();w.write_all(&(36+bytes).to_le_bytes()).unwrap();
        w.write_all(b"WAVEfmt ").unwrap();w.write_all(&16u32.to_le_bytes()).unwrap();
        w.write_all(&1u16.to_le_bytes()).unwrap();w.write_all(&1u16.to_le_bytes()).unwrap();
        w.write_all(&rate.to_le_bytes()).unwrap();w.write_all(&(rate*2).to_le_bytes()).unwrap();
        w.write_all(&2u16.to_le_bytes()).unwrap();w.write_all(&16u16.to_le_bytes()).unwrap();
        w.write_all(b"data").unwrap();w.write_all(&bytes.to_le_bytes()).unwrap();
        for i in 0..count{
            let x=(10000.0*(i as f32*440.0*std::f32::consts::TAU/rate as f32).sin()) as i16;
            w.write_all(&x.to_le_bytes()).unwrap();
        }
        drop(w);
        let result=crate::synthesis::vocal_midi::transcribe(&path,None,Default::default(),&AtomicBool::new(false));
        let _=std::fs::remove_file(&path);
        let result=result.unwrap();
        let mut project=Project::default();project.time.tempo[0].bpm=90.0;project.time.start_time_seconds=2.0;
        let before=project.clone();let mut editor=Editor::new(project);
        let summary=editor.import_vocal_transcription(&result,0.75,false).unwrap();
        assert_eq!(summary.tracks,1);
        assert_eq!(editor.project.time,before.time);
        assert!(!editor.group().unwrap().pitch_controls.is_empty());
        editor.undo();assert_eq!(editor.project,before);
        editor.redo();assert!(!editor.group().unwrap().pitch_controls.is_empty());
        editor.undo();
        let summary=editor.import_vocal_transcription_at(&result,0.0,false,5.0,false).unwrap();
        assert_eq!(summary.tracks,1);
        let first=editor.group().unwrap().notes.first().unwrap();
        assert!(first.extensions.contains_key("detune"));
        assert!(editor.group().unwrap().pitch_controls.is_empty());
        let original_onset=result.midi.time.seconds_at(result.midi.tracks[0].notes[0].onset);
        let actual=editor.project.time.seconds_at(editor.active_ref().unwrap().blick_offset+first.onset);
        assert!((actual-(5.0+original_onset)).abs()<1e-6);
        editor.undo();assert_eq!(editor.project,before);
    }
}
