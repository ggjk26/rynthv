//! Both timbre streams use an identical seed-event protocol with distinct salts.

use crate::synthesis::{
    inference::noise::{
        NormalNoise,
        seeds::{SeedSource, spread},
    },
    voice::{Result, VoiceError},
};

use super::{RecordsConfig, RecordsInput};

pub(super) fn generate(
    config: &RecordsConfig,
    input: &RecordsInput<'_>,
    first_frame: usize,
    width: usize,
    scale: f32,
    salt: &str,
) -> Result<Vec<f32>> {
    let lengths: Vec<_> = input.notes.iter().map(|n| n.frames).collect();
    let seeds: Vec<_> = input
        .notes
        .iter()
        .map(|n| n.timbre_seed.unwrap_or(0))
        .collect();
    let (seeds, lengths) = if config.spread_note_seeds {
        let mask: Vec<_> = input
            .notes
            .iter()
            .map(|n| n.kind == 1 && n.timbre_seed.is_none())
            .collect();
        spread(&seeds, &lengths, &mask, 100).map_err(|e| VoiceError::new(e.to_string()))?
    } else {
        (seeds, lengths)
    };
    let mut note_seed =
        SeedSource::new(&seeds, &lengths).map_err(|e| VoiceError::new(e.to_string()))?;
    let tokens: Vec<_> = input.phones.iter().map(|p| p.token).collect();
    let lengths: Vec<_> = input.phones.iter().map(|p| p.frames).collect();
    let mut text_seed = SeedSource::context(&tokens, &lengths, salt, 0)
        .map_err(|e| VoiceError::new(e.to_string()))?;
    let total = input.midi_pitch.len();
    let count = ((total - first_frame) / config.stride)
        .checked_mul(width)
        .ok_or_else(|| VoiceError::new("Acoustic noise matrix exceeds addressable memory"))?;
    let mut output = Vec::with_capacity(count);
    let mut normal = NormalNoise::default();
    let mut current_note = 0;
    let mut current_text = 0;
    // Noise must be replayed from zero even when feature preparation starts at
    // a later aligned frame. Resets also discard the cached normal partner.
    let reference = crate::synthesis::execution::reference_dsp();
    for frame in 0..total {
        if frame.is_multiple_of(256) {
            crate::synthesis::execution::checkpoint()?;
        }
        // An edited phone may occupy zero frames. Process all coincident
        // events before sampling, so neither seed stream runs late relative
        // to the acoustic timeline. Preserve the recovered diagnostic cadence.
        let note_event = if reference { note_seed.next_event() } else { note_seed.next_aligned_event() };
        let text_event = if reference { text_seed.next_event() } else { text_seed.next_aligned_event() };
        if let Some(seed) = note_event {
            current_note = seed;
        }
        if let Some(seed) = text_event {
            current_text = seed;
        }
        if note_event.is_some() || text_event.is_some() {
            normal.reseed(current_note ^ current_text);
        }
        // Always consume the seed events above, even on skipped frames.
        // Only the draw cadence changes for the newer voice revisions.
        if config.retained_noise_only && frame % config.stride != config.stride - 1 {
            continue;
        }
        let retain = frame >= first_frame && frame % config.stride == config.stride - 1;
        for _ in 0..width {
            let sample = normal.next_sample() * scale;
            if retain {
                output.push(sample);
            }
        }
    }
    Ok(output)
}

#[cfg(test)]
mod reference_tests {
    use super::*;
    use crate::synthesis::stages::timbre::records::{AcousticNote, AcousticPhone};

    #[test]
    fn zero_frame_events_align_both_acoustic_noise_streams() {
        use crate::synthesis::inference::noise::seeds::context_hash;
        let notes = [2, 0, 0, 6].into_iter().zip([1, 2, 3, 4])
            .map(|(frames, seed)| AcousticNote {
                frames, timbre_seed: Some(seed), kind: 0, factor: None,
            }).collect::<Vec<_>>();
        let phones = [2, 0, 0, 6].into_iter().zip(["a", "k", "t", "i"])
            .map(|(frames, token)| AcousticPhone { frames, token, impulse: None })
            .collect::<Vec<_>>();
        let pitch = [60.0; 8];
        let input = RecordsInput {
            notes: &notes, phones: &phones, midi_pitch: &pitch,
            controls: None, requested_frame: 0,
        };
        for salt in ["pingpongpingpong", "non terrae plus ultra"] {
            for retained_noise_only in [false, true] {
                let config = RecordsConfig { stride: 4, retained_noise_only, ..Default::default() };
                let mut normal = NormalNoise::default();
                let mut expected = Vec::new();
                for frame in 0..8 {
                    if frame == 0 {
                        normal.reseed(1 ^ context_hash(format!("{salt}_a_k_0").as_bytes()));
                    } else if frame == 2 {
                        normal.reseed(4 ^ context_hash(format!("{salt}t_i__0").as_bytes()));
                    }
                    let retain = frame % 4 == 3;
                    if !retained_noise_only || retain {
                        for _ in 0..3 {
                            let value = normal.next_sample();
                            if retain { expected.push(value); }
                        }
                    }
                }
                let actual = generate(&config, &input, 0, 3, 1.0, salt).unwrap();
                assert_eq!(actual, expected);
                assert_eq!(generate(&config, &input, 4, 3, 1.0, salt).unwrap(), actual[3..]);
            }
            let config = RecordsConfig { stride: 1, ..Default::default() };
            let aligned = generate(&config, &input, 0, 3, 1.0, salt).unwrap();
            let reference = crate::synthesis::execution::with_reference_dsp(true,
                || generate(&config, &input, 0, 3, 1.0, salt)).unwrap();
            assert_ne!(aligned, reference);
        }
    }

