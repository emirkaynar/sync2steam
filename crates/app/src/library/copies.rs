//! Store copy links and launch priority, scoped to one Steam profile.
#[cfg(any(test, all(feature = "desktop", any(windows, target_arch = "wasm32"))))]
pub(super) mod matching;
#[cfg(any(test, all(feature = "desktop", any(windows, target_arch = "wasm32"))))]
use std::fs::{self, OpenOptions};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::ErrorKind,
};

use serde::{Deserialize, Serialize};
#[cfg(any(test, all(feature = "desktop", any(windows, target_arch = "wasm32"))))]
use sync2steam_core::StoreProductId;
#[cfg(all(feature = "desktop", any(windows, target_arch = "wasm32")))]
use sync2steam_core::{InstallationState, Product};
use sync2steam_stores::{epic::EpicId, gog::GogId};

use crate::{settings::Settings, state, workspace::Workspace};

const MAX_COPY_SETTINGS: usize = 16 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub(crate) enum StoreFirst {
    Epic,
    Xbox,
    #[default]
    Gog,
}

impl StoreFirst {
    pub(crate) fn store(self) -> &'static str {
        match self {
            Self::Epic => "epic",
            Self::Xbox => "xbox",
            Self::Gog => "gog",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CopyLink {
    other: String,
    pub(crate) pin: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    additional: BTreeSet<String>,
}

impl CopyLink {
    pub(crate) fn alternates(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.other.as_str()).chain(self.additional.iter().map(String::as_str))
    }

    pub(crate) fn members<'a>(&'a self, anchor: &'a str) -> impl Iterator<Item = &'a str> {
        std::iter::once(anchor).chain(self.alternates())
    }

    pub(crate) fn contains_alternate(&self, id: &str) -> bool {
        self.other == id || self.additional.contains(id)
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CopyPreferences {
    pub(crate) first: StoreFirst,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    second: Option<StoreFirst>,
    pub(crate) prefer_installed: bool,
    pub(crate) links: BTreeMap<String, CopyLink>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    separated: BTreeSet<(String, String)>,
}

impl Default for CopyPreferences {
    fn default() -> Self {
        Self {
            first: StoreFirst::Gog,
            second: None,
            prefer_installed: true,
            links: BTreeMap::new(),
            separated: BTreeSet::new(),
        }
    }
}

impl CopyPreferences {
    #[cfg(any(test, all(feature = "desktop", any(windows, target_arch = "wasm32"))))]
    pub(crate) fn kept_separate(&self, first: &str, second: &str) -> bool {
        self.separated.contains(&pair_key(first, second))
    }

    #[cfg(any(test, all(feature = "desktop", any(windows, target_arch = "wasm32"))))]
    pub(crate) fn link_for(&self, id: &str) -> Option<(&str, &CopyLink)> {
        self.links.iter().find_map(|(anchor, link)| {
            (anchor == id || link.contains_alternate(id)).then_some((anchor.as_str(), link))
        })
    }

    #[cfg(any(test, all(feature = "desktop", any(windows, target_arch = "wasm32"))))]
    pub(crate) fn link(
        &mut self,
        anchor: &StoreProductId,
        other: &StoreProductId,
    ) -> Result<(), String> {
        let (anchor, other) = (anchor.as_str(), other.as_str());
        if self.link_for(other).is_some() {
            return Err("This copy already belongs to a linked game.".into());
        }
        let existing = self.link_for(anchor);
        let (anchor, members) = existing.map_or_else(
            || (anchor.to_owned(), vec![anchor.to_owned()]),
            |(anchor, link)| {
                (
                    anchor.to_owned(),
                    link.members(anchor).map(str::to_owned).collect(),
                )
            },
        );
        if members.iter().any(|member| !valid_pair(member, other)) {
            return Err("Choose a copy from a store that isn’t already linked.".into());
        }
        for member in members {
            self.separated.remove(&pair_key(&member, other));
        }
        self.add_alternate(&anchor, other);
        Ok(())
    }

    #[cfg(any(test, all(feature = "desktop", any(windows, target_arch = "wasm32"))))]
    fn add_alternate(&mut self, anchor: &str, other: &str) {
        if let Some(link) = self.links.get_mut(anchor) {
            link.additional.insert(other.to_owned());
        } else {
            self.links.insert(
                anchor.to_owned(),
                CopyLink {
                    other: other.to_owned(),
                    pin: None,
                    additional: BTreeSet::new(),
                },
            );
        }
    }

    #[cfg(all(feature = "desktop", any(windows, target_arch = "wasm32")))]
    pub(crate) fn reanchor(&mut self, from: &str, to: &str) {
        if from == to {
            return;
        }
        let Some(link) = self.links.remove(from) else {
            return;
        };
        let mut others = link.members(from).filter(|id| *id != to).map(str::to_owned);
        let other = others.next().expect("a linked group has multiple copies");
        let additional = others.collect();
        self.links.insert(
            to.to_owned(),
            CopyLink {
                other,
                pin: link.pin,
                additional,
            },
        );
    }

    #[cfg(any(test, all(feature = "desktop", any(windows, target_arch = "wasm32"))))]
    pub(crate) fn unlink(&mut self, anchor: &str) {
        if let Some(link) = self.links.remove(anchor) {
            let members: Vec<_> = link.members(anchor).collect();
            for (index, first) in members.iter().enumerate() {
                for second in &members[index + 1..] {
                    self.separated.insert(pair_key(first, second));
                }
            }
        }
    }

    #[cfg(any(test, all(feature = "desktop", windows)))]
    fn link_matches(&mut self, managed: &BTreeSet<&str>, groups: &[Vec<StoreProductId>]) -> bool {
        let mut saved_anchors = self
            .links
            .iter()
            .flat_map(|(anchor, link)| {
                link.members(anchor)
                    .map(|id| (id.to_owned(), anchor.to_owned()))
            })
            .collect::<BTreeMap<_, _>>();
        let mut changed = false;
        for group in groups {
            let members: BTreeSet<_> = group.iter().map(StoreProductId::as_str).collect();
            let mut managed_members = members.iter().copied().filter(|id| managed.contains(id));
            let managed_anchor = managed_members.next();
            if managed_members.next().is_some()
                || members.iter().any(|first| {
                    members
                        .iter()
                        .any(|second| self.kept_separate(first, second))
                })
            {
                continue;
            }
            let mut anchors = members
                .iter()
                .filter_map(|id| saved_anchors.get(*id).map(String::as_str))
                .collect::<BTreeSet<_>>();
            let existing = anchors.pop_first();
            if !anchors.is_empty() {
                continue;
            }
            if let Some(anchor) = existing
                && (managed_anchor.is_some_and(|id| id != anchor)
                    || self.links[anchor]
                        .members(anchor)
                        .any(|id| !members.contains(id)))
            {
                continue;
            }
            let anchor = existing
                .or(managed_anchor)
                .unwrap_or(group[0].as_str())
                .to_owned();
            for other in members.into_iter().filter(|id| *id != anchor) {
                if !saved_anchors.contains_key(other) {
                    self.add_alternate(&anchor, other);
                    saved_anchors.insert(other.to_owned(), anchor.clone());
                    changed = true;
                }
            }
            saved_anchors.insert(anchor.clone(), anchor);
        }
        changed
    }

    pub(crate) fn store_order(&self) -> [StoreFirst; 3] {
        let default = [StoreFirst::Gog, StoreFirst::Epic, StoreFirst::Xbox];
        let mut remaining = default.into_iter().filter(|store| *store != self.first);
        let next = remaining.next().expect("three copy stores");
        let last = remaining.next().expect("three copy stores");
        if self.second == Some(last) {
            [self.first, last, next]
        } else {
            [self.first, next, last]
        }
    }

    #[cfg(all(feature = "desktop", any(windows, target_arch = "wasm32")))]
    pub(crate) fn set_store_order(&mut self, order: [StoreFirst; 3]) {
        self.first = order[0];
        self.second = None;
        if self.store_order() != order {
            self.second = Some(order[1]);
        }
    }

    fn validate(self) -> Result<Self, String> {
        if self.second == Some(self.first)
            || self
                .separated
                .iter()
                .any(|(first, second)| !valid_pair(first, second) || first >= second)
        {
            return Err("The saved game-copy preferences are invalid.".into());
        }
        let mut members = BTreeSet::new();
        for (anchor, link) in &self.links {
            let mut stores = BTreeSet::new();
            let valid = link.members(anchor).all(|id| {
                product_store(id).is_some_and(|store| stores.insert(store)) && members.insert(id)
            });
            if !valid
                || link
                    .pin
                    .as_deref()
                    .is_some_and(|pin| pin != anchor && !link.contains_alternate(pin))
            {
                return Err("The saved game-copy links are invalid.".into());
            }
        }
        Ok(self)
    }

    pub(crate) fn preferred<'a, T>(
        &self,
        candidates: impl IntoIterator<Item = Candidate<'a, T>>,
    ) -> Option<Candidate<'a, T>> {
        let order = self.store_order();
        candidates
            .into_iter()
            .filter(|copy| copy.action.is_some())
            .min_by_key(|copy| {
                (
                    !(self.prefer_installed && copy.installed),
                    order
                        .iter()
                        .position(|store| {
                            copy.id
                                .split_once(':')
                                .is_some_and(|(id, _)| id == store.store())
                        })
                        .unwrap_or(3),
                    copy.id,
                )
            })
    }
}

pub(crate) struct Candidate<'a, T> {
    pub(crate) id: &'a str,
    pub(crate) installed: bool,
    pub(crate) action: Option<T>,
}

