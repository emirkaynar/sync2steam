//! Per-profile display names and their pending Steam updates.
use crate::{settings::Settings, state, workspace::Workspace};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, io::ErrorKind, path::PathBuf};
use sync2steam_core::StoreProductId;
#[cfg(any(test, all(feature = "desktop", any(windows, target_arch = "wasm32"))))]
use sync2steam_steam::ManagedShortcut;

const LIMIT: usize = 16 * 1024 * 1024;
const INVALID: &str = "Couldn’t read saved game titles. Check the selected profile.";

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct TitleSettings {
    names: BTreeMap<String, String>,
    pending: BTreeMap<String, Pending>,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Pending {
    app_id: u32,
    dispatcher: PathBuf,
    token_hash: String,
    original: String,
    desired: String,
    previous: Option<String>,
}
fn product_id(key: &str) -> Result<StoreProductId, String> {
    let (store, product) = key.split_once(':').ok_or(INVALID)?;
    StoreProductId::new(store, product).ok_or_else(|| INVALID.into())
}
fn validate(title: &str) -> Result<(), String> {
    if title.trim().is_empty()
        || title.chars().any(char::is_control)
        || title.contains(['\u{2028}', '\u{2029}'])
    {
        return Err("Enter a nonempty, single-line title.".into());
    }
    if title.len() > 1024 {
        return Err("Title exceeds 1,024 UTF-8 bytes.".into());
    }
    Ok(())
}
#[cfg(any(test, all(feature = "desktop", any(windows, target_arch = "wasm32"))))]
impl Pending {
    fn matches(&self, b: &ManagedShortcut) -> bool {
        self.app_id == b.app_id
            && self.dispatcher == b.dispatcher
            && self.token_hash == state::hash(b.token.as_bytes())
    }
}
impl TitleSettings {
    fn overrides(&self) -> Result<BTreeMap<StoreProductId, String>, String> {
        self.names
            .iter()
            .map(|(key, title)| Ok((product_id(key)?, title.clone())))
            .collect()
    }
}
#[cfg(any(test, all(feature = "desktop", any(windows, target_arch = "wasm32"))))]
impl TitleSettings {
    fn cleanup(&self, id: &StoreProductId, original: &str) -> Option<String> {
        if self.names.contains_key(id.as_str()) || self.pending.contains_key(id.as_str()) {
            return None;
        }
        let cleaned = crate::title::presentation(id, original);
        (cleaned != original && validate(&cleaned).is_ok()).then_some(cleaned)
    }

    fn edit(
        &mut self,
        id: &StoreProductId,
        source: &str,
        name: Option<String>,
        binding: Option<&ManagedShortcut>,
    ) -> Result<(), String> {
        let key = id.as_str();
        let previous = self.names.get(key).cloned();
        if let Some(title) = &name {
            validate(title)?;
        }
        let name = name.map(|v| v.trim().to_owned()).filter(|v| v != source);
        let desired = name.as_deref().unwrap_or(source);
        validate(desired)?;
        if let Some(b) = binding.filter(|b| b.title != desired) {
            let previous = self
                .pending
                .get(key)
                .filter(|p| p.matches(b) && p.original == b.title)
                .map_or(previous, |p| p.previous.clone());
            self.pending.insert(
                key.into(),
                Pending {
                    app_id: b.app_id,
                    dispatcher: b.dispatcher.clone(),
                    token_hash: state::hash(b.token.as_bytes()),
                    original: b.title.clone(),
                    desired: desired.into(),
                    previous,
                },
            );
        } else {
            self.pending.remove(key);
        }
        self.set_name(key, name);
        Ok(())
    }
    fn set_name(&mut self, key: &str, name: Option<String>) {
        if let Some(name) = name {
            self.names.insert(key.into(), name);
        } else {
            self.names.remove(key);
        }
    }
    fn undo(&mut self, id: &StoreProductId) {
        if let Some(p) = self.pending.remove(id.as_str()) {
            self.set_name(id.as_str(), p.previous);
        }
    }
}
impl Workspace {
    #[cfg(all(test, feature = "desktop", windows))]
    pub(crate) fn stage_test_rename(
        &self,
        settings: &Settings,
        profile: u32,
        binding: &ManagedShortcut,
        desired: &str,
    ) -> Result<(), String> {
        let saved = self.title_settings(settings, profile)?;
        let mut next = saved.clone();
        next.edit(
            &product_id(&binding.source_id)?,
            &binding.title,
            Some(desired.into()),
            Some(binding),
        )?;
        self.replace_titles(settings, profile, &saved, &next)
    }
    pub(super) fn title_settings(
        &self,
        settings: &Settings,
        profile: u32,
    ) -> Result<TitleSettings, String> {
        let path = self.profile_state_file(settings, profile, "titles.json")?;
        let bytes = match state::read_file(&path, LIMIT) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(TitleSettings::default()),
            Err(_) => return Err(INVALID.into()),
        };
        let titles: TitleSettings = serde_json::from_slice(&bytes).map_err(|_| INVALID)?;
        for (key, name) in &titles.names {
            product_id(key)?;
            validate(name)?;
        }
        for (key, p) in &titles.pending {
            product_id(key)?;
            validate(&p.desired)?;
            if let Some(previous) = &p.previous {
                validate(previous)?;
            }
            if titles.names.get(key).is_some_and(|v| v != &p.desired) {
                return Err(INVALID.into());
            }
        }
        Ok(titles)
    }
    pub(crate) fn title_overrides(
        &self,
        settings: &Settings,
        profile: u32,
    ) -> Result<BTreeMap<StoreProductId, String>, String> {
        self.title_settings(settings, profile)?.overrides()
    }
    #[cfg(any(test, all(feature = "desktop", any(windows, target_arch = "wasm32"))))]
    fn replace_titles(
        &self,
        settings: &Settings,
        profile: u32,
        expected: &TitleSettings,
        next: &TitleSettings,
    ) -> Result<(), String> {
        let path = self.profile_state_file(settings, profile, "titles.json")?;
        let lock = path.with_extension("lock");
        let err = "Couldn’t save game titles.";
        state::safe_path(&lock).map_err(|_| err)?;
        std::fs::create_dir_all(path.parent().ok_or(err)?).map_err(|_| err)?;
        state::safe_path(&lock).map_err(|_| err)?;
        let guard = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(lock)
            .map_err(|_| err)?;
        guard
            .try_lock()
            .map_err(|_| "Game titles are being edited. Try again.")?;
        if self.title_settings(settings, profile)? != *expected {
            return Err("Game titles changed. Refresh and try again.".into());
        }
        let bytes = serde_json::to_vec(next).map_err(|_| err)?;
        if bytes.len() > LIMIT {
            return Err("Saved game titles exceed the profile size limit.".into());
        }
        state::write_file(&path, &bytes).map_err(|_| err.into())
    }
    #[cfg(all(feature = "desktop", windows))]
    pub(crate) fn pending_title_renames_match<'a>(
        &self,
        settings: &Settings,
        profile: u32,
        renames: impl IntoIterator<Item = (&'a StoreProductId, &'a str, &'a str)>,
    ) -> Result<bool, String> {
        let saved = self.title_settings(settings, profile)?;
        Ok(renames.into_iter().all(|(id, old, desired)| {
            saved
                .pending
                .get(id.as_str())
                .is_some_and(|p| p.original == old && p.desired == desired)
        }))
    }

    #[cfg(all(feature = "desktop", windows))]
    pub(crate) fn title_cleanup_matches(
        &self,
        settings: &Settings,
        profile: u32,
        id: &StoreProductId,
        original: &str,
        desired: &str,
    ) -> Result<bool, String> {
        let saved = self.title_settings(settings, profile)?;
        Ok(saved.cleanup(id, original).as_deref() == Some(desired))
    }

    #[cfg(all(feature = "desktop", windows))]
    pub(crate) fn finish_title_renames(
        &self,
        settings: &Settings,
        profile: u32,
    ) -> Result<(), String> {
        let saved = self.title_settings(settings, profile)?;
        if saved.pending.is_empty() {
            return Ok(());
        }
        let managed = self.managed(settings, profile)?;
        let mut next = saved.clone();
        next.pending.retain(|key, p| {
            !managed
                .iter()
                .any(|b| b.source_id == *key && p.matches(b) && b.title == p.desired)
        });
        if saved != next {
            self.replace_titles(settings, profile, &saved, &next)?;
        }
        Ok(())
    }
}

