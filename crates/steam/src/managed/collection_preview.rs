use std::{
    collections::BTreeSet,
    time::{SystemTime, UNIX_EPOCH},
};

use super::{
    ownership::{Ledger, Resolution, ShortcutIndex, validate_source},
    *,
};
use crate::shortcuts::Document;
use crate::{
    CollectionChange, CollectionNames, ShortcutCollectionError, ShortcutCollectionIntent,
    ShortcutCollectionNames, ShortcutCollectionReview, ShortcutCollectionScope,
    collections::{CollectionFiles, Namespace, ShortcutMembership, valid_store_key},
};

#[derive(Clone, Debug)]
pub(super) enum CollectionRequest {
    Legacy(CollectionNames),
    Shortcuts(ShortcutCollectionNames, ShortcutCollectionIntent),
    Mixed(ShortcutCollectionNames, ShortcutCollectionIntent),
}

pub(super) fn collection_timestamp() -> io::Result<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .map_err(io::Error::other)
}

pub struct CollectionWritePlan(Plan);

impl CollectionWritePlan {
    pub fn steam_root(&self) -> &Path {
        self.0.root()
    }

    pub fn changes(&self) -> &[CollectionChange] {
        self.0.collection_changes()
    }

    pub fn files(&self) -> Vec<String> {
        self.0.files()
    }
}

#[derive(Clone, Debug)]
pub struct CollectionUndoPlan {
    backup_id: String,
    timestamp: u64,
    batch: Plan,
}

impl CollectionUndoPlan {
    pub fn backup_id(&self) -> &str {
        &self.backup_id
    }

    pub fn root(&self) -> &Path {
        self.batch.root()
    }

    pub fn account(&self) -> u32 {
        self.batch.account()
    }

    pub fn changes(&self) -> &[CollectionChange] {
        self.batch.collection_changes()
    }

    pub fn files(&self) -> Vec<String> {
        self.batch.files()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct CollectionReview {
    pub timestamp: u64,
    pub directory: Vec<Identity>,
    pub(super) namespace_id: u32,
    pub(super) before: CollectionFiles,
    games: BTreeMap<u32, InstallStatus>,
    pub changes: Vec<CollectionChange>,
    groups: Vec<ShortcutCollectionReview>,
}

impl Plan {
    pub fn collection_groups(&self) -> &[ShortcutCollectionReview] {
        self.collections
            .as_ref()
            .map_or(&[], |review| &review.groups)
    }
}

impl CollectionReview {
    pub fn check(&self) -> transaction::CollectionCheck<'_> {
        transaction::CollectionCheck {
            directory: &self.directory,
            namespace_id: self.namespace_id,
            before: &self.before,
        }
    }
}

impl ManagedProfile {
    /// Review a forward, version-increasing undo of a supported collection-only backup.
    pub fn preview_collection_undo(&self, id: &str) -> io::Result<CollectionUndoPlan> {
        let timestamp = collection_timestamp()?;
        let batch = self.prepare_collection_undo(id, timestamp)?;
        Ok(CollectionUndoPlan {
            backup_id: id.into(),
            timestamp,
            batch,
        })
    }

    pub fn apply_collection_undo(&self, plan: &CollectionUndoPlan) -> io::Result<ApplyOutcome> {
        self.apply_collection_undo_with(plan, &files::steam_closed)
    }

    pub(super) fn apply_collection_undo_with(
        &self,
        plan: &CollectionUndoPlan,
        fence: &dyn Fn() -> io::Result<()>,
    ) -> io::Result<ApplyOutcome> {
        self.apply_reviewed(
            &plan.batch,
            fence,
            || self.prepare_collection_undo(&plan.backup_id, plan.timestamp),
            || Ok(()),
        )
    }

    fn prepare_collection_undo(&self, id: &str, timestamp: u64) -> io::Result<Plan> {
        if self.pending_recovery()? {
            return Err(conflict("recover the interrupted Steam transaction first"));
        }
        let (mut plan, mut ledger, document) = self.prepare_inputs(&[], false)?;
        self.verify_collection_bindings(&ledger, &document)?;
        let backup = transaction::collection_undo_ledger(self, id, plan.state_before.as_ref())?;
        let prior = self.parse_ledger(&backup)?;
        if prior.entries != ledger.entries {
            return Err(conflict("this backup also changed shortcut ownership"));
        }
        let before = prior
            .collections
            .as_ref()
            .ok_or_else(|| conflict("this backup requires deleting a managed collection"))?;
        let current = ledger
            .collections
            .as_ref()
            .ok_or_else(|| conflict("the managed Steam collections are missing"))?;
        let managed_ids = ledger
            .entries
            .iter()
            .filter(|(source, _)| source.starts_with("epic:"))
            .map(|(_, binding)| binding.app_id)
            .collect();
        let (namespace, mut review) = self.read_collection_review(timestamp, BTreeMap::new())?;
        review.changes = namespace.plan_undo(before, current, &managed_ids)?;
        if review.changes.is_empty() {
            return Err(conflict(
                "the collection backup has no supported changes to undo",
            ));
        }
        self.stage_collection_review(&mut plan, &mut ledger, &namespace, review)?;
        plan.edits.push(Edit::new(
            Target::Ledger,
            plan.state_before.clone(),
            Some(transaction::encode(&ledger)?.into()),
        ));
        transaction::validate_edits(&plan.edits)?;
        Ok(plan)
    }

