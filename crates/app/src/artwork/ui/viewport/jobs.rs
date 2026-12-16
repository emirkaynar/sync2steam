use std::{io::Cursor, sync::Arc, time::Instant};

use gpui_kit::{AppContext, Context, RenderImage, Window};
use image::ImageReader;

use crate::{
    artwork::{
        library_lookups::{LibraryArtworkOutcome, LibraryArtworkPlan, LibraryArtworkRequest},
        ui::image_preview::render_preview,
    },
    desktop::Desktop,
    workspace::Workspace,
};

use super::{ArtworkKey, Entry, Pending, Work, refresh::RefreshResult};

const MAX_STAGED_REFRESH: usize = 48;

fn decode(bytes: &[u8]) -> Option<Arc<RenderImage>> {
    render_preview(ImageReader::new(Cursor::new(bytes))).ok()
}

impl Desktop {
    pub(super) fn load_artwork(
        &mut self,
        workspace: &Workspace,
        include_visible: bool,
        automatic: bool,
        explicit: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let art = &mut self.library_art;
        if art.disk_busy {
            return;
        }
        let visible = art
            .visible
            .iter()
            .filter(|(key, _)| {
                include_visible
                    && !art.entries.contains_key(key)
                    && !art.in_flight.contains(key)
                    && !art.refresh.as_ref().is_some_and(|refresh| {
                        refresh.remaining.contains_key(key) || refresh.staged.contains_key(key)
                    })
            })
            .map(|(key, title)| (key.clone(), title.clone(), None));
        let mut batch: Vec<_> = visible.collect();
        if explicit && let Some(refresh) = &mut art.refresh {
            let available = MAX_STAGED_REFRESH.saturating_sub(refresh.staged.len());
            let keys = art
                .visible
                .iter()
                .filter(|_| include_visible)
                .map(|(key, _)| key)
                .filter(|key| refresh.remaining.contains_key(*key))
                .chain(refresh.remaining.keys().filter(|key| {
                    !include_visible || !art.visible.iter().any(|(visible, _)| visible == *key)
                }))
                .filter(|key| !art.in_flight.contains(*key))
                .take(available)
                .cloned()
                .collect::<Vec<_>>();
            for key in keys {
                if let Some(title) = refresh.stage(&key) {
                    if let Some(entry) = art.entries.get_mut(&key) {
                        entry.pending = None;
                    }
                    batch.push((key, title, Some(refresh.id)));
                }
            }
        }
        if batch.is_empty() {
            return;
        }
        art.disk_busy = true;
        let generation = art.generation;
        let workspace = workspace.clone();
        let settings = self.settings.clone();
        let task = cx.background_spawn(async move {
            batch
                .into_iter()
                .map(|(key, title, refresh)| {
                    let (image, current) = workspace
                        .cached_library_preview(&settings, &key.id, key.slot)
                        .map_or((None, false), |(bytes, current)| (decode(&bytes), current));
                    let plan = if refresh.is_some() {
                        workspace.library_artwork_refresh_plan(&settings, &key.id, &title, key.slot)
                    } else if automatic && !(current && image.is_some()) {
                        workspace.library_artwork_plan(&settings, &key.id, &title, key.slot)
                    } else {
                        Ok(LibraryArtworkPlan::Skip)
                    };
                    (key, image, title, plan, refresh)
                })
                .collect::<Vec<_>>()
        });
        cx.spawn_in(window, async move |view, cx| {
            let batch = task.await;
            let _ = view.update_in(cx, |this, window, cx| {
                let art = &mut this.library_art;
                art.disk_busy = false;
                if art.generation == generation {
                    for (key, image, title, plan, refresh_id) in batch {
                        let refresh = art.active_refresh(refresh_id);
                        if refresh_id.is_some()
                            && refresh
                                .as_ref()
                                .is_none_or(|refresh| !refresh.staged.contains_key(&key))
                        {
                            continue;
                        }
                        let pending = match plan {
                            Ok(LibraryArtworkPlan::Lookup(lookup)) => Some(Pending {
                                refresh: refresh_id,
                                ..Pending::new(Work::Lookup(LibraryArtworkRequest {
                                    id: key.id.clone(),
                                    title,
                                    lookup,
                                }))
                            }),
                            result => {
                                if let Some(refresh) = refresh {
                                    refresh.complete(
                                        &key,
                                        if result.is_err() {
                                            RefreshResult::Failed
                                        } else {
                                            RefreshResult::Kept
                                        },
                                    );
                                }
                                None
                            }
                        };
                        let entry = art.entries.entry(key).or_insert_with(|| Entry {
                            shown_at: art.sequence,
                            image: None,
                            image_arrived: None,
                            pending: None,
                        });
                        if let Some(image) = image {
                            if entry.image.is_none() {
                                entry.image_arrived = Some(Instant::now());
                            }
                            entry.image = Some(image);
                        }
                        entry.pending = pending;
                    }
                    art.trim();
                    cx.notify();
                }
                this.pump_library_art(window, cx);
            });
        })
        .detach();
    }

