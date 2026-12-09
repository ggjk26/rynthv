use super::{FlatRenderProfile, PreparedTree, PreparedTreeSummary, Result, VoiceError, VoiceFamily};
use crate::synthesis::stages::{
    sv1_duration::Sv1DurationStage, sv1_f0::Sv1F0Stage, sv1_timbre::Sv1TimbreNetwork,
};
use serde::Serialize;
use std::sync::{Arc, OnceLock};

/// Immutable prepared parameters shared by all future rendering sessions.
/// Mutable temporal state belongs in a separate session, never in this object.
pub struct PreparedVoice {
    files: Vec<PreparedFile>,
    pub family: VoiceFamily,
    pub f0_enhancement: Option<f32>,
    pub style_names: Vec<String>,
    flat_profile: Option<Arc<FlatRenderProfile>>,
    retained_noise_only: bool,
    summary: OnceLock<PreparationSummary>,
    vocal_mode_support: OnceLock<Option<std::collections::BTreeMap<String,[bool;3]>>>,
}

pub(super) struct PreparedFile {
    pub name: String,
    pub trees: Vec<PreparedModel>,
}

pub(super) struct PreparedModel {
    pub role: &'static str,
    pub tree: Arc<PreparedTree>,
}

#[derive(Serialize)]
pub struct PreparationSummary {
    pub files: Vec<PreparedFileSummary>,
    /// Structural readiness, separate from local session conditioning and an
    /// individual score's supported options.
    pub stage_programs_available: bool,
    pub stage_preparation_error: Option<String>,
    /// Model-owned normalization metadata, for local diagnostics only.
    /// No gain is applied until its role in the output chain is verified.
    pub vocal_mode_normalization: Option<Vec<(String,f32)>>,
    pub vocal_mode_normalization_error: Option<String>,
}

#[derive(Serialize)]
pub struct PreparedFileSummary {
    pub name: String,
    pub trees: Vec<PreparedModelSummary>,
}

#[derive(Serialize)]
pub struct PreparedModelSummary {
    pub role: &'static str,
    pub modules: PreparedTreeSummary,
}

impl PreparedVoice {
    pub(super) fn new(
        files: Vec<PreparedFile>,
        family: VoiceFamily,
        f0_enhancement: Option<f32>,
        style_names: Vec<String>,
        flat_profile: Option<Arc<FlatRenderProfile>>,
    ) -> Self {
        let model = Self {
            files,
            family,
            f0_enhancement,
            style_names,
            flat_profile,
            retained_noise_only:false,
            summary: OnceLock::new(),
            vocal_mode_support: OnceLock::new(),
        };
        // Metadata is prepared with weights on the loader thread, not per UI frame.
        model.summary();
        model
    }

    pub(super) fn with_noise_cadence(mut self,version:&str)->Self{
        self.retained_noise_only=self.family==VoiceFamily::Sv2 && super::noise_cadence::retained_only(version);
        self
    }
    pub(crate) fn acoustic_records_config(&self)->crate::synthesis::stages::timbre::records::RecordsConfig{
        crate::synthesis::stages::timbre::records::RecordsConfig{
            retained_noise_only:self.retained_noise_only,
            ..Default::default()
        }
    }

    /// Build a new immutable voice while sharing every non-vocoder graph.
    /// The original inventory and source bank remain untouched.
    pub(super) fn with_vocoder(&self,tree:Arc<PreparedTree>,source_name:String)->Result<Self>{
        use crate::synthesis::stages::vocoder::VocoderStage;
        VocoderStage::validate_override(self.model("vocoder")?,&tree)?;
        let mut files=self.files.iter().filter_map(|file|{
            let trees=file.trees.iter().filter(|model|model.role!="vocoder")
                .map(|model|PreparedModel{role:model.role,tree:Arc::clone(&model.tree)})
                .collect::<Vec<_>>();
            (!trees.is_empty()).then(||PreparedFile{name:file.name.clone(),trees})
        }).collect::<Vec<_>>();
        files.push(PreparedFile{name:source_name,trees:vec![PreparedModel{role:"vocoder",tree}]});
        let mut result=Self::new(files,self.family,self.f0_enhancement,self.style_names.clone(),self.flat_profile.clone());
        result.retained_noise_only=self.retained_noise_only;
        result.ensure_renderable()?;
        Ok(result)
    }