fn product_store(id: &str) -> Option<&str> {
    let (store, raw) = id.split_once(':')?;
    let valid = match store {
        "epic" => EpicId::parse(id).is_some(),
        "gog" => GogId::parse(id).is_some(),
        "xbox" => sync2steam_stores::xbox::valid_product_id(raw),
        _ => false,
    };
    valid.then_some(store)
}

fn valid_pair(first: &str, second: &str) -> bool {
    matches!((product_store(first), product_store(second)), (Some(a), Some(b)) if a != b)
}

#[cfg(any(test, all(feature = "desktop", any(windows, target_arch = "wasm32"))))]
fn pair_key(first: &str, second: &str) -> (String, String) {
    if first < second {
        (first.to_owned(), second.to_owned())
    } else {
        (second.to_owned(), first.to_owned())
    }
}

impl Workspace {
    #[cfg(any(test, all(feature = "desktop", windows)))]
    pub(crate) fn link_matching_copies(
        &self,
        settings: &Settings,
        profile: u32,
        saved: &CopyPreferences,
        pairs: &[Vec<StoreProductId>],
        managed: &[sync2steam_steam::ManagedShortcut],
    ) -> Result<CopyPreferences, String> {
        let managed = managed
            .iter()
            .map(|shortcut| shortcut.source_id.as_str())
            .collect();
        let mut updated = saved.clone();
        if updated.link_matches(&managed, pairs) {
            self.log_operation("Link matching game copies", || {
                self.save_copy_preferences(settings, profile, saved, updated)
            })
        } else {
            Ok(updated)
        }
    }
    pub(crate) fn validate_copy_additions<'a>(
        &self,
        settings: &Settings,
        profile: u32,
        additions: impl Iterator<Item = &'a str>,
    ) -> Result<(), String> {
        let mut additions = additions.peekable();
        if additions.peek().is_none() {
            return Ok(());
        }
        let preferences = self.copy_preferences(settings, profile)?;
        let alternates: BTreeSet<_> = preferences
            .links
            .values()
            .flat_map(CopyLink::alternates)
            .collect();
        if additions.any(|id| alternates.contains(id)) {
            return Err("This copy is linked to another game. Add the shared entry or unlink the copies first.".into());
        }
        Ok(())
    }

    pub(crate) fn copy_preferences(
        &self,
        settings: &Settings,
        profile: u32,
    ) -> Result<CopyPreferences, String> {
        let path = self.profile_state_file(settings, profile, "game-copies.json")?;
        match state::read_file(&path, MAX_COPY_SETTINGS) {
            Ok(bytes) => serde_json::from_slice::<CopyPreferences>(&bytes)
                .map_err(|_| "Couldn’t read game-copy preferences.".to_owned())?
                .validate(),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(CopyPreferences::default()),
            Err(_) => Err("Couldn’t read game-copy preferences.".into()),
        }
    }

    #[cfg(any(test, all(feature = "desktop", any(windows, target_arch = "wasm32"))))]
    pub(crate) fn save_copy_preferences(
        &self,
        settings: &Settings,
        profile: u32,
        expected: &CopyPreferences,
        replacement: CopyPreferences,
    ) -> Result<CopyPreferences, String> {
        let save = || self.save_copy_preferences_locked(settings, profile, expected, replacement);
        #[cfg(windows)]
        return self.with_background_policy_lock(save);
        #[cfg(not(windows))]
        save()
    }

    #[cfg(any(test, all(feature = "desktop", any(windows, target_arch = "wasm32"))))]
    fn save_copy_preferences_locked(
        &self,
        settings: &Settings,
        profile: u32,
        expected: &CopyPreferences,
        replacement: CopyPreferences,
    ) -> Result<CopyPreferences, String> {
        let replacement = replacement.validate()?;
        let path = self.profile_state_file(settings, profile, "game-copies.json")?;
        let lock = path.with_extension("lock");
        state::safe_path(&lock).map_err(|_| "Game-copy settings path is unavailable.")?;
        fs::create_dir_all(
            lock.parent()
                .ok_or("Game-copy settings path is unavailable.")?,
        )
        .map_err(|_| "Couldn’t create game-copy settings.")?;
        state::safe_path(&lock).map_err(|_| "Game-copy settings path is unavailable.")?;
        let guard = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(lock)
            .map_err(|_| "Couldn’t open game-copy settings.")?;
        guard
            .try_lock()
            .map_err(|_| "Game-copy settings are being edited. Try again.")?;
        if self.copy_preferences(settings, profile)? != *expected {
            return Err("Game-copy settings changed. Refresh and try again.".into());
        }
        let managed = self.managed(settings, profile)?;
        for (anchor, link) in &replacement.links {
            let previous = expected.links.get(anchor);
            if link.alternates().any(|id| {
                !previous.is_some_and(|previous| previous.contains_alternate(id))
                    && managed.iter().any(|shortcut| shortcut.source_id == id)
            }) {
                return Err("Another copy has a managed Steam shortcut. Remove that shortcut before linking.".into());
            }
        }
        let bytes =
            serde_json::to_vec(&replacement).map_err(|_| "Couldn’t save game-copy settings.")?;
        if bytes.len() > MAX_COPY_SETTINGS {
            return Err("Game-copy settings are too large to save.".into());
        }
        state::write_file(&path, &bytes).map_err(|_| "Couldn’t save game-copy settings.")?;
        Ok(replacement)
    }
}

