use std::{collections::BTreeSet, fs, io, path::PathBuf, sync::Arc};

use serde::{Deserialize, Serialize};

use crate::{
    artwork::ArtworkSlot,
    conflict,
    files::{self, Identity, Snapshot},
    invalid,
    managed::{Location, ManagedProfile},
};

use super::{Target, decode, edits::MAX_EDITS, is_digest};

pub(super) const MAX_MANIFEST: usize = 8 * 1024 * 1024;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Manifest {
    pub(super) schema: u32,
    pub(super) id: String,
    pub(super) number: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) started_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) update: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) update_start: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) summary: Option<super::BackupSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) rolled_back: Option<usize>,
    pub(super) location: Location,
    pub(super) state: Vec<Identity>,
    pub(super) grid: Option<Vec<Identity>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) cloudstorage: Option<Vec<Identity>>,
    pub(super) shortcuts_anchor: Option<ShortcutsAnchor>,
    pub(super) files: Vec<Saved>,
}

impl Manifest {
    pub(crate) fn id(&self) -> &str {
        &self.id
    }

    pub(crate) fn targets(&self) -> Vec<String> {
        self.files.iter().map(|file| file.target.label()).collect()
    }

    pub(crate) fn sequence(&self) -> u64 {
        self.number
    }

    pub(crate) fn started_at(&self) -> Option<u64> {
        self.started_at
    }

    pub(crate) fn summary(&self) -> Option<super::BackupSummary> {
        self.summary
    }

    pub(crate) fn rolled_back(&self) -> Option<usize> {
        self.rolled_back
    }

    pub(crate) fn has_collections(&self) -> bool {
        self.cloudstorage.is_some()
    }

