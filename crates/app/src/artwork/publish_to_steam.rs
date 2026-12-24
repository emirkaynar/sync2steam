use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::PathBuf,
};

use sync2steam_steam::{
    ArtworkSlot, ArtworkSlotState, CachedReplacement, ChangeRequest, ChangedArtwork,
    ManagedProfile, ManagedShortcut, Plan,
};

use sync2steam_core::StoreProductId;

use crate::{
    artwork::portrait_installation::ReviewedPortraits,
    platform::live_session::LiveSteamSession,
    settings::Settings,
    state,
    steam_sync::{
        batches::{ReviewError, is_batch_limit, review_in_order},
        parse_source_id,
    },
    workspace::Workspace,
};

#[derive(Clone, Debug)]
pub(crate) enum CueRefresh {
    None,
    SelectedSlot,
    All,
    Game(String),
    Replace(Vec<CachedReplacement>),
}

const CHANGED: &str = "The listed artwork changed. Check visual cues again.";

impl CueRefresh {
    fn includes(&self, id: &str) -> bool {
        match self {
            Self::None | Self::SelectedSlot => false,
            Self::All => true,
            Self::Game(game) => game == id,
            Self::Replace(items) => items.iter().any(|item| item.source_id() == id),
        }
    }
}

pub(crate) type PendingIcons = BTreeMap<String, PathBuf>;
type ExpectedChoices = BTreeMap<(StoreProductId, ArtworkSlot), PathBuf>;

use super::cues::CuePreparation;

#[derive(Default)]
pub(crate) struct ArtworkSlotCounts {
    pub current: usize,
    pub kept: usize,
    pub unavailable: usize,
    pub deferred: usize,
    pub failed: usize,
}

impl ArtworkSlotCounts {
    fn extend(&mut self, other: Self) {
        self.current += other.current;
        self.kept += other.kept;
        self.unavailable += other.unavailable;
        self.deferred += other.deferred;
        self.failed += other.failed;
    }
}

#[derive(Default)]
pub(crate) struct ArtworkPublicationOutcome {
    pub updated: usize,
    pub pending_icons: usize,
    pub warnings: Vec<String>,
    pub replacements: Vec<CachedReplacement>,
    pub changed: Option<ChangedArtwork>,
    pub slots: ArtworkSlotCounts,
}

impl ArtworkPublicationOutcome {
    fn can_prepare(
        &mut self,
        game: &ManagedShortcut,
        slot: ArtworkSlot,
        state: Option<&ArtworkSlotState>,
        explicit_replacement: bool,
    ) -> bool {
        let reason = match state {
            Some(ArtworkSlotState::Intact | ArtworkSlotState::NeverSupplied) => return true,
            Some(ArtworkSlotState::External | ArtworkSlotState::Cleared)
                if explicit_replacement =>
            {
                return true;
            }
            Some(ArtworkSlotState::External) => {
                self.slots.kept += 1;
                "Kept the Steam image. Choose a replacement in Details → Artwork to review it."
            }
            Some(ArtworkSlotState::Cleared) => {
                self.slots.kept += 1;
                "Kept the slot empty. Choose an image in Details → Artwork or restore the previous image from Backups."
            }
            Some(ArtworkSlotState::MissingSource) => {
                self.slots.unavailable += 1;
                "The retained original is unavailable. Check Backups for the original image."
            }
            Some(ArtworkSlotState::Ambiguous) | None => {
                self.slots.deferred += 1;
                "Could not verify the Steam target. Refresh the Library and check the image in Steam."
            }
        };
        self.warnings.push(format!(
            "{} · {} — {reason}",
            game.title,
            super::slot_name(slot)
        ));
        false
    }
}

struct AssetInputs<'a> {
    choices: &'a ExpectedChoices,
    managed: &'a BTreeMap<String, ManagedShortcut>,
    approval: Option<&'a ChangedArtwork>,
    explicit_selection: bool,
}

impl Workspace {
    pub(super) fn check_cached_choice(
        &self,
        settings: &Settings,
        item: &CachedReplacement,
    ) -> Result<(), String> {
        let id = parse_source_id(item.source_id())?;
        let choice = self.artwork_choice_for_preferences(settings, &id, item.slot())?;
        if choice.is_none_or(|choice| choice.digest != item.cached_digest()) {
            return Err(CHANGED.into());
        }
        Ok(())
    }

