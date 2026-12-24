use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::{Duration, Instant},
};

use gpui_kit::{Context, RenderImage, Window};
use sync2steam_core::StoreProductId;
use sync2steam_steam::ArtworkSlot;

use crate::{
    artwork::library_lookups::{
        LibraryArtworkDownload, LibraryArtworkGroup, LibraryArtworkRequest,
    },
    desktop::{Desktop, shell::Page},
    settings::Settings,
};

const MEMORY_ENTRIES: usize = 128;
const METADATA_CONCURRENCY: usize = 2;
const MAX_RETRIES: u8 = 1;
const DEFAULT_BATCH_SIZE: usize = 10;
const MAX_BATCH_SIZE: usize = 20;
const DEFAULT_DOWNLOADS: usize = 3;
const MAX_DOWNLOADS: usize = 8;

mod jobs;
mod refresh;

pub(crate) use refresh::RefreshPhase;
use refresh::{CachedRefresh, RefreshActivity, RefreshResult};

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct ArtworkKey {
    id: StoreProductId,
    slot: ArtworkSlot,
}

enum Work {
    Lookup(LibraryArtworkRequest),
    Download(LibraryArtworkDownload),
}

struct Pending {
    work: Work,
    refresh: Option<u64>,
    retries: u8,
    ready_at: Option<Instant>,
}

impl Pending {
    fn new(work: Work) -> Self {
        Self {
            work,
            refresh: None,
            retries: 0,
            ready_at: None,
        }
    }

    fn ready(&self, now: Instant) -> bool {
        self.ready_at.is_none_or(|deadline| deadline <= now)
    }
}

struct Entry {
    shown_at: u64,
    image: Option<Arc<RenderImage>>,
    image_arrived: Option<Instant>,
    pending: Option<Pending>,
}

pub(crate) enum CoverState {
    Loading,
    Ready(Arc<RenderImage>, Option<Instant>),
    Unavailable,
}

struct ArtworkLimits {
    batch_size: usize,
    downloads: usize,
    batch_size_override: Option<usize>,
    downloads_override: Option<usize>,
}

impl ArtworkLimits {
    fn from_environment() -> Self {
        Self {
            batch_size: DEFAULT_BATCH_SIZE,
            downloads: DEFAULT_DOWNLOADS,
            batch_size_override: artwork_setting(
                std::env::var("SYNC2STEAM_SGDB_BATCH_SIZE").ok().as_deref(),
                MAX_BATCH_SIZE,
            ),
            downloads_override: artwork_setting(
                std::env::var("SYNC2STEAM_SGDB_DOWNLOAD_CONCURRENCY")
                    .ok()
                    .as_deref(),
                MAX_DOWNLOADS,
            ),
        }
    }

    fn apply(&mut self, settings: &Settings) {
        self.batch_size = self.batch_size_override.unwrap_or_else(|| {
            saved_limit(
                settings.artwork_batch_size,
                MAX_BATCH_SIZE,
                DEFAULT_BATCH_SIZE,
            )
        });
        self.downloads = self.downloads_override.unwrap_or_else(|| {
            saved_limit(
                settings.artwork_download_concurrency,
                MAX_DOWNLOADS,
                DEFAULT_DOWNLOADS,
            )
        });
    }
}

fn saved_limit(value: usize, maximum: usize, default: usize) -> usize {
    if (1..=maximum).contains(&value) {
        value
    } else {
        default
    }
}

fn artwork_setting(value: Option<&str>, maximum: usize) -> Option<usize> {
    value
        .and_then(|value| value.trim().parse::<usize>().ok())
        .filter(|value| (1..=maximum).contains(value))
}

pub(crate) struct LibraryArtwork {
    // The vector follows the virtual list's visible item order.
    visible: Vec<(ArtworkKey, String)>,
    entries: BTreeMap<ArtworkKey, Entry>,
    in_flight: BTreeSet<ArtworkKey>,
    disk_busy: bool,
    metadata_jobs: usize,
    download_jobs: usize,
    deferred: Option<Vec<(ArtworkKey, String)>>,
    cooldown: Option<Instant>,
    wake_at: Option<Instant>,
    single_only: BTreeSet<(ArtworkSlot, LibraryArtworkGroup)>,
    limits: ArtworkLimits,
    refresh: Option<CachedRefresh>,
    refresh_id: u64,
    generation: u64,
    sequence: u64,
}

