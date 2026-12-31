use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use sync2steam_core::{InstallationEvidence, InstallationState, Product, StoreProductId};
use sync2steam_steam::{
    ApplyOutcome, ChangeRequest, CollectionChange, CollectionNames, CollectionWritePlan,
    DesiredShortcut, InstallStatus, Installation, ManagedProfile, ManagedShortcut, Plan,
    PlannedChange, Profile,
};
use sync2steam_stores::epic::{self, EpicSnapshot};

use crate::{
    artwork::portrait_installation::ReviewedPortraits, epic_source::EpicSource,
    launch::current_dispatcher, settings::Settings, state, workspace::Workspace,
};

#[cfg(all(windows, feature = "desktop"))]
mod apply_selection;
#[cfg(all(feature = "desktop", any(windows, target_arch = "wasm32")))]
pub(crate) mod apply_ui;
mod artwork_inputs;
use artwork_inputs::{ArtworkContext, Choices, needs_artwork_evidence};
pub(crate) mod batches;
mod cli_drafts;
mod collection_preferences;
#[cfg(all(windows, feature = "desktop"))]
mod shortcut_restart;
#[cfg(all(windows, feature = "desktop"))]
pub(crate) use apply_selection::{
    CollectionSkip, ShortcutApplyResult, ShortcutSelection, ShortcutSelectionError,
};
#[cfg(all(windows, feature = "desktop"))]
pub(crate) use cli_drafts::LibraryDraft;
#[cfg(feature = "desktop")]
pub(crate) use collection_preferences::CollectionPreferences;

pub struct Preview {
    plan: Plan,
    state_root: PathBuf,
    pub changes: Vec<PlannedChange>,
    pub collection_changes: Vec<CollectionChange>,
    pub files: Vec<String>,
    pub profile: u32,
    pub dispatcher: PathBuf,
    pub warnings: Vec<String>,
    register_launch: bool,
    status_inputs: Option<StatusInputs>,
    portrait_inputs: Option<ReviewedPortraits>,
    legacy_artwork_inputs: Option<LegacyArtworkInputs>,
    store_inputs: Vec<Product>,
    title_inputs: BTreeMap<StoreProductId, Option<String>>,
    unified: Option<Box<cli_drafts::ReviewedLibrary>>,
    #[cfg(all(windows, feature = "desktop"))]
    shortcut_selection: Option<Box<apply_selection::ReviewedSelection>>,
}

struct LegacyArtworkInputs {
    settings: Settings,
    choices: Choices,
    hidden_badges: BTreeSet<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Observations {
    pub(crate) source: EpicSource,
    pub(crate) states: BTreeMap<String, InstallationState>,
}

pub(crate) fn parse_source_id(source: &str) -> Result<StoreProductId, String> {
    source
        .split_once(':')
        .and_then(|(store, key)| StoreProductId::new(store, key))
        .ok_or_else(|| "Invalid product in Steam draft.".into())
}

pub(crate) fn observe_installation(settings: &Settings, ids: &BTreeSet<String>) -> Observations {
    let mut observed = observe_epic_source(EpicSource::for_settings(settings), ids);
    if settings.xbox_enabled && ids.iter().any(|id| id.starts_with("xbox:")) {
        for product in crate::xbox::scan().products {
            if ids.contains(product.id.as_str()) && confirmed_status(&product).is_some() {
                observed
                    .states
                    .insert(product.id.to_string(), product.installation);
            }
        }
    }
    observed
}

fn observe_epic_source(source: EpicSource, ids: &BTreeSet<String>) -> Observations {
    let states = source.observe(ids, Instant::now() + Duration::from_secs(30));
    Observations { source, states }
}

struct StatusInputs {
    source: EpicSource,
    grayscale: bool,
    evidence: BTreeMap<String, Option<InstallStatus>>,
}

fn confirmed_status(product: &Product) -> Option<InstallStatus> {
    match (product.installation, product.installation_evidence) {
        (InstallationState::Installed, InstallationEvidence::VerifiedManifest) => {
            Some(InstallStatus::Installed)
        }
        (
            InstallationState::NotInstalled,
            InstallationEvidence::MissingLocation | InstallationEvidence::NoMatchingManifest,
        ) => Some(InstallStatus::NotInstalled),
        _ => None,
    }
}

fn confirmed_statuses(snapshot: &EpicSnapshot) -> BTreeMap<&str, InstallStatus> {
    snapshot
        .products
        .iter()
        .filter_map(|product| confirmed_status(product).map(|status| (product.id.as_str(), status)))
        .collect()
}

impl Preview {
    pub fn steam_root(&self) -> &Path {
        self.plan.root()
    }
}

impl Workspace {
    #[cfg(all(windows, feature = "desktop"))]
    pub fn steam_lifecycle(&self, root: &Path) -> Result<Installation, String> {
        let registered = crate::platform::steam_root()
            .ok_or("Windows has no registered Steam installation. Exit Steam manually.")?;
        let registered = Installation::open(&registered)
            .map_err(|error| format!("Validate registered Steam installation: {error}"))?;
        if registered.root() != root {
            return Err("Automatic close is available for the registered Steam installation. Exit Steam manually or turn off automatic close in Settings.".into());
        }
        Ok(registered)
    }

