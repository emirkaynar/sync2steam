//! Startup, refresh and selected Steam profile for the desktop Library.
use crate::{
    desktop::shell::{Desktop, ProfileItem},
    settings::Settings,
    steam_sync::CollectionPreferences,
    workspace::Workspace,
};
use gpui_kit::component::select::SearchableVec;
use gpui_kit::{Context, Window};
use std::sync::Arc;
use sync2steam_core::{Product, StoreProductId};
use sync2steam_steam::{ManagedShortcut, Profile};
#[cfg(any(target_arch = "wasm32", all(windows, test, debug_assertions)))]
pub(crate) mod fixture;

pub(crate) struct TargetState {
    hidden_badges: std::collections::BTreeSet<String>,
    titles: super::titles::TitleSettings,
    hidden: Result<std::collections::BTreeSet<String>, String>,
    managed: Vec<ManagedShortcut>,
    steam_running: Option<bool>,
    collections: Result<CollectionPreferences, String>,
    copies: Result<super::copies::CopyPreferences, String>,
    pending_recovery: bool,
    writes_available: bool,
    error: Option<String>,
}

impl TargetState {
    fn for_library(
        workspace: &Workspace,
        settings: &Settings,
        account: u32,
        pairs: &[Vec<StoreProductId>],
    ) -> Self {
        let target = Self::read(workspace, settings, account, true);
        #[cfg(windows)]
        let target = {
            let mut target = target;
            if !target.pending_recovery
                && target.error.is_none()
                && let Ok(saved) = &target.copies
            {
                target.copies = workspace
                    .link_matching_copies(settings, account, saved, pairs, &target.managed)
                    .or_else(|_| workspace.copy_preferences(settings, account));
            }
            target
        };
        #[cfg(not(windows))]
        let _ = pairs;
        target
    }

    pub fn load(workspace: &Workspace, settings: &Settings, account: u32) -> Self {
        Self::read(workspace, settings, account, false)
    }

    fn read(workspace: &Workspace, settings: &Settings, account: u32, refresh: bool) -> Self {
        let steam_running = crate::steam_sync::apply_ui::steam_running().ok();
        let managed = if refresh && steam_running == Some(false) {
            workspace.refresh_library_shortcuts(settings, account)
        } else {
            workspace.managed(settings, account)
        };
        let titles = workspace.title_settings(settings, account);
        let hidden_badges = workspace.hidden_badges(settings, account);
        let pending = workspace.pending_recovery(settings, account);
        let available = workspace.writes_available(settings, account);
        let error = managed
            .as_ref()
            .err()
            .or(pending.as_ref().err())
            .or(available.as_ref().err())
            .or(titles.as_ref().err())
            .or(hidden_badges.as_ref().err())
            .cloned();
        Self {
            managed: managed.unwrap_or_default(),
            hidden_badges: hidden_badges.unwrap_or_default(),
            titles: titles.unwrap_or_default(),
            hidden: workspace.hidden_games(settings, account),
            steam_running,
            collections: workspace.collection_preferences(settings, account),
            copies: workspace.copy_preferences(settings, account),
            pending_recovery: pending.unwrap_or(false),
            writes_available: available.unwrap_or(false) && error.is_none(),
            error,
        }
    }
}

pub(crate) struct Scan {
    snapshot: LibrarySnapshot,
    profiles: Result<Vec<Profile>, String>,
    target: Option<TargetState>,
    key_present: Result<bool, String>,
}

pub(crate) struct LibrarySnapshot {
    pub(crate) products: Vec<Product>,
    copy_pairs: Vec<Vec<StoreProductId>>,
}

impl LibrarySnapshot {
    fn new(products: Vec<Product>) -> Self {
        let copy_pairs = super::copies::matching::automatic_pairs(&products);
        Self {
            products,
            copy_pairs,
        }
    }

    #[cfg(windows)]
    pub(super) fn matching_copies<'a>(
        &'a self,
        id: &'a StoreProductId,
    ) -> impl Iterator<Item = &'a StoreProductId> {
        self.copy_pairs
            .iter()
            .find(|group| group.contains(id))
            .into_iter()
            .flatten()
            .filter(move |other| *other != id)
    }
}

