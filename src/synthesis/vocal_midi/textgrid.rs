//! Read the full-song Praat TextGrid "words"/"phones" interval tiers
//! exported by TiFA/HubertFA in Vocal2Midi. No model code is vendored.
use super::Label;
use std::{io::Read,path::Path};

const LIMIT:u64=16*1024*1024;
const MAX_INTERVALS:usize=100_000;
const EPS:f64=1e-6;

#[derive(Clone,Debug)]
pub(super) struct Interval{pub start:f64,pub end:f64,pub text:String}
#[derive(Clone,Debug)]
pub(super) struct Alignment{pub duration:f64,pub words:Vec<Interval>,pub phones:Vec<Interval>}
impl Alignment{
    pub fn validate_duration(&self,duration:f64)->Result<(),String>{
        if !duration.is_finite()||(self.duration-duration).abs()>0.10{
            return Err(format!("TextGrid duration {:.3}s differs from audio {:.3}s; select the full-song TextGrid, not a chunk",self.duration,duration));
        }
        Ok(())
    }
    pub fn labels(&self)->Vec<Label>{
        self.words.iter().filter(|x|lexical(&x.text)).map(|x|Label{start:x.start,end:x.end,text:x.text.clone()}).collect()
    }
}
pub(super) fn is_textgrid(path:&Path)->bool{
    path.extension().is_some_and(|x|x.to_string_lossy().eq_ignore_ascii_case("textgrid"))
}
fn lexical(s:&str)->bool{
    let s=s.trim();
    !s.is_empty()&&!matches!(s,"SP"|"AP"|"EP"|"GS"|"sil"|"pau"|"br"|"-"|"+"|"ー")
        &&s.chars().any(char::is_alphanumeric)
}
fn quoted(s:&str)->Result<String,String>{
    let s=s.trim();
    let inner=s.strip_prefix('"').and_then(|s|s.strip_suffix('"')).ok_or("Expected a single-line quoted TextGrid value")?;
    let mut out=String::new();
    let mut chars=inner.chars();
    while let Some(c)=chars.next(){
        if c=='"'&&chars.next()!=Some('"'){return Err("Invalid TextGrid quoted value".into());}
        out.push(c);
    }
    if out.len()>4096{return Err("TextGrid mark exceeds 4096 bytes".into());}
    Ok(out)
}
fn number(s:&str)->Result<f64,String>{
    let x=s.trim().parse::<f64>().map_err(|_|"Invalid TextGrid number")?;
    if !x.is_finite()||x<0.0||x>900.1{return Err("TextGrid time outside supported range".into());}
    Ok(x)
}
#[derive(Default)]
struct Tier{
    name:Option<String>,
    class:Option<String>,
    declared:Option<usize>,
    intervals:Vec<Interval>,
}
#[derive(Default)]
struct Pending{start:Option<f64>,end:Option<f64>,text:Option<String>}
fn flush_interval(tier:&mut Tier,pending:&mut Option<Pending>)->Result<(),String>{
    let Some(p)=pending.take()else{return Ok(());};
    // Only parse interval records. Other tiers can be skipped later.
    let start=p.start.ok_or("TextGrid interval missing xmin")?;
    let end=p.end.ok_or("TextGrid interval missing xmax")?;
    let text=p.text.ok_or("TextGrid interval missing text")?;
    if end<=start{return Err("TextGrid interval has nonpositive duration".into());}
    if tier.intervals.last().is_some_and(|x|x.end>start+EPS){return Err("TextGrid intervals overlap or are out of order".into());}
    if tier.intervals.len()>=MAX_INTERVALS{return Err("Too many TextGrid intervals".into());}
    tier.intervals.push(Interval{start,end,text});
    Ok(())
}
fn finish_tier(tier:Tier,words:&mut Option<Vec<Interval>>,phones:&mut Option<Vec<Interval>>)->Result<(),String>{
    let dst=match tier.name.as_deref(){Some("words")=>words,Some("phones")=>phones,_=>return Ok(())};
    if tier.class.as_deref()!=Some("IntervalTier")||tier.declared!=Some(tier.intervals.len())||dst.is_some(){
        return Err("Invalid or duplicate words/phones interval tier".into());
    }
    *dst=Some(tier.intervals);
    Ok(())
}
pub(super) fn parse(text:&str)->Result<Alignment,String>{
    let text=text.trim_start_matches('\u{feff}');
    if !text.lines().take(4).any(|l|l.contains("ooTextFile"))||!text.lines().take(4).any(|l|l.contains("\"TextGrid\"")){
        return Err("Expected a Praat long-format TextGrid".into());
    }
    let mut global_min=None;
    let mut global_max=None;
    let mut tier:Option<Tier>=None;
    let mut pending=None;
    let(mut words,mut phones)=(None,None);
    for line in text.lines(){
        let line=line.trim();
        if line.starts_with("item [")&&line.ends_with("]:")&&line!="item []:"{
            if let Some(mut old)=tier.take(){
                flush_interval(&mut old,&mut pending)?;
                finish_tier(old,&mut words,&mut phones)?;
            }
            tier=Some(Tier::default());
            continue;
        }
        if let Some(t)=tier.as_mut(){
            if line.starts_with("intervals [")&&line.ends_with("]:"){
                flush_interval(t,&mut pending)?;
                pending=Some(Pending::default());
                continue;
            }
            let Some((key,value))=line.split_once('=')else{continue;};
            match (key.trim(),pending.as_mut()){
                ("xmin",Some(p))=>p.start=Some(number(value)?),
                ("xmax",Some(p))=>p.end=Some(number(value)?),
                ("text",Some(p))=>p.text=Some(quoted(value)?),
                ("name",None)=>t.name=Some(quoted(value)?),
                ("class",None)=>t.class=Some(quoted(value)?),
                ("intervals: size",None)=>{
                    let count=value.trim().parse::<usize>().map_err(|_|"Invalid TextGrid interval count")?;
                    if count>MAX_INTERVALS{return Err("Too many TextGrid intervals".into());}
                    t.declared=Some(count);
                }
                _=>{}
            }
        }else if let Some((key,value))=line.split_once('='){
            match key.trim(){
                "xmin"=>global_min=Some(number(value)?),
                "xmax"=>global_max=Some(number(value)?),
                _=>{}
            }
        }
    }
    if let Some(mut old)=tier.take(){flush_interval(&mut old,&mut pending)?;finish_tier(old,&mut words,&mut phones)?;}
    let duration=global_max.ok_or("TextGrid missing full-song xmax")?;
    if global_min!=Some(0.0)||duration<=0.0{return Err("TextGrid must use a zero-origin full-song timeline".into());}
    let words=words.ok_or("TextGrid missing words interval tier (long format required)")?;
    let phones=phones.ok_or("TextGrid missing phones interval tier")?;
    if !words.iter().any(|w|lexical(&w.text))||!phones.iter().any(|p|lexical(&p.text)){
        return Err("TextGrid has no lexical word/phone intervals".into());
    }
    if words.iter().chain(&phones).any(|x|x.end>duration+EPS){return Err("TextGrid interval exceeds song duration".into());}
    Ok(Alignment{duration,words,phones})
}
pub(super) fn load(path:&Path)->Result<Alignment,String>{
    let mut data=Vec::new();
    std::fs::File::open(path).map_err(|e|e.to_string())?.take(LIMIT+1).read_to_end(&mut data).map_err(|e|e.to_string())?;
    if data.len() as u64>LIMIT{return Err("TextGrid exceeds 16 MiB".into());}
    parse(std::str::from_utf8(&data).map_err(|_|"TextGrid must be UTF-8 (long format)")?)
}

