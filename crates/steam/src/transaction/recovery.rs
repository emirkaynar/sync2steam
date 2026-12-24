use std::{io, path::PathBuf};

use crate::{
    conflict,
    files::{self, Snapshot},
    invalid,
    managed::{ApplyOutcome, ManagedProfile},
};

use super::{
    Edit, Target,
    journal::{Manifest, Saved, active, backup, matches_digest, original},
    read, stage_name,
    verification::{
        pin_cloudstorage, uses_grid, verify_directories, verify_saved_states,
        verify_shortcuts_anchor,
    },
};

pub(crate) fn recover(
    profile: &ManagedProfile,
    manifest: &Manifest,
    fence: &dyn Fn() -> io::Result<()>,
) -> io::Result<ApplyOutcome> {
    if active(profile)?.as_ref() != Some(manifest) {
        return Err(conflict("interrupted transaction changed after review"));
    }
    let verify = || {
        fence()?;
        profile.check_location()?;
        verify_directories(profile, manifest)
    };
    verify()?;
    let backup_path = backup(profile, &manifest.id)?;
    let backup_directory = files::directories(&backup_path, false)?;
    let _grid = if uses_grid(manifest) {
        Some(files::directories(&profile.config.join("grid"), false)?)
    } else {
        None
    };
    let _cloudstorage = manifest
        .cloudstorage
        .as_deref()
        .map(|expected| pin_cloudstorage(profile, expected))
        .transpose()?;
    let mut staged = Vec::new();
    verify_shortcuts_anchor(profile, manifest)?;
    let artwork = profile.grid_index()?;
    for (index, file) in manifest.files.iter().enumerate() {
        let before = original(profile, manifest, index, file)?;
        let current = read(profile, &file.target)?;
        let apply_stage = Stage::new(profile, manifest, index, file, false)?;
        let recovery_stage = Stage::new(profile, manifest, index, file, true)?;
        let prior = apply_stage.prior()?;
        let recovery_prior = recovery_stage.prior()?;
        artwork.check(&file.target)?;
        if matches_digest(current.as_ref(), file.before.as_deref()) {
            continue;
        }
        let mut interrupted_replacement = None;
        if current.is_none() && file.before.is_some() {
            if let Some(prior) = prior
                && (file.after.is_none() || apply_stage.replacement()?.is_some())
            {
                interrupted_replacement = Some((apply_stage.path.join("prior"), prior));
            } else if recovery_prior.is_some()
                && let Some(replacement) = recovery_stage.replacement()?
            {
                interrupted_replacement =
                    Some((recovery_stage.path.join("replacement"), replacement));
            }
        }
        if interrupted_replacement.is_some() {
            staged.push((
                index,
                Edit::new(file.target.clone(), current, before),
                interrupted_replacement,
            ));
            continue;
        }
        if !matches_digest(current.as_ref(), file.after.as_deref()) {
            return Err(conflict(
                "Steam files or ownership changed externally; automatic recovery stopped",
            ));
        }
        staged.push((index, Edit::new(file.target.clone(), current, before), None));
    }
    for (index, edit, displaced) in staged.iter().rev() {
        fence()?;
        let check = || {
            verify()?;
            if matches!(edit.target, Target::Art { .. }) {
                profile.grid_index()?.check(&edit.target)?;
            }
            verify_shortcuts_anchor(profile, manifest)
        };
        let target = edit.target.path(profile);
        if let Some((source, expected)) = displaced {
            files::reinstall(source, &target, expected, edit.target.limit(), &check)?;
            continue;
        }
        // A prior recovery attempt may already have left same-transaction staging data.
        let stage = stage_name(&manifest.id, *index, true);
        files::publish(
            &target,
            edit.before.as_ref(),
            edit.after.as_deref(),
            edit.target.limit(),
            &stage,
            &check,
        )?;
    }
    verify()?;
    verify_saved_states(profile, manifest, 0)?;
    verify_shortcuts_anchor(profile, manifest)?;
    for (index, file) in manifest.files.iter().enumerate() {
        fence()?;
        Stage::new(profile, manifest, index, file, false)?.cleanup()?;
        Stage::new(profile, manifest, index, file, true)?.cleanup()?;
    }
    verify()?;
    if active(profile)?.as_ref() != Some(manifest) {
        return Err(conflict("transaction journal changed during recovery"));
    }
    verify_saved_states(profile, manifest, 0)?;
    verify_shortcuts_anchor(profile, manifest)?;
    files::move_new(
        &profile.state.join("active.json"),
        &backup_path.join("recovered.json"),
    )?;
    drop(backup_directory);
    let _ = super::prune_backups(profile);
    Ok(ApplyOutcome {
        files_changed: staged.len(),
    })
}

struct Stage<'a> {
    path: PathBuf,
    replacement: PathBuf,
    prior_digest: Option<&'a str>,
    replacement_digest: Option<&'a str>,
    limit: usize,
}

impl<'a> Stage<'a> {
    fn new(
        profile: &ManagedProfile,
        manifest: &Manifest,
        index: usize,
        file: &'a Saved,
        recovery: bool,
    ) -> io::Result<Self> {
        let target = file.target.path(profile);
        let parent = target
            .parent()
            .ok_or_else(|| invalid("invalid transaction path"))?;
        let (prior, replacement_digest) = if recovery {
            (&file.after, &file.before)
        } else {
            (&file.before, &file.after)
        };
        let path = parent.join(stage_name(&manifest.id, index, recovery));
        let replacement = files::stage_replacement(
            &path,
            !recovery && manifest.uses_sibling_stage(&file.target),
        );
        Ok(Self {
            path,
            replacement,
            prior_digest: prior.as_deref(),
            replacement_digest: replacement_digest.as_deref(),
            limit: file.target.limit(),
        })
    }

    fn prior(&self) -> io::Result<Option<Snapshot>> {
        let prior = files::read(&self.path.join("prior"), self.limit)?;
        if prior
            .as_ref()
            .is_some_and(|data| !matches_digest(Some(data), self.prior_digest))
        {
            return Err(conflict(
                "a third-party edit was displaced; automatic recovery stopped and the staging copy was retained",
            ));
        }
        Ok(prior)
    }

    fn replacement(&self) -> io::Result<Option<Snapshot>> {
        let replacement = files::read(&self.replacement, self.limit)?;
        Ok(replacement.filter(|data| matches_digest(Some(data), self.replacement_digest)))
    }

    fn cleanup(&self) -> io::Result<()> {
        let guard = match files::directories(&self.path, false) {
            Ok(guard) => guard,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        let matches = |bytes: &[u8], digest: Option<&str>| {
            digest.is_some_and(|digest| files::hash(bytes) == digest)
        };
        if !files::remove_matching(&self.path.join("prior"), self.limit, |bytes| {
            matches(bytes, self.prior_digest)
        })? {
            return Err(conflict("unexpected displaced staging file was retained"));
        }
        let _ = files::remove_matching(&self.replacement, self.limit, |bytes| {
            matches(bytes, self.replacement_digest)
        })?;
        drop(guard);
        match files::remove_empty_dir(&self.path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::DirectoryNotEmpty => Ok(()),
            Err(error) => Err(error),
        }
    }
}
