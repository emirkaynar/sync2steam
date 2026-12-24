use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::Path,
};

use crate::{
    CollectionChange, CollectionNames, ShortcutCollectionIntent, ShortcutCollectionNames,
    artwork::ArtworkSlot,
    conflict,
    files::{self, Identity, Snapshot},
    invalid,
    shortcuts::{self, Document},
    transaction::{self, Edit, Target},
};

use super::{
    ChangeRequest, InstallStatus, MAX_ART_BYTES, MAX_BATCH, ManagedProfile, Plan, PlannedChange,
    SharedPlanState,
    collection_preview::{CollectionRequest, collection_timestamp},
    ownership::{Ledger, Resolution, ShortcutIndex, validate_source},
};

impl Plan {
    pub fn changed_artwork(&self) -> &[super::ChangedArtwork] {
        &self.changed_artwork
    }

    /// Pair each warning with its optional action without parsing display text.
    pub fn artwork_warnings(
        &self,
    ) -> impl Iterator<Item = (&str, Option<&super::CachedReplacement>)> {
        self.warnings.iter().enumerate().map(|(index, warning)| {
            let offer = self
                .cached_warning_indices
                .binary_search(&index)
                .ok()
                .map(|i| &self.cached_replacements[i]);
            (warning.as_str(), offer)
        })
    }

    pub fn cached_replacements(&self) -> &[super::CachedReplacement] {
        &self.cached_replacements
    }

    pub fn group_backup(&mut self, update: &std::sync::Arc<crate::BackupUpdate>) {
        self.backup_update = Some(update.clone());
    }

    pub fn continue_backup_from(&mut self, first: &Self) {
        self.backup_update.clone_from(&first.backup_update);
    }

    pub fn changes(&self) -> &[PlannedChange] {
        &self.changes
    }

    /// Requests excluded because the current Steam binding could not be verified.
    pub fn blocked_shortcuts(&self) -> impl Iterator<Item = &str> {
        self.blocked_shortcuts.iter().map(String::as_str)
    }
    pub fn collection_changes(&self) -> &[CollectionChange] {
        self.collections
            .as_ref()
            .map_or(&[], |collections| collections.changes.as_slice())
    }
    pub fn root(&self) -> &Path {
        &self.location.root
    }
    pub fn account(&self) -> u32 {
        self.location.account
    }
    pub fn files(&self) -> Vec<String> {
        self.edits.iter().map(|edit| edit.target.label()).collect()
    }
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    pub fn shared_state_before(&self) -> SharedPlanState {
        self.shared_state(false)
    }

    pub fn shared_state_after(&self) -> SharedPlanState {
        self.shared_state(true)
    }

    /// Identify shared shortcut and collection files across closed-client batches.
    pub fn shortcut_batch_state(&self, after: bool) -> (SharedPlanState, Option<String>) {
        let collections = self.collections.as_ref().map(|review| {
            let check = review.check();
            let namespace = check.namespace_id;
            let image = |target, before: Option<&Snapshot>| {
                self.edits
                    .iter()
                    .find(|edit| after && edit.target == target)
                    .map_or_else(
                        || before.map(|file| files::hash(&file.bytes)),
                        |edit| edit.after.as_deref().map(files::hash),
                    )
            };
            files::hash(
                format!(
                    "{:?}",
                    (
                        check.directory,
                        namespace,
                        image(Target::CollectionIndex, Some(&check.before.index)),
                        image(
                            Target::CollectionNamespace(namespace),
                            Some(&check.before.namespace)
                        ),
                        image(
                            Target::CollectionModified(namespace),
                            check.before.modified.as_ref()
                        ),
                    )
                )
                .as_bytes(),
            )
        });
        (self.shared_state(after), collections)
    }

    pub fn shortcut_batch_has_backup_headroom(&self) -> bool {
        transaction::shortcut_batch_has_backup_headroom(&self.edits, self.collections.is_some())
    }

    fn shared_state(&self, after: bool) -> SharedPlanState {
        let image = |target, before: Option<&Snapshot>| {
            let bytes = match self
                .edits
                .iter()
                .find(|edit| after && edit.target == target)
            {
                Some(edit) => edit.after.as_deref(),
                None => before.map(|file| file.bytes.as_ref()),
            };
            bytes.map(files::hash)
        };
        SharedPlanState {
            location: self.location.clone(),
            launcher: self.launcher,
            state: self.state.clone(),
            shortcuts: image(Target::Shortcuts, self.shortcuts_before.as_ref()),
            ledger: image(Target::Ledger, self.state_before.as_ref()),
        }
    }