#[cfg(any(target_arch = "wasm32", all(windows, test, debug_assertions)))]
impl LibraryArtwork {
    pub(crate) fn seed_fixture_images(
        &mut self,
        images: impl Iterator<Item = (StoreProductId, ArtworkSlot, Arc<RenderImage>)>,
    ) {
        self.entries.extend(images.map(|(id, slot, image)| {
            (
                ArtworkKey { id, slot },
                Entry {
                    shown_at: 0,
                    image: Some(image),
                    image_arrived: None,
                    pending: None,
                },
            )
        }));
    }
}

impl Default for LibraryArtwork {
    fn default() -> Self {
        Self {
            visible: Vec::new(),
            entries: BTreeMap::new(),
            in_flight: BTreeSet::new(),
            disk_busy: false,
            metadata_jobs: 0,
            download_jobs: 0,
            deferred: None,
            cooldown: None,
            wake_at: None,
            single_only: BTreeSet::new(),
            limits: ArtworkLimits::from_environment(),
            refresh: None,
            refresh_id: 0,
            generation: 0,
            sequence: 0,
        }
    }
}

impl LibraryArtwork {
    pub(crate) fn batch_size_override(&self) -> Option<usize> {
        self.limits.batch_size_override
    }

    pub(crate) fn download_concurrency_override(&self) -> Option<usize> {
        self.limits.downloads_override
    }

    pub(crate) fn can_clear_cache(&self) -> bool {
        !self.disk_busy
            && self.metadata_jobs == 0
            && self.download_jobs == 0
            && self
                .refresh
                .as_ref()
                .is_none_or(|refresh| !refresh.running())
    }

    pub(crate) fn refresh_activity(&self) -> Option<RefreshActivity> {
        self.refresh.as_ref().map(CachedRefresh::activity)
    }

    fn start_refresh(&mut self, targets: BTreeMap<ArtworkKey, String>, preparing: bool) -> u64 {
        self.refresh_id = self.refresh_id.wrapping_add(1);
        let mut refresh = CachedRefresh::new(self.refresh_id, targets);
        refresh.preparing = preparing;
        self.refresh = Some(refresh);
        self.refresh_id
    }

    fn active_refresh(&mut self, id: Option<u64>) -> Option<&mut CachedRefresh> {
        self.refresh
            .as_mut()
            .filter(|refresh| Some(refresh.id) == id)
    }

    fn work_keys(&self, include_visible: bool) -> impl Iterator<Item = &ArtworkKey> {
        let visible = self
            .visible
            .iter()
            .filter(move |_| include_visible)
            .map(|(key, _)| key);
        let refresh = self
            .refresh
            .iter()
            .flat_map(|refresh| refresh.staged.keys())
            .filter(move |key| {
                !include_visible || !self.visible.iter().any(|(visible, _)| visible == *key)
            });
        visible.chain(refresh)
    }

    fn set_visible(&mut self, items: Vec<(ArtworkKey, String)>) {
        if self.visible == items {
            return;
        }
        self.visible = items;
        self.sequence = self.sequence.wrapping_add(1);
        for (key, _) in &self.visible {
            if let Some(entry) = self.entries.get_mut(key) {
                entry.shown_at = self.sequence;
            }
        }
        self.trim();
    }

    fn trim(&mut self) {
        while self.entries.len() > MEMORY_ENTRIES {
            let oldest = self
                .entries
                .iter()
                .filter(|(key, _)| {
                    !self.in_flight.contains(*key)
                        && !self.visible.iter().any(|(visible, _)| visible == *key)
                        && !self
                            .refresh
                            .as_ref()
                            .is_some_and(|refresh| refresh.staged.contains_key(*key))
                })
                .min_by_key(|(_, entry)| entry.shown_at)
                .map(|(key, _)| key.clone());
            let Some(key) = oldest else {
                break;
            };
            self.entries.remove(&key);
        }
    }

