//! Explicit local vocoder candidate preflight, inspired by the
//! vocoder_override implementation of aosumi-rena/rynthv (MIT).
//! This does not change the selected voice or install any resources.
use super::{PreparedTree,Result,VoiceError,nofs::MAX_MODEL_BYTES};
use crate::synthesis::stages::vocoder::VocoderStage;
use sha2::{Digest,Sha256};
use std::{fs::File,io::Read,path::{Path,PathBuf},sync::Arc};

#[derive(Debug,Clone,Copy,PartialEq,Eq)]
struct Contract{
    root:[u8;16],
    sample_rate:u32,
    hop:usize,
    bands:usize,
    positional:bool,
}
fn contract(stage:&VocoderStage<'_>)->Result<Contract>{
    Ok(Contract{
        root:stage.tree.node(stage.tree.root_index())?.type_id,
        sample_rate:stage.condition.sample_rate,
        hop:stage.condition.frame_samples,
        bands:stage.config.bands,
        positional:stage.positional.is_some(),
    })
}
fn compatible(original:Contract,candidate:Contract)->Result<()>{
    if original!=candidate{
        return Err(VoiceError::new("Vocoder override requires identical root, sample clock, band count and positional conditioning"));
    }
    Ok(())
}

/// A validated immutable candidate. Its fingerprint must participate in
/// render/cache identity when a future caller elects to replace a vocoder.
pub struct VocoderCandidate{
    pub path:PathBuf,
    pub sha256:String,
    pub tree:Arc<PreparedTree>,
}
impl VocoderCandidate{
    /// Accept only an explicitly supplied standalone local model graph.
    /// No archive extraction, downloading, automatic substitution or fallback.
    pub fn inspect(path:&Path,original:&PreparedTree)->Result<Self>{
        let path=path.canonicalize()?;
        let original=VocoderStage::prepare(original)?;
        let expected=contract(&original)?;
        let bytes=read_model(&path)?;
        let digest=super::hex(&Sha256::digest(&bytes));
        let tree=Arc::new(PreparedTree::prepare_embedded(&bytes)?);
        let candidate=VocoderStage::prepare(&tree)?;
        compatible(expected,contract(&candidate)?)?;
        candidate.into_stream()?;
        Ok(Self{path,sha256:digest,tree})
    }
}
fn read_model(path:&Path)->Result<Vec<u8>>{
    let file=File::open(path)?;
    let before=file.metadata()?;
    let len=usize::try_from(before.len()).map_err(|_|VoiceError::new("Vocoder file size exceeds address space"))?;
    if !before.is_file()||len==0||len>MAX_MODEL_BYTES{
        return Err(VoiceError::new("Invalid standalone vocoder file size"));
    }
    let mut bytes=Vec::new();
    bytes.try_reserve_exact(len).map_err(|_|VoiceError::new("Vocoder buffer allocation failed"))?;
    (&file).take(len as u64+1).read_to_end(&mut bytes)?;
    let after=file.metadata()?;
    if bytes.len()!=len||before.len()!=after.len()||before.modified()?!=after.modified()?{
        return Err(VoiceError::new("Vocoder file changed during inspection"));
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]
    fn compatibility_rejects_cross_topology_and_clock(){
        let original=Contract{root:[1;16],sample_rate:48000,hop:240,bands:8,positional:true};
        assert!(compatible(original,original).is_ok());
        assert!(compatible(original,Contract{root:[2;16],..original}).is_err());
        assert!(compatible(original,Contract{hop:256,..original}).is_err());
        assert!(compatible(original,Contract{sample_rate:44100,..original}).is_err());
        assert!(compatible(original,Contract{bands:4,..original}).is_err());
        assert!(compatible(original,Contract{positional:false,..original}).is_err());
    }
}
