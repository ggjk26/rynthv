mod surround;

use super::{AudioError, ChannelLayout, RenderedAudio, conversion};
use std::path::Path;
use surround::Surround;

#[derive(Clone, Copy)]
pub struct WaveFormat {
    pub sample_rate: u32,
    pub layout: WaveLayout,
    pub bit_depth: u16,
}

#[derive(Clone, Copy)]
pub enum WaveLayout {
    Mono,
    Stereo,
    Surround51 { virtualized: bool },
    Surround71 { virtualized: bool },
}

impl WaveLayout {
    fn input(self) -> ChannelLayout {
        match self {
            Self::Mono => ChannelLayout::Mono,
            _ => ChannelLayout::Stereo,
        }
    }

    fn output(self) -> (u16, Option<u32>) {
        match self {
            Self::Mono => (1, None),
            Self::Stereo
            | Self::Surround51 { virtualized: true }
            | Self::Surround71 { virtualized: true } => (2, None),
            // FL FR FC LFE BL BR; 7.1 adds SL SR.
            Self::Surround51 { virtualized: false } => (6, Some(0x003f)),
            Self::Surround71 { virtualized: false } => (8, Some(0x063f)),
        }
    }
}

/// Native float output used by the synthesis CLI, without normalization.
pub fn save_wav(path: &Path, audio: &RenderedAudio) -> Result<(), AudioError> {
    let layout = match audio.layout() {
        ChannelLayout::Mono => WaveLayout::Mono,
        ChannelLayout::Stereo => WaveLayout::Stereo,
    };
    encode(path, audio, layout, 32)
}

pub fn save_wav_as(
    path: &Path,
    audio: &RenderedAudio,
    format: WaveFormat,
) -> Result<(), AudioError> {
    if ![44100, 48000, 96000].contains(&format.sample_rate)
        || ![16, 24, 32].contains(&format.bit_depth)
    {
        return Err(AudioError::Wave("不支持的导出格式".into()));
    }
    let input = format.layout.input();
    if audio.sample_rate() == format.sample_rate && audio.layout() == input {
        encode(path, audio, format.layout, format.bit_depth)
    } else {
        encode(
            path,
            &conversion::convert(audio, format.sample_rate, input)?,
            format.layout,
            format.bit_depth,
        )
    }
}

fn encode(
    path: &Path,
    audio: &RenderedAudio,
    layout: WaveLayout,
    depth: u16,
) -> Result<(), AudioError> {
    let float = depth == 32;
    let (channels, channel_mask) = layout.output();
    let fmt_bytes: u32 = match (channel_mask, float) {
        (Some(_), _) => 40,
        (None, true) => 18,
        (None, false) => 16,
    };
    let header_bytes = 28 + fmt_bytes + if float { 12 } else { 0 };
    let block_align = channels * (depth / 8);
    let too_large = || AudioError::Wave("PCM exceeds RIFF's 4 GiB limit".into());
    let data_bytes = audio
        .frames()
        .checked_mul(usize::from(block_align))
        .and_then(|bytes| u32::try_from(bytes).ok())
        .ok_or_else(too_large)?;
    let padding = data_bytes % 2;
    let riff_bytes = data_bytes
        .checked_add(header_bytes - 8 + padding)
        .ok_or_else(too_large)?;
    let file_bytes = (riff_bytes as usize).checked_add(8).ok_or_else(too_large)?;
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(file_bytes)
        .map_err(|error| AudioError::Wave(error.to_string()))?;
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&riff_bytes.to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&fmt_bytes.to_le_bytes());
    let codec = if float { 3u16 } else { 1u16 };
    let tag = if channel_mask.is_some() {
        0xfffe
    } else {
        codec
    };
    bytes.extend_from_slice(&tag.to_le_bytes());
    bytes.extend_from_slice(&channels.to_le_bytes());
    bytes.extend_from_slice(&audio.sample_rate().to_le_bytes());
    bytes.extend_from_slice(&(audio.sample_rate() * u32::from(block_align)).to_le_bytes());
    bytes.extend_from_slice(&block_align.to_le_bytes());
    bytes.extend_from_slice(&depth.to_le_bytes());
    if let Some(mask) = channel_mask {
        bytes.extend_from_slice(&22u16.to_le_bytes());
        bytes.extend_from_slice(&depth.to_le_bytes());
        bytes.extend_from_slice(&mask.to_le_bytes());
        bytes.extend_from_slice(&u32::from(codec).to_le_bytes());
        bytes.extend_from_slice(&[0, 0, 0x10, 0, 0x80, 0, 0, 0xaa, 0, 0x38, 0x9b, 0x71]);
    } else if float {
        bytes.extend_from_slice(&0u16.to_le_bytes());
    }
    if float {
        bytes.extend_from_slice(b"fact");
        bytes.extend_from_slice(&4u32.to_le_bytes());
        bytes.extend_from_slice(&(audio.frames() as u32).to_le_bytes());
    }
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_bytes.to_le_bytes());
    let mut write_sample = |sample: f32| match depth {
        16 => bytes.extend_from_slice(
            &((f64::from(sample) * 32768.0)
                .round()
                .clamp(-32768.0, 32767.0) as i16)
                .to_le_bytes(),
        ),
        24 => bytes.extend_from_slice(
            &((f64::from(sample) * 8388608.0)
                .round()
                .clamp(-8388608.0, 8388607.0) as i32)
                .to_le_bytes()[..3],
        ),
        _ => bytes.extend_from_slice(&sample.to_le_bytes()),
    };
    match layout {
        WaveLayout::Mono | WaveLayout::Stereo => {
            audio.samples().iter().copied().for_each(write_sample);
        }
        WaveLayout::Surround51 { virtualized } | WaveLayout::Surround71 { virtualized } => {
            let sides = matches!(layout, WaveLayout::Surround71 { .. });
            let mut surround = Surround::new(audio.sample_rate());
            for &[left, right] in audio.samples().as_chunks::<2>().0 {
                let frame = surround.frame([left, right], sides, virtualized);
                frame[..usize::from(channels)]
                    .iter()
                    .copied()
                    .for_each(&mut write_sample);
            }
        }
    }
    if padding != 0 {
        bytes.push(0);
    }
    crate::storage::atomic_write(path, &bytes).map_err(AudioError::Wave)
}