    pub fn summary(&self) -> &PreparationSummary {
        self.summary.get_or_init(|| {
            let stage_preparation_error =
                self.prepare_stages().err().map(|error| error.to_string());
            let (vocal_mode_normalization,vocal_mode_normalization_error)=
                match self.acoustic_normalization_metadata(){
                    Ok(values)=>(values,None),
                    Err(error)=>(None,Some(error.to_string())),
                };
            PreparationSummary {
                files: self
                    .files
                    .iter()
                    .map(|file| PreparedFileSummary {
                        name: file.name.clone(),
                        trees: file
                            .trees
                            .iter()
                            .map(|model| PreparedModelSummary {
                                role: model.role,
                                modules: model.tree.summary(),
                            })
                            .collect(),
                    })
                    .collect(),
                stage_programs_available: stage_preparation_error.is_none(),
                stage_preparation_error,
                vocal_mode_normalization,
                vocal_mode_normalization_error,
            }
        })
    }

    pub fn ensure_renderable(&self) -> Result<()> {
        match &self.summary().stage_preparation_error {
            Some(error) => Err(VoiceError::new(format!("声库合成阶段初始化失败：{error}"))),
            None => Ok(()),
        }
    }

    fn prepare_stages(&self) -> Result<()> {
        use crate::synthesis::stages::{
            compatible_duration::CompatibleDurationStage, f0::F0Stage,
            timbre::{LegacyTimbreNetwork, TimbreNetwork}, vocoder::VocoderStage,
        };
        let duration = self.model("duration")?;
        match self.family {
            VoiceFamily::Sv1 => {
                self.sv1_duration()?;
                self.sv1_pitch()?;
                self.sv1_timbre()?;
            }
            VoiceFamily::Sv2Compatible => {
                CompatibleDurationStage::validate(duration)?;
                Sv1F0Stage::prepare(self.model("f0")?)?;
                Sv1TimbreNetwork::prepare(self.model("timbre")?)?;
            }
            VoiceFamily::Sv2 => {
                let root = duration.node(duration.root_index())?;
                if root.type_id != super::DURATION_ROOT_TYPE_ID || root.children.len() != 14 {
                    return Err(VoiceError::new("Unsupported duration stage structure"));
                }
                super::DurationConfiguration::parse(
                    &duration.resource_bytes(duration.root_index())?,
                )?;
                F0Stage::prepare(self.model("f0")?)?;
                let timbre = self.model("timbre")?;
                self.acoustic_style_names()?;
                if LegacyTimbreNetwork::matches(timbre)? {
                    LegacyTimbreNetwork::prepare(timbre)?;
                } else {
                    TimbreNetwork::prepare(timbre)?;
                }
            }
        }
        VocoderStage::prepare(self.model("vocoder")?)?;
        Ok(())
    }

    /// SV2 acoustic coefficients follow the model's serialized basis order,
    /// not the presentation order of the public voice configuration.
    /// DDS also reads legacy acoustic-node names, while Flat owns its offsets.
    pub(crate) fn acoustic_style_names(&self) -> Result<Vec<String>> {
        // Flat uses explicit per-voice delta vectors, not the shared DDS
        // program's embedded style list.
        if let Some(profile)=&self.flat_profile {
            return Ok(profile.variants.iter().map(|(name,_)|name.clone()).collect());
        }
        model_acoustic_style_names(self.model("timbre")?,&self.style_names)
    }

