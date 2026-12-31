mod credentials;
mod epic_source;
mod explorer;
mod http;
mod steam_registry;
mod uri_activation;
pub(super) use credentials::{key, set_key};
pub(crate) use epic_source::{epic_source, preview_epic_launcher, registered_legacy_epic_launcher};
pub(super) use http::get;
pub(crate) use steam_registry::{active_steam_pid, active_steam_user, steam_root};
#[cfg(feature = "desktop")]
pub(crate) use uri_activation::open_directory;
pub(crate) use uri_activation::{open_epic, open_gog, open_xbox, play_with_galaxy};
fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}
