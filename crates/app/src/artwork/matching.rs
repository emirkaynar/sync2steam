use std::{borrow::Cow, collections::BTreeSet};

use crate::title::{clean_title, numeral_forms, presentation, without_marks};
use sync2steam_core::StoreProductId;

use super::{
    Transport,
    batch::{platform_game, store_lookup},
    provider::{display_text, search_results},
};

const MAX_TITLE_QUERIES: usize = 4;
pub(super) fn match_game(
    transport: &impl Transport,
    key: &str,
    id: &StoreProductId,
    title: &str,
) -> Result<Option<u32>, String> {
    if let Some(lookup) = store_lookup(id)
        && let Some(game) = platform_game(transport, key, &lookup)?
    {
        return Ok(Some(game));
    }
    match_title(transport, key, id, title)
}

pub(super) fn match_title(
    transport: &impl Transport,
    key: &str,
    id: &StoreProductId,
    title: &str,
) -> Result<Option<u32>, String> {
    let title = title.trim();
    if !valid_query(title) {
        return Ok(None);
    }
    let exact = exact_title(title);
    let presented = presentation(id, title);
    let presented_exact = exact_title(&presented);
    let clean = clean_title(&presented);
    let joined = joined_hyphens(&presented);
    let joined_clean = clean_title(&joined);
    let (arabic, roman) = numeral_forms(&presented, &clean);
    let joined_arabic = numeral_forms(&joined, &joined_clean).0;

    // Shorter queries can retrieve a candidate omitted by autocomplete.
    // Matching below always checks the entire candidate title.
    let prefix = presented
        .split_once([':', '–', '—'])
        .map(|(prefix, _)| clean_title(prefix))
        .or_else(|| clean.rsplit_once(' ').map(|(prefix, _)| prefix.to_owned()))
        .filter(|prefix| prefix.chars().count() >= 4)
        .unwrap_or_default();
    let mut queried = BTreeSet::new();
    let mut matches: [BTreeSet<u32>; 4] = std::array::from_fn(|_| BTreeSet::new());
    for query in [
        title,
        &presented,
        &arabic,
        &roman,
        &joined_clean,
        &clean,
        &prefix,
    ]
    .into_iter()
    .filter(|query| valid_query(query) && queried.insert(exact_title(query)))
    .take(MAX_TITLE_QUERIES)
    {
        for game in search_results(transport, key, query)? {
            if exact_title(&game.name) == exact {
                matches[0].insert(game.id);
                continue;
            }
            let marked = without_marks(&game.name);
            if exact_title(&marked) == presented_exact {
                matches[1].insert(game.id);
                continue;
            }
            let joined_game = joined_hyphens(&marked);
            for name in [&*marked, &*joined_game] {
                let candidate = clean_title(name);
                if !candidate.is_empty() && (candidate == clean || candidate == joined_clean) {
                    matches[2].insert(game.id);
                } else {
                    let candidate_arabic = numeral_forms(name, &candidate).0;
                    if !candidate_arabic.is_empty()
                        && (candidate_arabic == arabic || candidate_arabic == joined_arabic)
                    {
                        matches[3].insert(game.id);
                    }
                }
            }
        }
        if !matches[0].is_empty() {
            return Ok(unique(&matches[0]));
        }
        if exact_title(query) == presented_exact && !matches[1].is_empty() {
            return Ok(unique(&matches[1]));
        }
    }
    Ok(matches.iter().find(|ids| !ids.is_empty()).and_then(unique))
}

fn valid_query(query: &str) -> bool {
    display_text(query, 200) && !query.contains(['/', '\\']) && !matches!(query, "." | "..")
}

fn unique(matches: &BTreeSet<u32>) -> Option<u32> {
    matches.first().copied().filter(|_| matches.len() == 1)
}

