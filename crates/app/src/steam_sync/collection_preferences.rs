use std::collections::BTreeMap;
use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use sync2steam_steam::CollectionNames;
use sync2steam_steam::{
    ShortcutCollectionIntent, ShortcutCollectionNames, ShortcutCollectionScope,
};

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
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub(crate) pending_store_names: BTreeSet<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub(crate) pending_aggregate_name: bool,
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
            pending_store_names: BTreeSet::new(),
            pending_aggregate_name: false,
        }
    }
}

impl CollectionPreferences {
    pub(crate) fn collection_intent(
        &self,
        names: &ShortcutCollectionNames,
    ) -> ShortcutCollectionIntent {
        let mut intent = ShortcutCollectionIntent::default();
        for store in &self.pending_store_names {
            if names.stores.contains_key(store) {
                intent
                    .rename
                    .insert(ShortcutCollectionScope::Store(store.clone()));
            }
        }
        if self.pending_aggregate_name && names.aggregate.is_some() {
            intent.rename.insert(ShortcutCollectionScope::Aggregate);
        }
        intent
    }

    pub(crate) fn enabled_store_names(&self, settings: &Settings) -> BTreeMap<String, String> {
        let mut names = self.store_names();
        if !settings.xbox_enabled {
            names.remove("xbox");
        }
        names
    }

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
        let stores = prefs.enabled_store_names(settings);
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
            let previous = self.collection_preferences(settings, profile)?;
            if previous == *prefs {
                return Ok(());
            }
            let mut updated = prefs.clone();
            let previous_names = previous.store_names();
            updated.pending_store_names = previous.pending_store_names;
            updated
                .pending_store_names
                .extend(stores.into_iter().filter_map(|(store, name)| {
                    (previous_names.get(&store) != Some(&name)).then_some(store)
                }));
            updated.pending_aggregate_name =
                previous.pending_aggregate_name || previous.aggregate != prefs.aggregate;
            state::write_json(
                &self.profile_state_file(settings, profile, "collections.json")?,
                &updated,
            )
            .map_err(|e| format!("Save collection preferences: {e}"))
        };
        #[cfg(windows)]
        return self.with_background_policy_lock(save);
        #[cfg(not(windows))]
        save()
    }

    /// Called under the policy lock. A saved name is a one-time request.
    #[cfg(windows)]
    pub(crate) fn acknowledge_collection_names(
        &self,
        settings: &Settings,
        profile: u32,
        reviewed: &CollectionPreferences,
        groups: &[sync2steam_steam::ShortcutCollectionReview],
    ) -> Result<(), String> {
        let mut next = reviewed.clone();
        for group in groups {
            match &group.scope {
                ShortcutCollectionScope::Aggregate if group.name == reviewed.aggregate => {
                    next.pending_aggregate_name = false
                }
                ShortcutCollectionScope::Store(store)
                    if reviewed.store_names().get(store) == Some(&group.name) =>
                {
                    next.pending_store_names.remove(store);
                }
                _ => {}
            }
        }
        if next != *reviewed {
            if self.collection_preferences(settings, profile)? != *reviewed {
                return Err("Collection settings changed. Review the saved names again.".into());
            }
            state::write_json(
                &self.profile_state_file(settings, profile, "collections.json")?,
                &next,
            )
            .map_err(|e| {
                format!(
                    "Steam was updated but the collection names could not be marked as synced. {e}"
                )
            })?;
        }
        Ok(())
    }
}