impl Scan {
    pub(crate) fn load(workspace: &Workspace, settings: &Settings) -> Self {
        let mut products = workspace.scan(settings).products;
        products.extend(workspace.scan_gog().products);
        if settings.xbox_enabled {
            products.extend(workspace.scan_xbox(settings).products);
        }
        let snapshot = LibrarySnapshot::new(products);
        let profiles = workspace.profiles(settings);
        let target = settings
            .steam_profile
            .filter(|account| {
                profiles
                    .as_ref()
                    .is_ok_and(|profiles| profiles.iter().any(|profile| profile.id == *account))
            })
            .map(|account| {
                TargetState::for_library(workspace, settings, account, &snapshot.copy_pairs)
            });
        let key_present = workspace.key_present();
        Self {
            snapshot,
            profiles,
            target,
            key_present,
        }
    }
}

impl Desktop {
    #[cfg(windows)]
    pub fn initialize(&mut self, window: &Window, cx: &mut Context<Self>) {
        #[cfg(all(test, debug_assertions))]
        if crate::desktop::fixture_enabled() {
            return;
        }
        self.library_job(
            "Reading library…",
            "Couldn’t read the library",
            || {
                let workspace = Workspace::open()?;
                let settings_result = workspace.settings();
                let settings_error = settings_result.as_ref().err().cloned();
                let settings = settings_result.unwrap_or_default();
                let scan = Scan::load(&workspace, &settings);
                let dispatcher = std::env::current_exe().ok();
                Ok((workspace, settings, scan, settings_error, dispatcher))
            },
            |this, result, window, cx| {
                this.library_refresh_failed = result.is_err();
                if let Some((workspace, settings, scan, settings_error, dispatcher)) =
                    this.accept(result)
                {
                    this.workspace = Some(workspace);
                    this.settings = settings;
                    this.apply_appearance(window, cx);
                    this.reset_library_art();
                    this.dispatcher = dispatcher;
                    this.reset_settings_inputs(window, cx);
                    this.accept_scan(scan, window, cx);
                    if settings_error.is_none() {
                        this.load_background_status(window, cx);
                    }
                    this.error = settings_error;
                }
            },
            window,
            cx,
        );
    }

    #[cfg(target_arch = "wasm32")]
    pub fn load_fixture(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let profile = self.settings.steam_profile.unwrap_or(fixture::PROFILE);
        let scan = fixture::scan(profile, self.fixture_stores);
        self.settings.steam_profile = Some(profile);
        self.apply_appearance(window, cx);
        self.accept_scan(scan, window, cx);
        if let Some(snapshot) = &self.snapshot {
            self.library_art
                .seed_fixture_images(fixture::images(&snapshot.products));
        }
    }

    pub fn refresh(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(workspace) = self.workspace() else {
            #[cfg(all(windows, test, debug_assertions))]
            if crate::desktop::fixture_enabled() {
                self.update_library_projection(cx);
                self.footer.report("Library refreshed", false);
                return;
            }
            #[cfg(windows)]
            self.initialize(window, cx);
            #[cfg(target_arch = "wasm32")]
            {
                self.update_library_projection(cx);
                self.footer.report("Library refreshed", false);
            }
            return;
        };
        self.invalidate_preview();
        self.library_refresh_failed = false;
        let settings = self.settings.clone();
        self.library_job(
            "Refreshing library…",
            "Couldn’t read the library",
            move || Ok(Scan::load(&workspace, &settings)),
            |this, result, window, cx| {
                this.library_refresh_failed = result.is_err();
                if let Some(scan) = this.accept(result) {
                    this.accept_scan(scan, window, cx);
                    this.footer.report("Library refreshed", false);
                }
            },
            window,
            cx,
        );
    }

    pub(crate) fn accept_scan(&mut self, scan: Scan, window: &mut Window, cx: &mut Context<Self>) {
        self.toolbar.update_stores(&scan.snapshot.products);
        self.library.reconcile(&scan.snapshot.products);
        self.snapshot = Some(Arc::new(scan.snapshot));
        self.key_present = scan.key_present;
        self.reset_library_art();
        self.profiles_error = scan.profiles.as_ref().err().cloned();
        self.profiles = scan
            .profiles
            .unwrap_or_default()
            .into_iter()
            .map(|profile| ProfileItem {
                id: profile.id,
                label: profile.to_string().into(),
            })
            .collect();
        self.update_profile_picker(window, cx);
        self.accept_target(scan.target);
        self.collections.reset(window, cx);
    }

