mod artwork;
mod collections;
pub mod cues;
mod files;
#[cfg(windows)]
mod lifecycle;
mod managed;
mod profiles;
mod shortcuts;
mod transaction;

use std::{
    fs, io,
    path::{Path, PathBuf},
};

pub use artwork::{Artwork, ArtworkFormat, ArtworkMetadata, ArtworkSlot, ArtworkSource};
pub use collections::{
    CollectionChange, CollectionNames, ShortcutCollectionError, ShortcutCollectionIntent,
    ShortcutCollectionIssue, ShortcutCollectionNames, ShortcutCollectionReview,
    ShortcutCollectionScope,
};
#[cfg(windows)]
pub use lifecycle::{ClientExitCancellation, LiveClientSession};
pub use managed::{
    ApplyOutcome, ArtworkConflict, ArtworkConflictKind, ArtworkSlotState, BackupEntry,
    BackupHistory, BackupRestoreStatus, CachedReplacement, ChangeKind, ChangeRequest,
    ChangedArtwork, CollectionUndoPlan, CollectionWritePlan, DesiredShortcut, InstallStatus,
    LiveArtworkChange, LiveArtworkPlan, ManagedProfile, ManagedShortcut, Plan, PlannedChange,
    RecoveryPlan, RestorePlan, RollbackPlan, ScheduledPortraitPlan, SharedPlanState,
    ShortcutResolution,
};
pub use profiles::Profile;
pub use shortcuts::Shortcut;
pub use transaction::{BACKUP_BUDGET, BackupSummary, BackupUpdate};

pub struct Installation {
    root: PathBuf,
}

impl Installation {
    /// Apply the same global closed-client check used before transaction writes.
    pub fn require_client_closed() -> io::Result<()> {
        files::steam_closed()
    }

    pub fn open(root: &Path) -> io::Result<Self> {
        let root = files::canonical_dir(root)?;
        files::directories(&root.join("userdata"), false)?;
        // A plausibility check only. The adapter never runs this executable.
        if files::file_identity(&root.join("steam.exe"), true)?.is_none() {
            return Err(invalid("expected steam.exe in the supplied Steam root"));
        }
        Ok(Self { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Enumerate numeric profile folders without reading profile metadata.
    pub fn profiles(&self) -> io::Result<Vec<u32>> {
        let userdata = self.root.join("userdata");
        let _guard = files::directories(&userdata, false)?;
        let mut profiles = Vec::new();
        for entry in fs::read_dir(&userdata)? {
            let entry = entry?;
            if let Some(id) = entry
                .file_name()
                .to_str()
                .and_then(|name| name.parse::<u32>().ok())
                && id != 0
                && entry.file_name() == id.to_string().as_str()
                && files::directories(&entry.path(), false).is_ok()
            {
                profiles.push(id);
            }
        }
        profiles.sort_unstable();
        Ok(profiles)
    }

    pub fn named_profiles(&self) -> io::Result<Vec<Profile>> {
        let ids = self.profiles()?;
        let names = profiles::read_names(&self.root).unwrap_or_default();
        Ok(ids
            .into_iter()
            .map(|id| Profile {
                id,
                persona: names.get(&id).cloned(),
            })
            .collect())
    }

    fn profile(&self, id: u32) -> io::Result<PathBuf> {
        if id == 0 || !self.profiles()?.contains(&id) {
            return Err(invalid("choose an existing numbered Steam profile"));
        }
        Ok(self.root.join("userdata").join(id.to_string()))
    }

    pub fn shortcuts(&self, profile: u32) -> io::Result<Vec<Shortcut>> {
        let path = self.profile(profile)?.join("config").join("shortcuts.vdf");
        let data = files::read(&path, shortcuts::MAX_VDF)?;
        shortcuts::Document::read(data.as_ref().map(|file| file.bytes.as_ref()))?.list()
    }

    pub fn planner(&self, profile: u32, app_state_root: &Path) -> io::Result<ManagedProfile> {
        ManagedProfile::new(
            self.root.clone(),
            self.profile(profile)?,
            profile,
            app_state_root,
        )
    }
}

/// Compute a candidate Steam ID from the exact quoted executable field and title.
pub fn candidate_app_id(quoted_executable: &str, title: &str) -> u32 {
    let mut hasher = crc32fast::Hasher::new();
    hasher.update(quoted_executable.as_bytes());
    hasher.update(title.as_bytes());
    hasher.finalize() | 0x8000_0000
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn conflict(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::AlreadyExists, message)
}
