mod flat;
mod inspect;
mod nofs;

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
};

use serde::Serialize;
use sha2::{Digest, Sha256};

use super::{
    Result, VoiceError, dnni_location, embedded,
    archive::Archive,
    config::{CONFIGURATION_ID, VoiceConfiguration},
    format::FormatContext,
    flat::render::FlatRenderProfile,
    preparation::{PreparedFile, PreparedModel, PreparedVoice},
    prepared::PreparedTree,
    tree::ModuleTree,
};

/// Metadata is safe to serialize; retained archives contain private model bytes.
#[derive(Serialize)]
pub struct VoiceInventory {
    pub database_id: String,
    pub directory: PathBuf,
    pub display_name: String,
    pub content_hash: String,
    /// The original file inventory is retained; this reports the active replacement.
    pub vocoder_override: Option<VocoderOverrideInfo>,
    pub resource_count: usize,
    pub graph_count: usize,
    pub tensor_count: usize,
    pub files: Vec<VoiceFile>,
    pub configuration: Option<VoiceConfiguration>,
    #[serde(skip)]
    _models: Vec<LoadedModel>,
    #[serde(skip)]
    flat_profile: Option<Arc<FlatRenderProfile>>,
    #[serde(skip)]
    preparation: OnceLock<Result<Arc<PreparedVoice>>>,
}

#[derive(Serialize)]
pub struct VocoderOverrideInfo{
    pub path:PathBuf,
    pub sha256:String,
}

/// Each arena stays with its archive: a ResourceId is container-local.
enum LoadedModel {
    Dnni {
        archive: Arc<Archive>,
        trees: Vec<LoadedTree>,
    },
    Inline {
        trees: Vec<Arc<[embedded::Record]>>,
    },
}

/// External model paths configured independently for each voice format.
#[derive(Clone, Default)]
pub struct VoiceResources {
    pub sv2_duration: Option<PathBuf>,
    pub flat_models: Option<PathBuf>,
    pub flat_timing: Option<PathBuf>,
    pub disk_weight_cache: Option<PathBuf>,
}

enum LoadedTree {
    Indexed(ModuleTree),
    Embedded { resource_index: usize },
}

#[derive(Serialize)]
pub struct VoiceFile {
    pub name: String,
    pub bytes: usize,
    pub sha256: String,
    pub sha256_scope: &'static str,
    pub resources: usize,
    pub borrowed_resources: usize,
    pub encoded_resources: usize,
    pub header_signature_equal_branch_verified: bool,
    pub index_digest_verified: bool,
    pub all_resource_digests_verified: bool,
    pub graphs: Vec<GraphSummary>,
    pub referenced_modules: usize,
    pub unreferenced_resources: usize,
    pub tensors: BTreeMap<&'static str, TensorSummary>,
    pub configuration_parsed: bool,
}

#[derive(Serialize)]
pub struct GraphSummary {
    pub resource_index: usize,
    pub nodes: usize,
    pub root_children: usize,
    pub maximum_depth: usize,
    pub role: &'static str,
}

#[derive(Default, Serialize)]
pub struct TensorSummary {
    pub resources: usize,
    pub borrowed_resources: usize,
    pub decoded_resources: usize,
    pub elements: usize,
    pub scales: usize,
}

impl VoiceInventory {
    pub fn prepare(&self) -> Result<Arc<PreparedVoice>> {
        self.preparation
            .get_or_init(|| {
                let files = self
                    ._models
                    .iter()
                    .zip(&self.files)
                    .map(|(model, metadata)| {
                        let trees = metadata
                            .graphs
                            .iter()
                            .enumerate()
                            .map(|(index, graph)| {
                                let tree = match model {
                                    LoadedModel::Dnni { archive, trees } => match &trees[index] {
                                        LoadedTree::Indexed(tree) => {
                                            PreparedTree::prepare(Arc::clone(archive), tree)?
                                        }
                                        LoadedTree::Embedded { resource_index } => {
                                            PreparedTree::prepare_embedded(
                                                &archive.read(*resource_index, None)?,
                                            )?
                                        }
                                    },
                                    LoadedModel::Inline { trees } => {
                                        PreparedTree::prepare_embedded_records(Arc::clone(&trees[index]))?
                                    }
                                };
                                Ok(PreparedModel {
                                    role: graph.role,
                                    tree: Arc::new(tree),
                                })
                            })
                            .collect::<Result<Vec<_>>>()?;
                        Ok(PreparedFile {
                            name: metadata.name.clone(),
                            trees,
                        })
                    })
                    .collect::<Result<Vec<_>>>()?;
                let configuration = self
                    .configuration
                    .as_ref()
                    .ok_or_else(|| VoiceError::new("Voice configuration is missing"))?;
                Ok(Arc::new(PreparedVoice::new(
                    files,
                    configuration.family,
                    configuration.f0_enhancement,
                    configuration.styles.clone(),
                    self.flat_profile.clone(),
                ).with_noise_cadence(&configuration.version)))
            })
            .clone()
    }

