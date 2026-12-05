//! Approximate ARPABET for fragments with no dictionary pronunciation.

use super::dictionary::Phones;

pub(in crate::synthesis::score) fn word(text: &str) -> Option<&str> {
    let word = text.trim_matches('-');
    (word.bytes().any(|ch| ch.is_ascii_alphabetic())
        && word
            .bytes()
            .all(|ch| ch.is_ascii_alphabetic() || ch == b'\''))
    .then_some(word)
}

pub(in crate::synthesis) fn joins(left: &str, right: &str) -> bool {
    let (left, right) = (left.trim(), right.trim());
    (left.ends_with('-') || right.starts_with('-')) && word(left).is_some() && word(right).is_some()
}

pub(super) fn approximate(mut word: &str) -> Phones {
    // Consume digraphs before individual letters. These defaults also give
    // vowel-free fragments (e.g. "str-") a consonant pronunciation.
    const DIGRAPHS: &[(&str, &str)] = &[
        ("tch", "ch"),
        ("dge", "jh"),
        ("tion", "sh ah n"),
        ("ch", "ch"),
        ("sh", "sh"),
        ("th", "th"),
        ("ph", "f"),
        ("ng", "ng"),
        ("ck", "k"),
        ("qu", "k w"),
        ("wh", "w"),
        ("ee", "iy"),
        ("ea", "iy"),
        ("oo", "uw"),
        ("ai", "ey"),
        ("ay", "ey"),
        ("oi", "oy"),
        ("oy", "oy"),
        ("ou", "aw"),
        ("ow", "ow"),
        ("er", "er"),
        ("ir", "er"),
        ("ur", "er"),
    ];
    let mut phones = Vec::new();
    while !word.is_empty() {
        if let Some((letters, sound)) = DIGRAPHS
            .iter()
            .find(|(letters, _)| word.starts_with(letters))
        {
            phones.extend(sound.split_whitespace().map(str::to_owned));
            word = &word[letters.len()..];
            continue;
        }

        let soft = word.as_bytes().get(1).is_some_and(|ch| b"eiy".contains(ch));
        let sound = match word.as_bytes()[0] {
            b'a' => "ae",
            b'e' => "eh",
            b'i' => "ih",
            b'o' => "aa",
            b'u' => "ah",
            b'y' if phones.is_empty() && word.len() > 1 => "y",
            b'y' => "iy",
            b'c' if soft => "s",
            b'c' | b'q' => "k",
            b'g' if soft => "jh",
            b'h' => "hh",
            b'j' => "jh",
            b'x' => "k s",
            b'\'' => "",
            _ => &word[..1],
        };
        phones.extend(sound.split_whitespace().map(str::to_owned));
        let initial = word.as_bytes()[0];
        word = &word[1..];
        if word.as_bytes().first() == Some(&initial) {
            word = &word[1..];
        }
    }
    phones
}