#[cfg(all(feature = "desktop", any(windows, target_arch = "wasm32")))]
mod desktop {
    use super::*;
    use crate::{desktop::shell::Desktop, library::model::ShortcutIntent};
    use gpui_kit::Context;

    impl Desktop {
        pub(crate) fn restore_display_titles(&mut self) {
            let library = &mut self.library;
            let titles = &library.title_settings;
            library.display_titles = titles.overrides().expect("validated title keys");
            library
                .selected
                .retain(|_, intent| !matches!(intent, ShortcutIntent::Rename { .. }));
            if library.managed.is_some()
                && let Some(snapshot) = &self.snapshot
            {
                let dismissed = library
                    .destination
                    .as_ref()
                    .and_then(|target| library.dismissed_title_cleanups.get(target));
                let bindings = self
                    .managed
                    .iter()
                    .map(|b| (b.source_id.as_str(), b))
                    .collect::<BTreeMap<_, _>>();
                for product in &snapshot.products {
                    let id = &product.id;
                    let Some(b) = bindings.get(id.as_str()) else {
                        continue;
                    };
                    let saved = titles.names.get(id.as_str()).cloned();
                    let (desired, cleanup) = if let Some(p) = titles.pending.get(id.as_str()) {
                        let default = crate::title::presentation(id, &product.title);
                        let title_matches = saved.as_deref().map_or_else(
                            || p.desired == default || p.desired == product.title,
                            |saved| p.desired == saved,
                        );
                        if b.title != p.original || !p.matches(b) || !title_matches {
                            continue;
                        }
                        (p.desired.clone(), false)
                    } else if b.title_matches_ledger
                        && b.title == product.title
                        && !dismissed.is_some_and(|ids| ids.contains(id))
                        && let Some(desired) = titles.cleanup(id, &product.title)
                    {
                        (desired, true)
                    } else {
                        continue;
                    };
                    library
                        .selected
                        .entry(id.clone())
                        .or_insert_with(|| ShortcutIntent::Rename {
                            app_id: b.app_id,
                            token: b.token.clone(),
                            title: b.title.clone(),
                            dispatcher: b.dispatcher.clone(),
                            desired,
                            saved,
                            cleanup,
                        });
                }
            }
            if let Some(snapshot) = &self.snapshot {
                library.project(&snapshot.products);
            }
        }

