//! Epic/GOG copy links and launch priority, scoped to one Steam profile.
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
    #[default]
    Gog,
}

impl StoreFirst {
    pub(crate) fn store(self) -> &'static str {
        match self {
            Self::Epic => "epic",
            Self::Gog => "gog",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CopyLink {
    pub(crate) other: String,
    pub(crate) pin: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CopyPreferences {
    pub(crate) first: StoreFirst,
    pub(crate) prefer_installed: bool,
    pub(crate) links: BTreeMap<String, CopyLink>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    separated: BTreeSet<(String, String)>,
}

impl Default for CopyPreferences {
    fn default() -> Self {
        Self {
            first: StoreFirst::Gog,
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
            (anchor == id || link.other == id).then_some((anchor.as_str(), link))
        })
    }

    #[cfg(any(test, all(feature = "desktop", any(windows, target_arch = "wasm32"))))]
    pub(crate) fn link(
        &mut self,
        anchor: &StoreProductId,
        other: &StoreProductId,
    ) -> Result<(), String> {
        if self.link_for(anchor.as_str()).is_some() || self.link_for(other.as_str()).is_some() {
            return Err("One of these copies is already linked.".into());
        }
        if !valid_pair(anchor.as_str(), other.as_str()) {
            return Err("Choose one Epic copy and one GOG copy.".into());
        }
        self.separated
            .remove(&pair_key(anchor.as_str(), other.as_str()));
        self.links.insert(
            anchor.to_string(),
            CopyLink {
                other: other.to_string(),
                pin: None,
            },
        );
        Ok(())
    }

    #[cfg(any(test, all(feature = "desktop", any(windows, target_arch = "wasm32"))))]
    pub(crate) fn unlink(&mut self, anchor: &str) {
        if let Some(link) = self.links.remove(anchor) {
            self.separated.insert(pair_key(anchor, &link.other));
        }
    }

    #[cfg(any(test, all(feature = "desktop", windows)))]
    fn link_matches(
        &mut self,
        managed: &BTreeSet<&str>,
        pairs: &[(StoreProductId, StoreProductId)],
    ) -> bool {
        let mut linked = self
            .links
            .iter()
            .flat_map(|(anchor, link)| [anchor.clone(), link.other.clone()])
            .collect::<BTreeSet<_>>();
        let mut changed = false;
        for (epic, gog) in pairs {
            let (epic, gog) = (epic.as_str(), gog.as_str());
            if linked.contains(epic)
                || linked.contains(gog)
                || (managed.contains(epic) && managed.contains(gog))
                || self.kept_separate(epic, gog)
            {
                continue;
            }
            let (anchor, other) = if managed.contains(gog) {
                (gog, epic)
            } else {
                (epic, gog)
            };
            self.links.insert(
                anchor.to_owned(),
                CopyLink {
                    other: other.to_owned(),
                    pin: None,
                },
            );
            linked.insert(anchor.to_owned());
            linked.insert(other.to_owned());
            changed = true;
        }
        changed
    }

    fn validate(self) -> Result<Self, String> {
        if self
            .separated
            .iter()
            .any(|(epic, gog)| EpicId::parse(epic).is_none() || GogId::parse(gog).is_none())
        {
            return Err("The saved game-copy exclusions are invalid.".into());
        }
        let mut members = BTreeSet::new();
        for (anchor, link) in &self.links {
            if !valid_pair(anchor, &link.other)
                || !members.insert(anchor)
                || !members.insert(&link.other)
                || link
                    .pin
                    .as_ref()
                    .is_some_and(|pin| pin != anchor && pin != &link.other)
            {
                return Err("The saved game-copy links are invalid.".into());
            }
        }
        Ok(self)
    }

    pub(crate) fn preferred<'a, T>(
        &self,
        candidates: [Candidate<'a, T>; 2],
    ) -> Option<Candidate<'a, T>> {
        candidates
            .into_iter()
            .filter(|copy| copy.action.is_some())
            .max_by_key(|copy| {
                (
                    self.prefer_installed && copy.installed,
                    copy.id
                        .split_once(':')
                        .is_some_and(|(store, _)| store == self.first.store()),
                )
            })
    }
}

pub(crate) struct Candidate<'a, T> {
    pub(crate) id: &'a str,
    pub(crate) installed: bool,
    pub(crate) action: Option<T>,
}

fn valid_pair(first: &str, second: &str) -> bool {
    (EpicId::parse(first).is_some() && GogId::parse(second).is_some())
        || (GogId::parse(first).is_some() && EpicId::parse(second).is_some())
}

#[cfg(any(test, all(feature = "desktop", any(windows, target_arch = "wasm32"))))]
fn pair_key(first: &str, second: &str) -> (String, String) {
    let (epic, gog) = if first.starts_with("epic:") {
        (first, second)
    } else {
        (second, first)
    };
    (epic.to_owned(), gog.to_owned())
}

impl Workspace {
    #[cfg(any(test, all(feature = "desktop", windows)))]
    pub(crate) fn link_matching_copies(
        &self,
        settings: &Settings,
        profile: u32,
        saved: &CopyPreferences,
        pairs: &[(StoreProductId, StoreProductId)],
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
            .map(|link| link.other.as_str())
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
            if expected
                .links
                .get(anchor)
                .is_some_and(|current| current.other == link.other)
            {
                continue;
            }
            if managed
                .iter()
                .any(|shortcut| shortcut.source_id == link.other)
            {
                return Err("The second copy has a managed Steam shortcut. Remove that shortcut before linking.".into());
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
    other: &Product,
) -> InstallationState {
    let pin = preferences
        .links
        .get(first.id.as_str())
        .and_then(|link| link.pin.as_deref());
    if let Some(pin) = pin {
        return if pin == first.id.as_str() {
            first.installation
        } else {
            other.installation
        };
    }
    preferred_product(preferences, Some(first), Some(other), None)
        .map_or(first.installation, |product| product.installation)
}

#[cfg(all(feature = "desktop", any(windows, target_arch = "wasm32")))]
pub(crate) fn preferred_product<'a>(
    preferences: &CopyPreferences,
    first: Option<&'a Product>,
    other: Option<&'a Product>,
    pin: Option<&str>,
) -> Option<&'a Product> {
    let copies = [first, other].map(|item| {
        let action = item.filter(|product| {
            matches!(
                product.installation,
                InstallationState::Installed | InstallationState::NotInstalled
            )
        });
        Candidate {
            id: item.map_or("", |product| product.id.as_str()),
            installed: item
                .is_some_and(|product| product.installation == InstallationState::Installed),
            action,
        }
    });
    if let Some(pin) = pin {
        return copies
            .into_iter()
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
