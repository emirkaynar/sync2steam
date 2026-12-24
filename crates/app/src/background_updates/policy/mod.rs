use std::{
    fs::{self, File, OpenOptions, TryLockError},
    path::PathBuf,
};

use serde::{Deserialize, Serialize};
use sync2steam_steam::{Installation, ManagedProfile, ManagedShortcut};
use sync2steam_stores::epic;

use crate::{
    artwork::portrait_installation::Sources, epic_source::EpicSource, gog_source,
    launch::current_dispatcher, settings::Settings, state, workspace::Workspace,
};

use super::{BackgroundCadence, BackgroundSchedule, BackgroundState};

mod installation_check;
mod task_scheduler;
const LEGACY_SCHEMA: u32 = 1;
const PORTRAIT_SCHEMA: u32 = 2;
const CUE_SCHEMA: u32 = 3;

fn artwork_enabled(settings: &Settings, expanded: bool) -> bool {
    settings.grayscale_uninstalled_steam || (expanded && settings.visual_cues.enabled())
}

impl BackgroundCadence {
    fn interval(self) -> &'static str {
        match self {
            Self::FiveMinutes => "PT5M",
            Self::FifteenMinutes => "PT15M",
            Self::ThirtyMinutes => "PT30M",
            Self::Hourly => "PT1H",
            Self::FourHours => "PT4H",
        }
    }
}

#[derive(Clone)]
pub struct BackgroundReview {
    pub profile: u32,
    pub steam_root: PathBuf,
    pub schedule: BackgroundSchedule,
    pub eligible_games: usize,
    expanded: bool,
    scope: Scope,
    executable: PathBuf,
}