        fn commit_titles(
            &mut self,
            next: TitleSettings,
            cx: &mut Context<Self>,
        ) -> Result<(), String> {
            if next == self.library.title_settings {
                return Ok(());
            }
            let profile = self
                .valid_account()
                .ok_or("Choose a Steam profile first.")?;
            if self.library.destination.as_ref()
                != Some(&(self.settings.steam_root.clone(), profile))
                || self.target_error.is_some()
            {
                return Err("Refresh the selected profile before renaming.".into());
            }
            if let Some(workspace) = self.workspace() {
                workspace.replace_titles(
                    &self.settings,
                    profile,
                    &self.library.title_settings,
                    &next,
                )?;
            } else if !crate::desktop::fixture_enabled() && !cfg!(target_arch = "wasm32") {
                return Err("Library storage is unavailable.".into());
            }
            self.library.title_settings = next;
            self.restore_display_titles();
            self.invalidate_preview();
            self.clear_footer_success(cx);
            cx.notify();
            Ok(())
        }

        pub(crate) fn save_display_title(
            &mut self,
            id: &StoreProductId,
            title: Option<String>,
            cx: &mut Context<Self>,
        ) -> Result<(), String> {
            if self.is_busy() || self.library.added_to_steam(id).is_none() {
                return Err("Refresh the library before renaming.".into());
            }
            let product = self
                .current_product()
                .filter(|p| p.id == *id)
                .ok_or("Select the game again.")?;
            if title.as_deref() == Some(self.library.display_title(product)) {
                return Ok(());
            }
            let mut next = self.library.title_settings.clone();
            let binding = self.managed.iter().find(|b| b.source_id == id.as_str());
            let source = crate::title::presentation(id, &product.title);
            next.edit(id, &source, title, binding)?;
            self.commit_titles(next, cx)
        }