    fn lookup_batch(&self, now: Instant, include_visible: bool) -> Vec<ArtworkKey> {
        let mut ready = self.work_keys(include_visible).filter_map(|key| {
            let pending = self.entries.get(key)?.pending.as_ref()?;
            let Work::Lookup(request) = &pending.work else {
                return None;
            };
            pending.ready(now).then_some((key, request.lookup.group()))
        });
        let Some((first, group)) = ready.next() else {
            return Vec::new();
        };
        let first_only =
            group == LibraryArtworkGroup::Title || self.single_only.contains(&(first.slot, group));
        let limit = if first_only {
            1
        } else {
            self.limits.batch_size
        };
        std::iter::once(first.clone())
            .chain(
                ready
                    .filter(|(key, next_group)| key.slot == first.slot && *next_group == group)
                    .take(limit - 1)
                    .map(|(key, _)| key.clone()),
            )
            .collect()
    }

    fn next_download(&self, now: Instant, include_visible: bool) -> Option<ArtworkKey> {
        self.work_keys(include_visible)
            .find(|key| {
                self.entries
                    .get(key)
                    .and_then(|entry| entry.pending.as_ref())
                    .is_some_and(|job| matches!(job.work, Work::Download(_)) && job.ready(now))
            })
            .cloned()
    }

    fn start(&mut self, key: &ArtworkKey) -> Option<Pending> {
        let job = self.entries.get_mut(key)?.pending.take()?;
        self.in_flight.insert(key.clone());
        Some(job)
    }

    fn put(&mut self, key: &ArtworkKey, pending: Pending) {
        if let Some(entry) = self.entries.get_mut(key) {
            entry.pending = Some(pending);
        }
    }

    fn record_cooldown(&mut self, error: &str, now: Instant) -> Option<Instant> {
        let until = now + retry_after(error)?;
        self.cooldown = Some(self.cooldown.map_or(until, |current| current.max(until)));
        Some(until)
    }

    fn retry(&mut self, key: &ArtworkKey, mut pending: Pending, error: &str) {
        let now = Instant::now();
        let deadline = self.record_cooldown(error, now).or_else(|| {
            (error.starts_with("SteamGridDB network request failed")
                || error == "SteamGridDB request timed out."
                || error.starts_with("SteamGridDB is temporarily unavailable")
                || error.starts_with("The artwork cache is in use."))
            .then_some(now + Duration::from_secs(2))
        });
        let refresh_id = pending.refresh;
        if let Some(deadline) = deadline
            && pending.retries < MAX_RETRIES
            && self
                .active_refresh(refresh_id)
                .is_none_or(|refresh| !refresh.stopped)
        {
            pending.retries += 1;
            pending.ready_at = Some(deadline);
            self.put(key, pending);
        } else if let Some(refresh) = self.active_refresh(refresh_id) {
            refresh.complete(key, RefreshResult::Failed);
        }
    }

    fn refresh_running(&self) -> bool {
        self.refresh
            .as_ref()
            .is_some_and(|refresh| refresh.running())
    }

    fn next_wake(&self, now: Instant, include_visible: bool) -> Option<Instant> {
        let mut waiting = self.work_keys(include_visible).filter_map(|key| {
            self.entries
                .get(key)?
                .pending
                .as_ref()
                .map(|job| job.ready_at)
        });
        if let Some(cooldown) = self.cooldown.filter(|deadline| *deadline > now) {
            return waiting.next().is_some().then_some(cooldown);
        }
        waiting.flatten().filter(|deadline| *deadline > now).min()
    }
}

impl Desktop {
    pub fn reset_library_art(&mut self) {
        let art = &mut self.library_art;
        art.generation = art.generation.wrapping_add(1);
        art.entries.clear();
        if let Some(refresh) = &mut art.refresh {
            refresh.invalidate_staged(&art.in_flight);
        }
    }

    fn can_refresh_downloaded_art(&self) -> bool {
        !self.settings.offline_artwork && matches!(self.key_present, Ok(true))
    }

    pub fn library_image(
        &self,
        id: &StoreProductId,
        slot: ArtworkSlot,
    ) -> Option<Arc<RenderImage>> {
        let key = ArtworkKey {
            id: id.clone(),
            slot,
        };
        self.library_art.entries.get(&key)?.image.clone()
    }

