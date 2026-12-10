//! Strict, read-only loading of DNNI v3 and SV1 AI NOFS resources.
//!
//! Immutable parameters are shared by the native stage programs.
//! Decoded model resources are not serialized.

mod archive;
pub mod weight_cache;
mod bundled;
mod catalog;
mod config;
mod dnni_location;
mod duration_frontend;
pub(crate) mod embedded;
mod family;
pub mod flat;
mod format;
mod inventory;
mod noise_cadence;
mod nofs;
mod phones;
pub(crate) mod speakers;
pub use speakers::{Speaker,MemberVocalModes};
mod phonetic;
mod preparation;
mod prepared;
mod sidecar;
mod shared_duration;
pub use shared_duration::probe_native_duration;
pub mod session_identity;
mod stream;
mod tensor;
mod vocoder_override;
mod tree;

pub use catalog::{VoiceAvailability, VoiceCatalog, VoiceCatalogEntry};
pub use duration_frontend::{DURATION_ROOT_TYPE_ID, DurationConfiguration};
pub use family::VoiceFamily;
pub(crate) use flat::render::FlatRenderProfile;
pub use inventory::{VoiceInventory, VoiceResources, VocoderOverrideInfo};
pub(crate) use phones::verify_flat_mapping;
pub use phones::{PHONE_SET_TYPE_ID, PhoneLookup, PhoneSet, ResolvedPhone, resolve_explicit};
pub use phonetic::{PHONETIC_MAP_TYPE_ID, PhoneticMap};
pub use preparation::{PreparationSummary, PreparedVoice};
pub use prepared::{PreparedModule, PreparedNode, PreparedTree, PreparedTreeSummary};
pub use tensor::{TensorLayout, TensorStorage};
pub use vocoder_override::VocoderCandidate;

use std::{fmt, ops::Range};

#[derive(Clone, Debug)]
pub struct VoiceError(String);

impl VoiceError {
    pub(crate) fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl fmt::Display for VoiceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for VoiceError {}

impl From<std::io::Error> for VoiceError {
    fn from(error: std::io::Error) -> Self {
        Self(error.to_string())
    }
}

pub type Result<T> = std::result::Result<T, VoiceError>;

fn range(start: usize, length: usize, total: usize) -> Result<Range<usize>> {
    let end = start
        .checked_add(length)
        .filter(|end| *end <= total)
        .ok_or_else(|| VoiceError::new("DNNI byte range exceeds its buffer"))?;
    Ok(start..end)
}

fn array<const N: usize>(bytes: &[u8], start: usize) -> Result<[u8; N]> {
    Ok(bytes[range(start, N, bytes.len())?]
        .try_into()
        .expect("checked fixed-size range"))
}

fn u32_at(bytes: &[u8], start: usize) -> Result<u32> {
    Ok(u32::from_le_bytes(array(bytes, start)?))
}

fn product(a: usize, b: usize) -> Result<usize> {
    a.checked_mul(b)
        .ok_or_else(|| VoiceError::new("DNNI size multiplication overflow"))
}

fn sum(a: usize, b: usize) -> Result<usize> {
    a.checked_add(b)
        .ok_or_else(|| VoiceError::new("DNNI size addition overflow"))
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        text.push(DIGITS[(byte >> 4) as usize] as char);
        text.push(DIGITS[(byte & 15) as usize] as char);
    }
    text
}
mod binding;

#[cfg(test)]
pub(crate) fn test_sustain_phone_tree() -> Result<PreparedTree> {
    // Synthetic vocabulary only: no voice weights or copied voice resources.
    fn string(out: &mut Vec<u8>, value: &str) {
        out.extend_from_slice(&(value.len() as u32).to_le_bytes());
        out.extend_from_slice(value.as_bytes());
    }
    fn strings(out: &mut Vec<u8>, values: &[&str]) {
        out.extend_from_slice(&(values.len() as u32).to_le_bytes());
        for value in values {
            string(out, value);
        }
    }
    fn table(name: &str) -> embedded::Record {
        let symbols = ["sil", "pau", "br", "k", "a", "e", "m"];
        let mut bytes = PHONE_SET_TYPE_ID.to_vec();
        string(&mut bytes, name);
        strings(&mut bytes, &symbols);
        strings(&mut bytes, &["silence", "silence", "breath", "stop", "vowel", "vowel", "nasal"]);
        strings(&mut bytes, &symbols);
        strings(&mut bytes, &["silence", "breath", "stop", "vowel", "nasal"]);
        embedded::Record { bytes, children: Vec::new() }
    }
    PreparedTree::prepare_embedded_records(vec![
        table("japanese-romaji"),
        table("multiphone"),
        embedded::Record { bytes: vec![0;16], children: vec![0,1] },
    ].into())
}

/// Synthetic graph fixtures for stage-level tests, without exposing the
/// production inline-record constructor outside the voice module.
#[cfg(test)]
pub(crate) fn test_prepared_tree(records:Vec<embedded::Record>)->Result<PreparedTree>{
    PreparedTree::prepare_embedded_records(records.into())
}
