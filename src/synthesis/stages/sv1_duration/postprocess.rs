use crate::synthesis::{
    stages::duration::{DurationRecord, PhoneDuration},
    voice::{PreparedTree, Result, VoiceError},
};

use super::frontend;

pub(super) fn execute(
    tree: &PreparedTree,
    frontend: usize,
    records: &[DurationRecord],
    scalars: &[f32],
) -> Result<(Vec<PhoneDuration>, Vec<f64>)> {
    let normalizer = tree.range_normalizer(tree.node(frontend)?.children[3])?;
    let mut values = vec![0.0; scalars.len()];
    normalizer
        .denormalize(scalars, &mut values)
        .map_err(|error| VoiceError::new(error.to_string()))?;
    let mut result = Vec::with_capacity(scalars.len());
    let mut record_seconds = Vec::with_capacity(records.len());
    let mut cursor = 0_usize;
    let mut carry = 0.0_f64;
    let mut linked_clock=std::collections::VecDeque::new();
    for (record_index, record) in records.iter().enumerate() {
        let (_, seconds) = frontend::timing(record)?;
        let count = record.phones.len();
        let end = cursor
            .checked_add(count)
            .filter(|end| *end <= values.len())
            .ok_or_else(|| VoiceError::new("SV1 duration scalar count differs from its records"))?;
        let predictions = &mut values[cursor..end];
        cursor = end;
        if let Some(tied_seconds)=linked_clock.pop_front(){
            if !predictions.is_empty()||!record.linked_durations_seconds.is_empty(){
                return Err(VoiceError::new("Native DDS linked duration has a second phoneme owner"));
            }
            record_seconds.push(tied_seconds);
            continue;
        }
        if predictions.is_empty() {
            record_seconds.push(borrow_onset(seconds, &[], &[], &mut carry));
            continue;
        }
        // Evaluate the exponential and sum in f32, then scale by f64 record
        // seconds. Round the duration to f32 before storing it as f64.
        for value in predictions.iter_mut() {
            *value = value.exp();
        }
        let sum = predictions.iter().fold(0.0_f32, |sum, value| sum + value);
        if !sum.is_finite() || sum <= 0.0 {
            return Err(VoiceError::new(
                "SV1 duration prediction cannot be normalized",
            ));
        }
        let reciprocal = sum.recip();
        let sustained=crate::synthesis::stages::duration::frontend::linked_nucleus(tree,record)?;
        let extra=if sustained.is_some(){record.linked_durations_seconds.iter().sum::<f64>()}else{0.0};
        let base=seconds-extra;
        let mut seconds_by_phone: Vec<_> = predictions
            .iter()
            .map(|value| f64::from((f64::from(*value * reciprocal) * base) as f32))
            .collect();
        let classes = record
            .phones
            .iter()
            .map(|phone| {
                tree.resolve_phone(&phone.language, &phone.token)
                    .map(|phone| phone.source_class)
            })
            .collect::<Result<Vec<_>>>()?;
        let target = borrow_onset(seconds, &seconds_by_phone, &classes, &mut carry);
        if record.linked_durations_seconds.is_empty(){
            record_seconds.push(target);
        }else{
            // Validate every linked record against the actual separate score
            // row before deriving its F0 clock. Do not count it twice or
            // consume onset borrowing a second time.
            let end=record_index.checked_add(1+record.linked_durations_seconds.len())
                .ok_or_else(||VoiceError::new("Native DDS sustain index overflow"))?;
            let ties=records.get(record_index+1..end)
                .ok_or_else(||VoiceError::new("Native DDS sustain extends beyond score"))?;
            for (tie,&expected) in ties.iter().zip(&record.linked_durations_seconds){
                if !tie.phones.is_empty()||!tie.linked_durations_seconds.is_empty()
                    ||(frontend::timing(tie)?.1-expected).abs()>1e-8{
                    return Err(VoiceError::new("Native DDS linked note clock differs from score"));
                }
            }
            let mut nominal=vec![record.note.duration_seconds/f64::from(record.parts)];
            nominal.extend_from_slice(&record.linked_durations_seconds);
            let mut split=split_linked_clock(&nominal,target)?.into_iter();
            record_seconds.push(split.next().expect("nonempty linked owner"));
            linked_clock.extend(split);
        }
        // Use the base syllable clock for consonants; reserve the linked
        // time for its nucleus. If earlier onset borrowing shortened the
        // chain, reduce the reserved time proportionally with its clock.
        let reserved=if target<seconds{extra*target/seconds}else{extra};
        redistribute(&mut seconds_by_phone, &classes, target-reserved)?;
        if let Some(index)=sustained{seconds_by_phone[index]+=reserved;}
        // The native DDS clock reserves a single frame, but a consonant
        // whose continuous allocation collapsed can still lose its attack.
        // Preserve the borrowed record target and the independent F0 clock.
        if !crate::synthesis::execution::reference_dsp()
            && crate::synthesis::stages::duration::frontend::automatic_articulation(record) {
            let step=frontend::timing(record)?.0;
            let classes=crate::synthesis::stages::duration::frontend::articulation_classes(tree,record)?;
            crate::synthesis::stages::duration::frontend::protect_articulation(
                &mut seconds_by_phone,&classes,step,step*2.0,step*4.0);
        }
        result.extend(seconds_by_phone.into_iter().enumerate().map(
            |(phone_index, duration_seconds)| PhoneDuration {
                record_index,
                phone_index,
                duration_seconds,
                frames: 0,
            },
        ));
    }
    if cursor != values.len() || !linked_clock.is_empty() {
        return Err(VoiceError::new(
            "SV1 duration has surplus scalar predictions",
        ));
    }
    if let Some(first) = records.first() {
        let mut clock = AcousticClock::new(frontend::timing(first)?.0);
        for phone in &mut result {
            phone.frames = clock.advance(phone.duration_seconds)?;
        }
    }
    Ok((result, record_seconds))
}