    pub(crate) fn game_icon_pending(&self, id: &StoreProductId) -> bool {
        let key = ArtworkKey {
            id: id.clone(),
            slot: ArtworkSlot::Icon,
        };
        self.library_art.in_flight.contains(&key)
            || self.library_art.entries.get(&key).map_or_else(
                || {
                    self.workspace.is_some()
                        && self.library_art.visible.iter().any(|(k, _)| k == &key)
                },
                |entry| entry.pending.is_some(),
            )
    }

    pub(crate) fn cover_state(&self, id: &StoreProductId) -> CoverState {
        let key = ArtworkKey {
            id: id.clone(),
            slot: ArtworkSlot::Portrait,
        };
        let entry = self.library_art.entries.get(&key);
        if let Some(entry) = entry
            && let Some(image) = &entry.image
        {
            return CoverState::Ready(image.clone(), entry.image_arrived);
        }
        if self.workspace.is_some()
            && (entry.is_none_or(|entry| entry.pending.is_some())
                || self.library_art.in_flight.contains(&key))
        {
            return CoverState::Loading;
        }
        CoverState::Unavailable
    }

    pub fn defer_library_art(
        &mut self,
        slot: ArtworkSlot,
        items: Vec<(StoreProductId, String)>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        // The native test has a fixed set of shared, in-memory images and
        // no workspace from which to reload evicted fixture entries.
        #[cfg(all(windows, test, debug_assertions))]
        if crate::desktop::fixture_enabled() {
            return;
        }
        let mut visible: Vec<_> = items
            .into_iter()
            .map(|(id, title)| (ArtworkKey { id, slot }, title))
            .collect();
        // Keep grid covers first in the viewport queue. Summaries share list icons.
        if slot == ArtworkSlot::Portrait {
            for i in 0..visible.len() {
                let (key, title) = &visible[i];
                visible.push((
                    ArtworkKey {
                        id: key.id.clone(),
                        slot: ArtworkSlot::Icon,
                    },
                    title.clone(),
                ));
            }
        }
        // UniformList also calls its renderer to measure a sample row. Use
        // the last range, captured when it lays out the actual viewport.
        if self.library_art.deferred.replace(visible).is_some() {
            return;
        }
        let view = cx.entity().downgrade();
        window.defer(cx, move |window, cx| {
            let _ = view.update(cx, |this, cx| {
                if let Some(visible) = this.library_art.deferred.take() {
                    this.library_art.set_visible(visible);
                }
                this.pump_library_art(window, cx);
            });
        });
    }

    pub(crate) fn pump_library_art(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.page != Page::Library {
            return;
        }
        let current_slot = if self.grid {
            ArtworkSlot::Portrait
        } else {
            ArtworkSlot::Icon
        };
        let include_visible = !self.library.rows.is_empty()
            && self
                .library_art
                .visible
                .first()
                .is_some_and(|(key, _)| key.slot == current_slot);
        let Some(workspace) = self.workspace() else {
            return;
        };
        let online = self.can_refresh_downloaded_art();
        if !online && self.library_art.refresh_running() {
            self.stop_cached_art_refresh(cx);
        }
        let automatic = online && self.settings.automatic_artwork;
        self.library_art.limits.apply(&self.settings);
        self.load_artwork(
            &workspace,
            include_visible,
            automatic,
            online && !self.is_busy(),
            window,
            cx,
        );
        if !online || self.is_busy() {
            return;
        }
        let now = Instant::now();
        if self
            .library_art
            .cooldown
            .is_none_or(|deadline| deadline <= now)
        {
            while self.library_art.metadata_jobs < METADATA_CONCURRENCY {
                let batch = self.library_art.lookup_batch(now, include_visible);
                if batch.is_empty() {
                    break;
                }
                self.lookup_visible_artwork(batch, &workspace, window, cx);
            }
            while self.library_art.download_jobs < self.library_art.limits.downloads {
                let Some(key) = self.library_art.next_download(now, include_visible) else {
                    break;
                };
                self.download_visible_artwork(key, &workspace, window, cx);
            }
        }
        self.schedule_artwork_wake(now, include_visible, window, cx);
    }
}

