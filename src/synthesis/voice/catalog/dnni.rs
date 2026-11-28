use super::{
    VoiceAvailability, VoiceCatalog, VoiceCatalogEntry, metadata::MetadataIndex, resource,
};
use crate::synthesis::voice::{Result, dnni_location, format::FormatContext};
use std::{fs, path::Path};

pub(super) fn scan(
    database: &Path,
    database_id: uuid::Uuid,
    catalog: &mut VoiceCatalog,
    metadata: &MetadataIndex,
    duration_override: Option<&Path>,
) -> Result<()> {
    let revisions = match fs::read_dir(database) {
        Ok(revisions) => revisions,
        Err(error) => {
            catalog
                .warnings
                .push(format!("无法读取声库 {database_id}：{error}"));
            return Ok(());
        }
    };
    for revision in revisions {
        let revision = match revision.and_then(|entry| Ok((entry.file_type()?, entry))) {
            Ok((kind, entry)) if kind.is_dir() => entry,
            Ok(_) => continue,
            Err(error) => {
                catalog
                    .warnings
                    .push(format!("无法检查声库 {database_id} 的版本目录：{error}"));
                continue;
            }
        };
        let Ok(version) = revision.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        // A revision containing NOFS is catalogued by its explicit file.
        match is_dnni_voice_directory(&revision.path()) {
            Ok(true) => {}
            Ok(false) => continue,
            Err(error) => {
                catalog.warnings.push(format!(
                    "无法检查声库版本目录 {}：{error}",
                    revision.path().display()
                ));
                continue;
            }
        }
        if let Some(entry) = entry(
            &revision.path(),
            database_id.to_string(),
            Some(version),
            metadata,
            duration_override,
        ) {
            catalog.entries.push(entry);
        }
    }

    Ok(())
}

/// Detect directly extracted SV2 voice folders without requiring an
/// installer-generated UUID/version directory. A folder with NOFS/Flat data
/// is not promoted to SV2 solely because it also holds unrelated DNNI files.
pub(super) fn scan_named(
    directory: &Path,
    metadata: &MetadataIndex,
    duration_override: Option<&Path>,
) -> Result<Option<VoiceCatalogEntry>> {
    if !is_dnni_voice_directory(directory)? {
        return Ok(None);
    }
    let (id, revision) = dnni_location::identify(directory)?;
    Ok(entry(directory, id, revision, metadata, duration_override))
}

fn entry(
    directory: &Path,
    id: String,
    installed_revision: Option<u32>,
    metadata: &MetadataIndex,
    duration_override: Option<&Path>,
) -> Option<VoiceCatalogEntry> {
    let context = FormatContext::dnni_v3();
    let folder_name = directory
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let mut entry = VoiceCatalogEntry {
        database_id: id,
        revision: installed_revision.unwrap_or_default(),
        version_label: None,
        model_version: None,
        family: None,
        directory: directory.to_owned(),
        display_name: folder_name,
        vendor: String::new(),
        genres: Vec::new(),
        pitch_range: None,
        languages: Vec::new(),
        styles: Vec::new(),
        model_dependencies: Vec::new(),
        icon_path: find_profile(directory),
        availability: VoiceAvailability::Loadable,
    };
    match resource::configuration(directory, &context) {
        Ok(resource::Configuration {
            voice,
            models,
            sidecar,
        }) => {
            let version = voice.version.parse::<u32>().ok();
            entry.revision = installed_revision.or(version).unwrap_or_default();
            apply_configuration(&mut entry, &voice);
            let mut missing = models.missing(voice.model_version);
            if missing.contains(&"时长") {
                match super::super::shared_duration::selected(duration_override) {
                    Ok(Some((_, source))) => {
                        missing.retain(|role| *role != "时长");
                        entry
                            .model_dependencies
                            .push(format!("SV2 Duration：{source}（DNNI 资源身份已验证）"));
                    }
                    Err(error) => entry
                        .model_dependencies
                        .push(format!("SV2 Duration 文件不可用：{error}")),
                    Ok(None) => {}
                }
            }
            if installed_revision.is_some() && installed_revision != version {
                entry.availability =
                    VoiceAvailability::Unsupported("声库配置版本与目录版本不一致".into());
            } else if !missing.is_empty() {
                entry.availability = VoiceAvailability::Unsupported(format!(
                    "缺少本地{}模型，当前安装内容无法在本机合成",
                    missing.join("、")
                ));
            }
            apply_display_metadata(&mut entry, sidecar.as_ref(), metadata);
        }
        Err(error)
            if installed_revision.is_none() && error.to_string() == "声库缺少名称配置资源" =>
        {
            // Plain shared runtime-model caches are not voicebanks.
            return None;
        }
        Err(error) => {
            entry.availability =
                VoiceAvailability::Unsupported(format!("DNNI 声库配置无法读取：{error}"));
        }
    }
    Some(entry)
}

fn apply_configuration(
    entry: &mut VoiceCatalogEntry,
    voice: &super::super::config::VoiceConfiguration,
) {
    entry.model_version = Some(voice.model_version);
    entry.family = Some(voice.family);
    entry.version_label = Some(voice.version.clone());
    entry.display_name.clone_from(&voice.name);
    entry.vendor.clone_from(&voice.vendor);
    entry.languages = vec![voice.default_language.clone()];
    entry.styles.clone_from(&voice.styles);
}

fn apply_display_metadata(
    entry: &mut VoiceCatalogEntry,
    sidecar: Option<&super::super::sidecar::Metadata>,
    metadata: &MetadataIndex,
) {
    if let Some(sidecar) = sidecar {
        entry.genres.clone_from(&sidecar.genres);
        entry.pitch_range.clone_from(&sidecar.pitch_range);
        if !sidecar.languages.is_empty() {
            entry.languages.clone_from(&sidecar.languages);
        }
        entry.model_dependencies.push(format!(
            "独立声库资源：{}（内部版本号 {}）",
            sidecar.dnni_file, sidecar.version_number
        ));
    } else if let Some(display) = metadata.lookup(&entry.display_name, &entry.vendor) {
        entry.genres.clone_from(&display.genres);
        entry.pitch_range.clone_from(&display.pitch_range);
        if !display.languages.is_empty() {
            entry.languages.clone_from(&display.languages);
        }
        if entry.icon_path.is_none() {
            entry.icon_path.clone_from(&display.icon_path);
        }
    }
}

fn find_profile(directory: &Path) -> Option<std::path::PathBuf> {
    let exact = directory.join("profile.png");
    if exact.is_file() {
        return Some(exact);
    }
    fs::read_dir(directory)
        .ok()?
        .take(512)
        .flatten()
        .find(|entry| {
            entry.file_name().eq_ignore_ascii_case("profile.png")
                && entry.file_type().is_ok_and(|kind| kind.is_file())
        })
        .map(|entry| entry.path())
}

fn is_dnni_voice_directory(directory: &Path) -> Result<bool> {
    if !super::super::nofs::paths(directory)?.is_empty() {
        return Ok(false);
    }
    for item in fs::read_dir(directory)? {
        if dnni_location::is_model(&item?.path()) {
            return Ok(true);
        }
    }
    Ok(false)
}