        pub(crate) fn undo_display_titles<'a>(
            &mut self,
            ids: impl Iterator<Item = &'a StoreProductId>,
            cx: &mut Context<Self>,
        ) -> Result<(), String> {
            let mut next = self.library.title_settings.clone();
            let mut dismissed = Vec::new();
            for id in ids {
                match self.library.selected.get(id) {
                    Some(ShortcutIntent::Rename { cleanup: true, .. }) => {
                        dismissed.push(id.clone());
                    }
                    Some(ShortcutIntent::Rename { .. } | ShortcutIntent::Remove { .. }) => {
                        next.undo(id);
                    }
                    _ => {}
                }
            }
            self.commit_titles(next, cx)?;
            if !dismissed.is_empty()
                && let Some(target) = &self.library.destination
            {
                self.library
                    .dismissed_title_cleanups
                    .entry(target.clone())
                    .or_default()
                    .extend(dismissed);
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn cleanup_preserves_explicit_titles_and_pending_edits() {
        let id = StoreProductId::new("gog", "12345").unwrap();
        let original = "My Game™";
        let mut titles = TitleSettings::default();
        assert_eq!(titles.cleanup(&id, original).as_deref(), Some("My Game"));
        assert!(titles.cleanup(&id, "My Game").is_none());

        titles
            .edit(&id, "My Game", Some(original.into()), None)
            .unwrap();
        assert!(titles.cleanup(&id, original).is_none());

        let binding = ManagedShortcut {
            artwork: Default::default(),
            clean_artwork_digests: Default::default(),
            source_id: id.to_string(),
            title: original.into(),
            title_matches_ledger: true,
            app_id: 77,
            token: "fixture".into(),
            dispatcher: "test.exe".into(),
            status: sync2steam_steam::InstallStatus::Unknown,
            grayscale_portrait: false,
            has_owned_portrait: false,
        };
        titles.edit(&id, "My Game", None, Some(&binding)).unwrap();
        assert!(titles.names.is_empty());
        assert!(titles.cleanup(&id, original).is_none());
    }

    #[test]
    fn profile_titles_survive_restart_and_undo_and_reject_stale_writers() {
        let roots =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/fixture-tmp");
        fs::create_dir_all(&roots).unwrap();
        let dir = tempfile::tempdir_in(roots.canonicalize().unwrap()).unwrap();
        let steam_root = dir.path().join("Steam");
        for profile in [42, 43] {
            fs::create_dir_all(steam_root.join(format!("userdata/{profile}/config"))).unwrap();
        }
        fs::write(steam_root.join("steam.exe"), []).unwrap();
        let ws = Workspace {
            root: dir.path().join("State"),
        };
        let settings = Settings {
            steam_root: steam_root.clone(),
            ..Default::default()
        };
        let id = StoreProductId::new("epic", "test:fixture:copy").unwrap();
        let other = StoreProductId::new("gog", "12345").unwrap();
        let empty = TitleSettings::default();
        let mut next = empty.clone();
        for bad in [" ", "x\ny", "x\0y", &"é".repeat(513)] {
            assert!(next.edit(&id, "Source", Some(bad.into()), None).is_err());
            assert_eq!(next, empty);
        }
        next.edit(&id, "Source", Some("  Alias  ".into()), None)
            .unwrap();
        next.edit(&other, "Source", Some("Alternate".into()), None)
            .unwrap();
        assert!(next.pending.is_empty());
        let b = ManagedShortcut {
            artwork: Default::default(),
            clean_artwork_digests: Default::default(),
            source_id: id.to_string(),
            title: "Alias".into(),
            title_matches_ledger: true,
            app_id: 77,
            token: "fixture".into(),
            dispatcher: "test.exe".into(),
            status: sync2steam_steam::InstallStatus::Unknown,
            grayscale_portrait: false,
            has_owned_portrait: false,
        };
        next.edit(&id, "Source", Some("Second".into()), Some(&b))
            .unwrap();
        next.edit(&id, "Source", None, Some(&b)).unwrap();
        assert_eq!(next.pending[id.as_str()].desired, "Source");
        ws.replace_titles(&settings, 42, &empty, &next).unwrap();
        assert!(ws.replace_titles(&settings, 42, &empty, &empty).is_err());
        assert!(ws.title_overrides(&settings, 43).unwrap().is_empty());
        let mut loaded = ws.title_settings(&settings, 42).unwrap();
        assert_eq!(loaded, next);
        loaded.undo(&id);
        assert!(loaded.pending.is_empty());
        assert_eq!(loaded.names[id.as_str()], "Alias");
        assert_eq!(loaded.names[other.as_str()], "Alternate");
        assert!(!steam_root.join("userdata/42/config/shortcuts.vdf").exists());
    }
}
