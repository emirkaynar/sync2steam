#[cfg(test)]
mod tests {
    use crate::{artwork::SLOTS as ARTWORK_SLOTS, settings::Settings};
    use sync2steam_steam::ArtworkSlot;

    use super::changed_artwork_slots;

    #[test]
    fn refresh_scope_is_limited_to_changed_slots_unless_content_policy_changes() {
        let old = Settings::default();
        let mut new = old.clone();
        new.artwork_download_concurrency = 5;
        assert!(changed_artwork_slots(&old, &new).is_empty());
        new.artwork_preferences
            .slot_mut(ArtworkSlot::Portrait)
            .style = "alternate".into();
        assert_eq!(changed_artwork_slots(&old, &new), [ArtworkSlot::Portrait]);
        new.artwork_preferences.humor = true;
        assert_eq!(changed_artwork_slots(&old, &new), ARTWORK_SLOTS);
    }

    #[cfg(windows)]
    #[test]
    fn preference_offer_coalesces_changes_and_drops_reverted_slots() {
        use super::{ArtworkOffer, ArtworkRequest};

        let baseline = Settings::default();
        let offer = ArtworkOffer {
            baseline: Some(baseline.clone()),
            attempted_slots: Default::default(),
            attempted_portrait_mode: false,
            dismissed: false,
            retry: false,
        };
        let mut next = baseline.clone();
        next.artwork_preferences.slot_mut(ArtworkSlot::Hero).style = "alternate".into();
        next.grayscale_uninstalled_steam = true;
        assert!(matches!(
            offer.request(&next),
            Some(ArtworkRequest::Preferences { slots, portrait_mode: true })
                if slots == [ArtworkSlot::Hero]
        ));
        next.artwork_preferences = baseline.artwork_preferences.clone();
        assert!(matches!(
            offer.request(&next),
            Some(ArtworkRequest::Preferences { slots, portrait_mode: true }) if slots.is_empty()
        ));
        assert!(offer.request(&baseline).is_none());
    }

    #[cfg(windows)]
    #[test]
    fn reverted_preferences_still_reconcile_slots_from_a_partial_publication() {
        use super::{ArtworkOffer, ArtworkRequest};

        let baseline = Settings::default();
        let offer = ArtworkOffer {
            baseline: Some(baseline.clone()),
            attempted_slots: [ArtworkSlot::Logo].into(),
            attempted_portrait_mode: true,
            dismissed: false,
            retry: true,
        };
        assert!(matches!(
            offer.request(&baseline),
            Some(ArtworkRequest::Preferences { slots, portrait_mode: true })
                if slots == [ArtworkSlot::Logo]
        ));
    }
}
use crate::{artwork::SLOTS as ARTWORK_SLOTS, desktop::shell::Desktop, settings::Settings};
#[cfg(windows)]
use crate::{
    artwork::ui::prepare_preference_artwork, desktop::shell::live_status, workspace::Workspace,
};
#[cfg(windows)]
use gpui_kit::component::Sizable;
use gpui_kit::{AnyElement, Context, Window};
#[cfg(windows)]
use gpui_kit::{IntoElement, ParentElement, Styled, div, px};
#[cfg(windows)]
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};
#[cfg(windows)]
use sync2steam_core::StoreProductId;
use sync2steam_steam::ArtworkSlot;
#[cfg(windows)]
struct ArtworkOffer {
    baseline: Option<Settings>,
    attempted_slots: BTreeSet<ArtworkSlot>,
    attempted_portrait_mode: bool,
    dismissed: bool,
    retry: bool,
}

#[cfg(windows)]
impl ArtworkOffer {
    fn request(&self, settings: &Settings) -> Option<ArtworkRequest> {
        let mut slots = self.attempted_slots.clone();
        let mut portrait_mode = self.attempted_portrait_mode;
        if let Some(baseline) = &self.baseline {
            slots.extend(changed_artwork_slots(baseline, settings));
            portrait_mode |=
                baseline.grayscale_uninstalled_steam != settings.grayscale_uninstalled_steam;
        } else {
            slots.extend(ARTWORK_SLOTS);
            portrait_mode = true;
        }
        let slots: Vec<_> = slots.into_iter().collect();
        (!slots.is_empty() || portrait_mode).then_some(ArtworkRequest::Preferences {
            slots,
            portrait_mode,
        })
    }
}

