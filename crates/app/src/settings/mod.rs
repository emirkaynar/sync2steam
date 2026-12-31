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
mod cover_size;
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

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub enum WindowMaterial {
    #[default]
    Mica,
    MicaAlt,
    Acrylic,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub enum CoverSize {
    Compact,
    Small,
    #[default]
    Default,
    Large,
    ExtraLarge,
}

impl CoverSize {
    #[cfg_attr(not(any(test, all(windows, feature = "desktop"))), allow(dead_code))]
    pub(crate) fn preferred_width(self) -> f32 {
        match self {
            Self::Compact => 112.,
            Self::Small => 132.,
            Self::Default => 152.,
            Self::Large => 180.,
            Self::ExtraLarge => 216.,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct Settings {
    pub epic_manifests: PathBuf,
    pub steam_root: PathBuf,
    pub steam_profile: Option<u32>,
    pub offline_artwork: bool,
    pub appearance: Appearance,
    pub window_material: WindowMaterial,
    pub cover_size: CoverSize,
    pub show_grid_titles: bool,
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub store_badge_colors: std::collections::BTreeMap<String, u32>,
    pub reduce_motion: bool,
    pub automatic_artwork: bool,
    pub grayscale_uninstalled_steam: bool,
    #[serde(default)]
    pub visual_cues: artwork::cues::VisualCues,
    pub artwork_preferences: artwork::ArtworkPreferences,
    pub artwork_batch_size: usize,
    pub artwork_download_concurrency: usize,
    pub ask_before_steam_restart: bool,
    pub close_epic_after_game: bool,
    pub close_galaxy_after_game: bool,
    pub xbox_enabled: bool,
    pub xbox_game_pass_enabled: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            epic_manifests: PathBuf::new(),
            steam_root: PathBuf::new(),
            steam_profile: None,
            offline_artwork: false,
            appearance: Appearance::System,
            window_material: WindowMaterial::default(),
            cover_size: CoverSize::default(),
            show_grid_titles: true,
            store_badge_colors: Default::default(),
            reduce_motion: false,
            automatic_artwork: true,
            grayscale_uninstalled_steam: false,
            visual_cues: Default::default(),
            artwork_preferences: artwork::ArtworkPreferences::default(),
            artwork_batch_size: 10,
            artwork_download_concurrency: 3,
            ask_before_steam_restart: true,
            close_epic_after_game: false,
            close_galaxy_after_game: false,
            xbox_enabled: false,
            xbox_game_pass_enabled: true,
        }
    }
}

impl Settings {
    pub(crate) fn include_game_pass(&self) -> bool {
        self.xbox_enabled && self.xbox_game_pass_enabled
    }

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_settings_keep_existing_values_and_default_new_appearance_preferences() {
        let settings: Settings =
            serde_json::from_str(r#"{"appearance":"Dark","show_grid_titles":false}"#).unwrap();

        assert_eq!(settings.appearance, Appearance::Dark);
        assert!(!settings.show_grid_titles);
        assert_eq!(settings.window_material, WindowMaterial::Mica);
        assert_eq!(settings.cover_size, CoverSize::Default);
        assert_eq!(settings.cover_size.preferred_width(), 152.);
        assert!(!settings.visual_cues.portrait.status);
        assert!(!settings.visual_cues.hero.stores);
        assert!(!settings.xbox_enabled);
    }

    #[test]
    fn xbox_opt_in_round_trips() {
        let mut enabled: Settings = serde_json::from_str(r#"{"xbox_enabled":true}"#).unwrap();
        assert!(enabled.include_game_pass());
        enabled.xbox_enabled = false;
        assert!(!enabled.include_game_pass());
        enabled.xbox_enabled = true;
        assert!(enabled.include_game_pass());
        enabled.xbox_game_pass_enabled = false;
        let json = serde_json::to_string(&enabled).unwrap();
        let saved = serde_json::from_str::<Settings>(&json).unwrap();
        assert!(saved.xbox_enabled);
        assert!(!saved.include_game_pass());
    }

    #[test]
    fn visual_cue_preferences_round_trip() {
        use sync2steam_steam::cues::Corner;

        let mut settings = Settings::default();
        let cues = &mut settings.visual_cues;
        cues.all_linked_stores = true;
        cues.portrait.status = true;
        cues.portrait.status_corner = Corner::BottomLeft;
        cues.hero.stores = true;
        cues.hero.store_corner = Corner::TopRight;

        let json = serde_json::to_string(&settings).unwrap();
        assert_eq!(serde_json::from_str::<Settings>(&json).unwrap(), settings);

        settings.visual_cues.hero.store_corner = Corner::TopLeft;
        let invalid = serde_json::to_string(&settings).unwrap();
        assert!(serde_json::from_str::<Settings>(&invalid).is_err());
    }

    #[test]
    fn legacy_fallback_preference_is_ignored_and_omitted_on_save() {
        for fallback in [false, true] {
            let legacy = serde_json::json!({
                "visual_cues": { "fallback": fallback }
            });
            let settings: Settings = serde_json::from_value(legacy).unwrap();
            assert_eq!(settings, Settings::default());
            let saved = serde_json::to_value(settings).unwrap();
            assert!(saved["visual_cues"].get("fallback").is_none());
        }
    }

    #[test]
    fn appearance_preferences_round_trip() {
        for window_material in [
            WindowMaterial::Mica,
            WindowMaterial::MicaAlt,
            WindowMaterial::Acrylic,
        ] {
            for (cover_size, width) in [
                (CoverSize::Compact, 112.),
                (CoverSize::Small, 132.),
                (CoverSize::Default, 152.),
                (CoverSize::Large, 180.),
                (CoverSize::ExtraLarge, 216.),
            ] {
                let settings = Settings {
                    window_material,
                    cover_size,
                    ..Settings::default()
                };
                let json = serde_json::to_string(&settings).unwrap();
                let restored: Settings = serde_json::from_str(&json).unwrap();
                assert_eq!(restored, settings);
                assert_eq!(restored.cover_size.preferred_width(), width);
            }
        }
    }
}
