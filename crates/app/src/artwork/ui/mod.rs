use sync2steam_steam::ArtworkSlot;

mod details;
mod game_actions;
mod image_preview;
mod preferences;
mod viewport;

pub(crate) use details::Artwork;
#[cfg(windows)]
pub(crate) use preferences::prepare_preference_artwork;
pub(crate) use viewport::{CoverState, LibraryArtwork, RefreshPhase};

fn slot_label(slot: ArtworkSlot) -> &'static str {
    match slot {
        ArtworkSlot::Portrait => "Portrait cover",
        ArtworkSlot::Landscape => "Landscape cover",
        ArtworkSlot::Hero => "Hero banner",
        ArtworkSlot::Logo => "Logo",
        ArtworkSlot::Icon => "Icon",
    }
}
