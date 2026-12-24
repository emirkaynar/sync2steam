use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use sync2steam_core::StoreProductId;

use crate::{state, workspace::Workspace};

#[derive(Clone, Copy, Default, Deserialize, Eq, PartialEq, Serialize)]
pub(super) struct ArtworkGate {
    generation: u64,
    pub paused: bool,
}

impl Workspace {
    fn artwork_gate_path(&self, id: &StoreProductId) -> PathBuf {
        self.root
            .join("artwork/choices")
            .join(state::hash(id.as_str().as_bytes()))
            .join("automatic-refill.json")
    }

    pub(super) fn game_artwork_gate(&self, id: &StoreProductId) -> Result<ArtworkGate, String> {
        state::read_json(&self.artwork_gate_path(id))
            .map(Option::unwrap_or_default)
            .map_err(|error| format!("Read automatic artwork setting: {error}"))
    }

    // Callers hold the choice writer lock.
    pub(super) fn set_game_artwork_pause(
        &self,
        id: &StoreProductId,
        paused: bool,
    ) -> Result<(), String> {
        let mut gate = self.game_artwork_gate(id)?;
        gate.generation = gate.generation.wrapping_add(1);
        gate.paused = paused;
        state::write_json(&self.artwork_gate_path(id), &gate)
            .map_err(|error| format!("Save automatic artwork setting: {error}"))
    }

    pub(super) fn resume_game_artwork(&self, id: &StoreProductId) -> Result<(), String> {
        if self.game_artwork_gate(id)?.paused {
            self.set_game_artwork_pause(id, false)?;
        }
        Ok(())
    }
}

#[cfg(all(windows, feature = "desktop"))]
mod operations {
    use std::{collections::BTreeSet, fs, io::ErrorKind, path::Path};

    use super::*;
    use crate::artwork::{SLOTS, slot_name, storage::cache_name, storage::valid_digest};

    #[derive(Default)]
    pub(crate) struct GameCacheCleared {
        pub files: usize,
        pub failures: usize,
    }

    impl GameCacheCleared {
        fn remove(&mut self, path: &Path) {
            let result = state::safe_path(path).and_then(|()| fs::remove_file(path));
            match result {
                Ok(()) => self.files += 1,
                Err(error) if error.kind() == ErrorKind::NotFound => {}
                Err(_) => self.failures += 1,
            }
        }
    }

    impl Workspace {
        pub(crate) fn delete_game_cached_artwork(
            &self,
            id: &StoreProductId,
        ) -> Result<GameCacheCleared, String> {
            let _library = self.lock_artwork_cache("library-cache.lock")?;
            let _choices = self.lock_artwork()?;
            let artwork = self.root.join("artwork");
            let library = artwork
                .join("library")
                .join(state::hash(id.as_str().as_bytes()));
            let mut records = Vec::new();
            let mut originals = BTreeSet::new();
            for slot in SLOTS {
                let path = self.choice_path(id, slot);
                if let Some(choice) = self.read_choice(&path)?
                    && choice.automatic_preferences.is_some()
                {
                    originals.insert(artwork.join("cache").join(cache_name(&choice)));
                    records.push(path);
                }
                records.push(library.join(format!("{}.json", slot_name(slot))));
                records.push(library.join(format!("{}.png", slot_name(slot))));
            }

            let mut pending = self.pending_artwork_inputs()?;
            pending.extend(self.protected_cache_originals()?);
            self.set_game_artwork_pause(id, true)?;
            let mut result = GameCacheCleared::default();
            for path in records {
                result.remove(&path);
            }
            match self.pinned_artwork() {
                Ok(pinned) => {
                    for path in originals.difference(&pinned) {
                        if !pending.contains(path) {
                            result.remove(path);
                        }
                    }
                }
                Err(_) => result.failures += originals.len(),
            }
            Ok(result)
        }