    pub fn profiles(&self, settings: &Settings) -> Result<Vec<Profile>, String> {
        self.steam(settings)?
            .named_profiles()
            .map_err(|error| format!("Steam profiles: {error}"))
    }

    pub fn managed(
        &self,
        settings: &Settings,
        profile: u32,
    ) -> Result<Vec<ManagedShortcut>, String> {
        self.planner(settings, profile)?
            .managed()
            .map_err(|error| format!("Managed shortcuts: {error}"))
    }

    #[cfg(all(feature = "desktop", any(windows, target_arch = "wasm32")))]
    pub(crate) fn refresh_library_shortcuts(
        &self,
        settings: &Settings,
        profile: u32,
    ) -> Result<Vec<ManagedShortcut>, String> {
        let planner = self.planner(settings, profile)?;
        let (games, removed) = planner
            .library_shortcuts()
            .map_err(|error| format!("Managed shortcuts: {error}"))?;
        if !removed || !planner.writes_available() {
            return Ok(games);
        }
        self.log_operation("Forget shortcuts removed in Steam", || {
            let _artwork_lock = self.lock_artwork()?;
            let saved = self.settings()?;
            if saved.steam_profile != Some(profile) || saved.steam_root != settings.steam_root {
                return Err("The Steam destination changed. Refresh the Library.".into());
            }
            planner
                .reconcile_removed()
                .map_err(|error| format!("Managed shortcuts: {error}"))?;
            self.managed(settings, profile)
        })
    }

