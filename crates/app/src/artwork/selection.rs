use std::path::PathBuf;

use sync2steam_core::StoreProductId;

use crate::{platform, settings::Settings, workspace::Workspace};

use super::{ArtworkCandidate, provider::download};

#[cfg(any(
    all(windows, feature = "desktop"),
    all(target_arch = "wasm32", feature = "web-preview")
))]
use super::{
    preferences_fingerprint,
    provider::{active_key, candidates, first_available_artwork},
    storage::ContentPolicy,
};
#[cfg(any(
    all(windows, feature = "desktop"),
    all(target_arch = "wasm32", feature = "web-preview")
))]
use crate::state;
#[cfg(any(
    all(windows, feature = "desktop"),
    all(target_arch = "wasm32", feature = "web-preview")
))]
use sync2steam_steam::ArtworkSlot;

impl Workspace {
    #[cfg(any(
        all(windows, feature = "desktop"),
        all(target_arch = "wasm32", feature = "web-preview")
    ))]
    pub fn prepare_artwork(
        &self,
        settings: &Settings,
        id: &StoreProductId,
        title: &str,
        slots: &[ArtworkSlot],
    ) -> Result<(), String> {
        if settings.automatic_artwork && !settings.offline_artwork && self.key_present()? {
            self.select_automatic_artwork(settings, id, title, slots, false)?;
        }
        Ok(())
    }

    #[cfg(any(
        all(windows, feature = "desktop"),
        all(target_arch = "wasm32", feature = "web-preview")
    ))]
    pub fn select_automatic_artwork(
        &self,
        settings: &Settings,
        id: &StoreProductId,
        title: &str,
        slots: &[ArtworkSlot],
        replace_manual: bool,
    ) -> Result<(), String> {
        if replace_manual {
            let _lock = self.lock_artwork()?;
            self.resume_game_artwork(id)?;
        }
        let gate = self.game_artwork_gate(id)?;
        if gate.paused {
            return Ok(());
        }
        let preferences = &settings.artwork_preferences;
        let explicit = self.explicit_artwork_match(id)?.map(|game| game.id);
        let mut pending = Vec::new();
        for &slot in slots {
            let path = self.choice_path(id, slot);
            let current = self.read_choice(&path)?;
            let fingerprint = preferences_fingerprint(settings, slot)?;
            if !replace_manual
                && current.as_ref().is_some_and(|choice| {
                    choice.automatic_preferences.as_ref().is_none_or(|saved| {
                        saved == &fingerprint
                            && explicit.is_none_or(|id| choice.game_id == Some(id))
                            && self.artwork_selection(choice.clone(), slot).bytes().is_ok()
                    })
                })
            {
                continue;
            }
            pending.push((slot, path, current, fingerprint));
        }
        if pending.is_empty() {
            return Ok(());
        }

        let key = active_key(settings)?;
        let Some(game) = self.resolve_artwork_match(&key, id, title)? else {
            return if replace_manual {
                Err("Choose a SteamGridDB game match before using automatic artwork.".into())
            } else {
                Ok(())
            };
        };
        let mut first_error = None;
        for (slot, path, current, fingerprint) in pending {
            let prepare_slot = || {
                let cached = self.cached_candidate(settings, id, game, slot);
                let cached_id = cached.as_ref().map(|image| image.id);
                let chosen = match first_available_artwork(&platform::Network, cached, false)? {
                    Some(chosen) => Some(chosen),
                    None => first_available_artwork(
                        &platform::Network,
                        candidates(&platform::Network, &key, game, slot, preferences)?
                            .into_iter()
                            .filter(|image| Some(image.id) != cached_id),
                        false,
                    )?,
                };
                let Some((image, bytes)) = chosen else {
                    if replace_manual {
                        return Err(
                            "No artwork matched your preferences. Your current choice was kept."
                                .into(),
                        );
                    }
                    return Ok(());
                };
                let _lock = self.wait_for_artwork_writer("cache.lock")?;
                if self.game_artwork_gate(id)? == gate
                    && self.read_choice(&path)? == current
                    && self.explicit_artwork_match(id)?.map(|game| game.id) == explicit
                {
                    let (mut choice, _) =
                        self.cache(&bytes, Some((image.game_id, image.id)), false)?;
                    choice.automatic_preferences = Some(fingerprint);
                    choice.automatic_content = Some(ContentPolicy::from_settings(settings));
                    state::write_json(&path, &choice)
                        .map_err(|error| format!("Save automatic artwork: {error}"))?;
                }
                Ok(())
            };
            if let Err(error) = prepare_slot() {
                if replace_manual {
                    return Err(error);
                }
                first_error.get_or_insert(error);
            }
        }
        first_error.map_or(Ok(()), Err)
    }

    pub fn pin_artwork(
        &self,
        settings: &Settings,
        id: &StoreProductId,
        candidate: &ArtworkCandidate,
    ) -> Result<(), String> {
        if settings.offline_artwork {
            return Err(
                "Online artwork is disabled. Import a local PNG or JPEG in offline mode.".into(),
            );
        }
        let bytes = download(&platform::Network, &candidate.image)?;
        self.save_artwork(
            id,
            candidate.slot,
            &bytes,
            Some((candidate.game_id, candidate.id)),
        )
    }

    pub fn thumbnail_artwork(
        &self,
        settings: &Settings,
        candidate: &ArtworkCandidate,
    ) -> Result<PathBuf, String> {
        if settings.offline_artwork {
            return Err("Online artwork is disabled.".into());
        }
        let url = candidate.thumbnail.as_ref().unwrap_or(&candidate.image);
        let bytes = if url == &candidate.image {
            download(&platform::Network, url)?
        } else {
            download(&platform::Network, url)
                .or_else(|_| download(&platform::Network, &candidate.image))?
        };
        let _lock = self.wait_for_artwork_writer("cache.lock")?;
        let (_, path) = self.cache(&bytes, None, true)?;
        Ok(path)
    }

    #[cfg(any(feature = "desktop", feature = "web-preview"))]
    pub(crate) fn preview_artwork_image(
        &self,
        settings: &Settings,
        candidate: &ArtworkCandidate,
    ) -> Result<Vec<u8>, String> {
        if settings.offline_artwork {
            return Err("Online artwork is disabled.".into());
        }
        download(&platform::Network, &candidate.image)
    }
}
