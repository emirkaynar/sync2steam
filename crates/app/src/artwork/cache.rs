use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    time::SystemTime,
};

use sync2steam_core::{Product, StoreProductId};
use sync2steam_steam::ArtworkSlot;

use crate::{settings::Settings, state, workspace::Workspace};

use super::{
    SLOTS, preferences_fingerprint, slot_name,
    storage::{ContentPolicy, cache_name, valid_digest},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ArtworkCacheScope {
    All,
    NotAddedToSteam,
}

#[derive(Clone)]
pub(crate) struct ArtworkCachePlan {
    pub scope: ArtworkCacheScope,
    pub files: usize,
    pub bytes: u64,
    records: BTreeMap<PathBuf, CacheFile>,
    originals: BTreeMap<PathBuf, CacheFile>,
    steam_root: PathBuf,
}

#[derive(Clone, Eq, PartialEq)]
struct CacheFile {
    bytes: u64,
    modified: Option<SystemTime>,
}

#[derive(Default)]
pub(crate) struct ArtworkCacheCleared {
    pub files: usize,
    pub bytes: u64,
    pub failed: usize,
}

impl Workspace {
    pub(crate) fn plan_artwork_cache_clear(
        &self,
        settings: &Settings,
        scope: ArtworkCacheScope,
    ) -> Result<ArtworkCachePlan, String> {
        let _library = self.lock_artwork_cache("library-cache.lock")?;
        let _choices = self.lock_artwork()?;
        self.collect_cache_plan(settings, scope)
    }

    pub(crate) fn clear_artwork_cache(
        &self,
        settings: &Settings,
        reviewed: &ArtworkCachePlan,
    ) -> Result<ArtworkCacheCleared, String> {
        let _library = self.lock_artwork_cache("library-cache.lock")?;
        let _choices = self.lock_artwork()?;
        let current = self.collect_cache_plan(settings, reviewed.scope)?;
        if current.records != reviewed.records
            || current.originals != reviewed.originals
            || current.steam_root != reviewed.steam_root
        {
            return Err("The artwork cache changed. Review the clear action again.".into());
        }
        let mut result = ArtworkCacheCleared::default();
        for (path, file) in current.records {
            result.remove(path, file);
        }
        // A failed choice-record deletion can leave an original referenced.
        let Ok(referenced) = self.pinned_artwork() else {
            result.failed += current.originals.len();
            return Ok(result);
        };
        for (path, file) in current.originals {
            if referenced.contains(&path) {
                result.failed += 1;
            } else {
                result.remove(path, file);
            }
        }
        Ok(result)
    }

    pub(super) fn pinned_artwork(&self) -> Result<BTreeSet<PathBuf>, String> {
        let directory = self.root.join("artwork/choices");
        state::safe_path(&directory).map_err(|error| format!("Artwork choices: {error}"))?;
        let mut pinned = BTreeSet::new();
        let entries = match fs::read_dir(directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(pinned),
            Err(error) => return Err(format!("Artwork choices: {error}")),
        };
        for entry in entries {
            let entry = entry.map_err(|error| format!("Artwork choices: {error}"))?;
            if !entry.file_name().to_str().is_some_and(valid_digest) {
                continue;
            }
            state::safe_path(&entry.path()).map_err(|error| format!("Artwork choices: {error}"))?;
            for slot in SLOTS {
                if let Some(choice) =
                    self.read_choice(&entry.path().join(format!("{}.json", slot_name(slot))))?
                {
                    pinned.insert(self.root.join("artwork/cache").join(cache_name(&choice)));
                }
            }
        }
        Ok(pinned)
    }

    fn collect_cache_plan(
        &self,
        settings: &Settings,
        scope: ArtworkCacheScope,
    ) -> Result<ArtworkCachePlan, String> {
        let (protected, steam_root) = match scope {
            ArtworkCacheScope::All => (BTreeSet::new(), PathBuf::new()),
            ArtworkCacheScope::NotAddedToSteam => (
                self.managed_artwork_keys(settings)?,
                settings.steam_root.clone(),
            ),
        };
        let mut plan = self.collect_cache_files(scope, &protected)?;
        plan.steam_root = steam_root;
        Ok(plan)
    }

    fn managed_artwork_keys(&self, settings: &Settings) -> Result<BTreeSet<String>, String> {
        let profiles = self.profiles(settings).map_err(|error| {
            format!("Could not verify Steam profiles for selective cache clearing. {error}")
        })?;
        let userdata = settings.steam_root.join("userdata");
        state::safe_path(&userdata)
            .map_err(|error| format!("Check Steam profile folders: {error}"))?;
        for entry in fs::read_dir(userdata)
            .map_err(|error| format!("Check Steam profile folders: {error}"))?
        {
            let entry = entry.map_err(|error| format!("Check Steam profile folders: {error}"))?;
            if let Some(account) = entry
                .file_name()
                .to_str()
                .and_then(|name| name.parse::<u32>().ok())
                && account != 0
                && (entry.file_name() != account.to_string().as_str()
                    || !profiles.iter().any(|profile| profile.id == account))
            {
                return Err(
                    "A Steam profile folder could not be verified. No artwork was cleared.".into(),
                );
            }
        }
        let mut protected = BTreeSet::new();
        for profile in profiles {
            if self.pending_recovery(settings, profile.id)? {
                return Err("Finish Steam recovery before clearing unadded games’ artwork.".into());
            }
            let managed = self.managed(settings, profile.id).map_err(|error| {
                format!("Could not verify all Steam profiles for selective cache clearing. {error}")
            })?;
            protected.extend(
                managed
                    .into_iter()
                    .map(|item| state::hash(item.source_id.as_bytes())),
            );
        }
        Ok(protected)
    }

    fn collect_cache_files(
        &self,
        scope: ArtworkCacheScope,
        protected: &BTreeSet<String>,
    ) -> Result<ArtworkCachePlan, String> {
        let artwork = self.root.join("artwork");
        let mut records = BTreeMap::new();
        for (key, path) in product_directories(&artwork.join("library"))? {
            if protected.contains(&key) {
                continue;
            }
            for slot in SLOTS {
                let name = slot_name(slot);
                add_file(&mut records, path.join(format!("{name}.json")))?;
                add_file(&mut records, path.join(format!("{name}.png")))?;
            }
        }

        let mut disposable = BTreeSet::new();
        let mut retained = BTreeSet::new();
        for (key, path) in product_directories(&artwork.join("choices"))? {
            for slot in SLOTS {
                let path = path.join(format!("{}.json", slot_name(slot)));
                if let Some(choice) = self.read_choice(&path)? {
                    let original = artwork.join("cache").join(cache_name(&choice));
                    if choice.automatic_preferences.is_some() && !protected.contains(&key) {
                        add_file(&mut records, path)?;
                        disposable.insert(original);
                    } else {
                        retained.insert(original);
                    }
                }
            }
        }

        let mut originals = BTreeMap::new();
        for original in disposable.difference(&retained) {
            add_file(&mut originals, original.clone())?;
        }
        Ok(ArtworkCachePlan {
            scope,
            files: records.len() + originals.len(),
            bytes: records
                .values()
                .chain(originals.values())
                .map(|file| file.bytes)
                .sum(),
            records,
            originals,
            steam_root: PathBuf::new(),
        })
    }

    pub(crate) fn downloaded_artwork_targets(
        &self,
        products: &[Product],
        slots: &[ArtworkSlot],
    ) -> Result<Vec<(StoreProductId, ArtworkSlot)>, String> {
        let mut targets = Vec::new();
        for product in products {
            for &slot in slots {
                if let Some(choice) = self.artwork_choice(&product.id, slot)? {
                    if !choice.automatic {
                        continue;
                    }
                    if state::safe_path(&choice.path).is_ok() && choice.path.is_file() {
                        targets.push((product.id.clone(), slot));
                        continue;
                    }
                }
                if self.has_library_thumbnail(&product.id, slot) {
                    targets.push((product.id.clone(), slot));
                }
            }
        }
        Ok(targets)
    }

    /// Migrate existing records whose policy is known from their exact legacy fingerprint.
    pub(crate) fn remember_artwork_content_policy(
        &self,
        settings: &Settings,
    ) -> Result<(), String> {
        let _library = self.lock_artwork_cache("library-cache.lock")?;
        let _choices = self.lock_artwork()?;
        let artwork = self.root.join("artwork");
        let policy = ContentPolicy::from_settings(settings);
        let fingerprints = SLOTS
            .map(|slot| {
                preferences_fingerprint(settings, slot).map(|fingerprint| (slot, fingerprint))
            })
            .into_iter()
            .collect::<Result<Vec<_>, _>>()?;
        self.remember_thumbnail_content_policy(&artwork.join("library"), &fingerprints, policy)?;
        for (_, directory) in product_directories(&artwork.join("choices"))? {
            for (slot, fingerprint) in &fingerprints {
                let path = directory.join(format!("{}.json", slot_name(*slot)));
                if let Some(mut choice) = self.read_choice(&path)?
                    && choice.automatic_content.is_none()
                    && choice.automatic_preferences.as_ref() == Some(fingerprint)
                {
                    choice.automatic_content = Some(policy);
                    state::write_json(&path, &choice)
                        .map_err(|error| format!("Save cached artwork policy: {error}"))?;
                }
            }
        }
        Ok(())
    }
}

impl ArtworkCacheCleared {
    fn remove(&mut self, path: PathBuf, file: CacheFile) {
        let remove_if_unchanged = || {
            state::safe_path(&path)?;
            let metadata = fs::symlink_metadata(&path)?;
            if !metadata.is_file()
                || metadata.len() != file.bytes
                || metadata.modified().ok() != file.modified
            {
                return Err(std::io::Error::other("artwork cache file changed"));
            }
            fs::remove_file(path)
        };
        match remove_if_unchanged() {
            Ok(()) => {
                self.files += 1;
                self.bytes += file.bytes;
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(_) => self.failed += 1,
        }
    }
}

pub(super) fn product_directories(parent: &Path) -> Result<Vec<(String, PathBuf)>, String> {
    state::safe_path(parent).map_err(|error| format!("Artwork cache directory: {error}"))?;
    let entries = match fs::read_dir(parent) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(format!("Read artwork cache directory: {error}")),
    };
    let mut products = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| format!("Read artwork cache directory: {error}"))?;
        let Some(key) = entry
            .file_name()
            .into_string()
            .ok()
            .filter(|key| valid_digest(key))
        else {
            continue;
        };
        let path = entry.path();
        state::safe_path(&path).map_err(|error| format!("Artwork cache directory: {error}"))?;
        if path.is_dir() {
            products.push((key, path));
        }
    }
    Ok(products)
}

