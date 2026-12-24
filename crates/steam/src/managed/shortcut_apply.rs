use std::{collections::BTreeMap, io};

use crate::{conflict, files, invalid, transaction};

use super::{
    ApplyOutcome, InstallStatus, ManagedProfile, Plan,
    collection_preview::{CollectionRequest, CollectionReview},
};

impl ManagedProfile {
    pub fn apply(&self, plan: &Plan) -> io::Result<ApplyOutcome> {
        self.apply_with(plan, &files::steam_closed)
    }

    pub(super) fn apply_with(
        &self,
        plan: &Plan,
        fence: &dyn Fn() -> io::Result<()>,
    ) -> io::Result<ApplyOutcome> {
        if matches!(
            plan.collection_request,
            Some((CollectionRequest::Legacy(_), _))
        ) {
            return Err(invalid(
                "apply reviewed collections with current installation evidence",
            ));
        }
        self.apply_unified_with(plan, &BTreeMap::new(), fence)
    }

    pub fn apply_unified(
        &self,
        plan: &Plan,
        confirmed: &BTreeMap<&str, InstallStatus>,
    ) -> io::Result<ApplyOutcome> {
        self.apply_unified_with(plan, confirmed, &files::steam_closed)
    }

    /// Check caller-owned evidence and settings inside the writer lock, before publication.
    pub fn apply_unified_with_check(
        &self,
        plan: &Plan,
        confirmed: &BTreeMap<&str, InstallStatus>,
        before_commit: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<ApplyOutcome> {
        self.apply_checked(plan, confirmed, &files::steam_closed, before_commit)
    }

    /// Exercise the reviewed transaction with a supplied fence on a synthetic Steam root.
    #[cfg(feature = "test-fixtures")]
    pub fn apply_fixture_with_check(
        &self,
        plan: &Plan,
        confirmed: &BTreeMap<&str, InstallStatus>,
        fence: &dyn Fn() -> io::Result<()>,
        before_commit: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<ApplyOutcome> {
        let launcher = self.location.root.join("steam.exe");
        let check_fixture = || {
            if files::read(&launcher, 0)?.is_some_and(|snapshot| snapshot.id == self.launcher) {
                Ok(())
            } else {
                Err(conflict(
                    "fixture apply requires the original empty steam.exe",
                ))
            }
        };
        check_fixture()?;
        let fixture_fence = || {
            fence()?;
            check_fixture()
        };
        self.apply_checked(plan, confirmed, &fixture_fence, before_commit)
    }

    pub(super) fn apply_unified_with(
        &self,
        plan: &Plan,
        confirmed: &BTreeMap<&str, InstallStatus>,
        fence: &dyn Fn() -> io::Result<()>,
    ) -> io::Result<ApplyOutcome> {
        self.apply_checked(plan, confirmed, fence, || Ok(()))
    }

    pub(super) fn apply_checked(
        &self,
        plan: &Plan,
        confirmed: &BTreeMap<&str, InstallStatus>,
        fence: &dyn Fn() -> io::Result<()>,
        before_commit: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<ApplyOutcome> {
        let rebuild = || {
            self.preview_at(
                &plan.requested,
                plan.grayscale,
                plan.collection_request.as_ref(),
                confirmed,
            )
        };
        self.apply_reviewed(plan, fence, rebuild, before_commit)
    }

    pub(super) fn apply_reviewed(
        &self,
        plan: &Plan,
        fence: &dyn Fn() -> io::Result<()>,
        rebuild: impl Fn() -> io::Result<Plan>,
        before_commit: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<ApplyOutcome> {
        if plan.location != self.location
            || plan.state != self.state
            || plan.launcher != self.launcher
        {
            return Err(conflict("reviewed plan has a different destination"));
        }
        self.check_location()?;
        let fresh = rebuild()?;
        if !plan.same_snapshot(&fresh) || fresh.state_directories != plan.state_directories {
            return Err(conflict(
                "Steam, ownership, or artwork changed after review; preview again",
            ));
        }
        if fresh.edits.is_empty() {
            return Ok(ApplyOutcome { files_changed: 0 });
        }
        drop(fresh);
        let _guard = transaction::lock(self, fence)?;
        let fresh = rebuild()?;
        if !plan.same_snapshot(&fresh)
            || !fresh.state_directories.starts_with(&plan.state_directories)
        {
            return Err(conflict(
                "reviewed inputs changed while acquiring the write lock",
            ));
        }
        before_commit()?;
        transaction::commit(
            self,
            &fresh.edits,
            &fresh.art_before,
            transaction::DirectoryChecks {
                grid: fresh.grid.as_deref(),
                cloudstorage: fresh.collections.as_ref().map(CollectionReview::check),
            },
            fresh.shortcuts_before.as_ref(),
            transaction::CommitScope::Closed(plan.backup_update.as_deref()),
            fence,
        )
    }
}

impl Plan {
    fn same_snapshot(&self, other: &Self) -> bool {
        self.shortcuts_before == other.shortcuts_before && self.same_scoped_snapshot(other)
    }

    pub(super) fn same_scoped_snapshot(&self, other: &Self) -> bool {
        self.state_before == other.state_before
            && self.grid == other.grid
            && self.art_before == other.art_before
            && self.scoped_bindings == other.scoped_bindings
            && self.blocked_shortcuts == other.blocked_shortcuts
            && self.changes == other.changes
            && self.warnings == other.warnings
            && self.collections == other.collections
            && self.edits == other.edits
    }
}