#[cfg(all(feature = "desktop", any(windows, target_arch = "wasm32")))]
pub(crate) fn displayed_installation(
    preferences: &CopyPreferences,
    first: &Product,
    others: &[&Product],
) -> InstallationState {
    let pin = preferences
        .links
        .get(first.id.as_str())
        .and_then(|link| link.pin.as_deref());
    let products = || std::iter::once(first).chain(others.iter().copied());
    if let Some(pin) = pin {
        return products()
            .find(|product| product.id.as_str() == pin)
            .map_or(InstallationState::Unknown, |product| product.installation);
    }
    preferred_product(preferences, products(), None)
        .map_or(first.installation, |product| product.installation)
}

#[cfg(all(feature = "desktop", any(windows, target_arch = "wasm32")))]
pub(super) fn preferred_product<'a>(
    preferences: &CopyPreferences,
    products: impl Iterator<Item = &'a Product>,
    pin: Option<&str>,
) -> Option<&'a Product> {
    let mut copies = products.map(|product| Candidate {
        id: product.id.as_str(),
        installed: product.installation == InstallationState::Installed,
        action: matches!(
            product.installation,
            InstallationState::Installed | InstallationState::NotInstalled
        )
        .then_some(product),
    });
    if let Some(pin) = pin {
        return copies
            .find(|copy| copy.id == pin)
            .and_then(|copy| copy.action);
    }
    preferences.preferred(copies).and_then(|copy| copy.action)
}