    pub(super) fn uses_sibling_stage(&self, target: &Target) -> bool {
        // Removing a verified generated portrait has no replacement image.
        // Recovery must look for the same ordinary removal stage as commit.
        matches!(target, Target::Art { .. })
            && self
                .files
                .iter()
                .any(|file| &file.target == target && file.after.is_some())
            && self
                .shortcuts_anchor
                .as_ref()
                .is_some_and(|anchor| !anchor.live_artwork_ids.is_empty())
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ShortcutsAnchor {
    pub(super) digest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) portrait_app_id: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) live_artwork_ids: Vec<u32>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Saved {
    pub(super) target: Target,
    pub(super) before: Option<String>,
    pub(super) after: Option<String>,
}

pub(crate) fn pending(profile: &ManagedProfile) -> io::Result<bool> {
    Ok(active(profile)?.is_some())
}

pub(crate) fn active(profile: &ManagedProfile) -> io::Result<Option<Manifest>> {
    let Some(active) = files::read(&profile.state.join("active.json"), MAX_MANIFEST)? else {
        return Ok(None);
    };
    let manifest = decode(&active.bytes)?;
    validate_manifest(profile, &manifest)?;
    let backup = read_manifest(profile, &manifest.id, "manifest.json")?
        .ok_or_else(|| conflict("required original backup manifest is missing"))?;
    if manifest != backup {
        return Err(conflict(
            "active journal and original backup manifest disagree",
        ));
    }
    Ok(Some(manifest))
}

pub(crate) fn visit_backup_ledgers(
    profile: &ManagedProfile,
    mut visit: impl FnMut(&[u8]) -> io::Result<()>,
) -> io::Result<()> {
    for manifest in history(profile)? {
        for (index, file) in manifest.files.iter().enumerate() {
            if file.target == Target::Ledger
                && let Some(ledger) = original(profile, &manifest, index, file)?
            {
                visit(&ledger)?;
            }
        }
    }
    Ok(())
}

pub(crate) fn verify_backup(profile: &ManagedProfile, manifest: &Manifest) -> io::Result<()> {
    for (index, file) in manifest.files.iter().enumerate() {
        original(profile, manifest, index, file)?;
    }
    Ok(())
}

pub(crate) enum LedgerHistory<T> {
    Found(T),
    Truncated,
    Blocked,
}

/// Follow committed ledger images back from the current ledger. The visitor stops at the
/// newest relevant claim, including a claim belonging to a different shortcut.
pub(crate) fn find_previous_ledger_entry<T>(
    profile: &ManagedProfile,
    current: &Snapshot,
    app_id: u32,
    mut claim: impl FnMut(&[u8]) -> io::Result<Option<T>>,
) -> io::Result<LedgerHistory<T>> {
    let mut expected = Some(files::hash(&current.bytes));
    let mut previous_number: Option<u64> = None;
    for manifest in history(profile)? {
        if previous_number.is_some_and(|number| number.checked_sub(1) != Some(manifest.number)) {
            return Ok(LedgerHistory::Blocked);
        }
        previous_number = Some(manifest.number);
        if manifest.files.iter().any(|file| {
            matches!(
                file.target,
                Target::Art { app_id: id, .. } | Target::OriginalPortrait { app_id: id }
                    if id == app_id
            )
        }) {
            // A managed transaction touched this ID, so its old artwork is not an orphan.
            return Ok(LedgerHistory::Blocked);
        }
        let Some((index, saved)) = manifest
            .files
            .iter()
            .enumerate()
            .find(|(_, file)| file.target == Target::Ledger)
        else {
            continue;
        };
        if saved.after != expected || manifest.rolled_back.is_some() {
            return Ok(LedgerHistory::Blocked);
        }
        let Some(bytes) = original(profile, &manifest, index, saved)? else {
            return Ok(LedgerHistory::Blocked);
        };
        if let Some(entry) = claim(&bytes)? {
            for (index, file) in manifest.files.iter().enumerate() {
                if file.target == Target::Shortcuts {
                    let before = original(profile, &manifest, index, file)?;
                    let document = crate::shortcuts::Document::read(before.as_deref())?;
                    if document.record(app_id)?.is_some() {
                        return Ok(LedgerHistory::Blocked);
                    }
                }
            }
            return Ok(LedgerHistory::Found(entry));
        }
        expected.clone_from(&saved.before);
    }
    // Only a continuous suffix ending at an older ledger is evidence of expiry.
    Ok(
        if previous_number.is_some_and(|n| n > 1) && expected.is_some() {
            LedgerHistory::Truncated
        } else {
            LedgerHistory::Blocked
        },
    )
}

pub(super) fn original(
    profile: &ManagedProfile,
    manifest: &Manifest,
    index: usize,
    file: &Saved,
) -> io::Result<Option<Arc<[u8]>>> {
    let Some(expected) = &file.before else {
        return Ok(None);
    };
    let saved = files::read(
        &backup(profile, &manifest.id)?.join(old_name(index)),
        file.target.limit(),
    )?
    .ok_or_else(|| conflict("required backup image is missing"))?;
    if files::hash(&saved.bytes) != *expected {
        return Err(conflict("backup image failed integrity verification"));
    }
    file.target.verify(&saved.bytes)?;
    Ok(Some(saved.bytes))
}

pub(super) fn matches_digest(data: Option<&Snapshot>, expected: Option<&str>) -> bool {
    match (data, expected) {
        (None, None) => true,
        (Some(data), Some(digest)) => files::hash(&data.bytes) == digest,
        _ => false,
    }
}

pub(super) fn backup(profile: &ManagedProfile, id: &str) -> io::Result<PathBuf> {
    if !id.starts_with("txn-")
        || !(8..=48).contains(&id.len())
        || !id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    {
        return Err(invalid("invalid transaction backup identifier"));
    }
    Ok(profile.state.join("backups").join(id))
}

pub(super) fn old_name(index: usize) -> String {
    format!("prior-{index}")
}

pub(super) fn validate_manifest(profile: &ManagedProfile, manifest: &Manifest) -> io::Result<()> {
    backup(profile, &manifest.id)?;
    if manifest.schema != 1
        || manifest.number == 0
        || manifest.location != profile.location
        || manifest.files.is_empty()
        || manifest.files.len()
            > if manifest.rolled_back.is_some() {
                super::edits::MAX_ROLLBACK_EDITS
            } else {
                MAX_EDITS
            }
        || manifest.update.is_some() != manifest.update_start.is_some()
        || manifest
            .update_start
            .is_some_and(|start| start == 0 || start > manifest.number)
        || manifest.update.as_ref().is_some_and(|id| {
            id.len() > 64
                || id.is_empty()
                || !id
                    .bytes()
                    .all(|byte| byte.is_ascii_hexdigit() || byte == b'-')
        })
        || manifest
            .rolled_back
            .is_some_and(|count| count == 0 || count > super::retention::RETAINED_UPDATES)
        || manifest.state != files::directories(&profile.state, false)?.identities
    {
        return Err(conflict(
            "journal belongs to a different destination or schema",
        ));
    }
    let mut seen = BTreeSet::new();
    for file in &manifest.files {
        if !file.target.valid()
            || !seen.insert(&file.target)
            || file.before == file.after
            || file
                .before
                .iter()
                .chain(&file.after)
                .any(|value| !is_digest(value))
        {
            return Err(invalid(
                "journal contains an invalid or ambiguous file delta",
            ));
        }
    }
    if !valid_collection_targets(manifest, &seen) {
        return Err(invalid("invalid Steam collection journal targets"));
    }
    if manifest.shortcuts_anchor.is_some() == seen.contains(&Target::Shortcuts)
        || manifest.shortcuts_anchor.as_ref().is_some_and(|anchor| {
            anchor
                .digest
                .as_ref()
                .is_some_and(|digest| !is_digest(digest))
        })
    {
        return Err(invalid("journal has an invalid shortcut precondition"));
    }
    if let Some(anchor) = &manifest.shortcuts_anchor
        && let Some(app_id) = anchor.portrait_app_id
        && (anchor.digest.is_none()
            || manifest.grid.is_none()
            || !seen.contains(&Target::OriginalPortrait { app_id })
            || !seen.contains(&Target::Ledger)
            || manifest.files.iter().any(|file| match file.target {
                Target::Ledger => file.before.is_none() || file.after.is_none(),
                Target::Art {
                    app_id: id,
                    slot: ArtworkSlot::Portrait,
                } => id != app_id || file.before.is_none() || file.after.is_none(),
                Target::OriginalPortrait { app_id: id } => id != app_id,
                _ => true,
            }))
    {
        return Err(invalid(
            "journal exceeds the launch portrait's permitted scope",
        ));
    }
    if let Some(anchor) = &manifest.shortcuts_anchor
        && !anchor.live_artwork_ids.is_empty()
    {
        validate_live_artwork_anchor(manifest, anchor)?;
    }
    Ok(())
}

fn validate_live_artwork_anchor(manifest: &Manifest, anchor: &ShortcutsAnchor) -> io::Result<()> {
    let invalid_scope = || invalid("journal exceeds the live artwork's permitted scope");
    if anchor.portrait_app_id.is_some()
        || anchor.digest.is_none()
        || manifest.grid.is_none()
        || manifest.has_collections()
    {
        return Err(invalid_scope());
    }
    let mut ids = BTreeSet::new();
    let mut ledger = false;
    for file in &manifest.files {
        match file.target {
            Target::Ledger if file.before.is_some() && file.after.is_some() => ledger = true,
            Target::Art { app_id, slot }
                if slot != ArtworkSlot::Icon
                    && (file.after.is_some()
                        || (slot == ArtworkSlot::Portrait && file.before.is_some())) =>
            {
                ids.insert(app_id);
            }
            Target::OriginalPortrait { app_id } => {
                ids.insert(app_id);
            }
            _ => return Err(invalid_scope()),
        }
    }
    if !ledger
        || anchor
            .live_artwork_ids
            .windows(2)
            .any(|ids| ids[0] >= ids[1])
        || !ids
            .iter()
            .all(|id| anchor.live_artwork_ids.binary_search(id).is_ok())
    {
        return Err(invalid_scope());
    }
    Ok(())
}

fn valid_collection_targets(manifest: &Manifest, seen: &BTreeSet<&Target>) -> bool {
    if !manifest.has_collections() {
        return !seen.iter().any(|target| target.is_collection());
    }
    let mut namespaces = seen.iter().filter_map(|target| match target {
        Target::CollectionNamespace(id) => Some(id),
        _ => None,
    });
    let Some(id) = namespaces.next() else {
        return false;
    };
    namespaces.next().is_none()
        && seen.contains(&Target::CollectionIndex)
        && seen.contains(&Target::Ledger)
        && manifest.files.iter().all(|file| match file.target {
            Target::CollectionModified(other) => other == *id && file.after.is_some(),
            Target::CollectionNamespace(_) | Target::CollectionIndex => {
                file.before.is_some() && file.after.is_some()
            }
            Target::Ledger => file.after.is_some(),
            _ => true,
        })
        && manifest
            .files
            .iter()
            .map(|file| file.target.publish_order(file.after.is_some()))
            .is_sorted()
}

pub(super) fn read_manifest(
    profile: &ManagedProfile,
    id: &str,
    filename: &str,
) -> io::Result<Option<Manifest>> {
    let path = backup(profile, id)?.join(filename);
    let Some(data) = files::read(&path, MAX_MANIFEST)? else {
        return Ok(None);
    };
    let manifest: Manifest = decode(&data.bytes)?;
    validate_manifest(profile, &manifest)?;
    if manifest.id != id {
        return Err(conflict("backup directory and manifest ID disagree"));
    }
    Ok(Some(manifest))
}

pub(super) fn latest(profile: &ManagedProfile) -> io::Result<Option<Manifest>> {
    Ok(history(profile)?.into_iter().next())
}

pub(crate) fn history(profile: &ManagedProfile) -> io::Result<Vec<Manifest>> {
    let path = profile.state.join("backups");
    let _backup = match files::directories(&path, false) {
        Ok(guard) => guard,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut committed_batches = Vec::new();
    let mut numbers = BTreeSet::new();
    for entry in fs::read_dir(&path)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(id) = name.to_str().filter(|name| name.starts_with("txn-")) else {
            continue;
        };
        let Some(committed) = read_manifest(profile, id, "committed.json")? else {
            continue;
        };
        if read_manifest(profile, id, "manifest.json")?.as_ref() != Some(&committed) {
            return Err(conflict("committed and original backup manifests disagree"));
        }
        if !numbers.insert(committed.number) {
            return Err(conflict(
                "backup history contains conflicting commit sequence numbers",
            ));
        }
        committed_batches.push(committed);
    }
    committed_batches.sort_unstable_by_key(|manifest| std::cmp::Reverse(manifest.number));
    Ok(committed_batches)
}
