use std::{
    fs::{self, File},
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use sync2steam_core::StoreProductId;
use sync2steam_steam::{Artwork, ArtworkSlot};

use crate::{settings::Settings, state, workspace::Workspace};

use super::{
    SLOTS, preferences_fingerprint,
    provider::{MAX_IMAGE, validated_image},
    slot_name,
};

const MAX_PREVIEWS: u64 = 32 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct ArtworkSelection {
    pub slot: ArtworkSlot,
    pub path: PathBuf,
    pub provider_id: Option<u32>,
    pub game_id: Option<u32>,
    pub(crate) digest: String,
    pub automatic: bool,
}

impl ArtworkSelection {
    pub(crate) fn load(&self) -> Result<Artwork, String> {
        let bytes = self.bytes()?;
        Artwork::from_bytes(self.slot, bytes).map_err(|error| error.to_string())
    }

    pub(super) fn bytes(&self) -> Result<Vec<u8>, String> {
        let bytes = state::read_file(&self.path, MAX_IMAGE)
            .map_err(|error| format!("Read cached image: {error}"))?;
        if state::hash(&bytes) != self.digest {
            return Err("Cached image integrity check failed; import or download it again.".into());
        }
        Ok(bytes)
    }
}

#[derive(Clone, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Choice {
    pub(super) digest: String,
    pub(super) extension: String,
    pub(super) provider_id: Option<u32>,
    pub(super) game_id: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) automatic_preferences: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) automatic_content: Option<ContentPolicy>,
}

#[derive(Clone, Copy, Deserialize, Eq, PartialEq, Serialize)]
pub(super) struct ContentPolicy {
    adult: bool,
    humor: bool,
    flashing: bool,
}

impl ContentPolicy {
    pub(super) fn from_settings(settings: &Settings) -> Self {
        let preferences = &settings.artwork_preferences;
        Self {
            adult: preferences.adult,
            humor: preferences.humor,
            flashing: preferences.flashing,
        }
    }

    pub(super) fn admits(self, fetched_under: Self) -> bool {
        (!fetched_under.adult || self.adult)
            && (!fetched_under.humor || self.humor)
            && (!fetched_under.flashing || self.flashing)
    }
}

impl Choice {
    fn permits(&self, settings: &Settings, slot: ArtworkSlot) -> Result<bool, String> {
        let Some(saved) = &self.automatic_preferences else {
            return Ok(true);
        };
        Ok(saved == &preferences_fingerprint(settings, slot)?
            || self
                .automatic_content
                .is_some_and(|policy| ContentPolicy::from_settings(settings).admits(policy)))
    }
}

