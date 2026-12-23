//! Artwork acquisition, selection, storage, and presentation.

use serde::{Deserialize, Serialize};
use sync2steam_steam::ArtworkSlot;

use crate::{settings::Settings, state};

#[cfg(any(
    all(windows, feature = "desktop"),
    all(target_arch = "wasm32", feature = "web-preview")
))]
mod batch;
#[cfg(any(
    all(windows, feature = "desktop"),
    all(target_arch = "wasm32", feature = "web-preview")
))]
pub(crate) mod cache;
pub(crate) mod cues;
mod game_cache;
#[cfg(any(
    all(windows, feature = "desktop"),
    all(target_arch = "wasm32", feature = "web-preview")
))]
pub(crate) mod library_lookups;
#[cfg(any(
    all(windows, feature = "desktop"),
    all(target_arch = "wasm32", feature = "web-preview")
))]
mod matching;
pub(crate) mod portrait_installation;
mod provider;
#[cfg(any(
    all(windows, feature = "desktop"),
    all(target_arch = "wasm32", feature = "web-preview")
))]
pub(crate) mod publication_ui;
#[cfg(all(windows, feature = "desktop"))]
pub(crate) mod publish_to_steam;
mod selection;
mod storage;
#[cfg(any(
    all(windows, feature = "desktop"),
    all(target_arch = "wasm32", feature = "web-preview")
))]
pub(crate) mod ui;

#[cfg(any(feature = "desktop", feature = "web-preview"))]
pub(crate) use provider::ArtworkPageCursor;
#[cfg(windows)]
pub(crate) use provider::RESPONSE_TOO_LARGE;
pub(crate) use provider::{
    ArtworkCandidate, ArtworkMatch, Request, Response, Transport, valid_key,
};
pub(crate) use storage::ArtworkSelection;

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct ArtworkPreferences {
    pub adult: bool,
    pub humor: bool,
    pub flashing: bool,
    pub slots: [SlotPreferences; 5],
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct SlotPreferences {
    pub style: String,
    pub dimensions: String,
}

impl ArtworkPreferences {
    pub fn slot(&self, slot: ArtworkSlot) -> &SlotPreferences {
        &self.slots[slot_index(slot)]
    }

    #[cfg(any(
        all(windows, feature = "desktop"),
        all(target_arch = "wasm32", feature = "web-preview")
    ))]
    pub fn slot_mut(&mut self, slot: ArtworkSlot) -> &mut SlotPreferences {
        &mut self.slots[slot_index(slot)]
    }
}

fn preferences_fingerprint(settings: &Settings, slot: ArtworkSlot) -> Result<String, String> {
    let preferences = &settings.artwork_preferences;
    let serialized = serde_json::to_vec(&(
        preferences.adult,
        preferences.humor,
        preferences.flashing,
        preferences.slot(slot),
    ))
    .map_err(|error| format!("Read artwork preferences: {error}"))?;
    Ok(state::hash(&serialized))
}

fn slot_index(slot: ArtworkSlot) -> usize {
    SLOTS
        .iter()
        .position(|candidate| *candidate == slot)
        .expect("all artwork slots")
}
pub(crate) const SLOTS: [ArtworkSlot; 5] = [
    ArtworkSlot::Portrait,
    ArtworkSlot::Landscape,
    ArtworkSlot::Hero,
    ArtworkSlot::Logo,
    ArtworkSlot::Icon,
];

pub fn slot_name(slot: ArtworkSlot) -> &'static str {
    match slot {
        ArtworkSlot::Portrait => "portrait",
        ArtworkSlot::Landscape => "landscape",
        ArtworkSlot::Hero => "hero",
        ArtworkSlot::Logo => "logo",
        ArtworkSlot::Icon => "icon",
    }
}