    /// Reference: aosumi-rena/rynthv db458cd, vocal_modes::for_phrase.
    /// The second acoustic style child is read only for R3 voices and only
    /// when its shape and serialized names match. SV1/Flat are excluded.
    fn acoustic_normalization_metadata(&self)->Result<Option<Vec<(String,f32)>>>{
        if self.family==VoiceFamily::Sv1||self.flat_profile.is_some(){return Ok(None);}
        let tree=self.model("timbre")?;
        let names=self.acoustic_style_names()?;
        if names.is_empty(){return Ok(None);}
        let root=tree.node(tree.root_index())?;
        let slot=*root.children.get(1).ok_or_else(||VoiceError::new("Missing acoustic style node"))?;
        let node=tree.node(slot)?;
        let index=*node.children.get(1).ok_or_else(||VoiceError::new("Missing acoustic normalization node"))?;
        let coefficients=tree.tensor(index)?.vector().ok_or_else(||VoiceError::new("Acoustic normalization is not a vector"))?;
        normalization_pairs(names,coefficients).map(Some)
    }

    /// True model-owned availability, in Pitch/Timbre/Pronunciation order.
    /// Cache once per prepared voice; no model reinitialization per UI frame.
    pub fn vocal_mode_support(&self) -> Option<&std::collections::BTreeMap<String,[bool;3]>> {
        self.vocal_mode_support.get_or_init(|| {
            let acoustic=self.acoustic_style_names().ok()?;
            let pitch=if self.family==VoiceFamily::Sv2 {
                crate::synthesis::stages::f0::F0Stage::prepare(self.model("f0").ok()?).ok()?.style_names().to_vec()
            } else {Vec::new()};
            let mut support=mode_support(&self.style_names,&pitch,&acoustic,self.family);
            if self.family==VoiceFamily::Sv2{
                use crate::synthesis::stages::timbre::{LegacyTimbreNetwork,TimbreNetwork};
                let tree=self.model("timbre").ok()?;
                if !LegacyTimbreNetwork::matches(tree).ok()?
                    && !TimbreNetwork::prepare(tree).ok()?.supports_pronunciation_style(){
                    for mask in support.values_mut(){mask[2]=false;}
                }
            }
            Some(support)
        }).as_ref()
    }

    pub(crate) fn sv1_duration(&self) -> Result<Sv1DurationStage<'_>> {
        let tree = self.model("duration")?;
        match self.flat_profile.as_deref() {
            Some(profile) => Sv1DurationStage::prepare_style(tree, Some(&profile.duration)),
            None => Sv1DurationStage::prepare(tree),
        }
    }

    pub(crate) fn sv1_pitch(&self) -> Result<Sv1F0Stage<'_>> {
        Sv1F0Stage::prepare_native_style(
            self.model("f0")?,
            self.f0_enhancement.ok_or_else(|| {
                VoiceError::new("SV1 voice lacks its native F0 enhancement configuration")
            })?,
            self.flat_profile.as_ref().map(|profile| profile.f0.as_slice()),
        )
    }

    pub(crate) fn sv1_timbre(&self) -> Result<Sv1TimbreNetwork<'_>> {
        let tree = self.model("timbre")?;
        match self.flat_profile.as_deref() {
            Some(profile) => Sv1TimbreNetwork::prepare_flat_styles(tree, profile),
            None => Sv1TimbreNetwork::prepare_native(tree),
        }
    }

    /// Models are identified by their registered resource role, independently
    /// of container filenames, file ordering, or inline/indexed representation.
    pub fn model(&self, role: &str) -> Result<&PreparedTree> {
        Ok(self.find_model(role)?.tree.as_ref())
    }

    pub(crate) fn shared_model(&self, role: &str) -> Result<Arc<PreparedTree>> {
        Ok(Arc::clone(&self.find_model(role)?.tree))
    }

    fn find_model(&self, role: &str) -> Result<&PreparedModel> {
        let mut models = self
            .files
            .iter()
            .flat_map(|file| &file.trees)
            .filter(|model| model.role == role);
        let model = models
            .next()
            .ok_or_else(|| VoiceError::new(format!("声库缺少本地 {role} 模型")))?;
        if models.next().is_some() {
            return Err(VoiceError::new(format!(
                "声库包含多个 {role} 模型，无法确定执行目标"
            )));
        }
        Ok(model)
    }

    pub fn tree(&self, file: usize, tree: usize) -> Result<&PreparedTree> {
        self.files
            .get(file)
            .and_then(|file| file.trees.get(tree))
            .map(|model| model.tree.as_ref())
            .ok_or_else(|| VoiceError::new("Prepared model file/tree index is out of range"))
    }

    /// Diagnostic execution of one identified module.
    pub fn execute_module(
        &self,
        file: usize,
        tree: usize,
        node: usize,
        input: &[f32],
    ) -> Result<Vec<f32>> {
        self.tree(file, tree)?.execute_node(node, input)
    }
}