    /// Identify a reviewed artwork batch independently of intervening reviewed shared-file edits.
    pub fn artwork_fingerprint(&self) -> String {
        let assets: Vec<_> = self
            .requested
            .iter()
            .filter_map(|request| match request {
                ChangeRequest::RefreshArtwork { source_id, artwork } => Some((
                    source_id,
                    artwork
                        .iter()
                        .map(|art| (art.slot, files::hash(&art.bytes)))
                        .collect::<Vec<_>>(),
                )),
                _ => None,
            })
            .collect();
        let before: Vec<_> = self
            .art_before
            .iter()
            .map(|(target, snapshot)| (target, snapshot_signature(snapshot.as_ref())))
            .collect();
        let edits: Vec<_> = self
            .edits
            .iter()
            .filter(|edit| {
                matches!(
                    edit.target,
                    Target::Art { .. } | Target::OriginalPortrait { .. }
                )
            })
            .map(|edit| {
                (
                    &edit.target,
                    snapshot_signature(edit.before.as_ref()),
                    edit.after.as_deref().map(files::hash),
                )
            })
            .collect();
        let scope = (
            self.grayscale,
            assets,
            &self.scoped_bindings,
            &self.changes,
            &self.warnings,
            before,
            edits,
            &self.blocked_shortcuts,
        );
        files::hash(format!("{scope:?}").as_bytes())
    }
}

fn snapshot_signature(snapshot: Option<&Snapshot>) -> Option<(Identity, String)> {
    snapshot.map(|file| (file.id, files::hash(&file.bytes)))
}

impl ManagedProfile {
    pub fn preview(&self, requested: &[ChangeRequest]) -> io::Result<Plan> {
        self.preview_with_portraits(requested, false)
    }

    pub fn preview_with_portraits(
        &self,
        requested: &[ChangeRequest],
        grayscale: bool,
    ) -> io::Result<Plan> {
        self.preview_unified(requested, grayscale, None, &BTreeMap::new())
    }

    /// Review an actual addition or removal with projected store and aggregate membership.
    /// A separately saved icon may accompany this transaction for an existing shortcut.
    pub fn preview_add_remove(
        &self,
        requested: &[ChangeRequest],
        grayscale: bool,
        names: &ShortcutCollectionNames,
    ) -> io::Result<Plan> {
        self.preview_add_remove_with_collection_intent(
            requested,
            grayscale,
            names,
            &ShortcutCollectionIntent::default(),
        )
    }

    pub fn preview_add_remove_with_collection_intent(
        &self,
        requested: &[ChangeRequest],
        grayscale: bool,
        names: &ShortcutCollectionNames,
        intent: &ShortcutCollectionIntent,
    ) -> io::Result<Plan> {
        if requested.iter().any(|request| {
            !matches!(
                request,
                ChangeRequest::Upsert(_)
                    | ChangeRequest::Remove { .. }
                    | ChangeRequest::Rename { .. }
            ) && !matches!(request, ChangeRequest::RefreshArtwork { artwork, .. }
                    if artwork.len() == 1 && artwork[0].slot == ArtworkSlot::Icon)
        }) {
            return Err(invalid(
                "add/remove can only include shortcut and pending icon changes",
            ));
        }
        let collections = (
            CollectionRequest::Shortcuts(names.clone(), intent.clone()),
            collection_timestamp()?,
        );
        self.preview_at(requested, grayscale, Some(&collections), &BTreeMap::new())
    }

    pub fn preview_unified_with_shortcut_collections(
        &self,
        requested: &[ChangeRequest],
        grayscale: bool,
        names: &ShortcutCollectionNames,
        intent: &ShortcutCollectionIntent,
        confirmed: &BTreeMap<&str, InstallStatus>,
    ) -> io::Result<Plan> {
        let collections = (
            CollectionRequest::Mixed(names.clone(), intent.clone()),
            collection_timestamp()?,
        );
        self.preview_at(requested, grayscale, Some(&collections), confirmed)
    }

    /// Review shortcut requests and optional collections against the projected library.
    /// Confirmed evidence is keyed by source ID; omitted sources have unknown status.
    pub fn preview_unified(
        &self,
        requested: &[ChangeRequest],
        grayscale: bool,
        names: Option<&CollectionNames>,
        confirmed: &BTreeMap<&str, InstallStatus>,
    ) -> io::Result<Plan> {
        let collections = names
            .map(|names| {
                collection_timestamp()
                    .map(|timestamp| (CollectionRequest::Legacy(names.clone()), timestamp))
            })
            .transpose()?;
        self.preview_at(requested, grayscale, collections.as_ref(), confirmed)
    }

