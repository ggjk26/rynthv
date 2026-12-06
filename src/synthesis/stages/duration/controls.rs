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
    let mut default_durations = durations.clone();
    let mut offsets = Vec::with_capacity(phones.len());
    let mut predicted_start = 0.0;
    for (phone, duration) in phones.iter().zip(&durations) {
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
    apply_frames(&mut default_durations, step, None)?;
    apply_frames(&mut durations, step, Some(&offsets))?;
    Ok(PhoneAllocations {
        default_durations,
        durations,
    })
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
    fn short_phone_sequence_does_not_grow_musical_timeline(){
        let mut p=phones(&[0.001,0.001,0.001,0.001,0.001]);
        apply_frames(&mut p,0.005,None).unwrap();
        assert_eq!(p.iter().map(|p|p.frames).sum::<usize>(),1);
    }
}