#[cfg(test)]
mod tests {
    use super::*;
    use matching::{automatic_pairs, product};

    #[test]
    fn matching_copies_link_once_and_preserve_existing_shortcuts_and_unlink_decisions() {
        const EPIC: &str = "epic:fixture:item:app";
        const GOG: &str = "gog:1234";
        let epic = product("epic", "fixture:item:app", "Lantern Keep™");
        let gog = product("gog", "1234", "Lantern Keep");
        let pairs = automatic_pairs(&[epic.clone(), gog.clone()]);
        let mut preferences = CopyPreferences::default();
        assert!(!preferences.link_matches(
            &BTreeSet::new(),
            &automatic_pairs(std::slice::from_ref(&epic))
        ));
        assert!(!preferences.link_matches(&[EPIC, GOG].into(), &pairs));
        assert!(preferences.link_matches(&[GOG].into(), &pairs));
        assert_eq!(preferences.links[GOG].other, EPIC);
        assert!(!preferences.link_matches(&[GOG].into(), &pairs));
        preferences.unlink(GOG);
        let saved = serde_json::to_vec(&preferences).unwrap();
        let mut preferences: CopyPreferences = serde_json::from_slice(&saved).unwrap();
        assert!(!preferences.link_matches(&BTreeSet::new(), &pairs));
        assert!(preferences.links.is_empty());
        preferences.link(&epic.id, &gog.id).unwrap();
        assert!(preferences.separated.is_empty());
    }

