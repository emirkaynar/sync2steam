use std::collections::BTreeSet;

use super::{
    ownership::{OwnedArt, validate_source},
    *,
};
use crate::{artwork::ArtworkSlot, shortcuts::Document};

/// One changed slot in a reviewed live artwork transaction.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LiveArtworkChange {
    pub source_id: String,
    pub title: String,
    pub app_id: u32,
    pub slot: ArtworkSlot,
}

/// A review that can only publish artwork for existing managed shortcuts.
#[derive(Clone, Debug)]
pub struct LiveArtworkPlan {
    plan: Plan,
    slots: Vec<LiveArtworkChange>,
    app_ids: Vec<u32>,
    scheduled_cues: bool,
}

/// A review limited to rendering existing owned portraits from their color originals.
#[derive(Clone, Debug)]
pub struct ScheduledPortraitPlan {
    artwork: LiveArtworkPlan,
    modes: BTreeMap<String, bool>,
}

impl ScheduledPortraitPlan {
    pub fn group_backup(&mut self, update: &std::sync::Arc<crate::BackupUpdate>) {
        self.artwork.group_backup(update);
    }

    pub fn plan(&self) -> &Plan {
        self.artwork.plan()
    }

    pub fn slots(&self) -> &[LiveArtworkChange] {
        self.artwork.slots()
    }
}

impl LiveArtworkPlan {
    pub fn group_backup(&mut self, update: &std::sync::Arc<crate::BackupUpdate>) {
        self.plan.group_backup(update);
    }

    pub fn plan(&self) -> &Plan {
        &self.plan
    }

    pub fn slots(&self) -> &[LiveArtworkChange] {
        &self.slots
    }

    /// Identify a reviewed live batch across prior batches in the same review.
    pub fn fingerprint(&self) -> String {
        let scope = (
            self.plan.artwork_fingerprint(),
            &self.plan.grid,
            &self.plan.state_directories,
        );
        files::hash(format!("{scope:?}").as_bytes())
    }
}

impl ManagedProfile {
    /// Build a live-only review from artwork refresh requests. Other requests
    /// and icons require the ordinary closed-client transaction.
    pub fn preview_live_artwork(
        &self,
        requested: &[ChangeRequest],
        grayscale: bool,
    ) -> io::Result<LiveArtworkPlan> {
        for request in requested {
            if !matches!(request, ChangeRequest::RefreshArtwork { artwork, .. }
                if artwork.iter().all(|art| art.slot != ArtworkSlot::Icon))
            {
                return Err(invalid(
                    "only portrait, landscape, hero and logo can be published live",
                ));
            }
        }
        let plan = self.preview_with_portraits(requested, grayscale)?;
        self.finish_live_artwork(plan)
    }

    /// Plan grayscale or original-color rendering for existing owned portraits.
    pub fn preview_scheduled_portraits(
        &self,
        modes: &BTreeMap<String, bool>,
    ) -> io::Result<ScheduledPortraitPlan> {
        if modes.len() > MAX_BATCH {
            return Err(invalid("too many portraits in one reviewed batch"));
        }
        self.check_location()?;
        if self.pending_recovery()? {
            return Err(conflict(
                "recover the interrupted artwork transaction first",
            ));
        }
        let (mut plan, mut ledger, document) = self.prepare_inputs(&[], false)?;
        let artwork_index = self.grid_index()?;
        for (source_id, &grayscale) in modes {
            validate_source(source_id)?;
            let binding = ledger
                .entries
                .get_mut(source_id)
                .ok_or_else(|| conflict("the reviewed portrait shortcut is no longer managed"))?;
            self.verify_binding(&document, binding)?;
            let first_edit = plan.edits.len();
            self.plan_portrait_mode(binding, None, grayscale, &mut plan, &artwork_index)?;
            if plan.edits.len() > first_edit {
                let artwork_changes = usize::from(
                    plan.edits[first_edit..]
                        .iter()
                        .any(|edit| matches!(edit.target, Target::Art { .. })),
                );
                plan.changes
                    .push(binding.change(source_id, ChangeKind::Update, artwork_changes));
            }
        }
        if !plan.edits.is_empty() {
            plan.edits.push(Edit::new(
                Target::Ledger,
                plan.state_before.clone(),
                Some(transaction::encode(&ledger)?.into()),
            ));
            plan.edits.sort_by_key(Edit::publish_order);
            transaction::validate_edits(&plan.edits)?;
        }
        Ok(ScheduledPortraitPlan {
            artwork: self.finish_live_artwork(plan)?,
            modes: modes.clone(),
        })
    }