    #[cfg(any(
        all(windows, feature = "desktop"),
        all(target_arch = "wasm32", feature = "web-preview")
    ))]
    pub fn writes_available(&self, settings: &Settings, profile: u32) -> Result<bool, String> {
        self.planner(settings, profile)
            .map(|planner| planner.writes_available())
    }

    pub fn preview_collections(
        &self,
        settings: &Settings,
        profile: u32,
        names: &CollectionNames,
    ) -> Result<Vec<CollectionChange>, String> {
        let planner = self.planner(settings, profile)?;
        self.with_collection_evidence(settings, |confirmed| {
            planner.preview_collections(names, confirmed)
        })
    }

    pub fn review_collection_write(
        &self,
        settings: &Settings,
        profile: u32,
        names: &CollectionNames,
    ) -> Result<CollectionWritePlan, String> {
        let planner = self.planner(settings, profile)?;
        self.with_collection_evidence(settings, |confirmed| {
            planner.review_collection_write(names, confirmed)
        })
    }

    pub fn apply_collection_write(
        &self,
        profile: u32,
        plan: &CollectionWritePlan,
    ) -> Result<ApplyOutcome, String> {
        self.log_operation("Update Steam collections", || {
            let settings = self.settings()?;
            let planner = self.planner(&settings, profile)?;
            self.with_collection_evidence(&settings, |confirmed| {
                planner.apply_collection_write(plan, confirmed)
            })
        })
    }

    fn with_collection_evidence<T>(
        &self,
        settings: &Settings,
        review: impl FnOnce(&BTreeMap<&str, InstallStatus>) -> std::io::Result<T>,
    ) -> Result<T, String> {
        let source = EpicSource::for_settings(settings);
        let pending = match &source {
            EpicSource::Legacy(root) => epic::pending_releases(root).ok(),
            _ => None,
        };
        let pending_ids = pending.as_ref().map(|ids| {
            ids.iter()
                .map(StoreProductId::as_str)
                .collect::<BTreeSet<_>>()
        });
        let snapshot = self.scan_epic(&source);
        let mut confirmed = confirmed_statuses(&snapshot);
        if matches!(source, EpicSource::Legacy(_)) {
            confirmed.retain(|id, status| {
                *status == InstallStatus::Installed
                    || pending_ids.as_ref().is_some_and(|ids| !ids.contains(id))
            });
        }
        review(&confirmed).map_err(|error| format!("Steam collections: {error}"))
    }

    pub fn preview(
        &self,
        settings: &Settings,
        profile: u32,
        additions: &[StoreProductId],
        removals: &[String],
    ) -> Result<Preview, String> {
        if additions.is_empty() && removals.is_empty() {
            return Err("Select one or more store products or managed shortcuts.".into());
        }
        if additions.len() + removals.len() > 128 {
            return Err("Review up to 128 shortcut changes in one preview.".into());
        }
        self.validate_copy_additions(
            settings,
            profile,
            additions.iter().map(StoreProductId::as_str),
        )?;
        let dispatcher = current_dispatcher()?;
        let planner = self.planner(settings, profile)?;
        let managed = planner
            .managed()
            .map_err(|error| format!("Managed shortcuts: {error}"))?;
        let source = EpicSource::for_settings(settings);
        let epic_ids = additions
            .iter()
            .filter(|id| id.store() == "epic")
            .map(ToString::to_string)
            .collect::<BTreeSet<_>>();
        let latest = if epic_ids.is_empty() {
            EpicSnapshot::default()
        } else {
            self.scan_epic(&source)
        };
        let gog = additions
            .iter()
            .any(|id| id.store() == "gog")
            .then(crate::gog_source::scan);
        let xbox = (settings.xbox_enabled && additions.iter().any(|id| id.store() == "xbox"))
            .then(|| self.scan_xbox(settings));
        let portrait_inputs = (needs_artwork_evidence(settings) && !additions.is_empty())
            .then(|| {
                self.review_portrait_installation(
                    settings,
                    profile,
                    &additions.iter().map(ToString::to_string).collect(),
                )
            })
            .transpose()?;
        let mut artwork_settings = settings.clone();
        artwork_settings.steam_profile = Some(profile);
        let hidden_badges = self.hidden_badges(settings, profile)?;
        let mut choices = Choices::new();
        let mut bytes = 0;
        let mut warnings = latest.warnings.clone();
        if let Some(snapshot) = &gog {
            warnings.extend(snapshot.warnings.iter().cloned());
        }
        let mut store_inputs = Vec::new();
        let mut title_inputs = BTreeMap::new();
        let titles = if additions.is_empty() {
            BTreeMap::new()
        } else {
            self.title_overrides(settings, profile)?
        };
        let mut requests = Vec::new();
        for id in additions {
            let product = match id.store() {
                "epic" => Self::selected_product(&latest, id)?,
                "xbox" => {
                    let product = xbox.as_ref().and_then(|snapshot| snapshot.products.iter().find(|product| &product.id == id))
                        .ok_or("Selected Xbox game is unavailable. Enable Xbox and refresh the library.")?;
                    store_inputs.push(product.clone());
                    product
                }
                "gog" => {
                    let product = gog
                        .as_ref()
                        .and_then(|snapshot| {
                            snapshot.products.iter().find(|product| &product.id == id)
                        })
                        .ok_or("Selected GOG game is unavailable. Refresh the library.")?;
                    store_inputs.push(product.clone());
                    product
                }
                _ => return Err("Unsupported store product.".into()),
            };
            let portrait_mode = if cfg!(not(windows))
                && id.store() == "gog"
                && settings.grayscale_uninstalled_steam
            {
                match product.installation {
                    InstallationState::Installed => Some(false),
                    InstallationState::NotInstalled => Some(true),
                    _ => None,
                }
            } else {
                portrait_inputs
                    .as_ref()
                    .and_then(|observed| observed.evidence.grayscale(id.as_str()))
            };
            let existing = managed.iter().find(|entry| entry.source_id == id.as_str());
            let synthetic_portrait_mode =
                if cfg!(not(windows)) && id.store() == "gog" && !settings.visual_cues.enabled() {
                    portrait_mode
                } else {
                    None
                };
            let artwork = self.review_assets(
                &artwork_settings,
                id.as_str(),
                ArtworkContext {
                    evidence: portrait_inputs.as_ref().map(|inputs| &inputs.evidence),
                    allow_fallback: existing.is_none_or(|entry| !entry.has_owned_portrait),
                    synthetic_portrait_mode,
                },
                &mut choices,
                &mut bytes,
                &mut warnings,
            )?;
            let title = if let Some(existing) = existing {
                existing.title.clone()
            } else {
                let saved = titles.get(id).cloned();
                title_inputs.insert(id.clone(), saved.clone());
                saved.unwrap_or_else(|| crate::title::presentation(id, &product.title))
            };
            let confirmed = confirmed_status(product);
            requests.push(ChangeRequest::Upsert(DesiredShortcut {
                source_id: id.to_string(),
                title,
                dispatcher: dispatcher.clone(),
                token: state::hash(id.as_str().as_bytes()),
                status: confirmed.unwrap_or_else(|| {
                    existing.map_or(InstallStatus::Unknown, |entry| entry.status)
                }),
                retain_portrait_mode: confirmed.is_none() || portrait_mode.is_none(),
                artwork,
            }));
        }
        for source_id in removals {
            requests.push(ChangeRequest::Remove {
                source_id: source_id.clone(),
            });
        }
        let plan = planner
            .preview_with_portraits(&requests, settings.grayscale_uninstalled_steam)
            .map_err(|error| format!("Steam preview: {error}"))?;
        warnings.extend(plan.warnings().iter().cloned());
        Ok(Preview {
            unified: None,
            collection_changes: Vec::new(),
            changes: plan.changes().to_vec(),
            files: plan.files(),
            profile,
            dispatcher,
            plan,
            state_root: self.root.clone(),
            warnings,
            register_launch: true,
            status_inputs: None,
            portrait_inputs,
            legacy_artwork_inputs: (!additions.is_empty()).then_some(LegacyArtworkInputs {
                settings: settings.clone(),
                choices,
                hidden_badges,
            }),
            store_inputs,
            title_inputs,
            #[cfg(all(windows, feature = "desktop"))]
            shortcut_selection: None,
        })
    }

    pub fn preview_status(&self, settings: &Settings, profile: u32) -> Result<Preview, String> {
        let planner = self.planner(settings, profile)?;
        let source = EpicSource::for_settings(settings);
        let latest = self.scan_epic(&source);
        let statuses = confirmed_statuses(&latest);
        let grayscale = settings.grayscale_uninstalled_steam;
        let mut warnings = latest.warnings.clone();
        let mut evidence = BTreeMap::new();
        let mut requests = Vec::new();
        for entry in planner
            .managed()
            .map_err(|error| format!("Managed shortcuts: {error}"))?
        {
            let confirmed = statuses.get(entry.source_id.as_str()).copied();
            let status = confirmed.unwrap_or(entry.status);
            let portrait = grayscale
                && confirmed.map_or(entry.grayscale_portrait, |status| {
                    status == InstallStatus::NotInstalled
                });
            if status == entry.status && portrait == entry.grayscale_portrait {
                continue;
            }
            evidence.insert(entry.source_id.clone(), confirmed);
            requests.push(ChangeRequest::RefreshStatus {
                source_id: entry.source_id,
                status,
            });
        }
        let plan = planner
            .preview_with_portraits(&requests, grayscale)
            .map_err(|error| format!("Steam status preview: {error}"))?;
        warnings.extend(plan.warnings().iter().cloned());
        Ok(Preview {
            unified: None,
            collection_changes: Vec::new(),
            changes: plan.changes().to_vec(),
            files: plan.files(),
            profile,
            dispatcher: current_dispatcher()?,
            plan,
            state_root: self.root.clone(),
            warnings,
            register_launch: false,
            status_inputs: Some(StatusInputs {
                source,
                grayscale,
                evidence,
            }),
            portrait_inputs: None,
            legacy_artwork_inputs: None,
            store_inputs: Vec::new(),
            title_inputs: BTreeMap::new(),
            #[cfg(all(windows, feature = "desktop"))]
            shortcut_selection: None,
        })
    }

    pub fn apply(&self, preview: &Preview) -> Result<ApplyOutcome, String> {
        self.log_operation("Apply Steam changes", || self.apply_reviewed(preview))
    }

    fn apply_reviewed(&self, preview: &Preview) -> Result<ApplyOutcome, String> {
        use sync2steam_steam::ChangeKind;
        if self.root != preview.state_root {
            return Err("The preview belongs to a different application state directory.".into());
        }
        if let Some(library) = &preview.unified {
            return self.apply_library_changes(preview, library);
        }
        #[cfg(all(windows, feature = "desktop"))]
        if let Some(selection) = &preview.shortcut_selection {
            return self.apply_shortcut_batch(preview, selection);
        }
        let _artwork_lock = self.lock_artwork()?;
        let planner = self.planner_at(preview.plan.root(), preview.plan.account())?;
        if !planner.writes_available() {
            return Err(
                "Steam writes are unavailable. Exit Steam completely and review the change again."
                    .into(),
            );
        }
        if let Some(inputs) = &preview.status_inputs {
            let settings = self.settings()?;
            let source = EpicSource::for_settings(&settings);
            let current = self.scan_epic(&source);
            let statuses = confirmed_statuses(&current);
            if source != inputs.source
                || settings.grayscale_uninstalled_steam != inputs.grayscale
                || inputs
                    .evidence
                    .iter()
                    .any(|(id, status)| statuses.get(id.as_str()).copied() != *status)
            {
                return Err("Installation evidence or artwork settings changed. Review the Steam update again.".into());
            }
        }
        let target = Settings {
            steam_root: preview.plan.root().to_owned(),
            ..Settings::default()
        };
        self.validate_title_inputs(&target, preview.profile, &preview.title_inputs)?;
        for change in preview
            .plan
            .changes()
            .iter()
            .filter(|change| preview.register_launch && change.kind != ChangeKind::Remove)
        {
            self.register_launch(&change.source_id, &change.token)?;
        }
        let copy_additions = || {
            preview
                .plan
                .changes()
                .iter()
                .filter(|change| preview.register_launch && change.kind == ChangeKind::Add)
                .map(|change| change.source_id.as_str())
        };
        let outcome = if preview.legacy_artwork_inputs.is_some()
            || !preview.store_inputs.is_empty()
            || copy_additions().next().is_some()
        {
            planner.apply_unified_with_check(&preview.plan, &BTreeMap::new(), || {
                self.validate_title_inputs(&target, preview.profile, &preview.title_inputs)
                    .map_err(std::io::Error::other)?;
                self.validate_copy_additions(&target, preview.profile, copy_additions())
                    .map_err(std::io::Error::other)?;
                if let Some(inputs) = &preview.legacy_artwork_inputs {
                    let settings = self.settings().map_err(std::io::Error::other)?;
                    if settings != inputs.settings
                        || self
                            .hidden_badges(&settings, preview.profile)
                            .map_err(std::io::Error::other)?
                            != inputs.hidden_badges
                    {
                        return Err(std::io::Error::other(
                            "Artwork settings changed. Review the Steam update again.",
                        ));
                    }
                    self.validate_artwork_choices(&settings, &inputs.choices)
                        .map_err(std::io::Error::other)?;
                }
                if let Some(inputs) = &preview.portrait_inputs {
                    let mut settings = self.settings().map_err(std::io::Error::other)?;
                    settings.steam_root = target.steam_root.clone();
                    let ids = inputs.evidence.modes.keys().cloned().collect();
                    if self
                        .review_portrait_installation(&settings, preview.profile, &ids)
                        .map_err(std::io::Error::other)?
                        != *inputs
                    {
                        return Err(std::io::Error::other(
                            "Installation status changed. Review the updated library.",
                        ));
                    }
                }
                if !preview.store_inputs.is_empty() {
                    let current = self.settings().map_err(std::io::Error::other)?;
                    validate_store_inputs(&current, &preview.store_inputs)
                        .map_err(std::io::Error::other)?;
                }
                Ok(())
            })
        } else {
            planner.apply(&preview.plan)
        };
        outcome.map_err(|error| format!("Apply Steam preview: {error}"))
    }

    fn validate_title_inputs(
        &self,
        settings: &Settings,
        profile: u32,
        inputs: &BTreeMap<StoreProductId, Option<String>>,
    ) -> Result<(), String> {
        if !inputs.is_empty() {
            let titles = self.title_overrides(settings, profile)?;
            if inputs
                .iter()
                .any(|(id, title)| titles.get(id) != title.as_ref())
            {
                return Err("A display title changed. Review again.".into());
            }
        }
        Ok(())
    }

    pub(crate) fn profile_state_file(
        &self,
        settings: &Settings,
        profile: u32,
        name: &str,
    ) -> Result<PathBuf, String> {
        if profile == 0 {
            return Err("Choose a Steam profile.".into());
        }
        let steam = self.steam(settings)?;
        let root = steam
            .root()
            .to_str()
            .ok_or("Unsupported Steam installation path.")?;
        Ok(self
            .root
            .join("library-profiles")
            .join(state::hash(root.as_bytes()))
            .join(profile.to_string())
            .join(name))
    }

    fn steam(&self, settings: &Settings) -> Result<Installation, String> {
        Installation::open(&settings.steam_root).map_err(|error| format!("Steam root: {error}"))
    }

    pub(crate) fn planner(
        &self,
        settings: &Settings,
        profile: u32,
    ) -> Result<ManagedProfile, String> {
        self.steam(settings)?
            .planner(profile, &self.root)
            .map_err(|error| format!("Steam profile {profile}: {error}"))
    }

    pub(crate) fn planner_at(&self, root: &Path, profile: u32) -> Result<ManagedProfile, String> {
        Installation::open(root)
            .and_then(|installation| installation.planner(profile, &self.root))
            .map_err(|error| format!("Steam profile {profile}: {error}"))
    }
}

