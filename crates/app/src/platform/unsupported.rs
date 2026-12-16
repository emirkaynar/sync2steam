use crate::artwork::{Request, Response};
use std::path::{Path, PathBuf};
use sync2steam_stores::epic::Handoff;

pub(crate) fn steam_root() -> Option<PathBuf> {
    None
}

pub(crate) fn epic_source(legacy_manifests: &Path, _: bool) -> super::EpicSource {
    super::EpicSource::Legacy(legacy_manifests.to_path_buf())
}

pub(crate) fn open_epic(_: &Handoff) -> Result<(), String> {
    Err("Epic launcher handoff requires Windows.".into())
}

pub(super) fn key() -> Result<Option<String>, String> {
    Ok(None)
}

pub(super) fn set_key(_: Option<&str>) -> Result<(), String> {
    Err("SteamGridDB API key storage requires Windows Credential Manager.".into())
}

pub(super) fn get(request: Request<'_>) -> Result<Response, String> {
    let _ = (request.host, request.path, request.key, request.limit);
    Err("SteamGridDB network requests require Windows.".into())
}
