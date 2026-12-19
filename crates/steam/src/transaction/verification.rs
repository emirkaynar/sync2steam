use std::io;

use crate::{
    conflict,
    files::{self, Directories, Identity},
    invalid,
    managed::ManagedProfile,
};

use super::{
    Target,
    journal::{Manifest, matches_digest, original},
    read,
};

pub(super) fn verify_saved_states(
    profile: &ManagedProfile,
    manifest: &Manifest,
    published: usize,
) -> io::Result<()> {
    for (index, file) in manifest.files.iter().enumerate() {
        let digest = if index < published {
            &file.after
        } else {
            &file.before
        };
        if !matches_digest(read(profile, &file.target)?.as_ref(), digest.as_deref()) {
            return Err(conflict("transaction file changed during reconciliation"));
        }
    }
    Ok(())
}

pub(super) fn verify_shortcuts_anchor(
    profile: &ManagedProfile,
    manifest: &Manifest,
) -> io::Result<()> {
    let Some(anchor) = &manifest.shortcuts_anchor else {
        return Ok(());
    };
    let current = read(profile, &Target::Shortcuts)?;
    if matches_digest(current.as_ref(), anchor.digest.as_deref()) {
        return Ok(());
    }
    if anchor.portrait_app_id.is_none() && anchor.live_artwork_ids.is_empty() {
        return Err(conflict(
            "shortcut ownership evidence changed during an artwork transaction",
        ));
    }
    let (index, file) = manifest
        .files
        .iter()
        .enumerate()
        .find(|(_, file)| file.target == Target::Ledger)
        .ok_or_else(|| invalid("artwork anchor has no ownership backup"))?;
    let ledger = original(profile, manifest, index, file)?
        .ok_or_else(|| conflict("artwork ownership backup is missing"))?;
    if let Some(app_id) = anchor.portrait_app_id {
        profile.verify_backed_up_portrait_anchor(&current, &ledger, app_id)
    } else {
        profile.verify_backed_up_live_artwork_anchor(&current, &ledger, &anchor.live_artwork_ids)
    }
}

pub(super) fn verify_directories(profile: &ManagedProfile, manifest: &Manifest) -> io::Result<()> {
    if let Some(expected) = &manifest.cloudstorage
        && files::directories(&profile.config.join("cloudstorage"), false)?.identities != *expected
    {
        return Err(conflict("Steam cloudstorage directory identity changed"));
    }
    if uses_grid(manifest) && profile.grid_identity()? != manifest.grid {
        return Err(conflict("the Steam grid directory changed identity"));
    }
    Ok(())
}

pub(super) fn pin_cloudstorage(
    profile: &ManagedProfile,
    expected: &[Identity],
) -> io::Result<Directories> {
    let directory = files::directories(&profile.config.join("cloudstorage"), false)?;
    if directory.identities != expected {
        return Err(conflict(
            "Steam cloudstorage directory changed after review",
        ));
    }
    Ok(directory)
}

pub(super) fn uses_grid(manifest: &Manifest) -> bool {
    manifest
        .files
        .iter()
        .any(|file| matches!(file.target, Target::Art { .. }))
}
