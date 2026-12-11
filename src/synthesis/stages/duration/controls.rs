use super::{DurationPrediction, DurationRecord, PhoneDuration, frontend::PhoneAllocations};
use crate::synthesis::voice::{Result, VoiceError};

pub(super) fn allocate_boundaries(
    records: &[DurationRecord],
    mut durations: Vec<PhoneDuration>,
    step: f64,
    phrase_start_seconds: f64,
) -> Result<PhoneAllocations> {
    if !phrase_start_seconds.is_finite() {
        return Err(VoiceError::new("Invalid phoneme timeline origin"));
    }
    let phones: Vec<_> = records.iter().flat_map(|record| &record.phones).collect();
    if phones.len() != durations.len() {
        return Err(VoiceError::new(
            "Phoneme control count differs from its duration allocation",
        ));
    }
    // The neural frontend has already quantized each record (including
    // any linked notes) to its own musical clock. A phrase-wide minimum
    // frame reservation can steal time from an unrelated earlier note
    // when a later record has fewer frames than phones.
    let reference = crate::synthesis::execution::reference_dsp();
    let mut default_durations = durations.clone();
    if reference {
        apply_frames(&mut default_durations, step, None)?;
    } else {
        apply_record_frames(&mut default_durations, step)?;
    }
    synchronize_seconds(&mut default_durations, step);
    let mut offsets = Vec::with_capacity(phones.len());
    let mut predicted_start = 0.0;
    // Keep reference arithmetic anchored to the original model output.
    // Ordinary editing computes explicit offsets from the displayed
    // default clock, not from a stale pre-quantization prediction.
    let baseline = if reference { &durations } else { &default_durations };
    for (phone, duration) in phones.iter().zip(baseline) {
        phone.attributes.validate().map_err(VoiceError::new)?;
        let offset = if let Some(left) = phone.attributes.left_offset {
            let source_onset = phone
                .source_note_onset_seconds
                .filter(|value| value.is_finite())
                .ok_or_else(|| {
                    VoiceError::new("A source-note phoneme boundary requires a finite source onset")
                })?;
            (source_onset - phrase_start_seconds) + left - predicted_start
        } else {
            0.0
        };
        if !offset.is_finite() {
            return Err(VoiceError::new("Non-finite phoneme onset offset"));
        }
        offsets.push(offset);
        predicted_start += duration.duration_seconds;
    }
    if reference {
        apply_frames(&mut durations, step, Some(&offsets))?;
    } else if offsets.iter().any(|offset| *offset != 0.0) {
        durations.clone_from(&default_durations);
        apply_edited_boundaries(&mut durations, step, &phones, &offsets)?;
    } else {
        durations.clone_from(&default_durations);
    }
    synchronize_seconds(&mut durations, step);
    Ok(PhoneAllocations {
        default_durations,
        durations,
    })
}

/// Keep automatic frame repairs within the record that owns the phone.
/// On very short records preserve the neural allocation rather than take
/// frames from another record or invent a duration for a missing phone.
fn apply_record_frames(durations: &mut [PhoneDuration], step: f64) -> Result<()> {
    if !step.is_finite() || step <= 0.0 {
        return Err(VoiceError::new("Invalid phoneme clock"));
    }
    let mut total = 0_usize;
    let mut start = 0;
    while start < durations.len() {
        let record = durations[start].record_index;
        let end = durations[start..].iter().position(|p| p.record_index != record)
            .map_or(durations.len(), |n| start + n);
        let rows = &mut durations[start..end];
        let frames = rows.iter().try_fold(0_usize, |sum, p| sum.checked_add(p.frames))
            .ok_or_else(|| VoiceError::new("Duration record clock overflow"))?;
        total = total.checked_add(frames)
            .filter(|&n| n <= i32::MAX as usize)
            .ok_or_else(|| VoiceError::new("Phoneme timeline exceeds supported frame range"))?;
        if rows.iter().any(|p| !p.duration_seconds.is_finite() || p.duration_seconds < 0.0) {
            return Err(VoiceError::new("Invalid phoneme clock"));
        }
        // Repair only collapsed phones when a record can afford a frame
        // per phone. Take it from a large donor, not from a neighbor note.
        if frames >= rows.len() {
            for i in 0..rows.len() {
                if rows[i].frames != 0 || (start == 0 && i == 0) { continue; }
                if let Some(donor) = (0..rows.len()).filter(|&j| rows[j].frames > 1)
                    .max_by_key(|&j| (rows[j].frames, std::cmp::Reverse(i.abs_diff(j))))
                {
                    rows[donor].frames -= 1;
                    rows[i].frames = 1;
                }
            }
        }
        start = end;
    }
    Ok(())
}

