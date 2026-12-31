use std::{
    cell::Cell,
    collections::BTreeSet,
    io,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use super::*;
use crate::{diagnostics::Event, platform::live_session::LiveSteamSession};
use sync2steam_steam::{
    ArtworkSlot, ArtworkSource, ChangeRequest, LiveArtworkPlan, ScheduledPortraitPlan,
};

const PLAN_BUDGET: Duration = Duration::from_secs(25);
const BATCH: usize = 3;
const RENEW_CONSENT: &str = "Confirm background updates again in Settings → Background updates.";
const EXPAND_CONSENT: &str = "Turn on Update Steam artwork automatically in Settings → Background updates to refresh badged portraits.";

enum PreparedArtwork {
    Portraits(ScheduledPortraitPlan),
    Cues(LiveArtworkPlan),
}

struct CheckTarget<'a> {
    scope: &'a Scope,
    policy: &'a Policy,
    settings: &'a Settings,
}

#[derive(Clone, Copy)]
struct Candidate<'a> {
    entry: &'a ManagedShortcut,
    grayscale: bool,
    uses_cues: bool,
}

impl PreparedArtwork {
    fn slots(&self) -> &[sync2steam_steam::LiveArtworkChange] {
        match self {
            Self::Portraits(plan) => plan.slots(),
            Self::Cues(plan) => plan.slots(),
        }
    }
}

pub(super) enum ClientFence<'a> {
    Closed,
    Live(Box<dyn Fn() -> io::Result<()> + 'a>),
}

impl Workspace {
    pub fn check_background_now(&self) -> Result<BackgroundSummary, String> {
        let policy = self.read_background_policy().inspect_err(|_| {
            self.log(Event::BackgroundCheck {
                source: None,
                result: "Could not read background settings",
                detail: None,
                pending: 0,
                unknown: 0,
                skipped_portraits: 0,
                updated_portraits: 0,
            })
        })?;
        if policy.consent.is_none() {
            return Ok(summary(BackgroundResult::Off));
        }
        let source = Cell::new(None);
        let result = (|| {
            if !policy.supported() {
                return Ok(deferred(RENEW_CONSENT));
            }
            self.check_background_observing(
                &TaskKey::for_user()?,
                &task_scheduler::WindowsScheduler,
                task_scheduler::on_ac_power(),
                task_scheduler::session_unlocked,
                |settings| {
                    let sources = Sources::for_settings(settings);
                    if source.get().is_none() {
                        source.set(Some(match (&sources.epic, sources.xbox_enabled) {
                            (EpicSource::Unavailable, true) => "GOG and Xbox",
                            (EpicSource::Unavailable, false) => "GOG",
                            (_, true) => "Epic, GOG and Xbox",
                            (_, false) => "Epic and GOG",
                        }));
                    }
                    sources
                },
                |scope| {
                    let session = LiveSteamSession::open(&scope.steam_root, scope.profile)?;
                    Ok(match session {
                        Some(session) => ClientFence::Live(Box::new(move || session.verify())),
                        None => ClientFence::Closed,
                    })
                },
            )
        })();
        let check = result.as_ref().ok();
        self.log(Event::BackgroundCheck {
            source: source.get(),
            result: check.map_or("Failed", |check| match check.result {
                BackgroundResult::Current => "Artwork up to date",
                BackgroundResult::Applied => "Updated artwork",
                BackgroundResult::ClientUnverified => "Could not verify the active Steam profile",
                BackgroundResult::EvidenceUnavailable => "Could not confirm installation status",
                BackgroundResult::Deferred => "Check deferred",
                BackgroundResult::NeedsReview => "Steam changes need review",
                BackgroundResult::Off => "Background checks are off",
                BackgroundResult::Busy => "Another check is running",
            }),
            detail: check.and_then(|check| check.detail.clone()),
            pending: check.map_or(0, |check| check.pending),
            unknown: check.map_or(0, |check| check.unknown),
            skipped_portraits: check.map_or(0, |check| check.skipped_portraits),
            updated_portraits: check.map_or(0, |check| check.updated_portraits),
        });
        result
    }

