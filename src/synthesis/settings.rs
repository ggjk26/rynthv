//! Portable resource locations and the selected voice relative to its library.

mod file;

use super::voice::{VoiceAvailability, VoiceCatalog, VoiceResources};
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VoiceSelection {
    pub database_id: String,
    pub revision: u32,
}

/// Explicit per-revision local vocoder override; never shared automatically.
#[derive(Clone,Debug,PartialEq,Eq,Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VoiceVocoderOverride {
    pub voice:VoiceSelection,
    pub path:PathBuf,
}

/// Distinct installation roots. SV1 and SV2 must not be inferred from the
/// same Synthesizer V installation folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DurationModelSlot {
    Sv2,
    Flat,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoiceDirectory {
    Sv1,
    Sv2,
    Flat,
    FlatModels,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SynthesisSettings {
    pub databases: Option<PathBuf>,
    pub sv1_databases: Option<PathBuf>,
    pub flat_databases: Option<PathBuf>,
    pub flat_models: Option<PathBuf>,
    #[serde(default)]
    pub disk_weight_cache: bool,
    /// External DNNI v3 graph used only when an SV2 voice lacks Duration.
    #[serde(default)]
    pub sv2_duration_model: Option<PathBuf>,
    /// Explicit Flat Timing Model .dnni, matched by the NOFS-JSON model ID.
    #[serde(default)]
    pub flat_timing_model: Option<PathBuf>,
    pub dictionaries: Option<PathBuf>,
    pub selected_voice: Option<VoiceSelection>,
    #[serde(default,skip_serializing_if="Vec::is_empty")]
    pub vocoder_overrides:Vec<VoiceVocoderOverride>,
    /// Older and third-party RynthV builds stored voicebank locations under
    /// "roots" rather than the dedicated database fields. Keep the original
    /// JSON so updating another preference never discards those locations.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "read_legacy_roots")]
    pub roots: Option<serde_json::Value>,
}

impl SynthesisSettings {
    pub fn vocoder_override(&self,voice:&VoiceSelection)->Option<&Path>{
        self.vocoder_overrides.iter().find(|entry|&entry.voice==voice).map(|entry|entry.path.as_path())
    }
    pub(crate) fn set_vocoder_override(&mut self,voice:VoiceSelection,path:Option<PathBuf>){
        self.vocoder_overrides.retain(|entry|entry.voice!=voice);
        if let Some(path)=path{self.vocoder_overrides.push(VoiceVocoderOverride{voice,path});}
    }

    pub fn voice_resources(&self) -> VoiceResources {
        VoiceResources {
            sv2_duration: self.sv2_duration_model.clone(),
            flat_models: self.flat_models.clone(),
            flat_timing: self.flat_timing_model.clone(),
            disk_weight_cache: self.disk_weight_cache.then(|| super::voice::weight_cache::directory().ok()).flatten(),
        }
    }
}

/// Collect paths from both the old single-root and multi-root configuration
/// shapes. Objects can represent either a root descriptor with a path field or
/// a map of named roots (for example {"sv2": "...", "flat": "..."}).
/// Non-path metadata is ignored, never interpreted as a directory.
fn collect_legacy_roots<'a>(
    value: &'a serde_json::Value,
    paths: &mut Vec<&'a Path>,
) -> Result<(), String> {
    use serde_json::Value;
    if paths.len() > 128 {
        return Err("声库 roots 目录数量不能超过 128".into());
    }
    match value {
        Value::Null => Ok(()),
        Value::String(path) => {
            if path.trim().is_empty() {
                return Err("声库 roots 中的目录不能为空".into());
            }
            paths.push(Path::new(path));
            if paths.len() > 128 {
                return Err("声库 roots 目录数量不能超过 128".into());
            }
            Ok(())
        }
        Value::Array(items) => {
            for item in items {
                collect_legacy_roots(item, paths)?;
            }
            Ok(())
        }
        Value::Object(fields) => {
            // A list item may be {"kind":"sv2","path":"..."}; do not
            // mistake "kind", "name" or "label" for a path.
            if let Some(path) = ["path", "directory", "root", "location"]
                .into_iter()
                .find_map(|key| fields.get(key))
            {
                return collect_legacy_roots(path, paths);
            }
            let mut data_fields = 0;
            for (key, field) in fields {
                if matches!(
                    key.as_str(),
                    "kind" | "type" | "name" | "label" | "id"
                        | "enabled" | "recursive" | "version"
                        | "description" | "display_name"
                ) {
                    continue;
                }
                // Dictionary and model caches are not voicebank directories.
                if matches!(key.as_str(), "dictionaries" | "flat_models" | "models") {
                    continue;
                }
                data_fields += 1;
                collect_legacy_roots(field, paths)?;
            }
            // Metadata-only legacy records should not prevent users from
            // starting the app and selecting a new voicebank root.
            let _ = data_fields;
            Ok(())
        }
        _ => Err("声库 roots 必须是目录路径、路径数组或包含路径的对象".into()),
    }
}