    /// Validate the declared member count and stage-owned vocal-mode bases.
    /// A valid catalogue does not mean project routing has selected a member.
    pub fn member_vocal_modes(&self)->Result<Vec<super::MemberVocalModes>>{
        let config=self.configuration.as_ref().ok_or_else(||VoiceError::new("Voice configuration is missing"))?;
        if config.speakers.is_empty(){return Ok(Vec::new());}
        let voice=self.prepare()?;
        super::speakers::catalogue(voice.model("f0")?,voice.model("timbre")?,&config.speakers,&config.styles)
    }

    /// Preflight all explicit member stage programs without silently choosing
    /// a first member. The project renderer still requires member routing.
    pub fn validate_member_stages(&self)->Result<Vec<super::MemberVocalModes>>{
        use crate::synthesis::stages::{f0::F0Stage,timbre::{LegacyTimbreNetwork,TimbreNetwork}};
        let modes=self.member_vocal_modes()?;
        if modes.is_empty(){return Ok(modes);}
        let voice=self.prepare()?;
        let pitch=voice.model("f0")?;
        let timbre=voice.model("timbre")?;
        for member in &modes{
            let id=Some(member.speaker_id);
            F0Stage::prepare_member(pitch,id)?;
            if LegacyTimbreNetwork::matches(timbre)?{
                LegacyTimbreNetwork::prepare_member(timbre,id)?;
            }else{
                TimbreNetwork::prepare_member(timbre,id)?;
            }
        }
        Ok(modes)
    }

    /// Load a user-selected standalone DNNI vocoder. The exact bytes
    /// used for execution also enter the owner cache identity. Never modify
    /// the source voicebank, and never fall back silently to its old vocoder.
    pub fn apply_vocoder_override(&mut self,path:&Path)->Result<()>{
        use std::io::Read;
        if self.vocoder_override.is_some(){
            return Err(VoiceError::new("A vocoder override has already been applied to this inventory"));
        }
        if !path.extension().is_some_and(|ext|ext.eq_ignore_ascii_case("dnni")){
            return Err(VoiceError::new("请选择独立的 .dnni 声码器模型"));
        }
        let file=fs::File::open(path)?;
        let length=file.metadata()?.len();
        const MAX:u64=512*1024*1024;
        if length<28||length>MAX{return Err(VoiceError::new("Invalid standalone vocoder file size"));}
        let mut bytes=Vec::new();
        bytes.try_reserve_exact(length as usize).map_err(|_|VoiceError::new("Cannot allocate vocoder file buffer"))?;
        file.take(MAX+1).read_to_end(&mut bytes)?;
        if bytes.len() as u64!=length{return Err(VoiceError::new("Vocoder file length changed while reading"));}
        let digest=Sha256::digest(&bytes);
        let tree=Arc::new(prepare_vocoder_source(path,bytes)?);
        let original=self.prepare()?;
        let replacement=original.with_vocoder(tree,path.file_name().unwrap_or_default().to_string_lossy().into_owned())?;
        let mut identity=Sha256::new();
        identity.update(b"RynthV explicit vocoder override\0");
        identity.update(self.content_hash.as_bytes());
        identity.update(&digest);
        self.content_hash=super::hex(&identity.finalize());
        self.preparation=OnceLock::from(Ok(Arc::new(replacement)));
        self.vocoder_override=Some(VocoderOverrideInfo{path:path.to_owned(),sha256:super::hex(&digest)});
        Ok(())
    }

    pub fn preparation(&self) -> Option<&Arc<PreparedVoice>> {
        self.preparation.get()?.as_ref().ok()
    }

    pub fn identity(&self) -> &str {
        &self.content_hash
    }

    /// Load exactly the selected revision directory. Catalog selection, not
    /// the model loader, resolves a database root and its installed revisions.
    pub fn load(directory: &Path) -> Result<Self> {
        Self::load_with_resources(directory, &VoiceResources::default())
    }