    /// Return the verified existing Downloaded and Not Downloaded collection IDs.
    pub fn owned_status_collection_ids(&self) -> io::Result<Option<(String, String)>> {
        self.check_location()?;
        if transaction::pending(self)? {
            return Err(conflict("recover the interrupted Steam transaction first"));
        }
        let data = transaction::read(self, &Target::Ledger)?;
        let ledger = self.ledger(data.as_ref())?;
        let Some(ownership) = &ledger.collections else {
            return Ok(None);
        };
        Namespace::read(&self.config)?.owned_status_ids(ownership)
    }

    /// Read the selected profile and preview collection changes without producing a write plan.
    pub fn preview_collections(
        &self,
        names: &CollectionNames,
        confirmed: &BTreeMap<&str, InstallStatus>,
    ) -> io::Result<Vec<CollectionChange>> {
        self.check_location()?;
        if self.pending_recovery()? {
            return Err(conflict(
                "recover the interrupted Steam transaction before reviewing collections",
            ));
        }
        let ledger_data = transaction::read(self, &Target::Ledger)?;
        let mut ledger = self.ledger(ledger_data.as_ref())?;
        let shortcuts = transaction::read(self, &Target::Shortcuts)?;
        let document = Document::read(shortcuts.as_ref().map(|file| file.bytes.as_ref()))?;
        if shortcuts.is_some() {
            ledger.exclude_removed(&document)?;
        }
        self.verify_collection_bindings(&ledger, &document)?;
        Namespace::read(&self.config)?.plan(
            names,
            &collection_games(&ledger, confirmed),
            ledger.collections.as_ref(),
        )
    }

    pub fn review_collection_write(
        &self,
        names: &CollectionNames,
        confirmed: &BTreeMap<&str, InstallStatus>,
    ) -> io::Result<CollectionWritePlan> {
        self.preview_unified(&[], false, Some(names), confirmed)
            .map(CollectionWritePlan)
    }

    pub fn apply_collection_write(
        &self,
        plan: &CollectionWritePlan,
        confirmed: &BTreeMap<&str, InstallStatus>,
    ) -> io::Result<ApplyOutcome> {
        self.apply_collection_write_with(plan, confirmed, &files::steam_closed)
    }

    pub(super) fn apply_collection_write_with(
        &self,
        plan: &CollectionWritePlan,
        confirmed: &BTreeMap<&str, InstallStatus>,
        fence: &dyn Fn() -> io::Result<()>,
    ) -> io::Result<ApplyOutcome> {
        self.apply_unified_with(&plan.0, confirmed, fence)
    }

    pub(super) fn verify_collection_bindings(
        &self,
        ledger: &Ledger,
        document: &Document,
    ) -> io::Result<()> {
        let index = ShortcutIndex::new(Some(document))?;
        for (_, binding) in ledger
            .entries
            .iter()
            .filter(|(id, _)| id.starts_with("epic:"))
        {
            let row = index.resolve(binding).position()?;
            self.verify_remove_fields(document.records[row].fields()?, binding)?;
        }
        Ok(())
    }

    pub(super) fn stage_collections(
        &self,
        plan: &mut Plan,
        ledger: &mut Ledger,
        names: &CollectionNames,
        timestamp: u64,
        confirmed: &BTreeMap<&str, InstallStatus>,
    ) -> io::Result<()> {
        let games = collection_games(ledger, confirmed);
        let (namespace, mut review) = self.read_collection_review(timestamp, games)?;
        review.changes = namespace.plan(names, &review.games, ledger.collections.as_ref())?;
        self.stage_collection_review(plan, ledger, &namespace, review)
    }

