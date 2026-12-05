//! Named 73-channel descriptor projection for the newer phonetic frontend.
//! Adapted from aosumi-rena/rynthv (MIT, copyright 2026 rynthv).
//! This is a typed neural building block; it does not claim full voice rendering.
use crate::synthesis::{
    inference::{Sequence,ops::embedding::Embedding},
    stages::f0::TimedPhone,
    voice::{PhoneticMap,PreparedModule,PreparedTree,Result,VoiceError},
};
use super::prepare::{prepare_embedding,affine_shape};

pub const PHONETIC_NOTE_FRONTEND_TYPE_ID:[u8;16]=[
    0xae,0xc1,0xef,0x93,0xaa,0xe8,0x3a,0xb6,
    0x8f,0x0b,0xd7,0x2e,0xbe,0x6d,0x43,0xb1,
];
pub const PHONETIC_FEATURE_TYPE_ID:[u8;16]=[
    0xa1,0xd1,0x0a,0x74,0x1d,0x35,0x42,0x47,
    0x38,0x26,0x6a,0x20,0x0f,0x92,0x44,0x4a,
];

pub struct PhoneticProjection<'a>{
    tree:&'a PreparedTree,
    map:PhoneticMap,
    phone_node:usize,
    phone_width:usize,
    language_embedding:Embedding,
}
pub struct PhoneConditioning{
    pub descriptors:Sequence,
    pub phone_embeddings:Sequence,
    pub language_embeddings:Sequence,
    pub vowels:Vec<bool>,
}
impl<'a> PhoneticProjection<'a>{
    /// Only the explicitly identified frontend and feature module qualify.
    /// No inference from tensor width alone; categorical models stay separate.
    pub fn prepare(tree:&'a PreparedTree,index:usize)->Result<Self>{
        let root=tree.node(tree.root_index())?;
        let frontend=*root.children.first().ok_or_else(||invalid("missing frontend"))?;
        let frontend=tree.node(frontend)?;
        if frontend.type_id!=PHONETIC_NOTE_FRONTEND_TYPE_ID||frontend.children.len()!=3{
            return Err(invalid("unsupported frontend schema"));
        }
        let map=tree.phonetic_map(frontend.children[0])?;
        let node=tree.node(index)?;
        if node.type_id!=PHONETIC_FEATURE_TYPE_ID||node.children.len()!=10{
            return Err(invalid("unsupported feature schema"));
        }
        let payload=tree.payload(index)?;
        if payload.len()!=16{return Err(invalid("expected eight u16 fields"));}
        let words=payload.chunks_exact(2).map(|b|u16::from_le_bytes([b[0],b[1]]) as usize).collect::<Vec<_>>();
        let phone_width=words[2];
        if phone_width==0||words[3]==0||affine_shape(tree,node.children[0])?!=(73,phone_width){
            return Err(invalid("phone projection shape"));
        }
        let language_embedding=prepare_embedding(tree,node.children[1])?;
        if language_embedding.features()!=words[3]||language_embedding.entries()!=map.languages.len(){
            return Err(invalid("language embedding shape or catalogue"));
        }
        // The normalizers and other feature projections belong to the
        // complete stage; this primitive does not execute those programs.
        if !matches!(&tree.node(frontend.children[1])?.module,PreparedModule::RangeNormalizer(_))
            ||!matches!(&tree.node(frontend.children[2])?.module,PreparedModule::RangeNormalizer(_)){
            return Err(invalid("frontend normalizer types"));
        }
        Ok(Self{tree,map,phone_node:node.children[0],phone_width,language_embedding})
    }
    fn descriptor(&self,phone:&TimedPhone)->Result<(usize,[f32;73])>{
        let language=crate::model::Language::parse(&phone.language)
            .map(|language|language.id()).unwrap_or(phone.language.as_str());
        let id=self.map.languages.iter().position(|entry|entry==language)
            .ok_or_else(||invalid("language absent from model map"))?;
        Ok((id,self.map.encode(language,&phone.token)?))
    }
    pub(super) fn is_vowel(&self,phone:&TimedPhone)->Result<bool>{
        let (_,row)=self.descriptor(phone)?;
        Ok(row[24]==1.0||row[25]==1.0)
    }
    pub fn encode(&self,phones:&[TimedPhone])->Result<PhoneConditioning>{
        let frames=phones.len();
        let mut descriptors=Sequence::zeros(frames,73)?;
        let mut ids=Vec::new();
        let mut vowels=Vec::new();
        ids.try_reserve_exact(frames).map_err(|_|invalid("language allocation"))?;
        vowels.try_reserve_exact(frames).map_err(|_|invalid("vowel allocation"))?;
        for (phone,row) in phones.iter().zip(descriptors.values.chunks_exact_mut(73)){
            let (id,encoded)=self.descriptor(phone)?;
            vowels.push(encoded[24]==1.0||encoded[25]==1.0);
            row.copy_from_slice(&encoded);
            ids.push(id as f32);
        }
        let phone_embeddings=Sequence::new(frames,self.phone_width,self.tree.execute_node(self.phone_node,&descriptors.values)?)?;
        let mut language_embeddings=Sequence::zeros(frames,self.language_embedding.features())?;
        self.language_embedding.execute(&ids,&mut language_embeddings.values).map_err(|e|VoiceError::new(e.to_string()))?;
        if phone_embeddings.values.iter().chain(&language_embeddings.values).any(|v|!v.is_finite()){
            return Err(invalid("non-finite projected value"));
        }
        Ok(PhoneConditioning{descriptors,phone_embeddings,language_embeddings,vowels})
    }
}
fn invalid(reason:&str)->VoiceError{VoiceError::new(format!("Invalid phonetic projection: {reason}"))}