    pub fn load_with_resources(
        directory: &Path,
        resources: &VoiceResources,
    ) -> Result<Self> {
        if super::nofs::is_file(directory) {
            return Self::load_nofs(directory, resources);
        }
        match super::nofs::paths(directory)?.as_slice() {
            [] => {}
            [path] if super::catalog::flat::is_flat(path) || super::catalog::flat::is_flat_package(path) => {
                return Self::load_nofs(path, resources);
            }
            [path] => {
                if fs::read_dir(directory)?.try_fold(false, |found, entry| {
                    Ok::<_, std::io::Error>(found || dnni_location::is_model(&entry?.path()))
                })? {
                    return Err(VoiceError::new(
                        "目录同时包含二进制 NOFS 和 DNNI，请选择明确的 .nofs 文件",
                    ));
                }
                return Self::load_nofs(path, resources);
            }
            _ => return Err(VoiceError::new(
                "目录包含多个 NOFS 声库文件，请选择明确的 .nofs 文件",
            )),
        }
        let context = FormatContext::dnni_v3();
        let mut paths = fs::read_dir(directory)?
            .map(|entry| entry.map(|entry| entry.path()))
            .collect::<std::io::Result<Vec<_>>>()?;
        paths.retain(|path| dnni_location::is_model(path));
        paths.sort();
        if paths.is_empty() {
            return Err(VoiceError::new(format!(
                "No DNNI model files in {}",
                directory.display()
            )));
        }
        let mut inventory = Self {
            database_id: dnni_location::identify(directory)?.0,
            directory: directory.to_owned(),
            files: Vec::new(),
            configuration: None,
            display_name: String::new(),
            content_hash: String::new(),
            vocoder_override:None,
            resource_count: 0,
            graph_count: 0,
            tensor_count: 0,
            _models: Vec::new(),
            flat_profile: None,
            preparation: OnceLock::new(),
        };
        for path in paths {
            let model_error = |error| VoiceError::new(format!("DNNI 模型 {}：{error}", path.display()));
            let mut archive = Archive::load(&path, &context).map_err(model_error)?;
            archive.verify_all().map_err(model_error)?;
            archive.enable_weight_cache(resources.disk_weight_cache.as_deref());
            let archive = Arc::new(archive);
            let (file, trees) = inspect::file(&path, &archive)?;
            if let Some(index) = archive.index(CONFIGURATION_ID) {
                if inventory.configuration.is_some() {
                    return Err(VoiceError::new(
                        "Multiple voice configuration resources need explicit model routing",
                    ));
                }
                inventory.configuration =
                    Some(VoiceConfiguration::parse(&archive.read(index, None)?)?);
            }
            inventory.files.push(file);
            inventory._models.push(LoadedModel::Dnni { archive, trees });
        }
        // A standalone SV2 download may store its configuration outside the
        // DNNI archive. Use the same validated sidecar during actual model load,
        // never only for the catalog display.
        if let Some(sidecar) = super::sidecar::load(directory)? {
            if let Some(embedded) = inventory.configuration.as_ref() {
                if !embedded.matches_sidecar(&sidecar.config) {
                    return Err(VoiceError::new(
                        "DNNI 内部配置与外部 configs.txt 不一致"
                    ));
                }
            } else {
                inventory.configuration = Some(sidecar.config);
            }
        }
        // An optional locally bundled Duration stage may fill a missing
        // SV2 model, but never replace a voice's own duration or introduce
        // unrelated configuration/timbre resources.
        let has_duration = inventory.files.iter().any(|file| {
            file.graphs.iter().any(|graph| graph.role == "duration")
        });
        if !has_duration {
            if let Some((archive, source)) = super::shared_duration::selected(resources.sv2_duration.as_deref())? {
                if archive.index(CONFIGURATION_ID).is_some() {
                    return Err(VoiceError::new(
                        "共享时长模型包含独立声库配置，不能作为 SV2 Duration 注入",
                    ));
                }
                let family = inventory.configuration.as_ref()
                    .ok_or_else(|| VoiceError::new("Missing voice configuration for shared SV2 Duration"))?
                    .family;
                super::shared_duration::validate_for_family(&archive, family)?;
                let (file, trees) = inspect::file(
                    Path::new(&source), &archive,
                )?;
                if !file.graphs.iter().any(|graph| graph.role == "duration")
                    || file.graphs.iter().any(|graph| {
                        graph.role != "duration" && graph.role != "unconfirmed"
                    })
                {
                    return Err(VoiceError::new(
                        "所选共享模型不是独立的 SV2 Duration 阶段",
                    ));
                }
                inventory.files.push(file);
                inventory._models.push(LoadedModel::Dnni { archive, trees });
            }
        }
        let mut identity = Sha256::new();
        for file in &inventory.files {
            identity.update((file.name.len() as u64).to_le_bytes());
            identity.update(file.name.as_bytes());
            identity.update(file.sha256.as_bytes());
            inventory.resource_count += file.resources;
            inventory.graph_count += file.graphs.len();
            inventory.tensor_count += file
                .tensors
                .values()
                .map(|tensor| tensor.resources)
                .sum::<usize>();
        }
        // Sidecar metadata may not be included in the DNNI file digests.
        // A cadence change must invalidate old PCM/model cache identities.
        if inventory.configuration.as_ref().is_some_and(|c|c.family==super::VoiceFamily::Sv2 && super::noise_cadence::retained_only(&c.version)){
            identity.update(b"RynthV retained acoustic noise cadence v1\0");
        }
        inventory.content_hash = super::hex(&identity.finalize());
        inventory.display_name = inventory.configuration.as_ref().map_or_else(
            || "未识别声库".to_owned(),
            |configuration| configuration.name.clone(),
        );
        Ok(inventory)
    }

