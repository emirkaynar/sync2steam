#[cfg(all(test, windows))]
mod replacement_tests;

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
            Some(ArtworkRequest::Preferences { slots, portrait_mode: false })
                if slots == [ArtworkSlot::Hero]
        ));
        next.artwork_preferences = baseline.artwork_preferences.clone();
        assert!(offer.request(&next).is_none());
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
#[cfg(windows)]
use super::publish_to_steam::{ArtworkSlotCounts, CueRefresh};
use crate::{artwork::SLOTS as ARTWORK_SLOTS, desktop::shell::Desktop, settings::Settings};
#[cfg(windows)]
use crate::{artwork::ui::prepare_preference_artwork, workspace::Workspace};
use gpui_kit::{Context, Window};
#[cfg(windows)]
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};
use sync2steam_core::StoreProductId;
use sync2steam_steam::ArtworkSlot;
#[cfg(windows)]
use sync2steam_steam::{CachedReplacement, ChangedArtwork};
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
    Cues(CueRefresh),
    Slot {
        id: StoreProductId,
        slot: ArtworkSlot,
        choice: PathBuf,
        approval: Option<Box<ChangedArtwork>>,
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
    replacements: Vec<CachedReplacement>,
    details: Vec<String>,
    changed: Option<ManualReplacement>,
    slots: ArtworkSlotCounts,
}

#[cfg(windows)]
impl ArtworkResult {
    fn summary(&self) -> String {
        let counts = [
            (self.updated, "updated"),
            (self.slots.current, "already current"),
            (self.slots.kept, "kept in Steam"),
            (self.slots.unavailable, "unavailable"),
            (self.slots.deferred, "deferred"),
            (self.slots.failed, "failed"),
            (self.pending_icons, "icons queued for Apply"),
        ];
        let parts: Vec<_> = counts
            .into_iter()
            .filter(|(count, _)| *count > 0)
            .map(|(count, label)| format!("{count} {label}"))
            .collect();
        if parts.is_empty() {
            "No Steam artwork changes needed.".into()
        } else {
            parts.join(" · ")
        }
    }
}

#[cfg(windows)]
struct ManualReplacement {
    id: StoreProductId,
    choice: PathBuf,
    item: ChangedArtwork,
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
    let mut refresh = CueRefresh::None;
    let mut approval = None;
    let mut manual = None;
    let (expected_choices, portrait_mode, mut details) = match request {
        ArtworkRequest::Cues(scope) => {
            refresh = scope;
            (BTreeMap::new(), true, Vec::new())
        }
        ArtworkRequest::Slot {
            id,
            slot,
            choice,
            approval: approved,
        } => {
            refresh = CueRefresh::SelectedSlot;
            approval = approved;
            if approval.is_none() {
                manual = Some((id.clone(), choice.clone()));
            }
            if workspace
                .artwork_choice_for_preferences(settings, &id, slot)?
                .is_none_or(|saved| saved.path != choice)
            {
                return Err(ARTWORK_CHOICE_CHANGED.into());
            }
            (BTreeMap::from([((id, slot), choice)]), false, Vec::new())
        }
        ArtworkRequest::Matched { choices } => (choices, false, Vec::new()),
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
            unresolved: details.len(),
            slots: ArtworkSlotCounts {
                unavailable: details.len(),
                ..Default::default()
            },
            details,
            ..ArtworkResult::default()
        });
    }
    report(ArtworkProgress::Publishing(0, 0));
    let outcome = workspace.publish_artwork(
        settings,
        account,
        if portrait_mode && matches!(refresh, CueRefresh::None) {
            CueRefresh::All
        } else {
            refresh
        },
        &expected_choices,
        approval.as_deref(),
        |done, total| {
            report(ArtworkProgress::Publishing(done, total));
        },
    )?;
    let unresolved = details.len() + outcome.warnings.len() + outcome.replacements.len();
    let mut slots = outcome.slots;
    slots.unavailable += details.len();
    let changed = manual
        .zip(outcome.changed)
        .map(|((id, choice), item)| ManualReplacement { id, choice, item });
    details.extend(outcome.warnings);
    Ok(ArtworkResult {
        updated: outcome.updated,
        pending_icons: outcome.pending_icons,
        unresolved,
        details,
        changed,
        replacements: outcome.replacements,
        slots,
    })
}

