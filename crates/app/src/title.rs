//! Normalize display titles for local copy matching and artwork search.

use sync2steam_core::StoreProductId;

fn mark(ch: char) -> bool {
    matches!(ch, '™' | '®' | '©' | '℠')
}

pub(crate) fn without_marks(original: &str) -> String {
    if !original.contains(mark) {
        return original.to_owned();
    }
    let clean = original.replace(mark, "");
    clean.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Default visible name. Keep the original product title for identity and search.
pub(crate) fn presentation(id: &StoreProductId, original: &str) -> String {
    let mut title = without_marks(original);
    if title.is_empty() {
        return original.to_owned();
    }
    if id.store() == "xbox" {
        for suffix in [
            " (PC)",
            " for Windows",
            " - Windows",
            " – Windows",
            " — Windows",
        ] {
            if let Some((base, tail)) =
                title.split_at_checked(title.len().saturating_sub(suffix.len()))
                && tail.eq_ignore_ascii_case(suffix)
                && base.chars().any(char::is_alphanumeric)
            {
                title.truncate(base.len());
                break;
            }
        }
    }
    title
}

#[cfg(any(test, all(feature = "desktop", any(windows, target_arch = "wasm32"))))]
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

#[cfg(any(test, all(feature = "desktop", any(windows, target_arch = "wasm32"))))]
const ROMAN: [&str; 20] = [
    "i", "ii", "iii", "iv", "v", "vi", "vii", "viii", "ix", "x", "xi", "xii", "xiii", "xiv", "xv",
    "xvi", "xvii", "xviii", "xix", "xx",
];

#[cfg(any(test, all(feature = "desktop", any(windows, target_arch = "wasm32"))))]
pub(crate) fn clean_title(title: &str) -> String {
    let title = title
        .split_whitespace()
        .map(undot_initialism)
        .collect::<Vec<_>>()
        .join(" ");
    let mut clean = String::new();
    let mut latin_base = false;
    for ch in title.chars().filter(|ch| !mark(*ch)).nfkd() {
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

#[cfg(any(test, all(feature = "desktop", any(windows, target_arch = "wasm32"))))]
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

#[cfg(any(test, all(feature = "desktop", any(windows, target_arch = "wasm32"))))]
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
        // Modern Warfare 2/3 and II/III are different releases.
        let distinct_release = index >= 2
            && words[index - 2..index] == ["modern", "warfare"]
            && matches!(word, "2" | "3" | "ii" | "iii");
        let number = if index == 0 || distinct_release {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_titles_remove_marks_and_only_xbox_platform_suffixes() {
        for store in ["epic", "gog", "xbox"] {
            let id = StoreProductId::new(store, "fixture").unwrap();
            assert_eq!(
                presentation(&id, "Call of Duty®: Modern Warfare® III"),
                "Call of Duty: Modern Warfare III"
            );
            assert_eq!(presentation(&id, "Café™ © Studio℠"), "Café Studio");
            if store != "xbox" {
                assert_eq!(presentation(&id, "Sample® (PC)"), "Sample (PC)");
            }
        }
        let xbox = StoreProductId::new("xbox", "ABCD12345678").unwrap();
        for (raw, expected) in [
            ("Fallout 76 (PC)", "Fallout 76"),
            (
                "Wolfenstein: The Old Blood (PC)",
                "Wolfenstein: The Old Blood",
            ),
            ("Wolfenstein: Youngblood (PC)", "Wolfenstein: Youngblood"),
            ("Minecraft for Windows", "Minecraft"),
            ("Minecraft Preview for Windows", "Minecraft Preview"),
            ("Minecraft Legends - Windows", "Minecraft Legends"),
            ("世界 – WINDOWS", "世界"),
            ("Preview for Windows Deluxe", "Preview for Windows Deluxe"),
            (
                "DOOM Eternal (BATTLEMODE - PC)",
                "DOOM Eternal (BATTLEMODE - PC)",
            ),
            ("Minecraft: Java Edition", "Minecraft: Java Edition"),
            ("Title (2024) (pc)", "Title (2024)"),
            ("®", "®"),
        ] {
            assert_eq!(presentation(&xbox, raw), expected);
        }
    }

    #[test]
    fn distinct_modern_warfare_releases_keep_their_sequel_spelling() {
        let key = |name| numeral_forms(name, &clean_title(name)).0;
        assert_ne!(
            key("Call of Duty®: Modern Warfare® II"),
            key("Call of Duty: Modern Warfare 2")
        );
        assert_ne!(key("Modern Warfare III"), key("Modern Warfare 3"));
        assert_eq!(key("Other Series III"), key("Other Series 3"));
    }
}
