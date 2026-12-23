use std::{
    collections::BTreeMap,
    fs::{self, File},
    io,
};

use serde::{Serialize, de::DeserializeOwned};

use crate::{
    collections::CollectionFiles,
    conflict,
    files::{self, Directories, Identity, Snapshot},
    invalid,
    managed::{ApplyOutcome, ManagedProfile},
};

mod edits;
mod journal;
mod recovery;
mod retention;
#[cfg(test)]
pub(crate) use retention::RETAINED_UPDATES;
pub use retention::{BACKUP_BUDGET, BackupSummary, BackupUpdate};
pub(crate) use retention::{backup_bytes, prune_backups, update_groups};
mod restore;
mod rollback;
pub(crate) use rollback::{RollbackEdits, prepare_rollback};
mod verification;

pub(crate) use edits::validate_rollback_edits;
pub(crate) use edits::{Edit, Target, read, shortcut_batch_has_backup_headroom, validate_edits};
pub(crate) use journal::{LedgerHistory, find_previous_ledger_entry};
pub(crate) use journal::{Manifest, active, history, pending, verify_backup, visit_backup_ledgers};
pub(crate) use recovery::recover;
pub(crate) use restore::{Restore, collection_undo_ledger, preview_restore, restore_from};

use journal::{
    MAX_MANIFEST, Saved, ShortcutsAnchor, latest, matches_digest, old_name, validate_manifest,
};
use verification::{
    pin_cloudstorage, verify_directories, verify_saved_states, verify_shortcuts_anchor,
};

pub(crate) struct Lock {
    _state: Directories,
    _profile: Directories,
    _lock: File,
}

pub(crate) fn lock(
    profile: &ManagedProfile,
    fence: &dyn Fn() -> io::Result<()>,
) -> io::Result<Lock> {
    files::fixed_volume(&profile.location.root)?;
    files::fixed_volume(&profile.state)?;
    fence()?;
    let steam = files::directories(&profile.config, false)?;
    profile.check_location()?;
    let state = files::directories(&profile.state, true)?;
    let lock = files::lock(&profile.state.join("writer.lock"))?;
    fence()?;
    Ok(Lock {
        _state: state,
        _profile: steam,
        _lock: lock,
    })
}

pub(crate) struct DirectoryChecks<'a> {
    pub grid: Option<&'a [Identity]>,
    pub cloudstorage: Option<CollectionCheck<'a>>,
}

pub(crate) struct CollectionCheck<'a> {
    pub directory: &'a [Identity],
    pub namespace_id: u32,
    pub before: &'a CollectionFiles,
}

impl CollectionCheck<'_> {
    fn verify(&self, profile: &ManagedProfile, edited: &[Edit]) -> io::Result<()> {
        for (target, expected) in [
            (Target::CollectionIndex, Some(&self.before.index)),
            (
                Target::CollectionNamespace(self.namespace_id),
                Some(&self.before.namespace),
            ),
            (
                Target::CollectionModified(self.namespace_id),
                self.before.modified.as_ref(),
            ),
        ] {
            if !edited.iter().any(|edit| edit.target == target)
                && read(profile, &target)?.as_ref() != expected
            {
                return Err(conflict("Steam collections changed during the transaction"));
            }
        }
        Ok(())
    }
}

pub(crate) enum CommitScope<'a> {
    Closed(Option<&'a BackupUpdate>),
    LiveArtwork(&'a [u32], Option<&'a BackupUpdate>),
    Rollback(usize),
}