fn retry_after(error: &str) -> Option<Duration> {
    if !error.starts_with("SteamGridDB is rate limited.") {
        return None;
    }
    let seconds = error
        .split_once("Retry in ")
        .and_then(|(_, tail)| tail.strip_suffix(" seconds."))
        .and_then(|seconds| seconds.parse::<u64>().ok());
    Some(Duration::from_secs(seconds.unwrap_or(60).clamp(1, 3600)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::artwork::library_lookups::LibraryArtworkLookup;

    #[test]
    fn saved_artwork_tuning_is_used_unless_a_valid_override_exists() {
        let mut tuning = ArtworkLimits {
            batch_size: DEFAULT_BATCH_SIZE,
            downloads: DEFAULT_DOWNLOADS,
            batch_size_override: Some(6),
            downloads_override: None,
        };
        let mut settings = Settings {
            artwork_batch_size: 15,
            artwork_download_concurrency: 5,
            ..Settings::default()
        };
        tuning.apply(&settings);
        assert_eq!((tuning.batch_size, tuning.downloads), (6, 5));
        settings.artwork_download_concurrency = 0;
        tuning.apply(&settings);
        assert_eq!(tuning.downloads, DEFAULT_DOWNLOADS);
    }

    #[test]
    fn tuning_defaults_for_missing_or_invalid_values() {
        assert_eq!(artwork_setting(None, 20), None);
        assert_eq!(artwork_setting(Some("1"), 20), Some(1));
        assert_eq!(artwork_setting(Some("20"), 20), Some(20));
        assert_eq!(artwork_setting(Some("0"), 20), None);
        assert_eq!(artwork_setting(Some("21"), 20), None);
        assert_eq!(artwork_setting(Some("invalid"), 8), None);
    }

    #[test]
    fn provider_cooldown_honors_the_longest_retry_after() {
        let mut artwork = LibraryArtwork::default();
        let now = Instant::now();
        let rate_limited =
            |seconds| format!("SteamGridDB is rate limited. Retry in {seconds} seconds.");
        assert_eq!(
            artwork.record_cooldown(&rate_limited(20), now),
            Some(now + Duration::from_secs(20))
        );
        artwork.record_cooldown(&rate_limited(5), now);
        artwork.record_cooldown("SteamGridDB request timed out.", now);
        assert_eq!(artwork.cooldown, Some(now + Duration::from_secs(20)));
    }

    #[test]
    fn batches_use_current_visibility_order_one_slot_and_one_lookup_group() {
        let mut artwork = LibraryArtwork::default();
        artwork.limits.batch_size = 2;
        let mut insert = |id, slot, lookup| {
            let key = ArtworkKey {
                id: StoreProductId::new("epic", id).unwrap(),
                slot,
            };
            artwork.entries.insert(
                key.clone(),
                Entry {
                    shown_at: 0,
                    image: None,
                    image_arrived: None,
                    pending: Some(Pending::new(Work::Lookup(LibraryArtworkRequest {
                        id: key.id.clone(),
                        title: id.into(),
                        lookup,
                    }))),
                },
            );
            key
        };

        let cover_a = insert(
            "cover_a",
            ArtworkSlot::Portrait,
            LibraryArtworkLookup::Game(1),
        );
        let cover_b = insert(
            "cover_b",
            ArtworkSlot::Portrait,
            LibraryArtworkLookup::Game(2),
        );
        let cover_c = insert(
            "cover_c",
            ArtworkSlot::Portrait,
            LibraryArtworkLookup::Game(3),
        );
        let icon = insert("icon", ArtworkSlot::Icon, LibraryArtworkLookup::Game(4));
        let title = insert("title", ArtworkSlot::Portrait, LibraryArtworkLookup::Title);
        let visible = |keys: &[&ArtworkKey]| {
            keys.iter()
                .map(|key| ((*key).clone(), String::new()))
                .collect()
        };
        let now = Instant::now();
        artwork.set_visible(visible(&[&cover_c, &icon, &title, &cover_a, &cover_b]));
        assert_eq!(
            artwork.lookup_batch(now, true),
            [cover_c.clone(), cover_a.clone()]
        );
        artwork.set_visible(visible(&[&title, &cover_b, &cover_c]));
        assert_eq!(artwork.lookup_batch(now, true), [title]);
        artwork.set_visible(visible(&[&cover_b, &cover_a, &cover_c]));
        artwork
            .single_only
            .insert((ArtworkSlot::Portrait, LibraryArtworkGroup::Game));
        assert_eq!(artwork.lookup_batch(now, true), [cover_b]);
    }
}
