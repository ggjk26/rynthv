//! Explicit member metadata and model-owned conditioning.
//! Adapted from aosumi-rena/rynthv (MIT, copyright 2026 rynthv).
use serde::Serialize;
use super::{PreparedTree, Result, TensorStorage, VoiceError};
use crate::synthesis::stages::f0::style::{StyleBasis,STYLE_TYPE};

const LIST_TYPE:[u8;16]=[
    0x48,0xe2,0xd2,0x83,0xee,0xc6,0x08,0x1c,0xb5,0x6f,0x7f,0xb7,0x9b,0x51,0xb9,0xc3,
];
#[derive(Clone,Debug,PartialEq,Serialize)]
pub struct Speaker {
    pub id:usize,
    pub name:String,
    pub part:String,
    pub gain_db:f32,
}
impl Speaker{
    pub(super) fn parse(text:&str)->Result<Vec<Self>>{
        if text.len()>256*1024{return Err(invalid("catalogue byte limit"));}
        let mut speakers=Vec::new();
        for entry in text.split(','){
            if speakers.len()>=256{return Err(invalid("member count limit"));}
            let mut fields=entry.split(':');
            let name=fields.next().filter(|s|!s.trim().is_empty()&&s.len()<=4096)
                .ok_or_else(||invalid("missing member name"))?;
            let (mut id,mut part,mut gain)=(None,None,None);
            for field in fields{
                let (key,value)=field.split_once('=').ok_or_else(||invalid("member field"))?;
                match key{
                    "id" if id.is_none()=>id=Some(value.parse::<usize>().map_err(|_|invalid("member ID"))?),
                    "part" if part.is_none()&&!value.trim().is_empty()&&value.len()<=4096=>part=Some(value.to_owned()),
                    "gain" if gain.is_none()=>gain=Some(value.parse::<f32>().map_err(|_|invalid("gain"))?),
                    _=>return Err(invalid("unknown or duplicate member field")),
                }
            }
            let gain_db=gain.ok_or_else(||invalid("missing gain"))?;
            let linear=10.0_f32.powf(gain_db/20.0);
            if id!=Some(speakers.len())||!gain_db.is_finite()||!linear.is_finite()||linear<=0.0{
                return Err(invalid("member ID order or gain"));
            }
            speakers.push(Self{id:speakers.len(),name:name.to_owned(),part:part.ok_or_else(||invalid("missing part"))?,gain_db});
        }
        Ok(speakers)
    }
    pub fn linear_gain(&self)->f32{10.0_f32.powf(self.gain_db/20.0)}
}

/// A member must select a matrix row, never a guessed vector or another row.
/// Single-voice stages keep the original vector contract.
pub(crate) fn vector(tree:&PreparedTree,node:usize,speaker:Option<usize>)->Result<&[f32]>{
    let row=match (tree.tensor(node)?,speaker){
        (TensorStorage::FloatVector{values},None)=>values.as_ref(),
        (TensorStorage::FloatMatrix{rows,columns,values,..},Some(index)) if index<*rows=>
            &values[index*columns..(index+1)*columns],
        _=>return Err(invalid("conditioning storage does not match member selection")),
    };
    if speaker.is_some()&&(row.is_empty()||row.iter().any(|v|!v.is_finite())){
        return Err(invalid("empty or nonfinite member conditioning"));
    }
    Ok(row)
}
pub(crate) fn style(tree:&PreparedTree,node:usize,speaker:Option<usize>)->Result<usize>{
    let module=tree.node(node)?;
    match speaker{
        // Keep legacy unnamed acoustic bases working.
        None=>Ok(node),
        Some(id) if module.type_id==LIST_TYPE=>{
            let child=*module.children.get(id).ok_or_else(||invalid("missing member style basis"))?;
            if tree.node(child)?.type_id!=STYLE_TYPE{return Err(invalid("member basis type"));}
            Ok(child)
        }
        _=>Err(invalid("member vocal-mode ownership")),
    }
}

#[derive(Clone,Debug,Serialize)]
pub struct MemberVocalModes{
    pub speaker_id:usize,
    pub public_names:Vec<String>,
    pub pitch_names:Vec<String>,
    pub acoustic_names:Vec<String>,
}
/// Verify exact catalogue cardinality across both models before exposing
/// independent mode names. No implicit first-speaker selection.
pub(crate) fn catalogue(pitch:&PreparedTree,acoustic:&PreparedTree,speakers:&[Speaker],public:&[String])->Result<Vec<MemberVocalModes>>{
    if speakers.is_empty(){return Ok(Vec::new());}
    fn validate(tree:&PreparedTree,count:usize,identity_slots:&[usize])->Result<usize>{
        let root=tree.node(tree.root_index())?;
        let book=*root.children.get(1).ok_or_else(||invalid("missing style slot"))?;
        let node=tree.node(book)?;
        if node.type_id!=LIST_TYPE||node.children.len()!=count{return Err(invalid("style list cardinality"));}
        for &slot in identity_slots{
            let id=*root.children.get(slot).ok_or_else(||invalid("missing identity slot"))?;
            match tree.tensor(id)?{
                TensorStorage::FloatMatrix{rows,columns,..} if *rows==count&&*columns>0=>{},
                _=>return Err(invalid("identity matrix cardinality")),
            }
        }
        Ok(book)
    }
    let p=validate(pitch,speakers.len(),&[2])?;
    let a=validate(acoustic,speakers.len(),&[4,5])?;
    let mut result=Vec::with_capacity(speakers.len());
    for (id,member) in speakers.iter().enumerate(){
        if member.id!=id{return Err(invalid("noncontiguous member IDs"));}
        let pitch_names=StyleBasis::prepare(pitch,style(pitch,p,Some(id))?)?.names;
        let acoustic_names=StyleBasis::prepare(acoustic,style(acoustic,a,Some(id))?)?.names;
        let public_names=public.iter().filter(|n|pitch_names.contains(n)||acoustic_names.contains(n)).cloned().collect();
        result.push(MemberVocalModes{speaker_id:id,public_names,pitch_names,acoustic_names});
    }
    Ok(result)
}
fn invalid(reason:&str)->VoiceError{VoiceError::new(format!("Invalid speaker configuration: {reason}"))}