    #[test]
    fn existing_manual_link_does_not_make_an_ambiguous_title_unique() {
        let epic = product("epic", "fixture:one:release", "Lantern Keep");
        let extra = product("epic", "fixture:two:release", "Lantern Keep™");
        let gog = product("gog", "1234", "Lantern Keep");
        let pinned = product("gog", "1235", "Lantern Keep Deluxe");
        let mut preferences = CopyPreferences::default();
        preferences.link(&epic.id, &pinned.id).unwrap();
        preferences.links.get_mut(epic.id.as_str()).unwrap().pin = Some(pinned.id.to_string());
        let saved = preferences.clone();
        let pairs = automatic_pairs(&[epic.clone(), extra, gog.clone(), pinned]);
        assert!(!preferences.link_matches(&BTreeSet::new(), &pairs));
        assert!(!preferences.link_matches(&BTreeSet::new(), &automatic_pairs(&[epic, gog])));
        assert_eq!(preferences, saved);
    }

    #[test]
    fn matching_third_copy_retains_the_managed_anchor_and_pin() {
        let epic = product("epic", "fixture:item:release", "Lantern Keep");
        let gog = product("gog", "1234", "Lantern Keep");
        let xbox = product("xbox", "ABCD12345678", "Lantern Keep™");
        let mut preferences = CopyPreferences::default();
        preferences.link(&gog.id, &epic.id).unwrap();
        preferences.links.get_mut(gog.id.as_str()).unwrap().pin = Some(epic.id.to_string());

        let groups = automatic_pairs(&[epic.clone(), gog.clone(), xbox.clone()]);
        assert!(!preferences.link_matches(&[gog.id.as_str(), xbox.id.as_str()].into(), &groups));
        assert!(preferences.link_matches(&[gog.id.as_str()].into(), &groups));
        let link = &preferences.links[gog.id.as_str()];
        assert_eq!(link.pin.as_deref(), Some(epic.id.as_str()));
        assert_eq!(
            link.alternates().collect::<Vec<_>>(),
            [epic.id.as_str(), xbox.id.as_str()]
        );
        assert!(preferences.clone().validate().is_ok());
        preferences.unlink(gog.id.as_str());
        assert!(!preferences.link_matches(&BTreeSet::new(), &groups));
        assert!(preferences.kept_separate(epic.id.as_str(), xbox.id.as_str()));
    }

    #[test]
    fn old_profiles_keep_their_top_two_stores_and_default_xbox_to_last() {
        let data = r#"{"first":"Epic","prefer_installed":true,"links":{"epic:fixture:item:release":{"other":"gog:1234","pin":"gog:1234"}}}"#;
        let saved = serde_json::from_str::<CopyPreferences>(data)
            .unwrap()
            .validate()
            .unwrap();
        assert_eq!(
            saved.store_order(),
            [StoreFirst::Epic, StoreFirst::Gog, StoreFirst::Xbox]
        );
        assert_eq!(saved.links.len(), 1);
    }

    #[test]
    fn explicit_second_store_beats_third_and_installed_first_beats_order() {
        let mut preferences = CopyPreferences {
            second: Some(StoreFirst::Xbox),
            ..CopyPreferences::default()
        };
        let candidates = || {
            [
                Candidate {
                    id: "gog:1234",
                    installed: false,
                    action: None,
                },
                Candidate {
                    id: "epic:fixture:item:release",
                    installed: true,
                    action: Some("Epic"),
                },
                Candidate {
                    id: "xbox:ABCD12345678",
                    installed: false,
                    action: Some("Xbox"),
                },
            ]
        };
        assert_eq!(
            preferences.preferred(candidates()).unwrap().action,
            Some("Epic")
        );
        preferences.prefer_installed = false;
        assert_eq!(
            preferences.preferred(candidates()).unwrap().action,
            Some("Xbox")
        );
    }