    #[cfg(test)]
    pub(super) fn check_background_with<'a>(
        &self,
        key: &TaskKey,
        scheduler: &impl TaskSchedulerBackend,
        on_ac_power: bool,
        select_client: impl FnOnce(&Scope) -> io::Result<ClientFence<'a>>,
    ) -> Result<BackgroundSummary, String> {
        self.check_background_from(
            key,
            scheduler,
            on_ac_power,
            EpicSource::for_settings,
            select_client,
        )
    }

    #[cfg(test)]
    pub(super) fn check_background_from<'a>(
        &self,
        key: &TaskKey,
        scheduler: &impl TaskSchedulerBackend,
        on_ac_power: bool,
        locate_epic: impl Fn(&Settings) -> EpicSource,
        select_client: impl FnOnce(&Scope) -> io::Result<ClientFence<'a>>,
    ) -> Result<BackgroundSummary, String> {
        self.check_background_observing(
            key,
            scheduler,
            on_ac_power,
            || true,
            |settings| Sources {
                xbox_enabled: false,
                epic: locate_epic(settings),
                gog: None,
            },
            select_client,
        )
    }

    pub(super) fn check_background_observing<'a>(
        &self,
        key: &TaskKey,
        scheduler: &impl TaskSchedulerBackend,
        on_ac_power: bool,
        session_unlocked: impl Fn() -> bool,
        locate: impl Fn(&Settings) -> Sources,
        select_client: impl FnOnce(&Scope) -> io::Result<ClientFence<'a>>,
    ) -> Result<BackgroundSummary, String> {
        let Some(_run) = self.background_lock("run.lock")? else {
            return Ok(summary(BackgroundResult::Busy));
        };
        let started = Instant::now();
        let policy = self.read_background_policy()?;
        let Some(consent) = &policy.consent else {
            return Ok(summary(BackgroundResult::Off));
        };
        let settings = self.settings()?;
        if !policy.authorizes(consent, &settings) {
            return Ok(deferred(if !policy.supported() {
                RENEW_CONSENT
            } else {
                "Confirm the Steam profile in Settings → Background updates."
            }));
        }
        if !artwork_enabled(&settings, policy.expanded()) {
            return Ok(deferred(if policy.expanded() {
                "Scheduled checks are paused while visual cues are off."
            } else {
                "Scheduled checks are paused while grayscale covers are off."
            }));
        }
        if !consent.schedule.on_battery && !on_ac_power {
            return Ok(deferred(
                "Checks are set to run on AC power. Plug in or allow checks on battery.",
            ));
        }
        let session_allowed = || consent.schedule.while_locked || session_unlocked();
        if !session_allowed() {
            return Ok(deferred("Waiting for an unlocked Windows session."));
        }
        if !task_matches(key, scheduler, consent) {
            return Ok(deferred(
                "Repair the schedule in Settings → Background updates.",
            ));
        }
        let previous = self.background_diagnostics(policy.revision)?;
        let mut current = Diagnostics {
            revision: policy.revision,
            cursor: previous.as_ref().and_then(|last| last.cursor.clone()),
            summary: summary(BackgroundResult::Current),
        };
        current.summary.last_applied = previous.and_then(|last| last.summary.last_applied);
        current.summary.result =
            match Scope::from_sources(&settings, consent.scope.profile, locate(&settings)) {
                Ok(scope) => self.perform_check(
                    CheckTarget {
                        scope: &scope,
                        policy: &policy,
                        settings: &settings,
                    },
                    &mut current,
                    started + PLAN_BUDGET,
                    select_client,
                    || {
                        session_allowed()
                            && task_matches(key, scheduler, consent)
                            && self.settings().is_ok_and(|current| {
                                current == settings
                                    && scope.matches_settings(&current)
                                    && Scope::from_sources(
                                        &current,
                                        scope.profile,
                                        locate(&current),
                                    )
                                    .is_ok_and(|fresh| fresh == scope)
                            })
                    },
                ),
                Err(_) => BackgroundResult::EvidenceUnavailable,
            };
        current.summary.duration_ms = started.elapsed().as_millis().try_into().unwrap_or(u64::MAX);
        if current.summary.result == BackgroundResult::Applied {
            current.summary.last_applied = Some(timestamp());
        }
        state::write_json(&self.background_dir().join("last-check.json"), &current)
            .map_err(|_| "Could not save background check results.")?;
        Ok(current.summary)
    }

    fn perform_check<'a>(
        &self,
        target: CheckTarget<'_>,
        check: &mut Diagnostics,
        deadline: Instant,
        select_client: impl FnOnce(&Scope) -> io::Result<ClientFence<'a>>,
        still_authorized: impl FnOnce() -> bool,
    ) -> BackgroundResult {
        use BackgroundResult::*;

        let CheckTarget {
            scope,
            policy,
            settings,
        } = target;
        let Ok(planner) = self.planner_at(&scope.steam_root, scope.profile) else {
            return EvidenceUnavailable;
        };
        if planner.pending_recovery().unwrap_or(true) {
            return NeedsReview;
        }
        let Ok(entries) = self.background_shortcuts(&planner) else {
            return NeedsReview;
        };
        let Ok(copies) = self.copy_preferences(settings, scope.profile) else {
            return EvidenceUnavailable;
        };
        // An unresolved binding still counts as a separately managed copy.
        // Missing verification alone cannot change which store supplies evidence.
        let Ok(managed) = planner.recorded_source_ids() else {
            return NeedsReview;
        };
        let managed = managed.iter().map(String::as_str).collect::<BTreeSet<_>>();
        let eligible = entries
            .iter()
            .filter(|entry| {
                (entry.has_owned_portrait || (policy.expanded() && owns_hero(entry)))
                    && self.background_binding_matches(entry)
            })
            .collect::<Vec<_>>();
        check.summary.skipped_portraits = entries.len()
            - eligible
                .iter()
                .filter(|entry| entry.has_owned_portrait)
                .count();
        if policy.expanded() {
            check.summary.skipped_heroes = entries.iter().filter(|entry| owns_hero(entry)).count()
                - eligible.iter().filter(|entry| owns_hero(entry)).count();
        }
        if eligible.is_empty() {
            check.summary.detail.get_or_insert_with(|| {
                if policy.expanded() {
                    "No eligible Sync2Steam artwork in this profile.".into()
                } else {
                    "No eligible Sync2Steam portraits in this profile.".into()
                }
            });
            return Current;
        }
        let ids = eligible
            .iter()
            .map(|entry| entry.source_id.clone())
            .collect();
        let observed = scope.sources.observe(&ids, &managed, &copies, deadline);
        check.summary.unknown = observed
            .modes
            .values()
            .filter(|status| status.is_none())
            .count();

        let hidden = if policy.expanded() {
            let Ok(hidden) = self.hidden_badges(settings, scope.profile) else {
                return Deferred;
            };
            hidden
        } else {
            BTreeSet::new()
        };
        let mut candidates: Vec<_> = eligible
            .into_iter()
            .filter_map(|entry| {
                let grayscale = observed.grayscale(&entry.source_id)?;
                if policy.expanded() {
                    let slots =
                        crate::artwork::cues::pending_slots(settings, entry, &observed, &hidden);
                    check.summary.pending_portraits +=
                        usize::from(slots.contains(&ArtworkSlot::Portrait));
                    check.summary.pending_heroes += usize::from(slots.contains(&ArtworkSlot::Hero));
                    let portrait_cues = settings.visual_cues.portrait;
                    // Older portraits may only have a verified Steam file and its
                    // retained original. Grayscale can still use that write path.
                    let grayscale_only = slots.len() == 1
                        && slots.contains(&ArtworkSlot::Portrait)
                        && !entry.artwork.contains_key(&ArtworkSlot::Portrait)
                        && (hidden.contains(&entry.source_id)
                            || !(portrait_cues.status || portrait_cues.stores));
                    return (!slots.is_empty()).then_some(Candidate {
                        entry,
                        grayscale,
                        uses_cues: !grayscale_only,
                    });
                }
                if grayscale == entry.grayscale_portrait {
                    return None;
                }
                if entry
                    .artwork
                    .get(&ArtworkSlot::Portrait)
                    .is_some_and(|meta| {
                        matches!(meta.source, ArtworkSource::Fallback { .. })
                            || meta.spec.status.is_some()
                            || !meta.spec.stores.is_empty()
                    })
                {
                    check.summary.skipped_portraits += 1;
                    check.summary.detail = Some(EXPAND_CONSENT.into());
                    return None;
                }
                Some(Candidate {
                    entry,
                    grayscale,
                    uses_cues: entry.artwork.contains_key(&ArtworkSlot::Portrait),
                })
            })
            .collect();
        candidates.sort_unstable_by_key(|candidate| &candidate.entry.source_id);
        if !policy.expanded() {
            check.summary.pending_portraits = candidates.len();
        }
        check.summary.pending = check.summary.pending_portraits + check.summary.pending_heroes;
        if candidates.is_empty() {
            return if check.summary.detail.is_some() {
                Deferred
            } else if check.summary.unknown == 0 {
                Current
            } else {
                EvidenceUnavailable
            };
        }
        if Instant::now() >= deadline {
            return Deferred;
        }
        let first = check.cursor.as_ref().map_or(0, |cursor| {
            candidates.partition_point(|candidate| &candidate.entry.source_id <= cursor)
        });
        let uses_cues = candidates[first % candidates.len()].uses_cues;
        let batch: Vec<_> = candidates
            .iter()
            .cycle()
            .skip(first)
            .take(candidates.len().min(BATCH))
            .take_while(|candidate| candidate.uses_cues == uses_cues)
            .copied()
            .collect();
        check.cursor = batch
            .last()
            .map(|candidate| candidate.entry.source_id.clone());
        let Ok(_cache_lock) = uses_cues.then(|| self.lock_artwork()).transpose() else {
            return Deferred;
        };
        let mut prepared_assets = Vec::new();
        let (requested_portraits, requested_heroes, prepared) = if uses_cues {
            let mut cue_settings = settings.clone();
            if !policy.expanded() {
                cue_settings.visual_cues = Default::default();
            }
            let inputs = crate::artwork::cues::CueInputs {
                planner: &planner,
                settings: &cue_settings,
                evidence: &observed,
                hidden: &hidden,
                scheduled: true,
            };
            let mut preparation_failed = false;
            let mut requested_portraits = 0;
            let mut requested_heroes = 0;
            let mut requests = Vec::new();
            for Candidate { entry, .. } in &batch {
                let slots = if policy.expanded() {
                    crate::artwork::cues::pending_slots(settings, entry, &observed, &hidden)
                } else {
                    BTreeSet::from([ArtworkSlot::Portrait])
                };
                let mut artwork = Vec::new();
                for slot in slots {
                    if Instant::now() >= deadline {
                        return Deferred;
                    }
                    if let Ok(Some(asset)) = inputs.prepare(self, entry, slot) {
                        prepared_assets.push((&entry.source_id, slot, asset.clone()));
                        artwork.push(asset);
                        requested_portraits += usize::from(slot == ArtworkSlot::Portrait);
                        requested_heroes += usize::from(slot == ArtworkSlot::Hero);
                    } else {
                        preparation_failed = true;
                        if slot == ArtworkSlot::Portrait {
                            check.summary.skipped_portraits += 1;
                            check.summary.pending_portraits -= 1;
                        } else {
                            check.summary.skipped_heroes += 1;
                            check.summary.pending_heroes -= 1;
                        }
                        check.summary.pending -= 1;
                    }
                }
                if !artwork.is_empty() {
                    requests.push(ChangeRequest::RefreshArtwork {
                        source_id: entry.source_id.clone(),
                        artwork,
                    });
                }
            }
            if requests.is_empty() {
                if preparation_failed {
                    check
                        .summary
                        .detail
                        .get_or_insert_with(|| "Some owned artwork could not be refreshed.".into());
                }
                return no_changes(check);
            }
            let result = if policy.expanded() {
                planner.preview_scheduled_cues(&requests)
            } else {
                planner.preview_scheduled_grayscale_cues(&requests)
            };
            (
                requested_portraits,
                requested_heroes,
                result.map(PreparedArtwork::Cues),
            )
        } else {
            let modes = batch
                .iter()
                .map(|candidate| (candidate.entry.source_id.clone(), candidate.grayscale))
                .collect();
            let result = planner.preview_scheduled_portraits(&modes);
            (batch.len(), 0, result.map(PreparedArtwork::Portraits))
        };
        let plan = match prepared {
            Ok(plan) => plan,
            Err(_) => return blocked(&planner),
        };
        let portraits = plan
            .slots()
            .iter()
            .filter(|change| change.slot == ArtworkSlot::Portrait)
            .count();
        let heroes = plan
            .slots()
            .iter()
            .filter(|change| change.slot == ArtworkSlot::Hero)
            .count();
        let skipped_portraits = requested_portraits.saturating_sub(portraits);
        let skipped_heroes = requested_heroes.saturating_sub(heroes);
        check.summary.skipped_portraits += skipped_portraits;
        check.summary.skipped_heroes += skipped_heroes;
        check.summary.pending_portraits -= skipped_portraits;
        check.summary.pending_heroes -= skipped_heroes;
        check.summary.pending = check.summary.pending_portraits + check.summary.pending_heroes;
        if plan.slots().is_empty() {
            if skipped_portraits + skipped_heroes > 0 {
                check.summary.detail.get_or_insert_with(|| {
                    "Some owned artwork is missing or has changed in Steam.".into()
                });
            }
            return no_changes(check);
        }
        let ids = plan
            .slots()
            .iter()
            .map(|change| change.source_id.clone())
            .collect::<BTreeSet<_>>();
        let planned_cue_sources: Vec<_> = prepared_assets
            .into_iter()
            .filter(|(source_id, slot, _)| {
                plan.slots()
                    .iter()
                    .any(|change| &change.source_id == *source_id && change.slot == *slot)
            })
            .map(|(source_id, _, asset)| ChangeRequest::RefreshArtwork {
                source_id: source_id.clone(),
                artwork: vec![asset],
            })
            .collect();
        let Ok(client) = select_client(scope) else {
            return ClientUnverified;
        };

        let Ok(Some(_consent_lock)) = self.background_lock("policy.lock") else {
            return Deferred;
        };
        let Ok(latest) = self.read_background_policy() else {
            return Deferred;
        };
        if latest.schema != policy.schema
            || latest.revision != check.revision
            || latest.consent != policy.consent
        {
            return Off;
        }
        let before_commit = || {
            let fresh_managed = planner.recorded_source_ids()?;
            let fresh_managed = fresh_managed.iter().map(String::as_str).collect();
            if Instant::now() >= deadline
                || !scope.pinned()
                || self.verify_cue_sources(&planned_cue_sources).is_err()
                || batch.iter().any(|Candidate { entry, .. }| {
                    ids.contains(&entry.source_id) && !self.background_binding_matches(entry)
                })
                || !self
                    .copy_preferences(settings, scope.profile)
                    .is_ok_and(|latest| latest == copies)
                || (policy.expanded()
                    && !self
                        .hidden_badges(settings, scope.profile)
                        .is_ok_and(|latest| latest == hidden))
                || !observed.confirms(&scope.sources.observe(
                    &ids,
                    &fresh_managed,
                    &copies,
                    deadline,
                ))
                || !still_authorized()
                || Instant::now() >= deadline
                || !scope.pinned()
            {
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "background evidence changed",
                ));
            }
            Ok(())
        };
        let outcome = match (client, plan) {
            (ClientFence::Live(fence), PreparedArtwork::Portraits(plan)) => {
                planner.apply_scheduled_portraits_live(&plan, fence, before_commit)
            }
            (ClientFence::Live(fence), PreparedArtwork::Cues(plan)) => {
                planner.apply_live_artwork_with_check(&plan, fence, before_commit)
            }
            #[cfg(not(test))]
            (ClientFence::Closed, PreparedArtwork::Portraits(plan)) => {
                planner.apply_scheduled_portraits_closed(&plan, before_commit)
            }
            #[cfg(not(test))]
            (ClientFence::Closed, PreparedArtwork::Cues(plan)) => {
                planner.apply_scheduled_cues_closed(&plan, before_commit)
            }
            #[cfg(test)]
            (ClientFence::Closed, PreparedArtwork::Portraits(plan)) => {
                planner.apply_scheduled_portraits_closed_fixture(&plan, &|| Ok(()), before_commit)
            }
            #[cfg(test)]
            (ClientFence::Closed, PreparedArtwork::Cues(plan)) => {
                planner.apply_scheduled_cues_closed_fixture(&plan, &|| Ok(()), before_commit)
            }
        };
        match outcome {
            Ok(outcome) if outcome.files_changed > 0 => {
                check.summary.pending_portraits =
                    check.summary.pending_portraits.saturating_sub(portraits);
                check.summary.pending_heroes = check.summary.pending_heroes.saturating_sub(heroes);
                check.summary.pending =
                    check.summary.pending_portraits + check.summary.pending_heroes;
                check.summary.updated_portraits = portraits;
                check.summary.updated_heroes = heroes;
                Applied
            }
            Ok(_) => Deferred,
            Err(_) => blocked(&planner),
        }
    }
}

