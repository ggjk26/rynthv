//! Ordered, nonoverlapping views into immutable owner PCM. Splitting a view
//! adjusts its source offset; replacing a seam never copies whole owner audio.

use super::{Controls, LIVE_CHANNELS, LIVE_SAMPLE_RATE, RenderedAudio, intersection};
use std::{collections::BTreeMap, ops::Range, sync::Arc};

#[derive(Clone)]
struct Span {
    end: usize,
    audio: Option<Arc<RenderedAudio>>,
    source_start: usize,
}

#[derive(Default)]
pub(super) struct ReadySpans {
    spans: BTreeMap<usize, Span>,
}

impl ReadySpans {
    pub(super) fn insert_audio(
        &mut self,
        audio: Arc<RenderedAudio>,
        coverage: &Range<usize>,
    ) -> Result<Range<usize>, String> {
        if audio.sample_rate() != LIVE_SAMPLE_RATE {
            return Err(format!(
                "实时混音要求 48000 Hz PCM，收到 {} Hz",
                audio.sample_rate()
            ));
        }
        let origin = (audio.start_seconds() * f64::from(LIVE_SAMPLE_RATE)).round();
        if !origin.is_finite() || origin < 0.0 || origin >= isize::MAX as f64 {
            return Err("PCM 开始位置超出地址范围".into());
        }
        let origin = origin as usize;
        let end = origin
            .checked_add(audio.frames())
            .ok_or("PCM 结束位置溢出")?;
        let range = intersection(&(origin..end), coverage);
        if !range.is_empty() {
            self.replace(
                range.clone(),
                Span {
                    end: range.end,
                    audio: Some(audio),
                    source_start: range.start - origin,
                },
            );
        }
        Ok(range)
    }

    pub(super) fn insert_silence(&mut self, range: Range<usize>) {
        if !range.is_empty() {
            self.replace(
                range.clone(),
                Span {
                    end: range.end,
                    audio: None,
                    source_start: 0,
                },
            );
        }
    }

    fn replace(&mut self, range: Range<usize>, span: Span) {
        let first = self
            .spans
            .range(..=range.start)
            .next_back()
            .filter(|(_, span)| span.end > range.start)
            .map_or(range.start, |(start, _)| *start);
        let keys = self
            .spans
            .range(first..range.end)
            .map(|(key, _)| *key)
            .collect::<Vec<_>>();
        for start in keys {
            let old = self
                .spans
                .remove(&start)
                .expect("collected span remains present");
            if start < range.start {
                self.spans.insert(
                    start,
                    Span {
                        end: range.start,
                        ..old.clone()
                    },
                );
            }
            if old.end > range.end {
                self.spans.insert(
                    range.end,
                    Span {
                        source_start: if old.audio.is_some() {
                            old.source_start + (range.end - start)
                        } else {
                            0
                        },
                        ..old
                    },
                );
            }
        }
        self.spans.insert(range.start, span);
    }

    fn intersecting(&self, range: Range<usize>) -> impl Iterator<Item = (usize, &Span)> {
        let start = if range.is_empty() {
            // An empty interval inside a stored span must not return that span.
            range.start
        } else {
            self.spans
                .range(..=range.start)
                .next_back()
                .filter(|(_, span)| span.end > range.start)
                .map_or(range.start, |(start, _)| *start)
        };
        self.spans
            .range(start..range.end.max(start))
            .map(|(start, span)| (*start, span))
    }

    pub(super) fn first_missing(&self, range: Range<usize>) -> Option<usize> {
        let mut cursor = range.start;
        for (start, span) in self.intersecting(range.clone()) {
            if cursor < start {
                break;
            }
            cursor = cursor.max(span.end);
            if cursor >= range.end {
                return None;
            }
        }
        (cursor < range.end).then_some(cursor)
    }

    pub(super) fn has_audio(&self, range: Range<usize>) -> bool {
        self.intersecting(range)
            .any(|(_, span)| span.audio.is_some())
    }

    pub(super) fn mix_into(&self, range: &Range<usize>, controls: &Controls, output: &mut [f32]) {
        for (start, span) in self.intersecting(range.clone()) {
            let Some(audio) = &span.audio else {
                continue;
            };
            let overlap = intersection(&(start..span.end), range);
            let source_start = span.source_start + overlap.start - start;
            let output_start = overlap.start - range.start;
            let frames = overlap.end - overlap.start;
            let channels = audio.layout().channels();
            let (left, right) = controls.gains(audio.layout());
            let input =
                &audio.samples()[source_start * channels..(source_start + frames) * channels];
            let destination =
                &mut output[output_start * LIVE_CHANNELS..(output_start + frames) * LIVE_CHANNELS];
            for (input, output) in input
                .chunks_exact(channels)
                .zip(destination.as_chunks_mut::<2>().0)
            {
                output[0] = (f64::from(output[0]) + f64::from(input[0]) * left) as f32;
                output[1] = (f64::from(output[1]) + f64::from(input[channels - 1]) * right) as f32;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_and_reversed_intervals_do_not_intersect_stored_spans() {
        let mut spans = ReadySpans::default();
        spans.insert_silence(10..100);
        assert_eq!(spans.intersecting(30..30).count(), 0);
        let reversed = Range { start: 40, end: 20 };
        assert_eq!(spans.intersecting(reversed.clone()).count(), 0);
        assert_eq!(spans.first_missing(reversed), None);
        assert_eq!(spans.intersecting(30..31).count(), 1);
        assert_eq!(spans.first_missing(10..100), None);
        assert_eq!(spans.first_missing(10..101), Some(100));
    }

    #[test]
    fn splitting_silence_keeps_both_sides_ready() {
        let mut spans = ReadySpans::default();
        spans.insert_silence(10..100);
        spans.insert_silence(30..40);
        assert_eq!(spans.first_missing(10..100), None);
        assert_eq!(spans.spans[&40].source_start, 0);
        assert_eq!(spans.first_missing(10..101), Some(100));
    }
}