fn validate_store_inputs(settings: &Settings, reviewed: &[Product]) -> Result<(), String> {
    for (store, name) in [("gog", "GOG"), ("xbox", "Xbox")] {
        let mut selected = reviewed.iter().filter(|p| p.id.store() == store).peekable();
        if selected.peek().is_none() {
            continue;
        }
        let current = match store {
            "gog" => crate::gog_source::scan().products,
            "xbox" if settings.xbox_enabled => crate::xbox::library(settings).products,
            _ => return Err("Enable Xbox and refresh the library.".into()),
        };
        if selected.any(|product| !current.contains(product)) {
            return Err(format!(
                "The selected {name} games changed. Try Apply again."
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sync2steam_core::{AccessEvidence, ProductEvidence};

    #[test]
    fn library_only_absence_does_not_confirm_a_steam_status() {
        let mut product = Product {
            id: StoreProductId::new("epic", "fixture:item:game").unwrap(),
            title: "Fixture game".into(),
            installation: InstallationState::NotInstalled,
            installation_evidence: InstallationEvidence::NoMatchingInstallRecord,
            evidence: ProductEvidence::LauncherCache,
            access: AccessEvidence::Unknown,
        };
        assert_eq!(confirmed_status(&product), None);

        product.installation_evidence = InstallationEvidence::NoMatchingManifest;
        assert_eq!(
            confirmed_status(&product),
            Some(InstallStatus::NotInstalled)
        );
    }
}