    #[test]
    fn retained_cadence_preserves_absolute_seed_events_and_crop(){
        let notes=[AcousticNote{frames:5,timbre_seed:Some(12),kind:0,factor:None},
            AcousticNote{frames:19,timbre_seed:Some(34),kind:0,factor:None}];
        let phones=[AcousticPhone{frames:3,token:"sil",impulse:None},
            AcousticPhone{frames:6,token:"a",impulse:None},
            AcousticPhone{frames:15,token:"k",impulse:None}];
        let pitch=[60.0;24];
        let input=RecordsInput{notes:&notes,phones:&phones,midi_pitch:&pitch,controls:None,requested_frame:0};
        for salt in ["pingpongpingpong","non terrae plus ultra"]{
            let legacy=RecordsConfig{stride:4,..Default::default()};
            let retained=RecordsConfig{retained_noise_only:true,..legacy};
            let full=generate(&retained,&input,0,3,1.0,salt).unwrap();
            assert_eq!(full.len(),18);
            assert_ne!(full,generate(&legacy,&input,0,3,1.0,salt).unwrap());
            assert_eq!(generate(&retained,&input,8,3,1.0,salt).unwrap(),full[6..]);
            assert_eq!(generate(&retained,&input,16,3,1.0,salt).unwrap(),full[12..]);
            // At stride one every frame is retained, so both policies agree.
            let a=RecordsConfig{stride:1,..legacy};
            let b=RecordsConfig{retained_noise_only:true,..a};
            assert_eq!(generate(&a,&input,0,3,1.0,salt).unwrap(),generate(&b,&input,0,3,1.0,salt).unwrap());
        }
    }

    #[test]
    fn dual_noise_streams_match_trainsv2_seeded_rows_and_absolute_crop() {
        let notes = [7, 9, 8].into_iter().zip([0,12345,u32::MAX]).map(|(frames,seed)| AcousticNote {
            frames, timbre_seed: Some(seed), kind: 0, factor: None,
        }).collect::<Vec<_>>();
        let phones = [3,6,7,8].into_iter().zip(["sil","a","k","ɯ"]).map(|(frames,token)| AcousticPhone {
            frames, token, impulse: None,
        }).collect::<Vec<_>>();
        let pitch = [60.0;24];
        let input = RecordsInput { notes: &notes, phones: &phones, midi_pitch: &pitch, controls: None, requested_frame: 0 };
        let config = RecordsConfig { ppg_width: 3, timbre_width: 3, ..RecordsConfig::default() };
        // Computed independently with the supplied TrainSV2 2.1 seeded_rows
        // using full-rate draws, stride 4 and distinct UTF-8 contexts.
        for (salt, expected) in [
            ("pingpongpingpong", [-0.147933811,1.04207659,0.0991827324,0.31141755,-0.0473505296,-1.45108223,0.683180094,-0.333239794,-0.38734901,1.79986203,-1.28821969,-0.494993895,0.28127563,0.299431056,-1.34920704,-1.49774206,0.787090659,0.203759894]),
            ("non terrae plus ultra", [-0.217592254,-1.64377344,1.99692011,-0.562237859,0.798486054,-1.66250694,2.36161757,-0.747361243,1.13838446,-0.363229185,-1.02071917,0.336173803,0.0918279663,-0.964483559,-1.54884183,-0.950565279,-0.0329167396,0.617628813]),
        ] {
            let full = generate(&config, &input, 0, 3, 1.0, salt).unwrap();
            assert_eq!(full.len(), expected.len());
            for (i, (&value, expected)) in full.iter().zip(expected).enumerate() {
                assert!((value - expected).abs() < 2e-6, "{salt} {i}: {value} != {expected}");
            }
            let cropped = generate(&config, &input, 8, 3, 1.0, salt).unwrap();
            assert_eq!(cropped, full[6..]);
        }
    }
}
