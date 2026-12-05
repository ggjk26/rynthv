//! Model-declared phonetic descriptors. Format and basis adapted from
//! aosumi-rena/rynthv (MIT, copyright 2026 rynthv).
//! This reader is diagnostic until the matching neural frontend is integrated.
use super::{Result,VoiceError,array,range,u32_at};
use std::collections::{BTreeMap,BTreeSet};

pub const PHONETIC_MAP_TYPE_ID:[u8;16]=[
    0x1a,0xd8,0xac,0x33,0x42,0xf3,0x0a,0xed,0x5b,0x30,0xff,0x9b,0xa9,0xf0,0x78,0x21,
];
const FIELDS:[&str;16]=[
    "system_category","voicing","obstruent","rhoticity","nasality","v_height","v_front",
    "rounding","c_stricture","c_place","c2_place","aspiration","tenseness",
    "v2_height","v2_front","v2_rounding",
];
const MAX_BYTES:usize=4*1024*1024;

pub struct PhoneticMap{
    pub languages:Vec<String>,
    entries:BTreeMap<String,[f32;16]>,
}
impl PhoneticMap{
    pub fn parse(bytes:&[u8])->Result<Self>{
        if bytes.len()>MAX_BYTES||array::<16>(bytes,0)?!=PHONETIC_MAP_TYPE_ID{
            return Err(invalid("resource identity or byte limit"));
        }
        let mut r=Reader{bytes,offset:16};
        let languages=r.strings()?;
        let fields=r.strings()?;
        if languages.is_empty()||languages.iter().any(|s|s.is_empty())
            ||languages.iter().collect::<BTreeSet<_>>().len()!=languages.len()
            ||fields.len()!=FIELDS.len(){return Err(invalid("schema dimensions"));}
        let indices=FIELDS.iter().map(|name|fields.iter().position(|f|f==name)
            .ok_or_else(||invalid("missing schema field"))).collect::<Result<Vec<_>>>()?;
        let mut enums=BTreeSet::new();
        for _ in 0..r.count(8)?{
            let name=r.string()?;
            if name.is_empty()||!enums.insert(name){return Err(invalid("duplicate enumeration"));}
            let mut labels=BTreeSet::new();
            for _ in 0..r.count(8)?{
                let label=r.string()?;
                let value=r.scalar()?;
                if label.is_empty()||!value.is_finite()||!labels.insert(label){
                    return Err(invalid("invalid enumeration value"));
                }
            }
        }
        if r.word()?!=1000{return Err(invalid("unknown descriptor quantization"));}
        let count=r.count(4+16*4)?;
        let mut entries=BTreeMap::new();
        for _ in 0..count{
            let key=r.string()?;
            let mut stored=[0.0;16];
            for value in &mut stored{*value=r.scalar()?;}
            let row=std::array::from_fn(|i|stored[indices[i]]);
            // NaN is the original format's missing descriptor sentinel.
            // Infinity is never a meaningful phone feature.
            if row.iter().any(|v|v.is_infinite()){return Err(invalid("infinite descriptor"));}
            encode_row(&row)?;
            if !key.contains('*')||entries.insert(key,row).is_some(){return Err(invalid("duplicate or malformed phone key"));}
        }
        if r.offset!=bytes.len()||entries.is_empty(){return Err(invalid("trailing or missing entries"));}
        Ok(Self{languages,entries})
    }
    pub fn len(&self)->usize{self.entries.len()}
    pub fn is_empty(&self)->bool{self.entries.is_empty()}
    /// Exact model phone symbol; language-specific row wins over common row.
    /// This does not invent aliases or substitute an unrelated phoneme.
    pub fn encode(&self,language:&str,token:&str)->Result<[f32;73]>{
        if !self.languages.iter().any(|s|s==language){return Err(invalid("unknown language"));}
        let key=format!("{token}*{language}");
        let common=format!("{token}*");
        let row=self.entries.get(&key).or_else(||self.entries.get(&common))
            .ok_or_else(||invalid("unknown phone"))?;
        encode_row(row)
    }
}
fn encode_row(d:&[f32;16])->Result<[f32;73]>{
    let mut row=[0.0;73];
    for (out,i) in row[..8].iter_mut().zip([1,2,3,4,7,11,12,15]){
        *out=if d[i].is_finite(){d[i]}else{0.0};
    }
    for (out,i) in row[8..24].chunks_exact_mut(4).zip([5,6,13,14]){
        if d[i].is_nan(){continue;}
        let h=d[i]*0.5;
        let phases=[h+0.5,(h+1.0f32/3.0)+0.5,(h+2.0f32/3.0)+0.5,(h+1.0)+0.5];
        for (v,p) in out.iter_mut().zip(phases){*v=(p*std::f32::consts::PI).cos();}
        let mut squares=0.0f32;
        for v in out.iter(){squares+=v*v;}
        if !squares.is_finite()||squares<=0.0{return Err(invalid("invalid continuous descriptor basis"));}
        let scale=1.0/squares.sqrt();
        for v in out{*v*=scale;}
    }
    for (i,offset,width) in [(0,24,10),(8,34,11),(9,45,14),(10,59,14)]{
        let v=if d[i].is_nan(){0.0}else{d[i]};
        if !v.is_finite()||v.fract()!=0.0||v<0.0||v>=width as f32{
            return Err(invalid("categorical descriptor out of range"));
        }
        row[offset+v as usize]=1.0;
    }
    Ok(row)
}
fn invalid(reason:&str)->VoiceError{VoiceError::new(format!("Invalid phonetic descriptor map: {reason}"))}
struct Reader<'a>{bytes:&'a[u8],offset:usize}
impl Reader<'_>{
    fn word(&mut self)->Result<u32>{let v=u32_at(self.bytes,self.offset)?;self.offset+=4;Ok(v)}
    fn count(&mut self,minimum:usize)->Result<usize>{
        let n=self.word()? as usize;
        if n>self.bytes.len().saturating_sub(self.offset)/minimum||n>65536{return Err(invalid("entry count"));}
        Ok(n)
    }
    fn string(&mut self)->Result<String>{
        let n=self.word()? as usize;
        if n>4096{return Err(invalid("string length"));}
        let bounds=range(self.offset,n,self.bytes.len())?;
        let s=std::str::from_utf8(&self.bytes[bounds.clone()]).map_err(|_|invalid("UTF-8"))?;
        self.offset=bounds.end;
        Ok(s.to_owned())
    }
    fn strings(&mut self)->Result<Vec<String>>{let n=self.count(4)?;(0..n).map(|_|self.string()).collect()}
    fn scalar(&mut self)->Result<f32>{Ok(f32::from_bits(self.word()?))}
}