fn read_legacy_roots<'de, D>(deserializer: D) -> Result<Option<serde_json::Value>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    if value.is_null() {
        return Ok(None);
    }
    let mut paths = Vec::new();
    collect_legacy_roots(&value, &mut paths).map_err(serde::de::Error::custom)?;
    // Empty legacy lists are valid: the user may not have configured any
    // voicebank yet. The UI must still start and allow choosing folders.
    Ok(Some(value))
}

impl SynthesisSettings {
    pub fn database_roots(&self) -> impl Iterator<Item = (&'static str, &Path)> {
        let mut roots: Vec<(&'static str, &Path)> = Vec::new();
        for (label, path) in [
            ("SV2", self.databases.as_deref()),
            ("SV1", self.sv1_databases.as_deref()),
            ("SV Flat", self.flat_databases.as_deref()),
        ] {
            if let Some(path) = path
                && !roots.iter().any(|(_, existing)| *existing == path)
            {
                roots.push((label, path));
            }
        }
        if let Some(legacy) = self.roots.as_ref() {
            let mut paths = Vec::new();
            // The root shape was checked when the settings were deserialized.
            if collect_legacy_roots(legacy, &mut paths).is_ok() {
                for path in paths {
                    if !roots.iter().any(|(_, existing)| *existing == path) {
                        roots.push(("Legacy", path));
                    }
                }
            }
        }
        #[cfg(target_os = "android")]
        if let Some(root) = crate::platform::android_starter() {
            roots.push(("内置声库", root));
        }
        roots.into_iter()
    }

    pub fn has_databases(&self) -> bool {
        self.database_roots().next().is_some()
    }

    /// Locate the three standard Windows database roots without reading or
    /// modifying any installed voicebank contents. Missing roots are left unset.
    /// The caller must explicitly choose whether to apply these values.
    pub fn installed_windows_roots() -> Result<Self, String> {
        let mut settings = Self::default();
        #[cfg(windows)]
        {
            let home = std::env::var_os("USERPROFILE")
                .filter(|home| !home.is_empty())
                .map(PathBuf::from)
                .ok_or_else(|| "USERPROFILE 未设置，无法定位 Documents。".to_owned())?;
            let documents = home.join("Documents");
            for (destination, candidate) in [
                (&mut settings.databases, documents.join("Dreamtonics/Synthesizer V Studio 2/databases")),
                (&mut settings.sv1_databases, documents.join("Dreamtonics/Synthesizer V Studio/databases")),
                (&mut settings.flat_databases, documents.join("OPSV/Dreamtonics/Synthesizer V Studio/databases")),
                (&mut settings.flat_models, documents.join("OPSV/Dreamtonics/Synthesizer V Studio/models")),
            ] {
                if candidate.is_dir() {
                    *destination = Some(candidate);
                }
            }
        }
        #[cfg(not(windows))]
        {
            return Err("只支持在 Windows 上检测 Dreamtonics 标准安装目录。".to_owned());
        }
        if !settings.has_databases() {
            return Err("未找到任何默认 Dreamtonics databases 目录，请手动指定声库根目录。".to_owned());
        }
        Ok(settings)
    }

    pub fn path() -> Result<PathBuf, String> {
        crate::platform::config_directory().map(|path| path.join("synthesis.json"))
    }

    pub fn selected_directory(&self, resources: &VoiceResources) -> Result<PathBuf, String> {
        if !self.has_databases() {
            return Err("尚未设置声库目录。".to_owned());
        }
        let selected = self
            .selected_voice
            .as_ref()
            .ok_or_else(|| "尚未选择声库。".to_owned())?;
        let mut matches = VoiceCatalog::default();
        let mut errors = Vec::new();
        for (label, root) in self.database_roots() {
            match VoiceCatalog::scan_with_resources(
                root,
                resources.flat_models.as_deref(),
                resources.sv2_duration.as_deref(),
                resources.flat_timing.as_deref(),
            ) {
                Ok(catalog) => matches.entries.extend(
                    catalog.entries.into_iter().filter(|entry| entry.selection() == *selected)
                ),
                Err(error) => errors.push(format!("{label} {}：{error}", root.display())),
            }
        }
        matches.deduplicate_locations();
        match matches.entries.len() {
            1 => {
                let entry = matches.entries.pop().expect("one selected entry");
                match entry.availability {
                    VoiceAvailability::Loadable => Ok(entry.directory),
                    VoiceAvailability::Unsupported(reason) => {
                        Err(format!("歌声 {} 不可用：{reason}", entry.display_name))
                    }
                }
            }
            0 => {
                let mut message = format!(
                    "声库 {}/{} 不在已配置的声库目录中。",
                    selected.database_id, selected.revision
                );
                if !errors.is_empty() {
                    message.push('\n');
                    message.push_str(&errors.join("\n"));
                }
                Err(message)
            }
            _ => Err(format!(
                "声库 {}/{} 对应多个文件，请检查声库目录配置。",
                selected.database_id, selected.revision
            )),
        }
    }
}

#[cfg(test)]
mod legacy_root_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn legacy_single_root_and_array_are_loadable() {
        for roots in [
            json!("C:\\Dreamtonics\\databases"),
            json!(["C:\\Dreamtonics\\databases", "D:\\OtherVoices"]),
        ] {
            let settings: SynthesisSettings =
                serde_json::from_value(json!({ "roots": roots })).unwrap();
            assert!(settings.has_databases());
            assert!(!settings.database_roots().collect::<Vec<_>>().is_empty());
            assert_eq!(
                serde_json::to_value(&settings).unwrap()["roots"],
                roots,
                "must preserve the user's original root data"
            );
        }
    }

