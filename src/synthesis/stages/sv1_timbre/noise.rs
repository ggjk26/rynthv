//! SV1 and SV2-compatible acoustic seed queues.

use super::Contract;
use crate::synthesis::{
    inference::Sequence,
    stages::sv1_noise::Normal,
    voice::{Result, VoiceError},
};
use std::collections::VecDeque;

struct SeedEntry {
    remaining: i32,
    seed: u32,
}

/// Emits unit normal noise. The caller applies the frame amplitude separately.
/// `local_parameters` contains the adapted note/per-phone seed. The compatible
/// owner forwards its note seed; SV1 default phone options leave it zero.
pub(super) struct Generator {
    normal: Normal,
    reference: bool,
    queue: VecDeque<SeedEntry>,
    remaining: usize,
    channels: usize,
    native_pending: VecDeque<SeedEntry>,
    native_phone_remaining: usize,
}

impl Generator {
    pub fn new(
        phone_ids: &[i32],
        phone_frames: &[usize],
        local_parameters: &[i32],
        channels: usize,
        contract: Contract,
    ) -> Result<Self> {
        if phone_ids.len() != phone_frames.len() || phone_ids.len() != local_parameters.len() {
            return Err(VoiceError::new(
                "SV1 acoustic noise phone inputs differ in length",
            ));
        }
        if channels == 0 {
            return Err(VoiceError::new("SV1 acoustic noise has no channels"));
        }
        let remaining = phone_frames.iter().try_fold(0_usize, |sum, &count| {
            sum.checked_add(count)
                .ok_or_else(|| VoiceError::new("SV1 acoustic noise frame count overflows"))
        })?;
        let mut queue = VecDeque::<SeedEntry>::new();
        let mut previous = String::new();
        let mut before_previous = String::new();
        for ((&id, &count), &local) in phone_ids.iter().zip(phone_frames).zip(local_parameters) {
            let id = id.to_string();
            let count = i32::try_from(count).map_err(|_| {
                VoiceError::new("SV1 acoustic noise phone duration exceeds signed range")
            })?;
            // The root supplies an empty suffix and global parameter zero. IDs
            // are causal: previous, before-previous, current.
            let seed = hash(format!("{previous}_{before_previous}_{id}_{local}0").as_bytes());
            before_previous = previous;
            previous = id;
            // Queue the supplied seek suffix before producing any noise.
            // Counts are stored unchanged, without cumulative endpoints.
            queue.push_back(SeedEntry {
                remaining: count,
                seed,
            });
        }
        let native_pending = if contract == Contract::Native {
            std::mem::take(&mut queue)
        } else {
            VecDeque::new()
        };
        Ok(Self {
            normal: Normal::new(5489),
            reference: crate::synthesis::execution::reference_dsp(),
            queue,
            remaining,
            channels,
            native_pending,
            native_phone_remaining: 0,
        })
    }

    pub fn next(&mut self, frames: usize) -> Result<Sequence> {
        if frames > self.remaining {
            return Err(VoiceError::new(
                "SV1 acoustic noise request exceeds remaining frames",
            ));
        }
        let mut output = Sequence::zeros(frames, self.channels)?;
        for frame in output.values.chunks_exact_mut(self.channels) {
            // Push one phone and produce all of its input-frame noise before
            // adding another. Insertion includes the last queued remaining
            // count; preloading the whole owner would change seed events.
            while self.native_phone_remaining == 0 {
                let Some(mut entry) = self.native_pending.pop_front() else {
                    break;
                };
                self.native_phone_remaining = entry.remaining as usize;
                if let Some(previous) = self.queue.back() {
                    entry.remaining = entry.remaining.wrapping_add(previous.remaining);
                }
                self.queue.push_back(entry);
            }
            // In the ordinary path, consume all coincident boundaries
            // before drawing the next audible frame. Otherwise consecutive
            // zero-frame phones leave a negative countdown that never reaches
            // zero again, losing every later phone's seed event.
            // The reference path retains the recovered one-pop convention.
            while self.queue.front().is_some_and(|entry| entry.remaining == 0) {
                self.queue.pop_front();
                if let Some(entry) = self.queue.front() {
                    self.normal.reseed(entry.seed);
                }
                if self.reference {
                    break;
                }
            }
            if let Some(entry) = self.queue.front_mut() {
                entry.remaining = entry.remaining.wrapping_sub(1);
            }
            for sample in frame {
                *sample = self.normal.next();
            }
            self.native_phone_remaining = self.native_phone_remaining.saturating_sub(1);
        }
        self.remaining -= frames;
        Ok(output)
    }
}

fn hash(bytes: &[u8]) -> u32 {
    let value = bytes.iter().fold(0x811c_9dc5_u32, |state, &byte| {
        (state ^ (byte as i8 as i32 as u32)).wrapping_mul(0x0100_0193)
    });
    if value == 0 {
        (0x811c_9dc5_u32 ^ u32::from(b' ')).wrapping_mul(0x0100_0193)
    } else {
        value
    }
}


#[cfg(test)]
mod zero_frame_tests {
    use super::*;

    #[test]
    fn zero_frame_phones_do_not_block_later_acoustic_seed_events() {
        for contract in [Contract::Native, Contract::Compatible] {
            let ids = [10, 11, 12, 13, 14];
            let lengths = [2, 0, 0, 3, 2];
            let seeds = [0; 5];
            let mut generator = Generator::new(&ids, &lengths, &seeds, 2, contract).unwrap();
            let actual = generator.next(7).unwrap();
            let mut expected = Vec::new();
            let mut normal = Normal::new(5489);
            // The initial positive phone retains the native default RNG.
            expected.extend((0..4).map(|_| normal.next()));
            normal.reseed(hash(b"12_11_13_00"));
            expected.extend((0..6).map(|_| normal.next()));
            normal.reseed(hash(b"13_12_14_00"));
            expected.extend((0..4).map(|_| normal.next()));
            assert_eq!(actual.values, expected);

            let mut split = Generator::new(&ids, &lengths, &seeds, 2, contract).unwrap();
            let mut chunks = split.next(2).unwrap().values;
            assert!(split.next(0).unwrap().values.is_empty());
            chunks.extend(split.next(1).unwrap().values);
            chunks.extend(split.next(4).unwrap().values);
            assert_eq!(chunks, actual.values);
            assert!(split.next(1).is_err());
        }
    }

    #[test]
    fn leading_and_trailing_zero_frame_phones_preserve_output_length() {
        for contract in [Contract::Native, Contract::Compatible] {
            let mut generator = Generator::new(&[1, 2, 3, 4, 5], &[0, 0, 2, 0, 0],
                &[0; 5], 2, contract).unwrap();
            let actual = generator.next(2).unwrap();
            let mut normal = Normal::new(hash(b"2_1_3_00"));
            let expected: Vec<_> = (0..4).map(|_| normal.next()).collect();
            assert_eq!(actual.values, expected);
            assert!(generator.next(0).unwrap().values.is_empty());
        }
    }
}