fn synchronize_seconds(durations: &mut [PhoneDuration], step: f64) {
    for phone in durations {
        phone.duration_seconds = phone.frames as f64 * step;
    }
}

/// Move only explicitly edited internal boundaries. Unedited boundaries
/// (including record boundaries) are anchors, not candidates for another
/// phrase-wide minimum-frame pass. Adjacent edits are bounded by the next
/// unedited anchor. Existing zero-frame phones remain valid.
fn apply_edited_boundaries(
    durations: &mut [PhoneDuration],
    step: f64,
    phones: &[&super::frontend::ExplicitPhone],
    offsets: &[f64],
) -> Result<()> {
    let mut boundaries = Vec::with_capacity(durations.len() + 1);
    boundaries.push(0_usize);
    for phone in durations.iter() {
        let next = boundaries.last().copied().unwrap().checked_add(phone.frames)
            .ok_or_else(|| VoiceError::new("Phoneme boundary overflow"))?;
        boundaries.push(next);
    }
    let original = boundaries.clone();
    let count = durations.len();
    let mut start = 1;
    while start < count {
        if phones[start].attributes.left_offset.is_none() {
            start += 1;
            continue;
        }
        let mut end = start + 1;
        while end < count && phones[end].attributes.left_offset.is_some() { end += 1; }
        let right = original[end];
        for index in start..end {
            let target = super::frontend::rounded_frames(original[index] as f64 + offsets[index] / step);
            if !target.is_finite() { return Err(VoiceError::new("Invalid phoneme boundary")); }
            // Do not collapse an originally audible phone if the anchored
            // interval has room. Zero-frame originals need no reservation.
            let minimum = boundaries[index - 1]
                + usize::from(durations[index - 1].frames > 0);
            let reserve = durations[index..end].iter().filter(|p| p.frames > 0).count();
            let maximum = right.saturating_sub(reserve);
            boundaries[index] = (target.max(0.0) as usize).clamp(minimum.min(maximum), maximum);
        }
        start = end;
    }
    for (index, phone) in durations.iter_mut().enumerate() {
        phone.frames = boundaries[index + 1] - boundaries[index];
    }
    Ok(())
}

fn apply_frames(durations: &mut [PhoneDuration], step: f64, offsets: Option<&[f64]>) -> Result<()> {
    if !step.is_finite() || step <= 0.0 || durations.iter().any(|p|!p.duration_seconds.is_finite()||p.duration_seconds<0.0){
        return Err(VoiceError::new("Invalid phoneme clock"));
    }
    let total_seconds=durations.iter().map(|p|p.duration_seconds).sum::<f64>();
    let total=super::frontend::rounded_frames(total_seconds/step);
    if !total.is_finite()||total<0.0||total>i32::MAX as f64{
        return Err(VoiceError::new("Phoneme timeline exceeds supported frame range"));
    }
    let total=total as usize;
    let count=durations.len();
    let mut seconds=0.0;
    let mut previous=0_usize;
    for (index,phone) in durations.iter_mut().enumerate(){
        seconds+=phone.duration_seconds;
        let offset=offsets.and_then(|v|v.get(index+1)).copied().unwrap_or(0.0);
        let boundary=super::frontend::rounded_frames((seconds+offset)/step);
        if !boundary.is_finite(){return Err(VoiceError::new("Invalid phoneme boundary"));}
        // Preserve the original phrase clock. Reserve one frame for each
        // remaining phone if there is enough time. If not, zero-duration
        // phones are preferable to extending the song beyond its score.
        let remaining=count-index-1;
        let can_reserve=total.saturating_sub(previous)>=remaining+usize::from(index>0);
        let minimum=previous+usize::from(index>0&&can_reserve);
        let maximum=if can_reserve{total-remaining}else{total};
        let end=if remaining==0{total}else{(boundary.max(0.0) as usize).clamp(minimum,maximum)};
        phone.frames=end-previous;
        previous=end;
    }
    Ok(())
}

