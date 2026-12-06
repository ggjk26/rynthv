//! Version-dependent sampler cadence, adapted from aosumi-rena/rynthv
//! (MIT, copyright 2026 rynthv; pinned b8d7c6f1460259750a15294e6aaf1068572d7ac6).
//! Use the numeric revision, not concatenated digits from beta suffixes.
pub(super) fn retained_only(version:&str)->bool{
    let version=version.trim();
    let prefix=version.bytes().take_while(u8::is_ascii_digit).count();
    let Ok(revision)=version[..prefix].parse::<u32>() else{return false;};
    let tail=&version[prefix..];
    if !tail.is_empty(){
        let Some(first)=tail.as_bytes().first().copied() else{return false;};
        if !matches!(first,b'a'|b'b'|b'.')||tail.len()==1||!tail[1..].bytes().all(|b|b.is_ascii_digit()){
            return false;
        }
    }
    revision>203
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test]
    fn numeric_revision_controls_cadence_not_beta_build(){
        for v in ["106","106b10","203","203b1","203.1","", "unknown204","204invalid","2.0.4","999999999999999999999"]{
            assert!(!retained_only(v),"{v}");
        }
        for v in ["204","204b1","205.1","300"]{assert!(retained_only(v),"{v}");}
    }
}
