//! Optional external SV2 Duration model, separate from Flat Timing.
//! Never substitute a Flat model merely because the filename contains
//! "duration": the authenticated DNNI v3 archive must contain the native
//! SV2 Duration resource identifier.
use std::{fs, path::Path, sync::Arc};

use super::{
    Result, VoiceError,
    archive::{Archive, ResourceId},
    config::CONFIGURATION_ID,
    format::FormatContext,
};

const DURATION_ID: ResourceId = ResourceId([
    0x13, 0xbb, 0x78, 0x56, 0x76, 0xc6, 0x81, 0x36,
    0x76, 0xf7, 0x51, 0x71, 0x46, 0xd4, 0x72, 0xbc,
]);
const MAX_EXTERNAL_BYTES: u64 = 1024 * 1024 * 1024;

pub(super) fn load(path: &Path) -> Result<Arc<Archive>> {
    if !path.is_file() || !path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("dnni")) {
        return Err(VoiceError::new(format!(
            "SV2 时长模型必须是本地 .dnni 文件：{}", path.display()
        )));
    }
    let len = fs::metadata(path)?.len();
    if len == 0 || len > MAX_EXTERNAL_BYTES {
        return Err(VoiceError::new("SV2 时长模型文件为空或超过 1 GiB 检查限制"));
    }
    let archive = Archive::load(path, &FormatContext::dnni_v3())?;
    if archive.index(DURATION_ID).is_none() {
        return Err(VoiceError::new(
            "该文件缺少 SV2 Duration 资源，不能把 Flat Timing 模型直接当作 SV2 时长模型"
        ));
    }
    if archive.index(CONFIGURATION_ID).is_some() {
        return Err(VoiceError::new("SV2 共享时长模型不应包含独立声库配置"));
    }
    archive.verify_all()?;
    Ok(Arc::new(archive))
}

/// A configured external file takes precedence over an optional embedded
/// duration, but only when a voicebank actually lacks its own duration stage.
pub(super) fn selected(path: Option<&Path>) -> Result<Option<(Arc<Archive>, String)>> {
    if let Some(path) = path {
        let archive = load(path)?;
        return Ok(Some((archive, path.display().to_string())));
    }
    super::bundled::duration().map(|archive| {
        archive.map(|archive| (archive, "bundled-duration.dnni".to_owned()))
    })
}


/// Read-only preflight for a standalone, authenticated SV2 duration archive.
/// This prepares the actual indexed module tree, not the Flat DDS reader.
/// No identity is guessed and no voice weights or conditions are returned.
pub fn probe_native_duration(path: &Path) -> Result<serde_json::Value> {
    use crate::synthesis::stages::{
        compatible_duration::CompatibleDurationStage,
        duration::DurationStage,
    };
    use super::{PreparedTree, tree::ModuleTree};
    let archive = load(path)?;
    let index = archive.index(DURATION_ID)
        .ok_or_else(|| VoiceError::new("SV2 Duration resource not found"))?;
    let tree = ModuleTree::parse(&archive.read(index, None)?, &archive)?;
    let depth = tree.maximum_depth;
    let prepared = PreparedTree::prepare(Arc::clone(&archive), &tree)?;
    let root = prepared.node(prepared.root_index())?;
    let family = duration_family(root.type_id, root.children.len())?;
    match family {
        "sv2_compatible_v1" => CompatibleDurationStage::validate(&prepared)?,
        "sv2_native_v2" => DurationStage::validate(&prepared)?,
        _ => unreachable!("validated duration family"),
    }
    let summary = prepared.summary();
    let projection = prepared.affine(root.children[5])?;
    Ok(serde_json::json!({
        "path": path,
        "bytes": archive.file_bytes(),
        "sha256": archive.sha256.clone(),
        "archive_verified": true,
        "duration_resource_found": true,
        "family": family,
        "root_type": super::hex(&root.type_id),
        "root_children": root.children.len(),
        "graph_nodes": summary.nodes,
        "maximum_depth": depth,
        "feature_width": projection.input_channels(),
        "context_width": projection.output_channels(),
        "duration_input": summary.duration_input,
        "phone_sets": summary.phone_sets,
        "tensor_shapes": summary.tensor_shapes,
        "prepared_operator_counts": summary.prepared_operator_counts,
        "state": "structure_checked",
        "identity_required": true,
        "inference_verified": false,
        "synthesis_supported": false,
        "note": "Authenticated archive and typed duration structure checked; matching voice, actual saved identity, and score inference are still required."
    }))
}