pub struct BackgroundStatus {
    pub state: BackgroundState,
    pub task_name: String,
    pub schedule: Option<BackgroundSchedule>,
    pub summary: Option<BackgroundSummary>,
    pub expanded: bool,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum BackgroundResult {
    Current,
    Applied,
    #[serde(alias = "SteamOpen")]
    ClientUnverified,
    EvidenceUnavailable,
    Deferred,
    NeedsReview,
    Off,
    Busy,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct BackgroundSummary {
    pub result: BackgroundResult,
    pub last_checked: u64,
    pub last_applied: Option<u64>,
    pub pending: usize,
    pub unknown: usize,
    pub duration_ms: u64,
    pub skipped_portraits: usize,
    #[serde(default)]
    pub updated_portraits: usize,
    #[serde(default)]
    pub pending_portraits: usize,
    #[serde(default)]
    pub pending_heroes: usize,
    #[serde(default)]
    pub skipped_heroes: usize,
    #[serde(default)]
    pub updated_heroes: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl BackgroundSummary {
    pub fn message(&self) -> &str {
        self.detail.as_deref().unwrap_or(match self.result {
            BackgroundResult::Current => "Steam artwork is up to date.",
            BackgroundResult::Applied => "Updated Steam artwork. Steam controls when it appears.",
            BackgroundResult::ClientUnverified => {
                "Open the selected Steam profile or exit Steam, then try again."
            }
            BackgroundResult::EvidenceUnavailable => {
                "Could not confirm installation status. Existing covers were kept."
            }
            BackgroundResult::Deferred => {
                "Could not complete this check. Try again or check Settings → Background updates."
            }
            BackgroundResult::NeedsReview => {
                "Open Settings → Advanced to review the blocked Steam update."
            }
            BackgroundResult::Off => {
                "Background updates are off. Enable them in Settings → Background updates."
            }
            BackgroundResult::Busy => "A background check is already running.",
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Scope {
    steam_root: PathBuf,
    steam_id: (u32, u64),
    sources: Sources,
    profile: u32,
    profile_id: (u32, u64),
    config_id: (u32, u64),
    epic_data_id: Option<(u32, u64)>,
    gog_data_id: Option<(u32, u64)>,
}

impl Scope {
    fn from_sources(
        settings: &Settings,
        profile: u32,
        mut sources: Sources,
    ) -> Result<Self, String> {
        let steam_root = &settings.steam_root;
        let directory = steam_root.join("userdata").join(profile.to_string());
        let epic_data_id = directory_identity(sources.epic.directory());
        let gog_root = sources
            .gog
            .as_ref()
            .and_then(gog_source::PortraitSource::directory);
        let gog_data_id = directory_identity(gog_root);
        if epic_data_id.is_none() {
            sources.epic = EpicSource::Unavailable;
        }
        if gog_root.is_some() && gog_data_id.is_none() {
            sources.gog = None;
        }
        Ok(Self {
            steam_root: steam_root.clone(),
            steam_id: task_scheduler::directory_identity(steam_root)?,
            sources,
            profile,
            profile_id: task_scheduler::directory_identity(&directory)?,
            config_id: task_scheduler::directory_identity(&directory.join("config"))?,
            epic_data_id,
            gog_data_id,
        })
    }

    fn matches_settings(&self, settings: &Settings) -> bool {
        settings.steam_profile == Some(self.profile) && settings.steam_root == self.steam_root
    }

    fn pinned(&self) -> bool {
        let profile = self
            .steam_root
            .join("userdata")
            .join(self.profile.to_string());
        task_scheduler::directory_identity(&self.steam_root)
            .is_ok_and(|identity| identity == self.steam_id)
            && task_scheduler::directory_identity(&profile)
                .is_ok_and(|identity| identity == self.profile_id)
            && task_scheduler::directory_identity(&profile.join("config"))
                .is_ok_and(|identity| identity == self.config_id)
            && directory_identity(self.sources.epic.directory()) == self.epic_data_id
            && directory_identity(
                self.sources
                    .gog
                    .as_ref()
                    .and_then(gog_source::PortraitSource::directory),
            ) == self.gog_data_id
    }
}

fn directory_identity(path: Option<&std::path::Path>) -> Option<(u32, u64)> {
    path.and_then(|path| task_scheduler::directory_identity(path).ok())
}

// Earlier policies included paths and filesystem IDs in this object. Serde
// accepts those fields for compatibility, but only the profile grants consent.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
struct ConsentScope {
    profile: u32,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
struct Consent {
    scope: ConsentScope,
    executable: PathBuf,
    schedule: BackgroundSchedule,
    task_digest: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Policy {
    schema: u32,
    revision: u64,
    consent: Option<Consent>,
    cleanup_required: bool,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            schema: PORTRAIT_SCHEMA,
            revision: 0,
            consent: None,
            cleanup_required: false,
        }
    }
}

impl Policy {
    fn supported(&self) -> bool {
        matches!(self.schema, PORTRAIT_SCHEMA | CUE_SCHEMA)
    }

    fn expanded(&self) -> bool {
        self.schema == CUE_SCHEMA
    }

    fn authorizes(&self, consent: &Consent, settings: &Settings) -> bool {
        self.supported() && settings.steam_profile == Some(consent.scope.profile)
    }
}

#[derive(Clone, Deserialize, Serialize)]
struct Diagnostics {
    revision: u64,
    cursor: Option<String>,
    summary: BackgroundSummary,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Task {
    owner: String,
    digest: String,
    enabled: bool,
}

struct TaskRegistration<'a> {
    name: &'a str,
    owner: &'a str,
    sid: &'a str,
    exe: &'a str,
    schedule: BackgroundSchedule,
}

trait TaskSchedulerBackend {
    fn read(&self, name: &str) -> Result<Option<Task>, String>;
    fn register(&self, task: &TaskRegistration<'_>, replace: bool) -> Result<Task, String>;
    fn delete(&self, name: &str, owner: &str) -> Result<(), String>;
}

struct TaskKey {
    name: String,
    owner: String,
    sid: String,
}

impl TaskKey {
    fn for_user() -> Result<Self, String> {
        let sid = task_scheduler::user_sid()?;
        let digest = state::hash(sid.as_bytes());
        Ok(Self {
            name: format!("Sync2Steam Background Updates {}", &digest[..16]),
            owner: format!("Sync2Steam.BackgroundUpdates.{digest}"),
            sid,
        })
    }

    fn match_task(&self, task: &Task, consent: &Consent) -> bool {
        task.owner == self.owner && task.enabled && task.digest == consent.task_digest
    }
}

impl Workspace {
    fn background_dir(&self) -> PathBuf {
        self.root.join("background")
    }

    fn read_background_policy(&self) -> Result<Policy, String> {
        let policy: Policy = state::read_json(&self.background_dir().join("policy.json"))
            .map_err(|_| "Read background policy: invalid or unavailable local state.")?
            .unwrap_or_default();
        if !policy.supported() && policy.schema != LEGACY_SCHEMA {
            return Err("This background policy needs confirmation in this version.".into());
        }
        Ok(policy)
    }

    fn save_background_policy(&self, policy: &Policy) -> Result<(), String> {
        state::write_json(&self.background_dir().join("policy.json"), policy)
            .map_err(|_| "Could not save the background policy.".into())
    }

    fn background_diagnostics(&self, revision: u64) -> Result<Option<Diagnostics>, String> {
        let diagnostics: Option<Diagnostics> = state::read_json(
            &self.background_dir().join("last-check.json"),
        )
        .map_err(|_| "Read background check results: invalid or unavailable local state.")?;
        Ok(diagnostics.filter(|last| last.revision == revision))
    }

    fn background_lock_file(&self, name: &str) -> Result<File, String> {
        let directory = self.background_dir();
        let path = directory.join(name);
        state::safe_path(&path)
            .and_then(|_| fs::create_dir_all(&directory))
            .and_then(|_| state::safe_path(&path))
            .map_err(|_| "Cannot access background update state.")?;
        OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)
            .map_err(|_| "Cannot open the background update lock.".into())
    }

    fn background_lock(&self, name: &str) -> Result<Option<File>, String> {
        let file = self.background_lock_file(name)?;
        match file.try_lock() {
            Ok(()) => Ok(Some(file)),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(_) => Err("Cannot acquire the background update lock.".into()),
        }
    }

    pub(crate) fn with_background_policy_lock<T>(
        &self,
        operation: impl FnOnce() -> Result<T, String>,
    ) -> Result<T, String> {
        let _lock = self.background_lock("policy.lock")?.ok_or(
            "A background update is entering or finishing a Steam transaction. Try again shortly.",
        )?;
        operation()
    }

    pub fn background_review(
        &self,
        settings: &Settings,
        profile: u32,
        schedule: BackgroundSchedule,
    ) -> Result<BackgroundReview, String> {
        self.review_background_artwork(settings, profile, schedule, false)
    }

    pub fn background_cue_review(
        &self,
        settings: &Settings,
        profile: u32,
        schedule: BackgroundSchedule,
    ) -> Result<BackgroundReview, String> {
        self.review_background_artwork(settings, profile, schedule, true)
    }

    fn review_background_artwork(
        &self,
        settings: &Settings,
        profile: u32,
        schedule: BackgroundSchedule,
        expanded: bool,
    ) -> Result<BackgroundReview, String> {
        if settings.steam_profile != Some(profile) || profile == 0 {
            return Err(
                "Save the selected Steam profile before reviewing background updates.".into(),
            );
        }
        if !artwork_enabled(settings, expanded) {
            return Err(if expanded {
                "Enable visual cues before reviewing scheduled artwork updates."
            } else {
                "Enable grayscale covers before reviewing scheduled cover updates."
            }
            .into());
        }
        let scope = Scope::from_sources(settings, profile, Sources::for_settings(settings))?;
        let planner = self.planner(settings, profile)?;
        if !planner.writes_available() {
            return Err("Background updates require a writable local Steam profile.".into());
        }
        let eligible_games = self
            .background_shortcuts(&planner)?
            .iter()
            .filter(|entry| {
                (entry.has_owned_portrait || (expanded && installation_check::owns_hero(entry)))
                    && self.background_binding_matches(entry)
            })
            .count();
        let install = Installation::open(&scope.steam_root)
            .map_err(|_| "The selected Steam installation is unavailable.")?;
        Ok(BackgroundReview {
            profile,
            steam_root: install.root().to_path_buf(),
            schedule,
            eligible_games,
            expanded,
            scope,
            executable: background_executable()?,
        })
    }

    pub fn enable_background(&self, review: &BackgroundReview) -> Result<(), String> {
        self.enable_background_with(
            review,
            &TaskKey::for_user()?,
            &task_scheduler::WindowsScheduler,
        )
    }

    #[cfg(feature = "desktop")]
    pub(crate) fn update_background_schedule(
        &self,
        schedule: BackgroundSchedule,
    ) -> Result<(), String> {
        self.update_background_schedule_with(
            schedule,
            &TaskKey::for_user()?,
            &task_scheduler::WindowsScheduler,
        )
    }

    #[cfg(any(feature = "desktop", test))]
    fn update_background_schedule_with(
        &self,
        schedule: BackgroundSchedule,
        key: &TaskKey,
        scheduler: &impl TaskSchedulerBackend,
    ) -> Result<(), String> {
        self.with_background_policy_lock(|| {
            let mut policy = self.read_background_policy()?;
            let consent = policy.consent.as_ref().ok_or("Scheduled checks are off.")?;
            if !policy.authorizes(consent, &self.settings()?) {
                return Err("Confirm the Steam profile before changing the schedule.".into());
            }
            if !task_matches(key, scheduler, consent) {
                return Err("Repair the schedule before changing it.".into());
            }
            if schedule == consent.schedule {
                return Ok(());
            }
            if schedule.same_windows_schedule(consent.schedule) {
                policy.consent = Some(Consent {
                    schedule,
                    ..consent.clone()
                });
                return self.save_background_policy(&policy);
            }
            // Keep the old grant until Windows verifies the new task. A worker
            // running during replacement must pass both the policy lock and digest check.
            let registration = TaskRegistration {
                name: &key.name,
                owner: &key.owner,
                sid: &key.sid,
                exe: consent
                    .executable
                    .to_str()
                    .ok_or("Unsupported background executable path.")?,
                schedule,
            };
            let task = scheduler.register(&registration, true)?;
            verify_registered_task(key, scheduler, &task)?;
            policy.consent = Some(Consent {
                schedule,
                task_digest: task.digest,
                ..consent.clone()
            });
            self.save_background_policy(&policy)
        })
    }

    fn enable_background_with(
        &self,
        review: &BackgroundReview,
        key: &TaskKey,
        scheduler: &impl TaskSchedulerBackend,
    ) -> Result<(), String> {
        self.with_background_policy_lock(|| {
            let fresh = self.review_background_artwork(
                &self.settings()?,
                review.profile,
                review.schedule,
                review.expanded,
            )?;
            if fresh.scope != review.scope
                || fresh.executable != review.executable
                || fresh.eligible_games != review.eligible_games
            {
                return Err("The reviewed background scope changed. Review it again.".into());
            }
            let existing = scheduler.read(&key.name)?;
            if existing
                .as_ref()
                .is_some_and(|task| task.owner != key.owner)
            {
                return Err("An unrelated Windows task uses the Sync2Steam task name.".into());
            }
            let exe = fresh
                .executable
                .to_str()
                .ok_or("Unsupported background executable path.")?;
            let mut policy = self.read_background_policy()?;
            let reusable_task =
                existing
                    .as_ref()
                    .zip(policy.consent.as_ref())
                    .is_some_and(|(task, consent)| {
                        consent.executable == fresh.executable
                            && consent.schedule.same_windows_schedule(fresh.schedule)
                            && key.match_task(task, consent)
                    });
            policy.schema = if fresh.expanded {
                CUE_SCHEMA
            } else {
                PORTRAIT_SCHEMA
            };
            policy.revision = policy
                .revision
                .checked_add(1)
                .ok_or("Background policy revision exhausted.")?;
            policy.consent = None;
            // Once registration starts, a crash leaves an app-owned task inert and eligible for cleanup.
            policy.cleanup_required = true;
            self.save_background_policy(&policy)?;
            let registration = TaskRegistration {
                name: &key.name,
                owner: &key.owner,
                sid: &key.sid,
                exe,
                schedule: fresh.schedule,
            };
            let scheduler_had_task = existing.is_some();
            let registered = match existing
                .filter(|_| reusable_task)
                .map_or_else(|| scheduler.register(&registration, scheduler_had_task), Ok)
            {
                Ok(registered) => registered,
                Err(error) => {
                    if scheduler.read(&key.name).is_ok_and(|task| task.is_none()) {
                        policy.cleanup_required = false;
                        self.save_background_policy(&policy)?;
                    }
                    return Err(error);
                }
            };
            verify_registered_task(key, scheduler, &registered)?;
            policy.consent = Some(Consent {
                scope: ConsentScope {
                    profile: fresh.profile,
                },
                executable: fresh.executable,
                schedule: fresh.schedule,
                task_digest: registered.digest,
            });
            policy.cleanup_required = false;
            self.save_background_policy(&policy)
        })
    }

    pub fn disable_background(&self) -> Result<(), String> {
        self.disable_background_with(TaskKey::for_user, &task_scheduler::WindowsScheduler)
    }

    fn disable_background_with(
        &self,
        key: impl FnOnce() -> Result<TaskKey, String>,
        scheduler: &impl TaskSchedulerBackend,
    ) -> Result<(), String> {
        let lock = self.background_lock_file("policy.lock")?;
        lock.lock()
            .map_err(|_| "Cannot acquire the background policy lock.")?;
        {
            let mut policy = self.read_background_policy().unwrap_or_default();
            policy.consent = None;
            policy.cleanup_required = true;
            self.save_background_policy(&policy)?;
            let key = key()?;
            if scheduler
                .read(&key.name)?
                .is_some_and(|task| task.owner == key.owner)
            {
                scheduler.delete(&key.name, &key.owner)?;
                if scheduler
                    .read(&key.name)?
                    .is_some_and(|task| task.owner == key.owner)
                {
                    return Err("Windows still lists the Sync2Steam task. Retry removal.".into());
                }
            }
            policy.cleanup_required = false;
            self.save_background_policy(&policy)
        }
    }

    pub fn background_status(&self) -> Result<BackgroundStatus, String> {
        self.background_status_with(&TaskKey::for_user()?, &task_scheduler::WindowsScheduler)
    }

    fn background_status_with(
        &self,
        key: &TaskKey,
        scheduler: &impl TaskSchedulerBackend,
    ) -> Result<BackgroundStatus, String> {
        let policy = self.read_background_policy()?;
        let summary = if policy.supported() {
            self.background_diagnostics(policy.revision)?
                .map(|last| last.summary)
        } else {
            None
        };
        let state = match &policy.consent {
            Some(consent) => {
                let settings = self.settings()?;
                if !policy.authorizes(consent, &settings) {
                    BackgroundState::NeedsConfirmation
                } else if !task_matches(key, scheduler, consent) {
                    BackgroundState::NeedsRepair
                } else if !artwork_enabled(&settings, policy.expanded()) {
                    BackgroundState::Paused
                } else {
                    BackgroundState::Enabled
                }
            }
            None if policy.cleanup_required => BackgroundState::CleanupRequired,
            None => BackgroundState::Off,
        };
        Ok(BackgroundStatus {
            state,
            task_name: key.name.clone(),
            schedule: policy.consent.as_ref().map(|consent| consent.schedule),
            summary,
            expanded: policy.consent.is_some() && policy.expanded(),
        })
    }

    fn background_shortcuts(
        &self,
        planner: &ManagedProfile,
    ) -> Result<Vec<ManagedShortcut>, String> {
        planner
            .verified_shortcut_bindings()
            .map_err(|_| "Steam shortcuts need manual review.".into())
    }

    fn background_binding_matches(&self, entry: &ManagedShortcut) -> bool {
        self.registered_product(&entry.token)
            .is_ok_and(|actual| actual.as_str() == entry.source_id)
    }
}

fn background_executable() -> Result<PathBuf, String> {
    let current = current_dispatcher()?;
    if !epic::is_local_volume(&current) || current.to_str().is_none_or(|path| path.contains('%')) {
        return Err("Use a durable local executable path without environment variables.".into());
    }
    state::safe_path(&current).map_err(|_| "Use a local Sync2Steam executable without aliases.")?;
    if !current.is_file()
        || !current
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("exe"))
    {
        return Err("Use a durable local Sync2Steam executable for background updates.".into());
    }
    Ok(current)
}

fn task_matches(key: &TaskKey, scheduler: &impl TaskSchedulerBackend, consent: &Consent) -> bool {
    background_executable().is_ok_and(|path| path == consent.executable)
        && scheduler
            .read(&key.name)
            .is_ok_and(|task| task.is_some_and(|task| key.match_task(&task, consent)))
}

fn verify_registered_task(
    key: &TaskKey,
    scheduler: &impl TaskSchedulerBackend,
    registered: &Task,
) -> Result<(), String> {
    if registered.owner != key.owner
        || !registered.enabled
        || scheduler.read(&key.name)?.as_ref() != Some(registered)
    {
        return Err("Windows could not verify the registered Sync2Steam task.".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests;
