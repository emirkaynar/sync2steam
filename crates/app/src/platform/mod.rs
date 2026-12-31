//! Platform bindings used by application features.
use crate::artwork::{Request, Response, Transport, valid_key};
use std::path::PathBuf;
use std::sync::Mutex;
#[cfg(windows)]
pub(crate) mod live_session;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as imp;
#[cfg(not(windows))]
mod unsupported;
#[cfg(not(windows))]
use unsupported as imp;
#[cfg(all(windows, feature = "desktop"))]
pub(crate) use windows::open_directory;
#[cfg(windows)]
pub(crate) use windows::{
    active_steam_pid, active_steam_user, open_gog, open_xbox, play_with_galaxy,
    preview_epic_launcher, registered_legacy_epic_launcher,
};
pub(crate) struct Network;

static NETWORK: Mutex<()> = Mutex::new(());

impl Transport for Network {
    fn get(&self, request: Request<'_>) -> Result<Response, String> {
        let _guard = NETWORK
            .lock()
            .map_err(|_| "An artwork request is already running. Try again when it finishes.")?;
        imp::get(request)
    }
}

pub(crate) fn artwork_key() -> Result<Option<String>, String> {
    imp::key()
}

pub(crate) fn set_artwork_key(key: Option<&str>) -> Result<(), String> {
    if key.is_some_and(|key| !valid_key(key)) {
        return Err("Enter a valid SteamGridDB API key.".into());
    }
    imp::set_key(key)
}

pub(crate) use imp::{open_epic, steam_root};

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum EpicSource {
    Legacy(PathBuf),
    #[cfg_attr(
        not(windows),
        allow(dead_code, reason = "only Windows auto-detects the Preview launcher")
    )]
    Preview(PathBuf),
    Unavailable,
}

pub(crate) use imp::epic_source;