pub(crate) fn commit(
    profile: &ManagedProfile,
    edits: &[Edit],
    expected_art: &BTreeMap<Target, Option<Snapshot>>,
    directories: DirectoryChecks<'_>,
    shortcuts_before: Option<&Snapshot>,
    scope: CommitScope<'_>,
    fence: &dyn Fn() -> io::Result<()>,
) -> io::Result<ApplyOutcome> {
    if edits.is_empty() {
        return Ok(ApplyOutcome { files_changed: 0 });
    }
    if matches!(scope, CommitScope::Rollback(_)) {
        edits::validate_rollback_edits(edits)?;
    } else {
        validate_edits(edits)?;
    }
    let update = match scope {
        CommitScope::Closed(update) | CommitScope::LiveArtwork(_, update) => update,
        CommitScope::Rollback(_) => None,
    };

    fence()?;
    profile.check_location()?;
    if pending(profile)? {
        return Err(conflict("another transaction needs recovery"));
    }
    let actual_grid = profile.grid_identity()?;
    if actual_grid.as_deref() != directories.grid {
        return Err(conflict("Steam grid directory changed after review"));
    }
    let cloudstorage = directories
        .cloudstorage
        .as_ref()
        .map(|expected| pin_cloudstorage(profile, expected.directory))
        .transpose()?;
    let writes_collections = edits.iter().any(|edit| edit.target.is_collection());
    if writes_collections && cloudstorage.is_none() {
        return Err(invalid(
            "Steam collection writes require a reviewed cloud directory",
        ));
    }
    if let Some(collections) = &directories.cloudstorage {
        collections.verify(profile, &[])?;
    }
    validate_art(profile, expected_art)?;
    let current_shortcuts = read(profile, &Target::Shortcuts)?;
    if current_shortcuts.as_ref() != shortcuts_before {
        match scope {
            CommitScope::LiveArtwork(ids, _) => {
                let ownership = edits
                    .iter()
                    .find(|edit| edit.target == Target::Ledger)
                    .and_then(Edit::prior)
                    .ok_or_else(|| invalid("live artwork requires an ownership backup"))?;
                profile.verify_backed_up_live_artwork_anchor(&current_shortcuts, ownership, ids)?;
            }
            _ => return Err(conflict("shortcuts changed since preview")),
        }
    }
    for edit in edits {
        if read(profile, &edit.target)? != edit.before {
            return Err(conflict("transaction input changed since preview"));
        }
    }

    let backups = profile.state.join("backups");
    let history = files::directories(&backups, true)?;
    let latest = latest(profile)?;
    if let Some(update) = update {
        update.validate(latest.as_ref())?;
    }
    let number = latest.as_ref().map_or(Ok(1), |latest| {
        latest
            .number
            .checked_add(1)
            .ok_or_else(|| invalid("backup sequence exhausted"))
    })?;
    let summary = profile.summarize_backup_edits(edits)?;
    let update_start = update.map(|update| {
        latest
            .as_ref()
            .filter(|manifest| manifest.update.as_deref() == Some(&update.id))
            .and_then(|manifest| manifest.update_start)
            .unwrap_or(number)
    });
    let backup = tempfile::Builder::new()
        .prefix("txn-")
        .tempdir_in(&backups)?;
    let id = backup
        .path()
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| invalid("invalid backup identifier"))?
        .to_owned();
    let batch_path = backup.keep();
    let batch = files::directories(&batch_path, false)?;
    let mut manifest = Manifest {
        schema: 1,
        id,
        number,
        started_at: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()
            .map(|time| time.as_secs()),
        update: update.map(|update| update.id.clone()),
        update_start,
        summary: Some(summary),
        rolled_back: match scope {
            CommitScope::Rollback(updates) => Some(updates),
            _ => None,
        },
        location: profile.location.clone(),
        state: files::directories(&profile.state, false)?.identities,
        grid: actual_grid,
        cloudstorage: cloudstorage
            .as_ref()
            .filter(|_| writes_collections)
            .map(|directory| directory.identities.clone()),
        shortcuts_anchor: (!edits.iter().any(|edit| edit.target == Target::Shortcuts)).then(|| {
            ShortcutsAnchor {
                digest: shortcuts_before.map(|file| files::hash(&file.bytes)),
                portrait_app_id: None,
                live_artwork_ids: match scope {
                    CommitScope::LiveArtwork(ids, _) => ids.to_vec(),
                    _ => Vec::new(),
                },
            }
        }),
        files: Vec::new(),
    };

    for (index, edit) in edits.iter().enumerate() {
        if let Some(prior) = edit.prior() {
            edit.target.verify(prior)?;
            files::create(&batch_path.join(old_name(index)), prior)?;
        }
        manifest.files.push(Saved {
            target: edit.target.clone(),
            before: edit.prior().map(files::hash),
            after: edit.after.as_deref().map(files::hash),
        });
    }

    let art_changed = edits
        .iter()
        .any(|edit| matches!(edit.target, Target::Art { .. }));
    if art_changed && manifest.grid.is_none() {
        if matches!(scope, CommitScope::LiveArtwork(..)) {
            return Err(conflict(
                "live artwork requires an existing Steam grid directory",
            ));
        }
        fence()?;
        fs::create_dir(profile.config.join("grid"))?;
        manifest.grid = profile.grid_identity()?;
    }
    let _grid = if art_changed {
        Some(files::directories(&profile.config.join("grid"), false)?)
    } else {
        None
    };
    validate_manifest(profile, &manifest)?;
    let data = encode(&manifest)?;
    if data.len() > MAX_MANIFEST {
        return Err(invalid(
            "transaction manifest exceeds the journal size limit",
        ));
    }
    files::create(&batch_path.join("prepared.json"), &data)?;
    files::create(&batch_path.join("manifest.json"), &data)?;
    fence()?;
    files::move_new(
        &batch_path.join("prepared.json"),
        &profile.state.join("active.json"),
    )?;

    let mut art_matches = expected_art.clone();
    let shortcut_edit = manifest
        .files
        .iter()
        .position(|file| file.target == Target::Shortcuts);
    for (index, edit) in edits.iter().enumerate() {
        fence()?;
        let check = || {
            profile.check_location()?;
            verify_directories(profile, &manifest)?;
            if edit.target.is_collection() {
                if let Some(collections) = &directories.cloudstorage {
                    collections.verify(profile, edits)?;
                }
                if let Some(position) = shortcut_edit {
                    let file = &manifest.files[position];
                    let expected = if index < position {
                        &file.before
                    } else {
                        &file.after
                    };
                    if !matches_digest(
                        read(profile, &Target::Shortcuts)?.as_ref(),
                        expected.as_deref(),
                    ) {
                        return Err(conflict("shortcuts changed during the transaction"));
                    }
                } else {
                    verify_shortcuts_anchor(profile, &manifest)?;
                }
            }
            if edit.target == Target::Shortcuts {
                validate_art(profile, &art_matches)?;
            } else if matches!(edit.target, Target::Art { .. }) {
                profile.grid_index()?.check(&edit.target)?;
            }
            fence()?;
            if matches!(scope, CommitScope::LiveArtwork(..)) {
                verify_shortcuts_anchor(profile, &manifest)?;
            }
            Ok(())
        };
        let stage = stage_name(&manifest.id, index, false);
        if manifest.uses_sibling_stage(&edit.target) {
            files::publish_sibling(
                &edit.target.path(profile),
                edit.before.as_ref(),
                edit.after
                    .as_deref()
                    .ok_or_else(|| invalid("live artwork cannot remove a grid file"))?,
                edit.target.limit(),
                &stage,
                &check,
            )?;
        } else {
            files::publish(
                &edit.target.path(profile),
                edit.before.as_ref(),
                edit.after.as_deref(),
                edit.target.limit(),
                &stage,
                &check,
            )?;
        }
        if let Some(slot) = art_matches.get_mut(&edit.target) {
            *slot = read(profile, &edit.target)?;
        }
    }

    fence()?;
    profile.check_location()?;
    verify_directories(profile, &manifest)?;
    validate_art(profile, &art_matches)?;
    if let Some(collections) = &directories.cloudstorage {
        collections.verify(profile, edits)?;
    }
    verify_saved_states(profile, &manifest, edits.len())?;
    verify_shortcuts_anchor(profile, &manifest)?;
    if files::directories(&batch_path, false)?.identities != batch.identities
        || files::directories(&backups, false)?.identities != history.identities
    {
        return Err(conflict("backup path changed before commit"));
    }
    if active(profile)?.as_ref() != Some(&manifest) {
        return Err(conflict("transaction journal changed before commit"));
    }
    fence()?;
    files::move_new(
        &profile.state.join("active.json"),
        &batch_path.join("committed.json"),
    )?;
    if let Some(update) = update {
        update
            .started
            .store(true, std::sync::atomic::Ordering::Release);
    }
    // The Steam write is already committed. Cleanup failures leave history intact for retry.
    let _ = prune_backups(profile);
    Ok(ApplyOutcome {
        files_changed: edits.len(),
    })
}

fn validate_art(
    profile: &ManagedProfile,
    expected: &BTreeMap<Target, Option<Snapshot>>,
) -> io::Result<()> {
    let artwork = profile.grid_index()?;
    for (target, snapshot) in expected {
        artwork.check(target)?;
        if read(profile, target)? != *snapshot {
            return Err(conflict("artwork changed after review"));
        }
    }
    Ok(())
}

pub(crate) fn stage_name(id: &str, index: usize, recovery: bool) -> String {
    format!(
        ".sync2steam-{id}-{index}-{}",
        if recovery { "recover" } else { "apply" }
    )
}

pub(crate) fn is_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

pub(crate) fn decode<T: DeserializeOwned>(bytes: &[u8]) -> io::Result<T> {
    serde_json::from_slice(bytes).map_err(io::Error::other)
}

pub(crate) fn encode(value: &impl Serialize) -> io::Result<Vec<u8>> {
    serde_json::to_vec_pretty(value).map_err(io::Error::other)
}