pub(super) fn owns_hero(entry: &ManagedShortcut) -> bool {
    entry.artwork.contains_key(&ArtworkSlot::Hero)
        || entry.clean_artwork_digests.contains_key(&ArtworkSlot::Hero)
}

fn no_changes(check: &Diagnostics) -> BackgroundResult {
    if check.summary.pending > 0 || check.summary.detail.is_some() {
        BackgroundResult::Deferred
    } else if check.summary.unknown > 0 {
        BackgroundResult::EvidenceUnavailable
    } else {
        BackgroundResult::Current
    }
}

fn blocked(planner: &ManagedProfile) -> BackgroundResult {
    if planner.pending_recovery().unwrap_or(true) {
        BackgroundResult::NeedsReview
    } else {
        BackgroundResult::Deferred
    }
}

fn timestamp() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn summary(result: BackgroundResult) -> BackgroundSummary {
    BackgroundSummary {
        result,
        last_checked: timestamp(),
        last_applied: None,
        pending: 0,
        unknown: 0,
        duration_ms: 0,
        skipped_portraits: 0,
        updated_portraits: 0,
        pending_portraits: 0,
        pending_heroes: 0,
        skipped_heroes: 0,
        updated_heroes: 0,
        detail: None,
    }
}

fn deferred(detail: &str) -> BackgroundSummary {
    BackgroundSummary {
        detail: Some(detail.into()),
        ..summary(BackgroundResult::Deferred)
    }
}