        fn pending_artwork_inputs(&self) -> Result<BTreeSet<PathBuf>, String> {
            use std::collections::BTreeMap;

            let roots = self.root.join("library-profiles");
            let mut pending = BTreeSet::new();
            let read = |path: &Path| -> Result<Vec<fs::DirEntry>, String> {
                state::safe_path(path).map_err(|error| error.to_string())?;
                match fs::read_dir(path) {
                    Ok(entries) => entries.collect::<Result<_, _>>().map_err(|e| e.to_string()),
                    Err(error) if error.kind() == ErrorKind::NotFound => Ok(Vec::new()),
                    Err(error) => Err(error.to_string()),
                }
            };
            for root in read(&roots)? {
                if !root.file_name().to_str().is_some_and(valid_digest) {
                    continue;
                }
                for profile in read(&root.path())? {
                    if !profile
                        .file_name()
                        .to_str()
                        .is_some_and(|name| name.parse::<u32>().is_ok())
                    {
                        continue;
                    }
                    let path = profile.path().join("pending-icons.json");
                    if let Some(icons) = state::read_json::<BTreeMap<String, PathBuf>>(&path)
                        .map_err(|error| format!("Read pending Steam artwork: {error}"))?
                    {
                        pending.extend(icons.into_values());
                    }
                }
            }
            Ok(pending)
        }
    }
}

#[cfg(all(test, windows, feature = "desktop"))]
mod tests {
    use super::*;
    use crate::artwork::{provider::tests::png, storage::cache_name};
    use sync2steam_steam::ArtworkSlot;

    #[test]
    fn delete_pauses_refill_across_reopen_and_retains_pins_shared_and_pending_files() {
        let root = tempfile::tempdir().unwrap();
        let workspace = Workspace {
            root: root.path().to_owned(),
        };
        let game = StoreProductId::new("epic", "fixture:game").unwrap();
        let other = StoreProductId::new("epic", "fixture:other").unwrap();
        let slot = ArtworkSlot::Portrait;
        let image = png();
        workspace.save_artwork(&game, slot, &image, None).unwrap();
        workspace.save_artwork(&other, slot, &image, None).unwrap();
        workspace
            .save_artwork(&game, ArtworkSlot::Hero, &image, None)
            .unwrap();
        let path = workspace.choice_path(&game, slot);
        let mut automatic = workspace.read_choice(&path).unwrap().unwrap();
        automatic.automatic_preferences = Some("fixture".into());
        state::write_json(&path, &automatic).unwrap();

        let mut pending_choice = automatic.clone();
        pending_choice.digest = "b".repeat(64);
        let pending = workspace
            .root
            .join("artwork/cache")
            .join(cache_name(&pending_choice));
        state::write_file(&pending, &image).unwrap();
        state::write_json(
            &workspace.choice_path(&game, ArtworkSlot::Icon),
            &pending_choice,
        )
        .unwrap();
        let profile = workspace
            .root
            .join("library-profiles")
            .join("a".repeat(64))
            .join("10");
        state::write_json(
            &profile.join("pending-icons.json"),
            &std::collections::BTreeMap::from([(game.as_str(), &pending)]),
        )
        .unwrap();

        let derived = workspace
            .root
            .join("artwork/library")
            .join(state::hash(game.as_str().as_bytes()))
            .join("portrait.png");
        state::write_file(&derived, &image).unwrap();
        let result = workspace.delete_game_cached_artwork(&game).unwrap();
        assert_eq!(result.failures, 0);
        assert_eq!(result.files, 3);
        assert!(!derived.exists());
        assert!(pending.exists());
        assert!(workspace.artwork_choice(&game, slot).unwrap().is_none());
        assert!(
            workspace
                .artwork_choice(&game, ArtworkSlot::Hero)
                .unwrap()
                .unwrap()
                .path
                .exists()
        );
        assert!(
            workspace
                .artwork_choice(&other, slot)
                .unwrap()
                .unwrap()
                .path
                .exists()
        );
        let reopened = Workspace {
            root: root.path().to_owned(),
        };
        assert!(reopened.game_artwork_gate(&game).unwrap().paused);
        assert!(!reopened.game_artwork_gate(&other).unwrap().paused);
        reopened.save_artwork(&game, slot, &image, None).unwrap();
        assert!(!reopened.game_artwork_gate(&game).unwrap().paused);
    }
}
