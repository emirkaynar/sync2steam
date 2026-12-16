use std::collections::BTreeMap;
#[cfg(feature = "desktop")]
use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use sync2steam_steam::CollectionNames;

#[cfg(feature = "desktop")]
use crate::library::stores::STORES;
use crate::{settings::Settings, state, workspace::Workspace};

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct CollectionPreferences {
    pub enabled: bool,
    pub downloaded: String,
    pub not_downloaded: String,
    pub epic: String,
    pub aggregate: String,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub stores: BTreeMap<String, String>,
}

impl Default for CollectionPreferences {
    fn default() -> Self {
        let names = CollectionNames::default();
        Self {
            enabled: false,
            downloaded: names.downloaded,
            not_downloaded: names.not_downloaded,
            epic: "Epic ·".into(),
            aggregate: "S2S ·".into(),
            stores: BTreeMap::new(),
        }
    }
}

impl CollectionPreferences {
    #[cfg(feature = "desktop")]
    pub(crate) fn store_names(&self) -> BTreeMap<String, String> {
        let mut names = STORES
            .iter()
            .map(|store| (store.key.to_owned(), store.collection.to_owned()))
            .collect::<BTreeMap<_, _>>();
        names.extend(
            self.stores
                .iter()
                .map(|(key, label)| (key.clone(), label.clone())),
        );
        names.insert("epic".into(), self.epic.clone());
        names
    }

    pub fn names(&self) -> CollectionNames {
        CollectionNames {
            downloaded: self.downloaded.clone(),
            not_downloaded: self.not_downloaded.clone(),
            epic: self.epic.clone(),
        }
    }
}

impl Workspace {
    pub fn collection_preferences(
        &self,
        settings: &Settings,
        profile: u32,
    ) -> Result<CollectionPreferences, String> {
        let saved: Option<CollectionPreferences> =
            state::read_json(&self.profile_state_file(settings, profile, "collections.json")?)
                .map_err(|e| format!("Read collection preferences: {e}"))?;
        Ok(saved.unwrap_or_default())
    }

    #[cfg(feature = "desktop")]
    pub fn save_collection_preferences(
        &self,
        settings: &Settings,
        profile: u32,
        prefs: &CollectionPreferences,
    ) -> Result<(), String> {
        let mut names = BTreeSet::new();
        let stores = prefs.store_names();
        for name in stores.values().chain(std::iter::once(&prefs.aggregate)) {
            if name.trim().is_empty()
                || name.trim() != name
                || name.len() > 128
                || name.chars().any(char::is_control)
                || !names.insert(name.to_lowercase())
            {
                return Err("Use distinct collection names, each up to 128 bytes, without surrounding spaces.".into());
            }
        }
        let save = || {
            if self.collection_preferences(settings, profile)? == *prefs {
                return Ok(());
            }
            state::write_json(
                &self.profile_state_file(settings, profile, "collections.json")?,
                prefs,
            )
            .map_err(|e| format!("Save collection preferences: {e}"))
        };
        #[cfg(windows)]
        return self.with_background_policy_lock(save);
        #[cfg(not(windows))]
        save()
    }
}