    pub(crate) fn pending_icons(
        &self,
        settings: &Settings,
        profile: u32,
    ) -> Result<PendingIcons, String> {
        state::read_json(&self.profile_state_file(settings, profile, "pending-icons.json")?)
            .map(Option::unwrap_or_default)
            .map_err(|error| format!("Read pending Steam icons: {error}"))
    }

    pub(crate) fn write_pending_icons(
        &self,
        settings: &Settings,
        profile: u32,
        pending: &PendingIcons,
    ) -> Result<(), String> {
        let bytes = serde_json::to_vec(pending).map_err(|error| error.to_string())?;
        if bytes.len() > 128 * 1024 {
            return Err("Apply the pending Steam icons before saving more.".into());
        }
        state::write_file(
            &self.profile_state_file(settings, profile, "pending-icons.json")?,
            &bytes,
        )
        .map_err(|error| format!("Save pending Steam icons: {error}"))
    }

    pub(crate) fn publish_artwork(
        &self,
        settings: &Settings,
        profile: u32,
        refresh: CueRefresh,
        expected_choices: &ExpectedChoices,
        approval: Option<&ChangedArtwork>,
        mut progress: impl FnMut(usize, usize),
    ) -> Result<ArtworkPublicationOutcome, String> {
        let mut targets = BTreeMap::<StoreProductId, BTreeSet<ArtworkSlot>>::new();
        for (id, slot) in expected_choices.keys() {
            targets.entry(id.clone()).or_default().insert(*slot);
        }
        let explicit_selection = matches!(refresh, CueRefresh::SelectedSlot);
        if let Some(item) = approval
            && (!explicit_selection
                || expected_choices.len() != 1
                || !expected_choices
                    .contains_key(&(parse_source_id(item.source_id())?, item.slot())))
        {
            return Err("Select the changed Steam image again before replacing it.".into());
        }
        let slots = &targets;
        self.validate_art_profile(settings, profile)?;
        let planner = self.planner(settings, profile)?;
        let managed: BTreeMap<_, _> = planner
            .verified_shortcut_bindings()
            .map_err(|error| error.to_string())?
            .into_iter()
            .map(|game| (game.source_id.clone(), game))
            .collect();
        let current = || self.validate_art_profile(settings, profile);
        let mut outcome = ArtworkPublicationOutcome::default();
        let mut icon_games = Vec::new();
        for (game, kinds) in slots {
            if !managed.contains_key(game.as_str()) {
                outcome.slots.deferred += kinds.len();
                outcome.warnings.push(
                    "A selected shortcut could not be verified. Refresh the Library and check whether it still exists in Steam.".into(),
                );
                continue;
            }
            if kinds.contains(&ArtworkSlot::Icon) {
                icon_games.push(game);
            }
        }
        if !icon_games.is_empty() {
            let _cache = self.lock_artwork()?;
            self.with_background_policy_lock(|| {
                current()?;
                let mut icons = PendingIcons::new();
                for game in icon_games {
                    let selected =
                        self.artwork_choice_for_preferences(settings, game, ArtworkSlot::Icon);
                    let expected = expected_choices.get(&(game.clone(), ArtworkSlot::Icon));
                    let title = &managed[game.as_str()].title;
                    match selected {
                        Ok(Some(icon)) if expected == Some(&icon.path) && icon.load().is_ok() => {
                            icons.insert(game.to_string(), icon.path);
                        }
                        _ => {
                            outcome.slots.unavailable += 1;
                            outcome.warnings.push(format!(
                                "{title} · Icon — The selected icon is unavailable or changed. Choose it again in Details → Artwork."
                            ));
                        }
                    }
                }
                if !icons.is_empty() {
                    let count = icons.len();
                    let mut pending = self.pending_icons(settings, profile)?;
                    pending.extend(icons);
                    self.write_pending_icons(settings, profile, &pending)?;
                    outcome.pending_icons = count;
                }
                Ok(())
            })?;
        }
        let games: Vec<_> = slots
            .iter()
            .filter(|(game, kinds)| {
                managed.contains_key(game.as_str())
                    && kinds.iter().any(|&slot| slot != ArtworkSlot::Icon)
            })
            .collect();
        let refresh_portrait_mode = !matches!(refresh, CueRefresh::None | CueRefresh::SelectedSlot);
        if games.is_empty() && !refresh_portrait_mode {
            return Ok(outcome);
        }
        let session = LiveSteamSession::open(settings.steam_root.as_path(), profile)
            .map_err(|error| error.to_string())?;
        let update = sync2steam_steam::BackupUpdate::new();
        let total = games.len() + managed.keys().filter(|id| refresh.includes(id)).count();
        progress(0, total);
        let mut completed = 0;
        for batch in games.chunks(4) {
            let result = review_in_order(batch, &mut |bounded| {
                let chunk = self.publish_asset_chunk(
                    &planner,
                    settings,
                    session.as_ref(),
                    bounded,
                    AssetInputs {
                        choices: expected_choices,
                        managed: &managed,
                        approval,
                        explicit_selection,
                    },
                    &update,
                )?;
                outcome.updated += chunk.updated;
                outcome.warnings.extend(chunk.warnings);
                outcome.slots.extend(chunk.slots);
                if chunk.changed.is_some() {
                    outcome.changed = chunk.changed;
                }
                completed += bounded.len();
                progress(completed, total);
                Ok(())
            });
            match result {
                Ok(()) => {}
                Err(error) if outcome.updated > 0 || outcome.pending_icons > 0 => {
                    outcome.warnings.push(error);
                    outcome.slots.failed += 1;
                    return Ok(outcome);
                }
                Err(error) => return Err(error),
            }
        }
        if refresh_portrait_mode {
            // Explicit assets may have changed cue metadata in this operation.
            let refresh_bindings = if games.is_empty() {
                managed.into_values().collect()
            } else {
                planner
                    .verified_shortcut_bindings()
                    .map_err(|error| error.to_string())?
            };
            let entries: Vec<_> = refresh_bindings
                .into_iter()
                .filter(|game| refresh.includes(&game.source_id))
                .collect();
            if entries.is_empty() && matches!(refresh, CueRefresh::Game(_)) {
                outcome.slots.deferred += 1;
                outcome.warnings.push(
                    "The selected shortcut could not be verified. Refresh the Library and check whether it still exists in Steam.".into(),
                );
            }
            let replacements = match &refresh {
                CueRefresh::Replace(items) => {
                    if items.is_empty()
                        || items.iter().any(|item| {
                            !entries
                                .iter()
                                .any(|game| game.source_id == item.source_id())
                        })
                    {
                        return Err(CHANGED.into());
                    }
                    Some(items)
                }
                _ => None,
            };
            if entries.is_empty() {
                return Ok(outcome);
            }
            let candidates = entries.iter().map(|game| game.source_id.clone()).collect();
            let observed = self.observe_review_portraits(settings, &candidates)?;
            let hidden = self.hidden_badges(settings, profile)?;
            let inputs = super::cues::CueInputs {
                planner: &planner,
                settings,
                evidence: &observed.evidence,
                hidden: &hidden,
                scheduled: false,
            };
            for batch in entries.chunks(4) {
                let batch_result = review_in_order(batch, &mut |bounded| {
                    let _cache = self.lock_artwork()?;
                    let mut requests = Vec::new();
                    let mut chunk = ArtworkPublicationOutcome::default();
                    let mut requested_slots = 0;
                    let targets = bounded
                        .iter()
                        .flat_map(|game| {
                            [ArtworkSlot::Portrait, ArtworkSlot::Hero]
                                .map(|slot| (game.source_id.clone(), slot))
                        })
                        .collect::<Vec<_>>();
                    let states = planner
                        .artwork_slot_states(&targets)
                        .map_err(artwork_preview_error)?;
                    for game in bounded {
                        let mut artwork = Vec::new();
                        for slot in [ArtworkSlot::Portrait, ArtworkSlot::Hero] {
                            let state = states.get(&(game.source_id.clone(), slot));
                            if let Some(items) = replacements {
                                let Some(item) = items.iter().find(|item| {
                                    item.source_id() == game.source_id && item.slot() == slot
                                }) else {
                                    continue;
                                };
                                if !matches!(state, Some(ArtworkSlotState::Intact)) {
                                    return Err(ReviewError::Conflict(CHANGED.into()));
                                }
                                self.check_cached_choice(settings, item)?;
                                let asset = inputs
                                    .prepare(self, game, slot)?
                                    .ok_or_else(|| CHANGED.to_owned())?;
                                artwork
                                    .push(item.authorize(asset).map_err(|_| CHANGED.to_owned())?);
                                continue;
                            }
                            if !chunk.can_prepare(game, slot, state, false) {
                                continue;
                            }
                            let reason = match inputs.prepare_slot(self, game, slot) {
                                Ok(CuePreparation::Ready(asset)) => {
                                    artwork.push(*asset);
                                    continue;
                                }
                                Ok(CuePreparation::Current) => {
                                    chunk.slots.current += 1;
                                    continue;
                                }
                                Ok(CuePreparation::NotSupplied) => continue,
                                Ok(CuePreparation::Deferred) => {
                                    chunk.slots.deferred += 1;
                                    "Deferred until installation or launch-store evidence is available. Refresh the Library to check again."
                                }
                                Ok(CuePreparation::Unavailable) => {
                                    chunk.slots.unavailable += 1;
                                    "Original artwork unavailable. Choose an image in Details → Artwork."
                                }
                                Err(_) => {
                                    chunk.slots.failed += 1;
                                    "Could not prepare artwork. Check the original image in Details → Artwork."
                                }
                            };
                            chunk.warnings.push(format!(
                                "{} · {} — {reason}",
                                game.title,
                                super::slot_name(slot),
                            ));
                        }
                        if !artwork.is_empty() {
                            requested_slots += artwork.len();
                            requests.push(ChangeRequest::RefreshArtwork {
                                source_id: game.source_id.clone(),
                                artwork,
                            });
                        }
                    }
                    if requests.is_empty() {
                        outcome.warnings.extend(chunk.warnings);
                        outcome.slots.extend(chunk.slots);
                        return Ok(());
                    }
                    let ids = requests
                        .iter()
                        .filter_map(|request| match request {
                            ChangeRequest::RefreshArtwork { source_id, .. } => {
                                Some(source_id.clone())
                            }
                            _ => None,
                        })
                        .collect();
                    let verify = || -> io::Result<()> {
                        current().map_err(io::Error::other)?;
                        self.verify_cue_sources(&requests)
                            .map_err(io::Error::other)?;
                        if let Some(items) = replacements {
                            for item in items {
                                self.check_cached_choice(settings, item)
                                    .map_err(io::Error::other)?;
                            }
                        }
                        let fresh = self
                            .observe_review_portraits(settings, &ids)
                            .map_err(io::Error::other)?;
                        if fresh.copies != observed.copies
                            || !observed.evidence.confirms(&fresh.evidence)
                            || self
                                .hidden_badges(settings, profile)
                                .map_err(io::Error::other)?
                                != hidden
                        {
                            return Err(io::Error::other(
                                "Visual cues changed. Try the artwork update again.",
                            ));
                        }
                        Ok(())
                    };
                    let record = |plan: &Plan,
                                  chunk: &mut ArtworkPublicationOutcome|
                     -> Result<(), ReviewError> {
                        if replacements.is_some() && !plan.warnings().is_empty() {
                            return Err(ReviewError::Conflict(CHANGED.into()));
                        }
                        self.record_artwork_plan(settings, plan, requested_slots, chunk);
                        Ok(())
                    };
                    if let Some(session) = &session {
                        let mut plan = planner
                            .preview_live_artwork(&requests, false)
                            .map_err(artwork_preview_error)?;
                        plan.group_backup(&update);
                        chunk.updated = plan.slots().len();
                        record(plan.plan(), &mut chunk)?;
                        if !plan.slots().is_empty() {
                            self.with_background_policy_lock(|| {
                                planner
                                    .apply_live_artwork_with_check(
                                        &plan,
                                        || session.verify(),
                                        verify,
                                    )
                                    .map_err(|e| e.to_string())
                            })?;
                        }
                    } else {
                        let mut plan = planner
                            .preview_artwork_only(&requests, false)
                            .map_err(artwork_preview_error)?;
                        plan.group_backup(&update);
                        chunk.updated = plan.changes().iter().map(|g| g.artwork_changes).sum();
                        record(&plan, &mut chunk)?;
                        if !plan.files().is_empty() {
                            self.with_background_policy_lock(|| {
                                planner
                                    .apply_unified_with_check(&plan, &BTreeMap::new(), verify)
                                    .map_err(|e| e.to_string())
                            })?;
                        }
                    }
                    outcome.updated += chunk.updated;
                    outcome.warnings.extend(chunk.warnings);
                    outcome.slots.extend(chunk.slots);
                    outcome.replacements.extend(chunk.replacements);
                    Ok(())
                });
                if let Err(error) = batch_result {
                    if outcome.updated == 0 && outcome.pending_icons == 0 {
                        return Err(error);
                    }
                    outcome.slots.failed += 1;
                    outcome.warnings.push(error);
                    break;
                }
                completed += batch.len();
                progress(completed, total);
            }
        }
        Ok(outcome)
    }