pub(super) fn exact_title(title: &str) -> String {
    title
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn joined_hyphens(title: &str) -> Cow<'_, str> {
    if !title.contains(['-', '‐', '‑']) {
        return Cow::Borrowed(title);
    }
    let mut chars = title.chars().peekable();
    let mut joined = String::with_capacity(title.len());
    let mut previous_letter = false;
    while let Some(ch) = chars.next() {
        if matches!(ch, '-' | '‐' | '‑')
            && previous_letter
            && chars.peek().is_some_and(|next| next.is_alphabetic())
        {
            continue;
        }
        previous_letter = ch.is_alphabetic();
        joined.push(ch);
    }
    Cow::Owned(joined)
}

#[cfg(test)]
mod tests {
    use super::super::{Request, Response};
    use super::*;

    struct Autocomplete<'a> {
        query: &'a str,
        rows: &'a str,
        paths: std::cell::RefCell<Vec<String>>,
    }

    impl Transport for Autocomplete<'_> {
        fn get(&self, request: Request<'_>) -> Result<Response, String> {
            assert_eq!(request.key, Some("fixture-key"));
            assert!(request.path.starts_with("/api/v2/search/autocomplete/"));
            assert!(!self.paths.borrow().contains(&request.path));
            let rows = if request.path == self.query {
                self.rows
            } else {
                "[]"
            };
            self.paths.borrow_mut().push(request.path);
            Ok(Response {
                status: 200,
                content_type: Some("application/json".into()),
                retry_after: None,
                body: format!(r#"{{"success":true,"data":{rows}}}"#).into_bytes(),
            })
        }
    }

    fn check_title(store: &str, title: &str, query: &str, rows: &str, expected: Option<u32>) {
        let id = StoreProductId::new(store, "ABCD12345678").unwrap();
        let encoded = url::form_urlencoded::byte_serialize(query.as_bytes())
            .collect::<String>()
            .replace('+', "%20");
        let path = format!("/api/v2/search/autocomplete/{encoded}");
        let transport = Autocomplete {
            query: &path,
            rows,
            paths: Default::default(),
        };
        assert_eq!(
            match_title(&transport, "fixture-key", &id, title),
            Ok(expected),
            "{title}"
        );
        assert!(transport.paths.borrow().contains(&path), "{title}");
        assert!(
            transport.paths.borrow().len() <= MAX_TITLE_QUERIES,
            "{title}"
        );
    }

    #[test]
    fn fallback_checks_the_full_title_and_edition() {
        check_title(
            "epic",
            "LEGO? Builder's Journey 2 (2021) Game of the Year Edition",
            "lego builders journey 2 2021 goty",
            r#"[
                {"id":1,"name":"LEGO® Builder’s Journey 2 (2022) GOTY"},
                {"id":2,"name":"LEGO® Builder’s Journey II (2021) Game of the Year Edition"},
                {"id":3,"name":"LEGO® Builder’s Journey 2 (2021) Deluxe"}
            ]"#,
            Some(2),
        );
        for rows in [
            r#"[{"id":1,"name":"Apex Legends™"},{"id":2,"name":"Apex Legends"}]"#,
            r#"[{"id":1,"name":"Apex Legends Remastered"}]"#,
        ] {
            check_title("epic", "Apex Legends?", "apex legends", rows, None);
        }
    }

    #[test]
    fn fallback_searches_platform_free_xbox_titles_without_dropping_editions() {
        for (title, query, other) in [
            ("Fallout 76 (PC)", "Fallout 76", "Fallout"),
            (
                "Wolfenstein: The New Order (PC)",
                "Wolfenstein: The New Order",
                "Wolfenstein: The Old Blood",
            ),
            (
                "Wolfenstein: The Old Blood (PC)",
                "Wolfenstein: The Old Blood",
                "Wolfenstein: The New Order",
            ),
            (
                "Wolfenstein II: The New Colossus (PC)",
                "Wolfenstein II: The New Colossus",
                "Wolfenstein II: The New Colossus Deluxe",
            ),
            (
                "Wolfenstein: Youngblood (PC)",
                "Wolfenstein: Youngblood",
                "Wolfenstein: Youngblood Deluxe",
            ),
            ("Minecraft for Windows", "Minecraft", "Minecraft Preview"),
            (
                "Minecraft Preview for Windows",
                "Minecraft Preview",
                "Minecraft",
            ),
            (
                "Minecraft Legends - Windows",
                "Minecraft Legends",
                "Minecraft Legends Deluxe",
            ),
        ] {
            let rows = serde_json::json!([
                {"id":42,"name":query},
                {"id":13,"name":other}
            ])
            .to_string();
            check_title("xbox", title, query, &rows, Some(42));
        }
        check_title(
            "xbox",
            "Minecraft Preview for Windows",
            "Minecraft Preview",
            r#"[{"id":13,"name":"Minecraft"}]"#,
            None,
        );
    }

    #[test]
    fn modern_warfare_roman_releases_never_match_older_arabic_releases() {
        for (roman, arabic) in [("II", "2"), ("III", "3")] {
            let title = format!("Call of Duty®: Modern Warfare® {roman}");
            let query = format!("Call of Duty: Modern Warfare {roman}");
            let other = format!("Call of Duty: Modern Warfare {arabic}");
            let wrong = serde_json::json!([{"id":13,"name":other}]).to_string();
            check_title("xbox", &title, &query, &wrong, None);
            let rows = serde_json::json!([
                {"id":42,"name":query},
                {"id":13,"name":other}
            ])
            .to_string();
            check_title("xbox", &title, &query, &rows, Some(42));
        }
    }

    #[test]
    fn exact_numeral_spelling_wins_before_generic_equivalence() {
        check_title(
            "epic",
            "Example™ II:",
            "example ii",
            r#"[{"id":13,"name":"Example 2"},{"id":42,"name":"Example: II"}]"#,
            Some(42),
        );
    }

    #[test]
    fn automatic_search_rejects_unsafe_title_paths() {
        let transport = Autocomplete {
            query: "",
            rows: "[]",
            paths: Default::default(),
        };
        let id = StoreProductId::new("xbox", "ABCD12345678").unwrap();
        for title in [".", "..", "Example/Other", "Example\\Other", "Bad\nTitle"] {
            assert_eq!(match_title(&transport, "fixture-key", &id, title), Ok(None));
        }
        assert!(transport.paths.borrow().is_empty());
    }

    #[test]
    fn title_forms_keep_subtitles_years_and_editions_distinct() {
        for (title, equivalent) in [
            (
                "S.T.A.L.K.E.R. 2: Heart of Chornobyl",
                "Stalker II – Heart of Chornobyl",
            ),
            (
                "Tom Clancy’s Rainbow Six®: Vegas 2",
                "Tom Clancys Rainbow Six Vegas II",
            ),
            ("DARK SOULS Ⅲ", "Dark Souls 3"),
            ("Example V: The Return", "Example 5 – The Return"),
        ] {
            let canonical = |title| numeral_forms(title, &clean_title(title)).0;
            assert_eq!(canonical(title), canonical(equivalent), "{title}");
        }
        for (title, distinct) in [
            ("Doom (1993)", "Doom (2016)"),
            ("Example III — Remastered", "Example 3 — Deluxe"),
            ("Example 2: The Return", "Example 2: The Awakening"),
            ("Before I Forget", "Before 1 Forget"),
            ("Mega Man X", "Mega Man"),
        ] {
            let canonical = |title| numeral_forms(title, &clean_title(title)).0;
            assert_ne!(canonical(title), canonical(distinct), "{title}");
        }
        let joined = joined_hyphens("Spider‑Man: Miles Morales");
        assert_eq!(
            clean_title(&joined),
            clean_title("Spiderman: Miles Morales")
        );
    }
}