/// The native DDS acoustic clock truncates cumulative boundaries and
/// reserves at least one frame for each input phone.
pub(crate) struct AcousticClock {
    reciprocal_step: f64,
    accumulated: f64,
    previous: usize,
}

impl AcousticClock {
    pub(crate) fn new(hop_seconds: f64) -> Self {
        Self {
            reciprocal_step: hop_seconds.recip(),
            accumulated: 0.0,
            previous: 0,
        }
    }

    pub(crate) fn advance(&mut self, seconds: f64) -> Result<usize> {
        self.accumulated += seconds;
        let boundary = (self.accumulated * self.reciprocal_step).trunc();
        if !boundary.is_finite() || boundary < 0.0 || boundary >= f64::from(i32::MAX) {
            return Err(VoiceError::new(
                "SV1 acoustic phone boundary exceeds its frame range",
            ));
        }
        let end = (boundary as usize).max(self.previous + 1);
        if end >= i32::MAX as usize {
            return Err(VoiceError::new(
                "SV1 acoustic phone boundary exceeds its frame range",
            ));
        }
        let frames = end - self.previous;
        self.previous = end;
        Ok(frames)
    }
}

fn borrow_onset(seconds: f64, phones: &[f64], classes: &[Option<&str>], carry: &mut f64) -> f64 {
    // Extend records ending stop→semivowel and borrow the extra time from
    // following records, retaining at least 75% of each record.
    let mut target = seconds;
    if *carry > 0.0 {
        if seconds <= *carry * 4.0 {
            *carry += seconds * -0.25;
            target = seconds * 0.75;
        } else {
            target -= *carry;
            *carry = 0.0;
        }
    }
    if classes.ends_with(&[Some("stop"), Some("semivowel")]) {
        let borrowed = phones[phones.len() - 1] * 0.5;
        target += borrowed;
        *carry += borrowed;
    }
    target
}

fn redistribute(phones: &mut [f64], classes: &[Option<&str>], target: f64) -> Result<()> {
    let sustained =
        |class: Option<&str>| matches!(class, Some("vowel" | "diphthong" | "coda" | "silence"));
    let (mut sustained_sum, mut other_sum) = (0.0, 0.0);
    for (&seconds, &class) in phones.iter().zip(classes) {
        if sustained(class) {
            sustained_sum += seconds;
        } else {
            other_sum += seconds;
        }
    }
    let reserved = (target * 0.3).max(target - other_sum);
    let other_target = target - if sustained_sum == 0.0 { 0.0 } else { reserved };
    for (seconds, &class) in phones.iter_mut().zip(classes) {
        let (target, sum) = if sustained(class) {
            (reserved, sustained_sum)
        } else {
            (other_target, other_sum)
        };
        *seconds = target * *seconds / sum;
    }
    let sum: f64 = phones.iter().sum();
    if !sum.is_finite() || sum <= 0.0 {
        return Err(VoiceError::new(
            "SV1 phone class duration allocation is invalid",
        ));
    }
    let pairs = phones.len() & !1;
    for (index, seconds) in phones.iter_mut().enumerate() {
        // Preserve the pairwise arithmetic and odd scalar tail operation order
        // before these continuous values reach the boundary quantizers.
        *seconds = if index < pairs {
            *seconds * (target / sum)
        } else {
            (*seconds * target) * sum.recip()
        };
        if !seconds.is_finite() || *seconds < 0.0 {
            return Err(VoiceError::new(
                "SV1 phone duration is not finite and nonnegative",
            ));
        }
    }
    Ok(())
}


/// Retain each musical pitch boundary. Positive borrowing belongs at the
/// tail, while negative borrowing scales the chain without negative notes.
fn split_linked_clock(nominal:&[f64],target:f64)->Result<Vec<f64>>{
    let total: f64=nominal.iter().sum();
    if nominal.is_empty()||nominal.iter().any(|v|!v.is_finite()||*v<=0.0)
        ||!total.is_finite()||!target.is_finite()||target<=0.0{
        return Err(VoiceError::new("Invalid native DDS linked clock"));
    }
    let mut result=nominal.to_vec();
    if target<total{
        for value in &mut result{*value*=target/total;}
    }
    let prefix:f64=result[..result.len()-1].iter().sum();
    *result.last_mut().unwrap()=target-prefix;
    if result.iter().any(|v|!v.is_finite()||*v<=0.0){
        return Err(VoiceError::new("Native DDS linked clock collapsed a musical note"));
    }
    Ok(result)
}

#[cfg(test)]
mod linked_tests{
    use super::*;
    #[test]
    fn split_linked_clock_preserves_note_boundaries_and_total(){
        let nominal=[0.137,0.183,0.23];
        for target in [0.55,0.59,0.44]{
            let rows=split_linked_clock(&nominal,target).unwrap();
            assert_eq!(rows.len(),3);
            assert!((rows.iter().sum::<f64>()-target).abs()<1e-12);
            assert!(rows.iter().all(|&s|s>0.0));
            if target>=0.55{assert_eq!(&rows[..2],&nominal[..2]);}
        }
        assert!(split_linked_clock(&[],1.0).is_err());
        assert!(split_linked_clock(&[0.1,0.0],0.1).is_err());
    }
}
