//! Per-frontend lexical memoization, inspired by aosumi-rena/rynthv
//! (MIT, copyright 2026 rynthv). Model-dependent alias conversion, timing,
//! manual overrides and contextual pronunciation are deliberately not cached.
use crate::model::Language;
use std::collections::HashMap;

type Reading=Vec<Vec<String>>;
const MAX_ENTRIES:usize=4096;
const MAX_BYTES:usize=2*1024*1024;
const MAX_LYRIC_BYTES:usize=1024;

#[derive(Default)]
pub(super) struct LexicalCache{
    entries:HashMap<(Language,String),Reading>,
    estimated_bytes:usize,
}

impl LexicalCache{
    pub(super) fn get(&self,language:Language,lyric:&str)->Option<Reading>{
        if lyric.len()>MAX_LYRIC_BYTES{return None;}
        self.entries.get(&(language,lyric.into())).cloned()
    }
    pub(super) fn insert(&mut self,language:Language,lyric:&str,reading:&Reading){
        if lyric.len()>MAX_LYRIC_BYTES{return;}
        let cost=lyric.len()+128+reading.len().saturating_mul(32)
            +reading.iter().flatten().map(|phone|phone.len().saturating_add(32)).sum::<usize>();
        if cost>MAX_BYTES{return;}
        let key=(language,lyric.into());
        if self.entries.contains_key(&key){return;}
        if self.entries.len()>=MAX_ENTRIES||self.estimated_bytes.saturating_add(cost)>MAX_BYTES{
            self.entries.clear();
            self.estimated_bytes=0;
        }
        self.estimated_bytes+=cost;
        self.entries.insert(key,reading.clone());
    }
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]
    fn cache_is_language_scoped_and_bounded(){
        let mut cache=LexicalCache::default();
        let reading=vec![vec!["a".to_owned()]];
        cache.insert(Language::Japanese,"a",&reading);
        assert_eq!(cache.get(Language::Japanese,"a"),Some(reading.clone()));
        assert!(cache.get(Language::Mandarin,"a").is_none());
        for i in 0..MAX_ENTRIES*2{cache.insert(Language::Japanese,&i.to_string(),&reading);}
        assert!(cache.entries.len()<=MAX_ENTRIES);
        assert!(cache.estimated_bytes<=MAX_BYTES);
        let big="a".repeat(MAX_LYRIC_BYTES+1);
        cache.insert(Language::Japanese,&big,&reading);
        assert!(cache.get(Language::Japanese,&big).is_none());
    }
}