impl Desktop {
    pub(crate) fn on_artwork_settings_saved(
        &mut self,
        previous: &Settings,
        _copies_changed: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let changes = changed_artwork_slots(previous, &self.settings);
        if !changes.is_empty() {
            self.stop_cached_art_refresh(cx);
            self.reload_details_artwork(window, cx);
        }
        #[cfg(windows)]
        if self.valid_account().is_some() && !self.managed.is_empty() && !changes.is_empty() {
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
        #[cfg(windows)]
        if previous.steam_root == self.settings.steam_root
            && previous.steam_profile == self.settings.steam_profile
            && !self.managed.is_empty()
            && (previous.grayscale_uninstalled_steam != self.settings.grayscale_uninstalled_steam
                || previous.visual_cues != self.settings.visual_cues
                || (self.settings.visual_cues.enabled()
                    && previous.store_badge_colors != self.settings.store_badge_colors)
                || (_copies_changed
                    && (self.settings.visual_cues.enabled()
                        || self.settings.grayscale_uninstalled_steam)))
        {
            self.update_cues(CueRefresh::All, window, cx);
        }
    }

    #[cfg(windows)]
    fn update_cues(&mut self, scope: CueRefresh, window: &Window, cx: &mut Context<Self>) {
        self.artwork_publication.replacements = None;
        if !self.can_apply_artwork_preferences() || self.is_busy() {
            let reason = self.target_error.clone().unwrap_or_else(|| {
                if self.pending_recovery {
                    "Review the interrupted Steam update before refreshing artwork.".into()
                } else if self.is_busy() {
                    "Another update is running. Retry when it finishes.".into()
                } else {
                    "Select a Steam profile with managed shortcuts before refreshing artwork."
                        .into()
                }
            });
            let busy = self.is_busy() && self.can_apply_artwork_preferences();
            self.artwork_publication.retry_cues = busy.then_some(scope);
            self.artwork_publication.set_issues(vec![reason], busy);
            self.footer
                .report("Visual cues saved. Artwork refresh paused.", true);
            return;
        }
        self.publish_artwork(ArtworkRequest::Cues(scope), window, cx);
    }

    pub(crate) fn game_badges_hidden(&self, id: &StoreProductId) -> bool {
        self.hidden_badges.contains(id.as_str())
    }

    pub(crate) fn toggle_game_badges(
        &mut self,
        id: StoreProductId,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let hide = !self.game_badges_hidden(&id);
        let Some(account) = self.valid_account() else {
            return;
        };
        #[cfg(windows)]
        if let Some(workspace) = self.workspace() {
            let settings = self.settings.clone();
            let source = id.to_string();
            self.job(
                "Saving badge preferences…",
                move || workspace.set_hidden_badges(&settings, account, id.as_str(), hide),
                move |this, result, window, cx| {
                    if let Some(hidden) = this.accept(result) {
                        this.hidden_badges = hidden;
                        this.invalidate_preview();
                        if this.managed.iter().any(|game| game.source_id == source) {
                            this.update_cues(CueRefresh::Game(source), window, cx);
                        }
                    }
                },
                window,
                cx,
            );
            return;
        }
        let _ = (account, window);
        if hide {
            self.hidden_badges.insert(id.to_string());
        } else {
            self.hidden_badges.remove(id.as_str());
        }
        cx.notify();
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
        if let Some(scope) = &self.artwork_publication.retry_cues {
            return Some(ArtworkRequest::Cues(scope.clone()));
        }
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
            if let Some(scope) = self.artwork_publication.retry_cues.clone() {
                self.update_cues(scope, _window, _cx);
                return;
            }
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
    pub(crate) fn resolve_changed_artwork(
        &mut self,
        replace: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_busy() || (replace && !self.can_apply_artwork_preferences()) {
            return;
        }
        let Some(review) = self.artwork_publication.changed.take() else {
            return;
        };
        self.feedback.epoch = self.feedback.epoch.wrapping_add(1);
        if !replace {
            self.footer.report("Kept the current Steam artwork.", false);
            return;
        }
        self.publish_artwork(
            ArtworkRequest::Slot {
                id: review.id,
                slot: review.item.slot(),
                choice: review.choice,
                approval: Some(Box::new(review.item)),
            },
            window,
            cx,
        );
    }

    #[cfg(windows)]
    pub(crate) fn resolve_cached_artwork(
        &mut self,
        replace: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_busy() || (replace && !self.can_apply_artwork_preferences()) {
            return;
        }
        let Some(items) = self.artwork_publication.listed_replacements() else {
            return;
        };
        if replace {
            self.publish_artwork(
                ArtworkRequest::Cues(CueRefresh::Replace(items.to_vec())),
                window,
                cx,
            );
        } else {
            let count = items.len();
            self.artwork_publication.advance_replacements(count);
            self.feedback.epoch = self.feedback.epoch.wrapping_add(1);
            self.footer.report("Kept the current Steam artwork.", false);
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
        let cue_scope = if let ArtworkRequest::Cues(scope) = &request {
            Some(scope.clone())
        } else {
            None
        };
        let preference_scope = match &request {
            ArtworkRequest::Preferences {
                slots,
                portrait_mode,
            } => Some((slots.clone(), *portrait_mode)),
            ArtworkRequest::Cues(_)
            | ArtworkRequest::Slot { .. }
            | ArtworkRequest::Matched { .. } => None,
        };
        let preferences = preference_scope.is_some() || cue_scope.is_some();
        let matched = matches!(&request, ArtworkRequest::Matched { .. });
        let icon = matches!(
            &request,
            ArtworkRequest::Slot {
                slot: ArtworkSlot::Icon,
                ..
            }
        );
        let manual_label = if let ArtworkRequest::Slot { id, slot, .. } = &request {
            self.managed
                .iter()
                .find(|game| game.source_id == id.as_str())
                .map(|game| format!("{} · {slot:?}", game.title))
        } else {
            None
        };
        self.artwork_publication.changed = None;
        self.feedback.epoch = self.feedback.epoch.wrapping_add(1);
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
                    let started = std::time::Instant::now();
                    let result = run_artwork_request(
                        &workspace, &settings, account, request, &products, |next| {
                            if let Ok(mut current) = progress.lock() {
                                *current = next;
                            }
                        },
                    );
                    let elapsed_ms = started.elapsed().as_millis();
                    use crate::diagnostics::{Event, failure_reason};
                    workspace.log(match &result {
                        Ok(done) => Event::ArtworkPublication {
                            elapsed_ms, updated: done.updated, pending_icons: done.pending_icons,
                            unresolved: done.unresolved, changed: done.changed.is_some(), cached: done.replacements.len(),
                            current: done.slots.current, kept: done.slots.kept, unavailable: done.slots.unavailable,
                            deferred: done.slots.deferred, failed: done.slots.failed,
                        },
                        Err(error) => Event::Outcome { operation: "Publish artwork", elapsed_ms,
                            failure: Some(failure_reason(error)) },
                    });
                    let recovery = workspace.pending_recovery(&settings, account).unwrap_or(false);
                    Ok((result, recovery))
                }
            },
            move |this, result, window, cx| {
                this.artwork_publication.progress = None;
                let Ok((mut result, recovery)) = result else {
                    return;
                };
                this.pending_recovery |= recovery;
                let choice_changed = result.as_ref().is_err_and(|error| error == ARTWORK_CHOICE_CHANGED);
                let retry = !recovery && result.as_ref().is_err_and(|error| {
                    failure_is_transient(error)
                });
                let unresolved = !result.as_ref().is_ok_and(|result| result.unresolved == 0);
                let replacing = matches!(cue_scope, Some(CueRefresh::Replace(_)));
                let mut kept = 0;
                let manual_conflict = result.as_mut().ok().and_then(|r| r.changed.take());
                let mut details = match &mut result {
                    Ok(r) => std::mem::take(&mut r.details),
                    Err(error) => vec![match manual_label {
                        Some(label) => format!("{label} — {error}"),
                        None => error.clone(),
                    }],
                };
                if let Some(scope) = cue_scope {
                    kept = this.artwork_publication.finish_cues(scope, result.as_mut().ok(), retry);
                } else if let Some((slots, portrait_mode)) = preference_scope {
                    if unresolved {
                        if let Some(offer) = &mut this.artwork_publication.offer {
                            offer.attempted_slots.extend(slots);
                            offer.attempted_portrait_mode |= portrait_mode;
                            offer.retry = retry;
                            offer.dismissed = !retry;
                        }
                    } else {
                        this.artwork_publication.offer = None;
                    }
                    this.reset_library_art();
                    this.reload_details_artwork(window, cx);
                } else if matched {
                    if !unresolved {
                        this.artwork_match_publication_finished();
                    }
                } else {
                    this.artwork_slot_publication_finished(retry);
                }
                this.feedback.epoch = this.feedback.epoch.wrapping_add(1);
                let changed = manual_conflict.is_some();
                this.artwork_publication.changed = manual_conflict;
                if changed || result.as_ref().is_ok_and(|r| r.unresolved == kept) {
                    details.clear();
                }
                if !replacing || !details.is_empty() {
                    this.artwork_publication.set_issues(details, preferences && retry);
                }
                let persistent = unresolved;
                let message: String = match result {
                    Ok(ArtworkResult { updated, pending_icons, unresolved: 0, .. }) if pending_icons > 0 => {
                        if updated > 0 {
                            "Artwork updated. Icons will be used the next time you add or remove games.".into()
                        } else {
                            "Icons saved for the next time you add or remove games.".into()
                        }
                    }
                    _ if changed => "Review the changed Steam image before replacing it.".into(),
                    _ if recovery => "Review the interrupted Steam update in Backups.".into(),
                    _ if choice_changed => ARTWORK_CHOICE_CHANGED.into(),
                    Ok(done) => done.summary(),
                    _ if icon => "Icon not queued. Review the artwork notice.".into(),
                    _ => "Artwork update paused. Review the artwork notice.".into(),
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
}

#[cfg(windows)]
fn failure_is_transient(error: &str) -> bool {
    crate::diagnostics::failure_reason(error) == "Background transaction in progress"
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
struct ReplacementOffer {
    scope: CueRefresh,
    items: Vec<CachedReplacement>,
}

#[cfg(windows)]
#[derive(Default)]
pub(crate) struct ArtworkPublication {
    changed: Option<ManualReplacement>,
    issues: Vec<String>,
    pub(crate) expanded: bool,
    issue_retry: bool,
    retry_cues: Option<CueRefresh>,
    replacements: Option<ReplacementOffer>,
    offer: Option<ArtworkOffer>,
    progress: Option<Arc<Mutex<ArtworkProgress>>>,
}

#[cfg(windows)]
impl ArtworkPublication {
    pub(crate) fn cancel_changed_image(&mut self) {
        self.changed = None;
    }

    pub(crate) fn changed_image(&self) -> Option<&ChangedArtwork> {
        self.changed.as_ref().map(|review| &review.item)
    }

    pub(crate) fn issues(&self) -> Option<(&[String], bool)> {
        (!self.issues.is_empty() && self.progress.is_none())
            .then_some((&self.issues, self.issue_retry))
    }

    pub(crate) fn dismiss_issues(&mut self) {
        if self.issue_retry {
            self.dismiss();
        }
        self.issues.clear();
        self.expanded = false;
    }

    fn set_issues(&mut self, details: Vec<String>, retry: bool) {
        self.issues = details;
        self.issue_retry = retry;
        self.expanded = false;
    }

    fn finish_cues(
        &mut self,
        scope: CueRefresh,
        result: Option<&mut ArtworkResult>,
        retry: bool,
    ) -> usize {
        if let CueRefresh::Replace(items) = scope {
            if result.is_some_and(|r| r.unresolved == 0) {
                self.advance_replacements(items.len());
            } else if let Some(offer) = self.replacements.take() {
                // Retry may only repeat the original check, never the approval.
                self.retry_cues = Some(offer.scope);
            }
            return 0;
        }
        let Some(result) = result else {
            self.replacements = None;
            self.retry_cues = retry.then_some(scope);
            return 0;
        };
        let kept = result.replacements.len();
        self.retry_cues = None;
        self.replacements = (kept > 0).then(|| ReplacementOffer {
            scope,
            items: std::mem::take(&mut result.replacements),
        });
        kept
    }

    // Only authorize images the user can see in the current notice.
    pub(crate) fn listed_replacements(&self) -> Option<&[CachedReplacement]> {
        let items = &self.replacements.as_ref()?.items;
        self.progress
            .is_none()
            .then(|| &items[..items.len().min(2)])
    }
    fn advance_replacements(&mut self, count: usize) {
        if let Some(offer) = &mut self.replacements {
            offer.items.drain(..count);
            if offer.items.is_empty() {
                self.replacements = None;
            }
        }
    }
    pub(crate) fn retrying_cues(&self) -> bool {
        self.retry_cues.is_some()
    }
    pub(crate) fn clear_offer(&mut self) {
        self.changed = None;
        self.set_issues(Vec::new(), false);
        self.replacements = None;
        self.retry_cues = None;
        self.offer = None;
    }
    pub(crate) fn dismiss(&mut self) {
        self.retry_cues = None;
        if let Some(offer) = &mut self.offer {
            offer.dismissed = true;
        }
    }
    pub(crate) fn offer_retry(&self) -> Option<bool> {
        if self.retry_cues.is_some() && self.progress.is_none() {
            return Some(true);
        }
        let offer = self.offer.as_ref()?;
        (!offer.dismissed && self.progress.is_none()).then_some(offer.retry)
    }
}