    pub(super) fn lookup_visible_artwork(
        &mut self,
        batch: Vec<ArtworkKey>,
        workspace: &Workspace,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let art = &mut self.library_art;
        let jobs: Vec<_> = batch
            .into_iter()
            .filter_map(|key| art.start(&key).map(|pending| (key, pending)))
            .collect();
        if jobs.is_empty() {
            return;
        }
        let slot = jobs[0].0.slot;
        art.metadata_jobs += 1;
        let generation = art.generation;
        let workspace = workspace.clone();
        let settings = self.settings.clone();
        let task = cx.background_spawn(async move {
            let requests: Vec<_> = jobs
                .iter()
                .filter_map(|(_, job)| match &job.work {
                    Work::Lookup(request) => Some(request.clone()),
                    Work::Download(_) => None,
                })
                .collect();
            let result = workspace.lookup_library_artwork(&settings, slot, &requests);
            let outcomes = match result {
                Ok(outcomes) if outcomes.len() == jobs.len() => outcomes,
                unexpected => {
                    let error = unexpected
                        .err()
                        .unwrap_or_else(|| "SteamGridDB returned an incomplete job result.".into());
                    jobs.iter()
                        .map(|_| LibraryArtworkOutcome::Failed(error.clone()))
                        .collect()
                }
            };
            (jobs, outcomes)
        });
        cx.spawn_in(window, async move |view, cx| {
            let (jobs, outcomes) = task.await;
            let _ = view.update_in(cx, |this, window, cx| {
                let art = &mut this.library_art;
                art.metadata_jobs -= 1;
                for ((key, job), outcome) in jobs.into_iter().zip(outcomes) {
                    art.in_flight.remove(&key);
                    let stopped = art.active_refresh(job.refresh).is_some_and(|refresh| {
                        if refresh.stopped {
                            refresh.staged.remove(&key);
                        }
                        refresh.stopped
                    });
                    if art.generation != generation || stopped {
                        if let LibraryArtworkOutcome::Failed(error) = outcome {
                            art.record_cooldown(&error, Instant::now());
                        }
                        continue;
                    }
                    match outcome {
                        LibraryArtworkOutcome::Download(asset) => {
                            art.put(
                                &key,
                                Pending {
                                    refresh: job.refresh,
                                    ..Pending::new(Work::Download(asset))
                                },
                            );
                        }
                        LibraryArtworkOutcome::Retry(lookup) => {
                            if let Work::Lookup(mut request) = job.work {
                                request.lookup = lookup;
                                art.put(
                                    &key,
                                    Pending {
                                        refresh: job.refresh,
                                        ..Pending::new(Work::Lookup(request))
                                    },
                                );
                            }
                        }
                        LibraryArtworkOutcome::RetrySingle => {
                            if let Work::Lookup(request) = &job.work {
                                art.single_only.insert((key.slot, request.lookup.group()));
                                art.put(&key, job);
                            }
                        }
                        LibraryArtworkOutcome::Failed(error) => art.retry(&key, job, &error),
                        LibraryArtworkOutcome::Finished => {
                            if let Some(refresh) = art.active_refresh(job.refresh) {
                                refresh.complete(&key, RefreshResult::Kept);
                            }
                        }
                    }
                }
                art.trim();
                cx.notify();
                this.pump_library_art(window, cx);
            });
        })
        .detach();
    }

    pub(super) fn download_visible_artwork(
        &mut self,
        key: ArtworkKey,
        workspace: &Workspace,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let art = &mut self.library_art;
        let Some(job) = art.start(&key) else {
            return;
        };
        art.download_jobs += 1;
        let generation = art.generation;
        let visible = art.visible.iter().any(|(visible, _)| visible == &key);
        let workspace = workspace.clone();
        let settings = self.settings.clone();
        let task = cx.background_spawn(async move {
            let result = match &job.work {
                Work::Download(asset) => if job.refresh.is_some() {
                    workspace.refresh_library_artwork(&settings, &key.id, key.slot, asset)
                } else {
                    workspace.download_library_artwork(&settings, &key.id, key.slot, asset)
                }
                .map(|bytes| {
                    let image = bytes.as_deref().filter(|_| visible).and_then(decode);
                    (bytes.is_some(), image)
                }),
                Work::Lookup(_) => Ok((false, None)),
            };
            (key, job, result)
        });
        cx.spawn_in(window, async move |view, cx| {
            let (key, job, result) = task.await;
            let _ = view.update_in(cx, |this, window, cx| {
                let art = &mut this.library_art;
                art.download_jobs -= 1;
                art.in_flight.remove(&key);
                if art.generation == generation {
                    match result {
                        Ok((true, image)) => {
                            if let Some(image) = image {
                                if let Some(entry) = art.entries.get_mut(&key) {
                                    entry.image_arrived = Some(Instant::now());
                                    entry.image = Some(image);
                                }
                            } else {
                                // The game may have scrolled into view while
                                // its original was downloading.
                                art.entries.remove(&key);
                            }
                            if let Some(refresh) = art.active_refresh(job.refresh) {
                                refresh.complete(&key, RefreshResult::Updated);
                            }
                        }
                        Ok((false, _)) => {
                            if let Some(refresh) = art.active_refresh(job.refresh) {
                                refresh.complete(&key, RefreshResult::Kept);
                            }
                        }
                        Err(error) => art.retry(&key, job, &error),
                    }
                } else {
                    if let Some(refresh) = art.active_refresh(job.refresh)
                        && refresh.stopped
                    {
                        refresh.staged.remove(&key);
                    }
                    if let Err(error) = result {
                        art.record_cooldown(&error, Instant::now());
                    }
                }
                art.trim();
                cx.notify();
                this.pump_library_art(window, cx);
            });
        })
        .detach();
    }

    pub(super) fn schedule_artwork_wake(
        &mut self,
        now: Instant,
        include_visible: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let art = &mut self.library_art;
        let Some(when) = art.next_wake(now, include_visible) else {
            return;
        };
        if art.wake_at.is_some_and(|planned| planned <= when) {
            return;
        }
        art.wake_at = Some(when);
        cx.spawn_in(window, async move |view, cx| {
            cx.background_executor()
                .timer(when.saturating_duration_since(Instant::now()))
                .await;
            let _ = view.update_in(cx, |this, window, cx| {
                if this.library_art.wake_at == Some(when) {
                    this.library_art.wake_at = None;
                    this.pump_library_art(window, cx);
                }
            });
        })
        .detach();
    }
}
