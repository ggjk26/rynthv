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