    fn validate_art_profile(&self, settings: &Settings, profile: u32) -> Result<(), String> {
        if settings.steam_profile != Some(profile) || self.settings()? != *settings {
            return Err(
                "The selected Steam profile or artwork settings changed. Try again.".into(),
            );
        }
        Ok(())
    }

    fn observe_review_portraits(
        &self,
        settings: &Settings,
        ids: &BTreeSet<String>,
    ) -> Result<ReviewedPortraits, String> {
        let profile = settings.steam_profile.ok_or("Choose a Steam profile.")?;
        self.review_portrait_installation(settings, profile, ids)
    }

    fn record_artwork_plan(
        &self,
        settings: &Settings,
        plan: &Plan,
        requested: usize,
        result: &mut ArtworkPublicationOutcome,
    ) {
        // The planner repeats the slot checks against the transaction snapshot.
        // A conflict can still arise after preflight, or from a legacy cached original.
        result.slots.current += requested.saturating_sub(result.updated + plan.warnings().len());
        for (warning, offer) in plan.artwork_warnings() {
            if let Some(item) =
                offer.filter(|item| self.check_cached_choice(settings, item).is_ok())
            {
                result.slots.kept += 1;
                result.replacements.push(item.clone());
            } else {
                if warning.starts_with("Kept ") {
                    result.slots.kept += 1;
                } else {
                    result.slots.failed += 1;
                }
                result.warnings.push(warning.to_owned());
            }
        }
    }