    pub(super) fn stage_shortcut_collections(
        &self,
        plan: &mut Plan,
        ledger: &mut Ledger,
        (previous, previous_index, document): (&Ledger, &ShortcutIndex<'_>, &Document),
        (names, intent): (&ShortcutCollectionNames, &ShortcutCollectionIntent),
        timestamp: u64,
    ) -> io::Result<()> {
        validate_store_collections(names)?;
        let projected = ShortcutIndex::new(Some(document))?;
        let mut membership = ShortcutMembership {
            snapshot_present: plan.shortcuts_before.is_some(),
            ..ShortcutMembership::default()
        };
        for binding in previous.entries.values() {
            match previous_index.resolve(binding) {
                Resolution::Verified(_) => {
                    membership.attributable.insert(binding.app_id);
                }
                Resolution::Missing => {
                    membership.missing.insert(binding.app_id);
                }
                Resolution::Ambiguous | Resolution::Unreadable => {
                    membership.unresolved.insert(binding.app_id);
                }
            }
        }
        for (source, binding) in &ledger.entries {
            let id = binding.app_id;
            if !matches!(projected.resolve(binding), Resolution::Verified(_)) {
                membership.unresolved.insert(id);
                continue;
            }
            if !membership.attributable.contains(&id) {
                // A newly bound ID does not inherit prior collection claims.
                membership.detached.insert(id);
                membership.unresolved.remove(&id);
            }
            membership.aggregate.insert(id);
            for store in store_key(source)
                .into_iter()
                .chain(
                    names
                        .links
                        .get(source)
                        .into_iter()
                        .flatten()
                        // Two independently managed shortcuts retain their own membership.
                        .filter(|alternate| !ledger.entries.contains_key(alternate.as_str()))
                        .filter_map(|alternate| store_key(alternate)),
                )
                .filter(|store| names.stores.contains_key(*store))
            {
                membership.stores.entry(store).or_default().insert(id);
            }
        }
        let all = |error| ShortcutCollectionError::scoped(ShortcutCollectionScope::All, error);
        let (namespace, mut review) = match self.read_collection_review(timestamp, BTreeMap::new())
        {
            Ok(inputs) => inputs,
            Err(error)
                if error.kind() == io::ErrorKind::Unsupported && ledger.collections.is_none() =>
            {
                plan.warnings.push(
                    "Steam has no verified collections namespace for this profile. Collections were skipped."
                        .into(),
                );
                return Ok(());
            }
            Err(error) => return Err(all(error)),
        };
        (review.changes, review.groups) = namespace.plan_shortcut_collections(
            &self.config,
            names,
            intent,
            &membership,
            ledger.collections.as_ref(),
        )?;
        self.stage_collection_review(plan, ledger, &namespace, review)
            .map_err(|error| {
                if error
                    .get_ref()
                    .is_some_and(|source| source.is::<ShortcutCollectionError>())
                {
                    error
                } else {
                    all(error)
                }
            })
    }

    pub(super) fn read_collection_review(
        &self,
        timestamp: u64,
        games: BTreeMap<u32, InstallStatus>,
    ) -> io::Result<(Namespace, CollectionReview)> {
        let directory = Namespace::collection_directory(&self.config)?;
        let (namespace, index, data) = Namespace::read_with_files(&self.config)?;
        let before = CollectionFiles {
            index,
            namespace: data,
            modified: transaction::read(self, &Target::CollectionModified(namespace.id))?,
        };
        let review = CollectionReview {
            timestamp,
            directory: directory.identities,
            namespace_id: namespace.id,
            before,
            games,
            changes: Vec::new(),
            groups: Vec::new(),
        };
        Ok((namespace, review))
    }

    fn stage_collection_review(
        &self,
        plan: &mut Plan,
        ledger: &mut Ledger,
        namespace: &Namespace,
        mut review: CollectionReview,
    ) -> io::Result<()> {
        if !review.changes.is_empty() {
            plan.edits.extend(namespace.stage_changes(
                self,
                review.before.clone(),
                &mut review.changes,
                &mut ledger.collections,
                review.timestamp,
            )?);
        }
        plan.collections = Some(review);
        Ok(())
    }
}

fn store_key(source: &str) -> Option<&str> {
    let (store, product) = source.split_once(':')?;
    (valid_store_key(store) && !product.is_empty()).then_some(store)
}

fn validate_store_collections(names: &ShortcutCollectionNames) -> io::Result<()> {
    if names.stores.keys().any(|store| !valid_store_key(store)) {
        return Err(invalid("invalid collection store key"));
    }
    let mut sources = BTreeSet::new();
    for (source, alternates) in &names.links {
        validate_source(source)?;
        let store = store_key(source).ok_or_else(|| invalid("invalid linked collection source"))?;
        if !sources.insert(source) {
            return Err(invalid("overlapping linked collection sources"));
        }
        let mut stores = BTreeSet::from([store]);
        for alternate in alternates {
            validate_source(alternate)?;
            let store =
                store_key(alternate).ok_or_else(|| invalid("invalid linked collection source"))?;
            if !sources.insert(alternate) || !stores.insert(store) {
                return Err(invalid("overlapping linked collection sources"));
            }
        }
    }
    Ok(())
}

fn collection_games(
    ledger: &Ledger,
    confirmed: &BTreeMap<&str, InstallStatus>,
) -> BTreeMap<u32, InstallStatus> {
    ledger
        .entries
        .iter()
        .filter(|(id, _)| id.starts_with("epic:"))
        .map(|(id, binding)| {
            let status = confirmed
                .get(id.as_str())
                .copied()
                .unwrap_or(InstallStatus::Unknown);
            (binding.app_id, status)
        })
        .collect()
}
