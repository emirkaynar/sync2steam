use std::{
    collections::{BTreeMap, BTreeSet},
    fmt, io,
    path::Path,
    time::{Duration, Instant},
};

use sync2steam_core::{InstallationState, Product, StoreProductId};
use sync2steam_steam::{
    ApplyOutcome, ArtworkConflict, ArtworkConflictKind, ArtworkSlot, ChangeKind, ChangeRequest,
    DesiredShortcut, InstallStatus, PlannedChange, SharedPlanState, ShortcutCollectionError,
    ShortcutCollectionNames, ShortcutCollectionReview, ShortcutCollectionScope, ShortcutResolution,
};

use super::{
    CollectionPreferences, LibraryDraft,
    artwork_inputs::{ArtworkContext, Choices, SelectionStamp, needs_artwork_evidence},
};
use super::{
    EpicSnapshot, Observations, Preview, confirmed_status, observe_epic_source,
    observe_installation, parse_source_id,
};
use crate::{
    artwork::{
        portrait_installation::{Evidence as PortraitEvidence, Sources as PortraitSources},
        publish_to_steam::PendingIcons,
    },
    epic_source::EpicSource,
    launch::current_dispatcher,
    library::copies::CopyPreferences,
    settings::Settings,
    state,
    workspace::Workspace,
};

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct CollectionSkip {
    all: bool,
    aggregate: bool,
    stores: BTreeSet<String>,
}

impl CollectionSkip {
    pub(crate) fn including(mut self, other: Self) -> Self {
        self.all |= other.all;
        self.aggregate |= other.aggregate;
        self.stores.extend(other.stores);
        self
    }
}

#[derive(Debug)]
pub(crate) enum ShortcutSelectionError {
    Capacity(String),
    Collection {
        message: String,
        skip: CollectionSkip,
    },
    Artwork {
        message: String,
        kind: ArtworkConflictKind,
    },
    Other(String),
}

impl fmt::Display for ShortcutSelectionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Collection { message, .. }
            | Self::Artwork { message, .. }
            | Self::Capacity(message)
            | Self::Other(message) => formatter.write_str(message),
        }
    }
}

impl ShortcutSelectionError {
    pub(super) fn diagnostic_reason(&self) -> &'static str {
        match self {
            Self::Capacity(_) => "Reviewed batch exceeds its capacity",
            Self::Collection { .. } => "Collection needs review",
            Self::Artwork { kind, .. } => crate::diagnostics::artwork_conflict_reason(*kind),
            Self::Other(message) => crate::diagnostics::failure_reason(message),
        }
    }
}

fn shortcut_artwork_error(
    conflict: &ArtworkConflict,
    title: Option<&str>,
) -> ShortcutSelectionError {
    let game = title.map_or_else(
        || format!("Steam shortcut {}", conflict.app_id),
        |title| format!("“{title}”"),
    );
    let slot = crate::artwork::slot_name(conflict.slot);
    let message = match conflict.kind {
        ArtworkConflictKind::ForeignGrid => format!(
            "{game} · {slot}. An existing Steam image blocks this change. Move that image out of Steam’s grid folder before retrying Apply, or leave this game out of the selection."
        ),
        ArtworkConflictKind::RetainedColorPortrait => format!(
            "{game} · {slot}. Sync2Steam couldn’t verify its separately saved original portrait. Select the original cover in Details → Artwork and retry Apply, or leave this game out. Deleting Steam grid files won’t clear the saved original."
        ),
    };
    ShortcutSelectionError::Artwork {
        message,
        kind: conflict.kind,
    }
}

impl From<String> for ShortcutSelectionError {
    fn from(message: String) -> Self {
        Self::Other(message)
    }
}

impl From<&str> for ShortcutSelectionError {
    fn from(message: &str) -> Self {
        Self::Other(message.to_owned())
    }
}

fn planning_error(error: io::Error) -> ShortcutSelectionError {
    if let Some(collection) = error
        .get_ref()
        .and_then(|source| source.downcast_ref::<ShortcutCollectionError>())
    {
        let mut skip = CollectionSkip::default();
        match &collection.scope {
            ShortcutCollectionScope::Store(store) => {
                skip.stores.insert(store.clone());
            }
            ShortcutCollectionScope::Aggregate => skip.aggregate = true,
            ShortcutCollectionScope::All => skip.all = true,
        };
        return ShortcutSelectionError::Collection {
            message: collection.to_string(),
            skip,
        };
    }
    if super::batches::is_batch_limit(&error)
        || error.to_string() == "too many shortcuts in one reviewed batch"
    {
        return ShortcutSelectionError::Capacity(error.to_string());
    }
    ShortcutSelectionError::Other(error.to_string())
}

