use std::{
    cell::Cell,
    collections::BTreeSet,
    io,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use super::*;
use crate::{diagnostics::Event, platform::live_session::LiveSteamSession};

const PLAN_BUDGET: Duration = Duration::from_secs(25);
const BATCH: usize = 3;
const RENEW_CONSENT: &str = "Confirm background updates again in Settings → Background updates.";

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
            if policy.schema != SCHEMA {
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
                        source.set(Some(match &sources.epic {
                            EpicSource::Unavailable => "GOG",
                            _ => "Epic and GOG",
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
                BackgroundResult::Current => "Covers up to date",
                BackgroundResult::Applied => "Updated covers",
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
            return Ok(deferred(if policy.schema != SCHEMA {
                RENEW_CONSENT
            } else {
                "Confirm the Steam profile in Settings → Background updates."
            }));
        }
        if !settings.grayscale_uninstalled_steam {
            return Ok(deferred(
                "Scheduled checks are paused while grayscale covers are off.",
            ));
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
                    &scope,
                    consent,
                    &mut current,
                    started + PLAN_BUDGET,
                    select_client,
                    || {
                        session_allowed()
                            && task_matches(key, scheduler, consent)
                            && self.settings().is_ok_and(|current| {
                                scope.matches_settings(&current)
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
        scope: &Scope,
        consent: &Consent,
        check: &mut Diagnostics,
        deadline: Instant,
        select_client: impl FnOnce(&Scope) -> io::Result<ClientFence<'a>>,
        still_authorized: impl FnOnce() -> bool,
    ) -> BackgroundResult {
        use BackgroundResult::*;

        let Ok(planner) = self.planner_at(&scope.steam_root, scope.profile) else {
            return EvidenceUnavailable;
        };
        if planner.pending_recovery().unwrap_or(true) {
            return NeedsReview;
        }
        let Ok(entries) = self.background_shortcuts(&planner) else {
            return NeedsReview;
        };
        let target = Settings {
            steam_root: scope.steam_root.clone(),
            ..Settings::default()
        };
        let Ok(copies) = self.copy_preferences(&target, scope.profile) else {
            return EvidenceUnavailable;
        };
        let managed = entries
            .iter()
            .map(|entry| entry.source_id.as_str())
            .collect::<BTreeSet<_>>();
        let eligible = entries
            .iter()
            .filter(|entry| entry.has_owned_portrait && self.background_binding_matches(entry))
            .collect::<Vec<_>>();
        check.summary.skipped_portraits = entries.len() - eligible.len();
        if eligible.is_empty() {
            check
                .summary
                .detail
                .get_or_insert_with(|| "No eligible Sync2Steam portraits in this profile.".into());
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

        let mut candidates: Vec<_> = eligible
            .into_iter()
            .filter_map(|entry| {
                let grayscale = observed.grayscale(&entry.source_id)?;
                (grayscale != entry.grayscale_portrait).then_some((entry, grayscale))
            })
            .collect();
        candidates.sort_unstable_by_key(|(entry, _)| &entry.source_id);
        check.summary.pending = candidates.len();
        if candidates.is_empty() {
            return if check.summary.unknown == 0 {
                Current
            } else {
                EvidenceUnavailable
            };
        }
        if Instant::now() >= deadline {
            return Deferred;
        }
        let Ok(client) = select_client(scope) else {
            return ClientUnverified;
        };
        let first = check.cursor.as_ref().map_or(0, |cursor| {
            candidates.partition_point(|(entry, _)| &entry.source_id <= cursor)
        });
        let batch: Vec<_> = candidates
            .iter()
            .cycle()
            .skip(first)
            .take(candidates.len().min(BATCH))
            .copied()
            .collect();
        check.cursor = batch.last().map(|(entry, _)| entry.source_id.clone());
        let modes = batch
            .iter()
            .map(|(entry, grayscale)| (entry.source_id.clone(), *grayscale))
            .collect();
        let plan = match planner.preview_scheduled_portraits(&modes) {
            Ok(plan) => plan,
            Err(_) => return blocked(&planner),
        };
        let batch_skips = plan.plan().warnings().len();
        check.summary.skipped_portraits += batch_skips;
        check.summary.pending -= batch_skips.min(batch.len());
        if plan.slots().is_empty() {
            return if check.summary.pending > 0 {
                Deferred
            } else if check.summary.unknown > 0 {
                EvidenceUnavailable
            } else {
                Current
            };
        }

        let ids = batch
            .iter()
            .map(|(entry, _)| entry.source_id.clone())
            .collect();
        let Ok(Some(_consent_lock)) = self.background_lock("policy.lock") else {
            return Deferred;
        };
        let Ok(policy) = self.read_background_policy() else {
            return Deferred;
        };
        if policy.schema != SCHEMA
            || policy.revision != check.revision
            || policy.consent.as_ref() != Some(consent)
        {
            return Off;
        }
        let before_commit = || {
            if Instant::now() >= deadline
                || !scope.pinned()
                || batch
                    .iter()
                    .any(|(entry, _)| !self.background_binding_matches(entry))
                || !self
                    .copy_preferences(&target, scope.profile)
                    .is_ok_and(|latest| latest == copies)
                || !observed.confirms(&scope.sources.observe(&ids, &managed, &copies, deadline))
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
        let outcome = match client {
            ClientFence::Live(fence) => {
                planner.apply_scheduled_portraits_live(&plan, fence, before_commit)
            }
            #[cfg(not(test))]
            ClientFence::Closed => planner.apply_scheduled_portraits_closed(&plan, before_commit),
            #[cfg(test)]
            ClientFence::Closed => {
                planner.apply_scheduled_portraits_closed_fixture(&plan, &|| Ok(()), before_commit)
            }
        };
        match outcome {
            Ok(outcome) if outcome.files_changed > 0 => {
                check.summary.pending = check.summary.pending.saturating_sub(plan.slots().len());
                check.summary.updated_portraits = plan.slots().len();
                Applied
            }
            Ok(_) => Deferred,
            Err(_) => blocked(&planner),
        }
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
        detail: None,
    }
}

fn deferred(detail: &str) -> BackgroundSummary {
    BackgroundSummary {
        detail: Some(detail.into()),
        ..summary(BackgroundResult::Deferred)
    }
}