impl Workspace {
    #[cfg(any(
        all(windows, feature = "desktop"),
        all(target_arch = "wasm32", feature = "web-preview")
    ))]
    pub(super) fn choice_uses_preferences(
        &self,
        id: &StoreProductId,
        slot: ArtworkSlot,
        fingerprint: &str,
    ) -> Result<bool, String> {
        Ok(self
            .read_choice(&self.choice_path(id, slot))?
            .and_then(|choice| choice.automatic_preferences)
            .is_some_and(|saved| saved == fingerprint))
    }

    #[cfg(all(windows, feature = "desktop"))]
    pub(crate) fn automatic_artwork_for_preferences(
        &self,
        settings: &Settings,
        id: &StoreProductId,
        slot: ArtworkSlot,
    ) -> Result<Option<ArtworkSelection>, String> {
        let fingerprint = preferences_fingerprint(settings, slot)?;
        Ok(self
            .read_choice(&self.choice_path(id, slot))?
            .filter(|choice| choice.automatic_preferences.as_ref() == Some(&fingerprint))
            .map(|choice| self.artwork_selection(choice, slot)))
    }

    pub fn import_artwork(
        &self,
        id: &StoreProductId,
        slot: ArtworkSlot,
        path: &Path,
    ) -> Result<(), String> {
        let bytes = state::read_file(path, MAX_IMAGE)
            .map_err(|error| format!("Read local artwork: {error}"))?;
        self.save_artwork(id, slot, &bytes, None)
    }

    pub fn clear_artwork(&self, id: &StoreProductId, slot: ArtworkSlot) -> Result<(), String> {
        let _lock = self.lock_artwork()?;
        let path = self.choice_path(id, slot);
        state::safe_path(&path).map_err(|error| format!("Read artwork selection: {error}"))?;
        match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(format!("Clear artwork selection: {error}")),
        }
    }

    pub fn artwork_status(&self, id: &StoreProductId) -> Result<Vec<ArtworkSelection>, String> {
        let mut selected = Vec::new();
        for slot in SLOTS {
            if let Some(choice) = self.artwork_choice(id, slot)? {
                selected.push(choice);
            }
        }
        Ok(selected)
    }

    pub(crate) fn artwork_choice(
        &self,
        id: &StoreProductId,
        slot: ArtworkSlot,
    ) -> Result<Option<ArtworkSelection>, String> {
        Ok(self
            .read_choice(&self.choice_path(id, slot))?
            .map(|choice| self.artwork_selection(choice, slot)))
    }

    pub(crate) fn artwork_choice_for_preferences(
        &self,
        settings: &Settings,
        id: &StoreProductId,
        slot: ArtworkSlot,
    ) -> Result<Option<ArtworkSelection>, String> {
        match self.read_choice(&self.choice_path(id, slot))? {
            Some(choice) if choice.permits(settings, slot)? => {
                Ok(Some(self.artwork_selection(choice, slot)))
            }
            _ => Ok(None),
        }
    }

    #[cfg(any(
        all(windows, feature = "desktop"),
        all(target_arch = "wasm32", feature = "web-preview")
    ))]
    pub(crate) fn display_artwork_status(
        &self,
        settings: &Settings,
        id: &StoreProductId,
    ) -> Result<Vec<ArtworkSelection>, String> {
        let mut result = Vec::new();
        for slot in SLOTS {
            if let Some(selection) = self.artwork_choice_for_preferences(settings, id, slot)? {
                result.push(selection);
            }
        }
        Ok(result)
    }

    pub(super) fn artwork_selection(&self, choice: Choice, slot: ArtworkSlot) -> ArtworkSelection {
        ArtworkSelection {
            slot,
            path: self.root.join("artwork/cache").join(cache_name(&choice)),
            provider_id: choice.provider_id,
            game_id: choice.game_id,
            digest: choice.digest,
            automatic: choice.automatic_preferences.is_some(),
        }
    }

    pub(super) fn read_choice(&self, path: &Path) -> Result<Option<Choice>, String> {
        let choice = state::read_json::<Choice>(path)
            .map_err(|error| format!("Read artwork selection: {error}"))?;
        if choice.as_ref().is_some_and(|choice| {
            !valid_digest(&choice.digest) || !["png", "jpg"].contains(&choice.extension.as_str())
        }) {
            return Err(
                "Stored artwork selection is invalid. Clear it and import the image again.".into(),
            );
        }
        Ok(choice)
    }

    pub(super) fn save_artwork(
        &self,
        id: &StoreProductId,
        slot: ArtworkSlot,
        bytes: &[u8],
        ids: Option<(u32, u32)>,
    ) -> Result<(), String> {
        Artwork::from_bytes(slot, bytes.to_vec())
            .map_err(|error| format!("Invalid artwork for this slot: {error}"))?;
        let _lock = self.lock_artwork()?;
        let (choice, _) = self.cache(bytes, ids, false)?;
        state::write_json(&self.choice_path(id, slot), &choice)
            .map_err(|error| format!("Save artwork selection: {error}"))?;
        self.resume_game_artwork(id)
    }

    pub(super) fn lock_artwork(&self) -> Result<File, String> {
        self.lock_artwork_cache("cache.lock")
    }

    pub(super) fn lock_artwork_cache(&self, file_name: &str) -> Result<File, String> {
        self.open_artwork_lock(file_name, false)
    }

    pub(super) fn wait_for_artwork_writer(&self, file_name: &str) -> Result<File, String> {
        self.open_artwork_lock(file_name, true)
    }

    fn open_artwork_lock(&self, file_name: &str, wait: bool) -> Result<File, String> {
        let directory = self.root.join("artwork");
        let path = directory.join(file_name);
        state::safe_path(&path)
            .and_then(|()| fs::create_dir_all(&directory))
            .and_then(|()| state::safe_path(&path))
            .map_err(|error| format!("Artwork cache directory: {error}"))?;
        let lock = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)
            .map_err(|error| format!("Open artwork cache lock: {error}"))?;
        if wait {
            lock.lock()
                .map_err(|error| format!("Lock artwork cache: {error}"))?;
        } else {
            lock.try_lock().map_err(
                |_| "The artwork cache is in use. Try again when the other request finishes.",
            )?;
        }
        Ok(lock)
    }

    // Callers hold lock_artwork across storage and any selection update.
    pub(super) fn cache(
        &self,
        bytes: &[u8],
        ids: Option<(u32, u32)>,
        preview: bool,
    ) -> Result<(Choice, PathBuf), String> {
        let extension = validated_image(bytes, None)?;
        let choice = Choice {
            digest: state::hash(bytes),
            extension: extension.into(),
            game_id: ids.map(|(game_id, _)| game_id).filter(|id| *id != 0),
            automatic_preferences: None,
            automatic_content: None,
            provider_id: ids.map(|(_, image_id)| image_id),
        };
        let directory = if preview {
            self.root.join("artwork/previews")
        } else {
            self.root.join("artwork/cache")
        };
        let path = directory.join(cache_name(&choice));
        if state::read_file(&path, MAX_IMAGE).is_ok_and(|existing| existing == bytes) {
            return Ok((choice, path));
        }
        if preview {
            Self::reserve_preview_space(&directory, &path, bytes.len() as u64)?;
        }
        state::write_file(&path, bytes).map_err(|error| format!("Cache artwork: {error}"))?;
        Ok((choice, path))
    }

    fn reserve_preview_space(directory: &Path, path: &Path, incoming: u64) -> Result<(), String> {
        state::safe_path(directory).map_err(|error| format!("Artwork cache directory: {error}"))?;
        let mut files_by_age = Vec::new();
        let mut total = incoming;
        match fs::read_dir(directory) {
            Ok(files) => {
                for entry in files {
                    let entry = entry.map_err(|error| format!("Read artwork cache: {error}"))?;
                    let metadata = entry
                        .metadata()
                        .map_err(|error| format!("Read artwork cache: {error}"))?;
                    if metadata.is_file() && entry.path() != path {
                        total = total.saturating_add(metadata.len());
                        if let Some(name) = entry
                            .file_name()
                            .to_str()
                            .and_then(|name| name.split_once('.'))
                            && valid_digest(name.0)
                            && ["png", "jpg"].contains(&name.1)
                        {
                            files_by_age.push((
                                metadata.modified().ok(),
                                entry.path(),
                                metadata.len(),
                            ));
                        }
                    }
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(format!("Read artwork cache: {error}")),
        }
        if total > MAX_PREVIEWS {
            files_by_age.sort_unstable();
            for (_, candidate, size) in files_by_age {
                if state::safe_path(&candidate).is_err() {
                    continue;
                }
                if fs::remove_file(&candidate).is_ok() {
                    total = total.saturating_sub(size);
                }
                if total <= MAX_PREVIEWS {
                    break;
                }
            }
            if total > MAX_PREVIEWS {
                return Err("The temporary artwork preview cache is full.".into());
            }
        }
        Ok(())
    }

    pub(super) fn choice_path(&self, id: &StoreProductId, slot: ArtworkSlot) -> PathBuf {
        self.root
            .join("artwork/choices")
            .join(state::hash(id.as_str().as_bytes()))
            .join(format!("{}.json", slot_name(slot)))
    }
}

pub(super) fn valid_digest(digest: &str) -> bool {
    digest.len() == 64
        && digest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

pub(super) fn cache_name(choice: &Choice) -> String {
    format!("{}.{}", choice.digest, choice.extension)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::artwork::provider::tests::png;
    use image::ImageFormat;
    use std::io::Cursor;

    #[test]
    fn saves_new_original_when_existing_saved_artwork_reaches_the_old_quota() {
        let root = tempfile::tempdir().unwrap();
        let workspace = Workspace {
            root: root.path().to_owned(),
        };
        let previous = StoreProductId::new("epic", "fixture:item:Previous").unwrap();
        let next = StoreProductId::new("epic", "fixture:item:Next").unwrap();
        let slot = ArtworkSlot::Portrait;
        let bytes = png();
        workspace
            .save_artwork(&previous, slot, &bytes, None)
            .unwrap();
        let mut saved = workspace
            .read_choice(&workspace.choice_path(&previous, slot))
            .unwrap()
            .unwrap();
        saved.digest = "a".repeat(64);
        let pinned = workspace.artwork_selection(saved.clone(), slot).path;
        // Model disk occupied by retained originals without allocating image buffers.
        let old_quota = 256 * 1024 * 1024;
        File::create(&pinned).unwrap().set_len(old_quota).unwrap();
        state::write_json(&workspace.choice_path(&previous, slot), &saved).unwrap();
        let mut next_png = Cursor::new(Vec::new());
        image::RgbImage::from_pixel(3, 4, image::Rgb([64, 42, 17]))
            .write_to(&mut next_png, ImageFormat::Png)
            .unwrap();
        workspace
            .save_artwork(&next, slot, next_png.get_ref(), None)
            .unwrap();
        assert_eq!(
            workspace
                .artwork_choice(&next, slot)
                .unwrap()
                .unwrap()
                .bytes()
                .unwrap(),
            *next_png.get_ref()
        );
        assert_eq!(fs::metadata(pinned).unwrap().len(), old_quota);
        assert!(
            workspace
                .read_choice(&workspace.choice_path(&previous, slot))
                .unwrap()
                == Some(saved)
        );
    }

    #[cfg(all(windows, feature = "desktop"))]
    #[test]
    fn preference_publication_limits_choices_to_the_exact_automatic_selection() {
        let root = tempfile::tempdir().unwrap();
        let workspace = Workspace {
            root: root.path().to_owned(),
        };
        let id = StoreProductId::new("epic", "namespace:item:Example").unwrap();
        let slot = ArtworkSlot::Portrait;
        let settings = Settings::default();
        workspace.save_artwork(&id, slot, &png(), None).unwrap();

        assert!(
            workspace
                .automatic_artwork_for_preferences(&settings, &id, slot)
                .unwrap()
                .is_none()
        );

        let choice_path = workspace.choice_path(&id, slot);
        let mut choice = workspace.read_choice(&choice_path).unwrap().unwrap();
        choice.automatic_preferences = Some(preferences_fingerprint(&settings, slot).unwrap());
        state::write_json(&choice_path, &choice).unwrap();
        let selection = workspace
            .automatic_artwork_for_preferences(&settings, &id, slot)
            .unwrap()
            .unwrap();
        assert!(selection.automatic);
        assert_eq!(
            selection.path,
            workspace.artwork_choice(&id, slot).unwrap().unwrap().path
        );

        let mut next = settings;
        next.artwork_preferences.slot_mut(slot).style = "alternate".into();
        assert!(
            workspace
                .automatic_artwork_for_preferences(&next, &id, slot)
                .unwrap()
                .is_none()
        );
    }
}
