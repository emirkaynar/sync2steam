use sync2steam_core::StoreProductId;
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

#[derive(Eq, Ord, PartialEq, PartialOrd)]
enum Token {
    Number(usize, String),
    Text(String),
}

#[derive(Eq, Ord, PartialEq, PartialOrd)]
pub(super) struct TitleKey<'a> {
    base: Vec<Token>,
    edition: String,
    spelling: String,
    display: &'a str,
    id: &'a StoreProductId,
}

const EDITIONS: &[&[&str]] = &[
    &["game", "of", "the", "year", "edition"],
    &["game", "of", "the", "year"],
    &["goty", "edition"],
    &["definitive", "edition"],
    &["enhanced", "edition"],
    &["complete", "edition"],
    &["deluxe", "edition"],
    &["ultimate", "edition"],
    &["anniversary", "edition"],
    &["remastered"],
];

const ROMAN: [&str; 40] = [
    "", "I", "II", "III", "IV", "V", "VI", "VII", "VIII", "IX", "X", "XI", "XII", "XIII", "XIV",
    "XV", "XVI", "XVII", "XVIII", "XIX", "XX", "XXI", "XXII", "XXIII", "XXIV", "XXV", "XXVI",
    "XXVII", "XXVIII", "XXIX", "XXX", "XXXI", "XXXII", "XXXIII", "XXXIV", "XXXV", "XXXVI",
    "XXXVII", "XXXVIII", "XXXIX",
];

impl<'a> TitleKey<'a> {
    pub(super) fn new(display: &'a str, id: &'a StoreProductId) -> Self {
        let (original, subtitle) = words(display);
        let folded: Vec<_> = original.iter().map(|word| fold(word)).collect();
        let significant =
            usize::from(folded.len() > 1 && matches!(folded[0].as_str(), "the" | "a" | "an"));
        let after_article: Vec<_> = folded[significant..].iter().map(String::as_str).collect();
        let suffix = EDITIONS
            .iter()
            .find(|phrase| after_article.len() > phrase.len() && after_article.ends_with(phrase))
            .map_or(0, |phrase| phrase.len());
        let end = folded.len() - suffix;
        let main_end = subtitle.map_or(end, |separator| separator.min(end));
        let mut base = Vec::new();
        for index in significant..end {
            let word = &original[index];
            if index > significant
                && index + 1 == main_end
                && word.len() > 1
                && let Some(number) = ROMAN.iter().position(|&roman| roman == word)
            {
                let digits = number.to_string();
                base.push(Token::Number(digits.len(), digits));
            } else {
                split_runs(&folded[index], &mut base);
            }
        }
        Self {
            base,
            edition: folded[end..].join(" "),
            spelling: folded.join(" "),
            display,
            id,
        }
    }
}

fn words(title: &str) -> (Vec<String>, Option<usize>) {
    let normalized: String = title
        .chars()
        .filter(|ch| !matches!(ch, '™' | '®' | '©'))
        .nfkc()
        .collect();
    let mut words = Vec::new();
    let mut word = String::new();
    let mut subtitle = None;
    let mut chars = normalized.chars().peekable();
    let mut previous = ' ';
    while let Some(ch) = chars.next() {
        let apostrophe = matches!(ch, '\'' | '’' | '‘' | 'ʼ');
        if apostrophe && !word.is_empty() && chars.peek().is_some_and(|next| next.is_alphanumeric())
        {
            continue;
        }
        if !apostrophe && (ch.is_alphanumeric() || (is_combining_mark(ch) && !word.is_empty())) {
            word.push(ch);
        } else {
            if !word.is_empty() {
                words.push(std::mem::take(&mut word));
            }
            if subtitle.is_none()
                && !words.is_empty()
                && (matches!(ch, ':' | '–' | '—')
                    || (ch == '-'
                        && previous.is_whitespace()
                        && chars.peek().is_some_and(|next| next.is_whitespace())))
            {
                subtitle = Some(words.len());
            }
        }
        previous = ch;
    }
    if !word.is_empty() {
        words.push(word);
    }
    (words, subtitle)
}

