use std::collections::{BTreeMap, BTreeSet};

use gpui_kit::{AppContext, Context, Window};
use sync2steam_core::StoreProductId;
use sync2steam_steam::ArtworkSlot;

use crate::desktop::Desktop;

use super::ArtworkKey;

#[derive(Default)]
pub(super) struct CachedRefresh {
    pub id: u64,
    pub preparing: bool,
    pub stopped: bool,
    pub remaining: BTreeMap<ArtworkKey, String>,
    pub staged: BTreeMap<ArtworkKey, String>,
    failed: BTreeMap<ArtworkKey, String>,
    total: usize,
    covers: bool,
    updated: usize,
    kept: usize,
}

pub(super) enum RefreshResult {
    Updated,
    Kept,
    Failed,
}

pub(crate) struct RefreshActivity {
    pub id: u64,
    pub phase: RefreshPhase,
    pub summary: String,
    pub running: bool,
    pub failed: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum RefreshPhase {
    Preparing,
    Stopping,
    Running,
    Finished,
}

impl CachedRefresh {
    pub(super) fn new(id: u64, targets: BTreeMap<ArtworkKey, String>) -> Self {
        Self {
            id,
            total: targets.len(),
            covers: !targets.is_empty()
                && targets.keys().all(|key| key.slot == ArtworkSlot::Portrait),
            remaining: targets,
            ..Self::default()
        }
    }

    pub(super) fn running(&self) -> bool {
        self.preparing || !self.remaining.is_empty() || !self.staged.is_empty()
    }

    pub(super) fn stage(&mut self, key: &ArtworkKey) -> Option<String> {
        let title = self.remaining.remove(key)?;
        self.staged.insert(key.clone(), title.clone());
        Some(title)
    }

    pub(super) fn invalidate_staged(&mut self, in_flight: &BTreeSet<ArtworkKey>) {
        if self.stopped {
            self.staged.retain(|key, _| in_flight.contains(key));
        } else {
            self.remaining.append(&mut self.staged);
        }
    }

    pub(super) fn complete(&mut self, key: &ArtworkKey, result: RefreshResult) {
        let Some(title) = self.staged.remove(key) else {
            return;
        };
        match result {
            RefreshResult::Updated => self.updated += 1,
            RefreshResult::Kept => self.kept += 1,
            RefreshResult::Failed => {
                self.failed.insert(key.clone(), title);
            }
        }
    }

    pub(super) fn stop(&mut self, in_flight: &BTreeSet<ArtworkKey>) {
        self.preparing = false;
        self.stopped = true;
        self.remaining.clear();
        self.invalidate_staged(in_flight);
    }

    pub(super) fn take_failures(&mut self) -> BTreeMap<ArtworkKey, String> {
        std::mem::take(&mut self.failed)
    }