    fn publish_asset_chunk(
        &self,
        planner: &ManagedProfile,
        settings: &Settings,
        session: Option<&LiveSteamSession>,
        games: &[(&StoreProductId, &BTreeSet<ArtworkSlot>)],
        inputs: AssetInputs<'_>,
        update: &std::sync::Arc<sync2steam_steam::BackupUpdate>,
    ) -> Result<ArtworkPublicationOutcome, ReviewError> {
        let mut result = ArtworkPublicationOutcome::default();
        let expected_choices = inputs.choices;
        let _cache = self.lock_artwork()?;
        let account = settings
            .steam_profile
            .ok_or_else(|| "Choose a Steam profile.".to_owned())?;
        let hidden = self.hidden_badges(settings, account)?;
        let mut choices = BTreeMap::new();
        let mut requests = Vec::new();
        let targets = games
            .iter()
            .flat_map(|(game, slots)| {
                slots
                    .iter()
                    .copied()
                    .filter(|&slot| slot != ArtworkSlot::Icon)
                    .map(|slot| (game.to_string(), slot))
            })
            .collect::<Vec<_>>();
        let states = planner
            .artwork_slot_states(&targets)
            .map_err(artwork_preview_error)?;
        let mut requested_slots = 0;
        let mut bytes = 0;
        let portraits = games
            .iter()
            .filter(|(_, slots)| {
                slots.contains(&ArtworkSlot::Portrait) || slots.contains(&ArtworkSlot::Hero)
            })
            .map(|(game, _)| game.to_string())
            .collect::<BTreeSet<_>>();
        let observed = ((settings.grayscale_uninstalled_steam || settings.visual_cues.enabled())
            && !portraits.is_empty())
        .then(|| self.observe_review_portraits(settings, &portraits))
        .transpose()?;
        for (game, slots) in games {
            let mut artwork = Vec::new();
            let binding = &inputs.managed[game.as_str()];
            let title = &binding.title;
            for &slot in slots.iter().filter(|&&slot| slot != ArtworkSlot::Icon) {
                let key = (game.to_string(), slot);
                if !result.can_prepare(
                    binding,
                    slot,
                    states.get(&key),
                    inputs.explicit_selection && expected_choices.len() == 1,
                ) {
                    if inputs.approval.is_some() {
                        return Err(ReviewError::Conflict(CHANGED.into()));
                    }
                    continue;
                }
                match self.artwork_choice_for_preferences(settings, game, slot) {
                    Ok(Some(choice))
                        if expected_choices.get(&((*game).clone(), slot)) == Some(&choice.path) =>
                    {
                        match self.cue_asset(
                            settings,
                            game.as_str(),
                            &choice,
                            observed.as_ref().map(|r| &r.evidence),
                        ) {
                            Ok(asset) => {
                                bytes += asset.size();
                                if bytes > 128 * 1024 * 1024 {
                                    return Err(ReviewError::Capacity(
                                        "These images are too large to publish together.".into(),
                                    ));
                                }
                                choices.insert((*game, slot), choice.path);
                                artwork.push(match inputs.approval {
                                    Some(approval) => asset.with_changed_approval(approval.clone()),
                                    None => asset,
                                });
                            }
                            Err(_) => {
                                result.slots.failed += 1;
                                result.warnings.push(format!(
                                    "{title} · {} — Could not prepare the selected image. Choose it again in Details → Artwork.",
                                    super::slot_name(slot),
                                ));
                            }
                        }
                    }
                    _ => {
                        result.slots.unavailable += 1;
                        result.warnings.push(format!(
                            "{title} · The saved {} is unavailable or changed. Choose it again in Details → Artwork.",
                            super::slot_name(slot)
                        ));
                    }
                }
            }
            if !artwork.is_empty() {
                requested_slots += artwork.len();
                requests.push(ChangeRequest::RefreshArtwork {
                    source_id: game.to_string(),
                    artwork,
                });
            }
        }
        if requests.is_empty() {
            return Ok(result);
        }
        let validate = || -> io::Result<()> {
            let profile = settings
                .steam_profile
                .ok_or_else(|| io::Error::other("Choose a Steam profile."))?;
            self.validate_art_profile(settings, profile)
                .map_err(io::Error::other)?;
            if self
                .hidden_badges(settings, profile)
                .map_err(io::Error::other)?
                != hidden
            {
                return Err(io::Error::other("Badge preferences changed."));
            }
            for ((game, slot), path) in &choices {
                let choice = self
                    .artwork_choice_for_preferences(settings, game, *slot)
                    .map_err(io::Error::other)?;
                if choice.is_none_or(|choice| choice.path != *path) {
                    return Err(io::Error::other(
                        "An artwork choice changed. Apply it again.",
                    ));
                }
            }
            Ok(())
        };
        let validate_portraits = || {
            if let Some(observed) = &observed {
                let fresh = self
                    .observe_review_portraits(settings, &portraits)
                    .map_err(io::Error::other)?;
                if fresh.copies != observed.copies || !observed.evidence.confirms(&fresh.evidence) {
                    return Err(io::Error::other(
                        "Installation status changed. Apply the artwork again.",
                    ));
                }
            }
            Ok(())
        };
        let grayscale = settings.grayscale_uninstalled_steam;
        let record = |plan: &Plan, result: &mut ArtworkPublicationOutcome| {
            self.record_artwork_plan(settings, plan, requested_slots, result);
            if inputs.explicit_selection && expected_choices.len() == 1 && inputs.approval.is_none()
            {
                result.changed = plan.changed_artwork().first().cloned();
            }
        };
        let updated = if let Some(session) = session {
            let mut plan = planner
                .preview_live_artwork(&requests, grayscale)
                .map_err(artwork_preview_error)?;
            plan.group_backup(update);
            result.updated = plan.slots().len();
            planner
                .apply_live_artwork_with_check(
                    &plan,
                    || {
                        session.verify()?;
                        validate()
                    },
                    validate_portraits,
                )
                .map_err(|error| ReviewError::Conflict(error.to_string()))?;
            record(plan.plan(), &mut result);
            plan.slots().len()
        } else {
            let mut plan = planner
                .preview_artwork_only(&requests, grayscale)
                .map_err(artwork_preview_error)?;
            plan.group_backup(update);
            result.updated = plan.changes().iter().map(|game| game.artwork_changes).sum();
            planner
                .apply_unified_with_check(&plan, &BTreeMap::new(), || {
                    validate()?;
                    validate_portraits()
                })
                .map_err(|error| ReviewError::Conflict(error.to_string()))?;
            record(&plan, &mut result);
            result.updated
        };
        result.updated = updated;
        Ok(result)
    }
}

