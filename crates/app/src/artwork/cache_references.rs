use std::{
    collections::BTreeSet,
    fs,
    io::{self, ErrorKind},
    path::{Path, PathBuf},
};

use serde::Deserialize;

use crate::{state, workspace::Workspace};

use super::valid_digest;

#[derive(Default, Clone, Eq, PartialEq)]
pub(super) struct References {
    pub(super) managed: BTreeSet<String>,
    pub(super) originals: BTreeSet<PathBuf>,
}

#[derive(Deserialize)]
struct Location {
    root: PathBuf,
    account: u32,
}

#[derive(Deserialize)]
struct ProfileDocument {
    location: Location,
}

impl References {
    pub(super) fn load(workspace: &Workspace) -> Result<Self, String> {
        let mut references = Self::default();
        let originals = workspace.root.join("artwork/cache");
        for result in entries(&workspace.root.join("steam")).map_err(reference_error)? {
            let entry = result.map_err(reference_error)?;
            let path = entry.path();
            let name = entry.file_name();
            let Some((key, account)) = name.to_str().and_then(|name| name.split_once('-')) else {
                return Err("Unrecognized Steam profile state.".into());
            };
            if !valid_digest(key)
                || !account
                    .parse::<u32>()
                    .is_ok_and(|id| id != 0 && id.to_string() == account)
                || !entry.file_type().map_err(reference_error)?.is_dir()
            {
                return Err("Unrecognized Steam profile state.".into());
            }
            let Some(location) = profile_location(&path).map_err(reference_error)? else {
                continue;
            };
            let root = location
                .root
                .to_str()
                .ok_or("Invalid Steam root in profile state.")?;
            let root_key = root.strip_prefix(r"\\?\").unwrap_or(root).to_lowercase();
            if !location.root.is_absolute()
                || account != location.account.to_string()
                || key != state::hash(root_key.as_bytes())
            {
                return Err("Steam profile state points to a different destination.".into());
            }
            let profile = workspace.planner_at(&location.root, location.account)?;
            references.managed.extend(
                profile
                    .recorded_source_ids()
                    .map_err(reference_error)?
                    .into_iter()
                    .map(|source| state::hash(source.as_bytes())),
            );
            for digest in profile
                .protected_artwork_sources()
                .map_err(reference_error)?
            {
                if !valid_digest(&digest) {
                    return Err("Invalid cached original in Steam profile state.".into());
                }
                // The adapter reports digests. Cache keys are content-addressed,
                // so preserve every existing supported extension for that digest.
                for extension in ["png", "jpg"] {
                    references
                        .originals
                        .insert(originals.join(format!("{digest}.{extension}")));
                }
            }
        }
        Ok(references)
    }
}

// Locate every persisted profile, including previous Steam roots. Only the
// adapter interprets ledger entries and determines which backups are usable.
fn profile_location(profile: &Path) -> io::Result<Option<Location>> {
    let active = profile.join("active.json");
    state::safe_path(&active)?;
    match fs::symlink_metadata(active) {
        Ok(_) => {
            return Err(io::Error::other(
                "Finish Steam recovery before clearing artwork.",
            ));
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    if let Some(document) = read_document(&profile.join("ownership.json"), 16 * 1024 * 1024)? {
        return Ok(Some(document.location));
    }
    for entry in entries(&profile.join("backups"))? {
        let entry = entry?;
        if entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.starts_with("txn-"))
            && let Some(document) =
                read_document(&entry.path().join("committed.json"), 8 * 1024 * 1024)?
        {
            return Ok(Some(document.location));
        }
    }
    Ok(None)
}

fn entries(path: &Path) -> io::Result<impl Iterator<Item = io::Result<fs::DirEntry>>> {
    state::safe_path(path)?;
    match fs::read_dir(path) {
        Ok(entries) => Ok(Some(entries).into_iter().flatten()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None.into_iter().flatten()),
        Err(error) => Err(error),
    }
}

fn read_document(path: &Path, limit: usize) -> io::Result<Option<ProfileDocument>> {
    match state::read_file(path, limit) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn reference_error(error: io::Error) -> String {
    format!("Could not verify Steam artwork references. {error}")
}
