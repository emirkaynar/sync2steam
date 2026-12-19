use std::{borrow::Cow, collections::BTreeSet};

use crate::title::{clean_title, numeral_forms};
use sync2steam_core::StoreProductId;

use super::{
    Transport,
    batch::{platform_game, store_lookup},
    provider::{display_text, search_results},
};

const MAX_TITLE_QUERIES: usize = 4;
pub(super) fn match_title(
    transport: &impl Transport,
    key: &str,
    title: &str,
) -> Result<Option<u32>, String> {
    let title = title.trim();
    if !display_text(title, 200) {
        return Ok(None);
    }
    let query = clean_title(title);
    if !display_text(&query, 200) {
        return Ok(None);
    }
    let target = numeral_forms(title, &query).0;
    let matches = search_results(transport, key, &query)?
        .into_iter()
        .filter(|game| numeral_forms(&game.name, &clean_title(&game.name)).0 == target)
        .map(|game| game.id)
        .collect();
    Ok(unique(&matches))
}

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
    let title = title.trim();
    if !display_text(title, 200) || title.contains(['/', '\\']) || matches!(title, "." | "..") {
        return Ok(None);
    }
    let exact = exact_title(title);
    let raw = search_results(transport, key, title)?;
    let exact_matches: BTreeSet<_> = raw
        .iter()
        .filter(|game| exact_title(&game.name) == exact)
        .map(|game| game.id)
        .collect();
    if !exact_matches.is_empty() {
        return Ok(unique(&exact_matches));
    }

    let clean = clean_title(title);
    let (arabic, roman) = numeral_forms(title, &clean);
    if arabic.is_empty() {
        return Ok(None);
    }
    let joined = joined_hyphens(title);
    let joined_key = numeral_forms(&joined, &clean_title(&joined)).0;
    let mut matches = BTreeSet::new();
    let mut collect = |games: Vec<super::ArtworkMatch>| {
        for game in games {
            let clean = clean_title(&game.name);
            let direct = numeral_forms(&game.name, &clean).0;
            let joined = joined_hyphens(&game.name);
            let equal = |key: &str| key == arabic || key == joined_key;
            if equal(&direct)
                || (joined != game.name && equal(&numeral_forms(&joined, &clean_title(&joined)).0))
            {
                matches.insert(game.id);
            }
        }
    };
    collect(raw);

    // A shorter query can retrieve a candidate omitted by autocomplete. Compare
    // its entire title, including the subtitle, edition and release year.
    let prefix = title
        .split_once([':', '–', '—'])
        .map(|(prefix, _)| clean_title(prefix))
        .or_else(|| clean.rsplit_once(' ').map(|(prefix, _)| prefix.to_owned()))
        .filter(|prefix| prefix.chars().count() >= 4)
        .unwrap_or_default();
    let mut queried = BTreeSet::from([exact]);
    for query in [arabic.clone(), roman, joined_key.clone(), clean, prefix]
        .into_iter()
        .filter(|query| display_text(query, 200) && queried.insert(exact_title(query)))
        .take(MAX_TITLE_QUERIES - 1)
    {
        collect(search_results(transport, key, &query)?);
    }
    Ok(unique(&matches))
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

    struct OneAutocomplete {
        path: &'static str,
        rows: &'static str,
        calls: std::cell::Cell<usize>,
    }

    impl Transport for OneAutocomplete {
        fn get(&self, request: Request<'_>) -> Result<Response, String> {
            assert_eq!(request.path, self.path);
            assert_eq!(request.key, Some("fixture-key"));
            assert_eq!(self.calls.replace(self.calls.get() + 1), 0);
            Ok(Response {
                status: 200,
                content_type: Some("application/json".into()),
                retry_after: None,
                body: format!(r#"{{"success":true,"data":{}}}"#, self.rows).into_bytes(),
            })
        }
    }

    #[test]
    fn fallback_searches_one_full_normalized_title() {
        let transport = OneAutocomplete {
            path: "/api/v2/search/autocomplete/lego%20builders%20journey%202%202021%20goty",
            rows: r#"[
                {"id":1,"name":"LEGO® Builder’s Journey 2 (2022) GOTY"},
                {"id":2,"name":"LEGO® Builder’s Journey II (2021) Game of the Year Edition"},
                {"id":3,"name":"LEGO® Builder’s Journey 2 (2021) Deluxe"}
            ]"#,
            calls: std::cell::Cell::new(0),
        };
        assert_eq!(
            match_title(
                &transport,
                "fixture-key",
                "LEGO? Builder's Journey 2 (2021) Game of the Year Edition",
            ),
            Ok(Some(2))
        );
        assert_eq!(transport.calls.get(), 1);
    }

    #[test]
    fn fallback_declines_ambiguous_matches_and_different_editions() {
        for rows in [
            r#"[{"id":1,"name":"Apex Legends™"},{"id":2,"name":"Apex Legends"}]"#,
            r#"[{"id":1,"name":"Apex Legends Remastered"}]"#,
        ] {
            let transport = OneAutocomplete {
                path: "/api/v2/search/autocomplete/apex%20legends",
                rows,
                calls: std::cell::Cell::new(0),
            };
            assert_eq!(
                match_title(&transport, "fixture-key", "Apex Legends?"),
                Ok(None)
            );
            assert_eq!(transport.calls.get(), 1);
        }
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
