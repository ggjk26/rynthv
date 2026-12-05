//! Optional English syllable allocation; use bundled CMU dictionary, not guessed spellings.
use super::{Label, MidiNote, TimeAxis, median};
use std::{collections::{HashMap,BTreeMap},sync::OnceLock};
use super::expression::Syllable;
use crate::{model::Language,synthesis::score::LyricFrontend};
static LEXICON:OnceLock<HashMap<&'static str,Vec<Vec<&'static str>>>>=OnceLock::new();
fn lexicon()->&'static HashMap<&'static str,Vec<Vec<&'static str>>>{
    LEXICON.get_or_init(||{
        let mut out=HashMap::new();
        for line in include_str!("../score/lyrics/cmudict.dict").lines(){
            let mut fields=line.split_whitespace();
            let Some(word)=fields.next() else{continue};
            if word.starts_with('#')||word.contains('('){continue;}
            let phones:Vec<_>=fields.take_while(|p|!p.starts_with('#')).collect();
            let nuclei:Vec<_>=phones.iter().enumerate().filter_map(|(i,p)|p.as_bytes().last().is_some_and(|b|matches!(*b,b'0'|b'1'|b'2')).then_some(i)).collect();
            if nuclei.is_empty(){continue;}
            let mut starts=vec![0];
            for pair in nuclei.windows(2){starts.push(if pair[1]>pair[0]+1{pair[1]-1}else{pair[1]});}
            starts.push(phones.len());
            out.entry(word).or_insert_with(||starts.windows(2).map(|w|phones[w[0]..w[1]].to_vec()).collect());
        }
        out
    })
}
fn seconds(note:&MidiNote,time:&TimeAxis)->(f64,f64){
    (time.seconds_at(note.onset),time.seconds_at(note.onset+note.duration))
}
fn overlap(a:f64,b:f64,l:&Label)->f64{(b.min(l.end)-a.max(l.start)).max(0.0)}
pub(super) fn single_syllable(word:&str)->Option<String>{
    let normalized=word.trim().to_ascii_lowercase();
    let groups=lexicon().get(normalized.as_str())?;
    (groups.len()==1).then(||literal(&groups[0])[1..].to_owned())
}
fn literal(group:&[&str])->String{
    format!(".{}",group.iter().map(|p|p.trim_end_matches(['0','1','2']).to_ascii_lowercase()).collect::<Vec<_>>().join(" "))
}
fn peak(onsets:&[f32],lo:f64,hi:f64,target:f64,threshold:f32)->Option<f64>{
    let a=(lo.max(0.0)*100.0).ceil() as usize;
    let b=(hi*100.0).floor() as usize;
    if a>b||b>=onsets.len(){return None;}
    let score=|i:usize|onsets[i]-0.8*(i as f64*0.01-target).abs() as f32;
    let i=(a..=b).filter(|&i|onsets[i]>=threshold).max_by(|&a,&b|score(a).total_cmp(&score(b)))?;
    Some(i as f64*0.01)
}
// Only adjust a shared boundary backed by a nearby distinct lyric start.
pub(super) fn snap(notes:&mut [MidiNote],time:&TimeAxis,labels:&[Label],onsets:&[f32],min_ms:u32){
    let min=f64::from(min_ms)/1000.0;
    let mut cursor=0;
    for i in 1..notes.len(){
        let (a,b)=notes.split_at_mut(i);
        let left=&mut a[i-1];let right=&mut b[0];
        let (ls,le)=seconds(left,time);let (rs,re)=seconds(right,time);
        if left.onset+left.duration!=right.onset || right.lyrics.as_deref().is_none_or(|l|l=="-") || left.lyrics.is_none(){continue;}
        while cursor<labels.len() && labels[cursor].end<=rs-0.06{cursor+=1;}
        if !labels[cursor..].iter().take_while(|l|l.start<=rs+0.06).any(|l|right.lyrics.as_deref()==Some(l.text.trim())&&(l.start-rs).abs()<=0.06){continue;}
        let Some(t)=peak(onsets,(rs-0.05).max(ls+min),(rs+0.05).min(re-min),le,0.60) else{continue};
        let tick=time.position_at(t);let end=right.onset+right.duration;
        if tick>left.onset&&tick<end{left.duration=tick-left.onset;right.onset=tick;right.duration=end-tick;}
    }
}
// Never manufacture syllable boundaries from spelling alone. Existing pitch
// transitions and/or a strong energy valley/recovery must support every split.
pub(super) fn distribute(notes:&mut Vec<MidiNote>,time:&TimeAxis,labels:&[Label],frames:&[Option<f32>],onsets:Option<&[f32]>,min_ms:u32)->(usize,usize,BTreeMap<i64,Syllable>){
    distribute_groups(notes,time,labels,frames,onsets,min_ms,|text|{
        if !text.chars().all(|c|c.is_ascii_alphabetic()||c=='\''){return None;}
        let word=text.to_ascii_lowercase();
        let groups=lexicon().get(word.as_str())?;
        Some(groups.iter().map(|g|(literal(g)[1..].to_owned(),None)).collect())
    })
}
pub(super) fn distribute_east_asian(notes:&mut Vec<MidiNote>,time:&TimeAxis,labels:&[Label],frames:&[Option<f32>],onsets:Option<&[f32]>,min_ms:u32,language:Language)->(usize,usize,BTreeMap<i64,Syllable>){
    let id=language.id();
    let Ok(frontend)=LyricFrontend::new(None,id,&[id.to_owned()])else{return (0,0,BTreeMap::new());};
    distribute_groups(notes,time,labels,frames,onsets,min_ms,|text|{
        let han=|c:char|matches!(c,'\u{3400}'..='\u{4dbf}'|'\u{4e00}'..='\u{9fff}'|'\u{f900}'..='\u{faff}'|'\u{20000}'..='\u{323af}');
        let kana=|c:char|matches!(c,'\u{3041}'..='\u{3096}'|'\u{30a1}'..='\u{30fa}'|'ー');
        if text.chars().count()<2||!text.chars().all(|c|han(c)||(language==Language::Japanese&&kana(c))){return None;}
        let groups=frontend.resolve(language,text).ok()?;
        if groups.iter().any(|g|g.is_empty()||g.iter().all(|p|p=="cl"||p=="sil"||p=="pau")){return None;}
        // For Mandarin one Hanzi normally corresponds to one syllable.
        // Keep each character readable while preserving contextual phones
        // (e.g. 音乐, 重庆). Japanese kanji readings have no safe one-to-one
        // character mapping: retain the full word on the first note.
        let chars:Vec<_>=text.chars().collect();
        let display=language==Language::Mandarin&&chars.len()==groups.len();
        Some(groups.into_iter().enumerate().map(|(i,g)|(g.join(" "),display.then(||chars[i].to_string()))).collect())
    })
}
fn distribute_groups(notes:&mut Vec<MidiNote>,time:&TimeAxis,labels:&[Label],frames:&[Option<f32>],onsets:Option<&[f32]>,min_ms:u32,mut resolve:impl FnMut(&str)->Option<Vec<(String,Option<String>)>>)->(usize,usize,BTreeMap<i64,Syllable>){
    let min=f64::from(min_ms)/1000.0;
    let (mut split,mut unresolved)=(0,0);
    let mut metadata=BTreeMap::new();
    let mut cursor=0;
    for label in labels{
        let text=label.text.trim();
        let Some(groups)=resolve(text)else{continue;};
        let n=groups.len();
        if n<2||n>12{continue;}
        while cursor<notes.len()&&seconds(&notes[cursor],time).1<=label.start{cursor+=1;}
        let Some(start)=(cursor..notes.len()).take_while(|&i|seconds(&notes[i],time).0<label.end).find(|&i|notes[i].lyrics.as_deref()==Some(text)&&{
            let (a,b)=seconds(&notes[i],time);overlap(a,b,label)>=(b-a)*0.5
        }) else{unresolved+=1;continue};
        let mut end=start+1;
        while end<notes.len(){
            let (a,b)=seconds(&notes[end],time);
            if notes[end].lyrics.as_deref()!=Some("-")||a-seconds(&notes[end-1],time).1>=crate::synthesis::score::FRAME_SECONDS||overlap(a,b,label)<(b-a)*0.5{break;}
            end+=1;
        }
        let mut local=notes[start..end].to_vec();
        while local.len()<n{
            let Some(onsets)=onsets else{break};
            let mut best:Option<(f32,usize,i64)>=None;
            for k in 1..n{
                let target=label.start+(label.end-label.start)*k as f64/n as f64;
                for (i,note) in local.iter().enumerate(){
                    let (a,b)=seconds(note,time);
                    let Some(t)=peak(onsets,(a+min).max(target-0.12).max(label.start),(b-min).min(target+0.12).min(label.end),target,0.60) else{continue};
                    // Require independent measured voicing on each side
                    // of a newly introduced split; a noise peak alone is
                    // not evidence of another sung syllable.
                    let k=(t*100.0).round() as usize;
                    if k<3||k+3>frames.len()||frames[k-3..k].iter().flatten().count()<2
                        ||frames[k..k+3].iter().flatten().count()<2{continue;}
                    let score=onsets[k]-0.8*(t-target).abs() as f32;
                    if best.is_none_or(|v|score>v.0){best=Some((score,i,time.position_at(t)));}
                }
            }
            let Some((_,i,tick))=best else{break};
            let mut right=local[i].clone();let old_end=right.onset+right.duration;
            if tick<=right.onset||tick>=old_end{break;}
            right.onset=tick;right.duration=old_end-tick;local[i].duration=tick-local[i].onset;
            for note in [&mut local[i],&mut right]{
                let (a,b)=seconds(note,time);
                let x=((a*100.0).round() as usize).min(frames.len());
                let y=((b*100.0).round() as usize).min(frames.len());
                if y>x{if let Some(p)=median(frames[x..y].iter().flatten().copied().collect()){note.pitch=p.round().clamp(0.0,127.0) as i32;}}
            }
            local.insert(i+1,right);
        }
        let m=local.len();
        if m<n||m>128{unresolved+=1;continue;}
        // Dynamic programming chooses ordered note starts, balancing position
        // within the word with observed reattacks. Remaining notes are melisma.
        let mut dp=vec![vec![f64::INFINITY;m];n];
        let mut back=vec![vec![0usize;m];n];
        dp[0][0]=0.0;
        let first=seconds(&local[0],time).0;
        let span=(seconds(&local[m-1],time).1-first).max(0.01);
        for k in 1..n{
            for j in k..=m-(n-k){
                let t=seconds(&local[j],time).0;
                let evidence=onsets.and_then(|a|a.get((t*100.0).round() as usize)).copied().unwrap_or(0.0) as f64;
                let cost=((t-first)/span-k as f64/n as f64).abs()-0.10*evidence;
                for p in k-1..j{
                    let value=dp[k-1][p]+cost;
                    if value<dp[k][j]{dp[k][j]=value;back[k][j]=p;}
                }
            }
        }
        let mut j=(n-1..m).min_by(|&a,&b|dp[n-1][a].total_cmp(&dp[n-1][b])).unwrap();
        let mut starts=vec![0;n];
        for k in (1..n).rev(){starts[k]=j;j=back[k][j];}
        for note in &mut local{note.lyrics=Some("-".into());}
        for (k,&j) in starts.iter().enumerate(){
            let (phones,display)=&groups[k];
            metadata.insert(local[j].onset,Syllable{word:text.to_owned(),phones:phones.clone(),first:k==0,display:display.clone()});
            local[j].lyrics=Some(format!(".{phones}"));
        }
        notes.splice(start..end,local);
        split+=1;cursor=start+m;
    }
    (split,unresolved,metadata)
}
#[cfg(test)]
mod tests{
    use super::*;
    fn note(time:&TimeAxis,a:f64,b:f64,lyric:&str)->MidiNote{
        let onset=time.position_at(a);
        MidiNote{onset,duration:time.position_at(b)-onset,pitch:60,lyrics:Some(lyric.into())}
    }
    #[test]
    fn two_notes_two_syllables(){
        let time=TimeAxis::default();
        let mut notes=vec![note(&time,0.0,0.3,"tonight"),note(&time,0.3,0.6,"-")];
        let labels=[Label{start:0.0,end:0.6,text:"tonight".into()}];
        let (split,unresolved,metadata)=distribute(&mut notes,&time,&labels,&[Some(60.0);60],None,80);assert_eq!((split,unresolved),(1,0));assert!(metadata.values().next().unwrap().first);
        assert!(notes[0].lyrics.as_deref().unwrap().starts_with('.'));
        assert!(notes[1].lyrics.as_deref().unwrap().contains("ay"));
    }
    #[test]
    fn same_pitch_requires_reattack(){
        let time=TimeAxis::default();
        let labels=[Label{start:0.0,end:0.6,text:"tonight".into()}];
        let mut notes=vec![note(&time,0.0,0.6,"tonight")];
        let (s,u,_)=distribute(&mut notes,&time,&labels,&[Some(60.0);60],Some(&[0.0;60]),80);assert_eq!((s,u),(0,1));
        assert_eq!(notes[0].lyrics.as_deref(),Some("tonight"));
        let mut onsets=[0.0;60];onsets[30]=0.9;
        let (s,u,_)=distribute(&mut notes,&time,&labels,&[Some(60.0);60],Some(&onsets),80);assert_eq!((s,u),(1,0));
        assert_eq!(notes.len(),2);
        assert_eq!(notes[0].onset+notes[0].duration,notes[1].onset);
    }
    #[test]
    fn mandarin_word_uses_contextual_phones_and_readable_characters(){
        let time=TimeAxis::default();
        let mut notes=vec![note(&time,0.0,0.3,"音乐"),note(&time,0.3,0.6,"-")];
        let labels=[Label{start:0.0,end:0.6,text:"音乐".into()}];
        let (s,u,m)=distribute_east_asian(&mut notes,&time,&labels,&[Some(60.0);60],None,80,Language::Mandarin);
        assert_eq!((s,u),(1,0));
        assert_eq!(m.values().map(|s|s.display.as_deref()).collect::<Vec<_>>(),vec![Some("音"),Some("乐")]);
        let front=LyricFrontend::new(None,"mandarin",&["mandarin".into()]).unwrap();
        let expected=front.resolve(Language::Mandarin,"yin yue").unwrap();
        assert_eq!(m.values().map(|s|s.phones.clone()).collect::<Vec<_>>(),expected.iter().map(|p|p.join(" ")).collect::<Vec<_>>());
    }
    #[test]
    fn japanese_geminate_and_long_vowel_do_not_create_closure_note(){
        let time=TimeAxis::default();
        let mut notes=vec![note(&time,0.0,0.2,"カッター"),note(&time,0.2,0.4,"-"),note(&time,0.4,0.6,"-")];
        let labels=[Label{start:0.0,end:0.6,text:"カッター".into()}];
        let (s,u,m)=distribute_east_asian(&mut notes,&time,&labels,&[Some(60.0);60],None,80,Language::Japanese);
        assert_eq!((s,u),(1,0));
        assert_eq!(notes.len(),3);
        assert_eq!(m.values().map(|s|s.phones.as_str()).collect::<Vec<_>>(),vec!["k a","cl t a","a"]);
        let mut notes=vec![note(&time,0.0,0.6,"カッター")];
        let (s,u,_)=distribute_east_asian(&mut notes,&time,&labels,&[Some(60.0);60],None,80,Language::Japanese);
        assert_eq!((s,u),(0,1));assert_eq!(notes.len(),1);
    }
    #[test]
    fn noise_only_peak_cannot_split_word(){
        let time=TimeAxis::default();
        let mut notes=vec![note(&time,0.0,0.6,"tonight")];
        let labels=[Label{start:0.0,end:0.6,text:"tonight".into()}];
        let mut f=[Some(60.0);60];f[27..33].fill(None);
        let mut onsets=[0.0;60];onsets[30]=0.95;
        let (s,u,_)=distribute(&mut notes,&time,&labels,&f,Some(&onsets),80);
        assert_eq!((s,u),(0,1));assert_eq!(notes.len(),1);
    }
    #[test]
    fn single_syllable_keeps_melisma(){
        let time=TimeAxis::default();
        let mut notes=vec![note(&time,0.0,0.3,"love"),note(&time,0.3,0.6,"-")];
        let labels=[Label{start:0.0,end:0.6,text:"love".into()}];
        let (s,u,_)=distribute(&mut notes,&time,&labels,&[],None,80);assert_eq!((s,u),(0,0));
        assert_eq!(notes[1].lyrics.as_deref(),Some("-"));
    }
}