fn artwork_preview_error(error: io::Error) -> ReviewError {
    if is_batch_limit(&error) {
        ReviewError::Capacity(error.to_string())
    } else {
        ReviewError::Conflict(error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use std::{fs, io::Cursor, path::Path};

    use image::{ImageFormat, Rgb, RgbImage};
    use sync2steam_steam::{Artwork, DesiredShortcut, InstallStatus};

    use super::*;

    #[test]
    fn preflight_preserves_two_replaced_slots_and_publishes_other_twenty_four() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target");
        let temp = tempfile::tempdir_in(root.canonicalize().unwrap()).unwrap();
        let workspace = Workspace {
            root: temp.path().join("state"),
        };
        let steam = temp.path().join("Steam");
        let config = steam.join("userdata/42/config");
        fs::create_dir_all(&config).unwrap();
        fs::write(steam.join("steam.exe"), []).unwrap();
        let dispatcher = temp.path().join("dispatcher.exe");
        fs::write(&dispatcher, []).unwrap();
        let planner = workspace.planner_at(&steam, 42).unwrap();
        let png = |color| {
            let mut bytes = Cursor::new(Vec::new());
            RgbImage::from_pixel(12, 18, Rgb(color))
                .write_to(&mut bytes, ImageFormat::Png)
                .unwrap();
            bytes.into_inner()
        };
        let original = png([10, 20, 30]);
        let replacement = png([30, 20, 10]);
        let external = png([99, 43, 17]);
        let slots = [ArtworkSlot::Portrait, ArtworkSlot::Hero];
        let initial = (0..13)
            .map(|index| {
                ChangeRequest::Upsert(DesiredShortcut {
                    source_id: format!("epic:namespace:item:fixture{index}"),
                    title: format!("Fixture {index}"),
                    dispatcher: dispatcher.clone(),
                    token: format!("fixture_{index:016x}"),
                    status: InstallStatus::Installed,
                    retain_portrait_mode: false,
                    artwork: slots
                        .into_iter()
                        .map(|slot| Artwork::from_bytes(slot, original.clone()).unwrap())
                        .collect(),
                })
            })
            .collect::<Vec<_>>();
        let plan = planner.preview(&initial).unwrap();
        planner
            .apply_fixture_with_check(&plan, &BTreeMap::new(), &|| Ok(()), || Ok(()))
            .unwrap();
        let games = planner.verified_shortcut_bindings().unwrap();
        assert_eq!(games.len(), 13);
        let grid = config.join("grid");
        let kept = [
            grid.join(format!("{}p.png", games[0].app_id)),
            grid.join(format!("{}_hero.png", games[1].app_id)),
        ];
        for path in &kept {
            assert_eq!(fs::read(path).unwrap(), original);
            fs::write(path, &external).unwrap();
        }

        let targets = games
            .iter()
            .flat_map(|game| slots.map(|slot| (game.source_id.clone(), slot)))
            .collect::<Vec<_>>();
        let states = planner.artwork_slot_states(&targets).unwrap();
        let mut outcome = ArtworkPublicationOutcome::default();
        let requests = games
            .iter()
            .map(|game| ChangeRequest::RefreshArtwork {
                source_id: game.source_id.clone(),
                artwork: slots
                    .into_iter()
                    .filter(|&slot| {
                        outcome.can_prepare(
                            game,
                            slot,
                            states.get(&(game.source_id.clone(), slot)),
                            false,
                        )
                    })
                    .map(|slot| Artwork::from_bytes(slot, replacement.clone()).unwrap())
                    .collect(),
            })
            .collect::<Vec<_>>();
        let plan = planner.preview_artwork_only(&requests, false).unwrap();
        outcome.updated = plan.changes().iter().map(|game| game.artwork_changes).sum();
        workspace.record_artwork_plan(&Settings::default(), &plan, 24, &mut outcome);
        planner
            .apply_fixture_with_check(&plan, &BTreeMap::new(), &|| Ok(()), || Ok(()))
            .unwrap();
        assert_eq!(outcome.updated, 24);
        assert_eq!(outcome.slots.kept, 2);
        assert_eq!(outcome.warnings.len(), 2);
        for path in &kept {
            assert_eq!(fs::read(path).unwrap(), external);
        }
        assert_eq!(
            fs::read(grid.join(format!("{}_hero.png", games[0].app_id))).unwrap(),
            replacement,
        );
        assert_eq!(
            fs::read(grid.join(format!("{}p.png", games[1].app_id))).unwrap(),
            replacement,
        );
    }
}