fn model_acoustic_style_names(tree:&PreparedTree,configured:&[String])->Result<Vec<String>>{
    use crate::synthesis::stages::f0::style::{STYLE_TYPE,parse_style_names};
    let root=tree.node(tree.root_index())?;
    let slot=*root.children.get(1).ok_or_else(||VoiceError::new("Missing acoustic vocal-mode slot"))?;
    let node=tree.node(slot)?;
    if node.children.len()!=2{
        return Err(VoiceError::new("Acoustic vocal-mode slot has invalid ownership"));
    }
    let rows=tree.node(node.children[0])?.children.len();
    let count=rows.checked_sub(1).ok_or_else(||VoiceError::new("Acoustic vocal-mode basis lacks its neutral row"))?;
    if node.type_id==STYLE_TYPE{
        let names=parse_style_names(&tree.payload(slot)?)?;
        if names.len()!=count{
            return Err(VoiceError::new("Acoustic vocal-mode names differ from vector count"));
        }
        Ok(names)
    }else{
        // aosumi-rena/rynthv (MIT, db458cd): legacy DDS acoustic nodes can
        // serialize the same name payload under a different type identifier.
        // Prefer that actual ordering to the descriptive configuration.
        let payload=tree.payload(slot)?;
        if !payload.is_empty(){
            return match parse_style_names(&payload){
                Ok(names) if names.len()==count=>Ok(names),
                // A malformed or incomplete named catalogue cannot safely be
                // reconstructed from the public list, even at equal length.
                _=>Ok(Vec::new()),
            };
        }
        // Truly unnamed layouts use declared order only at matching width.
        if configured.len()!=count{
            // A partial catalogue gives no evidence for which unnamed
            // column belongs to which style. Neutral synthesis is safe;
            // never send an incorrectly sized or guessed coefficient row.
            return Ok(Vec::new());
        }
        Ok(configured.to_vec())
    }
}

fn normalization_pairs(names:Vec<String>,coefficients:&[f32])->Result<Vec<(String,f32)>>{
    if names.len()!=coefficients.len()||coefficients.iter().any(|v|!v.is_finite()){
        return Err(VoiceError::new("Acoustic normalization metadata differs from its named basis"));
    }
    Ok(names.into_iter().zip(coefficients.iter().copied()).collect())
}

fn mode_support(public:&[String],pitch:&[String],acoustic:&[String],family:VoiceFamily)
    ->std::collections::BTreeMap<String,[bool;3]> {
    public.iter().chain(pitch).chain(acoustic).map(|name|{
        let a=acoustic.contains(name);
        (name.clone(),[family==VoiceFamily::Sv2&&pitch.contains(name),a,family==VoiceFamily::Sv2&&a])
    }).collect()
}

#[cfg(test)]
mod acoustic_style_tests{
    use super::*;
    use crate::synthesis::voice::embedded::Record;
    use crate::synthesis::stages::f0::style::STYLE_TYPE;