    fn load_nofs(path: &Path, resources: &VoiceResources) -> Result<Self> {
        use super::catalog::flat::{is_flat, is_flat_package};
        if is_flat(path) {
            flat::load(path, resources)
        } else if is_flat_package(path) {
            Err(VoiceError::new("Flat 二进制 info.nofs 暂不支持合成，请选择文本 NOFS-JSON 声库"))
        } else {
            nofs::load(path)
        }
    }
}


/// Existing archive verification is reused unchanged for v3. A separate
/// standalone resource must own exactly one vocoder graph, not a voice bank.
fn prepare_vocoder_source(path:&Path,bytes:Vec<u8>)->Result<PreparedTree>{
    if super::u32_at(&bytes,0)?!=0x7fca00ff{
        return Err(VoiceError::new("Invalid standalone DNNI signature"));
    }
    match super::u32_at(&bytes,4)?{
        1|2=>{
            if embedded::root_type(&bytes)?!=super::embedded::types::VOCODER_TYPE_ID{
                return Err(VoiceError::new("Standalone inline DNNI is not a vocoder"));
            }
            PreparedTree::prepare_embedded(&bytes)
        }
        3=>{
            let archive=Arc::new(Archive::from_bytes(bytes.into(),&FormatContext::dnni_v3())?);
            archive.verify_all()?;
            if archive.index(CONFIGURATION_ID).is_some(){
                return Err(VoiceError::new("Standalone vocoder must not contain a voice configuration"));
            }
            let (file,mut trees)=inspect::file(path,&archive)?;
            if file.graphs.len()!=1||file.graphs[0].role!="vocoder"{
                return Err(VoiceError::new("DNNI must contain exactly one registered vocoder graph"));
            }
            match trees.pop(){
                Some(LoadedTree::Indexed(tree))=>PreparedTree::prepare(archive,&tree),
                _=>Err(VoiceError::new("Unsupported standalone DNNI v3 vocoder layout")),
            }
        }
        _=>Err(VoiceError::new("Unsupported standalone vocoder DNNI version")),
    }
}

#[cfg(test)]
mod vocoder_source_tests{
    use super::*;
    #[test]
    fn invalid_sources_do_not_enter_model_execution(){
        let path=Path::new("invalid.dnni");
        assert!(prepare_vocoder_source(path,vec![]).is_err());
        assert!(prepare_vocoder_source(path,vec![0;64]).is_err());
        for version in [1u32,2,3,4]{
            let mut bytes=0x7fca00ffu32.to_le_bytes().to_vec();
            bytes.extend(version.to_le_bytes());bytes.resize(64,0);
            assert!(prepare_vocoder_source(path,bytes).is_err());
        }
    }
    #[test]
    fn rejected_override_keeps_identity_and_preparation_unchanged(){
        let mut inventory=VoiceInventory{
            database_id:"synthetic".into(),directory:PathBuf::new(),display_name:"synthetic".into(),
            content_hash:"before".into(),vocoder_override:None,resource_count:0,graph_count:0,tensor_count:0,
            files:vec![],configuration:None,_models:vec![],flat_profile:None,preparation:OnceLock::new(),
        };
        assert!(inventory.apply_vocoder_override(Path::new("not_a_vocoder.txt")).is_err());
        assert_eq!(inventory.identity(),"before");
        assert!(inventory.vocoder_override.is_none());
        assert!(inventory.preparation.get().is_none());
    }
}