#[cfg(windows)]
pub(crate) enum ArtworkRequest {
    Slot {
        id: StoreProductId,
        slot: ArtworkSlot,
        choice: PathBuf,
    },
    Matched {
        choices: BTreeMap<(StoreProductId, ArtworkSlot), PathBuf>,
    },
    Preferences {
        slots: Vec<ArtworkSlot>,
        portrait_mode: bool,
    },
}

#[cfg(windows)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ArtworkProgress {
    Downloading(usize, usize),
    Publishing(usize, usize),
}

#[cfg(windows)]
const ARTWORK_CHOICE_CHANGED: &str = "The artwork choice changed. Select the image again.";

#[cfg(windows)]
#[derive(Default)]
struct ArtworkResult {
    updated: usize,
    pending_icons: usize,
    unresolved: usize,
}

#[cfg(windows)]
fn run_artwork_request(
    workspace: &Workspace,
    settings: &Settings,
    account: u32,
    request: ArtworkRequest,
    products: &[(StoreProductId, String)],
    mut report: impl FnMut(ArtworkProgress),
) -> Result<ArtworkResult, String> {
    let (expected_choices, portrait_mode, unresolved) = match request {
        ArtworkRequest::Slot { id, slot, choice } => {
            if workspace
                .artwork_choice_for_preferences(settings, &id, slot)?
                .is_none_or(|saved| saved.path != choice)
            {
                return Err(ARTWORK_CHOICE_CHANGED.into());
            }
            (BTreeMap::from([((id, slot), choice)]), false, 0)
        }
        ArtworkRequest::Matched { choices } => (choices, false, 0),
        ArtworkRequest::Preferences {
            slots,
            portrait_mode,
        } => {
            let (targets, unresolved) =
                prepare_preference_artwork(workspace, settings, products, &slots, |done, total| {
                    report(ArtworkProgress::Downloading(done, total));
                });
            (targets, portrait_mode, unresolved)
        }
    };
    if expected_choices.is_empty() && !portrait_mode {
        return Ok(ArtworkResult {
            unresolved,
            ..ArtworkResult::default()
        });
    }
    let mut targets = BTreeMap::<_, BTreeSet<_>>::new();
    for (id, slot) in expected_choices.keys() {
        targets.entry(id.clone()).or_default().insert(*slot);
    }
    report(ArtworkProgress::Publishing(0, 0));
    let outcome = workspace.publish_artwork(
        settings,
        account,
        &targets,
        portrait_mode,
        &expected_choices,
        |done, total| {
            report(ArtworkProgress::Publishing(done, total));
        },
    )?;
    Ok(ArtworkResult {
        updated: outcome.updated,
        pending_icons: outcome.pending_icons,
        unresolved: unresolved + outcome.warnings.len(),
    })
}

impl Desktop {
    pub(crate) fn on_artwork_settings_saved(
        &mut self,
        previous: &Settings,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let changes = changed_artwork_slots(previous, &self.settings);
        if !changes.is_empty() {
            self.stop_cached_art_refresh(cx);
            self.reload_details_artwork(window, cx);
        }
        #[cfg(windows)]
        if self.valid_account().is_some()
            && !self.managed.is_empty()
            && (!changes.is_empty()
                || previous.grayscale_uninstalled_steam
                    != self.settings.grayscale_uninstalled_steam)
        {
            let offer = self
                .artwork_publication
                .offer
                .get_or_insert_with(|| ArtworkOffer {
                    baseline: Some(previous.clone()),
                    attempted_slots: BTreeSet::new(),
                    attempted_portrait_mode: false,
                    dismissed: false,
                    retry: false,
                });
            offer.dismissed = false;
            offer.retry = false;
            self.feedback.epoch = self.feedback.epoch.wrapping_add(1);
            if self.artwork_preference_request().is_none() {
                self.artwork_publication.offer = None;
            }
        }
    }

    pub(crate) fn start_downloaded_artwork_refresh(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.request_cached_art_refresh(ARTWORK_SLOTS.to_vec(), window, cx);
    }

    #[cfg(windows)]
    pub(crate) fn artwork_preference_request(&self) -> Option<ArtworkRequest> {
        let offer = self.artwork_publication.offer.as_ref()?;
        offer.request(&self.settings)
    }