    pub(super) fn preview_at(
        &self,
        requested: &[ChangeRequest],
        grayscale: bool,
        collections: Option<&(CollectionRequest, u64)>,
        confirmed: &BTreeMap<&str, InstallStatus>,
    ) -> io::Result<Plan> {
        self.check_location()?;
        if transaction::pending(self)? {
            return Err(conflict(
                "recover the interrupted transaction before preparing new changes",
            ));
        }
        self.prepare(requested, grayscale, collections, confirmed)
    }

    pub(super) fn prepare_inputs(
        &self,
        requested: &[ChangeRequest],
        grayscale: bool,
    ) -> io::Result<(Plan, Ledger, Document)> {
        self.prepare_inputs_with_grid(requested, grayscale, true)
    }

    pub(super) fn prepare_inputs_with_grid(
        &self,
        requested: &[ChangeRequest],
        grayscale: bool,
        read_grid: bool,
    ) -> io::Result<(Plan, Ledger, Document)> {
        let state_before = transaction::read(self, &Target::Ledger)?;
        let state_directories = files::existing_identities(&self.state)?;
        let shortcuts_before = transaction::read(self, &Target::Shortcuts)?;
        let ledger = self.ledger(state_before.as_ref())?;
        let document = Document::read(shortcuts_before.as_ref().map(|file| file.bytes.as_ref()))?;
        let grid = if read_grid {
            self.grid_identity()?
        } else {
            None
        };
        let plan = Plan {
            backup_update: None,
            location: self.location.clone(),
            state: self.state.clone(),
            launcher: self.launcher,
            requested: requested.to_vec(),
            grayscale,
            warnings: Vec::new(),
            cached_replacements: Vec::new(),
            cached_warning_indices: Vec::new(),
            changed_artwork: Vec::new(),
            state_directories,
            state_before,
            shortcuts_before,
            grid,
            art_before: BTreeMap::new(),
            scoped_bindings: Vec::new(),
            blocked_shortcuts: Default::default(),
            art_prior_bytes: 0,
            portrait_after_bytes: 0,
            changes: Vec::new(),
            collection_request: None,
            collections: None,
            edits: Vec::new(),
        };
        Ok((plan, ledger, document))
    }