    pub(super) fn activity(&self) -> RefreshActivity {
        let running = self.running();
        let failed = self.failed.len();
        let completed = self.updated + self.kept + failed;
        let (phase, summary) = if self.preparing {
            (
                RefreshPhase::Preparing,
                "Checking downloaded artwork…".into(),
            )
        } else if self.stopped && running {
            (RefreshPhase::Stopping, "Stopping artwork refresh…".into())
        } else if running {
            let scope = if self.covers { "covers" } else { "artwork" };
            (
                RefreshPhase::Running,
                format!("Refreshing {scope} · {completed} of {}", self.total),
            )
        } else {
            let text = if self.stopped && failed > 0 {
                format!("Artwork refresh stopped · {failed} failed")
            } else if self.stopped {
                "Artwork refresh stopped".into()
            } else if self.total == 0 {
                "No downloaded artwork to refresh".into()
            } else if failed == self.total {
                "Couldn’t refresh artwork".into()
            } else if failed > 0 {
                format!("Artwork refreshed · {failed} failed")
            } else {
                "Artwork refreshed".into()
            };
            (RefreshPhase::Finished, text)
        };
        RefreshActivity {
            id: self.id,
            phase,
            summary,
            running,
            failed: failed > 0,
        }
    }
}

impl Desktop {
    pub(crate) fn request_cached_art_refresh(
        &mut self,
        slots: Vec<ArtworkSlot>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(workspace), Some(snapshot)) = (self.workspace(), self.snapshot.clone()) else {
            return;
        };
        if !self.can_refresh_downloaded_art() || self.library_art.refresh_running() {
            return;
        }
        self.footer.clear_outcome();
        let id = self.library_art.start_refresh(BTreeMap::new(), true);
        let task = cx.background_spawn(async move {
            workspace.downloaded_artwork_targets(&snapshot.products, &slots)
        });
        cx.spawn_in(window, async move |view, cx| {
            let result = task.await;
            let _ = view.update_in(cx, |this, window, cx| {
                if this
                    .library_art
                    .active_refresh(Some(id))
                    .is_none_or(|refresh| !refresh.preparing)
                {
                    return;
                }
                match result {
                    Ok(targets) => {
                        this.library_art.refresh = None;
                        this.start_cached_art_refresh(targets, window, cx);
                    }
                    Err(error) => {
                        this.library_art.refresh = None;
                        this.error = Some(error);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn start_cached_art_refresh(
        &mut self,
        targets: Vec<(StoreProductId, ArtworkSlot)>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_refresh_downloaded_art() || self.library_art.refresh_running() {
            return;
        }
        let Some(snapshot) = &self.snapshot else {
            return;
        };
        let titles: BTreeMap<_, _> = snapshot
            .products
            .iter()
            .map(|product| (&product.id, &product.title))
            .collect();
        let targets = targets
            .into_iter()
            .filter_map(|(id, slot)| {
                let title = titles.get(&id)?.to_string();
                Some((ArtworkKey { id, slot }, title))
            })
            .collect();
        self.library_art.start_refresh(targets, false);
        self.pump_library_art(window, cx);
        cx.notify();
    }

    pub(crate) fn stop_cached_art_refresh(&mut self, cx: &mut Context<Self>) {
        let art = &mut self.library_art;
        let Some(refresh) = art.refresh.as_mut().filter(|refresh| refresh.running()) else {
            return;
        };
        refresh.stop(&art.in_flight);
        for entry in art.entries.values_mut() {
            if entry
                .pending
                .as_ref()
                .is_some_and(|job| job.refresh == Some(refresh.id))
            {
                entry.pending = None;
            }
        }
        cx.notify();
    }

    pub(crate) fn retry_cached_art_refresh(&mut self, window: &Window, cx: &mut Context<Self>) {
        if !self.can_refresh_downloaded_art() {
            return;
        }
        let Some(refresh) = &mut self.library_art.refresh else {
            return;
        };
        if refresh.running() {
            return;
        }
        let retry = refresh.take_failures();
        if !retry.is_empty() {
            self.library_art.start_refresh(retry, false);
            self.pump_library_art(window, cx);
            cx.notify();
        }
    }

    pub(crate) fn dismiss_refresh_activity(&mut self, cx: &mut Context<Self>) {
        if self
            .library_art
            .refresh
            .as_ref()
            .is_some_and(|refresh| !refresh.running())
        {
            self.library_art.refresh = None;
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{super::ArtworkKey, CachedRefresh, RefreshResult};
    use std::collections::{BTreeMap, BTreeSet};
    use sync2steam_core::StoreProductId;
    use sync2steam_steam::ArtworkSlot;

    fn key(name: &str) -> ArtworkKey {
        ArtworkKey {
            id: StoreProductId::new("epic", name).unwrap(),
            slot: ArtworkSlot::Portrait,
        }
    }

    #[test]
    fn stop_drops_queued_work_and_finishes_in_flight_results() {
        let finished = key("finished");
        let flight = key("flight");
        let queued = key("queued");
        let pending = key("pending");
        let mut refresh = CachedRefresh::new(
            1,
            BTreeMap::from([
                (finished.clone(), "Finished".into()),
                (flight.clone(), "Flight".into()),
                (queued.clone(), "Queued".into()),
                (pending.clone(), "Pending".into()),
            ]),
        );
        refresh.stage(&finished);
        refresh.complete(&finished, RefreshResult::Updated);
        assert_eq!(refresh.activity().summary, "Refreshing covers · 1 of 4");
        refresh.stage(&flight);
        refresh.stage(&queued);
        refresh.stop(&BTreeSet::from([flight.clone()]));
        assert!(refresh.activity().running);
        assert!(refresh.remaining.is_empty());
        assert_eq!(refresh.staged.keys().collect::<Vec<_>>(), [&flight]);
        refresh.complete(&flight, RefreshResult::Kept);
        let activity = refresh.activity();
        assert!(!activity.running);
        assert_eq!(activity.summary, "Artwork refresh stopped");
    }

    #[test]
    fn damaged_downloads_remain_available_for_retry() {
        let key = key("failed");
        let mut refresh = CachedRefresh::new(1, BTreeMap::from([(key.clone(), "Failed".into())]));
        refresh.stage(&key);
        refresh.complete(&key, RefreshResult::Failed);
        let activity = refresh.activity();
        assert!(!activity.running);
        assert!(activity.failed);
        assert_eq!(
            refresh.take_failures(),
            BTreeMap::from([(key, "Failed".into())])
        );
    }
}