    pub(crate) fn can_apply_artwork_preferences(&self) -> bool {
        #[cfg(windows)]
        {
            self.valid_account().is_some()
                && !self.managed.is_empty()
                && !self.pending_recovery
                && self.target_error.is_none()
        }
        #[cfg(not(windows))]
        false
    }

    pub(crate) fn apply_artwork_preferences(&mut self, _window: &Window, _cx: &mut Context<Self>) {
        #[cfg(windows)]
        if self.can_apply_artwork_preferences() && !self.is_busy() {
            self.artwork_publication
                .offer
                .get_or_insert_with(|| ArtworkOffer {
                    baseline: None,
                    attempted_slots: BTreeSet::new(),
                    attempted_portrait_mode: false,
                    dismissed: false,
                    retry: false,
                });
            if let Some(request) = self.artwork_preference_request() {
                self.publish_artwork(request, _window, _cx);
            }
        }
    }

    #[cfg(windows)]
    pub(crate) fn publish_artwork(
        &mut self,
        request: ArtworkRequest,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_busy() || self.pending_recovery || self.target_error.is_some() {
            return;
        }
        let (Some(workspace), Some(account)) = (self.workspace(), self.valid_account()) else {
            return;
        };
        let preference_scope = match &request {
            ArtworkRequest::Preferences {
                slots,
                portrait_mode,
            } => Some((slots.clone(), *portrait_mode)),
            ArtworkRequest::Slot { .. } | ArtworkRequest::Matched { .. } => None,
        };
        let preferences = preference_scope.is_some();
        let matched = matches!(&request, ArtworkRequest::Matched { .. });
        let icon = matches!(
            &request,
            ArtworkRequest::Slot {
                slot: ArtworkSlot::Icon,
                ..
            }
        );
        let settings = self.settings.clone();
        let downloads = preference_scope
            .as_ref()
            .is_some_and(|(slots, _)| !slots.is_empty());
        let products: Vec<_> = if downloads {
            self.managed
                .iter()
                .filter_map(|game| {
                    let (store, product) = game.source_id.split_once(':')?;
                    let id = StoreProductId::new(store, product)?;
                    Some((id, game.title.clone()))
                })
                .collect()
        } else {
            Vec::new()
        };
        let progress = Arc::new(Mutex::new(if downloads {
            ArtworkProgress::Downloading(0, 0)
        } else {
            ArtworkProgress::Publishing(0, 0)
        }));
        self.artwork_publication.progress = Some(progress.clone());
        self.stop_cached_art_refresh(cx);
        self.library_job(
            "Updating artwork…",
            "Couldn’t update artwork",
            {
                let progress = progress.clone();
                move || {
                    let result = run_artwork_request(
                        &workspace, &settings, account, request, &products, |next| {
                            if let Ok(mut current) = progress.lock() {
                                *current = next;
                            }
                        },
                    );
                    let recovery = workspace.pending_recovery(&settings, account).unwrap_or(false);
                    Ok((result, recovery))
                }
            },
            move |this, result, window, cx| {
                this.artwork_publication.progress = None;
                let Ok((result, recovery)) = result else {
                    return;
                };
                this.pending_recovery |= recovery;
                let choice_changed = result.as_ref().is_err_and(|error| error == ARTWORK_CHOICE_CHANGED);
                let retry = !choice_changed && !result.as_ref().is_ok_and(|result| result.unresolved == 0);
                if let Some((slots, portrait_mode)) = preference_scope {
                    if retry {
                        if let Some(offer) = &mut this.artwork_publication.offer {
                            offer.attempted_slots.extend(slots);
                            offer.attempted_portrait_mode |= portrait_mode;
                            offer.retry = true;
                            offer.dismissed = false;
                        }
                    } else {
                        this.artwork_publication.offer = None;
                    }
                    this.reset_library_art();
                    this.reload_details_artwork(window, cx);
                } else if matched {
                    if !retry {
                        this.artwork_match_publication_finished();
                    }
                } else {
                    this.artwork_slot_publication_finished(retry);
                }
                let persistent = retry || choice_changed;
                let message: String = match result {
                    Ok(ArtworkResult { updated, pending_icons, unresolved: 0 }) if pending_icons > 0 => {
                        if updated > 0 {
                            "Artwork updated. Icons will be used the next time you add or remove games.".into()
                        } else {
                            "Icons saved for the next time you add or remove games.".into()
                        }
                    }
                    Ok(ArtworkResult { updated: 0, unresolved: 0, .. }) if preferences => "Artwork is up to date.".into(),
                    Ok(ArtworkResult { unresolved: 0, .. }) => "Artwork updated".into(),
                    Ok(ArtworkResult { updated, unresolved, .. }) if preferences => {
                        format!("{updated} updated · {unresolved} skipped or failed")
                    }
                    _ if recovery => "Review Steam recovery before retrying artwork.".into(),
                    _ if choice_changed => ARTWORK_CHOICE_CHANGED.into(),
                    _ if preferences => "Artwork update paused. Check the Steam profile and retry.".into(),
                    _ if icon => "Couldn’t save the icon for the next Apply. Check the Steam profile and retry.".into(),
                    _ => "Steam couldn’t use this image. Check the selected profile and retry.".into(),
                };
                this.footer.report(message.clone(), persistent);
                this.status = Some(message);
            },
            window,
            cx,
        );
        cx.spawn_in(window, async move |view, cx| {
            let mut previous = None;
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(120))
                    .await;
                let next = progress.lock().ok().map(|progress| *progress);
                let active = view
                    .update_in(cx, |this, _, cx| {
                        let active = this
                            .artwork_publication
                            .progress
                            .as_ref()
                            .is_some_and(|job| Arc::ptr_eq(job, &progress));
                        if active && next != previous {
                            cx.notify();
                        }
                        active
                    })
                    .unwrap_or(false);
                if !active {
                    break;
                }
                previous = next;
            }
        })
        .detach();
    }

    #[cfg(windows)]
    pub(crate) fn artwork_publication_state(&self) -> Option<(&'static str, usize, usize)> {
        Some(
            match *self.artwork_publication.progress.as_ref()?.lock().ok()? {
                ArtworkProgress::Downloading(done, total) => ("Refreshing artwork", done, total),
                ArtworkProgress::Publishing(done, total) => ("Updating Steam artwork", done, total),
            },
        )
    }

    pub(crate) fn artwork_publication_progress(&self, _cx: &Context<Self>) -> Option<AnyElement> {
        #[cfg(windows)]
        {
            use gpui_kit::component::progress::Progress;
            let (label, done, total) = self.artwork_publication_state()?;
            let status = if total == 0 {
                format!("{label}…")
            } else {
                format!("{label} · {done} of {total}")
            };
            let percentage = if total == 0 {
                0.
            } else {
                100. * done as f32 / total as f32
            };
            Some(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(live_status(
                        "artwork-publication-status",
                        status.clone(),
                        _cx,
                    ))
                    .child(
                        Progress::new("artwork-publication-progress")
                            .small()
                            .w(px(168.))
                            .loading(total == 0)
                            .value(percentage)
                            .accessibility_label(status),
                    )
                    .into_any_element(),
            )
        }
        #[cfg(not(windows))]
        None
    }
}

pub(crate) fn changed_artwork_slots(previous: &Settings, next: &Settings) -> Vec<ArtworkSlot> {
    let (old, new) = (&previous.artwork_preferences, &next.artwork_preferences);
    if (old.adult, old.humor, old.flashing) != (new.adult, new.humor, new.flashing) {
        ARTWORK_SLOTS.to_vec()
    } else {
        ARTWORK_SLOTS
            .into_iter()
            .filter(|&slot| old.slot(slot) != new.slot(slot))
            .collect()
    }
}

#[cfg(windows)]
#[derive(Default)]
pub(crate) struct ArtworkPublication {
    offer: Option<ArtworkOffer>,
    progress: Option<Arc<Mutex<ArtworkProgress>>>,
}

#[cfg(windows)]
impl ArtworkPublication {
    pub(crate) fn clear_offer(&mut self) {
        self.offer = None;
    }
    pub(crate) fn dismiss(&mut self) {
        if let Some(offer) = &mut self.offer {
            offer.dismissed = true;
        }
    }
    pub(crate) fn offer_retry(&self) -> Option<bool> {
        let offer = self.offer.as_ref()?;
        (!offer.dismissed && self.progress.is_none()).then_some(offer.retry)
    }
}
