use std::{collections::BTreeMap, io, sync::Arc};

use crate::{conflict, files::Snapshot, invalid, managed::ManagedProfile};

use super::{
    Edit, Target,
    journal::{Manifest, latest, matches_digest, original, verify_backup},
    read,
    verification::{verify_directories, verify_shortcuts_anchor},
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Restore {
    manifest: Manifest,
    pub edits: Vec<Edit>,
    pub art_before: BTreeMap<Target, Option<Snapshot>>,
    pub shortcuts_before: Option<Snapshot>,
}

impl Restore {
    pub(crate) fn id(&self) -> &str {
        self.manifest.id()
    }

    pub(crate) fn files(&self) -> Vec<String> {
        self.manifest.targets()
    }
}

pub(crate) fn preview_restore(profile: &ManagedProfile) -> io::Result<Option<Restore>> {
    let Some(manifest) = latest(profile)? else {
        return Ok(None);
    };
    restore_from(profile, manifest).map(Some)
}

pub(crate) fn restore_from(profile: &ManagedProfile, manifest: Manifest) -> io::Result<Restore> {
    if manifest.has_collections() {
        return Err(conflict(
            "the latest backup contains collection versions; use a new collection review to change membership or names",
        ));
    }
    verify_directories(profile, &manifest)?;
    verify_shortcuts_anchor(profile, &manifest)?;
    let shortcuts_before = read(profile, &Target::Shortcuts)?;
    let artwork = profile.grid_index()?;
    let mut edits = Vec::new();
    let mut art_before = BTreeMap::new();
    for (index, file) in manifest.files.iter().enumerate().rev() {
        artwork.check(&file.target)?;
        let current = read(profile, &file.target)?;
        if !matches_digest(current.as_ref(), file.after.as_deref()) {
            return Err(conflict(
                "a file changed after the last commit; restore cannot overwrite it",
            ));
        }
        let before = original(profile, &manifest, index, file)?;
        if matches!(file.target, Target::Art { .. }) {
            art_before.insert(file.target.clone(), current.clone());
        }
        edits.push(Edit::new(file.target.clone(), current, before));
    }
    edits.sort_by_key(Edit::publish_order);
    Ok(Restore {
        manifest,
        edits,
        art_before,
        shortcuts_before,
    })
}

pub(crate) fn collection_undo_ledger(
    profile: &ManagedProfile,
    id: &str,
    current: Option<&Snapshot>,
) -> io::Result<Arc<[u8]>> {
    let manifest = latest(profile)?
        .filter(|manifest| manifest.id == id)
        .ok_or_else(|| conflict("only the latest committed collection batch can be undone"))?;
    if !manifest.has_collections()
        || manifest
            .files
            .iter()
            .any(|file| !file.target.is_collection() && file.target != Target::Ledger)
    {
        return Err(conflict("only a collection-only batch can be fully undone"));
    }
    verify_directories(profile, &manifest)?;
    verify_backup(profile, &manifest)?;
    let (index, ledger) = manifest
        .files
        .iter()
        .enumerate()
        .find(|(_, file)| file.target == Target::Ledger)
        .ok_or_else(|| invalid("the collection backup has no ownership ledger"))?;
    if !matches_digest(current, ledger.after.as_deref()) {
        return Err(conflict("collection ownership changed since the backup"));
    }
    original(profile, &manifest, index, ledger)?
        .ok_or_else(|| conflict("this backup requires deleting a managed collection"))
}