#[cfg(test)]
mod tests{
    use super::*;
    const GRID:&str=r#"File type = "ooTextFile"
Object class = "TextGrid"

xmin = 0
xmax = 1
tiers? <exists>
size = 2
item []:
    item [1]:
        class = "IntervalTier"
        name = "words"
        xmin = 0
        xmax = 1
        intervals: size = 2
        intervals [1]:
            xmin = 0
            xmax = 0.5
            text = "sing"
        intervals [2]:
            xmin = 0.5
            xmax = 1
            text = "SP"
    item [2]:
        class = "IntervalTier"
        name = "phones"
        xmin = 0
        xmax = 1
        intervals: size = 4
        intervals [1]:
            xmin = 0
            xmax = 0.08
            text = "s"
        intervals [2]:
            xmin = 0.08
            xmax = 0.4
            text = "ih"
        intervals [3]:
            xmin = 0.4
            xmax = 0.5
            text = "ng"
        intervals [4]:
            xmin = 0.5
            xmax = 1
            text = "SP"
"#;
    #[test]
    fn parses_vocal2midi_style_full_song_tiers(){
        let a=parse(GRID).unwrap();
        assert_eq!(a.labels().len(),1);assert_eq!(a.labels()[0].text,"sing");
        assert_eq!(a.phones.len(),4);assert_eq!(a.phones[1].start,0.08);
        assert!(a.validate_duration(1.0).is_ok());assert!(a.validate_duration(10.0).is_err());
    }
    #[test]
    fn rejects_missing_tiers_overlap_and_count_mismatch(){
        assert!(parse(&GRID.replace("name = \"phones\"","name = \"other\"")).is_err());
        assert!(parse(&GRID.replace("xmin = 0.08","xmin = 0.04")).is_err());
        assert!(parse(&GRID.replace("intervals: size = 4","intervals: size = 5")).is_err());
        assert!(parse(&GRID.replace("xmax = 1","xmax = NaN")).is_err());
    }
}