fn add_file(files: &mut BTreeMap<PathBuf, CacheFile>, path: PathBuf) -> Result<(), String> {
    state::safe_path(&path).map_err(|error| format!("Artwork cache file: {error}"))?;
    match fs::symlink_metadata(&path) {
        Ok(metadata) if metadata.is_file() => {
            files.insert(
                path,
                CacheFile {
                    bytes: metadata.len(),
                    modified: metadata.modified().ok(),
                },
            );
        }
        Ok(_) => return Err("The artwork cache contains an unexpected file type.".into()),
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(format!("Inspect artwork cache file: {error}")),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use image::{ImageFormat, Rgb, RgbImage};

    use super::*;

    fn png(color: [u8; 3]) -> Vec<u8> {
        let mut bytes = Cursor::new(Vec::new());
        RgbImage::from_pixel(3, 4, Rgb(color))
            .write_to(&mut bytes, ImageFormat::Png)
            .unwrap();
        bytes.into_inner()
    }

    #[test]
    fn clear_keeps_manual_shared_originals_and_rejects_a_stale_estimate() {
        let root = tempfile::tempdir().unwrap();
        let workspace = Workspace {
            root: root.path().to_owned(),
        };
        let slot = ArtworkSlot::Portrait;
        let manual = StoreProductId::new("epic", "namespace:item:Manual").unwrap();
        let automatic = StoreProductId::new("epic", "namespace:item:Automatic").unwrap();
        let exclusive = StoreProductId::new("epic", "namespace:item:Exclusive").unwrap();
        workspace
            .save_artwork(&manual, slot, &png([20, 30, 40]), None)
            .unwrap();
        workspace
            .save_artwork(&exclusive, slot, &png([40, 50, 60]), Some((23, 24)))
            .unwrap();
        let mut shared = workspace
            .read_choice(&workspace.choice_path(&manual, slot))
            .unwrap()
            .unwrap();
        shared.automatic_preferences = Some("automatic".into());
        state::write_json(&workspace.choice_path(&automatic, slot), &shared).unwrap();
        let settings = Settings::default();
        let estimate = workspace
            .plan_artwork_cache_clear(&settings, ArtworkCacheScope::All)
            .unwrap();
        assert_eq!(estimate.files, 1);
        let exclusive_path = workspace.choice_path(&exclusive, slot);
        let mut choice = workspace.read_choice(&exclusive_path).unwrap().unwrap();
        choice.automatic_preferences = Some("automatic".into());
        state::write_json(&exclusive_path, &choice).unwrap();
        assert!(workspace.clear_artwork_cache(&settings, &estimate).is_err());
        let match_path = workspace
            .root
            .join("artwork/library")
            .join(state::hash(automatic.as_str().as_bytes()))
            .join("match.json");
        state::write_file(&match_path, b"{}").unwrap();
        let estimate = workspace
            .plan_artwork_cache_clear(&settings, ArtworkCacheScope::All)
            .unwrap();
        let result = workspace.clear_artwork_cache(&settings, &estimate).unwrap();
        assert_eq!(result.files, 3);
        assert_eq!(result.bytes, estimate.bytes);
        assert_eq!(result.failed, 0);
        assert!(
            workspace
                .artwork_choice(&manual, slot)
                .unwrap()
                .unwrap()
                .path
                .is_file()
        );
        assert!(
            workspace
                .artwork_choice(&automatic, slot)
                .unwrap()
                .is_none()
        );
        assert!(
            !workspace
                .root
                .join("artwork/cache")
                .join(cache_name(&choice))
                .exists()
        );
        assert!(match_path.is_file());
    }

    #[test]
    fn selective_clear_leaves_protected_products_and_requires_verified_steam() {
        let root = tempfile::tempdir().unwrap();
        let workspace = Workspace {
            root: root.path().to_owned(),
        };
        let artwork = workspace.root.join("artwork/library");
        let protected = state::hash(b"protected");
        let candidate = state::hash(b"candidate");
        for directory in [&protected, &candidate] {
            state::write_file(
                &artwork.join(directory).join("portrait.png"),
                &png([1, 2, 3]),
            )
            .unwrap();
        }
        let plan = workspace
            .collect_cache_files(
                ArtworkCacheScope::NotAddedToSteam,
                &BTreeSet::from([protected.clone()]),
            )
            .unwrap();
        assert_eq!(plan.files, 1);
        assert!(
            plan.records
                .contains_key(&artwork.join(candidate).join("portrait.png"))
        );
        assert!(
            workspace
                .plan_artwork_cache_clear(&Settings::default(), ArtworkCacheScope::NotAddedToSteam)
                .is_err()
        );
        assert!(artwork.join(protected).join("portrait.png").is_file());
    }
}