#[cfg(test)]
mod tests{
    use super::*;
    use crate::synthesis::voice::embedded::Record;
    #[test]
    fn strict_member_metadata(){
        let list=Speaker::parse("Lead:id=0:part=S:gain=-6,Alto:part=A:gain=0:id=1").unwrap();
        assert_eq!(list[1].id,1);assert_eq!(list[1].part,"A");
        assert!((list[0].linear_gain()-0.5011872).abs()<1e-6);
        for text in ["","A:id=1:part=S:gain=0","A:id=0:part=S:gain=NaN",
            "A:id=0:part=S:gain=10000","A:id=0:id=0:part=S:gain=0",
            "A:id=0:gain=0","A:id=0:part=S:gain=0,B:id=0:part=A:gain=0"]{
            assert!(Speaker::parse(text).is_err(),"{text}");
        }
    }
    fn record(id:[u8;16],payload:Vec<u8>,children:Vec<usize>)->Record{
        let mut bytes=id.to_vec();bytes.extend(payload);Record{bytes,children}
    }
    fn tensor_vector(values:&[f32])->Record{
        let mut payload=(values.len() as u32).to_le_bytes().to_vec();
        for x in values{payload.extend(x.to_le_bytes());}
        record([0x19,0xd7,0x8b,0x4c,0x9d,0x82,0x95,0xbe,0x5d,0x83,0x3b,0x1e,0x99,0x97,0x82,0x44],payload,vec![])
    }
    fn member_tree(acoustic:bool,names:[&str;2])->PreparedTree{
        let mut records=vec![tensor_vector(&[0.,1.]),tensor_vector(&[1.,2.]),tensor_vector(&[0.])];
        for name in names{
            let vectors=records.len();
            records.push(record(LIST_TYPE,vec![],vec![0,1]));
            let mut label=1u32.to_le_bytes().to_vec();
            label.extend((name.len() as u32).to_le_bytes());label.extend(name.as_bytes());
            records.push(record(STYLE_TYPE,label,vec![vectors,2]));
        }
        records.push(record(LIST_TYPE,vec![],vec![4,6]));
        let mut data=2u32.to_le_bytes().to_vec();data.extend(2u32.to_le_bytes());
        for x in [1.0f32,2.0,3.0,4.0]{data.extend(x.to_le_bytes());}
        records.push(record([0x16,0xff,0x49,0x6e,0xfa,0x84,0x6a,0x4f,0xd8,0xf6,0xcb,0xce,0x85,0x85,0x6b,0x3d],data,vec![]));
        records.push(record([0;16],vec![],if acoustic{vec![0,7,0,0,8,8]}else{vec![0,7,8]}));
        PreparedTree::prepare_embedded_records(records.into()).unwrap()
    }
    #[test]
    fn public_mode_intersection_respects_each_member_and_stage(){
        let p=member_tree(false,["Soft","Powerful"]);
        let a=member_tree(true,["Breathy","Soft"]);
        let speakers=Speaker::parse("A:id=0:part=S:gain=0,B:id=1:part=A:gain=-3").unwrap();
        let public=vec!["Soft".into(),"Powerful".into(),"Breathy".into(),"Unavailable".into()];
        let modes=catalogue(&p,&a,&speakers,&public).unwrap();
        assert_eq!(modes[0].public_names,["Soft","Breathy"]);
        assert_eq!(modes[0].pitch_names,["Soft"]);
        assert_eq!(modes[1].public_names,["Soft","Powerful"]);
        assert_eq!(modes[1].acoustic_names,["Soft"]);
        assert!(catalogue(&p,&a,&speakers[..1],&public).is_err());
    }
    #[test]
    fn exact_member_rows_and_owned_styles(){
        let mut data=2u32.to_le_bytes().to_vec();data.extend(2u32.to_le_bytes());
        for x in [1.0f32,2.0,3.0,4.0]{data.extend(x.to_le_bytes());}
        let tree=PreparedTree::prepare_embedded_records(vec![
            record([0x16,0xff,0x49,0x6e,0xfa,0x84,0x6a,0x4f,0xd8,0xf6,0xcb,0xce,0x85,0x85,0x6b,0x3d],data,vec![]),
            record(STYLE_TYPE,0u32.to_le_bytes().to_vec(),vec![]),
            record(STYLE_TYPE,0u32.to_le_bytes().to_vec(),vec![]),
            record(LIST_TYPE,vec![],vec![1,2]),
            record([0;16],vec![],vec![0,3]),
        ].into()).unwrap();
        assert_eq!(vector(&tree,0,Some(0)).unwrap(),[1.,2.]);
        assert_eq!(vector(&tree,0,Some(1)).unwrap(),[3.,4.]);
        assert!(vector(&tree,0,None).is_err());assert!(vector(&tree,0,Some(2)).is_err());
        assert_eq!(style(&tree,3,Some(1)).unwrap(),2);
        assert!(style(&tree,3,Some(2)).is_err());assert!(style(&tree,1,Some(0)).is_err());
    }
}
