//! Language-scoped System/legacy alias catalogue.
//! TSV contract adapted from aosumi-rena/rynthv (MIT, copyright 2026 rynthv).
//! The model's own local inventory remains authoritative.
use crate::{model::Language,synthesis::voice::{PreparedTree,Result,VoiceError}};
use std::{collections::{HashMap,HashSet},io::Read,path::Path};

const MAX_BYTES:u64=4*1024*1024;
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub(in crate::synthesis::score) enum Alphabet{Native,Original,System}
impl Alphabet{
    pub(in crate::synthesis::score) fn parse(value:&str)->Option<Self>{
        match value{
            ""=>Some(Self::Native),
            "system"=>Some(Self::System),
            "xsampa"|"arpabet"|"romaji"=>Some(Self::Original),
            _=>None
        }
    }
}
#[derive(Debug)]
pub(super) struct Catalog{
    system:HashMap<(Option<Language>,String),String>,
    original:HashMap<(Option<Language>,String),Vec<String>>,
}
impl Catalog{
    pub(super) fn load(path:&Path)->Result<Self>{
        let file=std::fs::File::open(path).map_err(|e|VoiceError::new(format!("{}: {e}",path.display())))?;
        let mut bytes=Vec::new();
        file.take(MAX_BYTES+1).read_to_end(&mut bytes).map_err(|e|VoiceError::new(e.to_string()))?;
        if bytes.len() as u64>MAX_BYTES{return Err(VoiceError::new("Phoneme catalogue exceeds 4 MiB"));}
        Self::parse(std::str::from_utf8(&bytes).map_err(|_|VoiceError::new("Invalid UTF-8 phoneme catalogue"))?)
    }
    pub(super) fn parse(source:&str)->Result<Self>{
        let mut lines=source.trim_start_matches('\u{feff}').lines();
        let columns=match lines.next(){
            Some("Language\tPhoneme (System)\tPhoneme (XSAMPA)\tSys. Category\tExample")=>5,
            Some("Language\tPhoneme (System)\tPhoneme (XSAMPA)\tSys. Category")=>4,
            _=>return Err(VoiceError::new("Invalid phoneme-table.tsv header"))
        };
        let mut system=HashMap::new();
        let mut original:HashMap<_,Vec<String>>=HashMap::new();
        for (index,line) in lines.enumerate(){
            if index>=32768{return Err(VoiceError::new("Too many phoneme catalogue rows"));}
            if line.trim().is_empty(){continue;}
            let f=line.split('\t').collect::<Vec<_>>();
            let valid=|s:&str|!s.is_empty()&&s.len()<=128&&!s.chars().any(char::is_whitespace);
            if f.len()!=columns||!valid(f[1])||!valid(f[3])||(!f[2].is_empty()&&!valid(f[2])){
                return Err(VoiceError::new(format!("Invalid phoneme catalogue row {}",index+2)));
            }
            let language=if f[0]=="Common"{None}else{
                Some(Language::parse(&f[0].to_ascii_lowercase()).ok_or_else(||VoiceError::new(format!("Unknown catalogue language {}",f[0])))?)
            };
            let legacy=if f[2].is_empty(){f[1]}else{f[2]};
            if system.insert((language,f[1].into()),legacy.into()).is_some(){
                return Err(VoiceError::new(format!("Duplicate System phoneme {}",f[1])));
            }
            original.entry((language,legacy.into())).or_default().push(f[1].into());
        }
        if system.is_empty(){return Err(VoiceError::new("Empty phoneme catalogue"));}
        Ok(Self{system,original})
    }
    fn original(&self,language:Language,token:&str)->Option<&str>{
        self.system.get(&(Some(language),token.into())).or_else(||self.system.get(&(None,token.into()))).map(String::as_str)
    }
    fn systems(&self,language:Language,token:&str)->&[String]{
        self.original.get(&(Some(language),token.into())).or_else(||self.original.get(&(None,token.into()))).map_or(&[],Vec::as_slice)
    }
    pub(super) fn candidates(&self,language:Language,token:&str,alphabet:Alphabet)->Vec<String>{
        match alphabet{
            Alphabet::Native=>vec![token.into()],
            Alphabet::Original=>{
                let mut result=vec![token.into()];
                result.extend(self.systems(language,token).iter().cloned());
                result
            },
            Alphabet::System=>self.original(language,token).map_or_else(Vec::new,|old|vec![token.into(),old.into()]),
        }
    }
}

/// Never accept a foreign unified-table pass-through as a native pronunciation.
pub(in crate::synthesis::score) fn native(tree:&PreparedTree,language:Language,token:&str)->Result<bool>{
    let p=tree.resolve_phone(language.id(),token)?;
    Ok(!p.used_silence_fallback&&(p.selected_phone_set.contains(language.id())&&p.local_stored_index.is_some()
        ||matches!(token,"sil"|"pau"|"br"|"cl"|"vf")))
}

/// Resolve an alias only if its candidate spelling is unambiguous in this
/// actual graph. No revision-number guesses, no first-match reverse mapping.
pub(super) fn choose(tree:&PreparedTree,language:Language,candidates:Vec<String>)->Result<Option<String>>{
    let mut seen=HashSet::new();
    let mut valid=Vec::new();
    for token in candidates{
        if seen.insert(token.clone())&&native(tree,language,&token)?{valid.push(token);}
    }
    Ok(if valid.len()==1{valid.pop()}else{None})
}

#[cfg(test)]
mod tests{
    use super::*;
    const HEADER:&str="Language\tPhoneme (System)\tPhoneme (XSAMPA)\tSys. Category\n";
    #[test]
    fn catalogue_scopes_aliases_and_keeps_reverse_ambiguity(){
        let c=Catalog::parse(&format!("{HEADER}Mandarin\tA\ta\tvowel\nMandarin\tB\ta\tvowel\nJapanese\tA\ti\tvowel\nCommon\tbr\t\tbreath\n")).unwrap();
        assert_eq!(c.candidates(Language::Mandarin,"A",Alphabet::System),["A","a"]);
        assert_eq!(c.candidates(Language::Japanese,"A",Alphabet::System),["A","i"]);
        assert_eq!(c.candidates(Language::Mandarin,"a",Alphabet::Original),["a","A","B"]);
        assert!(c.candidates(Language::English,"A",Alphabet::System).is_empty());
        assert_eq!(c.candidates(Language::English,"br",Alphabet::System),["br","br"]);
        assert!(Catalog::parse(&format!("{HEADER}Japanese\tA\ta\tvowel\nJapanese\tA\ti\tvowel\n")).is_err());
    }
    #[test]
    fn choose_valid_model_local_alias_only(){
        let tree=crate::synthesis::voice::test_sustain_phone_tree().unwrap();
        assert_eq!(choose(&tree,Language::Japanese,vec!["A".into(),"a".into()]).unwrap(),Some("a".into()));
        assert_eq!(choose(&tree,Language::Japanese,vec!["a".into(),"m".into()]).unwrap(),None);
        assert_eq!(choose(&tree,Language::Japanese,vec!["a".into(),"a".into()]).unwrap(),Some("a".into()));
    }
}
