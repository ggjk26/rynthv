use crate::synthesis::{
    score::{FRAME_SECONDS, PreparedPhrase},
    stages::duration::{DurationResult, PhoneDuration},
    voice::{Result, VoiceError, VoiceFamily},
};

/// Reallocate phoneme boundaries without shifting the record's model clock.
pub(super) fn apply(
    phrase: &PreparedPhrase,
    result: &mut DurationResult,
    family: VoiceFamily,
) -> Result<()> {
    if !phrase
        .records
        .iter()
        .flat_map(|record| &record.phones)
        .any(|phone| phone.duration_seconds.is_some())
        && !phrase.performance_controls.as_ref().is_some_and(|controls| controls.has_legacy_controls())
    {
        return Ok(());
    }
    let mut offset = 0;
    for (record_index, record) in phrase.records.iter().enumerate() {
        let end = offset + record.phones.len();
        let durations = result.durations.get_mut(offset..end).ok_or_else(|| {
            VoiceError::new("Explicit duration does not match the model's phone topology")
        })?;
        offset = end;
        if !record.phones.iter().any(|phone| phone.duration_seconds.is_some()) {
            // Explicit newer timing takes precedence over legacy relative scaling.
            if record.phones.iter().any(|phone| phone.attributes.left_offset.is_some()) { continue; }
            if let Some(controls) = &phrase.performance_controls {
                let scales: Vec<_> = record.phones.iter().map(|phone|
                    phone.source.and_then(|source| controls.legacy_duration(source))
                        .unwrap_or(1.0)).collect();
                if scales.iter().any(|scale| *scale != 1.0) {
                    apply_relative(durations, &scales, family);
                }
            }
            continue;
        }
        let explicit: Vec<_> = record
            .phones
            .iter()
            .map(|phone| phone.duration_seconds)
            .collect();
        let clock = durations.iter().map(|d| d.frames).sum::<usize>();
        let seconds: f64 = durations.iter().map(|d| seconds(d, family)).sum();
        let used: f64 = explicit.iter().flatten().sum();
        let unspecified = explicit
            .iter()
            .filter(|duration| duration.is_none())
            .count();
        let remaining = seconds - used;
        let tolerance = FRAME_SECONDS + 1e-9;
        if remaining < -tolerance || (unspecified == 0 && remaining.abs() > tolerance) {
            return Err(VoiceError::new(format!(
                "Score record {record_index}: explicit phone durations total {used:.4}s, model clock is {seconds:.4}s"
            )));
        }
        let original_remaining: f64 = durations
            .iter()
            .zip(&explicit)
            .filter(|(_, explicit)| explicit.is_none())
            .map(|(duration, _)| self::seconds(duration, family))
            .sum();
        let normalized = if used > 0.0 && (unspecified == 0 || remaining < 0.0) {
            seconds / used
        } else {
            1.0
        };
        let mut boundary = 0.0;
        let mut previous = 0;
        let last = durations.len().saturating_sub(1);
        for (index, (duration, explicit)) in durations.iter_mut().zip(explicit).enumerate() {
            let explicit = explicit.map_or_else(
                || {
                    if original_remaining > 0.0 {
                        self::seconds(duration, family) * remaining.max(0.0) / original_remaining
                    } else {
                        remaining.max(0.0) / unspecified.max(1) as f64
                    }
                },
                |value| value * normalized,
            );
            boundary += explicit;
            let next = if index == last {
                clock
            } else {
                ((boundary / seconds.max(1e-9) * clock as f64).round() as usize)
                    .clamp(previous, clock)
            };
            duration.duration_seconds = if family == VoiceFamily::Sv1 {
                explicit
            } else {
                (next - previous) as f64 * FRAME_SECONDS
            };
            duration.frames = next - previous;
            previous = next;
        }
    }
    Ok(())
}

fn seconds(duration: &PhoneDuration, family: VoiceFamily) -> f64 {
    if family == VoiceFamily::Sv1 {
        duration.duration_seconds
    } else {
        duration.frames as f64 * FRAME_SECONDS
    }
}

fn apply_relative(durations: &mut [PhoneDuration], scales: &[f64], family: VoiceFamily) {
    let clock = durations.iter().map(|d| d.frames).sum::<usize>();
    let total: f64 = durations.iter().map(|d| seconds(d, family)).sum();
    let weighted: Vec<_> = durations.iter().zip(scales)
        .map(|(d, scale)| seconds(d, family) * scale).collect();
    let weight: f64 = weighted.iter().sum();
    if total <= 0.0 || weight <= 0.0 || !weight.is_finite() { return; }
    let mut boundary = 0.0;
    let mut previous = 0;
    let last = durations.len().saturating_sub(1);
    for (index, (duration, w)) in durations.iter_mut().zip(weighted).enumerate() {
        let remaining = (total-boundary).max(0.0);
        let target = if index == last { remaining } else { (w / weight * total).min(remaining) };
        boundary += target;
        let next = if index == last { clock } else {
            ((boundary / total * clock as f64).round() as usize).clamp(previous, clock)
        };
        duration.frames = next - previous;
        duration.duration_seconds = if family == VoiceFamily::Sv1 { target } else { duration.frames as f64 * FRAME_SECONDS };
        previous = next;
    }
}
