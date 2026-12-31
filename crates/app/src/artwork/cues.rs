//! Resolve the visible parts of a Steam image without loading the image itself.
use super::{ArtworkSelection, portrait_installation::Evidence};
use crate::{
    library::stores::{GAME_PASS, badge_stores},
    settings::Settings,
    state,
    workspace::Workspace,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use sync2steam_steam::{
    Artwork, ArtworkSlot,
    cues::{Corner, RenderSpec},
};

#[cfg(windows)]
mod refresh;
#[cfg(all(windows, feature = "desktop"))]
pub(super) use refresh::CuePreparation;
#[cfg(windows)]
pub(crate) use refresh::{CueInputs, pending_slots};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SlotCues {
    pub status: bool,
    pub stores: bool,
    pub status_corner: Corner,
    pub store_corner: Corner,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VisualCues {
    pub portrait: SlotCues,
    #[serde(deserialize_with = "right_corners")]
    pub hero: SlotCues,
    pub all_linked_stores: bool,
}

fn right_corners<'de, D: serde::Deserializer<'de>>(d: D) -> Result<SlotCues, D::Error> {
    let slot = SlotCues::deserialize(d)?;
    if [slot.status_corner, slot.store_corner]
        .iter()
        .any(|c| matches!(c, Corner::TopLeft | Corner::BottomLeft))
    {
        return Err(serde::de::Error::custom(
            "Hero badges must stay on the right",
        ));
    }
    Ok(slot)
}

impl Default for VisualCues {
    fn default() -> Self {
        let portrait = SlotCues {
            status: false,
            stores: false,
            status_corner: Corner::TopRight,
            store_corner: Corner::BottomLeft,
        };
        Self {
            portrait,
            hero: SlotCues {
                status_corner: Corner::BottomRight,
                store_corner: Corner::BottomRight,
                ..portrait
            },
            all_linked_stores: false,
        }
    }
}

impl VisualCues {
    pub fn enabled(&self) -> bool {
        self.portrait.status || self.portrait.stores || self.hero.status || self.hero.stores
    }
}

#[cfg(any(all(windows, feature = "desktop"), feature = "web-preview", test))]
pub(crate) fn preview_spec(
    settings: &Settings,
    slot: ArtworkSlot,
    installed: bool,
    stores: &[&str],
) -> RenderSpec {
    resolve(settings, slot, Some(!installed), stores, false)
}

fn resolve(
    settings: &Settings,
    slot: ArtworkSlot,
    absent: Option<bool>,
    stores: &[&str],
    hidden: bool,
) -> RenderSpec {
    let prefs = &settings.visual_cues;
    let options = match slot {
        ArtworkSlot::Portrait => prefs.portrait,
        ArtworkSlot::Hero => prefs.hero,
        _ => return RenderSpec::default(),
    };
    let mut spec = RenderSpec {
        grayscale: slot == ArtworkSlot::Portrait
            && settings.grayscale_uninstalled_steam
            && absent == Some(true),
        ..Default::default()
    };
    if hidden {
        return spec;
    }
    if options.status && absent == Some(true) {
        spec.status = Some(options.status_corner)
    }
    if options.stores {
        for store in badge_stores() {
            if stores.first() == Some(&store.key)
                || (prefs.all_linked_stores && stores.contains(&store.key))
            {
                let color = settings
                    .store_badge_colors
                    .get(store.key)
                    .copied()
                    .unwrap_or(store.badge);
                spec.stores.push((store.name.to_owned(), color & 0xffffff));
            }
        }
        if !spec.stores.is_empty() {
            spec.store_corner = options.store_corner
        }
    }
    spec
}

fn store<'a>(id: &'a str, evidence: Option<&Evidence>) -> &'a str {
    if evidence.is_some_and(|e| e.game_pass.contains(id)) {
        GAME_PASS.key
    } else {
        id.split_once(':').map_or("", |(key, _)| key)
    }
}

fn spec_for(
    settings: &Settings,
    slot: ArtworkSlot,
    id: &str,
    evidence: Option<&Evidence>,
    hidden: bool,
) -> RenderSpec {
    let absent = evidence.and_then(|e| e.grayscale(id));
    match evidence.and_then(|e| e.links.get(id)) {
        Some((alternates, _)) if settings.visual_cues.all_linked_stores => {
            let stores = std::iter::once(id)
                .chain(alternates.iter().map(String::as_str))
                .map(|id| store(id, evidence))
                .collect::<Vec<_>>();
            resolve(settings, slot, absent, &stores, hidden)
        }
        Some((_, launch)) => resolve(
            settings,
            slot,
            absent,
            &[launch.as_deref().map_or("", |id| store(id, evidence))],
            hidden,
        ),
        None => resolve(settings, slot, absent, &[store(id, evidence)], hidden),
    }
}

impl Workspace {
    pub(crate) fn hidden_badges(
        &self,
        settings: &Settings,
        profile: u32,
    ) -> Result<BTreeSet<String>, String> {
        state::read_json(&self.profile_state_file(settings, profile, "hidden-badges.json")?)
            .map(Option::unwrap_or_default)
            .map_err(|e| format!("Read badge preferences: {e}"))
    }

