use std::{collections::BTreeSet, io, path::PathBuf, sync::Arc};

use serde::{Deserialize, Serialize};

use crate::{
    artwork::{ArtworkSlot, MAX_ART},
    files::{self, Snapshot},
    invalid,
    managed::ManagedProfile,
    shortcuts::{Document, MAX_VDF},
};

use super::decode;

const MAX_STATE: usize = 16 * 1024 * 1024;
pub(super) const MAX_EDITS: usize = 5_002;
const MAX_STORED_BYTES: usize = 192 * 1024 * 1024;

#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) enum Target {
    Shortcuts,
    Ledger,
    Art { app_id: u32, slot: ArtworkSlot },
    OriginalPortrait { app_id: u32 },
    CollectionNamespace(u32),
    CollectionModified(u32),
    CollectionIndex,
}

impl Target {
    pub(crate) fn path(&self, profile: &ManagedProfile) -> PathBuf {
        match self {
            Self::Shortcuts => profile.config.join("shortcuts.vdf"),
            Self::Ledger => profile.state.join("ownership.json"),
            Self::Art { .. } => profile.config.join("grid").join(self.name()),
            Self::OriginalPortrait { .. } => profile.state.join(self.name()),
            _ => profile.config.join("cloudstorage").join(self.name()),
        }
    }

    pub(crate) fn name(&self) -> String {
        match self {
            Self::Shortcuts => "shortcuts.vdf".into(),
            Self::Ledger => "ownership.json".into(),
            Self::Art { app_id, slot } => format!("{}.png", slot.stem(*app_id)),
            Self::OriginalPortrait { app_id } => format!("{app_id}-original-portrait.png"),
            Self::CollectionNamespace(id) => format!("cloud-storage-namespace-{id}.json"),
            Self::CollectionModified(id) => format!("cloud-storage-namespace-{id}.modified.json"),
            Self::CollectionIndex => "cloud-storage-namespaces.json".into(),
        }
    }

    pub(crate) fn label(&self) -> String {
        match self {
            Self::Shortcuts => "config/shortcuts.vdf".into(),
            Self::Ledger => "Application state/ownership.json".into(),
            Self::Art { .. } => format!("config/grid/{}", self.name()),
            Self::OriginalPortrait { .. } => format!("Application state/{}", self.name()),
            _ => format!("config/cloudstorage/{}", self.name()),
        }
    }

    pub(super) fn limit(&self) -> usize {
        match self {
            Self::Shortcuts => MAX_VDF,
            Self::Ledger => MAX_STATE,
            Self::Art { .. } | Self::OriginalPortrait { .. } => MAX_ART,
            Self::CollectionIndex => 64 * 1024,
            Self::CollectionNamespace(_) | Self::CollectionModified(_) => MAX_STATE,
        }
    }

    pub(super) fn valid(&self) -> bool {
        match self {
            Self::Art { app_id, .. } | Self::OriginalPortrait { app_id } => {
                app_id & 0x8000_0000 != 0
            }
            _ => true,
        }
    }

    pub(super) fn verify(&self, bytes: &[u8]) -> io::Result<()> {
        if bytes.len() > self.limit() {
            return Err(invalid("staged file is too large"));
        }
        match self {
            Self::Shortcuts => {
                Document::read(Some(bytes))?;
            }
            Self::Ledger
            | Self::CollectionNamespace(_)
            | Self::CollectionModified(_)
            | Self::CollectionIndex => {
                decode::<serde_json::Value>(bytes)?;
            }
            Self::Art { .. } | Self::OriginalPortrait { .. } => {} // Artwork is decoded when loaded; retained exact bytes are hash-checked.
        }
        Ok(())
    }

    pub(super) fn is_collection(&self) -> bool {
        matches!(
            self,
            Self::CollectionNamespace(_) | Self::CollectionModified(_) | Self::CollectionIndex
        )
    }

    pub(super) fn publish_order(&self, writes_file: bool) -> u8 {
        match (self, writes_file) {
            (Self::Art { .. } | Self::OriginalPortrait { .. }, true) => 0,
            (Self::Shortcuts, _) => 1,
            (Self::CollectionNamespace(_), _) => 2,
            (Self::CollectionModified(_), _) => 3,
            (Self::CollectionIndex, _) => 4,
            (Self::Art { .. } | Self::OriginalPortrait { .. }, false) => 5,
            (Self::Ledger, _) => 6,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Edit {
    pub target: Target,
    pub before: Option<Snapshot>,
    pub after: Option<Arc<[u8]>>,
}

impl Edit {
    pub(crate) fn new(target: Target, before: Option<Snapshot>, after: Option<Arc<[u8]>>) -> Self {
        Self {
            target,
            before,
            after,
        }
    }

    pub(super) fn prior(&self) -> Option<&[u8]> {
        self.before.as_ref().map(|file| file.bytes.as_ref())
    }

    pub(crate) fn publish_order(&self) -> u8 {
        self.target.publish_order(self.after.is_some())
    }
}

pub(crate) fn read(profile: &ManagedProfile, target: &Target) -> io::Result<Option<Snapshot>> {
    files::read(&target.path(profile), target.limit())
}

pub(super) const MAX_ROLLBACK_EDITS: usize = MAX_EDITS * super::retention::RETAINED_UPDATES;

pub(crate) fn validate_edits(edits: &[Edit]) -> io::Result<()> {
    validate_edit_budget(edits, MAX_EDITS, MAX_STORED_BYTES)
}

pub(crate) fn validate_rollback_edits(edits: &[Edit]) -> io::Result<()> {
    // One rollback can collapse every retained bounded transaction into a single recoverable write.
    validate_edit_budget(
        edits,
        MAX_ROLLBACK_EDITS,
        MAX_STORED_BYTES * super::retention::RETAINED_UPDATES,
    )
}

fn validate_edit_budget(edits: &[Edit], max_edits: usize, max_bytes: usize) -> io::Result<()> {
    if edits.len() > max_edits
        || edits
            .iter()
            .try_fold(0usize, |total, edit| {
                total.checked_add(
                    edit.prior().map_or(0, <[u8]>::len)
                        + edit.after.as_deref().map_or(0, <[u8]>::len),
                )
            })
            .is_none_or(|total| total > max_bytes)
    {
        return Err(invalid("transaction backup exceeds the batch limit"));
    }
    let mut seen = BTreeSet::new();
    for edit in edits {
        if !edit.target.valid()
            || !seen.insert(&edit.target)
            || edit.prior() == edit.after.as_deref()
        {
            return Err(invalid(
                "transaction contains an invalid or ambiguous file delta",
            ));
        }
        if let Some(after) = &edit.after {
            edit.target.verify(after)?;
        }
    }
    Ok(())
}

pub(crate) fn shortcut_batch_has_backup_headroom(edits: &[Edit], collections: bool) -> bool {
    // Later chunks can grow these shared files. Reserve room for both images of each.
    let cloud = if collections {
        2 * MAX_STATE + Target::CollectionIndex.limit()
    } else {
        0
    };
    let shared = 2 * (MAX_VDF + MAX_STATE + cloud);
    let artwork: usize = edits
        .iter()
        .filter(|edit| {
            matches!(
                edit.target,
                Target::Art { .. } | Target::OriginalPortrait { .. }
            )
        })
        .map(|edit| {
            edit.prior().map_or(0, <[u8]>::len) + edit.after.as_deref().map_or(0, <[u8]>::len)
        })
        .sum();
    artwork <= MAX_STORED_BYTES - shared
}
