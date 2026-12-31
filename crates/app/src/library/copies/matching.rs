//! Compare titles from the current local inventory.

use std::collections::{BTreeMap, BTreeSet};

use sync2steam_core::{Product, StoreProductId};

use crate::title::{clean_title, numeral_forms, presentation};

pub(in crate::library) fn automatic_pairs(products: &[Product]) -> Vec<Vec<StoreProductId>> {
    let mut by_title = BTreeMap::<_, [BTreeSet<_>; 3]>::new();
    for product in products {
        let store = match product.id.store() {
            "epic" => 0,
            "gog" => 1,
            "xbox"
                if product.evidence != sync2steam_core::ProductEvidence::GamePassCatalog
                    || product.installation == sync2steam_core::InstallationState::Installed =>
            {
                2
            }
            _ => continue,
        };
        let key = product_key(product);
        if !key.is_empty() {
            by_title.entry(key).or_default()[store].insert(&product.id);
        }
    }
    by_title
        .into_values()
        .filter(|stores| stores.iter().all(|products| products.len() <= 1))
        .map(|stores| stores.into_iter().flatten().cloned().collect::<Vec<_>>())
        .filter(|group| group.len() >= 2)
        .collect()
}

fn product_key(product: &Product) -> String {
    title_key(&presentation(&product.id, &product.title))
}

fn title_key(title: &str) -> String {
    numeral_forms(title, &clean_title(title)).0
}

mod suggestions {
    use super::*;

    #[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
    enum Rank {
        Exact,
        Edition,
        ExtendedTitle,
        Spelling,
    }

    pub(in crate::library) fn candidates<'a>(
        current: &Product,
        query: &str,
        products: impl Iterator<Item = &'a Product>,
    ) -> Vec<&'a Product> {
        let target = product_key(current);
        let search = title_key(query);
        let compact_search = search.replace(' ', "");
        let contains_search =
            |key: &str| key.contains(&search) || key.replace(' ', "").contains(&compact_search);
        let mut matches = products
            .filter_map(|product| {
                let key = product_key(product);
                let rank = if search.is_empty() {
                    Some(similarity(&target, &key)?)
                } else {
                    // An explicit search can find any title, including one with no automatic suggestion.
                    if !contains_search(&key) && !contains_search(&title_key(&product.title)) {
                        return None;
                    }
                    similarity(&target, &key)
                };
                Some((search != key, rank.is_none(), rank, key, product))
            })
            .collect::<Vec<_>>();
        matches.sort_unstable_by(
            |(a, b, rank, key, product), (c, d, other_rank, other_key, other)| {
                (a, b, rank, key, &product.id).cmp(&(c, d, other_rank, other_key, &other.id))
            },
        );
        matches
            .into_iter()
            .map(|(_, _, _, _, product)| product)
            .collect()
    }

    fn similarity(first: &str, second: &str) -> Option<Rank> {
        if first.is_empty() || second.is_empty() {
            return None;
        }
        if first == second {
            return Some(Rank::Exact);
        }
        let (first_numbers, first_years) = numbers(first);
        let (second_numbers, second_years) = numbers(second);
        if first_numbers != second_numbers
            || (!first_years.is_empty() && !second_years.is_empty() && first_years != second_years)
        {
            return None;
        }
        if edition_base(first) == edition_base(second) {
            return Some(Rank::Edition);
        }
        let (short, long) = if first.len() <= second.len() {
            (first, second)
        } else {
            (second, first)
        };
        if short.chars().count() >= 5
            && long
                .strip_prefix(short)
                .is_some_and(|suffix| suffix.starts_with(' '))
        {
            return Some(Rank::ExtendedTitle);
        }
        if same_words_with_one_typo(first, second) {
            return Some(Rank::Spelling);
        }
        None
    }

    fn numbers(title: &str) -> (Vec<&str>, Vec<&str>) {
        title
            .split_whitespace()
            .filter(|word| word.bytes().all(|byte| byte.is_ascii_digit()))
            .partition(|word| {
                !word
                    .parse::<u32>()
                    .is_ok_and(|value| (1900..=2099).contains(&value))
            })
    }

    fn edition_base(title: &str) -> &str {
        let without_edition = title.strip_suffix(" edition").unwrap_or(title);
        let Some((base, qualifier)) = without_edition.rsplit_once(' ') else {
            return title;
        };
        match qualifier {
            "remaster" | "remastered" | "remake" | "enhanced" | "definitive" | "complete"
            | "deluxe" | "ultimate" | "goty" | "anniversary" | "legacy" | "gold" | "standard" => {
                base
            }
            _ => title,
        }
    }

    fn same_words_with_one_typo(first: &str, second: &str) -> bool {
        let mut second = second.split_whitespace();
        let mut typo = false;
        for word in first.split_whitespace() {
            let Some(other) = second.next() else {
                return false;
            };
            if word != other {
                if typo || !one_typo(word, other) {
                    return false;
                }
                typo = true;
            }
        }
        typo && second.next().is_none()
    }

    fn one_typo(first: &str, second: &str) -> bool {
        let prefix = first
            .chars()
            .zip(second.chars())
            .take_while(|(a, b)| a == b)
            .count();
        let (a, b) = (first.chars().count(), second.chars().count());
        if a.min(b) < 5 || a.abs_diff(b) > 1 {
            return false;
        }
        let mut first = first.chars().skip(prefix);
        let mut second = second.chars().skip(prefix);
        match a.cmp(&b) {
            std::cmp::Ordering::Greater => first.skip(1).eq(second),
            std::cmp::Ordering::Less => first.eq(second.skip(1)),
            std::cmp::Ordering::Equal => {
                let (a, b) = (first.next(), second.next());
                first.clone().eq(second.clone())
                    || (first.next() == b && second.next() == a && first.eq(second))
            }
        }
    }
}