    #[test]
    fn copy_links_are_profile_scoped_and_preferences_do_not_change_shortcuts() {
        let roots =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/fixture-tmp");
        fs::create_dir_all(&roots).unwrap();
        let directory = tempfile::tempdir_in(roots.canonicalize().unwrap()).unwrap();
        let steam_root = directory.path().join("Steam");
        for profile in [42, 43] {
            fs::create_dir_all(steam_root.join(format!("userdata/{profile}/config"))).unwrap();
        }
        fs::write(steam_root.join("steam.exe"), []).unwrap();
        let workspace = Workspace {
            root: directory.path().join("State"),
        };
        let settings = Settings {
            steam_root: steam_root.clone(),
            ..Settings::default()
        };
        let previous = CopyPreferences::default();
        let mut current = previous.clone();
        let epic = StoreProductId::new("epic", "store:item:release").unwrap();
        let gog = StoreProductId::new("gog", "1200000001").unwrap();
        current.link(&epic, &gog).unwrap();
        assert!(current.link(&gog, &epic).is_err());
        workspace
            .save_copy_preferences(&settings, 42, &previous, current.clone())
            .unwrap();
        assert_eq!(workspace.copy_preferences(&settings, 43).unwrap(), previous);
        assert_eq!(workspace.copy_preferences(&settings, 42).unwrap(), current);
        assert!(
            workspace
                .validate_copy_additions(&settings, 42, [gog.as_str()].into_iter())
                .is_err()
        );
        assert!(
            workspace
                .validate_copy_additions(&settings, 43, [gog.as_str()].into_iter())
                .is_ok()
        );
        assert!(
            workspace
                .validate_copy_additions(&settings, 42, [epic.as_str()].into_iter())
                .is_ok()
        );

        let mut pinned = current.clone();
        pinned.links.get_mut(epic.as_str()).unwrap().pin = Some(gog.to_string());
        pinned.first = StoreFirst::Epic;
        workspace
            .save_copy_preferences(&settings, 42, &current, pinned.clone())
            .unwrap();
        assert!(
            workspace
                .save_copy_preferences(&settings, 42, &current, previous)
                .is_err()
        );
        assert_eq!(workspace.copy_preferences(&settings, 42).unwrap(), pinned);
        assert!(!steam_root.join("userdata/42/config/shortcuts.vdf").exists());
        let new_epic = product("epic", "fixture:other:release", "Lantern Keep II?");
        let new_gog = product("gog", "1236", "Lantern Keep 2");
        let pairs = automatic_pairs(&[new_epic.clone(), new_gog.clone()]);
        let default = workspace.copy_preferences(&settings, 43).unwrap();
        let automatic = workspace
            .link_matching_copies(&settings, 43, &default, &pairs, &[])
            .unwrap();
        assert_eq!(
            automatic.links[new_epic.id.as_str()].other,
            new_gog.id.as_str()
        );
        assert_eq!(
            workspace.copy_preferences(&settings, 43).unwrap(),
            automatic
        );
        assert_eq!(workspace.copy_preferences(&settings, 42).unwrap(), pinned);
        assert!(!steam_root.join("userdata/43/config/shortcuts.vdf").exists());
    }

    #[test]
    fn preference_uses_only_available_copies_and_respects_installation_priority() {
        let mut preferences = CopyPreferences::default();
        let candidates = |gog, epic, epic_installed| {
            [
                Candidate {
                    id: "gog:1",
                    installed: false,
                    action: gog,
                },
                Candidate {
                    id: "epic:store:item:release",
                    installed: epic_installed,
                    action: epic,
                },
            ]
        };
        assert_eq!(
            preferences
                .preferred(candidates(Some("install GOG"), Some("play Epic"), true))
                .unwrap()
                .action,
            Some("play Epic")
        );
        assert_eq!(
            preferences
                .preferred(candidates(Some("install GOG"), Some("install Epic"), false))
                .unwrap()
                .action,
            Some("install GOG")
        );
        preferences.prefer_installed = false;
        assert_eq!(
            preferences
                .preferred(candidates(Some("install GOG"), Some("play Epic"), true))
                .unwrap()
                .action,
            Some("install GOG")
        );
        assert_eq!(
            preferences
                .preferred(candidates(None, Some("play Epic"), true))
                .unwrap()
                .action,
            Some("play Epic")
        );
        assert!(
            preferences
                .preferred(candidates(None::<&str>, None, false))
                .is_none()
        );
    }
}
