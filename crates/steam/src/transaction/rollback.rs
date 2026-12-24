use std::{collections::BTreeMap, io, sync::Arc};

use crate::{
    conflict,
    files::{self, Identity, Snapshot},
    managed::ManagedProfile,
};

use super::{
    Edit, Target, history,
    journal::{matches_digest, original},
    read, update_groups,
    verification::{verify_directories, verify_shortcuts_anchor},
};

pub(crate) struct RollbackEdits {
    pub(crate) edits: Vec<Edit>,
    pub(crate) shortcuts: Option<Snapshot>,
    pub(crate) anchored_art: BTreeMap<Target, Option<Snapshot>>,
    pub(crate) grid: Option<Vec<Identity>>,
    pub(crate) collection_namespace: Option<u32>,
    pub(crate) updates: usize,
    pub(crate) timestamp: Option<u64>,
    pub(crate) history_digest: String,
}

// Each delta carries the bytes on disk and the simulated state after reversing
// the transactions visited so far. The first comparison checks the live file;
// subsequent comparisons verify that the retained transactions join up.
type Delta = (Option<Snapshot>, Option<Arc<[u8]>>);

pub(crate) fn prepare_rollback(profile: &ManagedProfile, id: &str) -> io::Result<RollbackEdits> {
    let history = history(profile)?;
    let groups = update_groups(&history);
    let selected = groups
        .iter()
        .position(|group| group[0].id() == id)
        .filter(|index| *index < super::retention::RETAINED_UPDATES)
        .ok_or_else(|| conflict("the selected update is no longer in backup history"))?;
    let oldest = groups[selected].last().expect("nonempty update");
    let count = groups[..=selected]
        .iter()
        .map(|group| group.len())
        .sum::<usize>();
    let chain = &history[..count];
    if chain
        .windows(2)
        .any(|pair| pair[0].number.checked_sub(1) != Some(pair[1].number))
        || groups[..=selected].iter().any(|group| {
            group[0]
                .update_start
                .is_some_and(|first| group.last().is_none_or(|manifest| manifest.number != first))
        })
    {
        return Err(conflict("part of the selected backup history is missing"));
    }

    let shortcuts = read(profile, &Target::Shortcuts)?;
    let grid = profile.grid_identity()?;
    let artwork = profile.grid_index()?;
    let mut edits: BTreeMap<Target, Delta> = BTreeMap::new();
    let mut collection_namespace = None;
    for manifest in chain {
        verify_directories(profile, manifest)?;
        let collection_after = if manifest.has_collections() {
            if !manifest
                .files
                .iter()
                .any(|file| file.target == Target::Ledger)
            {
                return Err(conflict(
                    "a collection-only repair has no ownership change to reverse",
                ));
            }
            match edits.get(&Target::Ledger) {
                Some((_, simulated)) => simulated.clone(),
                None => read(profile, &Target::Ledger)?.map(|file| file.bytes),
            }
        } else {
            None
        };
        let mut collection_before = None;
        if let Some(anchor) = &manifest.shortcuts_anchor {
            if let Some((_, simulated)) = edits.get(&Target::Shortcuts) {
                if simulated.as_deref().map(files::hash) != anchor.digest {
                    return Err(conflict(
                        "shortcut history changed between recorded updates",
                    ));
                }
            } else {
                verify_shortcuts_anchor(profile, manifest)?;
            }
        }
        for (index, file) in manifest.files.iter().enumerate() {
            if let Target::CollectionNamespace(namespace) = file.target
                && collection_namespace
                    .replace(namespace)
                    .is_some_and(|previous| previous != namespace)
            {
                return Err(conflict("Steam collections moved between namespaces"));
            }
            if file.target.is_collection() {
                // Their original images need to be intact, but Cloud versions and
                // unrelated records can evolve. Owned groups are checked separately.
                let before = original(profile, manifest, index, file)?;
                if let Target::CollectionNamespace(namespace) = file.target {
                    collection_before = Some((
                        namespace,
                        before.ok_or_else(|| conflict("the collection backup is missing"))?,
                    ));
                }
                continue;
            }
            artwork.check(&file.target)?;
            let delta = match edits.entry(file.target.clone()) {
                std::collections::btree_map::Entry::Occupied(entry) => {
                    let delta = entry.into_mut();
                    if delta.1.as_deref().map(files::hash) != file.after {
                        return Err(io::Error::new(
                            io::ErrorKind::AlreadyExists,
                            format!("backup history diverged at {}", file.target.label()),
                        ));
                    }
                    delta
                }
                std::collections::btree_map::Entry::Vacant(entry) => {
                    let live = if file.target == Target::Shortcuts {
                        shortcuts.clone()
                    } else {
                        read(profile, &file.target)?
                    };
                    if !matches_digest(live.as_ref(), file.after.as_deref()) {
                        return Err(io::Error::new(
                            io::ErrorKind::AlreadyExists,
                            format!(
                                "{} changed outside the reviewed updates",
                                file.target.label()
                            ),
                        ));
                    }
                    entry.insert((live, None))
                }
            };
            delta.1 = original(profile, manifest, index, file)?;
        }
        if let Some((namespace, bytes)) = collection_before {
            let prior_ledger = edits
                .get(&Target::Ledger)
                .and_then(|(_, prior)| prior.as_deref());
            let after_ledger = collection_after
                .as_deref()
                .ok_or_else(|| conflict("the collection update has no resulting ledger"))?;
            profile.verify_collection_rollback_preimage(
                namespace,
                &bytes,
                prior_ledger,
                after_ledger,
            )?;
        }
    }
    let mut anchored_art = BTreeMap::new();
    let edits = edits
        .into_iter()
        .filter_map(|(target, (live, prior))| {
            if matches!(target, Target::Art { .. }) {
                anchored_art.insert(target.clone(), live.clone());
            }
            (live.as_ref().map(|snapshot| &snapshot.bytes) != prior.as_ref())
                .then(|| Edit::new(target, live, prior))
        })
        .collect();
    Ok(RollbackEdits {
        edits,
        shortcuts,
        anchored_art,
        grid,
        collection_namespace,
        updates: selected + 1,
        timestamp: oldest.started_at,
        history_digest: files::hash(&super::encode(&chain)?),
    })
}
