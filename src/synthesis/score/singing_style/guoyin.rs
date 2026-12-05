//! A small set of documented 尖 initials from old Guoyin.
//! The modern Mandarin inventory can approximate their place of articulation
//! without inventing phones, changing rhymes, or remapping lexical tones.
//! https://dict.revised.moe.edu.tw/dictView.jsp?ID=92675

use crate::{
    model::Language,
    synthesis::voice::{PreparedTree, Result},
};

pub(in crate::synthesis::score) fn restore_initials(
    lyric: &str,
    syllables: &mut [Vec<String>],
    tree: &PreparedTree,
) -> Result<()> {
    let characters = lyric.chars().filter(|ch| !ch.is_whitespace());
    if characters.clone().count() != syllables.len() {
        return Ok(());
    }
    for (character, phones) in characters.zip(syllables) {
        let Some((modern, older)) = initials(character) else {
            continue;
        };
        let Some(initial) = phones.first_mut().filter(|phone| phone.as_str() == modern) else {
            continue;
        };
        let supported = tree.resolve_phone(Language::Mandarin.id(), older)?;
        if supported.local_stored_index.is_some() && !supported.used_silence_fallback {
            *initial = older.to_owned();
        }
    }
    Ok(())
}

pub(in crate::synthesis::score) fn has_older_initial(lyric: &str) -> bool {
    lyric.chars().any(|character| initials(character).is_some())
}

fn initials(character: char) -> Option<(&'static str, &'static str)> {
    match character {
        '濟' | '济' | '捷' | '酒' | '尖' | '俊' => Some((r"ts\", "ts")),
        '秋' | '鵲' | '鹊' | '全' | '秦' | '清' => Some((r"ts\h", "tsh")),
        '須' | '须' | '雪' | '小' | '先' | '像' => Some((r"s\", "s")),
        _ => None,
    }
}
