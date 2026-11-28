use super::{Result, hex};
use sha2::{Digest, Sha256};
use std::{fs, path::Path};

pub(super) fn identify(directory: &Path) -> Result<(String, Option<u32>)> {
    let canonical = fs::canonicalize(directory)?;
    if let Some(revision) = canonical
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.parse::<u32>().ok())
        && let Some(id) = canonical
            .parent()
            .and_then(Path::file_name)
            .and_then(|name| name.to_str())
            .and_then(|name| uuid::Uuid::parse_str(name).ok())
    {
        return Ok((id.to_string(), Some(revision)));
    }
    let digest = Sha256::digest(canonical.to_string_lossy().as_bytes());
    Ok((format!("sv2-local:{}", hex(&digest[..12])), None))
}

pub(super) fn is_model(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("dnni"))
        && path.is_file()
}
