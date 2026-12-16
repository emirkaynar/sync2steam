use std::{
    io,
    path::{Path, PathBuf},
};

use crate::{
    conflict,
    files::{self, Identity},
    transaction::{self, Manifest, Restore},
};

use super::{ApplyOutcome, Location, ManagedProfile};

#[derive(Clone, Debug)]
pub struct RecoveryPlan {
    location: Location,
    state: PathBuf,
    launcher: Identity,
    manifest: Manifest,
    files: Vec<String>,
}

impl RecoveryPlan {
    pub fn root(&self) -> &Path {
        &self.location.root
    }
    pub fn account(&self) -> u32 {
        self.location.account
    }
    pub fn backup_id(&self) -> &str {
        self.manifest.id()
    }
    pub fn files(&self) -> &[String] {
        &self.files
    }
}

#[derive(Clone, Debug)]
pub struct RestorePlan {
    location: Location,
    state: PathBuf,
    launcher: Identity,
    restore: Restore,
    files: Vec<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BackupRestoreStatus {
    Eligible,
    Older,
    PendingRecovery,
    CollectionVersions,
    CollectionUndoEligible,
    LiveConflict,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BackupEntry {
    pub id: String,
    pub sequence: u64,
    pub started_at: Option<u64>,
    pub files: Vec<String>,
    pub restore: BackupRestoreStatus,
    pub bytes: u64,
    pub summary: Option<crate::BackupSummary>,
    pub rolled_back: Option<usize>,
}

#[derive(Clone, Debug)]
pub struct BackupHistory {
    pub committed: Vec<BackupEntry>,
    pub bytes: u64,
    pub active: Option<RecoveryPlan>,
}

impl RestorePlan {
    pub fn root(&self) -> &Path {
        &self.location.root
    }
    pub fn account(&self) -> u32 {
        self.location.account
    }
    pub fn backup_id(&self) -> &str {
        self.restore.id()
    }
    pub fn files(&self) -> &[String] {
        &self.files
    }
}

impl ManagedProfile {
    pub fn pending_recovery(&self) -> io::Result<bool> {
        self.check_location()?;
        transaction::pending(self)
    }
}

impl ManagedProfile {
    pub fn preview_recovery(&self) -> io::Result<Option<RecoveryPlan>> {
        self.check_location()?;
        Ok(transaction::active(self)?.map(|manifest| RecoveryPlan {
            location: self.location.clone(),
            state: self.state.clone(),
            launcher: self.launcher,
            files: manifest.targets(),
            manifest,
        }))
    }

    pub fn recover(&self, plan: &RecoveryPlan) -> io::Result<ApplyOutcome> {
        self.recover_with(plan, &files::steam_closed)
    }

    pub(super) fn recover_with(
        &self,
        plan: &RecoveryPlan,
        fence: &dyn Fn() -> io::Result<()>,
    ) -> io::Result<ApplyOutcome> {
        if plan.location != self.location
            || plan.state != self.state
            || plan.launcher != self.launcher
        {
            return Err(conflict(
                "reviewed recovery belongs to a different destination",
            ));
        }
        let _guard = transaction::lock(self, fence)?;
        transaction::recover(self, &plan.manifest, fence)
    }

    pub fn preview_restore(&self) -> io::Result<Option<RestorePlan>> {
        self.check_location()?;
        if transaction::pending(self)? {
            return Err(conflict(
                "recover the interrupted transaction before reviewing a restore",
            ));
        }
        Ok(transaction::preview_restore(self)?.map(|restore| self.restore_plan(restore)))
    }

    pub fn preview_backup_restore(&self, id: &str) -> io::Result<RestorePlan> {
        self.preview_restore()?
            .filter(|plan| plan.backup_id() == id)
            .ok_or_else(|| {
                conflict("only the latest committed backup is eligible for exact restore")
            })
    }

    fn restore_plan(&self, restore: Restore) -> RestorePlan {
        RestorePlan {
            location: self.location.clone(),
            state: self.state.clone(),
            launcher: self.launcher,
            files: restore.files(),
            restore,
        }
    }

    /// Clean up committed application backups under the profile writer lock.
    pub fn maintain_backup_history(&self) -> io::Result<()> {
        if !self.state.join("backups").exists() {
            return Ok(());
        }
        let _lock = transaction::lock(self, &|| Ok(()))?;
        transaction::prune_backups(self)
    }

    /// Inspect validated backup history without changing the selected profile.
    pub fn backup_history(&self) -> io::Result<BackupHistory> {
        self.check_location()?;
        let active = self.preview_recovery()?;
        if let Some(active) = &active {
            transaction::verify_backup(self, &active.manifest)?;
        }
        let mut committed = Vec::new();
        let history = transaction::history(self)?;
        let mut bytes = 0u64;
        for (index, group) in transaction::update_groups(&history).into_iter().enumerate() {
            let manifest = &group[0];
            let first = group.last().expect("nonempty update");
            let mut group_bytes = 0u64;
            let mut summaries = Some(crate::BackupSummary::default());
            let mut changed_files = std::collections::BTreeSet::new();
            for batch in group {
                transaction::verify_backup(self, batch)?;
                group_bytes = group_bytes.saturating_add(transaction::backup_bytes(self, batch)?);
                changed_files.extend(batch.targets());
                summaries = summaries.zip(batch.summary()).map(|(mut summary, next)| {
                    summary.merge(next);
                    summary
                });
            }
            bytes = bytes.saturating_add(group_bytes);
            let mut entry = BackupEntry {
                id: manifest.id().into(),
                sequence: first.sequence(),
                started_at: first.started_at(),
                files: changed_files.into_iter().collect(),
                restore: BackupRestoreStatus::Older,
                bytes: group_bytes,
                summary: summaries,
                rolled_back: manifest.rolled_back(),
            };
            if index == 0 {
                entry.restore = if active.is_some() {
                    BackupRestoreStatus::PendingRecovery
                } else if manifest.has_collections() {
                    if self.preview_collection_undo(manifest.id()).is_ok() {
                        BackupRestoreStatus::CollectionUndoEligible
                    } else {
                        BackupRestoreStatus::CollectionVersions
                    }
                } else if transaction::restore_from(self, manifest.clone()).is_ok() {
                    BackupRestoreStatus::Eligible
                } else {
                    BackupRestoreStatus::LiveConflict
                };
            }
            committed.push(entry);
        }
        Ok(BackupHistory {
            committed,
            active,
            bytes,
        })
    }

    pub fn restore(&self, plan: &RestorePlan) -> io::Result<ApplyOutcome> {
        self.restore_with(plan, &files::steam_closed)
    }

    pub(super) fn restore_with(
        &self,
        plan: &RestorePlan,
        fence: &dyn Fn() -> io::Result<()>,
    ) -> io::Result<ApplyOutcome> {
        if plan.location != self.location
            || plan.state != self.state
            || plan.launcher != self.launcher
        {
            return Err(conflict(
                "reviewed backup belongs to a different destination",
            ));
        }
        let _guard = transaction::lock(self, fence)?;
        let current = self
            .preview_restore()?
            .ok_or_else(|| conflict("reviewed backup disappeared"))?;
        if current.restore != plan.restore {
            return Err(conflict("backup or installed files changed after review"));
        }
        let grid = self.grid_identity()?;
        transaction::commit(
            self,
            &current.restore.edits,
            &current.restore.art_before,
            transaction::DirectoryChecks {
                grid: grid.as_deref(),
                cloudstorage: None,
            },
            current.restore.shortcuts_before.as_ref(),
            transaction::CommitScope::Closed(None),
            fence,
        )
    }
}