pub(super) fn apply_impulses(
    records: &[DurationRecord],
    prediction: &mut DurationPrediction,
) -> Result<()> {
    let supports_impulses = !prediction.impulse_values.is_empty();
    for (index, phone) in records.iter().flat_map(|record| &record.phones).enumerate() {
        phone.attributes.validate().map_err(VoiceError::new)?;
        if phone.attributes.activity.is_some() || phone.attributes.position.is_some() {
            if !supports_impulses {
                return Err(VoiceError::new(
                    "This voice does not support phoneme activity or position controls",
                ));
            }
            if let Some(value) = phone.attributes.activity {
                *prediction
                    .impulse_values
                    .get_mut(index)
                    .ok_or_else(|| VoiceError::new("Phoneme activity prediction is missing"))? =
                    value;
            }
            if let Some(value) = phone.attributes.position {
                *prediction
                    .impulse_positions
                    .get_mut(index)
                    .ok_or_else(|| VoiceError::new("Phoneme position prediction is missing"))? =
                    value as f32;
            }
        }
    }
    Ok(())
}


#[cfg(test)]
mod bounded_clock_tests{
    use super::*;
    fn phones(seconds:&[f64])->Vec<PhoneDuration>{
        seconds.iter().enumerate().map(|(phone_index,&duration_seconds)|PhoneDuration{
            record_index:0,phone_index,duration_seconds,frames:0,
        }).collect()
    }
    #[test]
    fn offset_cannot_extend_phrase_or_consume_following_phones(){
        let mut p=phones(&[0.01,0.02,0.01]);
        apply_frames(&mut p,0.005,Some(&[0.0,0.5,0.0])).unwrap();
        assert_eq!(p.iter().map(|p|p.frames).collect::<Vec<_>>(),[6,1,1]);
        apply_frames(&mut p,0.005,Some(&[0.0,-0.5,0.0])).unwrap();
        assert_eq!(p.iter().map(|p|p.frames).collect::<Vec<_>>(),[0,6,2]);
    }
    #[test]
    fn automatic_short_records_do_not_steal_from_earlier_notes(){
        let mut p = phones(&[0.05, 0.0, 0.005, 0.0]);
        for (index, row) in p.iter_mut().enumerate() {
            row.record_index = usize::from(index > 0);
            row.frames = [10, 0, 1, 0][index];
        }
        apply_record_frames(&mut p, 0.005).unwrap();
        assert_eq!(p.iter().map(|p|p.frames).collect::<Vec<_>>(), [10, 0, 1, 0]);
        synchronize_seconds(&mut p, 0.005);
        assert_eq!(p[0].duration_seconds, 0.05);
        assert_eq!(p[2].duration_seconds, 0.005);
    }

    #[test]
    fn local_repair_and_manual_offsets_leave_other_boundaries_unchanged(){
        let mut p = phones(&[0.01, 0.0, 0.03, 0.02]);
        for (i, row) in p.iter_mut().enumerate() {
            row.record_index = usize::from(i == 3);
            row.frames = [2, 0, 6, 4][i];
        }
        apply_record_frames(&mut p, 0.005).unwrap();
        assert_eq!(p.iter().map(|p|p.frames).collect::<Vec<_>>(), [2, 1, 5, 4]);
        let mut explicit: Vec<_> = (0..4).map(|_| super::super::frontend::ExplicitPhone {
            language: "english".into(), token: "a".into(), duration_seconds: None,
            source: None, attributes: Default::default(), source_note_onset_seconds: None,
        }).collect();
        explicit[2].attributes.left_offset = Some(0.5);
        let refs: Vec<_> = explicit.iter().collect();
        apply_edited_boundaries(&mut p, 0.005, &refs, &[0.0, 0.0, 0.5, 0.0]).unwrap();
        assert_eq!(p.iter().map(|p|p.frames).collect::<Vec<_>>(), [2, 5, 1, 4]);
        synchronize_seconds(&mut p, 0.005);
        assert!(p.iter().all(|p| p.duration_seconds == p.frames as f64 * 0.005));
    }

    #[test]
    fn short_phone_sequence_does_not_grow_musical_timeline(){
        let mut p=phones(&[0.001,0.001,0.001,0.001,0.001]);
        apply_frames(&mut p,0.005,None).unwrap();
        assert_eq!(p.iter().map(|p|p.frames).sum::<usize>(),1);
    }
}
