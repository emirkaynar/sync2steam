use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::PathBuf,
};

use sync2steam_steam::{
    ArtworkSlot, CachedReplacement, ChangeRequest, ChangedArtwork, ManagedProfile, ManagedShortcut,
    Plan,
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
    All,
    Game(String),
    Replace(Vec<CachedReplacement>),
}

const CHANGED: &str = "The listed artwork changed. Check visual cues again.";

impl CueRefresh {
    fn includes(&self, id: &str) -> bool {
        match self {
            Self::None => false,
            Self::All => true,
            Self::Game(game) => game == id,
            Self::Replace(items) => items.iter().any(|item| item.source_id() == id),
        }
    }
}

pub(crate) type PendingIcons = BTreeMap<String, PathBuf>;
type ExpectedChoices = BTreeMap<(StoreProductId, ArtworkSlot), PathBuf>;

#[derive(Default)]
pub(crate) struct ArtworkPublicationOutcome {
    pub updated: usize,
    pub pending_icons: usize,
    pub warnings: Vec<String>,
    pub replacements: Vec<CachedReplacement>,
    pub changed: Option<ChangedArtwork>,
}

struct AssetInputs<'a> {
    choices: &'a ExpectedChoices,
    managed: &'a BTreeMap<String, ManagedShortcut>,
    approval: Option<&'a ChangedArtwork>,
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
        if let Some(item) = approval
            && (!matches!(refresh, CueRefresh::None)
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
        let refresh_portrait_mode = !matches!(refresh, CueRefresh::None);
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
                    },
                    &update,
                )?;
                outcome.updated += chunk.updated;
                outcome.warnings.extend(chunk.warnings);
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
                    return Ok(outcome);
                }
                Err(error) => return Err(error),
            }
        }
        if refresh_portrait_mode {
            let entries: Vec<_> = planner
                .verified_managed()
                .map_err(|e| e.to_string())?
                .into_iter()
                .filter(|game| refresh.includes(&game.source_id))
                .collect();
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
                review_in_order(batch, &mut |bounded| {
                    let _cache = self.lock_artwork()?;
                    let mut requests = Vec::new();
                    let mut warnings = Vec::new();
                    for game in bounded {
                        let mut artwork = Vec::new();
                        for slot in [ArtworkSlot::Portrait, ArtworkSlot::Hero] {
                            if let Some(items) = replacements {
                                let Some(item) = items.iter().find(|item| {
                                    item.source_id() == game.source_id && item.slot() == slot
                                }) else {
                                    continue;
                                };
                                self.check_cached_choice(settings, item)?;
                                let asset = inputs
                                    .prepare(self, game, slot)?
                                    .ok_or_else(|| CHANGED.to_owned())?;
                                artwork
                                    .push(item.authorize(asset).map_err(|_| CHANGED.to_owned())?);
                                continue;
                            }
                            match inputs.prepare(self, game, slot) {
                                Ok(Some(asset)) => artwork.push(asset),
                                Ok(None) => {}
                                Err(e) => warnings
                                    .push(format!("Skipped {slot:?} for {}. {e}", game.title)),
                            }
                        }
                        if !artwork.is_empty() {
                            requests.push(ChangeRequest::RefreshArtwork {
                                source_id: game.source_id.clone(),
                                artwork,
                            });
                        }
                    }
                    if requests.is_empty() {
                        outcome.warnings.extend(warnings);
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
                    let record = |plan: &Plan| -> Result<(), ReviewError> {
                        if replacements.is_some() && !plan.warnings().is_empty() {
                            return Err(ReviewError::Conflict(CHANGED.into()));
                        }
                        outcome.warnings.extend(warnings);
                        for (warning, offer) in plan.artwork_warnings() {
                            if let Some(item) = offer
                                .filter(|item| self.check_cached_choice(settings, item).is_ok())
                            {
                                outcome.replacements.push(item.clone());
                            } else {
                                outcome.warnings.push(warning.to_owned());
                            }
                        }
                        Ok(())
                    };
                    if let Some(session) = &session {
                        let mut plan = planner
                            .preview_live_artwork(&requests, false)
                            .map_err(artwork_preview_error)?;
                        plan.group_backup(&update);
                        record(plan.plan())?;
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
                            outcome.updated += plan.slots().len();
                        }
                    } else {
                        let mut plan = planner
                            .preview_artwork_only(&requests, false)
                            .map_err(artwork_preview_error)?;
                        plan.group_backup(&update);
                        record(&plan)?;
                        let count: usize = plan.changes().iter().map(|g| g.artwork_changes).sum();
                        if !plan.files().is_empty() {
                            self.with_background_policy_lock(|| {
                                planner
                                    .apply_unified_with_check(&plan, &BTreeMap::new(), verify)
                                    .map_err(|e| e.to_string())
                            })?;
                            outcome.updated += count;
                        }
                    }
                    Ok(())
                })?;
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
        let warnings = &mut result.warnings;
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
            let title = &inputs.managed[game.as_str()].title;
            for &slot in slots.iter().filter(|&&slot| slot != ArtworkSlot::Icon) {
                match self.artwork_choice_for_preferences(settings, game, slot)? {
                    Some(choice)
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
                            Err(error) => warnings.push(format!("{title} · {slot:?} — {error}")),
                        }
                    }
                    _ => warnings.push(format!(
                        "{title} · The saved {} changed. Choose it again.",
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
            result.warnings.extend_from_slice(plan.warnings());
            if expected_choices.len() == 1 && inputs.approval.is_none() {
                result.changed = plan.changed_artwork().first().cloned();
            }
        };
        let updated = if let Some(session) = session {
            let mut plan = planner
                .preview_live_artwork(&requests, grayscale)
                .map_err(artwork_preview_error)?;
            plan.group_backup(update);
            record(plan.plan(), &mut result);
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
            record(&plan, &mut result);
            planner
                .apply_unified_with_check(&plan, &BTreeMap::new(), || {
                    validate()?;
                    validate_portraits()
                })
                .map_err(|error| ReviewError::Conflict(error.to_string()))?;
            plan.changes().iter().map(|game| game.artwork_changes).sum()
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
