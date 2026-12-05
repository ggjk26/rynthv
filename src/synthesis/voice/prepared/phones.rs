// Cache the model's immutable language-table ownership, inspired by
// aosumi-rena/rynthv (MIT, copyright 2026 rynthv).
use super::{PreparedModule, PreparedTree};
use crate::synthesis::voice::{PhoneSet, ResolvedPhone, Result, VoiceError};

pub(super) struct PhoneTables {
    languages: Vec<usize>,
    unified: usize,
}

impl PreparedTree {
    fn phone_tables(&self)->Result<&PhoneTables>{
        self.phone_tables.get_or_init(||{
            let mut languages=Vec::new();
            let mut unified=None;
            for (index,node) in self.nodes.iter().enumerate(){
                if let PreparedModule::PhoneSet(table)=&node.module {
                    if table.name=="multiphone"{
                        if unified.replace(index).is_some(){
                            return Err(VoiceError::new("Model has multiple unified phone tables; routing is unresolved"));
                        }
                    }else{languages.push(index);}
                }
            }
            Ok(PhoneTables{languages,unified:unified.ok_or_else(||VoiceError::new("Model has no unified phone table"))?})
        }).as_ref().map_err(Clone::clone)
    }
    fn phone_set(&self,index:usize)->&PhoneSet{
        let PreparedModule::PhoneSet(table)=&self.nodes[index].module else{unreachable!("validated table index")};
        table
    }
    /// Preserve the original language order, default-table and silence fallback
    /// semantics; cache only ownership, not caller-controlled phone strings.
    pub fn resolve_phone(&self,language:&str,token:&str)->Result<ResolvedPhone<'_>>{
        let tables=self.phone_tables()?;
        let selected=tables.languages.iter().enumerate().find_map(|(index,&node)|{
            let table=self.phone_set(node);
            (!language.is_empty()&&table.name.contains(language)).then_some((index,table))
        });
        super::super::phones::resolve_selected(selected,self.phone_set(tables.unified),token)
    }
}

#[cfg(test)]
mod tests{
    use crate::synthesis::voice::test_sustain_phone_tree;
    #[test]
    fn repeated_resolution_preserves_class_and_unknown_fallback(){
        let tree=test_sustain_phone_tree().unwrap();
        for _ in 0..2{
            let phone=tree.resolve_phone("japanese","a").unwrap();
            assert_eq!(phone.source_class,Some("vowel"));
            assert_eq!(phone.unified_symbol,"a");
            assert!(!phone.used_silence_fallback);
            let missing=tree.resolve_phone("japanese","unknown").unwrap();
            assert_eq!(missing.unified_symbol,"sil");
            assert!(missing.used_silence_fallback);
        }
    }
}