/// Lightweight family check for an already verified shared archive.
/// The catalog does not allocate neural weights just to list a voice.
pub(super) fn validate_for_family(archive: &Archive, family: super::VoiceFamily) -> Result<()> {
    use super::tree::ModuleTree;
    let index = archive.index(DURATION_ID)
        .ok_or_else(|| VoiceError::new("SV2 Duration resource not found"))?;
    if archive.index(CONFIGURATION_ID).is_some() {
        return Err(VoiceError::new("Shared duration contains an independent voice configuration"));
    }
    let tree = ModuleTree::parse(&archive.read(index, None)?, archive)?;
    let root = tree.root();
    let resource = archive.index(root.resource)
        .ok_or_else(|| VoiceError::new("Duration root resource not found"))?;
    let prefix = archive.prefix(resource, 16)?;
    let model_family = duration_family(super::array(&prefix, 0)?, root.children.len())?;
    require_family(model_family, family)
}

fn require_family(model: &str, family: super::VoiceFamily) -> Result<()> {
    let expected = match family {
        super::VoiceFamily::Sv2Compatible => "sv2_compatible_v1",
        super::VoiceFamily::Sv2 => "sv2_native_v2",
        super::VoiceFamily::Sv1 => return Err(VoiceError::new("SV1 does not use shared SV2 Duration")),
    };
    if model != expected {
        return Err(VoiceError::new(format!(
            "SV2 Duration model family mismatch: voice needs {expected}, selected file is {model}"
        )));
    }
    Ok(())
}

fn duration_family(root: [u8; 16], children: usize) -> Result<&'static str> {
    use crate::synthesis::stages::compatible_duration::ROOT_TYPE_ID;
    match (root, children) {
        (ROOT_TYPE_ID, 9) => Ok("sv2_compatible_v1"),
        (super::DURATION_ROOT_TYPE_ID, 14) => Ok("sv2_native_v2"),
        _ => Err(VoiceError::new(format!(
            "Unsupported SV2 Duration root {} with {children} children",
            super::hex(&root)
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shared_duration_matches_voice_generation_not_filename() {
        use super::super::VoiceFamily;
        assert!(require_family("sv2_native_v2", VoiceFamily::Sv2).is_ok());
        assert!(require_family("sv2_compatible_v1", VoiceFamily::Sv2Compatible).is_ok());
        assert!(require_family("sv2_native_v2", VoiceFamily::Sv2Compatible).is_err());
        assert!(require_family("sv2_compatible_v1", VoiceFamily::Sv2).is_err());
        assert!(require_family("sv2_native_v2", VoiceFamily::Sv1).is_err());
    }

    #[test]
    fn native_duration_family_requires_matching_root_and_child_count() {
        let compatible = crate::synthesis::stages::compatible_duration::ROOT_TYPE_ID;
        let native = super::super::DURATION_ROOT_TYPE_ID;
        assert_eq!(duration_family(compatible, 9).unwrap(), "sv2_compatible_v1");
        assert_eq!(duration_family(native, 14).unwrap(), "sv2_native_v2");
        assert!(duration_family(compatible, 14).is_err());
        assert!(duration_family(native, 9).is_err());
        assert!(duration_family([0; 16], 14).is_err());
    }
}
