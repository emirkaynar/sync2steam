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

#[path = "cache_references.rs"]
mod cache_references;

use cache_references::References;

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
    pub protected_bytes: u64,
    protected: BTreeMap<PathBuf, CacheFile>,
    references: References,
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
            || current.protected != reviewed.protected
            || current.references != reviewed.references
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

    pub(super) fn protected_cache_originals(&self) -> Result<BTreeSet<PathBuf>, String> {
        Ok(References::load(self)?.originals)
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
        let mut references = References::load(self)?;
        if scope == ArtworkCacheScope::NotAddedToSteam {
            references
                .managed
                .extend(self.managed_artwork_keys(settings)?);
        }
        let mut plan = self.collect_cache_files(scope, references)?;
        plan.steam_root.clone_from(&settings.steam_root);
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
        references: References,
    ) -> Result<ArtworkCachePlan, String> {
        let artwork = self.root.join("artwork");
        let mut records = BTreeMap::new();
        for (key, path) in product_directories(&artwork.join("library"))? {
            if scope == ArtworkCacheScope::NotAddedToSteam && references.managed.contains(&key) {
                continue;
            }
            for slot in SLOTS {
                let name = slot_name(slot);
                add_file(&mut records, path.join(format!("{name}.json")))?;
                add_file(&mut records, path.join(format!("{name}.png")))?;
            }
        }

        let mut protected = BTreeMap::new();
        let mut retained = references.originals.clone();
        for (key, path) in product_directories(&artwork.join("choices"))? {
            for slot in SLOTS {
                let path = path.join(format!("{}.json", slot_name(slot)));
                if let Some(choice) = self.read_choice(&path)? {
                    let original = artwork.join("cache").join(cache_name(&choice));
                    if choice.automatic_preferences.is_some() && !references.managed.contains(&key)
                    {
                        add_file(&mut records, path)?;
                    } else {
                        add_file(&mut protected, path)?;
                        retained.insert(original);
                    }
                }
            }
        }

        let mut originals = BTreeMap::new();
        for original in &retained {
            add_file(&mut protected, original.clone())?;
        }
        for original in cache_originals(&artwork.join("cache"))?.difference(&retained) {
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
            protected_bytes: protected.values().map(|file| file.bytes).sum(),
            protected,
            references,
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

fn cache_originals(directory: &Path) -> Result<BTreeSet<PathBuf>, String> {
    state::safe_path(directory).map_err(|error| format!("Artwork cache directory: {error}"))?;
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(BTreeSet::new()),
        Err(error) => return Err(format!("Read artwork cache: {error}")),
    };
    let mut originals = BTreeSet::new();
    for entry in entries {
        let entry = entry.map_err(|error| format!("Read artwork cache: {error}"))?;
        if entry
            .file_name()
            .to_str()
            .and_then(|name| name.split_once('.'))
            .is_some_and(|(digest, extension)| {
                valid_digest(digest) && matches!(extension, "png" | "jpg")
            })
        {
            originals.insert(entry.path());
        }
    }
    Ok(originals)
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use image::{ImageFormat, Rgb, RgbImage};
    #[cfg(windows)]
    use sync2steam_steam::{
        Artwork, ChangeRequest, DesiredShortcut, InstallStatus, ManagedProfile,
    };

    use super::*;

    fn png(color: [u8; 3]) -> Vec<u8> {
        let mut bytes = Cursor::new(Vec::new());
        RgbImage::from_pixel(3, 4, Rgb(color))
            .write_to(&mut bytes, ImageFormat::Png)
            .unwrap();
        bytes.into_inner()
    }

    #[cfg(windows)]
    fn steam_fixture(workspace: &Workspace, root: &Path, account: u32) -> ManagedProfile {
        fs::create_dir_all(root.join(format!("userdata/{account}/config"))).unwrap();
        fs::write(root.join("steam.exe"), []).unwrap();
        workspace.planner_at(root, account).unwrap()
    }

    #[cfg(windows)]
    fn save_automatic(
        workspace: &Workspace,
        id: &StoreProductId,
        bytes: &[u8],
    ) -> (PathBuf, PathBuf) {
        let slot = ArtworkSlot::Portrait;
        workspace.save_artwork(id, slot, bytes, None).unwrap();
        let record = workspace.choice_path(id, slot);
        let mut choice = workspace.read_choice(&record).unwrap().unwrap();
        choice.automatic_preferences = Some("fixture".into());
        state::write_json(&record, &choice).unwrap();
        let original = workspace
            .root
            .join("artwork/cache")
            .join(cache_name(&choice));
        (record, original)
    }

    #[cfg(windows)]
    fn commit_fixture(profile: &ManagedProfile, request: ChangeRequest) {
        let plan = profile.preview(&[request]).unwrap();
        profile
            .apply_fixture_with_check(&plan, &BTreeMap::new(), &|| Ok(()), || Ok(()))
            .unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn both_scopes_keep_inactive_root_choices_and_published_and_rollback_originals() {
        let fixture_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target");
        fs::create_dir_all(&fixture_root).unwrap();
        let fixture = tempfile::tempdir_in(fixture_root.canonicalize().unwrap()).unwrap();
        let workspace = Workspace {
            root: fixture.path().join("state"),
        };
        let active_root = fixture.path().join("active");
        steam_fixture(&workspace, &active_root, 101);
        let inactive_root = fixture.path().join("inactive");
        let profile = steam_fixture(&workspace, &inactive_root, 102);
        let dispatcher = fixture.path().join("dispatcher.exe");
        fs::write(&dispatcher, []).unwrap();
        let id = StoreProductId::new("epic", "namespace:item:Owned").unwrap();
        let published = png([10, 20, 30]);
        let (_, published_path) = save_automatic(&workspace, &id, &published);
        commit_fixture(
            &profile,
            ChangeRequest::Upsert(DesiredShortcut {
                source_id: id.as_str().into(),
                title: "Fixture game".into(),
                dispatcher,
                token: "abcd_0123456789abcd".into(),
                status: InstallStatus::Installed,
                retain_portrait_mode: false,
                artwork: vec![
                    Artwork::from_cached_bytes(
                        ArtworkSlot::Portrait,
                        published,
                        Default::default(),
                    )
                    .unwrap(),
                ],
            }),
        );
        let selected = png([30, 40, 50]);
        let (record, selected_path) = save_automatic(&workspace, &id, &selected);
        let other = StoreProductId::new("epic", "namespace:item:Unmanaged").unwrap();
        let (shared_record, shared_path) = save_automatic(&workspace, &other, &selected);
        assert_eq!(shared_path, selected_path);
        let settings = Settings {
            steam_root: active_root,
            steam_profile: Some(101),
            ..Settings::default()
        };
        let protected_bytes: u64 = [&record, &selected_path, &published_path]
            .into_iter()
            .map(|path| fs::metadata(path).unwrap().len())
            .sum();
        let pending = fs::read_dir(workspace.root.join("steam"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path()
            .join("active.json");
        fs::write(&pending, b"interrupted fixture").unwrap();
        for scope in [ArtworkCacheScope::All, ArtworkCacheScope::NotAddedToSteam] {
            assert!(
                workspace
                    .plan_artwork_cache_clear(&settings, scope)
                    .is_err()
            );
        }
        fs::remove_file(pending).unwrap();
        for scope in [ArtworkCacheScope::All, ArtworkCacheScope::NotAddedToSteam] {
            let plan = workspace
                .plan_artwork_cache_clear(&settings, scope)
                .unwrap();
            assert_eq!(plan.protected_bytes, protected_bytes);
            assert_eq!(plan.files, 1);
            assert_eq!(plan.bytes, fs::metadata(&shared_record).unwrap().len());
        }

        let reviewed = workspace
            .plan_artwork_cache_clear(&settings, ArtworkCacheScope::All)
            .unwrap();
        commit_fixture(
            &profile,
            ChangeRequest::Remove {
                source_id: id.as_str().into(),
            },
        );
        assert!(workspace.clear_artwork_cache(&settings, &reviewed).is_err());
        let plan = workspace
            .plan_artwork_cache_clear(&settings, ArtworkCacheScope::All)
            .unwrap();
        assert_eq!(
            plan.protected_bytes,
            fs::metadata(&published_path).unwrap().len()
        );
        let cleared = workspace.clear_artwork_cache(&settings, &plan).unwrap();
        assert_eq!(cleared.bytes, plan.bytes);
        assert_eq!(cleared.files, 3);
        assert_eq!(cleared.failed, 0);
        assert!(published_path.is_file());
        assert!(!selected_path.exists());
        assert!(!record.exists());
        fs::remove_file(inactive_root.join("steam.exe")).unwrap();
        for scope in [ArtworkCacheScope::All, ArtworkCacheScope::NotAddedToSteam] {
            assert!(
                workspace
                    .plan_artwork_cache_clear(&settings, scope)
                    .is_err()
            );
        }
        assert!(published_path.is_file());
    }

    #[test]
    fn both_scopes_refuse_cleanup_while_publication_holds_the_cache_lock() {
        let fixture = tempfile::tempdir().unwrap();
        let workspace = Workspace {
            root: fixture.path().to_owned(),
        };
        let settings = Settings::default();
        let reviewed = workspace
            .plan_artwork_cache_clear(&settings, ArtworkCacheScope::All)
            .unwrap();
        let lock = workspace.lock_artwork().unwrap();
        assert!(workspace.clear_artwork_cache(&settings, &reviewed).is_err());
        assert!(
            workspace
                .plan_artwork_cache_clear(&settings, ArtworkCacheScope::NotAddedToSteam)
                .is_err()
        );
        drop(lock);
        workspace.clear_artwork_cache(&settings, &reviewed).unwrap();
    }

    #[test]
    fn clear_reclaims_an_original_without_remaining_records() {
        let root = tempfile::tempdir().unwrap();
        let workspace = Workspace {
            root: root.path().to_owned(),
        };
        let id = StoreProductId::new("epic", "namespace:item:Unreferenced").unwrap();
        let bytes = png([20, 30, 40]);
        workspace
            .save_artwork(&id, ArtworkSlot::Portrait, &bytes, None)
            .unwrap();
        let original = workspace
            .artwork_choice(&id, ArtworkSlot::Portrait)
            .unwrap()
            .unwrap()
            .path;
        fs::remove_file(workspace.choice_path(&id, ArtworkSlot::Portrait)).unwrap();
        let settings = Settings::default();
        let plan = workspace
            .plan_artwork_cache_clear(&settings, ArtworkCacheScope::All)
            .unwrap();
        assert_eq!(plan.files, 1);
        assert_eq!(plan.protected_bytes, 0);
        assert_eq!(plan.bytes, bytes.len() as u64);
        let cleared = workspace.clear_artwork_cache(&settings, &plan).unwrap();
        assert_eq!(cleared.bytes, plan.bytes);
        assert!(!original.exists());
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
                References {
                    managed: BTreeSet::from([protected.clone()]),
                    ..References::default()
                },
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
