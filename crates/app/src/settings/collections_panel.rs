use std::collections::BTreeMap;

#[cfg(windows)]
mod sync;

use super::dialog::{setting_field, setting_group, setting_switch};
use crate::{
    desktop::shell::{Desktop, notice, quiet},
    library::stores::STORES,
    steam_sync::CollectionPreferences,
};
use gpui_kit::base::input::InputState;
use gpui_kit::component::input::Input;
use gpui_kit::{AppContext, Context, Div, Entity, ParentElement, Window};
pub(crate) struct CollectionSettings {
    #[cfg(windows)]
    review: sync::Review,
    pub(crate) saved: Result<CollectionPreferences, String>,
    enabled: bool,
    aggregate: Entity<InputState>,
    stores: BTreeMap<&'static str, Entity<InputState>>,
    #[cfg(target_arch = "wasm32")]
    pub(crate) fixture_preferences: std::collections::BTreeMap<u32, CollectionPreferences>,
}

impl CollectionSettings {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Desktop>) -> Self {
        Self {
            #[cfg(windows)]
            review: Default::default(),
            saved: Ok(CollectionPreferences::default()),
            enabled: false,
            #[cfg(target_arch = "wasm32")]
            fixture_preferences: std::collections::BTreeMap::new(),
            aggregate: cx.new(|cx| InputState::new(window, cx)),
            stores: STORES
                .iter()
                .map(|store| (store.key, cx.new(|cx| InputState::new(window, cx))))
                .collect(),
        }
    }

    pub(crate) fn reset(&mut self, window: &mut Window, cx: &mut Context<Desktop>) {
        #[cfg(windows)]
        {
            self.review = Default::default();
        }
        let preferences = self.saved.clone().unwrap_or_default();
        self.enabled = preferences.enabled;
        let names = preferences.store_names();
        self.aggregate.update(cx, |input, cx| {
            input.set_value(preferences.aggregate, window, cx)
        });
        for (&store, input) in &self.stores {
            input.update(cx, |input, cx| {
                input.set_value(names[store].clone(), window, cx)
            });
        }
    }

    pub(crate) fn value(&self, cx: &Context<Desktop>) -> CollectionPreferences {
        let mut preferences = self.saved.clone().unwrap_or_default();
        preferences.enabled = self.enabled;
        preferences.aggregate = self.aggregate.read(cx).value().trim().to_owned();
        for store in STORES {
            let name = self.stores[store.key].read(cx).value().trim().to_owned();
            if store.key == "epic" {
                preferences.epic = name;
            } else if name == store.collection {
                preferences.stores.remove(store.key);
            } else {
                preferences.stores.insert(store.key.to_owned(), name);
            }
        }
        preferences
    }
}

impl Desktop {
    pub(crate) fn collection_settings(&self, disabled: bool, cx: &Context<Self>) -> Div {
        let disabled =
            disabled || self.valid_account().is_none() || self.collections.saved.is_err();
        let mut group = setting_group("Collections", cx)
            .child(quiet(self.target_label(), cx))
            .child(setting_switch(
                "managed-collections",
                "Manage Steam collections",
                self.collections.enabled,
                disabled,
                |view, value| view.collections.enabled = value,
                cx,
            ))
            .children(
                self.collections
                    .saved
                    .as_ref()
                    .err()
                    .map(|error| notice(error.clone(), true, cx)),
            );
        if self.collections.enabled {
            group = group.child(setting_field(
                "All Sync2Steam games",
                Input::new(&self.collections.aggregate)
                    .aria_label("All Sync2Steam games")
                    .disabled(disabled),
            ));
            for store in STORES
                .iter()
                .filter(|store| store.key != "xbox" || self.settings_draft.xbox_enabled)
            {
                group = group.child(setting_field(
                    store.name,
                    Input::new(&self.collections.stores[store.key])
                        .aria_label(format!("{} collection name", store.name))
                        .disabled(disabled),
                ));
            }
            group = group.child(quiet(
                "Apply restores missing members and keeps games you added in Steam. You can also sync collections separately.",
                cx,
            ));
            #[cfg(windows)]
            {
                group = group.child(self.collection_review(disabled, cx));
            }
        }
        group
    }
}
