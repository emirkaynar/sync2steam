//! Normalize display titles for local copy matching and artwork search.

use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

const ROMAN: [&str; 20] = [
    "i", "ii", "iii", "iv", "v", "vi", "vii", "viii", "ix", "x", "xi", "xii", "xiii", "xiv", "xv",
    "xvi", "xvii", "xviii", "xix", "xx",
];

pub(crate) fn clean_title(title: &str) -> String {
    let title = title
        .split_whitespace()
        .map(undot_initialism)
        .collect::<Vec<_>>()
        .join(" ");
    let mut clean = String::new();
    let mut latin_base = false;
    for ch in title
        .chars()
        .filter(|ch| !matches!(ch, '™' | '®' | '©' | '℠'))
        .nfkd()
    {
        if is_combining_mark(ch) {
            if !latin_base {
                clean.push(ch);
            }
            continue;
        }
        latin_base = ch.is_ascii_alphabetic();
        match ch {
            '&' => clean.push_str(" and "),
            '+' => clean.push_str(" plus "),
            'ß' | 'ẞ' => clean.push_str("ss"),
            'Æ' | 'æ' => clean.push_str("ae"),
            'Œ' | 'œ' => clean.push_str("oe"),
            '\'' | '’' | '‘' | 'ʼ' => {}
            ch if ch.is_alphanumeric() => clean.extend(ch.to_lowercase()),
            _ => clean.push(' '),
        }
    }
    let clean = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    for suffix in [
        " game of the year edition",
        " game of the year",
        " goty edition",
    ] {
        if let Some(base) = clean.strip_suffix(suffix) {
            return format!("{base} goty");
        }
    }
    clean
}

fn undot_initialism(word: &str) -> String {
    let core = word.trim_matches(|ch: char| !ch.is_alphanumeric() && ch != '.');
    let letters = core.trim_end_matches('.');
    if letters.contains('.')
        && letters
            .split('.')
            .all(|part| part.len() == 1 && part.as_bytes()[0].is_ascii_alphabetic())
    {
        letters.replace('.', "")
    } else {
        word.to_owned()
    }
}

pub(crate) fn numeral_forms(original: &str, clean: &str) -> (String, String) {
    let words: Vec<_> = clean.split_whitespace().collect();
    let main_words = original
        .split_once([':', '–', '—'])
        .map(|(prefix, _)| clean_title(prefix).split_whitespace().count());
    let mut arabic = Vec::with_capacity(words.len());
    let mut roman = Vec::with_capacity(words.len());
    for (index, word) in words.iter().copied().enumerate() {
        let next = words.get(index + 1).copied();
        let sequel_position = index > 0
            && (word.len() > 1
                || next.is_none()
                || main_words == Some(index + 1)
                || matches!(
                    next,
                    Some(
                        "remastered"
                            | "remake"
                            | "enhanced"
                            | "definitive"
                            | "complete"
                            | "deluxe"
                            | "ultimate"
                            | "goty"
                            | "anniversary"
                            | "edition"
                    )
                ));
        let number = if index == 0 {
            None
        } else if let Ok(number) = word.parse::<usize>() {
            (!word.starts_with('0') && (1..=ROMAN.len()).contains(&number)).then_some(number)
        } else if sequel_position {
            ROMAN
                .iter()
                .position(|&name| name == word)
                .map(|value| value + 1)
        } else {
            None
        };
        if let Some(number) = number {
            arabic.push(number.to_string());
            roman.push(ROMAN[number - 1]);
        } else {
            arabic.push(word.to_owned());
            roman.push(word);
        }
    }
    (arabic.join(" "), roman.join(" "))
}