    pub fn accept_target(&mut self, target: Option<TargetState>) {
        let target_verified = target.as_ref().is_some_and(|target| target.error.is_none());
        if let Some(target) = target {
            self.library.title_settings = target.titles;
            match target.hidden {
                Ok(hidden) => {
                    self.library.hidden_ids = hidden;
                    self.library.hidden_error = None;
                }
                Err(error) => {
                    if self
                        .library
                        .destination
                        .as_ref()
                        .is_none_or(|(root, account)| {
                            root != &self.settings.steam_root
                                || Some(*account) != self.valid_account()
                        })
                    {
                        self.library.hidden_ids.clear();
                    }
                    self.library.hidden_error = Some(error);
                }
            }
            self.hidden_badges = target.hidden_badges;
            self.steam_running = target.steam_running;
            self.collections.saved = target.collections;
            self.copy_editor
                .load(target.copies, &mut self.library.copies);
            self.managed = target.managed;
            self.writes_available = target.writes_available;
            self.pending_recovery = target.pending_recovery;
            self.target_error = target.error;
        } else {
            self.managed.clear();
            self.hidden_badges.clear();
            self.library.title_settings = Default::default();
            self.library.hidden_ids.clear();
            self.library.hidden_error = None;
            self.library.hidden_expanded = false;
            self.steam_running = None;
            self.collections.saved = Ok(CollectionPreferences::default());
            self.copy_editor
                .load(Ok(Default::default()), &mut self.library.copies);
            self.writes_available = false;
            self.pending_recovery = false;
            self.target_error = None;
        }
        self.refresh_library_managed_status(target_verified);
    }

    fn update_profile_picker(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.profile_picker.update(cx, |picker, cx| {
            picker.set_items(SearchableVec::new(self.profiles.clone()), window, cx);
            if let Some(profile) = self.valid_account() {
                picker.set_selected_value(&profile, window, cx);
            } else {
                picker.set_selected_index(None, window, cx);
            }
        });
    }

    pub fn select_profile(&mut self, account: u32, window: &mut Window, cx: &mut Context<Self>) {
        #[cfg(target_arch = "wasm32")]
        if self.workspace.is_none() && self.valid_account() != Some(account) {
            if !self.profiles.iter().any(|profile| profile.id == account) {
                return;
            }
            self.settings.steam_profile = Some(account);
            self.invalidate_preview();
            clear_destination(self);
            let scan = fixture::scan(account, self.fixture_stores);
            self.accept_target(scan.target);
            self.collections.saved = Ok(self
                .collections
                .fixture_preferences
                .get(&account)
                .cloned()
                .unwrap_or_default());
            self.collections.reset(window, cx);
            self.update_profile_picker(window, cx);
            self.load_active_settings_category(window, cx);
            cx.notify();
            return;
        }
        let Some(workspace) = self.workspace() else {
            return;
        };
        if self.is_busy()
            || self.settings.steam_profile == Some(account)
            || !self.profiles.iter().any(|profile| profile.id == account)
        {
            return;
        }
        let mut settings = self.settings.clone();
        settings.steam_profile = Some(account);
        let inventory = self.snapshot.clone();
        self.invalidate_preview();
        self.job(
            "Validating Steam destination…",
            move || {
                workspace.save_settings(&settings)?;
                let pairs = inventory
                    .as_ref()
                    .map_or(&[][..], |scan| scan.copy_pairs.as_slice());
                let target = TargetState::for_library(&workspace, &settings, account, pairs);
                Ok((settings, target))
            },
            |this, result, window, cx| {
                if let Some((settings, target)) = this.accept(result) {
                    clear_destination(this);
                    this.settings = settings;
                    this.apply_appearance(window, cx);
                    this.reset_library_art();
                    this.accept_target(Some(target));
                    this.collections.reset(window, cx);
                    this.backups.reset();
                    this.load_active_settings_category(window, cx);
                }
                this.update_profile_picker(window, cx);
            },
            window,
            cx,
        );
    }
}
pub(crate) fn clear_destination(view: &mut Desktop) {
    view.library.selected.clear();
    view.feedback.clear_destination();
    #[cfg(windows)]
    view.artwork_publication.clear_offer();
    view.backups.reset();
}
