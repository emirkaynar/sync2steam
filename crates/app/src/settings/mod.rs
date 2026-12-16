//! Persisted user preferences and the desktop settings dialog.
use crate::{artwork, platform, state, workspace::Workspace};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
#[cfg(any(
    all(windows, feature = "desktop"),
    all(target_arch = "wasm32", feature = "web-preview")
))]
mod artwork_key;
#[cfg(any(
    all(windows, feature = "desktop"),
    all(target_arch = "wasm32", feature = "web-preview")
))]
pub(crate) mod artwork_panel;
#[cfg(any(
    all(windows, feature = "desktop"),
    all(target_arch = "wasm32", feature = "web-preview")
))]
pub(crate) mod collections_panel;
#[cfg(any(
    all(windows, feature = "desktop"),
    all(target_arch = "wasm32", feature = "web-preview")
))]
pub(crate) mod dialog;

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub enum Appearance {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct Settings {
    pub epic_manifests: PathBuf,
    pub steam_root: PathBuf,
    pub steam_profile: Option<u32>,
    pub offline_artwork: bool,
    pub appearance: Appearance,
    pub show_grid_titles: bool,
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub store_badge_colors: std::collections::BTreeMap<String, u32>,
    pub reduce_motion: bool,
    pub automatic_artwork: bool,
    pub grayscale_uninstalled_steam: bool,
    pub artwork_preferences: artwork::ArtworkPreferences,
    pub artwork_batch_size: usize,
    pub artwork_download_concurrency: usize,
    pub ask_before_steam_restart: bool,
    pub close_epic_after_game: bool,
    pub close_galaxy_after_game: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            epic_manifests: PathBuf::new(),
            steam_root: PathBuf::new(),
            steam_profile: None,
            offline_artwork: false,
            appearance: Appearance::System,
            show_grid_titles: true,
            store_badge_colors: Default::default(),
            reduce_motion: false,
            automatic_artwork: true,
            grayscale_uninstalled_steam: false,
            artwork_preferences: artwork::ArtworkPreferences::default(),
            artwork_batch_size: 10,
            artwork_download_concurrency: 3,
            ask_before_steam_restart: true,
            close_epic_after_game: false,
            close_galaxy_after_game: false,
        }
    }
}

impl Settings {
    fn discover() -> Self {
        Self {
            epic_manifests: Self::default_epic_manifests(),
            steam_root: platform::steam_root()
                .or_else(|| {
                    std::env::var_os("ProgramFiles(x86)")
                        .map(|directory| PathBuf::from(directory).join("Steam"))
                })
                .unwrap_or_default(),
            ..Self::default()
        }
    }

    pub(crate) fn default_epic_manifests() -> PathBuf {
        std::env::var_os("ProgramData").map_or_else(PathBuf::new, |directory| {
            PathBuf::from(directory).join("Epic/EpicGamesLauncher/Data/Manifests")
        })
    }
}

impl Workspace {
    pub fn settings(&self) -> Result<Settings, String> {
        self.saved_settings()
            .map(|settings| settings.unwrap_or_else(Settings::discover))
    }

    pub fn configure_paths(
        &self,
        epic_manifests: PathBuf,
        steam_root: PathBuf,
    ) -> Result<(), String> {
        let settings = Settings {
            epic_manifests,
            steam_root,
            steam_profile: None,
            ..self.saved_settings()?.unwrap_or_default()
        };
        self.save_settings(&settings)
    }

    pub(crate) fn saved_settings(&self) -> Result<Option<Settings>, String> {
        state::read_json(&self.root.join("settings.json"))
            .map_err(|error| format!("Read settings: {error}"))
    }

    pub fn save_settings(&self, settings: &Settings) -> Result<(), String> {
        self.log_operation("Save settings", || self.write_settings(settings))
    }

    fn write_settings(&self, settings: &Settings) -> Result<(), String> {
        for (label, path) in [
            ("Epic manifest directory", &settings.epic_manifests),
            ("Steam root", &settings.steam_root),
        ] {
            if !path.as_os_str().is_empty() && !state::absolute_local(path) {
                return Err(format!("{label} must be an absolute local path."));
            }
        }
        if settings.steam_profile == Some(0) {
            return Err("Choose a positive Steam profile ID.".into());
        }
        let save = || {
            state::write_json(&self.root.join("settings.json"), settings)
                .map_err(|error| format!("Save settings: {error}"))
        };
        #[cfg(windows)]
        return self.with_background_policy_lock(save);
        #[cfg(not(windows))]
        save()
    }
}