fn fold(word: &str) -> String {
    let mut folded = String::with_capacity(word.len());
    for ch in word.nfkd() {
        match ch {
            'ß' | 'ẞ' => folded.push_str("ss"),
            'ς' => folded.push('σ'),
            '\u{0345}' => folded.push('ι'),
            '\u{1c80}'..='\u{1c88}' => {
                const FOLDS: [char; 9] = ['в', 'д', 'о', 'с', 'т', 'т', 'ъ', 'ѣ', 'ꙋ'];
                folded.push(FOLDS[(ch as usize) - 0x1c80]);
            }
            _ => folded.extend(ch.to_lowercase()),
        }
    }
    folded.nfc().collect()
}

fn split_runs(word: &str, tokens: &mut Vec<Token>) {
    let mut text = String::new();
    let mut digits = String::new();
    let flush_digits = |digits: &mut String, tokens: &mut Vec<Token>| {
        if !digits.is_empty() {
            let trimmed = digits.trim_start_matches('0');
            tokens.push(Token::Number(trimmed.len(), trimmed.to_owned()));
            digits.clear();
        }
    };
    for ch in word.chars() {
        if let Some(digit) = decimal(ch) {
            if !text.is_empty() {
                tokens.push(Token::Text(std::mem::take(&mut text)));
            }
            digits.push(digit);
        } else {
            flush_digits(&mut digits, tokens);
            text.push(ch);
        }
    }
    flush_digits(&mut digits, tokens);
    if !text.is_empty() {
        tokens.push(Token::Text(text));
    }
}

fn decimal(ch: char) -> Option<char> {
    if ch.is_ascii() {
        return ch.is_ascii_digit().then_some(ch);
    }
    // Decimal blocks are contiguous runs of ten code points starting at zero.
    const ZEROES: &[u32] = &[
        0x660, 0x6f0, 0x7c0, 0x966, 0x9e6, 0xa66, 0xae6, 0xb66, 0xbe6, 0xc66, 0xce6, 0xd66, 0xde6,
        0xe50, 0xed0, 0xf20, 0x1040, 0x1090, 0x17e0, 0x1810, 0x1946, 0x19d0, 0x1a80, 0x1a90,
        0x1b50, 0x1bb0, 0x1c40, 0x1c50, 0xa620, 0xa8d0, 0xa900, 0xa9d0, 0xa9f0, 0xaa50, 0xabf0,
        0x104a0, 0x10d30, 0x10d40, 0x11066, 0x110f0, 0x11136, 0x111d0, 0x112f0, 0x11450, 0x114d0,
        0x11650, 0x116c0, 0x116d0, 0x116da, 0x11730, 0x118e0, 0x11950, 0x11bf0, 0x11c50, 0x11d50,
        0x11da0, 0x11f50, 0x16130, 0x16a60, 0x16ac0, 0x16b50, 0x16d70, 0x1e140, 0x1e2f0, 0x1e4f0,
        0x1e5f1, 0x1e950,
    ];
    let code = ch as u32;
    let index = ZEROES
        .partition_point(|&zero| zero <= code)
        .checked_sub(1)?;
    char::from_digit(code - ZEROES[index], 10)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn natural_order_is_independent_of_input_order() {
        let titles = [
            "The Sample™",
            "Sample (Remastered)",
            "Sample II: Enhanced Edition",
            "Sample® ٣",
            "Sample 10",
            "Sample XXXIX - Unfamiliar",
            "Sample 100000000000000000000000000000",
            "Sample I",
            "Sample X",
            "SampleZ2",
            "SampleZ10",
        ];
        let id = StoreProductId::new("epic", "fixture").unwrap();
        for offset in 0..titles.len() {
            let mut shuffled = titles;
            shuffled.reverse();
            shuffled.rotate_left(offset);
            shuffled.sort_by_cached_key(|&title| TitleKey::new(title, &id));
            assert_eq!(shuffled, titles);
        }
    }

    #[test]
    fn preserves_accents_and_breaks_ties_by_exact_spelling_and_id() {
        let first = StoreProductId::new("epic", "1").unwrap();
        let second = StoreProductId::new("epic", "2").unwrap();
        let equivalent = TitleKey::new("Échantillon’s", &first);
        let decomposed = TitleKey::new("E\u{301}CHANTILLONS", &second);
        assert!(equivalent.base == decomposed.base);
        assert_eq!(equivalent.spelling, decomposed.spelling);
        assert!(equivalent.base != TitleKey::new("Echantillons", &first).base);
        assert!(decomposed < equivalent);
        assert!(equivalent < TitleKey::new("Échantillon’s", &second));
    }
}