#[cfg(test)]
mod tests{
    use super::*;
    fn string(out:&mut Vec<u8>,s:&str){out.extend((s.len() as u32).to_le_bytes());out.extend(s.as_bytes());}
    fn strings(out:&mut Vec<u8>,ss:&[&str]){out.extend((ss.len() as u32).to_le_bytes());for s in ss{string(out,s);}}
    fn fixture()->Vec<u8>{
        let mut out=PHONETIC_MAP_TYPE_ID.to_vec();
        strings(&mut out,&["english","japanese"]);
        // Fields are deliberately reversed: names, not file order, own the axes.
        let mut fields=FIELDS;fields.reverse();strings(&mut out,&fields);
        out.extend(0u32.to_le_bytes());out.extend(1000u32.to_le_bytes());out.extend(2u32.to_le_bytes());
        for (key,voicing) in [("a*",0.5f32),("a*japanese",1.0)]{
            string(&mut out,key);
            let mut row=[0.0f32;16];row[1]=voicing;row[5]=f32::NAN;row[8]=2.0;
            for v in row.iter().rev(){out.extend(v.to_le_bytes());}
        }
        out
    }
    #[test]
    fn descriptor_projection_runs_real_affine_and_language_embedding(){
        use crate::synthesis::{
            inference::{affine::AFFINE_TYPE_ID,ops::{embedding::EMBEDDING_TYPE_ID,range_normalizer::RANGE_NORMALIZER_TYPE_ID}},
            stages::f0::{TimedPhone,features::phonetic_projection::{PhoneticProjection,PHONETIC_FEATURE_TYPE_ID,PHONETIC_NOTE_FRONTEND_TYPE_ID}},
            voice::{PreparedTree,embedded::Record},
        };
        fn node(id:[u8;16],children:Vec<usize>,payload:Vec<u8>)->Record{
            let mut bytes=id.to_vec();bytes.extend(payload);Record{bytes,children}
        }
        fn vector(values:&[f32])->Record{
            let mut payload=(values.len() as u32).to_le_bytes().to_vec();
            for value in values{payload.extend(value.to_le_bytes());}
            node([0x19,0xd7,0x8b,0x4c,0x9d,0x82,0x95,0xbe,0x5d,0x83,0x3b,0x1e,0x99,0x97,0x82,0x44],vec![],payload)
        }
        fn matrix(rows:u32,columns:u32,values:&[f32])->Record{
            let mut payload=rows.to_le_bytes().to_vec();payload.extend(columns.to_le_bytes());
            for value in values{payload.extend(value.to_le_bytes());}
            node([0x16,0xff,0x49,0x6e,0xfa,0x84,0x6a,0x4f,0xd8,0xf6,0xcb,0xce,0x85,0x85,0x6b,0x3d],vec![],payload)
        }
        let mut weights=[0.0;73];weights[0]=2.0;
        let words=[0u16,0,1,1,1,1,1,1].into_iter().flat_map(u16::to_le_bytes).collect();
        let records=vec![
            Record{bytes:fixture(),children:vec![]},
            vector(&[0.0]),vector(&[1.0]),vector(&[-1.0,1.0]),
            node(RANGE_NORMALIZER_TYPE_ID,vec![1,2,3],vec![]),
            node(PHONETIC_NOTE_FRONTEND_TYPE_ID,vec![0,4,4],vec![]),
            matrix(1,73,&weights),node(AFFINE_TYPE_ID,vec![6],vec![]),
            matrix(1,2,&[10.0,20.0]),node(EMBEDDING_TYPE_ID,vec![8],vec![]),
            node([0;16],vec![],vec![]),
            node(PHONETIC_FEATURE_TYPE_ID,vec![7,9,10,10,10,10,10,10,10,10],words),
            node([0;16],vec![5,11],vec![]),
        ];
        let tree=PreparedTree::prepare_embedded_records(records.into()).unwrap();
        let p=PhoneticProjection::prepare(&tree,11).unwrap();
        let phone=|lang:&str,token:&str|TimedPhone{note_index:0,language:lang.into(),token:token.into(),frames:4};
        let result=p.encode(&[phone("english","a"),phone("japanese-romaji","a")]).unwrap();
        assert_eq!(result.phone_embeddings.values,[1.0,2.0]);
        assert_eq!(result.language_embeddings.values,[10.0,20.0]);
        assert_eq!(result.vowels,[true,true]);
        assert!(p.encode(&[phone("english","unknown")]).is_err());
        assert!(PhoneticProjection::prepare(&tree,10).is_err());

        // Build a complete, small descriptor feature program. This exercises
        // the production context and frame paths rather than only the affine.
        use crate::synthesis::{
            inference::{convolution::CONVOLUTION_TYPE_ID,ops::{MODULE_LIST_TYPE_ID,conditional::CONDITIONAL_TYPE_ID,gated::GATED_TYPE_ID,rms_normalization::RMS_NORM_TYPE_ID}},
            stages::f0::{features::{FeatureNetwork,FrameFeatureInputs},frontend::NoteFrontend},
        };
        fn push(records:&mut Vec<Record>,record:Record)->usize{
            let index=records.len();records.push(record);index
        }
        let mut config=0.005f64.to_le_bytes().to_vec();
        config.extend([5u16,5,0].into_iter().flat_map(u16::to_le_bytes));
        let mut records=vec![
            Record{bytes:fixture(),children:vec![]},
            vector(&[0.0;5]),vector(&[1.0;5]),vector(&[-1.0,1.0]),
            node(RANGE_NORMALIZER_TYPE_ID,vec![1,2,3],vec![]),
            node(PHONETIC_NOTE_FRONTEND_TYPE_ID,vec![0,4,4],config),
            matrix(1,73,&weights),node(AFFINE_TYPE_ID,vec![6],vec![]),
            matrix(1,2,&[10.0,20.0]),node(EMBEDDING_TYPE_ID,vec![8],vec![]),
        ];
        let empty=push(&mut records,node([0xd8, 0x9e, 0x1b, 0x8a, 0x6c, 0x01, 0xd9, 0x3d, 0x18, 0xa8, 0xd1, 0xa7, 0x40, 0x1e, 0x1c, 0x0e,],vec![],vec![]));
        let note_weights=push(&mut records,matrix(2,5,&[1.0,0.0,0.0,0.0,0.0,0.0,1.0,0.0,0.0,0.0]));
        let note=push(&mut records,node(AFFINE_TYPE_ID,vec![note_weights],vec![]));
        let phone_weights=push(&mut records,matrix(2,4,&[1.0,0.0,0.0,0.0,0.0,1.0,0.0,0.0]));
        let phone_node=push(&mut records,node(AFFINE_TYPE_ID,vec![phone_weights],vec![]));
        let gain=push(&mut records,vector(&[1.0,1.0]));
        let mut rms_config=1e-5f32.to_le_bytes().to_vec();rms_config.extend([1,1,2,0]);
        let rms=push(&mut records,node(RMS_NORM_TYPE_ID,vec![gain],rms_config));
        let zero_weights=push(&mut records,matrix(2,2,&[0.0;4]));
        let zero=push(&mut records,node(AFFINE_TYPE_ID,vec![zero_weights],vec![]));
        let mut attention_config=[4u32,2,1,0,0.0f32.to_bits()].into_iter().flat_map(u32::to_le_bytes).collect::<Vec<_>>();
        attention_config.push(0);
        let attention=push(&mut records,node([0x06,0x29,0xd0,0x1b,0xcd,0xd4,0x69,0x27,0xef,0xd5,0xaa,0x5c,0xa4,0x4f,0xb0,0xe8],vec![zero;4],attention_config));
        let gate_weights=push(&mut records,matrix(4,2,&[0.0;8]));
        let gate_affine=push(&mut records,node(AFFINE_TYPE_ID,vec![gate_weights],vec![]));
        let block=push(&mut records,node([0x29,0x69,0x10,0x9f,0xad,0x72,0x32,0x5a,0xb4,0x5a,0x8f,0xaa,0xbf,0x43,0x8e,0x28],vec![rms,attention,rms,gate_affine,zero],vec![]));
        let blocks=push(&mut records,node(MODULE_LIST_TYPE_ID,vec![block],vec![]));
        let stack=push(&mut records,node([0xd5,0xa3,0xdd,0xb9,0xca,0x3d,0x23,0x47,0x05,0x33,0x32,0x80,0xab,0x05,0xcb,0xb4],vec![blocks],vec![]));
        let conv_config=||[1u32,1,0,1,1].into_iter().flat_map(u32::to_le_bytes).collect();
        let mut frame_weights=[0.0;22];frame_weights[0]=1.0;
        let frame_weights=push(&mut records,matrix(2,11,&frame_weights));
        let conv=push(&mut records,node(CONVOLUTION_TYPE_ID,vec![frame_weights],conv_config()));
        let gate=push(&mut records,node(GATED_TYPE_ID,vec![conv],[11u32,1,0].into_iter().flat_map(u32::to_le_bytes).collect()));
        let skip_weights=push(&mut records,matrix(3,1,&[1.0,2.0,3.0]));
        let skip=push(&mut records,node(CONVOLUTION_TYPE_ID,vec![skip_weights],conv_config()));
        let residual_weights=push(&mut records,matrix(1,11,&[0.0;11]));
        let residual=push(&mut records,node(CONVOLUTION_TYPE_ID,vec![residual_weights],conv_config()));
        let gates=push(&mut records,node(MODULE_LIST_TYPE_ID,vec![gate],vec![]));
        let skips=push(&mut records,node(MODULE_LIST_TYPE_ID,vec![skip],vec![]));
        let residuals=push(&mut records,node(MODULE_LIST_TYPE_ID,vec![residual],vec![]));
        let head=push(&mut records,node(CONDITIONAL_TYPE_ID,vec![gates,skips,residuals],[11u32,3,0].into_iter().flat_map(u32::to_le_bytes).collect()));
        let feature=push(&mut records,node(PHONETIC_FEATURE_TYPE_ID,vec![7,9,note,empty,phone_node,stack,stack,empty,empty,head],[0u16,0,1,1,2,3,1,2].into_iter().flat_map(u16::to_le_bytes).collect()));
        push(&mut records,node([0;16],vec![5,feature],vec![]));
        let tree=PreparedTree::prepare_embedded_records(records.into()).unwrap();
        assert_eq!(NoteFrontend::prepare(&tree,5).unwrap().normalizer_node,4);
        let network=FeatureNetwork::prepare(&tree,feature).unwrap();
        assert!(network.uses_phonetic_descriptors());
        assert_eq!(network.configuration().frame_channels,3);
        assert_eq!(network.configuration().phone_channels,2);
        let notes=[1.0,0.5,0.0,0.0,0.0];
        let phones=[phone("english","a"),phone("japanese","a")];
        let encoded=network.encode_timed(&notes,None,&[0,0],&phones).unwrap();
        encoded.validate(2,2).unwrap();
        assert!(network.encode_timed(&notes,None,&[0,1],&phones).is_err());
        let expanded=network.expand_encoding(&FrameFeatureInputs{notes:&notes,style:None,encoding:&encoded,
            note_durations:&[8],note_positions:&[0,1,2,3,4,5,6,7],phone_durations:&[4,4]},None).unwrap();
        let full=network.project(&expanded).unwrap();
        assert!(full.pointwise.is_none());
        assert_eq!(full.convolutional.len(),24);
        assert!(full.convolutional.iter().any(|v|v.abs()>0.01));
        assert_eq!(network.project_range(&expanded,2..5).unwrap().convolutional,full.convolutional[6..15]);
    }
    #[test]
    fn exact_language_wins_and_common_row_falls_back(){
        let map=PhoneticMap::parse(&fixture()).unwrap();
        assert_eq!(map.len(),2);
        let common=map.encode("english","a").unwrap();
        let local=map.encode("japanese","a").unwrap();
        assert_eq!(common[0],0.5);assert_eq!(local[0],1.0);
        assert_eq!(&common[8..12],&[0.0;4]);
        assert_eq!(common[36],1.0);
        assert!((common[12..16].iter().map(|v|v*v).sum::<f32>()-1.0).abs()<1e-6);
        assert!(map.encode("english","unknown").is_err());
        assert!(map.encode("unknown","a").is_err());
    }
    #[test]
    fn malformed_map_and_invalid_categories_are_rejected(){
        let mut bytes=fixture();bytes.pop();assert!(PhoneticMap::parse(&bytes).is_err());
        let mut bytes=fixture();bytes.push(0);assert!(PhoneticMap::parse(&bytes).is_err());
        let mut row=[0.0;16];row[8]=11.0;assert!(encode_row(&row).is_err());
        row[8]=1.5;assert!(encode_row(&row).is_err());
    }
}