    #[test]
    fn legacy_named_roots_and_descriptor_lists_are_loadable() {
        for roots in [
            json!({"sv2": "C:\\Dreamtonics", "sv1": "D:\\Studio1"}),
            json!([
                {"kind": "sv2", "path": "C:\\Dreamtonics"},
                {"name": "Legacy", "directory": "D:\\Studio1"}
            ]),
        ] {
            let settings: SynthesisSettings =
                serde_json::from_value(json!({ "roots": roots })).unwrap();
            assert_eq!(settings.database_roots().count(), 2);
        }
    }

    #[test]
    fn empty_roots_allow_choosing_library_later() {
        let settings: SynthesisSettings =
            serde_json::from_value(json!({ "roots": [] })).unwrap();
        assert!(!settings.has_databases());
        let settings: SynthesisSettings =
            serde_json::from_value(json!({ "roots": {} })).unwrap();
        assert!(!settings.has_databases());
    }

    #[test]
    fn explicit_roots_take_precedence_without_double_scan() {
        let settings: SynthesisSettings = serde_json::from_value(json!({
            "databases": "C:\\Dreamtonics",
            "roots": ["C:\\Dreamtonics", "D:\\Studio1"]
        }))
        .unwrap();
        let roots: Vec<_> = settings.database_roots().collect();
        assert_eq!(roots.len(), 2);
        assert_eq!(roots[0].0, "SV2");
        assert_eq!(roots[1].0, "Legacy");
    }

    #[test]
    fn reject_corrupt_legacy_roots_and_other_unknown_fields() {
        assert!(serde_json::from_value::<SynthesisSettings>(
            json!({"roots": [42]})
        ).is_err());
        assert!(serde_json::from_value::<SynthesisSettings>(
            json!({"unrelated_unknown_field": true})
        ).is_err());
    }
}

#[cfg(test)]
mod vocoder_override_tests{
    use super::*;
    #[test]
    fn override_is_revision_scoped_and_roundtrips(){
        let mut settings:SynthesisSettings=serde_json::from_str("{}").unwrap();
        let a=VoiceSelection{database_id:"voice".into(),revision:106};
        let b=VoiceSelection{database_id:"voice".into(),revision:107};
        settings.set_vocoder_override(a.clone(),Some("test.dnni".into()));
        assert!(settings.vocoder_override(&b).is_none());
        let mut settings:SynthesisSettings=serde_json::from_slice(&serde_json::to_vec(&settings).unwrap()).unwrap();
        assert_eq!(settings.vocoder_override(&a),Some(Path::new("test.dnni")));
        settings.set_vocoder_override(a.clone(),None);
        assert!(settings.vocoder_override(&a).is_none());
    }
}