pub(super) struct ReviewedSelection {
    settings: Settings,
    preferences: CollectionPreferences,
    copies: CopyPreferences,
    observed: Observations,
    portrait_observed: Option<PortraitEvidence>,
    store_inputs: Vec<Product>,
    choices: Choices,
    hidden_badges: BTreeSet<String>,
    pending_icons: PendingIcons,
    completed_icons: BTreeSet<String>,
    blocked: BTreeMap<String, String>,
    title_inputs: BTreeMap<StoreProductId, Option<String>>,
    rename_inputs: BTreeMap<StoreProductId, RenameSelection>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct RenameSelection {
    pub old_title: String,
    pub title: String,
    pub saved: Option<String>,
    pub cleanup: bool,
}

impl LibraryDraft {
    fn title_product_ids(&self) -> impl Iterator<Item = &String> {
        self.additions.iter().chain(
            self.renames
                .iter()
                .filter_map(|(id, rename)| rename.cleanup.then_some(id)),
        )
    }
}

const SHORTCUT_BATCH_SIZE: usize = 64;

type BatchState = (SharedPlanState, Option<String>);

struct ShortcutBatch {
    draft: LibraryDraft,
    include_icons: bool,
    artwork: String,
    choices: Choices,
    hidden_badges: BTreeSet<String>,
    observed: Observations,
    portrait_observed: Option<PortraitEvidence>,
    store_inputs: Vec<Product>,
    collections: Vec<sync2steam_steam::CollectionChange>,
    groups: Vec<ShortcutCollectionReview>,
    blocked: BTreeMap<String, String>,
    title_inputs: BTreeMap<StoreProductId, Option<String>>,
    changes: Vec<PlannedChange>,
}

struct ShortcutInventory {
    source: EpicSource,
    epic: EpicSnapshot,
    other: Vec<Product>,
}

pub(crate) struct ShortcutSelection {
    settings: Settings,
    preferences: CollectionPreferences,
    copies: CopyPreferences,
    skip: CollectionSkip,
    before: BatchState,
    root: std::path::PathBuf,
    pending_icons: PendingIcons,
    icon_exclusions: BTreeSet<String>,
    batches: Vec<ShortcutBatch>,
    pub profile: u32,
    pub changes: Vec<PlannedChange>,
    pub blocked: BTreeMap<String, String>,
    pub collection_groups: Vec<ShortcutCollectionReview>,
    pub has_writes: bool,
    pub warnings: Vec<String>,
}

impl ShortcutSelection {
    pub fn steam_root(&self) -> &Path {
        &self.root
    }
}

#[derive(Default)]
pub(crate) struct ShortcutApplyResult {
    pub additions: usize,
    pub removals: usize,
    pub renames: usize,
    pub completed: BTreeSet<String>,
    pub blocked: BTreeSet<String>,
    pub warnings: Vec<String>,
    pub error: Option<String>,
}

#[derive(Clone, Copy)]
enum Intent<'a> {
    Add,
    Remove,
    Rename(&'a RenameSelection),
}

fn shortcut_draft(intents: &[(&String, Intent<'_>)]) -> LibraryDraft {
    let mut draft = LibraryDraft::default();
    for &(source, intent) in intents {
        match intent {
            Intent::Add => {
                draft.additions.insert(source.clone());
            }
            Intent::Remove => {
                draft.removals.insert(source.clone());
            }
            Intent::Rename(rename) => {
                draft.renames.insert(source.clone(), rename.clone());
            }
        }
    }
    draft
}

fn plan_shortcut_batches<T>(
    intents: &[(&String, Intent<'_>)],
    include_icons: bool,
    review: &mut impl FnMut(LibraryDraft, bool) -> Result<T, ShortcutSelectionError>,
    output: &mut Vec<T>,
) -> Result<(), ShortcutSelectionError> {
    let draft = shortcut_draft(intents);
    let include_icons = include_icons && !(draft.additions.is_empty() && draft.removals.is_empty());
    match review(draft, include_icons) {
        Ok(batch) => output.push(batch),
        Err(ShortcutSelectionError::Capacity(_)) if include_icons => {
            plan_shortcut_batches(intents, false, review, output)?;
        }
        Err(ShortcutSelectionError::Capacity(_)) if intents.len() > 1 => {
            let (first, last) = intents.split_at(intents.len() / 2);
            plan_shortcut_batches(first, false, review, output)?;
            plan_shortcut_batches(last, include_icons, review, output)?;
        }
        Err(error) => return Err(error),
    }
    Ok(())
}

impl Workspace {
    pub(crate) fn preview_shortcut_selection(
        &self,
        settings: &Settings,
        profile: u32,
        expected: &LibraryDraft,
        skip: CollectionSkip,
    ) -> Result<ShortcutSelection, ShortcutSelectionError> {
        if !expected.additions.is_disjoint(&expected.removals)
            || expected
                .renames
                .keys()
                .any(|id| expected.additions.contains(id) || expected.removals.contains(id))
            || !expected.updates.is_empty()
            || expected.status
            || expected.artwork
            || expected.collections
        {
            return Err("Select games to add or remove.".into());
        }
        let intents: Vec<_> = expected
            .removals
            .iter()
            .map(|id| (id, Intent::Remove))
            .chain(
                expected
                    .renames
                    .iter()
                    .map(|(id, rename)| (id, Intent::Rename(rename))),
            )
            .chain(expected.additions.iter().map(|id| (id, Intent::Add)))
            .collect();
        let icon_exclusions = expected
            .additions
            .union(&expected.removals)
            .chain(expected.renames.keys())
            .cloned()
            .collect();
        let inventory = self.shortcut_inventory(settings, expected.title_product_ids());
        let mut state = None;
        let mut changes = Vec::new();
        let mut warnings = BTreeSet::new();
        let mut blocked = BTreeMap::new();
        let mut collection_groups = BTreeMap::new();
        let mut has_writes = false;
        let mut batches = Vec::new();
        let mut added_ids = BTreeSet::new();
        let mut added_titles = BTreeSet::new();
        let mut review = |draft, include_icons: bool| {
            let preview = self.preview_shortcut_batch(
                settings,
                profile,
                &draft,
                skip.clone(),
                include_icons.then_some(&icon_exclusions),
                &inventory,
            )?;
            if (draft.additions.len() + draft.removals.len() + draft.renames.len() > 1
                || include_icons)
                && !preview.plan.shortcut_batch_has_backup_headroom()
            {
                return Err(ShortcutSelectionError::Capacity(
                    "Artwork requires another batch.".into(),
                ));
            }
            let reviewed = preview
                .shortcut_selection
                .as_ref()
                .ok_or("Select games again.")?;
            let before = preview.plan.shortcut_batch_state(false);
            let inputs = (
                before,
                preview.steam_root().to_path_buf(),
                reviewed.preferences.clone(),
                reviewed.pending_icons.clone(),
                reviewed.copies.clone(),
            );
            if let Some(expected) = &state {
                if *expected != inputs {
                    return Err("Steam or its settings changed while preparing Apply.".into());
                }
            } else {
                state = Some(inputs);
            }
            for change in &preview.changes {
                if (change.kind == ChangeKind::Add && !added_ids.insert(change.app_id))
                    || ((change.kind == ChangeKind::Add
                        || draft.renames.contains_key(&change.source_id))
                        && !added_titles.insert(change.title.to_ascii_lowercase()))
                {
                    return Err("Two selected games would use the same Steam shortcut. Change the selection and try again.".into());
                }
            }
            changes.extend(preview.changes.iter().cloned());
            warnings.extend(preview.warnings);
            blocked.extend(reviewed.blocked.clone());
            has_writes |= !preview.files.is_empty();
            for group in preview.plan.collection_groups() {
                let summary = collection_groups
                    .entry(group.scope.clone())
                    .or_insert_with(|| group.clone());
                summary.added.extend(&group.added);
                summary.removed.extend(&group.removed);
            }
            Ok(ShortcutBatch {
                draft,
                include_icons,
                artwork: preview.plan.artwork_fingerprint(),
                choices: reviewed.choices.clone(),
                hidden_badges: reviewed.hidden_badges.clone(),
                observed: reviewed.observed.clone(),
                portrait_observed: reviewed.portrait_observed.clone(),
                store_inputs: reviewed.store_inputs.clone(),
                collections: preview.collection_changes,
                groups: preview.plan.collection_groups().to_vec(),
                blocked: reviewed.blocked.clone(),
                title_inputs: reviewed.title_inputs.clone(),
                changes: preview.changes,
            })
        };
        let mut chunks = intents.chunks(SHORTCUT_BATCH_SIZE).peekable();
        while let Some(chunk) = chunks.next() {
            plan_shortcut_batches(chunk, chunks.peek().is_none(), &mut review, &mut batches)?;
        }
        let (before, root, preferences, pending_icons, copies) =
            state.ok_or("Select games to add or remove.")?;
        Ok(ShortcutSelection {
            settings: settings.clone(),
            profile,
            skip,
            before,
            root,
            preferences,
            copies,
            pending_icons,
            icon_exclusions,
            batches,
            changes,
            blocked,
            collection_groups: collection_groups.into_values().collect(),
            has_writes,
            warnings: warnings.into_iter().collect(),
        })
    }

    fn rebuild_shortcut_batch(
        &self,
        selection: &ShortcutSelection,
        batch: &ShortcutBatch,
        before: &BatchState,
        committed_removals: &BTreeSet<String>,
        inventory: &ShortcutInventory,
    ) -> Result<Preview, String> {
        let preview = self
            .preview_shortcut_batch(
                &selection.settings,
                selection.profile,
                &batch.draft,
                selection.skip.clone(),
                batch.include_icons.then_some(&selection.icon_exclusions),
                inventory,
            )
            .map_err(|error| error.to_string())?;
        let fresh = preview
            .shortcut_selection
            .as_ref()
            .ok_or("Select games again.")?;
        let pending_matches = fresh
            .pending_icons
            .iter()
            .filter(|(source, _)| !committed_removals.contains(*source))
            .eq(selection
                .pending_icons
                .iter()
                .filter(|(source, _)| !committed_removals.contains(*source)));
        if preview.plan.shortcut_batch_state(false) != *before
            || fresh.choices != batch.choices
            || fresh.hidden_badges != batch.hidden_badges
            || fresh.observed != batch.observed
            || fresh.portrait_observed != batch.portrait_observed
            || fresh.store_inputs != batch.store_inputs
            || fresh.preferences != selection.preferences
            || fresh.copies != selection.copies
            || fresh.title_inputs != batch.title_inputs
            || fresh.blocked != batch.blocked
            || preview.changes != batch.changes
            || !pending_matches
            || preview.plan.artwork_fingerprint() != batch.artwork
        {
            return Err("Steam or the selected games changed. Apply again to continue.".into());
        }
        Ok(preview)
    }

    pub(crate) fn preflight_shortcut_selection(
        &self,
        selection: &ShortcutSelection,
    ) -> Result<(), String> {
        let committed_removals = BTreeSet::new();
        let inventory = selection.inventory(self);
        for batch in &selection.batches {
            let fresh = self.rebuild_shortcut_batch(
                selection,
                batch,
                &selection.before,
                &committed_removals,
                &inventory,
            )?;
            if fresh.collection_changes != batch.collections
                || fresh.plan.collection_groups() != batch.groups
            {
                return Err("Steam collections changed. Apply again to continue.".into());
            }
        }
        Ok(())
    }

    pub(crate) fn apply_shortcut_selection(
        &self,
        selection: &ShortcutSelection,
    ) -> ShortcutApplyResult {
        let mut result = self
            .apply_shortcut_selection_with(selection, |preview| self.apply(preview).map(|_| ()));
        if result.renames != 0
            && let Err(error) = self.finish_title_renames(&selection.settings, selection.profile)
        {
            result.error.get_or_insert(error);
        }
        if result.error.is_none()
            && selection.has_writes
            && let Err(error) = self.with_background_policy_lock(|| {
                self.acknowledge_collection_names(
                    &selection.settings,
                    selection.profile,
                    &selection.preferences,
                    &selection.collection_groups,
                )
            })
        {
            result.error = Some(error);
        }
        result
    }

    fn shortcut_inventory<'a>(
        &self,
        settings: &Settings,
        additions: impl Iterator<Item = &'a String>,
    ) -> ShortcutInventory {
        let mut has_xbox = false;
        let (mut has_epic, mut has_gog) = (false, false);
        for id in additions {
            has_epic |= id.starts_with("epic:");
            has_xbox |= id.starts_with("xbox:");
            has_gog |= id.starts_with("gog:");
        }
        let (source, epic) = if has_epic {
            let source = EpicSource::for_settings(settings);
            let snapshot = self.scan_epic(&source);
            (source, snapshot)
        } else {
            (EpicSource::Unavailable, EpicSnapshot::default())
        };
        let mut other = if has_gog {
            crate::gog_source::scan().products
        } else {
            Vec::new()
        };
        if settings.xbox_enabled && has_xbox {
            other.extend(self.scan_xbox(settings).products);
        }
        ShortcutInventory {
            source,
            epic,
            other,
        }
    }

    fn apply_shortcut_selection_with(
        &self,
        selection: &ShortcutSelection,
        mut apply: impl FnMut(&Preview) -> Result<(), String>,
    ) -> ShortcutApplyResult {
        let mut result = ShortcutApplyResult {
            blocked: selection.blocked.keys().cloned().collect(),
            ..Default::default()
        };
        let update = sync2steam_steam::BackupUpdate::new();
        let mut before = selection.before.clone();
        let mut committed_removals = BTreeSet::new();
        let inventory = selection.inventory(self);
        for (index, batch) in selection.batches.iter().enumerate() {
            let additions = batch
                .changes
                .iter()
                .filter(|change| change.kind == ChangeKind::Add);
            let removals = batch
                .changes
                .iter()
                .filter(|change| change.kind == ChangeKind::Remove);
            let renames = batch.changes.iter().filter(|change| {
                change.kind == ChangeKind::Update
                    && batch.draft.renames.contains_key(&change.source_id)
            });
            let count = |prefix: &str| {
                additions
                    .clone()
                    .chain(removals.clone())
                    .chain(renames.clone())
                    .filter(|change| change.source_id.starts_with(prefix))
                    .count()
            };
            self.log(crate::diagnostics::Event::ShortcutBatch {
                index: index + 1,
                total: selection.batches.len(),
                additions: additions.clone().count(),
                removals: removals.clone().count(),
                xbox: count("xbox:"),
                gog: count("gog:"),
                epic: count("epic:"),
            });
            let applied = self
                .log_operation("Revalidate Steam batch", || {
                    self.rebuild_shortcut_batch(
                        selection,
                        batch,
                        &before,
                        &committed_removals,
                        &inventory,
                    )
                })
                .and_then(|mut preview| {
                    let groups = preview.plan.collection_groups();
                    // Earlier batches can already have repaired memberships that were
                    // also visible during this batch's review.
                    let collections_match =
                        if index == 0 {
                            groups == batch.groups
                                && preview.collection_changes == batch.collections
                        } else {
                            let same_group = |fresh: &ShortcutCollectionReview,
                                          reviewed: &ShortcutCollectionReview| {
                            fresh.scope == reviewed.scope
                                && fresh.id == reviewed.id
                                && fresh.name == reviewed.name
                        };
                            batch.groups.iter().all(|reviewed| {
                                groups.iter().any(|fresh| same_group(fresh, reviewed))
                            }) && groups.iter().all(|fresh| {
                                batch.groups.iter().any(|reviewed| {
                                    same_group(fresh, reviewed)
                                        && fresh.added.is_subset(&reviewed.added)
                                        && fresh.removed.is_subset(&reviewed.removed)
                                }) || (fresh.added.is_empty()
                                    && fresh.removed.is_empty()
                                    && selection.batches[..index].iter().any(|previous| {
                                        previous
                                            .groups
                                            .iter()
                                            .any(|reviewed| same_group(fresh, reviewed))
                                    }))
                            })
                        };
                    if !collections_match {
                        return Err("Steam collections changed. Apply again to continue.".into());
                    }
                    preview.plan.group_backup(&update);
                    let after = preview.plan.shortcut_batch_state(true);
                    apply(&preview)?;
                    Ok((after, preview.warnings))
                });
            match applied {
                Ok((after, warnings)) => {
                    before = after;
                    result.additions += additions.clone().count();
                    result.removals += removals.clone().count();
                    result.renames += renames.clone().count();
                    committed_removals
                        .extend(removals.clone().map(|change| change.source_id.clone()));
                    result.completed.extend(
                        additions
                            .chain(removals)
                            .chain(renames)
                            .map(|change| change.source_id.clone()),
                    );
                    result.warnings.extend(warnings);
                }
                Err(error) => {
                    result.error = Some(error);
                    break;
                }
            }
        }
        result
    }
}

impl ShortcutSelection {
    fn inventory(&self, workspace: &Workspace) -> ShortcutInventory {
        workspace.shortcut_inventory(
            &self.settings,
            self.batches
                .iter()
                .flat_map(|batch| batch.draft.title_product_ids()),
        )
    }
}

impl Workspace {
    fn preview_shortcut_batch(
        &self,
        settings: &Settings,
        profile: u32,
        expected: &LibraryDraft,
        skip: CollectionSkip,
        icon_exclusions: Option<&BTreeSet<String>>,
        inventory: &ShortcutInventory,
    ) -> Result<Preview, ShortcutSelectionError> {
        let count = expected.additions.len() + expected.removals.len() + expected.renames.len();
        if count == 0
            || !expected.additions.is_disjoint(&expected.removals)
            || !expected.updates.is_empty()
            || expected.status
            || expected.artwork
            || expected.collections
        {
            return Err("Select games to add or remove.".into());
        }
        if settings.steam_profile != Some(profile) || self.settings()? != *settings {
            return Err("The Steam destination changed. Select the games again.".into());
        }
        let planner = self.planner(settings, profile)?;
        if planner.pending_recovery().map_err(planning_error)? {
            return Err("Open Settings → Advanced to recover the previous change.".into());
        }
        let existing = planner
            .verified_shortcut_bindings()
            .map_err(planning_error)?;
        let resolutions = if expected.additions.is_empty() {
            BTreeMap::new()
        } else {
            planner.shortcut_resolutions().map_err(planning_error)?
        };
        let mut blocked = BTreeMap::new();
        let managed: BTreeSet<_> = existing
            .iter()
            .map(|game| game.source_id.as_str())
            .collect();
        let additions: BTreeSet<_> = expected
            .additions
            .iter()
            .filter_map(|source| match resolutions.get(source) {
                None | Some(ShortcutResolution::Missing) => Some(source.clone()),
                Some(ShortcutResolution::Verified { .. }) => {
                    blocked.insert(
                        source.clone(),
                        "The shortcut already exists in Steam.".into(),
                    );
                    None
                }
                Some(ShortcutResolution::Ambiguous | ShortcutResolution::Unreadable) => {
                    blocked.insert(
                        source.clone(),
                        "The Steam shortcut could not be verified.".into(),
                    );
                    None
                }
            })
            .collect();
        let dispatcher = current_dispatcher()?;
        self.validate_copy_additions(settings, profile, additions.iter().map(String::as_str))?;
        let preferences = self.collection_preferences(settings, profile)?;
        let copies = self.copy_preferences(settings, profile)?;
        let titles = self.title_overrides(settings, profile)?;
        let mut title_inputs = BTreeMap::new();
        let mut rename_inputs = BTreeMap::new();
        let mut stores = if preferences.enabled && !skip.all {
            preferences.enabled_store_names(settings)
        } else {
            Default::default()
        };
        stores.retain(|store, _| !skip.stores.contains(store));
        let names = ShortcutCollectionNames {
            stores,
            aggregate: (preferences.enabled && !skip.all && !skip.aggregate)
                .then(|| preferences.aggregate.clone()),
            links: copies
                .links
                .iter()
                .map(|(anchor, link)| {
                    (
                        anchor.clone(),
                        link.alternates().map(str::to_owned).collect(),
                    )
                })
                .collect(),
        };
        let epic_ids: BTreeSet<_> = additions
            .iter()
            .filter(|id| id.starts_with("epic:"))
            .cloned()
            .collect();
        let scanned = observe_epic_source(inventory.source.clone(), &epic_ids);
        let portrait_observed =
            (needs_artwork_evidence(settings) && !additions.is_empty()).then(|| {
                // A GOG-only batch skips the Epic catalog scan, but linked copies
                // still need the same installation sources used at commit time.
                PortraitSources::for_settings(settings).observe(
                    &additions,
                    &managed,
                    &copies,
                    Instant::now() + Duration::from_secs(25),
                )
            });
        let hidden_badges = self.hidden_badges(settings, profile)?;
        let pending_icons = self.pending_icons(settings, profile)?;
        let mut warnings = Vec::new();
        let mut requests = Vec::new();
        let mut choices = Choices::new();
        let mut store_inputs = Vec::new();
        let mut bytes = 0;
        for source in &additions {
            let id = parse_source_id(source)?;
            let override_title = titles.get(&id).cloned();
            title_inputs.insert(id.clone(), override_title.clone());
            let (product, status) = match id.store() {
                "epic" => (
                    Self::selected_product(&inventory.epic, &id)?,
                    match scanned.states.get(source) {
                        Some(InstallationState::Installed) => InstallStatus::Installed,
                        Some(InstallationState::NotInstalled) => InstallStatus::NotInstalled,
                        _ => InstallStatus::Unknown,
                    },
                ),
                "gog" | "xbox" => {
                    let product = inventory
                        .other
                        .iter()
                        .find(|product| product.id == id)
                        .ok_or("Selected store game is unavailable. Refresh the library.")?;
                    store_inputs.push(product.clone());
                    (
                        product,
                        confirmed_status(product).unwrap_or(InstallStatus::Unknown),
                    )
                }
                _ => return Err("Unsupported store product.".into()),
            };
            let grayscale = portrait_observed
                .as_ref()
                .and_then(|observed| observed.grayscale(source));
            let artwork = self.review_assets(
                settings,
                source,
                ArtworkContext {
                    evidence: portrait_observed.as_ref(),
                    allow_fallback: true,
                    synthetic_portrait_mode: None,
                },
                &mut choices,
                &mut 0,
                &mut warnings,
            )?;
            bytes += artwork.iter().map(|asset| asset.size()).sum::<usize>();
            if bytes > 128 * 1024 * 1024 {
                return Err(ShortcutSelectionError::Capacity(
                    "Artwork requires another batch.".into(),
                ));
            }
            requests.push(ChangeRequest::Upsert(DesiredShortcut {
                source_id: source.clone(),
                title: override_title
                    .unwrap_or_else(|| crate::title::presentation(&id, &product.title)),
                dispatcher: dispatcher.clone(),
                token: state::hash(source.as_bytes()),
                status,
                retain_portrait_mode: grayscale.is_none(),
                artwork,
            }));
        }
        requests.extend(expected.removals.iter().filter_map(|source| {
            if managed.contains(source.as_str()) {
                Some(ChangeRequest::Remove {
                    source_id: source.clone(),
                })
            } else {
                blocked.insert(
                    source.clone(),
                    "The Steam shortcut could not be verified or was removed.".into(),
                );
                None
            }
        }));
        for (source, rename) in &expected.renames {
            let id = parse_source_id(source)?;
            let Some(entry) = existing.iter().find(|entry| entry.source_id == *source) else {
                blocked.insert(
                    source.clone(),
                    "The Steam shortcut could not be verified or was removed.".into(),
                );
                continue;
            };
            if entry.title != rename.old_title {
                blocked.insert(
                    source.clone(),
                    format!(
                        "The Steam title is now '{}'. Select the rename again.",
                        entry.title
                    ),
                );
                continue;
            }
            let matches = if rename.cleanup {
                let product = match id.store() {
                    "epic" => Self::selected_product(&inventory.epic, &id).ok(),
                    _ => inventory.other.iter().find(|product| product.id == id),
                };
                entry.title_matches_ledger
                    && product.is_some_and(|product| product.title == entry.title)
                    && self.title_cleanup_matches(
                        settings,
                        profile,
                        &id,
                        &entry.title,
                        &rename.title,
                    )?
            } else {
                self.pending_title_renames_match(
                    settings,
                    profile,
                    [(&id, rename.old_title.as_str(), rename.title.as_str())],
                )?
            };
            if titles.get(&id) != rename.saved.as_ref() || !matches {
                blocked.insert(
                    source.clone(),
                    "The pending rename changed. Select the rename again.".into(),
                );
                continue;
            }
            title_inputs.insert(id.clone(), rename.saved.clone());
            rename_inputs.insert(id, rename.clone());
            requests.push(ChangeRequest::Rename {
                source_id: source.clone(),
                old_title: rename.old_title.clone(),
                title: rename.title.clone(),
            });
        }
        let has_add_remove = requests.iter().any(|request| {
            matches!(
                request,
                ChangeRequest::Upsert(_) | ChangeRequest::Remove { .. }
            )
        });
        for (source, choice) in pending_icons
            .iter()
            .filter(|_| has_add_remove && icon_exclusions.is_some())
        {
            if !managed.contains(source.as_str())
                || icon_exclusions.is_some_and(|excluded| excluded.contains(source))
            {
                continue;
            }
            let icon = self.artwork_choice_for_preferences(
                settings,
                &parse_source_id(source)?,
                ArtworkSlot::Icon,
            )?;
            let Some(icon) = icon.filter(|current| current.path == *choice) else {
                continue;
            };
            let stamp = SelectionStamp::new(&icon, true);
            match icon.load() {
                Ok(icon) if bytes + icon.size() <= 128 * 1024 * 1024 => {
                    bytes += icon.size();
                    choices.insert((source.clone(), ArtworkSlot::Icon), Some(stamp));
                    requests.push(ChangeRequest::RefreshArtwork {
                        source_id: source.clone(),
                        artwork: vec![icon],
                    });
                }
                Ok(_) => break,
                Err(error) => warnings.push(error),
            }
        }
        let plan = planner
            .preview_add_remove_with_collection_intent(
                &requests,
                settings.grayscale_uninstalled_steam,
                &names,
                &preferences.collection_intent(&names),
            )
            .map_err(|error| {
                if let Some(conflict) = error
                    .get_ref()
                    .and_then(|source| source.downcast_ref::<ArtworkConflict>())
                {
                    let title = requests
                        .iter()
                        .find_map(|request| match request {
                            ChangeRequest::Upsert(game) if game.source_id == conflict.source_id => {
                                Some(game.title.as_str())
                            }
                            _ => None,
                        })
                        .or_else(|| {
                            existing.iter().find_map(|game| {
                                (game.source_id == conflict.source_id)
                                    .then_some(game.title.as_str())
                            })
                        });
                    shortcut_artwork_error(conflict, title)
                } else {
                    planning_error(error)
                }
            })?;
        for source in plan.blocked_shortcuts() {
            blocked
                .entry(source.to_owned())
                .or_insert_with(|| "The Steam shortcut could not be verified.".into());
        }
        let mut added = BTreeSet::new();
        let mut removed = BTreeSet::new();
        let mut completed_icons = BTreeSet::new();
        for change in plan.changes() {
            match change.kind {
                ChangeKind::Add => {
                    added.insert(change.source_id.clone());
                }
                ChangeKind::Remove => {
                    removed.insert(change.source_id.clone());
                }
                ChangeKind::Update
                    if change.artwork_changes != 0
                        && choices.contains_key(&(change.source_id.clone(), ArtworkSlot::Icon)) =>
                {
                    completed_icons.insert(change.source_id.clone());
                }
                _ => {}
            }
        }
        let unblocked = |sources: &BTreeSet<String>| {
            sources
                .iter()
                .filter(|source| !blocked.contains_key(*source))
                .cloned()
                .collect::<BTreeSet<_>>()
        };
        if added != unblocked(&expected.additions) || removed != unblocked(&expected.removals) {
            return Err("This Steam library changed. Refresh and select the games again.".into());
        }
        completed_icons.extend(removed);
        warnings.extend_from_slice(plan.warnings());
        Ok(Preview {
            collection_changes: plan.collection_changes().to_vec(),
            changes: plan.changes().to_vec(),
            files: plan.files(),
            warnings,
            profile,
            dispatcher,
            plan,
            state_root: self.root.clone(),
            register_launch: false,
            status_inputs: None,
            portrait_inputs: None,
            legacy_artwork_inputs: None,
            store_inputs: Vec::new(),
            title_inputs: BTreeMap::new(),
            unified: None,
            shortcut_selection: Some(Box::new(ReviewedSelection {
                settings: settings.clone(),
                preferences,
                copies,
                observed: scanned,
                portrait_observed,
                store_inputs,
                choices,
                hidden_badges,
                pending_icons,
                completed_icons,
                blocked,
                title_inputs,
                rename_inputs,
            })),
        })
    }

    pub(crate) fn remember_restart_preference(
        &self,
        preview: &mut ShortcutSelection,
    ) -> Result<Settings, String> {
        self.with_background_policy_lock(|| {
            let mut current = self.settings()?;
            if current != preview.settings {
                return Err("Steam settings changed. Check the destination and try again.".into());
            }
            current.ask_before_steam_restart = false;
            state::write_json(&self.root.join("settings.json"), &current)
                .map_err(|error| format!("Save restart preference: {error}"))?;
            preview.settings = current.clone();
            Ok(current)
        })
    }

    pub(super) fn apply_shortcut_batch(
        &self,
        preview: &Preview,
        review: &ReviewedSelection,
    ) -> Result<ApplyOutcome, String> {
        self.apply_shortcut_batch_with(preview, review, |planner, check| {
            planner.apply_unified_with_check(&preview.plan, &Default::default(), check)
        })
    }

    fn apply_shortcut_batch_with(
        &self,
        preview: &Preview,
        review: &ReviewedSelection,
        apply: impl FnOnce(
            &sync2steam_steam::ManagedProfile,
            &dyn Fn() -> io::Result<()>,
        ) -> io::Result<ApplyOutcome>,
    ) -> Result<ApplyOutcome, String> {
        let _artwork_lock = self.lock_artwork()?;
        self.with_background_policy_lock(|| {
            self.log_operation("Check shortcut inputs", || {
                self.validate_shortcut_inputs(preview.profile, review)
            })?;
            let planner = self.planner(&review.settings, preview.profile)?;
            if preview
                .changes
                .iter()
                .any(|change| change.kind == ChangeKind::Add)
            {
                self.log_operation("Register shortcut launches", || {
                    for change in preview
                        .changes
                        .iter()
                        .filter(|change| change.kind == ChangeKind::Add)
                    {
                        self.register_launch(&change.source_id, &change.token)?;
                    }
                    Ok(())
                })?;
            }
            let outcome = apply(&planner, &|| {
                self.validate_copy_additions(
                    &review.settings,
                    preview.profile,
                    preview
                        .changes
                        .iter()
                        .filter(|change| change.kind == ChangeKind::Add)
                        .map(|change| change.source_id.as_str()),
                )
                .map_err(io::Error::other)?;
                self.validate_shortcut_inputs(preview.profile, review)
                    .map_err(io::Error::other)
            })
            .inspect_err(|error| self.log_io_failure("Write Steam transaction", error))
            .map_err(|error| format!("Could not save Steam changes: {error}"))?;
            if !review.completed_icons.is_empty() {
                let mut pending = review.pending_icons.clone();
                pending.retain(|source, _| !review.completed_icons.contains(source));
                // A leftover request is harmless and rechecks the exact saved icon.
                let _ = self.write_pending_icons(&review.settings, preview.profile, &pending);
            }
            Ok(outcome)
        })
    }

    fn validate_shortcut_inputs(
        &self,
        profile: u32,
        review: &ReviewedSelection,
    ) -> Result<(), String> {
        if self.settings()? != review.settings
            || self.collection_preferences(&review.settings, profile)? != review.preferences
            || self.copy_preferences(&review.settings, profile)? != review.copies
            || self.hidden_badges(&review.settings, profile)? != review.hidden_badges
        {
            return Err("Steam settings changed. Try Apply again.".into());
        }
        if self.pending_icons(&review.settings, profile)? != review.pending_icons {
            return Err("An icon choice changed. Try Apply again.".into());
        }
        self.validate_title_inputs(&review.settings, profile, &review.title_inputs)?;
        self.validate_rename_inputs(&review.settings, profile, &review.rename_inputs)?;
        let epic_ids: BTreeSet<_> = review.observed.states.keys().cloned().collect();
        if !epic_ids.is_empty()
            && observe_installation(&review.settings, &epic_ids) != review.observed
        {
            return Err("Installation status changed. Try Apply again.".into());
        }
        if let Some(observed) = &review.portrait_observed {
            let entries = self
                .planner(&review.settings, profile)?
                .verified_shortcut_bindings()
                .map_err(|error| error.to_string())?;
            let managed = entries
                .iter()
                .map(|entry| entry.source_id.as_str())
                .collect();
            let fresh = PortraitSources::for_settings(&review.settings).observe(
                &observed.modes.keys().cloned().collect(),
                &managed,
                &review.copies,
                Instant::now() + Duration::from_secs(25),
            );
            if !observed.confirms(&fresh) {
                return Err(
                    "Cover installation evidence changed. Refresh and try Apply again.".into(),
                );
            }
        }
        super::validate_store_inputs(&review.settings, &review.store_inputs)?;
        self.validate_artwork_choices(&review.settings, &review.choices)
    }

    fn validate_rename_inputs(
        &self,
        settings: &Settings,
        profile: u32,
        inputs: &BTreeMap<StoreProductId, RenameSelection>,
    ) -> Result<(), String> {
        if !inputs.is_empty()
            && !self.pending_title_renames_match(
                settings,
                profile,
                inputs
                    .iter()
                    .filter(|(_, rename)| !rename.cleanup)
                    .map(|(id, rename)| (id, rename.old_title.as_str(), rename.title.as_str())),
            )?
        {
            return Err("A pending rename changed. Try Apply again.".into());
        }
        for (id, rename) in inputs.iter().filter(|(_, rename)| rename.cleanup) {
            if !self.title_cleanup_matches(
                settings,
                profile,
                id,
                &rename.old_title,
                &rename.title,
            )? {
                return Err("A default title changed. Try Apply again.".into());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::{collections::BTreeMap, fs, path::PathBuf};
    use sync2steam_core::{AccessEvidence, InstallationEvidence, ProductEvidence, StoreProductId};

    #[test]
    fn artwork_conflicts_name_the_game_and_slot_without_logging_the_title() {
        let mut conflict = ArtworkConflict {
            source_id: "gog:fixture".into(),
            app_id: 42,
            slot: ArtworkSlot::Hero,
            kind: ArtworkConflictKind::ForeignGrid,
        };
        let error = shortcut_artwork_error(&conflict, Some("Fixture game"));
        assert!(error.to_string().contains("“Fixture game” · hero"));
        assert_eq!(
            error.diagnostic_reason(),
            "Existing Steam artwork would be overwritten"
        );
        conflict.slot = ArtworkSlot::Portrait;
        conflict.kind = ArtworkConflictKind::RetainedColorPortrait;
        let error = shortcut_artwork_error(&conflict, None);
        assert!(error.to_string().contains("Steam shortcut 42 · portrait"));
        assert_eq!(
            error.diagnostic_reason(),
            "Retained color portrait could not be verified"
        );
    }

    #[test]
    fn game_pass_switch_limits_discovery_and_revalidates_new_shortcuts() {
        let mut settings = Settings {
            xbox_enabled: true,
            ..Settings::default()
        };
        let owned = Product {
            id: StoreProductId::new("xbox", "ABCD12345678").unwrap(),
            title: "Owned".into(),
            installation: InstallationState::NotInstalled,
            installation_evidence: InstallationEvidence::NoMatchingInstallRecord,
            evidence: ProductEvidence::LauncherCache,
            access: AccessEvidence::Unknown,
        };
        let installed = Product {
            id: StoreProductId::new("xbox", "ABCD12345679").unwrap(),
            title: "Installed catalog game".into(),
            installation: InstallationState::Installed,
            installation_evidence: InstallationEvidence::VerifiedManifest,
            evidence: ProductEvidence::GamePassCatalog,
            access: AccessEvidence::Unknown,
        };
        let catalog = Product {
            id: StoreProductId::new("xbox", "ABCD12345680").unwrap(),
            title: "Catalog game".into(),
            evidence: ProductEvidence::GamePassCatalog,
            ..owned.clone()
        };
        let all = vec![owned.clone(), installed, catalog];
        crate::xbox::FIXTURE.set(Some(all.clone()));
        assert_eq!(crate::xbox::library(&settings).products, all);
        settings.xbox_game_pass_enabled = false;
        assert_eq!(crate::xbox::library(&settings).products, [owned]);
        assert!(super::super::validate_store_inputs(&settings, &all[1..]).is_err());
        assert_eq!(crate::xbox::scan().products, all);
        settings.xbox_game_pass_enabled = true;
        super::super::validate_store_inputs(&settings, &all).unwrap();
        crate::xbox::FIXTURE.set(None);
    }

    #[test]
    fn xbox_preview_binds_installation_and_rechecks_enablement() {
        let roots = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/fixture-tmp");
        fs::create_dir_all(&roots).unwrap();
        let temp = tempfile::tempdir_in(roots.canonicalize().unwrap()).unwrap();
        let workspace = Workspace {
            root: temp.path().join("app"),
        };
        let mut settings = Settings {
            steam_root: temp.path().join("Steam"),
            epic_manifests: temp.path().join("Manifests"),
            steam_profile: Some(42),
            xbox_enabled: true,
            ..Settings::default()
        };
        fs::create_dir_all(settings.steam_root.join("userdata/42/config")).unwrap();
        fs::write(settings.steam_root.join("steam.exe"), []).unwrap();
        fs::create_dir(&settings.epic_manifests).unwrap();
        workspace.save_settings(&settings).unwrap();
        let mut game = Product {
            id: StoreProductId::new("xbox", "ABCD12345678").unwrap(),
            title: "Synthetic Xbox game™ (PC)".into(),
            installation: InstallationState::Installed,
            installation_evidence: InstallationEvidence::VerifiedManifest,
            evidence: ProductEvidence::LocalManifest,
            access: AccessEvidence::Unknown,
        };
        let draft = LibraryDraft {
            additions: [game.id.to_string()].into(),
            ..Default::default()
        };
        crate::xbox::FIXTURE.set(Some(vec![game.clone()]));
        let inventory = workspace.shortcut_inventory(&settings, draft.additions.iter());
        let preview = workspace
            .preview_shortcut_batch(
                &settings,
                42,
                &draft,
                CollectionSkip::default(),
                None,
                &inventory,
            )
            .unwrap();
        assert_eq!(preview.changes[0].status, InstallStatus::Installed);
        assert_eq!(preview.changes[0].title, "Synthetic Xbox game");
        let reviewed = preview.shortcut_selection.unwrap();
        assert_eq!(reviewed.store_inputs, [game.clone()]);
        super::super::validate_store_inputs(&settings, &reviewed.store_inputs).unwrap();
        let planner = workspace.planner(&settings, 42).unwrap();
        let legacy = planner
            .preview(&[ChangeRequest::Upsert(DesiredShortcut {
                source_id: game.id.to_string(),
                title: game.title.clone(),
                dispatcher: current_dispatcher().unwrap(),
                token: state::hash(game.id.as_str().as_bytes()),
                status: InstallStatus::Installed,
                retain_portrait_mode: true,
                artwork: Vec::new(),
            })])
            .unwrap();
        planner
            .apply_fixture_with_check(&legacy, &BTreeMap::new(), &|| Ok(()), || Ok(()))
            .unwrap();
        let old = workspace.managed(&settings, 42).unwrap().pop().unwrap();
        assert_eq!(old.title, game.title);
        assert!(old.title_matches_ledger);
        let cleanup = LibraryDraft {
            renames: BTreeMap::from([(
                game.id.to_string(),
                RenameSelection {
                    old_title: old.title.clone(),
                    title: "Synthetic Xbox game".into(),
                    saved: None,
                    cleanup: true,
                },
            )]),
            ..Default::default()
        };
        let selection = workspace
            .preview_shortcut_selection(&settings, 42, &cleanup, CollectionSkip::default())
            .unwrap();
        assert_eq!(selection.changes[0].app_id, old.app_id);
        assert_eq!(selection.changes[0].title, "Synthetic Xbox game");
        assert_eq!(
            workspace.managed(&settings, 42).unwrap(),
            std::slice::from_ref(&old)
        );
        let result = workspace.apply_shortcut_selection_with(&selection, |preview| {
            workspace
                .apply_shortcut_batch_with(
                    preview,
                    preview.shortcut_selection.as_ref().unwrap(),
                    |planner, check| {
                        planner.apply_fixture_with_check(
                            &preview.plan,
                            &BTreeMap::new(),
                            &|| Ok(()),
                            check,
                        )
                    },
                )
                .map(|_| ())
        });
        assert_eq!(result.error, None);
        assert_eq!(result.renames, 1);
        let updated = workspace.managed(&settings, 42).unwrap().pop().unwrap();
        assert_eq!(updated.app_id, old.app_id);
        assert_eq!(updated.title, "Synthetic Xbox game");
        assert!(workspace.title_overrides(&settings, 42).unwrap().is_empty());

        game.installation = InstallationState::NotInstalled;
        crate::xbox::FIXTURE.set(Some(vec![game]));
        assert!(super::super::validate_store_inputs(&settings, &reviewed.store_inputs).is_err());
        settings.xbox_enabled = false;
        assert!(
            workspace
                .shortcut_inventory(&settings, draft.additions.iter())
                .other
                .is_empty()
        );
        assert!(super::super::validate_store_inputs(&settings, &reviewed.store_inputs).is_err());
        crate::xbox::FIXTURE.set(None);
    }

    #[test]
    fn desktop_batch_adds_a_cached_gog_product_and_rejects_missing_product() {
        let roots = std::env::var_os("SYNC2STEAM_TEST_ROOT")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/fixture-tmp")
            });
        fs::create_dir_all(&roots).unwrap();
        let temp = tempfile::tempdir_in(roots.canonicalize().unwrap()).unwrap();
        let workspace = Workspace {
            root: temp.path().join("app"),
        };
        let settings = Settings {
            steam_root: temp.path().join("Steam"),
            epic_manifests: temp.path().join("Manifests"),
            steam_profile: Some(42),
            ..Settings::default()
        };
        fs::create_dir_all(settings.steam_root.join("userdata/42/config")).unwrap();
        fs::write(settings.steam_root.join("steam.exe"), []).unwrap();
        fs::create_dir(&settings.epic_manifests).unwrap();
        workspace.save_settings(&settings).unwrap();
        let game = Product {
            id: StoreProductId::new("gog", "1234").unwrap(),
            title: "Synthetic GOG game".into(),
            installation: InstallationState::NotInstalled,
            installation_evidence: InstallationEvidence::NoMatchingInstallRecord,
            evidence: ProductEvidence::LauncherCache,
            access: AccessEvidence::CachedOwnership,
        };
        let cloud = settings.steam_root.join("userdata/42/config/cloudstorage");
        fs::create_dir_all(&cloud).unwrap();
        fs::write(cloud.join("cloud-storage-namespaces.json"), br#"[[7,"5"]]"#).unwrap();
        let manual = json!({"key":"user-collections.manual","version":"5","value":"{\"id\":\"manual\",\"name\":\"Personal\",\"added\":[42],\"removed\":[]}"});
        fs::write(
            cloud.join("cloud-storage-namespace-7.json"),
            json!([["user-collections.manual", manual]]).to_string(),
        )
        .unwrap();
        workspace
            .save_collection_preferences(
                &settings,
                42,
                &CollectionPreferences {
                    enabled: true,
                    stores: BTreeMap::from([("gog".into(), "My GOG games".into())]),
                    ..Default::default()
                },
            )
            .unwrap();
        let original = CopyPreferences::default();
        let mut linked = original.clone();
        let alternate = StoreProductId::new("epic", "fixture:catalog:alternate").unwrap();
        linked.link(&game.id, &alternate).unwrap();
        workspace
            .save_copy_preferences(&settings, 42, &original, linked.clone())
            .unwrap();
        let draft = LibraryDraft {
            additions: [game.id.to_string()].into(),
            ..Default::default()
        };
        let mut inventory = ShortcutInventory {
            source: EpicSource::Unavailable,
            epic: EpicSnapshot::default(),
            other: vec![game.clone()],
        };
        let preview = workspace
            .preview_shortcut_batch(
                &settings,
                42,
                &draft,
                CollectionSkip::default(),
                None,
                &inventory,
            )
            .unwrap();
        assert_eq!(preview.changes[0].source_id, game.id.as_str());
        assert_eq!(preview.changes[0].status, InstallStatus::Unknown);
        let added_id = preview.changes[0].app_id;
        assert_eq!(
            preview
                .collection_changes
                .iter()
                .filter(|group| group.added == BTreeSet::from([added_id]))
                .map(|group| group.name.as_str())
                .collect::<BTreeSet<_>>(),
            BTreeSet::from(["Epic ·", "My GOG games", "S2S ·"]),
            "{:?}",
            preview.warnings,
        );
        assert_eq!(
            preview.shortcut_selection.unwrap().store_inputs.as_slice(),
            std::slice::from_ref(&game)
        );

        inventory.other[0].installation = InstallationState::Installed;
        inventory.other[0].installation_evidence = InstallationEvidence::VerifiedManifest;
        let installed = workspace
            .preview_shortcut_batch(
                &settings,
                42,
                &draft,
                CollectionSkip::default(),
                None,
                &inventory,
            )
            .unwrap();
        assert_eq!(installed.changes[0].status, InstallStatus::Installed);
        assert_eq!(installed.changes[0].app_id, preview.changes[0].app_id);
        assert_eq!(installed.changes[0].token, preview.changes[0].token);

        let mut unlinked = linked.clone();
        unlinked.unlink(game.id.as_str());
        workspace
            .save_copy_preferences(&settings, 42, &linked, unlinked)
            .unwrap();
        assert!(
            workspace
                .validate_shortcut_inputs(42, installed.shortcut_selection.as_ref().unwrap())
                .unwrap_err()
                .contains("settings changed")
        );

        inventory.other.clear();
        assert!(
            workspace
                .preview_shortcut_batch(
                    &settings,
                    42,
                    &draft,
                    CollectionSkip::default(),
                    None,
                    &inventory,
                )
                .is_err()
        );
        assert!(
            !settings
                .steam_root
                .join("userdata/42/config/shortcuts.vdf")
                .exists()
        );
        crate::gog_source::FIXTURE.set(Some(game.clone()));
        let settings = Settings {
            grayscale_uninstalled_steam: true,
            ..settings
        };
        workspace.save_settings(&settings).unwrap();
        let missing = "gog:missing-shortcut";
        let remove = LibraryDraft {
            removals: [game.id.to_string(), missing.to_owned()].into(),
            ..Default::default()
        };
        for intent in [&draft, &remove] {
            let selection = workspace
                .preview_shortcut_selection(&settings, 42, intent, CollectionSkip::default())
                .unwrap();
            workspace.preflight_shortcut_selection(&selection).unwrap();
            if !intent.additions.is_empty() {
                let mut changed = game.clone();
                changed.title = "Changed after review".into();
                crate::gog_source::FIXTURE.set(Some(changed));
                let rejected = workspace.apply_shortcut_selection_with(&selection, |_| {
                    panic!("stale review reached the writer")
                });
                assert!(rejected.error.is_some());
                assert!(rejected.completed.is_empty());
                crate::gog_source::FIXTURE.set(Some(game.clone()));
            }
            let apply = |preview: &Preview| {
                workspace
                    .apply_shortcut_batch_with(
                        preview,
                        preview.shortcut_selection.as_ref().unwrap(),
                        |planner, check| {
                            planner.apply_fixture_with_check(
                                &preview.plan,
                                &BTreeMap::new(),
                                &|| Ok(()),
                                check,
                            )
                        },
                    )
                    .map(|_| ())
            };
            let result = workspace.apply_shortcut_selection_with(&selection, apply);
            assert_eq!(result.error, None);
            assert_eq!(result.additions, intent.additions.len());
            assert_eq!(result.removals, usize::from(!intent.removals.is_empty()));
            if !intent.removals.is_empty() {
                assert_eq!(result.completed, BTreeSet::from([game.id.to_string()]));
                assert_eq!(result.blocked, BTreeSet::from([missing.to_owned()]));
                assert!(selection.blocked.contains_key(missing));
            }
            assert_eq!(
                workspace.managed(&settings, 42).unwrap().len(),
                intent.additions.len()
            );
            if !intent.additions.is_empty() {
                let before = workspace.managed(&settings, 42).unwrap().pop().unwrap();
                let desired = "Renamed synthetic GOG game";
                let stage = |title| workspace.stage_test_rename(&settings, 42, &before, title);
                stage(desired).unwrap();
                let rename = LibraryDraft {
                    renames: BTreeMap::from([(
                        game.id.to_string(),
                        RenameSelection {
                            old_title: before.title.clone(),
                            title: desired.into(),
                            saved: Some(desired.into()),
                            cleanup: false,
                        },
                    )]),
                    ..Default::default()
                };
                let review = || {
                    workspace
                        .preview_shortcut_selection(
                            &settings,
                            42,
                            &rename,
                            CollectionSkip::default(),
                        )
                        .unwrap()
                };
                let selection = review();
                assert_eq!(selection.changes[0].title, desired);
                assert_eq!(selection.changes[0].app_id, before.app_id);
                workspace.preflight_shortcut_selection(&selection).unwrap();
                stage("Edited after review").unwrap();
                assert!(workspace.preflight_shortcut_selection(&selection).is_err());
                let rejected = workspace.apply_shortcut_selection_with(&selection, |_| {
                    panic!("stale rename reached the writer")
                });
                assert!(rejected.error.is_some());
                assert!(rejected.completed.is_empty());
                stage(desired).unwrap();
                let result = workspace.apply_shortcut_selection_with(&review(), apply);
                assert_eq!(result.error, None);
                assert_eq!(result.renames, 1);
                let mut artwork = before.artwork.clone();
                let portrait = artwork.get_mut(&ArtworkSlot::Portrait).unwrap();
                assert_eq!(
                    portrait.source,
                    sync2steam_steam::ArtworkSource::Fallback {
                        title: before.title.clone()
                    },
                );
                portrait.source = sync2steam_steam::ArtworkSource::Fallback {
                    title: desired.into(),
                };
                let expected = sync2steam_steam::ManagedShortcut {
                    title: desired.into(),
                    artwork,
                    ..before
                };
                assert_eq!(workspace.managed(&settings, 42).unwrap(), [expected]);
                let existing = workspace
                    .preview(&settings, 42, std::slice::from_ref(&game.id), &[])
                    .unwrap();
                assert_eq!(existing.changes[0].title, desired);
                workspace.finish_title_renames(&settings, 42).unwrap();
                assert_eq!(
                    workspace.title_overrides(&settings, 42).unwrap()[&game.id],
                    desired
                );
                assert!(
                    !workspace
                        .pending_title_renames_match(
                            &settings,
                            42,
                            [(&game.id, game.title.as_str(), desired)]
                        )
                        .unwrap()
                );
            }
        }
        crate::gog_source::FIXTURE.set(None);
        let history = fs::read_to_string(workspace.root.join("logs/sync2steam.log")).unwrap();
        assert!(history.contains("Revalidate Steam batch | Failed | Reviewed batch changed"));
        assert!(history.contains("add=1 remove=0 GOG=1 Epic=0"));
        assert!(history.contains("add=0 remove=1 GOG=1 Epic=0"));
        assert!(!history.contains(game.id.as_str()));
    }

    #[test]
    fn a_capacity_boundary_splits_automatically_without_losing_any_intents() {
        let keys: Vec<_> = (0..17).map(|i| format!("game{i:02}")).collect();
        let intents: Vec<_> = keys.iter().map(|key| (key, Intent::Add)).collect();
        let mut batches = Vec::new();
        plan_shortcut_batches(
            &intents,
            false,
            &mut |draft, _| {
                if draft.additions.len() > 3 {
                    Err(ShortcutSelectionError::Capacity("artwork budget".into()))
                } else {
                    Ok(draft)
                }
            },
            &mut batches,
        )
        .unwrap();
        assert!(batches.iter().all(|batch| batch.additions.len() <= 3));
        assert_eq!(
            batches
                .into_iter()
                .flat_map(|batch| batch.additions)
                .collect::<Vec<_>>(),
            keys
        );
    }

    #[test]
    fn one_review_applies_more_than_128_games_and_preserves_manual_collections() {
        let roots = std::env::var_os("SYNC2STEAM_TEST_ROOT")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/fixture-tmp")
            });
        fs::create_dir_all(&roots).unwrap();
        let temp = tempfile::tempdir_in(roots.canonicalize().unwrap()).unwrap();
        let workspace = Workspace {
            root: temp.path().join("app"),
        };
        let settings = Settings {
            steam_root: temp.path().join("Steam"),
            epic_manifests: temp.path().join("Manifests"),
            steam_profile: Some(42),
            ..Settings::default()
        };
        let cloud = settings.steam_root.join("userdata/42/config/cloudstorage");
        fs::create_dir_all(&cloud).unwrap();
        fs::write(settings.steam_root.join("steam.exe"), []).unwrap();
        fs::create_dir(&settings.epic_manifests).unwrap();
        let install = temp.path().join("Installed");
        fs::create_dir(&install).unwrap();
        fs::write(install.join("game.exe"), []).unwrap();
        let manual = json!({"key":"user-collections.manual","version":"5","value":"{\"id\":\"manual\",\"name\":\"Personal\",\"added\":[42],\"removed\":[]}"});
        let namespace = cloud.join("cloud-storage-namespace-7.json");
        fs::write(
            &namespace,
            json!([["user-collections.manual", manual]]).to_string(),
        )
        .unwrap();
        fs::write(cloud.join("cloud-storage-namespaces.json"), br#"[[7,"5"]]"#).unwrap();
        workspace.save_settings(&settings).unwrap();
        workspace
            .save_collection_preferences(
                &settings,
                42,
                &CollectionPreferences {
                    enabled: true,
                    ..Default::default()
                },
            )
            .unwrap();

        let mut draft = LibraryDraft::default();
        for i in 0..129 {
            let app = format!("Game{i:03}");
            let item = format!("item{i:03}");
            fs::write(
                settings.epic_manifests.join(format!("{app}.item")),
                json!({
                    "DisplayName": format!("Synthetic game {i}"), "AppName": app,
                    "CatalogNamespace": "fixture", "CatalogItemId": item,
                    "InstallLocation": install, "LaunchExecutable": "game.exe",
                    "bIsApplication": true, "bIsExecutable": true,
                })
                .to_string(),
            )
            .unwrap();
            draft.additions.insert(format!("epic:fixture:{item}:{app}"));
        }
        let selection = workspace
            .preview_shortcut_selection(&settings, 42, &draft, CollectionSkip::default())
            .unwrap();
        assert!(selection.batches.len() >= 3);
        workspace.preflight_shortcut_selection(&selection).unwrap();
        let apply = |preview: &Preview| {
            workspace
                .apply_shortcut_batch_with(
                    preview,
                    preview.shortcut_selection.as_ref().unwrap(),
                    |planner, check| {
                        planner.apply_fixture_with_check(
                            &preview.plan,
                            &BTreeMap::new(),
                            &|| Ok(()),
                            check,
                        )
                    },
                )
                .map(|_| ())
        };
        let mut writes = 0;
        let result = workspace.apply_shortcut_selection_with(&selection, |preview| {
            writes += 1;
            apply(preview)
        });
        assert_eq!(result.error, None);
        assert_eq!((result.additions, result.removals), (129, 0));
        assert_eq!(writes, selection.batches.len());
        let entries: BTreeMap<String, Value> =
            serde_json::from_slice::<Vec<_>>(&fs::read(&namespace).unwrap())
                .unwrap()
                .into_iter()
                .collect();
        assert_eq!(entries["user-collections.manual"], manual);
        let sizes: Vec<_> = entries
            .iter()
            .filter(|(key, _)| {
                key.starts_with("user-collections.") && *key != "user-collections.manual"
            })
            .map(|(_, entry)| {
                let item: Value = serde_json::from_str(entry["value"].as_str().unwrap()).unwrap();
                item["added"].as_array().unwrap().len()
            })
            .collect();
        assert_eq!(sizes, [129, 129]);
        assert_eq!(workspace.managed(&settings, 42).unwrap().len(), 129);

        let remove = LibraryDraft {
            removals: draft.additions,
            ..Default::default()
        };
        let selection = workspace
            .preview_shortcut_selection(&settings, 42, &remove, CollectionSkip::default())
            .unwrap();
        let result = workspace.apply_shortcut_selection_with(&selection, |preview| {
            apply(preview)?;
            // A second writer changes valid Cloud bytes after the first commit.
            let mut bytes = fs::read(&namespace).unwrap();
            bytes.push(b' ');
            fs::write(&namespace, bytes).unwrap();
            Ok(())
        });
        assert_eq!(
            (result.additions, result.removals),
            (0, SHORTCUT_BATCH_SIZE)
        );
        assert!(result.error.is_some());
        assert_eq!(
            result.completed,
            remove
                .removals
                .iter()
                .take(SHORTCUT_BATCH_SIZE)
                .cloned()
                .collect()
        );
        assert_eq!(
            workspace.managed(&settings, 42).unwrap().len(),
            129 - SHORTCUT_BATCH_SIZE
        );
    }
}
