use std::{collections::BTreeMap, io, path::Path, sync::Arc};

use crate::{
    BackupSummary, conflict, files,
    transaction::{self, CommitScope, DirectoryChecks, Edit, RollbackEdits, Target},
};

use super::{
    ApplyOutcome, ManagedProfile,
    collection_preview::{CollectionReview, collection_timestamp},
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RollbackPlan {
    location: super::Location,
    launcher: files::Identity,
    state: std::path::PathBuf,
    id: String,
    timestamp: u64,
    fingerprint: String,
    pub updates: usize,
    pub started_at: Option<u64>,
    pub summary: BackupSummary,
    pub files: Vec<String>,
}

impl RollbackPlan {
    pub fn root(&self) -> &Path {
        &self.location.root
    }

    pub fn account(&self) -> u32 {
        self.location.account
    }

    pub fn backup_id(&self) -> &str {
        &self.id
    }
}

impl ManagedProfile {
    pub(crate) fn verify_collection_rollback_preimage(
        &self,
        namespace: u32,
        bytes: &[u8],
        before: Option<&[u8]>,
        after: &[u8],
    ) -> io::Result<()> {
        let before = before.map(|bytes| self.parse_ledger(bytes)).transpose()?;
        let before = before
            .as_ref()
            .and_then(|ledger| ledger.collections.as_ref());
        let after = self.parse_ledger(after)?;
        if before == after.collections.as_ref() {
            return Err(conflict(
                "a collection repair has no ownership change to reverse",
            ));
        }
        if let Some(before) = before {
            crate::collections::Namespace::verify_rollback_preimage(namespace, bytes, before)?;
        }
        Ok(())
    }

    pub fn preview_rollback(&self, id: &str) -> io::Result<RollbackPlan> {
        self.prepare_reviewed_rollback(id, collection_timestamp()?)
            .map(|(plan, _, _)| plan)
    }

    pub fn rollback(&self, plan: &RollbackPlan) -> io::Result<ApplyOutcome> {
        self.rollback_with(plan, &files::steam_closed)
    }

    pub(super) fn rollback_with(
        &self,
        approved: &RollbackPlan,
        fence: &dyn Fn() -> io::Result<()>,
    ) -> io::Result<ApplyOutcome> {
        if approved.location != self.location
            || approved.state != self.state
            || approved.launcher != self.launcher
        {
            return Err(conflict(
                "reviewed rollback belongs to a different destination",
            ));
        }
        let _lock = transaction::lock(self, fence)?;
        let (fresh, rollback, collections) =
            self.prepare_reviewed_rollback(&approved.id, approved.timestamp)?;
        if fresh != *approved {
            return Err(conflict("Steam or the backup history changed after review"));
        }
        transaction::commit(
            self,
            &rollback.edits,
            &rollback.anchored_art,
            DirectoryChecks {
                grid: rollback.grid.as_deref(),
                cloudstorage: collections.as_ref().map(CollectionReview::check),
            },
            rollback.shortcuts.as_ref(),
            CommitScope::Rollback(rollback.updates),
            fence,
        )
    }

    fn prepare_reviewed_rollback(
        &self,
        id: &str,
        timestamp: u64,
    ) -> io::Result<(RollbackPlan, RollbackEdits, Option<CollectionReview>)> {
        self.check_location()?;
        if self.pending_recovery()? {
            return Err(conflict(
                "recover the interrupted update before rolling back",
            ));
        }
        let mut rollback = transaction::prepare_rollback(self, id)?;
        let collections = self.rebase_rollback_collections(&mut rollback, timestamp)?;
        rollback.edits.sort_by_key(Edit::publish_order);
        transaction::validate_rollback_edits(&rollback.edits)?;
        let edit_digests = rollback
            .edits
            .iter()
            .map(|edit| {
                (
                    &edit.target,
                    edit.before
                        .as_ref()
                        .map(|file| (file.id, files::hash(&file.bytes))),
                    edit.after.as_deref().map(files::hash),
                )
            })
            .collect::<Vec<_>>();
        let collection_sources = collections.as_ref().map(|review| {
            (
                &review.directory,
                review.namespace_id,
                review.before.index.id,
                files::hash(&review.before.index.bytes),
                review.before.namespace.id,
                files::hash(&review.before.namespace.bytes),
                review
                    .before
                    .modified
                    .as_ref()
                    .map(|file| (file.id, files::hash(&file.bytes))),
            )
        });
        let fingerprint = files::hash(&transaction::encode(&(
            &rollback.history_digest,
            &rollback.grid,
            rollback
                .shortcuts
                .as_ref()
                .map(|file| (file.id, files::hash(&file.bytes))),
            collection_sources,
            edit_digests,
        ))?);
        Ok((
            RollbackPlan {
                location: self.location.clone(),
                launcher: self.launcher,
                state: self.state.clone(),
                id: id.into(),
                timestamp,
                fingerprint,
                updates: rollback.updates,
                started_at: rollback.timestamp,
                summary: self.summarize_backup_edits(&rollback.edits)?,
                files: rollback
                    .edits
                    .iter()
                    .map(|edit| edit.target.label())
                    .collect(),
            },
            rollback,
            collections,
        ))
    }

    fn rebase_rollback_collections(
        &self,
        rollback: &mut RollbackEdits,
        timestamp: u64,
    ) -> io::Result<Option<CollectionReview>> {
        let Some(id) = rollback.collection_namespace else {
            return Ok(None);
        };
        let Some(ledger) = rollback
            .edits
            .iter_mut()
            .find(|edit| edit.target == Target::Ledger)
        else {
            return Ok(None);
        };
        let before = self.ledger(ledger.before.as_ref())?;
        let mut desired = ledger
            .after
            .as_deref()
            .map(|bytes| self.parse_ledger(bytes))
            .unwrap_or_else(|| self.ledger(None))?;
        if before.collections == desired.collections {
            return Ok(None);
        }
        let Some(current) = before.collections.as_ref() else {
            return Err(conflict("the managed Steam collection history disappeared"));
        };
        let document = crate::shortcuts::Document::read(
            rollback.shortcuts.as_ref().map(|file| file.bytes.as_ref()),
        )?;
        self.verify_collection_bindings(&before, &document)?;
        let (namespace, mut review) = self.read_collection_review(timestamp, BTreeMap::new())?;
        if namespace.id != id {
            return Err(conflict("the active Steam collection namespace changed"));
        }
        let wanted = desired
            .entries
            .values()
            .map(|binding| binding.app_id)
            .collect();
        let mut changes =
            namespace.plan_history_undo(desired.collections.as_ref(), current, &wanted)?;
        desired.collections = before.collections;
        let collection_edits = if changes.is_empty() {
            Vec::new()
        } else {
            namespace.stage_changes(
                self,
                review.before.clone(),
                &mut changes,
                &mut desired.collections,
                timestamp,
            )?
        };
        ledger.after = Some(Arc::from(transaction::encode(&desired)?));
        review.changes = changes;
        rollback.edits.extend(collection_edits);
        Ok(Some(review))
    }
}
