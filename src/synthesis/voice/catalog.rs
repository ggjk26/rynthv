//! Lightweight discovery of installed voice revisions, without loading model weights.

mod dnni;
pub(super) mod flat;
mod metadata;
mod nofs;
mod resource;

use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

use serde::Serialize;

use super::{Result, VoiceFamily};
use metadata::MetadataIndex;

#[derive(Clone, Debug, Serialize)]
pub enum VoiceAvailability {
    /// The revision uses a supported format; full model validation happens on load.
    Loadable,
    Unsupported(String),
}

impl VoiceAvailability {
    pub fn is_loadable(&self) -> bool {
        matches!(self, Self::Loadable)
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct VoiceCatalogEntry {
    pub database_id: String,
    pub revision: u32,
    /// Full release label (e.g. Flat 106b1) when revision is only numeric.
    pub version_label: Option<String>,
    pub model_version: Option<u8>,
    pub family: Option<VoiceFamily>,
    pub directory: PathBuf,
    pub display_name: String,
    pub vendor: String,
    pub genres: Vec<String>,
    pub pitch_range: Option<String>,
    pub languages: Vec<String>,
    pub styles: Vec<String>,
    pub model_dependencies: Vec<String>,
    pub icon_path: Option<PathBuf>,
    pub background_path: Option<PathBuf>,
    pub availability: VoiceAvailability,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct VoiceCatalog {
    pub entries: Vec<VoiceCatalogEntry>,
    pub warnings: Vec<String>,
}

impl VoiceCatalog {
    pub(crate) fn deduplicate_locations(&mut self) {
        // Prefer the usable route when the same file is reached through
        // overlapping roots or filesystem aliases.
        self.entries.sort_by_key(|entry| !entry.availability.is_loadable());
        let mut locations = BTreeSet::new();
        self.entries.retain(|entry| {
            let physical = fs::canonicalize(&entry.directory)
                .unwrap_or_else(|_| entry.directory.clone());
            locations.insert((entry.selection(), physical))
        });
    }

    /// Discover supported DNNI revisions and original SV1 AI NOFS files without
    /// reading weights. A root can also be one SV1 voice folder or NOFS file.
    pub fn scan(root: &Path) -> Result<Self> {
        Self::scan_with_models(root, None)
    }

    /// Optionally locate the models referenced by Flat NOFS-JSON voices.
    pub fn scan_with_models(root: &Path, flat_models: Option<&Path>) -> Result<Self> {
        Self::scan_with_resources(root, flat_models, None, None)
    }

    /// Distinguish external SV2 Duration and Flat Timing references. Neither
    /// file type is assumed to be compatible with the other model generation.
    pub fn scan_with_resources(
        root: &Path,
        flat_models: Option<&Path>,
        sv2_duration: Option<&Path>,
        flat_timing: Option<&Path>,
    ) -> Result<Self> {
        let mut catalog = Self::default();
        if super::nofs::is_file(root) {
            match entry_nofs(root, flat_models, flat_timing) {
                Ok(entry) => catalog.entries.push(entry),
                Err(error) => catalog.warnings.push(format!(
                    "声库文件 {} 解析失败：{error}", root.display()
                )),
            }
            return Ok(catalog);
        }
        for path in super::nofs::paths(root)? {
            match entry_nofs(&path, flat_models, flat_timing) {
                Ok(entry) => catalog.entries.push(entry),
                Err(error) => catalog.warnings.push(format!(
                    "声库文件 {} 解析失败：{error}", path.display()
                )),
            }
        }
        let metadata = MetadataIndex::load(root);
        // Also accept a standalone, human-named folder containing DNNI
        // models (common in manually extracted voicebank collections).
        // Official UUID/revision installations remain handled below.
        match dnni::scan_named(root, &metadata, sv2_duration) {
            Ok(Some(entry)) => catalog.entries.push(entry),
            Ok(None) => {}
            Err(error) => catalog.warnings.push(format!(
                "无法检查独立声库目录 {}：{error}", root.display()
            )),
        }
        for database in fs::read_dir(root)? {
            let database = match database {
                Ok(database) => database,
                Err(error) => {
                    catalog.warnings.push(format!(
                        "无法枚举声库目录 {}：{error}", root.display()
                    ));
                    continue;
                }
            };
            match database.file_type() {
                Ok(kind) if kind.is_dir() => {}
                Ok(_) => continue,
                Err(error) => {
                    catalog.warnings.push(format!(
                        "无法访问声库目录 {}：{error}", database.path().display()
                    ));
                    continue;
                }
            }
            if let Ok(database_id) = uuid::Uuid::parse_str(&database.file_name().to_string_lossy()) {
                if let Err(error) = dnni::scan(&database.path(), database_id, &mut catalog, &metadata, sv2_duration) {
                    catalog.warnings.push(format!(
                        "声库 {} 的模型版本扫描失败：{error}", database.path().display()
                    ));
                }
            } else {
                match dnni::scan_named(&database.path(), &metadata, sv2_duration) {
                    Ok(Some(entry)) => catalog.entries.push(entry),
                    Ok(None) => {}
                    Err(error) => catalog.warnings.push(format!(
                        "无法检查独立声库目录 {}：{error}", database.path().display()
                    )),
                }
            }
            match super::nofs::paths(&database.path()) {
                Ok(paths) => {
                    for path in paths {
                        match entry_nofs(&path, flat_models, flat_timing) {
                            Ok(entry) => catalog.entries.push(entry),
                            Err(error) => catalog.warnings.push(format!(
                                "声库文件 {} 解析失败：{error}", path.display()
                            )),
                        }
                    }
                }
                Err(error) => catalog.warnings.push(format!(
                    "无法读取声库目录 {}：{error}",
                    database.path().display()
                )),
            }
            // Flat managers may install a voice in a revision subdirectory,
            // while SV2 uses the same nesting for DNNI files.
            // A broken/unreadable Flat subdirectory must not hide every
            // other installed voicebank from the library catalog.
            match fs::read_dir(database.path()) {
                Ok(revisions) => {
                    for revision in revisions {
                        let revision = match revision {
                            Ok(revision) => revision,
                            Err(error) => {
                                catalog.warnings.push(format!(
                                    "无法枚举声库版本目录 {}：{error}",
                                    database.path().display()
                                ));
                                continue;
                            }
                        };
                        match revision.file_type() {
                            Ok(kind) if kind.is_dir() => {}
                            Ok(_) => continue,
                            Err(error) => {
                                catalog.warnings.push(format!(
                                    "无法识别声库版本目录 {}：{error}",
                                    revision.path().display()
                                ));
                                continue;
                            }
                        }
                        match super::nofs::paths(&revision.path()) {
                            Ok(paths) => {
                                for path in paths {
                                    match entry_nofs(&path, flat_models, flat_timing) {
                                        Ok(entry) => catalog.entries.push(entry),
                                        Err(error) => catalog.warnings.push(format!(
                                            "声库文件 {} 解析失败：{error}", path.display()
                                        )),
                                    }
                                }
                            }
                            Err(error) => catalog.warnings.push(format!(
                                "无法读取声库版本目录 {}：{error}",
                                revision.path().display()
                            )),
                        }
                    }
                }
                Err(error) => catalog.warnings.push(format!(
                    "无法枚举声库子目录 {}：{error}",
                    database.path().display()
                )),
            }
        }
        catalog.deduplicate_locations();
        let mut counts = std::collections::BTreeMap::new();
        for entry in &catalog.entries {
            *counts
                .entry((entry.database_id.clone(), entry.revision))
                .or_insert(0usize) += 1;
        }
        for entry in &mut catalog.entries {
            if counts[&(entry.database_id.clone(), entry.revision)] > 1 {
                entry.availability = VoiceAvailability::Unsupported(
                    "相同声库版本存在多个文件，请移除重复项后刷新".to_owned(),
                );
            }
        }
        catalog.entries.sort_by(|left, right| {
            left.display_name
                .cmp(&right.display_name)
                .then_with(|| left.database_id.cmp(&right.database_id))
                .then_with(|| right.revision.cmp(&left.revision))
                .then_with(|| revision_suffix(right.version_label.as_deref(),right.revision)
                    .cmp(&revision_suffix(left.version_label.as_deref(),left.revision)))
                .then_with(|| left.directory.cmp(&right.directory))
        });
        Ok(catalog)
    }
}


// Inspired by aosumi-rena/rynthv's VoiceRevision ordering. Keep the
// persisted numeric selection key unchanged: conflicting revisions must
// still be reported as ambiguous rather than silently rebound.
fn revision_suffix(label:Option<&str>,revision:u32)->(u8,u32){
    let Some(label)=label else{return (3,0);};
    let prefix=label.bytes().take_while(u8::is_ascii_digit).count();
    if label[..prefix].parse::<u32>().ok()!=Some(revision){return (0,0);}
    let tail=&label[prefix..];
    if tail.is_empty(){return (3,0);}
    let Some(kind)=tail.as_bytes().first().copied()else{return (0,0);};
    let rank=match kind{b'a'=>1,b'b'=>2,b'.'=>4,_=>return (0,0)};
    let build=&tail[1..];
    if build.is_empty()||!build.bytes().all(|b|b.is_ascii_digit())||
        (build.len()>1&&build.starts_with('0')){return (0,0);}
    build.parse::<u32>().map(|n|(rank,n)).unwrap_or((0,0))
}

// Adapt the upstream embedded PNG size guard to existing external artwork.
// A header check is not a full PNG decoder; egui still validates the image.
fn valid_png_header(header:&[u8])->bool{
    if header.len()<24||!header.starts_with(b"\x89PNG\r\n\x1a\n")
        ||header[8..12]!=13u32.to_be_bytes()||&header[12..16]!=b"IHDR"{return false;}
    let width=u32::from_be_bytes(header[16..20].try_into().unwrap());
    let height=u32::from_be_bytes(header[20..24].try_into().unwrap());
    width>0&&height>0&&width<=8192&&height<=16384&&u64::from(width)*u64::from(height)<=32_000_000
}
fn valid_artwork(path:&Path)->bool{
    use std::io::Read;
    let Ok(meta)=fs::metadata(path)else{return false;};
    if !meta.is_file()||meta.len()<33||meta.len()>64*1024*1024{return false;}
    let Ok(mut file)=fs::File::open(path)else{return false;};
    let mut header=[0u8;24];
    file.read_exact(&mut header).is_ok()&&valid_png_header(&header)
}
fn find_artwork(directory: &Path, name: &str) -> Option<PathBuf> {
    let exact = directory.join(name);
    let path = if valid_artwork(&exact) {
        exact
    } else {
        fs::read_dir(directory)
            .ok()?
            .take(512)
            .flatten()
            .find(|entry| entry.file_name().eq_ignore_ascii_case(name) && valid_artwork(&entry.path()))?
            .path()
    };
    std::path::absolute(path).ok()
}

fn find_background(directory: &Path) -> Option<PathBuf> {
    find_artwork(directory, "background.png").or_else(|| {
        // An installed voice can share artwork across its numbered revisions.
        let parent = directory.parent()?;
        let _: u32 = directory.file_name()?.to_str()?.parse().ok()?;
        uuid::Uuid::parse_str(parent.file_name()?.to_str()?).ok()?;
        find_artwork(parent, "background.png")
    })
}

fn entry_nofs(
    path: &Path,
    models: Option<&Path>,
    flat_timing: Option<&Path>,
) -> Result<VoiceCatalogEntry> {
    if flat::is_flat(path) || flat::is_flat_package(path) {
        flat::entry(path, models, flat_timing)
    } else {
        nofs::entry(path)
    }
}

#[cfg(test)]
mod revision_order_tests{
    use super::*;
    #[test]
    fn png_header_checks_dimensions_and_ihdr(){
        let header=|w:u32,h:u32|{
            let mut bytes=b"\x89PNG\r\n\x1a\n".to_vec();
            bytes.extend(13u32.to_be_bytes());
            bytes.extend(b"IHDR");
            bytes.extend(w.to_be_bytes());
            bytes.extend(h.to_be_bytes());
            bytes
        };
        assert!(valid_png_header(&header(512,1024)));
        assert!(!valid_png_header(&header(0,1024)));
        assert!(!valid_png_header(&header(8192,8192)));
        assert!(!valid_png_header(&header(8193,1)));
        assert!(!valid_png_header(&header(1,16385)));
        let mut wrong=header(32,32);
        wrong[12]=b'X';
        assert!(!valid_png_header(&wrong));
        assert!(!valid_png_header(&header(32,32)[..23]));
    }
    #[test]
    fn same_numeric_revision_sorts_alpha_beta_release_and_update(){
        let labels=["106a1","106b1","106b9","106b10","106","106.1"];
        let keys=labels.map(|s|revision_suffix(Some(s),106));
        assert!(keys.windows(2).all(|p|p[0]<p[1]));
        assert_eq!(revision_suffix(None,106),revision_suffix(Some("106"),106));
        assert_eq!(revision_suffix(Some("106b"),106),(0,0));
        assert_eq!(revision_suffix(Some("106b01"),106),(0,0));
        assert_eq!(revision_suffix(Some("107b1"),106),(0,0));
        assert_eq!(revision_suffix(Some("106😀"),106),(0,0));
    }
}