    /// Bounded artwork-only plan for refreshing existing, verified owned slots.
    pub fn preview_scheduled_cues(
        &self,
        requests: &[ChangeRequest],
    ) -> io::Result<LiveArtworkPlan> {
        use crate::artwork::CueArtwork;
        if requests.iter().any(|request| {
            !matches!(request, ChangeRequest::RefreshArtwork { artwork, .. } if artwork.iter().all(|art| {
                art.changed_approval.is_none() && art.replacement.is_none() && (art.expected.is_some() || art.expected_clean.is_some())
                    && matches!(art.cues, Some(CueArtwork::Prepared(_) | CueArtwork::Fallback(..)))
            }))
        }) {
            return Err(invalid("scheduled cues require a previously owned portrait or hero"));
        }
        let mut result = self.preview_live_artwork(requests, false)?;
        result.scheduled_cues = true;
        Ok(result)
    }

    /// Legacy consent authorizes only grayscale transitions on otherwise clean portraits.
    pub fn preview_scheduled_grayscale_cues(
        &self,
        requests: &[ChangeRequest],
    ) -> io::Result<LiveArtworkPlan> {
        use crate::artwork::CueArtwork;
        if requests.iter().any(|request| {
            !matches!(request, ChangeRequest::RefreshArtwork { artwork, .. } if artwork.iter().all(|art| {
                let Some(CueArtwork::Prepared(next)) = &art.cues else { return false; };
                let clean = |spec: &crate::cues::RenderSpec| spec.status.is_none() && spec.stores.is_empty();
                art.slot == ArtworkSlot::Portrait && clean(&next.spec)
                    && art.expected.as_ref().is_some_and(|prior| {
                        !matches!(prior.source, crate::ArtworkSource::Fallback { .. })
                            && clean(&prior.spec) && prior.source == next.source
                    })
            }))
        }) {
            return Err(invalid("legacy artwork consent permits only grayscale portrait changes"));
        }
        self.preview_scheduled_cues(requests)
    }

