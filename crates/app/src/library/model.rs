use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};

use super::copies::{CopyPreferences, displayed_installation};
use sync2steam_core::{InstallationState, Product, StoreProductId};
use sync2steam_steam::ManagedShortcut;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum ShortcutIntent {
    Add,
    Rename {
        app_id: u32,
        token: String,
        title: String,
        dispatcher: PathBuf,
        desired: String,
        saved: Option<String>,
        cleanup: bool,
    },
    Remove {
        app_id: u32,
        token: String,
        title: String,
        dispatcher: PathBuf,
    },
}

impl From<&ManagedShortcut> for ShortcutIntent {
    fn from(shortcut: &ManagedShortcut) -> Self {
        Self::Remove {
            app_id: shortcut.app_id,
            token: shortcut.token.clone(),
            title: shortcut.title.clone(),
            dispatcher: shortcut.dispatcher.clone(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum Filter {
    #[default]
    All,
    Installed,
    Installing,
    NotInstalled,
    Unknown,
}

impl Filter {
    pub const OPTIONS: [Self; 3] = [Self::All, Self::Installed, Self::NotInstalled];

    pub fn name(self) -> &'static str {
        match self {
            Self::All => "All installations",
            Self::Installed => "Installed",
            Self::Installing => "Installing",
            Self::NotInstalled => "Not installed",
            Self::Unknown => "Installation unknown",
        }
    }

    pub fn from_installation(installation: InstallationState) -> Self {
        match installation {
            InstallationState::Installed => Self::Installed,
            InstallationState::Installing => Self::Installing,
            InstallationState::NotInstalled => Self::NotInstalled,
            InstallationState::Unknown => Self::Unknown,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum SteamFilter {
    #[default]
    All,
    Added,
    NotAdded,
}

pub(crate) fn management_status(managed: Option<bool>) -> &'static str {
    match managed {
        Some(true) => "Managed",
        Some(false) => "Unmanaged",
        None => "Status unavailable",
    }
}

impl SteamFilter {
    pub const OPTIONS: [Self; 3] = [Self::All, Self::Added, Self::NotAdded];

    pub fn name(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Added => management_status(Some(true)),
            Self::NotAdded => management_status(Some(false)),
        }
    }

    fn matches(self, added: Option<bool>) -> bool {
        match self {
            Self::All => true,
            Self::Added => added == Some(true),
            Self::NotAdded => added == Some(false),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) enum NameSort {
    #[default]
    Ascending,
    Descending,
}

impl NameSort {
    pub(super) const OPTIONS: [Self; 2] = [Self::Ascending, Self::Descending];

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Ascending => "Name (A–Z)",
            Self::Descending => "Name (Z–A)",
        }
    }
}

#[derive(Default)]
pub(crate) struct LibraryState {
    pub(super) title_settings: super::titles::TitleSettings,
    pub rows: Vec<usize>,
    pub(super) hidden_ids: BTreeSet<String>,
    #[cfg(all(feature = "desktop", any(windows, target_arch = "wasm32")))]
    pub(super) hidden_error: Option<String>,
    pub(super) hidden_expanded: bool,
    pub(super) hidden_total: usize,
    pub(super) hidden_matches: usize,
    pub(super) visible_count: usize,
    pub stores: BTreeSet<String>,
    pub filter: Filter,
    pub steam_filter: SteamFilter,
    pub managed: Option<BTreeMap<String, ShortcutIntent>>,
    pub destination: Option<(PathBuf, u32)>,
    pub query: String,
    pub selected_only: bool,
    pub selected: BTreeMap<StoreProductId, ShortcutIntent>,
    pub focused: Option<StoreProductId>,
    pub copies: CopyPreferences,
    pub(crate) display_titles: BTreeMap<StoreProductId, String>,
    default_titles: BTreeMap<StoreProductId, String>,
    pub(super) dismissed_title_cleanups: BTreeMap<(PathBuf, u32), BTreeSet<StoreProductId>>,
    linked_states: BTreeMap<StoreProductId, InstallationState>,
    linked_badges: BTreeMap<StoreProductId, Vec<String>>,
    pub(crate) game_count: usize,
    unavailable_alternates: BTreeSet<StoreProductId>,
    pub(super) sort: NameSort,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum ActiveFilter {
    Store(String),
    Installation(Filter),
    InSteam(SteamFilter),
}

pub(super) fn show_store_filter(connected_stores: usize) -> bool {
    connected_stores > 1
}

impl LibraryState {
    pub(crate) fn display_title<'a>(&'a self, product: &'a Product) -> &'a str {
        self.display_titles
            .get(&product.id)
            .or_else(|| self.default_titles.get(&product.id))
            .map_or(product.title.as_str(), String::as_str)
    }

    pub(super) fn active_filters(&self, connected_stores: usize) -> Vec<ActiveFilter> {
        let mut filters = Vec::new();
        if show_store_filter(connected_stores) {
            filters.extend(self.stores.iter().cloned().map(ActiveFilter::Store));
        }
        if self.filter != Filter::All {
            filters.push(ActiveFilter::Installation(self.filter));
        }
        if self.steam_filter != SteamFilter::All {
            filters.push(ActiveFilter::InSteam(self.steam_filter));
        }
        filters
    }

    pub(crate) fn catalog_in_scope(&self, product: &Product) -> bool {
        product.evidence != sync2steam_core::ProductEvidence::GamePassCatalog
            || self.stores.contains(super::stores::GAME_PASS.key)
            || (self.stores.is_empty()
                && self.filter == Filter::Installed
                && product.installation == InstallationState::Installed)
    }

    fn matches_store_filter(&self, product: &Product) -> bool {
        self.catalog_in_scope(product)
            && (self.stores.is_empty() || self.stores.contains(super::stores::badge_key(product)))
    }

    pub(super) fn remove_filter(&mut self, filter: &ActiveFilter) {
        match filter {
            ActiveFilter::Store(store) => {
                self.stores.remove(store);
            }
            ActiveFilter::Installation(_) => self.filter = Filter::All,
            ActiveFilter::InSteam(_) => self.steam_filter = SteamFilter::All,
        }
        self.selected_only = false;
    }

    pub(super) fn clear_filters(&mut self) {
        self.stores.clear();
        self.filter = Filter::All;
        self.steam_filter = SteamFilter::All;
        self.selected_only = false;
    }

    pub fn checked(&self, id: &StoreProductId) -> bool {
        self.added_to_steam(id).is_some_and(|added| {
            added
                ^ self
                    .selected
                    .get(id)
                    .is_some_and(|intent| !matches!(intent, ShortcutIntent::Rename { .. }))
        })
    }

    pub fn set_checked(&mut self, id: &StoreProductId, checked: bool) {
        match self.added_to_steam(id) {
            Some(added) if checked != added => self.select(id),
            Some(_) if !matches!(self.selected.get(id), Some(ShortcutIntent::Rename { .. })) => {
                self.selected.remove(id);
            }
            _ => {}
        }
    }

    pub fn added_to_steam(&self, id: &StoreProductId) -> Option<bool> {
        if self.unavailable_alternates.contains(id) {
            return None;
        }
        self.managed
            .as_ref()
            .map(|sources| sources.contains_key(id.as_str()))
    }

    pub fn intent(&self, id: &StoreProductId) -> Option<ShortcutIntent> {
        if self.unavailable_alternates.contains(id) {
            return None;
        }
        self.managed.as_ref().map(|managed| {
            managed
                .get(id.as_str())
                .cloned()
                .unwrap_or(ShortcutIntent::Add)
        })
    }

    pub fn select(&mut self, id: &StoreProductId) {
        if let Some(intent) = self.intent(id) {
            self.selected.insert(id.clone(), intent);
        }
    }

    pub fn update_destination(
        &mut self,
        destination: Option<(PathBuf, u32)>,
        managed: Option<BTreeMap<String, ShortcutIntent>>,
    ) -> bool {
        let mut invalidated = false;
        if self.destination != destination {
            invalidated = !self.selected.is_empty();
            self.selected.clear();
            self.hidden_expanded = false;
        } else if let Some(managed) = &managed {
            self.selected.retain(|id, intent| {
                let current = managed.get(id.as_str()).unwrap_or(&ShortcutIntent::Add);
                let matches = match (intent, current) {
                    // Steam already fulfilled this pending removal.
                    (ShortcutIntent::Remove { .. }, ShortcutIntent::Add) => return false,
                    (
                        ShortcutIntent::Rename {
                            app_id,
                            token,
                            title,
                            dispatcher,
                            ..
                        },
                        ShortcutIntent::Remove {
                            app_id: current_id,
                            token: current_token,
                            title: current_title,
                            dispatcher: current_dispatcher,
                        },
                    ) => {
                        app_id == current_id
                            && token == current_token
                            && title == current_title
                            && dispatcher == current_dispatcher
                    }
                    (intent, current) => intent == current,
                };
                invalidated |= !matches;
                matches
            });
        }
        self.destination = destination;
        self.managed = managed;
        if self.selected.is_empty() {
            self.selected_only = false;
        }
        invalidated
    }

    pub fn counts(&self) -> (usize, usize) {
        let additions = self
            .selected
            .values()
            .filter(|intent| **intent == ShortcutIntent::Add)
            .count();
        (
            additions,
            self.selected.len() - additions - self.rename_count(),
        )
    }

    pub fn rename_count(&self) -> usize {
        self.selected
            .values()
            .filter(|intent| matches!(intent, ShortcutIntent::Rename { .. }))
            .count()
    }

    pub fn project(&mut self, products: &[Product]) {
        self.default_titles = products
            .iter()
            .filter_map(|product| {
                let title = crate::title::presentation(&product.id, &product.title);
                (title != product.title).then(|| (product.id.clone(), title))
            })
            .collect();
        self.linked_states.clear();
        self.linked_badges.clear();
        self.unavailable_alternates.clear();
        let mut linked = BTreeMap::new();
        let mut hidden = BTreeSet::new();
        if !self.copies.links.is_empty() {
            let indexed: BTreeMap<_, _> = products
                .iter()
                .map(|product| (product.id.as_str(), product))
                .collect();
            for (anchor, link) in &self.copies.links {
                if self
                    .managed
                    .as_ref()
                    .is_some_and(|managed| link.alternates().any(|id| managed.contains_key(id)))
                {
                    continue;
                }
                let alternates = link
                    .alternates()
                    .filter_map(|id| indexed.get(id).copied())
                    .collect::<Vec<_>>();
                if let Some(primary) = indexed.get(anchor.as_str()) {
                    if !alternates.is_empty()
                        || link
                            .pin
                            .as_deref()
                            .is_some_and(|pin| link.contains_alternate(pin))
                    {
                        self.linked_states.insert(
                            primary.id.clone(),
                            displayed_installation(&self.copies, primary, &alternates),
                        );
                    }
                    if !alternates.is_empty() {
                        self.linked_badges.insert(
                            primary.id.clone(),
                            alternates
                                .iter()
                                .map(|copy| super::stores::badge_key(copy).to_owned())
                                .collect(),
                        );
                        hidden.extend(alternates.iter().map(|copy| &copy.id));
                        linked.insert(&primary.id, alternates);
                    }
                } else {
                    self.unavailable_alternates
                        .extend(alternates.into_iter().map(|copy| copy.id.clone()));
                }
            }
        }
        self.selected
            .retain(|id, _| !hidden.contains(id) && !self.unavailable_alternates.contains(id));
        if self.selected.is_empty() {
            self.selected_only = false;
        }
        self.game_count = products
            .iter()
            .filter(|product| {
                !hidden.contains(&product.id)
                    && (self.catalog_in_scope(product)
                        || linked.get(&product.id).is_some_and(|copies| {
                            copies.iter().any(|copy| self.catalog_in_scope(copy))
                        }))
            })
            .count();
        self.hidden_total = products
            .iter()
            .filter(|product| {
                !hidden.contains(&product.id) && self.hidden_ids.contains(product.id.as_str())
            })
            .count();
        let query = self.query.trim().to_lowercase();
        let mut rows: Vec<_> = products
            .iter()
            .enumerate()
            .filter_map(|(index, product)| {
                let other = linked.get(&product.id);
                (!hidden.contains(&product.id)
                    && if self.selected_only {
                        self.selected.contains_key(&product.id)
                    } else {
                        (query.is_empty()
                            || self.display_title(product).to_lowercase().contains(&query)
                            || product.title.to_lowercase().contains(&query)
                            || other.is_some_and(|copies| {
                                copies
                                    .iter()
                                    .any(|copy| copy.title.to_lowercase().contains(&query))
                            }))
                            && (self.matches_store_filter(product)
                                || other.is_some_and(|copies| {
                                    copies.iter().any(|copy| self.matches_store_filter(copy))
                                }))
                            && (self.filter == Filter::All
                                || self.filter
                                    == Filter::from_installation(self.installation(product)))
                            && self.steam_filter.matches(self.added_to_steam(&product.id))
                    })
                .then_some(index)
            })
            .collect();
        rows.sort_by_cached_key(|&index| {
            let product = &products[index];
            super::name_sort::TitleKey::new(self.display_title(product), &product.id)
        });
        if self.sort == NameSort::Descending {
            rows.reverse();
        }
        let (mut visible, hidden): (Vec<_>, Vec<_>) = rows
            .into_iter()
            .partition(|&index| !self.hidden_ids.contains(products[index].id.as_str()));
        self.visible_count = visible.len();
        self.hidden_matches = hidden.len();
        if self.hidden_expanded {
            visible.extend(hidden);
        }
        self.rows = visible;
    }

    pub fn installation(&self, product: &Product) -> InstallationState {
        self.linked_states
            .get(&product.id)
            .copied()
            .unwrap_or(product.installation)
    }

    pub(super) fn linked_badges(&self, id: &StoreProductId) -> &[String] {
        self.linked_badges.get(id).map_or(&[], Vec::as_slice)
    }

    pub fn has_displayed_link(&self, id: &StoreProductId) -> bool {
        self.linked_states.contains_key(id)
    }

    pub fn reconcile(&mut self, products: &[Product]) {
        let selectable: BTreeSet<_> = products.iter().map(|product| &product.id).collect();
        self.selected.retain(|id, intent| {
            selectable.contains(id)
                || (id.store() == "xbox" && matches!(intent, ShortcutIntent::Remove { .. }))
        });
        if self.selected.is_empty() {
            self.selected_only = false;
        }
        if self
            .focused
            .as_ref()
            .is_some_and(|id| !products.iter().any(|p| p.id == *id))
        {
            self.focused = None;
        }
        self.project(products);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sync2steam_core::{AccessEvidence, InstallationEvidence, ProductEvidence};

    #[test]
    fn hidden_projection_preserves_pending_and_independent_copy_flags() {
        let [first, second] = [
            StoreProductId::new("epic", "store:item:release").unwrap(),
            StoreProductId::new("gog", "12345").unwrap(),
        ];
        let products = [("Alpha", first.clone()), ("Beta", second.clone())].map(|(title, id)| {
            let mut game = product(
                title,
                InstallationState::Installed,
                InstallationEvidence::VerifiedManifest,
                ProductEvidence::LocalManifest,
            );
            game.id = id;
            game
        });
        let mut state = LibraryState {
            managed: Some(BTreeMap::new()),
            hidden_ids: BTreeSet::from([second.to_string()]),
            ..Default::default()
        };
        state.select(&first);
        state.copies.link(&first, &second).unwrap();
        state.project(&products);
        assert_eq!(state.rows, [0]);
        assert_eq!(state.hidden_total, 0);
        state.hidden_ids.insert(first.to_string());
        state.project(&products);
        assert!(state.rows.is_empty());
        assert_eq!(state.hidden_matches, 1);
        assert_eq!(state.selected.get(&first), Some(&ShortcutIntent::Add));

        state.hidden_expanded = true;
        state.project(&products);
        assert_eq!(state.rows, [0]);
        state.hidden_ids.remove(first.as_str());
        state.copies.unlink(first.as_str());
        state.project(&products);
        assert_eq!(state.rows, [0, 1]);
        assert_eq!(state.visible_count, 1);
        state.query = "Alpha".into();
        state.project(&products);
        assert_eq!(state.rows, [0]);
        assert_eq!((state.hidden_matches, state.hidden_total), (0, 1));
        state.update_destination(Some((PathBuf::from("another-root"), 42)), None);
        assert!(!state.hidden_expanded);
    }

    #[test]
    fn linked_game_is_one_entry_with_both_search_names_and_uses_the_anchor_for_apply() {
        let mut first = product(
            "Example Game",
            InstallationState::NotInstalled,
            InstallationEvidence::NoMatchingManifest,
            ProductEvidence::LauncherCache,
        );
        first.id = StoreProductId::new("epic", "store:item:release").unwrap();
        let mut second = product(
            "Example Game — Example title",
            InstallationState::Installed,
            InstallationEvidence::VerifiedManifest,
            ProductEvidence::LocalManifest,
        );
        second.id = StoreProductId::new("gog", "1200000001").unwrap();
        let mut state = LibraryState {
            managed: Some(BTreeMap::new()),
            ..Default::default()
        };
        state.copies.link(&first.id, &second.id).unwrap();
        state.stores.insert("gog".into());
        state.query = "Example title".into();
        state.filter = Filter::Installed;
        state.select(&second.id);
        let products = [first, second];
        state.project(&products);
        assert_eq!(state.rows, vec![0]);
        assert_eq!(state.game_count, 1);
        assert!(state.selected.is_empty());
        state.select(&products[0].id);
        assert_eq!(state.selected[&products[0].id], ShortcutIntent::Add);
        state.copies.links.clear();
        state.project(&products);
        assert_eq!(state.rows, vec![1]);
    }

    fn product(
        title: &str,
        installation: InstallationState,
        installation_evidence: InstallationEvidence,
        evidence: ProductEvidence,
    ) -> Product {
        Product {
            id: StoreProductId::new("epic", title).unwrap(),
            title: title.into(),
            installation,
            installation_evidence,
            evidence,
            access: AccessEvidence::Unknown,
        }
    }

    #[test]
    fn xbox_catalog_filters_require_explicit_browsing_or_installed_filter() {
        use InstallationEvidence::{NoMatchingInstallRecord, VerifiedManifest};
        use InstallationState::{Installed, NotInstalled};
        use ProductEvidence::{GamePassCatalog, LauncherCache};
        let products = [
            (
                "OWNED",
                "Alpha Owned",
                NotInstalled,
                NoMatchingInstallRecord,
                LauncherCache,
            ),
            (
                "CATALOG",
                "B Catalog",
                NotInstalled,
                NoMatchingInstallRecord,
                GamePassCatalog,
            ),
            (
                "LOCAL",
                "C Installed",
                Installed,
                VerifiedManifest,
                GamePassCatalog,
            ),
        ]
        .map(|(key, title, installation, evidence, source)| {
            let mut item = product(title, installation, evidence, source);
            item.id = StoreProductId::new("xbox", key).unwrap();
            item
        });
        let mut state = LibraryState::default();
        state.project(&products);
        assert_eq!(state.rows, [0]);
        assert_eq!(state.game_count, 1);

        state.filter = Filter::Installed;
        state.project(&products);
        assert_eq!(state.rows, [2]);
        assert_eq!(state.game_count, 2);

        state.stores.insert("xbox".into());
        state.filter = Filter::All;
        state.project(&products);
        assert_eq!(state.rows, [0]);

        state.stores = [super::super::stores::GAME_PASS.key.to_owned()].into();
        state.project(&products);
        assert_eq!(state.rows, [1, 2]);
        state.filter = Filter::NotInstalled;
        state.project(&products);
        assert_eq!(state.rows, [1]);

        state.stores.insert("xbox".into());
        state.project(&products);
        assert_eq!(state.rows, [0, 1]);
    }

    #[test]
    fn toolbar_projects_only_visible_non_default_filters_into_chips() {
        let mut state = LibraryState::default();
        assert!(state.active_filters(1).is_empty());
        assert!(!show_store_filter(1));
        assert!(show_store_filter(2));

        state.stores.insert("epic".into());
        state.filter = Filter::NotInstalled;
        assert_eq!(
            state.active_filters(1),
            [ActiveFilter::Installation(Filter::NotInstalled)]
        );
        state.steam_filter = SteamFilter::Added;
        assert_eq!(
            state.active_filters(2),
            [
                ActiveFilter::Store("epic".into()),
                ActiveFilter::Installation(Filter::NotInstalled),
                ActiveFilter::InSteam(SteamFilter::Added),
            ]
        );
        state
            .stores
            .extend((0..9).map(|index| format!("store-{index}")));
        assert_eq!(state.active_filters(12).len(), 12);
    }

    #[test]
    fn removing_one_chip_and_clearing_all_preserve_search_and_intent() {
        let id = StoreProductId::new("epic", "example").unwrap();
        let mut state = LibraryState {
            stores: ["epic".to_owned(), "another-store".to_owned()].into(),
            filter: Filter::Installed,
            steam_filter: SteamFilter::NotAdded,
            query: "Example".into(),
            managed: Some(BTreeMap::new()),
            ..LibraryState::default()
        };
        state.select(&id);
        let selection = state.selected.clone();

        state.remove_filter(&ActiveFilter::Store("epic".into()));
        state.remove_filter(&ActiveFilter::Installation(Filter::Installed));
        state.remove_filter(&ActiveFilter::InSteam(SteamFilter::NotAdded));
        assert_eq!(
            state.active_filters(2),
            [ActiveFilter::Store("another-store".into())]
        );

        state.clear_filters();
        assert!(state.active_filters(2).is_empty());
        assert_eq!(state.query, "Example");
        assert_eq!(state.selected, selection);
    }

    #[test]
    fn toolbar_filter_combinations_keep_the_same_intersection_and_sort() {
        let mut products = Vec::new();
        let mut managed = BTreeMap::new();
        let mut states = Vec::new();
        for store in ["epic", "other"] {
            for (suffix, installation) in [
                ("a", InstallationState::Installed),
                ("b", InstallationState::NotInstalled),
                ("c", InstallationState::Installing),
                ("d", InstallationState::Unknown),
            ] {
                let title = format!("{store} {suffix}");
                let mut item = product(
                    &title,
                    installation,
                    InstallationEvidence::Unknown,
                    ProductEvidence::LauncherCache,
                );
                item.id = StoreProductId::new(store, suffix).unwrap();
                let added = matches!(suffix, "a" | "c");
                if added {
                    managed.insert(item.id.to_string(), removal(1));
                }
                states.push((store, installation, added));
                products.push(item);
            }
        }
        for stores in [vec![], vec!["epic"], vec!["other"], vec!["epic", "other"]] {
            for filter in Filter::OPTIONS {
                for steam_filter in SteamFilter::OPTIONS {
                    for query in ["", " epic ", "b", "missing"] {
                        for sort in NameSort::OPTIONS {
                            let mut state = LibraryState {
                                stores: stores.iter().map(|store| (*store).to_owned()).collect(),
                                filter,
                                steam_filter,
                                managed: Some(managed.clone()),
                                query: query.into(),
                                sort,
                                ..LibraryState::default()
                            };
                            state.project(&products);
                            assert_eq!(
                                state.active_filters(2).len(),
                                stores.len()
                                    + usize::from(filter != Filter::All)
                                    + usize::from(steam_filter != SteamFilter::All)
                            );
                            let matches = states
                                .iter()
                                .enumerate()
                                .filter(|&(index, &(store, installation, added))| {
                                    (stores.is_empty() || stores.contains(&store))
                                        && match filter {
                                            Filter::Installed => {
                                                installation == InstallationState::Installed
                                            }
                                            Filter::NotInstalled => {
                                                installation == InstallationState::NotInstalled
                                            }
                                            _ => true,
                                        }
                                        && match steam_filter {
                                            SteamFilter::All => true,
                                            SteamFilter::Added => added,
                                            SteamFilter::NotAdded => !added,
                                        }
                                        && products[index].title.contains(query.trim())
                                })
                                .map(|(index, _)| index);
                            let expected: Vec<_> = match sort {
                                NameSort::Ascending => matches.collect(),
                                NameSort::Descending => matches.rev().collect(),
                            };
                            assert_eq!(
                                state.rows, expected,
                                "{stores:?} {filter:?} {steam_filter:?} {query:?} {sort:?}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn library_retains_eligible_selection_by_id_through_filter_and_reordered_refresh() {
        use InstallationEvidence::{IncompleteManifest, NoMatchingManifest, VerifiedManifest};
        use InstallationState::{Installed, Installing, NotInstalled};
        use ProductEvidence::{LauncherCache, LocalManifest};

        let installed = product("Local", Installed, VerifiedManifest, LocalManifest);
        let installing = product("Downloading", Installing, IncompleteManifest, LocalManifest);
        let cached = product("Cached", NotInstalled, NoMatchingManifest, LauncherCache);
        let hint = product(
            "Catalog hint",
            InstallationState::Unknown,
            InstallationEvidence::Unknown,
            LauncherCache,
        );
        let mut products = vec![installed, cached, hint, installing];
        let local_id = products[0].id.clone();
        let cached_id = products[1].id.clone();
        let mut library = LibraryState::default();
        library.selected.extend([
            (local_id.clone(), ShortcutIntent::Add),
            (cached_id.clone(), ShortcutIntent::Add),
        ]);
        library.focused = Some(cached_id.clone());
        library.reconcile(&products);
        assert_eq!(library.rows.len(), 4);
        assert_eq!(
            library.selected,
            BTreeMap::from([
                (local_id.clone(), ShortcutIntent::Add),
                (cached_id.clone(), ShortcutIntent::Add)
            ])
        );

        library.query = "download".into();
        library.filter = Filter::Installing;
        library.project(&products);
        assert_eq!(library.rows, [3]);
        assert_eq!(library.focused.as_ref(), Some(&cached_id));

        products.reverse();
        library.reconcile(&products);
        assert_eq!(library.rows, [0]);
        assert_eq!(
            library.selected,
            BTreeMap::from([
                (local_id.clone(), ShortcutIntent::Add),
                (cached_id.clone(), ShortcutIntent::Add)
            ])
        );
        assert_eq!(library.focused.as_ref(), Some(&cached_id));

        products.retain(|product| product.id != cached_id);
        library.reconcile(&products);
        assert_eq!(
            library.selected,
            BTreeMap::from([(local_id, ShortcutIntent::Add)])
        );
    }

    #[test]
    fn query_store_and_install_filters_intersect_without_clearing_selection() {
        use InstallationEvidence::{NoMatchingManifest, VerifiedManifest};
        use InstallationState::{Installed, NotInstalled};
        use ProductEvidence::{LauncherCache, LocalManifest};

        let epic = product("Doom", NotInstalled, NoMatchingManifest, LauncherCache);
        let mut gog = product("Doom", Installed, VerifiedManifest, LocalManifest);
        gog.id = StoreProductId::new("gog", "doom").unwrap();
        let mut library = LibraryState {
            query: " dOoM ".into(),
            filter: Filter::NotInstalled,
            stores: BTreeSet::from(["epic".into()]),
            selected: BTreeMap::from([(gog.id.clone(), ShortcutIntent::Add)]),
            ..LibraryState::default()
        };
        let products = [epic, gog];
        library.project(&products);
        assert_eq!(library.rows, [0]);
        assert!(library.selected.contains_key(&products[1].id));
        library.selected_only = true;
        library.project(&products);
        assert_eq!(library.rows, [1]);
    }

    #[test]
    fn effective_title_controls_order_while_search_keeps_source_title() {
        let products = [
            product(
                "Fixture 1 source",
                InstallationState::Unknown,
                InstallationEvidence::Unknown,
                ProductEvidence::LauncherCache,
            ),
            product(
                "Fixture™ 2",
                InstallationState::Unknown,
                InstallationEvidence::Unknown,
                ProductEvidence::LauncherCache,
            ),
        ];
        let mut library = LibraryState {
            display_titles: BTreeMap::from([(products[0].id.clone(), "The Fixture 10".into())]),
            ..LibraryState::default()
        };
        library.project(&products);
        assert_eq!(library.rows, [1, 0]);
        library.sort = NameSort::Descending;
        library.project(&products);
        assert_eq!(library.rows, [0, 1]);
        assert_eq!(library.display_title(&products[1]), "Fixture 2");
        for query in ["fixture 1 source", "the fixture 10"] {
            library.query = query.into();
            library.project(&products);
            assert_eq!(library.rows, [0]);
        }
        for query in ["fixture™ 2", "fixture 2"] {
            library.query = query.into();
            library.project(&products);
            assert_eq!(library.rows, [1]);
        }
        assert_eq!(products[0].title, "Fixture 1 source");
    }

    #[test]
    fn name_sort_reorders_filtered_games_without_changing_selection_or_details() {
        use InstallationEvidence::{NoMatchingManifest, VerifiedManifest};
        use InstallationState::{Installed, NotInstalled};
        use ProductEvidence::{LauncherCache, LocalManifest};

        let products = [
            product("Zeta", Installed, VerifiedManifest, LocalManifest),
            product("alpha", Installed, VerifiedManifest, LocalManifest),
            product("Beta", NotInstalled, NoMatchingManifest, LauncherCache),
        ];
        let inspected = products[1].id.clone();
        let mut library = LibraryState {
            filter: Filter::Installed,
            selected: BTreeMap::from([(inspected.clone(), ShortcutIntent::Add)]),
            focused: Some(inspected.clone()),
            ..LibraryState::default()
        };

        library.project(&products);
        assert_eq!(library.rows, [1, 0]);

        library.sort = NameSort::Descending;
        library.project(&products);
        assert_eq!(library.rows, [0, 1]);
        assert_eq!(library.selected.get(&inspected), Some(&ShortcutIntent::Add));
        assert_eq!(library.focused.as_ref(), Some(&inspected));
    }

    fn removal(app_id: u32) -> ShortcutIntent {
        ShortcutIntent::Remove {
            app_id,
            token: "test".into(),
            title: "Test".into(),
            dispatcher: PathBuf::new(),
        }
    }

    #[test]
    fn xbox_removal_remains_staged_without_a_store_row() {
        let removed = StoreProductId::new("xbox", "ABCD12345678").unwrap();
        let added = StoreProductId::new("xbox", "ABCD12345679").unwrap();
        let mut library = LibraryState::default();
        let destination = Some((PathBuf::from("steam"), 100));
        library.update_destination(
            destination.clone(),
            Some(BTreeMap::from([(removed.to_string(), removal(10))])),
        );
        library.select(&removed);
        library.select(&added);

        library.reconcile(&[]);
        assert_eq!(library.counts(), (0, 1));
        assert!(!library.update_destination(destination, Some(BTreeMap::new())));
        assert_eq!(library.counts(), (0, 0));
    }

    #[test]
    fn checkboxes_show_steam_membership_and_stage_only_changes() {
        let added = StoreProductId::new("epic", "already-added").unwrap();
        let new = StoreProductId::new("epic", "new").unwrap();
        let mut library = LibraryState {
            managed: Some(BTreeMap::from([(added.to_string(), removal(10))])),
            ..LibraryState::default()
        };
        assert!(library.checked(&added));
        assert!(!library.checked(&new));
        assert_eq!(library.counts(), (0, 0));
        library.set_checked(&added, false);
        library.set_checked(&new, true);
        assert!(!library.checked(&added));
        assert!(library.checked(&new));
        assert_eq!(library.counts(), (1, 1));
        library.set_checked(&added, true);
        library.set_checked(&new, false);
        assert_eq!(library.counts(), (0, 0));
    }

    #[test]
    fn removal_completed_in_steam_clears_only_that_selection_without_a_warning() {
        let removed = StoreProductId::new("epic", "removed").unwrap();
        let added = StoreProductId::new("gog", "123").unwrap();
        let mut library = LibraryState::default();
        let destination = Some((PathBuf::from("steam"), 100));
        library.update_destination(
            destination.clone(),
            Some(BTreeMap::from([(removed.to_string(), removal(10))])),
        );
        library.select(&removed);
        library.select(&added);
        assert_eq!(library.counts(), (1, 1));
        assert!(!library.update_destination(destination, Some(BTreeMap::new())));
        assert_eq!(library.counts(), (1, 0));
        assert!(!library.checked(&removed));
        assert!(library.checked(&added));
    }

    #[test]
    fn shortcut_selection_stays_bound_to_the_observed_profile_and_shortcut() {
        let addition = StoreProductId::new("epic", "add").unwrap();
        let removal_id = StoreProductId::new("epic", "remove").unwrap();
        let mut library = LibraryState::default();
        let destination = Some((PathBuf::from("steam"), 100));
        library.update_destination(
            destination.clone(),
            Some(BTreeMap::from([(removal_id.to_string(), removal(10))])),
        );
        library.select(&addition);
        library.select(&removal_id);
        assert_eq!(library.counts(), (1, 1));

        library.update_destination(destination.clone(), None);
        assert_eq!(library.counts(), (1, 1));

        assert!(library.update_destination(
            destination,
            Some(BTreeMap::from([(removal_id.to_string(), removal(20)),]))
        ));
        assert_eq!(library.counts(), (1, 0));

        assert!(
            library.update_destination(Some((PathBuf::from("steam"), 101)), Some(BTreeMap::new()))
        );
        assert!(library.selected.is_empty());
    }

    #[test]
    fn steam_filter_uses_only_the_current_verified_profile() {
        let products = [product(
            "Catalog game",
            InstallationState::NotInstalled,
            InstallationEvidence::NoMatchingManifest,
            ProductEvidence::LauncherCache,
        )];
        let mut library = LibraryState {
            steam_filter: SteamFilter::NotAdded,
            ..LibraryState::default()
        };
        library.project(&products);
        assert!(library.rows.is_empty());

        library.managed = Some(BTreeMap::new());
        library.project(&products);
        assert_eq!(library.rows, [0]);

        library.managed = Some(BTreeMap::from([(products[0].id.to_string(), removal(10))]));
        library.project(&products);
        assert!(library.rows.is_empty());
        library.steam_filter = SteamFilter::Added;
        library.project(&products);
        assert_eq!(library.rows, [0]);
    }
}
