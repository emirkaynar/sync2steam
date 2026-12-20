use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

use serde::{Deserialize, Serialize};

use crate::{
    artwork::Artwork,
    conflict,
    files::{self, Identity, Snapshot},
    invalid,
    transaction::{self, Edit, Target},
};

mod artwork_update;
mod backup_history;
mod collection_preview;
mod live_artwork;
mod live_portrait;
mod ownership;
mod rollback;
pub use rollback::RollbackPlan;
mod shortcut_apply;
mod shortcut_changes;
mod shortcut_plan;

pub use backup_history::{
    BackupEntry, BackupHistory, BackupRestoreStatus, RecoveryPlan, RestorePlan,
};
pub use collection_preview::{CollectionUndoPlan, CollectionWritePlan};
pub use live_artwork::{LiveArtworkChange, LiveArtworkPlan, ScheduledPortraitPlan};

use collection_preview::{CollectionRequest, CollectionReview};

const MAX_BATCH: usize = 1_000;
const MAX_ART_BYTES: usize = 128 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum InstallStatus {
    Installed,
    NotInstalled,
    Unknown,
}

impl InstallStatus {
    fn tag(self) -> &'static str {
        match self {
            Self::Installed => "Sync2Steam · Installed",
            Self::NotInstalled => "Sync2Steam · Not Installed",
            Self::Unknown => "Sync2Steam · Unknown",
        }
    }
}

#[derive(Clone, Debug)]
pub struct DesiredShortcut {
    pub source_id: String,
    pub title: String,
    pub dispatcher: PathBuf,
    pub token: String,
    pub status: InstallStatus,
    /// The status tag can predate a launch-time swap when installation evidence is inconclusive.
    pub retain_portrait_mode: bool,
    pub artwork: Vec<Artwork>,
}

#[derive(Clone, Debug)]
pub enum ChangeRequest {
    Upsert(DesiredShortcut),
    Remove {
        source_id: String,
    },
    Rename {
        source_id: String,
        old_title: String,
        title: String,
    },
    RefreshStatus {
        source_id: String,
        status: InstallStatus,
    },
    RefreshStatusTag {
        source_id: String,
        status: InstallStatus,
    },
    RefreshArtwork {
        source_id: String,
        artwork: Vec<Artwork>,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ChangeKind {
    Add,
    Update,
    Remove,
    Unchanged,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PlannedChange {
    pub source_id: String,
    pub title: String,
    pub app_id: u32,
    pub kind: ChangeKind,
    pub artwork_changes: usize,
    pub dispatcher: PathBuf,
    pub token: String,
    pub status: InstallStatus,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ManagedShortcut {
    pub source_id: String,
    pub title: String,
    pub app_id: u32,
    pub status: InstallStatus,
    pub token: String,
    pub dispatcher: PathBuf,
    pub grayscale_portrait: bool,
    pub has_owned_portrait: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ApplyOutcome {
    pub files_changed: usize,
}

#[derive(Clone, Debug)]
pub struct Plan {
    backup_update: Option<Arc<crate::BackupUpdate>>,
    location: Location,
    state: PathBuf,
    launcher: Identity,
    requested: Vec<ChangeRequest>,
    grayscale: bool,
    warnings: Vec<String>,
    state_directories: Vec<Identity>,
    state_before: Option<Snapshot>,
    shortcuts_before: Option<Snapshot>,
    grid: Option<Vec<Identity>>,
    art_before: BTreeMap<Target, Option<Snapshot>>,
    scoped_bindings: Vec<(String, Option<String>, Option<String>)>,
    art_prior_bytes: usize,
    portrait_after_bytes: usize,
    changes: Vec<PlannedChange>,
    collection_request: Option<(CollectionRequest, u64)>,
    collections: Option<CollectionReview>,
    edits: Vec<Edit>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SharedPlanState {
    location: Location,
    launcher: Identity,
    state: PathBuf,
    shortcuts: Option<String>,
    ledger: Option<String>,
}

impl SharedPlanState {
    /// Compare the shared state for artwork-only continuations. Each live
    /// chunk separately revalidates the shortcut bindings it actually uses.
    pub fn same_artwork_state(&self, other: &Self) -> bool {
        self.location == other.location
            && self.launcher == other.launcher
            && self.state == other.state
            && self.ledger == other.ledger
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(crate) struct Location {
    pub(crate) root: PathBuf,
    pub(crate) account: u32,
    // Pin directories to their on-volume identities and the launcher to its identity.
    pub(crate) directories: Vec<Identity>,
}

#[derive(Clone)]
pub struct ManagedProfile {
    pub(crate) location: Location,
    pub(crate) config: PathBuf,
    pub(crate) state: PathBuf,
    launcher: Identity,
}

impl ManagedProfile {
    pub(crate) fn new(
        root: PathBuf,
        profile: PathBuf,
        account: u32,
        state_root: &Path,
    ) -> io::Result<Self> {
        let config = profile.join("config");
        let state_root = files::validated_prefix(&files::absolute(state_root)?)?;
        validate_state_root(&root, &state_root)?;
        let root_key = path_text(&root)?.to_lowercase();
        let state = state_root
            .join("steam")
            .join(format!("{}-{account}", files::hash(root_key.as_bytes())));
        let (location, launcher) = Self::locate(root, account, &config)?;
        Ok(Self {
            location,
            config,
            state,
            launcher,
        })
    }

    fn locate(root: PathBuf, account: u32, config: &Path) -> io::Result<(Location, Identity)> {
        let directories = files::directories(config, false)?.identities;
        let launcher = files::file_identity(&root.join("steam.exe"), true)?
            .ok_or_else(|| invalid("selected Steam launcher is missing"))?;
        Ok((
            Location {
                root,
                account,
                directories,
            },
            launcher,
        ))
    }

    pub(crate) fn check_location(&self) -> io::Result<()> {
        if Self::locate(
            self.location.root.clone(),
            self.location.account,
            &self.config,
        )? != (self.location.clone(), self.launcher)
        {
            return Err(conflict("the selected Steam root or profile changed"));
        }
        let state_root = self
            .state
            .parent()
            .and_then(Path::parent)
            .ok_or_else(|| invalid("invalid application state path"))?;
        validate_state_root(&self.location.root, state_root)
    }

    pub fn writes_available(&self) -> bool {
        self.check_location().is_ok()
            && files::fixed_volume(&self.location.root).is_ok()
            && files::fixed_volume(&self.state).is_ok()
    }
}

fn path_text(path: &Path) -> io::Result<String> {
    let text = path
        .to_str()
        .ok_or_else(|| invalid("Steam paths must be valid Unicode"))?;
    if text.contains(['"', '\0']) {
        return Err(invalid("invalid Steam path"));
    }
    Ok(text.strip_prefix(r"\\?\").unwrap_or(text).to_owned())
}

fn validate_state_root(steam: &Path, state: &Path) -> io::Result<()> {
    let steam_dirs = files::directories(steam, false)?.identities;
    let state_dirs = files::existing_identities(state)?;
    let steam_text = path_text(steam)?.to_lowercase();
    let state_text = path_text(state)?.to_lowercase();
    let (steam_path, state_path) = (Path::new(&steam_text), Path::new(&state_text));
    if steam_path.starts_with(state_path)
        || state_path.starts_with(steam_path)
        || steam_dirs.last().is_some_and(|id| state_dirs.contains(id))
        || (files::directories(state, false).is_ok()
            && state_dirs.last().is_some_and(|id| steam_dirs.contains(id)))
    {
        return Err(invalid(
            "choose application state outside the selected Steam installation",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
