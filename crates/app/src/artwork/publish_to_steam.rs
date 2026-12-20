use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::PathBuf,
};

use sync2steam_steam::{ArtworkSlot, ChangeRequest, ManagedProfile};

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

pub(crate) type PendingIcons = BTreeMap<String, PathBuf>;
type ExpectedChoices = BTreeMap<(StoreProductId, ArtworkSlot), PathBuf>;

#[derive(Default)]
pub(crate) struct ArtworkPublicationOutcome {
    pub updated: usize,
    pub pending_icons: usize,
    pub warnings: Vec<String>,
}

impl Workspace {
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
        slots: &BTreeMap<StoreProductId, BTreeSet<ArtworkSlot>>,
        refresh_portrait_mode: bool,
        expected_choices: &ExpectedChoices,
        progress: impl FnMut(usize, usize),
    ) -> Result<ArtworkPublicationOutcome, String> {
        self.log_operation("Publish artwork", || {
            self.publish_artwork_reviewed(
                settings,
                profile,
                slots,
                refresh_portrait_mode,
                expected_choices,
                progress,
            )
        })
    }

    fn publish_artwork_reviewed(
        &self,
        settings: &Settings,
        profile: u32,
        slots: &BTreeMap<StoreProductId, BTreeSet<ArtworkSlot>>,
        refresh_portrait_mode: bool,
        expected_choices: &ExpectedChoices,
        mut progress: impl FnMut(usize, usize),
    ) -> Result<ArtworkPublicationOutcome, String> {
        self.validate_art_profile(settings, profile)?;
        let planner = self.planner(settings, profile)?;
        let managed: BTreeMap<_, _> = planner
            .verified_managed()
            .map_err(|error| error.to_string())?
            .into_iter()
            .map(|game| (game.source_id.clone(), game))
            .collect();
        let current = || self.validate_art_profile(settings, profile);
        let mut outcome = ArtworkPublicationOutcome::default();
        let mut icons = PendingIcons::new();
        for (game, kinds) in slots {
            if !managed.contains_key(game.as_str()) {
                return Err("This game is no longer managed in the selected Steam profile.".into());
            }
            if kinds.contains(&ArtworkSlot::Icon) {
                let icon = self
                    .artwork_choice_for_preferences(settings, game, ArtworkSlot::Icon)?
                    .ok_or("Choose an icon first.")?;
                if expected_choices.get(&(game.clone(), ArtworkSlot::Icon)) != Some(&icon.path) {
                    return Err("The selected icon changed. Choose it again.".into());
                }
                icon.load()?;
                icons.insert(game.to_string(), icon.path);
            }
        }
        if !icons.is_empty() {
            self.with_background_policy_lock(|| {
                let _cache = self.lock_artwork()?;
                current()?;
                let mut pending = self.pending_icons(settings, profile)?;
                for (source, path) in &icons {
                    let selected = self.artwork_choice_for_preferences(
                        settings,
                        &parse_source_id(source)?,
                        ArtworkSlot::Icon,
                    )?;
                    if selected.is_none_or(|icon| icon.path != *path) {
                        return Err("The selected icon changed. Choose it again.".into());
                    }
                }
                pending.extend(icons.clone());
                self.write_pending_icons(settings, profile, &pending)
            })?;
            outcome.pending_icons = icons.len();
        }
        let games: Vec<_> = slots
            .iter()
            .filter(|(_, kinds)| kinds.iter().any(|&slot| slot != ArtworkSlot::Icon))
            .collect();
        if games.is_empty() && !refresh_portrait_mode {
            return Ok(outcome);
        }
        let session = LiveSteamSession::open(settings.steam_root.as_path(), profile)
            .map_err(|error| error.to_string())?;
        let update = sync2steam_steam::BackupUpdate::new();
        let total = games.len() + usize::from(refresh_portrait_mode);
        progress(0, total);
        let mut completed = 0;
        for batch in games.chunks(4) {
            let result = review_in_order(batch, &mut |bounded| {
                let (updated, warnings) = self.publish_asset_chunk(
                    &planner,
                    settings,
                    session.as_ref(),
                    bounded,
                    expected_choices,
                    &update,
                )?;
                outcome.updated += updated;
                outcome.warnings.extend(warnings);
                completed += bounded.len();
                progress(completed, total);
                Ok(())
            });
            match result {
                Ok(()) => {}
                Err(error) if outcome.updated > 0 || outcome.pending_icons > 0 => {
                    outcome.warnings.push(error);
                    return Ok(outcome);
                }
                Err(error) => return Err(error),
            }
        }
        if refresh_portrait_mode {
            let managed: BTreeMap<_, _> = planner
                .verified_managed()
                .map_err(|error| error.to_string())?
                .into_iter()
                .filter(|game| game.has_owned_portrait)
                .map(|game| (game.source_id.clone(), game))
                .collect();
            let candidates = managed.keys().cloned().collect();
            let observed = settings
                .grayscale_uninstalled_steam
                .then(|| self.observe_review_portraits(settings, &candidates))
                .transpose()?;
            let modes: Vec<_> = candidates
                .iter()
                .filter_map(|source| {
                    let color_mode = if let Some(observed) = &observed {
                        observed.evidence.grayscale(source)?
                    } else {
                        false
                    };
                    (managed[source].grayscale_portrait != color_mode)
                        .then(|| (source.clone(), color_mode))
                })
                .collect();
            for batch in modes.chunks(4) {
                let modes: BTreeMap<_, _> = batch.iter().cloned().collect();
                let apply_modes = || {
                    let mut plan = planner.preview_scheduled_portraits(&modes)?;
                    plan.group_backup(&update);
                    let validate = || {
                        current().map_err(io::Error::other)?;
                        if let Some(observed) = &observed {
                            let ids = modes.keys().cloned().collect();
                            let fresh = self
                                .observe_review_portraits(settings, &ids)
                                .map_err(io::Error::other)?;
                            if fresh.copies != observed.copies
                                || !observed.evidence.confirms(&fresh.evidence)
                            {
                                return Err(io::Error::other(
                                    "Installation status changed. Try applying artwork again.",
                                ));
                            }
                        }
                        Ok(())
                    };
                    match &session {
                        Some(session) => planner.apply_scheduled_portraits_live(
                            &plan,
                            || session.verify(),
                            validate,
                        )?,
                        None => planner.apply_scheduled_portraits_closed(&plan, validate)?,
                    };
                    Ok::<_, io::Error>((plan.slots().len(), plan.plan().warnings().to_vec()))
                };
                let step = self.with_background_policy_lock(|| {
                    apply_modes().map_err(|error| error.to_string())
                });
                match step {
                    Ok((updated, warnings)) => {
                        outcome.updated += updated;
                        outcome.warnings.extend(warnings);
                    }
                    Err(error) if outcome.updated > 0 || outcome.pending_icons > 0 => {
                        outcome.warnings.push(error.to_string());
                        return Ok(outcome);
                    }
                    Err(error) => return Err(error.to_string()),
                }
            }
            progress(total, total);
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

    fn publish_asset_chunk(
        &self,
        planner: &ManagedProfile,
        settings: &Settings,
        session: Option<&LiveSteamSession>,
        games: &[(&StoreProductId, &BTreeSet<ArtworkSlot>)],
        expected_choices: &ExpectedChoices,
        update: &std::sync::Arc<sync2steam_steam::BackupUpdate>,
    ) -> Result<(usize, Vec<String>), ReviewError> {
        let mut choices = BTreeMap::new();
        let mut requests = Vec::new();
        let mut warnings = Vec::new();
        let mut bytes = 0;
        let portraits = games
            .iter()
            .filter(|(_, slots)| slots.contains(&ArtworkSlot::Portrait))
            .map(|(game, _)| game.to_string())
            .collect::<BTreeSet<_>>();
        let observed = (settings.grayscale_uninstalled_steam && !portraits.is_empty())
            .then(|| self.observe_review_portraits(settings, &portraits))
            .transpose()?;
        for (game, slots) in games {
            let grayscale = observed
                .as_ref()
                .and_then(|observed| observed.evidence.grayscale(game.as_str()))
                .or_else(|| (!settings.grayscale_uninstalled_steam).then_some(false));
            let mut artwork = Vec::new();
            for &slot in slots.iter().filter(|&&slot| slot != ArtworkSlot::Icon) {
                match self.artwork_choice_for_preferences(settings, game, slot)? {
                    Some(choice)
                        if expected_choices.get(&((*game).clone(), slot)) == Some(&choice.path) =>
                    {
                        match choice.load() {
                            Ok(asset) => {
                                bytes += asset.size();
                                if bytes > 128 * 1024 * 1024 {
                                    return Err(ReviewError::Capacity(
                                        "These images are too large to publish together.".into(),
                                    ));
                                }
                                choices.insert((*game, slot), choice.path);
                                artwork.push(asset.with_portrait_grayscale(grayscale));
                            }
                            Err(error) => warnings.push(error),
                        }
                    }
                    _ => warnings.push(format!(
                        "The saved {} changed. Choose it again.",
                        super::slot_name(slot)
                    )),
                }
            }
            if !artwork.is_empty() {
                requests.push(ChangeRequest::RefreshArtwork {
                    source_id: game.to_string(),
                    artwork,
                });
            }
        }
        if requests.is_empty() {
            return Ok((0, warnings));
        }
        let validate = || -> io::Result<()> {
            let profile = settings
                .steam_profile
                .ok_or_else(|| io::Error::other("Choose a Steam profile."))?;
            self.validate_art_profile(settings, profile)
                .map_err(io::Error::other)?;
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
        let updated = if let Some(session) = session {
            let mut plan = planner
                .preview_live_artwork(&requests, grayscale)
                .map_err(artwork_preview_error)?;
            plan.group_backup(update);
            warnings.extend_from_slice(plan.plan().warnings());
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
            plan.slots().len()
        } else {
            let mut plan = planner
                .preview_artwork_only(&requests, grayscale)
                .map_err(artwork_preview_error)?;
            plan.group_backup(update);
            warnings.extend_from_slice(plan.warnings());
            planner
                .apply_unified_with_check(&plan, &BTreeMap::new(), || {
                    validate()?;
                    validate_portraits()
                })
                .map_err(|error| ReviewError::Conflict(error.to_string()))?;
            plan.changes().iter().map(|game| game.artwork_changes).sum()
        };
        Ok((updated, warnings))
    }
}

fn artwork_preview_error(error: io::Error) -> ReviewError {
    if is_batch_limit(&error) {
        ReviewError::Capacity(error.to_string())
    } else {
        ReviewError::Conflict(error.to_string())
    }
}