    fn prepare(
        &self,
        requested: &[ChangeRequest],
        grayscale: bool,
        collections: Option<&(CollectionRequest, u64)>,
        confirmed: &BTreeMap<&str, InstallStatus>,
    ) -> io::Result<Plan> {
        if requested.len() > 2 * MAX_BATCH {
            return Err(invalid("too many shortcuts in one reviewed batch"));
        }
        let (mut plan, previous, previous_document) = self.prepare_inputs(requested, grayscale)?;
        let index = ShortcutIndex::new(plan.shortcuts_before.as_ref().map(|_| &previous_document))?;
        // A removal may have been observed while Steam was open. Carry it through a
        // reviewed closed-client Apply, never through live or scheduled artwork.
        let shortcut_review = collections.is_some()
            || requested.iter().any(|request| {
                matches!(
                    request,
                    ChangeRequest::Upsert(_)
                        | ChangeRequest::Remove { .. }
                        | ChangeRequest::Rename { .. }
                )
            });
        let mut ledger = previous.clone();
        if shortcut_review && plan.shortcuts_before.is_some() {
            ledger.retire_removed(&index)?;
        }
        let mut document = previous_document.clone();
        let artwork_index = if requested.is_empty() {
            Default::default()
        } else {
            self.grid_index()?
        };

        if matches!(collections, Some((CollectionRequest::Legacy(_), _))) {
            self.verify_collection_bindings(&ledger, &previous_document)?;
        }
        const STATUS_REQUEST: u8 = 0b01;
        const ARTWORK_REQUEST: u8 = 0b10;
        const EXCLUSIVE_REQUEST: u8 = STATUS_REQUEST | ARTWORK_REQUEST;
        let mut seen = BTreeMap::<&str, u8>::new();
        let mut statuses = BTreeMap::new();
        let mut positions = BTreeMap::new();
        let mut art_bytes = 0usize;
        for request in requested {
            let (source_id, kind) = match request {
                ChangeRequest::Upsert(desired) => (&desired.source_id, EXCLUSIVE_REQUEST),
                ChangeRequest::Remove { source_id }
                | ChangeRequest::Rename { source_id, .. }
                | ChangeRequest::RefreshStatusTag { source_id, .. } => {
                    (source_id, EXCLUSIVE_REQUEST)
                }
                ChangeRequest::RefreshStatus { source_id, status } => {
                    statuses.insert(source_id.as_str(), *status);
                    (source_id, STATUS_REQUEST)
                }
                ChangeRequest::RefreshArtwork { source_id, .. } => (source_id, ARTWORK_REQUEST),
            };
            validate_source(source_id)?;
            let kinds = seen.entry(source_id).or_default();
            if *kinds & kind != 0 {
                return Err(invalid("multiple changes refer to the same source"));
            }
            *kinds |= kind;
            if let Some(binding) = previous.entries.get(source_id) {
                let resolution = index.resolve(binding);
                if let Resolution::Verified(position) = resolution {
                    positions.insert(source_id.as_str(), position);
                }
                let reason = match (resolution, request) {
                    (Resolution::Verified(position), ChangeRequest::Rename { old_title, .. })
                        if shortcuts::title(previous_document.records[position].fields()?)?
                            != old_title =>
                    {
                        Some("the Steam title changed since this rename was selected")
                    }
                    (Resolution::Verified(_), _)
                    | (Resolution::Missing, ChangeRequest::Upsert(_)) => None,
                    (Resolution::Missing, _) => Some("the managed shortcut is missing"),
                    (Resolution::Ambiguous, _) => Some("the shortcut identity is ambiguous"),
                    (Resolution::Unreadable, _) => {
                        Some("the Steam shortcuts file could not be verified")
                    }
                };
                if let Some(reason) = reason
                    && plan.blocked_shortcuts.insert(source_id.clone())
                {
                    plan.warnings
                        .push(format!("Skipped {}. {reason}.", binding.title));
                }
            } else if plan.shortcuts_before.is_none() && !previous.entries.is_empty() {
                return Err(conflict("Steam's shortcuts file is missing"));
            }
            let artwork = match request {
                ChangeRequest::Upsert(desired) => &desired.artwork[..],
                ChangeRequest::RefreshArtwork { artwork, .. } => &artwork[..],
                _ => &[],
            };
            if artwork.iter().any(|art| art.changed_approval.is_some())
                && (requested.len() != 1
                    || artwork.len() != 1
                    || collections.is_some()
                    || !matches!(request, ChangeRequest::RefreshArtwork { .. })
                    || artwork[0].slot == ArtworkSlot::Icon)
            {
                return Err(invalid("confirm one changed Steam image at a time"));
            }
            art_bytes = artwork
                .iter()
                .fold(art_bytes, |sum, art| sum.saturating_add(art.bytes.len()));
            if art_bytes > MAX_ART_BYTES {
                return Err(invalid("reviewed artwork batch exceeds its size limit"));
            }
        }
        if seen.len() > MAX_BATCH {
            return Err(invalid("too many shortcuts in one reviewed batch"));
        }
        if matches!(collections, Some((CollectionRequest::Shortcuts(..), _))) {
            let has_add_remove = requested.iter().any(|request| match request {
                ChangeRequest::Upsert(desired) => {
                    !plan.blocked_shortcuts.contains(&desired.source_id)
                        && !positions.contains_key(desired.source_id.as_str())
                }
                ChangeRequest::Remove { source_id } => {
                    !plan.blocked_shortcuts.contains(source_id)
                        && positions.contains_key(source_id.as_str())
                }
                _ => false,
            });
            if !has_add_remove {
                let excluded_add_remove = requested.iter().any(|request| match request {
                    ChangeRequest::Upsert(desired) => {
                        plan.blocked_shortcuts.contains(&desired.source_id)
                    }
                    ChangeRequest::Remove { source_id } => {
                        plan.blocked_shortcuts.contains(source_id)
                    }
                    _ => false,
                });
                for request in requested {
                    if let ChangeRequest::RefreshArtwork { source_id, artwork } = request
                        && artwork.iter().any(|art| art.slot == ArtworkSlot::Icon)
                        && !plan.blocked_shortcuts.contains(source_id)
                    {
                        if !excluded_add_remove {
                            return Err(invalid(
                                "pending icons require adding or removing a shortcut",
                            ));
                        }
                        plan.blocked_shortcuts.insert(source_id.clone());
                        plan.warnings.push(
                            "Kept a pending icon because the shortcut addition or removal was excluded.".into()
                        );
                    }
                }
            }
        }
        let mut removed_positions = BTreeSet::new();
        for request in requested {
            let source_id = match request {
                ChangeRequest::Upsert(desired) => &desired.source_id,
                ChangeRequest::Remove { source_id }
                | ChangeRequest::Rename { source_id, .. }
                | ChangeRequest::RefreshStatus { source_id, .. }
                | ChangeRequest::RefreshStatusTag { source_id, .. }
                | ChangeRequest::RefreshArtwork { source_id, .. } => source_id,
            };
            if plan.blocked_shortcuts.contains(source_id) {
                continue;
            }
            let original_position = positions.get(source_id.as_str()).copied();
            let position = original_position
                .map(|position| position - removed_positions.range(..position).count());
            let existing = || {
                position
                    .map(|position| (source_id.as_str(), position))
                    .ok_or_else(|| invalid("the selected source has no managed binding"))
            };
            match request {
                ChangeRequest::Upsert(desired) => {
                    self.upsert(
                        (desired, position),
                        &mut ledger,
                        &mut document,
                        &mut plan,
                        &artwork_index,
                    )?;
                }
                ChangeRequest::Remove { source_id } => {
                    self.remove(
                        existing()?,
                        &mut ledger,
                        &mut document,
                        &mut plan,
                        &artwork_index,
                    )?;
                    removed_positions.insert(positions[source_id.as_str()]);
                }
                ChangeRequest::Rename {
                    old_title, title, ..
                } => {
                    self.rename(
                        existing()?,
                        (old_title, title),
                        &mut ledger,
                        &mut document,
                        &mut plan,
                        &artwork_index,
                    )?;
                }
                ChangeRequest::RefreshStatus { source_id, status } => {
                    if seen[source_id.as_str()] == STATUS_REQUEST {
                        self.refresh_status(
                            existing()?,
                            (*status, true),
                            &mut ledger,
                            &mut document,
                            &mut plan,
                            &artwork_index,
                        )?;
                    }
                }
                ChangeRequest::RefreshStatusTag { status, .. } => {
                    self.refresh_status(
                        existing()?,
                        (*status, false),
                        &mut ledger,
                        &mut document,
                        &mut plan,
                        &artwork_index,
                    )?;
                }
                ChangeRequest::RefreshArtwork { source_id, artwork } => {
                    self.refresh_artwork(
                        source_id,
                        (statuses.get(source_id.as_str()).copied(), artwork),
                        &mut ledger,
                        &mut document,
                        &mut plan,
                        &artwork_index,
                    )?;
                }
            }
        }

        if let Some((request, timestamp)) = collections {
            match request {
                CollectionRequest::Legacy(names) => {
                    self.verify_collection_bindings(&ledger, &document)?;
                    self.stage_collections(&mut plan, &mut ledger, names, *timestamp, confirmed)?;
                }
                CollectionRequest::Shortcuts(names, intent)
                | CollectionRequest::Mixed(names, intent) => {
                    if !names.stores.is_empty() || names.aggregate.is_some() {
                        self.stage_shortcut_collections(
                            &mut plan,
                            &mut ledger,
                            (&previous, &index, &document),
                            (names, intent),
                            *timestamp,
                        )?;
                    }
                }
            }
            plan.collection_request = collections.cloned();
        }
        for source_id in seen.keys().copied() {
            let digest = |ledger: &Ledger| {
                ledger
                    .entries
                    .get(source_id)
                    .map(|binding| transaction::encode(binding).map(|bytes| files::hash(&bytes)))
                    .transpose()
            };
            plan.scoped_bindings
                .push((source_id.into(), digest(&previous)?, digest(&ledger)?));
        }
        if document != previous_document {
            plan.edits.push(Edit::new(
                Target::Shortcuts,
                plan.shortcuts_before.clone(),
                Some(document.encode()?.into()),
            ));
        }
        if ledger != previous {
            // Re-adding a missing shortcut can reproduce its original binding exactly.
            let encoded = transaction::encode(&ledger)?;
            if plan
                .state_before
                .as_ref()
                .is_none_or(|file| file.bytes.as_ref() != encoded.as_slice())
            {
                plan.edits.push(Edit::new(
                    Target::Ledger,
                    plan.state_before.clone(),
                    Some(encoded.into()),
                ));
            }
        }
        plan.edits.sort_by_key(Edit::publish_order);
        transaction::validate_edits(&plan.edits)?;
        Ok(plan)
    }
}