    fn fixture(named:bool,labels:&[&str])->PreparedTree{
        let plain=|children:Vec<usize>|Record{bytes:vec![0;16],children};
        let mut bytes=if named{STYLE_TYPE.to_vec()}else{vec![0;16]};
        if named||!labels.is_empty(){
            bytes.extend((labels.len() as u32).to_le_bytes());
            for name in labels{bytes.extend((name.len() as u32).to_le_bytes());bytes.extend(name.as_bytes());}
        }
        let records=vec![plain(vec![]),plain(vec![]),plain(vec![]),
            plain(vec![0,1,2]),plain(vec![]),Record{bytes,children:vec![3,4]},
            plain(vec![0,5])];
        PreparedTree::prepare_embedded_records(records.into()).unwrap()
    }
    #[test]
    fn normalization_metadata_has_exact_model_order_and_valid_values(){
        let names=vec!["Powerful".into(),"Soft".into()];
        let actual=normalization_pairs(names.clone(),&[0.25,-0.5]).unwrap();
        assert_eq!(actual,vec![("Powerful".into(),0.25),("Soft".into(),-0.5)]);
        assert!(normalization_pairs(names.clone(),&[0.25]).is_err());
        assert!(normalization_pairs(names,&[0.25,f32::NAN]).is_err());
    }
    #[test]
    fn mode_components_follow_each_model_not_voice_generation_alone(){
        let public=vec!["Soft".into(),"Joyfu".into(),"Powerful".into()];
        let pitch=vec!["Soft".into(),"PitchOnly".into()];
        let acoustic=vec!["Powerful".into(),"Soft".into()];
        let map=mode_support(&public,&pitch,&acoustic,VoiceFamily::Sv2);
        assert_eq!(map["Soft"],[true,true,true]);
        assert_eq!(map["Joyfu"],[false,false,false]);
        assert_eq!(map["Powerful"],[false,true,true]);
        assert_eq!(map["PitchOnly"],[true,false,false]);
        let dds=mode_support(&public,&pitch,&acoustic,VoiceFamily::Sv2Compatible);
        assert_eq!(dds["Soft"],[false,true,false]);
    }
    #[test]
    fn acoustic_basis_order_wins_over_display_order(){
        let tree=fixture(true,&["Powerful","Soft"]);
        let catalogue=vec!["Soft".into(),"Powerful".into()];
        assert_eq!(model_acoustic_style_names(&tree,&catalogue).unwrap(),["Powerful","Soft"]);
        assert_eq!(model_acoustic_style_names(&tree,&[]).unwrap(),["Powerful","Soft"]);
    }
    #[test]
    fn legacy_dds_node_names_override_public_order(){
        let public=vec!["Soft".into(),"Powerful".into()];
        assert_eq!(model_acoustic_style_names(&fixture(false,&["Powerful","Soft"]),&public).unwrap(),["Powerful","Soft"]);
        assert_eq!(model_acoustic_style_names(&fixture(false,&["Powerful","Soft"]),&[]).unwrap(),["Powerful","Soft"]);
        assert!(model_acoustic_style_names(&fixture(false,&["Soft"]),&public).unwrap().is_empty());
        assert!(model_acoustic_style_names(&fixture(false,&["Soft","Soft"]),&public).unwrap().is_empty());
    }
    #[test]
    fn malformed_named_and_incompatible_unnamed_bases_are_rejected(){
        assert!(model_acoustic_style_names(&fixture(true,&["Soft"]),&["Soft".into(),"Powerful".into()]).is_err());
        assert!(model_acoustic_style_names(&fixture(true,&["Soft","Soft"]),&[]).is_err());
        let legacy=fixture(false,&[]);
        assert!(model_acoustic_style_names(&legacy,&[]).unwrap().is_empty());
        assert!(model_acoustic_style_names(&legacy,&["Soft".into()]).unwrap().is_empty());
        assert_eq!(model_acoustic_style_names(&legacy,&["Soft".into(),"Powerful".into()]).unwrap(),["Soft","Powerful"]);
    }
}