pub(in crate::library) use suggestions::candidates;

#[cfg(test)]
pub(in crate::library) fn product(store: &str, id: &str, title: &str) -> Product {
    Product {
        id: StoreProductId::new(store, id).unwrap(),
        title: title.to_owned(),
        installation: sync2steam_core::InstallationState::NotInstalled,
        installation_evidence: sync2steam_core::InstallationEvidence::Unknown,
        evidence: sync2steam_core::ProductEvidence::LauncherCache,
        access: sync2steam_core::AccessEvidence::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_title_equivalents_link_with_arbitrary_product_ids() {
        for (first, second) in [
            (
                "Sólstice™ & Co.: The Captain’s Wake II",
                "Solstice and Co - The Captains Wake 2",
            ),
            (
                "Clockwork Harbor? III – Game of the Year Edition",
                " clockwork harbor 3 GOTY ",
            ),
            ("M.A.P. + Atlas® (2026)", "MAP Plus Atlas (2026)"),
            ("星の庭™ ― 遠い空", "星の庭: 遠い空"),
        ] {
            let epic = product("epic", "fixture:scene:release", first);
            let gog = product("gog", "1200000007", second);
            let pair = vec![epic.id.clone(), gog.id.clone()];
            assert_eq!(
                automatic_pairs(&[epic.clone(), gog.clone()]),
                vec![pair.clone()],
                "{first}"
            );
            assert_eq!(automatic_pairs(&[gog, epic]), vec![pair], "{first}");
        }
    }

    #[test]
    fn xbox_platform_labels_do_not_prevent_cross_store_matches() {
        let epic = product("epic", "fixture:one:release", "Lantern Keep II™");
        for title in [
            "Lantern Keep 2 (PC)",
            "Lantern Keep 2 for Windows",
            "Lantern Keep 2 - Windows",
        ] {
            let xbox = product("xbox", "ABCD12345678", title);
            assert_eq!(
                automatic_pairs(&[epic.clone(), xbox.clone()]),
                [vec![epic.id.clone(), xbox.id.clone()]]
            );
            assert_eq!(candidates(&epic, "", [&xbox].into_iter()), [&xbox]);
            assert_eq!(candidates(&epic, title, [&xbox].into_iter()), [&xbox]);
        }
    }

    #[test]
    fn edition_and_modern_warfare_numerals_remain_distinct() {
        let epic = product("epic", "fixture:one:release", "Lantern Keep");
        let xbox = product("xbox", "ABCD12345678", "Lantern Keep Deluxe (PC)");
        assert!(automatic_pairs(&[epic.clone(), xbox.clone()]).is_empty());
        assert_eq!(candidates(&epic, "", [&xbox].into_iter()), [&xbox]);

        for (roman, arabic) in [("II", "2"), ("III", "3")] {
            let modern = format!("Call of Duty®: Modern Warfare {roman}");
            let epic = product("epic", "fixture:one:release", &modern);
            let xbox = product("xbox", "ABCD12345678", &format!("{modern} (PC)"));
            let original = product(
                "xbox",
                "ABCD12345679",
                &format!("Call of Duty: Modern Warfare {arabic} (PC)"),
            );
            assert_eq!(
                automatic_pairs(&[epic.clone(), xbox.clone(), original.clone()]),
                [vec![epic.id.clone(), xbox.id.clone()]]
            );
            assert_eq!(
                candidates(&epic, "", [&original, &xbox].into_iter()),
                [&xbox]
            );
        }
    }

    #[test]
    fn ambiguities_require_a_choice_and_other_stores_do_not_count() {
        let epic = product("epic", "fixture:one:release", "Starlight Harbor");
        let gog = product("gog", "10", "Starlight Harbor™");
        let same_store = product("epic", "fixture:two:release", "Starlight Harbor©");
        let another_copy = product("gog", "11", "Starlight Harbor!");
        let other_store = product("other", "12", "Starlight Harbor!");
        assert_eq!(
            automatic_pairs(&[epic.clone(), gog.clone(), other_store]).len(),
            1
        );
        assert!(automatic_pairs(&[epic.clone(), gog.clone(), same_store]).is_empty());
        assert!(automatic_pairs(&[epic, gog, another_copy]).is_empty());
    }

    #[test]
    fn uninstalled_game_pass_catalog_entries_do_not_join_automatic_groups() {
        use sync2steam_core::{InstallationState, ProductEvidence};
        let epic = product("epic", "fixture:item:release", "Lantern Keep");
        let gog = product("gog", "1234", "Lantern Keep");
        let mut xbox = product("xbox", "ABCD12345678", "Lantern Keep");
        xbox.evidence = ProductEvidence::GamePassCatalog;
        assert_eq!(
            automatic_pairs(&[epic.clone(), gog.clone(), xbox.clone()])[0].len(),
            2
        );
        assert!(automatic_pairs(&[epic.clone(), xbox.clone()]).is_empty());
        xbox.installation = InstallationState::Installed;
        assert_eq!(automatic_pairs(&[epic, gog, xbox])[0].len(), 3);
    }

    #[test]
    fn ranks_related_titles_without_automatically_joining_them() {
        let current = product(
            "epic",
            "fixture:one:release",
            "Clockwork Harbor II Remastered",
        );
        let others = [
            product("gog", "1", "Clockwrok Harbor 2 Remastered"),
            product("gog", "2", "Clockwork Harbor 2 Remastered: North Passage"),
            product("gog", "3", "Clockwork Harbor II Legacy Edition"),
            product("gog", "4", "Clockwork Harbor 3 Remastered"),
            product("gog", "5", "Clockwork Harbor Remastered"),
            product("gog", "6", "Clockwork Harbor II Remastered (2020)"),
        ];
        let ids = |results: Vec<&Product>| {
            results
                .into_iter()
                .map(|item| item.id.clone())
                .collect::<Vec<_>>()
        };
        for products in [
            others.iter().collect::<Vec<_>>(),
            others.iter().rev().collect(),
        ] {
            assert_eq!(
                ids(candidates(&current, "", products.into_iter())),
                [2, 5, 1, 0].map(|index| others[index].id.clone())
            );
        }
        assert_eq!(
            ids(candidates(&current, "harbor iii", others.iter())),
            [others[3].id.clone()]
        );
        assert!(
            others
                .iter()
                .all(|other| automatic_pairs(&[current.clone(), other.clone()]).is_empty())
        );
    }

    #[test]
    fn conflicting_years_subtitles_and_word_boundaries_stay_distinct() {
        for (first, second) in [
            ("Clockwork Harbor (1998)", "Clockwork Harbor (2020)"),
            (
                "Clockwork Harbor: North Passage",
                "Clockwork Harbor: South Passage",
            ),
            ("Red Wood", "Redwood"),
            ("???", "!"),
            ("Before I Returned", "Before 1 Returned"),
        ] {
            let epic = product("epic", "fixture:one:release", first);
            let gog = product("gog", "1", second);
            assert!(
                automatic_pairs(&[epic.clone(), gog.clone()]).is_empty(),
                "{first}"
            );
            assert!(
                candidates(&epic, "", [&gog].into_iter()).is_empty(),
                "{first}"
            );
        }
    }

    #[test]
    fn explicit_search_can_ignore_word_boundaries() {
        let epic = product("epic", "fixture:one:release", "Red Wood");
        let gog = product("gog", "1", "Redwood");
        assert_eq!(candidates(&epic, "Red Wood", [&gog].into_iter()), [&gog]);
        assert!(automatic_pairs(&[epic, gog]).is_empty());
    }
}
