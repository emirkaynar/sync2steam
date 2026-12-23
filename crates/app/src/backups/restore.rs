use std::path::{Path, PathBuf};

#[cfg(feature = "desktop")]
use sync2steam_steam::RollbackPlan;
use sync2steam_steam::{ApplyOutcome, RecoveryPlan, RestorePlan};

use crate::{settings::Settings, workspace::Workspace};

pub struct RecoveryPreview {
    plan: RecoveryPlan,
    state_root: PathBuf,
    pub backup_id: String,
    pub files: Vec<String>,
    pub profile: u32,
}

pub struct RestorePreview {
    plan: ReviewedRestore,
    state_root: PathBuf,
    pub backup_id: String,
    pub files: Vec<String>,
    pub profile: u32,
}

enum ReviewedRestore {
    Exact(Box<RestorePlan>),
    #[cfg(feature = "desktop")]
    Rollback(Box<RollbackPlan>),
}

impl RecoveryPreview {
    pub fn steam_root(&self) -> &Path {
        self.plan.root()
    }
}

impl RestorePreview {
    #[cfg(feature = "desktop")]
    pub fn rollback(&self) -> Option<&RollbackPlan> {
        match &self.plan {
            ReviewedRestore::Rollback(plan) => Some(plan),
            ReviewedRestore::Exact(_) => None,
        }
    }

    pub fn steam_root(&self) -> &Path {
        match &self.plan {
            ReviewedRestore::Exact(plan) => plan.root(),
            #[cfg(feature = "desktop")]
            ReviewedRestore::Rollback(plan) => plan.root(),
        }
    }
}

impl Workspace {
    pub fn pending_recovery(&self, settings: &Settings, profile: u32) -> Result<bool, String> {
        self.planner(settings, profile)?
            .pending_recovery()
            .map_err(|error| format!("Interrupted Steam transaction: {error}"))
    }

    pub fn preview_recovery(
        &self,
        settings: &Settings,
        profile: u32,
    ) -> Result<Option<RecoveryPreview>, String> {
        let plan = self
            .planner(settings, profile)?
            .preview_recovery()
            .map_err(|error| format!("Preview Steam recovery: {error}"))?;
        Ok(plan.map(|plan| RecoveryPreview {
            backup_id: plan.backup_id().into(),
            files: plan.files().to_vec(),
            profile,
            plan,
            state_root: self.root.clone(),
        }))
    }

    pub fn recover(&self, preview: &RecoveryPreview) -> Result<ApplyOutcome, String> {
        self.log_operation("Recover Steam changes", || self.recover_reviewed(preview))
    }

    fn recover_reviewed(&self, preview: &RecoveryPreview) -> Result<ApplyOutcome, String> {
        if self.root != preview.state_root {
            return Err(
                "The recovery preview belongs to a different application state directory.".into(),
            );
        }
        let _cache = self.lock_artwork()?;
        self.planner_at(preview.plan.root(), preview.plan.account())?
            .recover(&preview.plan)
            .map_err(|error| format!("Recover Steam changes: {error}"))
    }

    pub fn preview_restore(
        &self,
        settings: &Settings,
        profile: u32,
    ) -> Result<Option<RestorePreview>, String> {
        let plan = self
            .planner(settings, profile)?
            .preview_restore()
            .map_err(|error| format!("Preview Steam backup: {error}"))?;
        Ok(plan.map(|plan| RestorePreview {
            backup_id: plan.backup_id().into(),
            files: plan.files().to_vec(),
            profile,
            plan: ReviewedRestore::Exact(Box::new(plan)),
            state_root: self.root.clone(),
        }))
    }

    pub fn restore(&self, preview: &RestorePreview) -> Result<ApplyOutcome, String> {
        self.log_operation("Restore Steam backup", || self.restore_reviewed(preview))
    }

    fn restore_reviewed(&self, preview: &RestorePreview) -> Result<ApplyOutcome, String> {
        if self.root != preview.state_root {
            return Err("The backup belongs to a different application state directory.".into());
        }
        let _cache = self.lock_artwork()?;
        match &preview.plan {
            ReviewedRestore::Exact(plan) => {
                self.planner_at(plan.root(), plan.account())?.restore(plan)
            }
            #[cfg(feature = "desktop")]
            ReviewedRestore::Rollback(plan) => {
                #[cfg(windows)]
                {
                    return self.with_background_policy_lock(|| {
                        let settings = self.settings()?;
                        if settings.steam_profile != Some(plan.account()) {
                            return Err(
                                "The selected Steam profile changed. Review the rollback again."
                                    .into(),
                            );
                        }
                        self.planner(&settings, plan.account())?
                            .rollback(plan)
                            .map_err(|error| format!("Roll back Steam changes: {error}"))
                    });
                }
                #[cfg(not(windows))]
                {
                    let _ = plan;
                    Err(std::io::Error::other("Steam rollback requires Windows."))
                }
            }
        }
        .map_err(|error| format!("Restore Steam backup: {error}"))
    }

    #[cfg(feature = "desktop")]
    pub fn backup_history(
        &self,
        settings: &Settings,
        profile: u32,
    ) -> Result<sync2steam_steam::BackupHistory, String> {
        let planner = self.planner(settings, profile)?;
        let _ = planner.maintain_backup_history();
        planner
            .backup_history()
            .map_err(|e| format!("Read backup history: {e}"))
    }

    #[cfg(feature = "desktop")]
    pub fn preview_backup_restore(
        &self,
        settings: &Settings,
        profile: u32,
        id: &str,
    ) -> Result<RestorePreview, String> {
        let plan = self
            .planner(settings, profile)?
            .preview_rollback(id)
            .map_err(|error| format!("Review rollback: {error}"))?;
        Ok(RestorePreview {
            backup_id: plan.backup_id().into(),
            files: plan.files.clone(),
            profile,
            state_root: self.root.clone(),
            plan: ReviewedRestore::Rollback(Box::new(plan)),
        })
    }
}