    pub fn apply_scheduled_cues_closed(
        &self,
        reviewed: &LiveArtworkPlan,
        before_commit: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<ApplyOutcome> {
        if !reviewed.scheduled_cues {
            return Err(invalid("a scheduled cues review is required"));
        }
        self.apply_reviewed(
            reviewed.plan(),
            &files::steam_closed,
            || Ok(self.preview_scheduled_cues(&reviewed.plan.requested)?.plan),
            before_commit,
        )
    }

    #[cfg(feature = "test-fixtures")]
    pub fn apply_scheduled_cues_closed_fixture(
        &self,
        reviewed: &LiveArtworkPlan,
        fence: &dyn Fn() -> io::Result<()>,
        before_commit: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<ApplyOutcome> {
        if !reviewed.scheduled_cues {
            return Err(invalid("a scheduled cues review is required"));
        }
        let fixture_fence = || {
            fence()?;
            let launcher = self.location.root.join("steam.exe");
            if files::read(&launcher, 0)?.is_some_and(|snapshot| snapshot.id == self.launcher) {
                Ok(())
            } else {
                Err(conflict(
                    "fixture apply requires the original empty steam.exe",
                ))
            }
        };
        self.apply_reviewed(
            reviewed.plan(),
            &fixture_fence,
            || Ok(self.preview_scheduled_cues(&reviewed.plan.requested)?.plan),
            before_commit,
        )
    }

    fn finish_live_artwork(&self, plan: Plan) -> io::Result<LiveArtworkPlan> {
        let slots = self.validate_live_artwork_plan(&plan)?;
        let app_ids = slots
            .iter()
            .map(|change| change.app_id)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        Ok(LiveArtworkPlan {
            plan,
            slots,
            app_ids,
            scheduled_cues: false,
        })
    }

    fn validate_live_artwork_plan(&self, plan: &Plan) -> io::Result<Vec<LiveArtworkChange>> {
        if plan.edits.is_empty() {
            return Ok(Vec::new());
        }
        if plan.grid.is_none() || plan.shortcuts_before.is_none() {
            return Err(conflict(
                "live artwork requires an existing Steam grid and shortcuts file",
            ));
        }
        let prior = self.ledger(plan.state_before.as_ref())?;
        let ledger = plan
            .edits
            .iter()
            .find(|edit| edit.target == Target::Ledger)
            .filter(|edit| edit.before == plan.state_before && edit.before.is_some())
            .and_then(|edit| edit.after.as_deref())
            .ok_or_else(|| conflict("Close Steam before restoring the same cleared artwork"))?;
        let next = self.parse_ledger(ledger)?;
        let mut expected = prior;
        let sources: BTreeMap<_, _> = plan
            .changes
            .iter()
            .map(|change| (change.app_id, (&change.source_id, &change.title)))
            .collect();
        let mut changed = BTreeSet::new();
        for edit in &plan.edits {
            let (app_id, slot) = match edit.target {
                Target::Ledger => continue,
                Target::Art { app_id, slot } if slot != ArtworkSlot::Icon => (app_id, slot),
                Target::OriginalPortrait { app_id } => (app_id, ArtworkSlot::Portrait),
                _ => {
                    return Err(invalid(
                        "live artwork cannot change Steam shortcut data or icons",
                    ));
                }
            };
            let (source_id, _) = sources
                .get(&app_id)
                .ok_or_else(|| invalid("live artwork has no reviewed shortcut"))?;
            let binding = expected
                .entries
                .get_mut(source_id.as_str())
                .filter(|binding| binding.app_id == app_id)
                .ok_or_else(|| conflict("the reviewed shortcut is no longer managed"))?;
            let digest = edit.after.as_deref().map(files::hash);
            if matches!(edit.target, Target::OriginalPortrait { .. }) {
                binding.color_original = digest;
            } else if let Some(digest) = digest {
                let updated = next
                    .entries
                    .get(source_id.as_str())
                    .ok_or_else(|| conflict("the reviewed shortcut is no longer managed"))?;
                if slot == ArtworkSlot::Portrait
                    && edit.before.is_none()
                    && plan.art_before.get(&Target::OriginalPortrait { app_id }) == Some(&None)
                    && updated.color_original.is_none()
                {
                    // A freshly selected image can fill a cleared slot whose
                    // old private original is also gone.
                    binding.color_original = None;
                }
                let metadata = updated
                    .art
                    .get(&slot)
                    .and_then(|owned| owned.metadata.clone());
                binding.art.insert(slot, OwnedArt { digest, metadata });
            } else if slot == ArtworkSlot::Portrait
                && binding.art.get(&slot).is_some_and(|owned| {
                    owned.metadata.as_ref().is_some_and(|metadata| {
                        matches!(metadata.source, crate::ArtworkSource::Fallback { .. })
                    })
                })
            {
                binding.art.remove(&slot);
            } else {
                return Err(invalid(
                    "only an owned fallback portrait may be removed live",
                ));
            }
            changed.insert((app_id, slot));
        }
        for (target, before) in &plan.art_before {
            let Target::Art { app_id, slot } = target else {
                continue;
            };
            if !matches!(slot, ArtworkSlot::Portrait | ArtworkSlot::Hero) {
                continue;
            }
            let Some((source_id, _)) = sources.get(app_id) else {
                continue;
            };
            let binding = expected
                .entries
                .get_mut(source_id.as_str())
                .ok_or_else(|| conflict("the reviewed shortcut is no longer managed"))?;
            let Some(existing) = binding.art.get_mut(slot) else {
                continue;
            };
            let Some(updated) = next
                .entries
                .get(source_id.as_str())
                .and_then(|binding| binding.art.get(slot))
            else {
                continue;
            };
            if existing != updated && existing.digest == updated.digest && before.is_some() {
                existing.metadata.clone_from(&updated.metadata);
                changed.insert((*app_id, *slot));
            }
        }
        if expected != next || changed.is_empty() {
            return Err(invalid(
                "live artwork would change unrelated ownership data",
            ));
        }
        Ok(changed
            .into_iter()
            .map(|(app_id, slot)| {
                let (source_id, title) = sources[&app_id];
                LiveArtworkChange {
                    source_id: source_id.clone(),
                    title: title.clone(),
                    app_id,
                    slot,
                }
            })
            .collect())
    }

    /// Publish a live-only review using a fence for the active Steam process,
    /// destination profile and application review state.
    pub fn apply_live_artwork(
        &self,
        reviewed: &LiveArtworkPlan,
        fence: impl Fn() -> io::Result<()>,
    ) -> io::Result<ApplyOutcome> {
        self.apply_live_artwork_with_check(reviewed, fence, || Ok(()))
    }

    pub fn apply_live_artwork_with_check(
        &self,
        reviewed: &LiveArtworkPlan,
        fence: impl Fn() -> io::Result<()>,
        before_commit: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<ApplyOutcome> {
        self.apply_reviewed_live_artwork(
            reviewed,
            || {
                if reviewed.scheduled_cues {
                    self.preview_scheduled_cues(&reviewed.plan.requested)
                } else {
                    self.preview_live_artwork(&reviewed.plan.requested, reviewed.plan.grayscale)
                }
            },
            fence,
            before_commit,
        )
    }

    pub fn apply_scheduled_portraits_live(
        &self,
        reviewed: &ScheduledPortraitPlan,
        fence: impl Fn() -> io::Result<()>,
        before_commit: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<ApplyOutcome> {
        self.apply_reviewed_live_artwork(
            &reviewed.artwork,
            || Ok(self.preview_scheduled_portraits(&reviewed.modes)?.artwork),
            fence,
            before_commit,
        )
    }

    pub fn apply_scheduled_portraits_closed(
        &self,
        reviewed: &ScheduledPortraitPlan,
        before_commit: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<ApplyOutcome> {
        self.apply_scheduled_portraits_with(reviewed, &files::steam_closed, before_commit)
    }

    #[cfg(feature = "test-fixtures")]
    pub fn apply_scheduled_portraits_closed_fixture(
        &self,
        reviewed: &ScheduledPortraitPlan,
        fence: &dyn Fn() -> io::Result<()>,
        before_commit: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<ApplyOutcome> {
        let fixture_fence = || {
            fence()?;
            let launcher = self.location.root.join("steam.exe");
            if files::read(&launcher, 0)?.is_some_and(|snapshot| snapshot.id == self.launcher) {
                Ok(())
            } else {
                Err(conflict(
                    "fixture apply requires the original empty steam.exe",
                ))
            }
        };
        self.apply_scheduled_portraits_with(reviewed, &fixture_fence, before_commit)
    }

    fn apply_scheduled_portraits_with(
        &self,
        reviewed: &ScheduledPortraitPlan,
        fence: &dyn Fn() -> io::Result<()>,
        before_commit: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<ApplyOutcome> {
        self.apply_reviewed(
            reviewed.plan(),
            fence,
            || {
                Ok(self
                    .preview_scheduled_portraits(&reviewed.modes)?
                    .artwork
                    .plan)
            },
            before_commit,
        )
    }

    fn apply_reviewed_live_artwork(
        &self,
        reviewed: &LiveArtworkPlan,
        rebuild: impl Fn() -> io::Result<LiveArtworkPlan>,
        fence: impl Fn() -> io::Result<()>,
        before_commit: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<ApplyOutcome> {
        let plan = &reviewed.plan;
        if plan.location != self.location
            || plan.state != self.state
            || plan.launcher != self.launcher
        {
            return Err(conflict(
                "reviewed live artwork has a different destination",
            ));
        }
        fence()?;
        let fresh = rebuild()?;
        if !plan.same_scoped_snapshot(&fresh.plan)
            || plan.state_directories != fresh.plan.state_directories
        {
            return Err(conflict(
                "Steam artwork or shortcut ownership changed after review",
            ));
        }
        if fresh.plan.edits.is_empty() {
            return Ok(ApplyOutcome { files_changed: 0 });
        }
        drop(fresh);
        let _guard = transaction::lock(self, &fence)?;
        let fresh = rebuild()?;
        if !plan.same_scoped_snapshot(&fresh.plan)
            || plan.state_directories != fresh.plan.state_directories
        {
            return Err(conflict(
                "live artwork inputs changed while acquiring the write lock",
            ));
        }
        before_commit()?;
        transaction::commit(
            self,
            &fresh.plan.edits,
            &fresh.plan.art_before,
            transaction::DirectoryChecks {
                grid: fresh.plan.grid.as_deref(),
                cloudstorage: None,
            },
            fresh.plan.shortcuts_before.as_ref(),
            transaction::CommitScope::LiveArtwork(&fresh.app_ids, plan.backup_update.as_deref()),
            &fence,
        )
    }

    pub(crate) fn verify_backed_up_live_artwork_anchor(
        &self,
        shortcuts: &Option<Snapshot>,
        ledger_data: &[u8],
        app_ids: &[u32],
    ) -> io::Result<()> {
        let ledger = self.parse_ledger(ledger_data)?;
        let document = Document::read(shortcuts.as_ref().map(|file| file.bytes.as_ref()))?;
        let bindings: BTreeMap<_, _> = ledger
            .entries
            .values()
            .map(|binding| (binding.app_id, binding))
            .collect();
        for app_id in app_ids {
            let binding = bindings.get(app_id).ok_or_else(|| {
                conflict("the live artwork backup has no managed shortcut binding")
            })?;
            let row = self.verify_binding(&document, binding)?;
            self.verify_remove_fields(document.records[row].fields()?, binding)?;
        }
        Ok(())
    }
}