    #[cfg(all(windows, feature = "desktop"))]
    pub(crate) fn set_hidden_badges(
        &self,
        settings: &Settings,
        profile: u32,
        id: &str,
        hide: bool,
    ) -> Result<BTreeSet<String>, String> {
        self.with_background_policy_lock(|| {
            if settings.steam_profile != Some(profile) || self.settings()? != *settings {
                return Err("The Steam profile changed. Try again.".into());
            }
            let mut hidden = self.hidden_badges(settings, profile)?;
            if hide {
                hidden.insert(id.to_owned());
            } else {
                hidden.remove(id);
            }
            let bytes = serde_json::to_vec(&hidden).map_err(|e| e.to_string())?;
            if bytes.len() > 128 * 1024 {
                return Err("Too many hidden badges in this profile.".into());
            }
            state::write_file(
                &self.profile_state_file(settings, profile, "hidden-badges.json")?,
                &bytes,
            )
            .map_err(|e| format!("Save badge preferences: {e}"))?;
            Ok(hidden)
        })
    }

    fn badge_override(&self, settings: &Settings, source: &str) -> Result<bool, String> {
        if settings.visual_cues.enabled()
            && let Some(profile) = settings.steam_profile
        {
            return Ok(self.hidden_badges(settings, profile)?.contains(source));
        }
        Ok(false)
    }

    pub(crate) fn cue_asset(
        &self,
        settings: &Settings,
        source: &str,
        choice: &ArtworkSelection,
        evidence: Option<&Evidence>,
    ) -> Result<Artwork, String> {
        if !matches!(choice.slot, ArtworkSlot::Portrait | ArtworkSlot::Hero) {
            return choice.load();
        }
        let spec = spec_for(
            settings,
            choice.slot,
            source,
            evidence,
            self.badge_override(settings, source)?,
        );
        Artwork::from_cached_bytes(choice.slot, choice.bytes()?, spec).map_err(|e| e.to_string())
    }

    pub(crate) fn cue_fallback(
        &self,
        settings: &Settings,
        source: &str,
        evidence: Option<&Evidence>,
    ) -> Result<Artwork, String> {
        let mut spec = spec_for(
            settings,
            ArtworkSlot::Portrait,
            source,
            evidence,
            self.badge_override(settings, source)?,
        );
        spec.grayscale = false;
        Ok(Artwork::fallback_portrait(spec))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_labels_xbox_and_game_pass_as_distinct_badges() {
        let mut settings = Settings::default();
        settings.visual_cues.portrait.stores = true;
        let spec = preview_spec(&settings, ArtworkSlot::Portrait, true, &[GAME_PASS.key]);
        assert_eq!(spec.stores, [("Game Pass".to_owned(), GAME_PASS.badge)]);
        let spec = preview_spec(&settings, ArtworkSlot::Portrait, true, &["xbox"]);
        assert_eq!(spec.stores, [("Xbox".to_owned(), 0x107c10)]);
    }
    #[test]
    fn old_preferences_and_hero_bounds() {
        let mut settings: Settings =
            serde_json::from_str(r#"{"grayscale_uninstalled_steam":true}"#).unwrap();
        assert_eq!(settings.visual_cues, VisualCues::default());
        settings.visual_cues.hero.stores = true;
        settings.visual_cues.all_linked_stores = true;
        let roundtrip: Settings =
            serde_json::from_slice(&serde_json::to_vec(&settings).unwrap()).unwrap();
        assert_eq!(settings, roundtrip);
        settings.visual_cues.hero.store_corner = Corner::TopLeft;
        assert!(
            serde_json::from_slice::<Settings>(&serde_json::to_vec(&settings).unwrap()).is_err()
        );
    }

    #[test]
    fn badges_are_independent_of_grayscale_and_unrelated_slots() {
        let mut s = Settings {
            grayscale_uninstalled_steam: true,
            ..Default::default()
        };
        s.visual_cues.portrait.stores = true;
        s.visual_cues.portrait.status = true;
        s.visual_cues.hero.status = true;
        let stores = ["gog", "epic"];
        let installed = preview_spec(&s, ArtworkSlot::Portrait, true, &stores);
        assert_eq!(installed.stores, vec![("GOG".into(), 0x5100dc)]);
        assert!(!installed.grayscale && installed.status.is_none());
        s.visual_cues.all_linked_stores = true;
        s.store_badge_colors.insert("epic".into(), 0x123456);
        let p = preview_spec(&s, ArtworkSlot::Portrait, false, &stores);
        assert_eq!(
            p.stores,
            vec![("Epic".into(), 0x123456), ("GOG".into(), 0x5100dc)]
        );
        assert_eq!(p.status, Some(Corner::TopRight));
        let hidden = resolve(&s, ArtworkSlot::Portrait, Some(true), &stores, true);
        assert!(hidden.grayscale && hidden.stores.is_empty() && hidden.status.is_none());
        let h = preview_spec(&s, ArtworkSlot::Hero, false, &stores);
        assert_eq!(h.status, Some(Corner::BottomRight));
        assert!(!h.grayscale && h.stores.is_empty());
        assert_eq!(
            preview_spec(&s, ArtworkSlot::Logo, false, &stores),
            RenderSpec::default()
        );
    }
}
