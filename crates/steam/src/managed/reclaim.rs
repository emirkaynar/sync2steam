use std::{fmt, io};

use crate::{
    ArtworkSlot, conflict,
    files::{self, Snapshot},
    transaction::{self, LedgerHistory, Target},
};

use super::{
    DesiredShortcut, ManagedProfile, Plan,
    artwork_update::{GridIndex, verify_art, verify_original},
    ownership::{Binding, Ledger},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ArtworkConflictKind {
    ForeignGrid,
    RetainedColorPortrait,
}

#[derive(Debug)]
pub struct ArtworkConflict {
    pub source_id: String,
    pub app_id: u32,
    pub slot: ArtworkSlot,
    pub kind: ArtworkConflictKind,
}

impl fmt::Display for ArtworkConflict {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.kind {
            ArtworkConflictKind::ForeignGrid => {
                write!(
                    formatter,
                    "Steam {:?} artwork is unmanaged or was edited externally",
                    self.slot
                )
            }
            ArtworkConflictKind::RetainedColorPortrait => formatter
                .write_str("the retained color portrait is missing or was edited externally"),
        }
    }
}

impl std::error::Error for ArtworkConflict {}

impl ManagedProfile {
    fn previous_artwork_claim(
        &self,
        source_id: &str,
        binding: &Binding,
        plan: &Plan,
    ) -> io::Result<LedgerHistory<Binding>> {
        let (Some(current), Some(_)) = (&plan.state_before, &plan.shortcuts_before) else {
            return Ok(LedgerHistory::Blocked);
        };
        let claim = |ledger: Ledger| {
            ledger
                .entries
                .into_iter()
                .find(|(source, prior)| source == source_id || prior.app_id == binding.app_id)
        };
        let prior = match claim(self.parse_ledger(&current.bytes)?) {
            Some(entry) => LedgerHistory::Found(entry),
            None => {
                transaction::find_previous_ledger_entry(self, current, binding.app_id, |bytes| {
                    Ok(claim(self.parse_ledger(bytes)?))
                })?
            }
        };
        Ok(match prior {
            LedgerHistory::Found((source, prior))
                if source == source_id
                    && prior.app_id == binding.app_id
                    && prior.dispatcher == binding.dispatcher =>
            {
                LedgerHistory::Found(prior)
            }
            LedgerHistory::Truncated => LedgerHistory::Truncated,
            _ => LedgerHistory::Blocked,
        })
    }

    pub(super) fn reclaim_artwork(
        &self,
        desired: &DesiredShortcut,
        binding: &mut Binding,
        plan: &mut Plan,
        index: &GridIndex,
    ) -> io::Result<Option<Snapshot>> {
        let source_id = desired.source_id.as_str();
        let app_id = binding.app_id;
        let slot_error = |slot, kind| {
            io::Error::new(
                io::ErrorKind::AlreadyExists,
                ArtworkConflict {
                    source_id: source_id.into(),
                    app_id,
                    slot,
                    kind,
                },
            )
        };
        let mut surviving = Vec::new();
        for slot in ArtworkSlot::ALL {
            if index.check(&Target::Art { app_id, slot }).is_err() {
                return Err(slot_error(slot, ArtworkConflictKind::ForeignGrid));
            }
            if let Some(file) = self.art_at(app_id, slot, plan, index)?.1 {
                surviving.push((slot, file));
            }
        }
        let original = transaction::read(self, &Target::OriginalPortrait { app_id })?;
        if surviving.is_empty() && original.is_none() {
            return Ok(None);
        }
        let prior = match self.previous_artwork_claim(source_id, binding, plan)? {
            LedgerHistory::Found(prior) => Some(prior),
            LedgerHistory::Truncated if surviving.is_empty() => {
                // Only the app-private duplicate may be retired. The selected
                // portrait supplies the new image independently of the old file.
                let digest = original
                    .as_ref()
                    .and_then(|file| matching_cached_portrait(desired, file))
                    .ok_or_else(|| {
                        slot_error(
                            ArtworkSlot::Portrait,
                            ArtworkConflictKind::RetainedColorPortrait,
                        )
                    })?;
                binding.color_original = Some(digest);
                return Ok(original);
            }
            _ => None,
        };
        if let Some(prior) = &prior {
            let digest = files::hash(&transaction::encode(prior)?);
            plan.scoped_bindings
                .push((source_id.into(), Some(digest), None));
        }
        for (slot, file) in surviving {
            let art = prior.as_ref().and_then(|prior| prior.art.get(&slot));
            verify_art(Some(&file), art)
                .map_err(|_| slot_error(slot, ArtworkConflictKind::ForeignGrid))?;
            binding
                .art
                .insert(slot, art.expect("verified owned artwork").clone());
        }
        if original.is_some() || binding.art.contains_key(&ArtworkSlot::Portrait) {
            binding.color_original = prior.and_then(|prior| prior.color_original);
            verify_original(original.as_ref(), binding).map_err(|_| {
                slot_error(
                    ArtworkSlot::Portrait,
                    ArtworkConflictKind::RetainedColorPortrait,
                )
            })?;
        }
        Ok(original)
    }

    pub(super) fn anchor_reclaimed_original(
        &self,
        binding: &Binding,
        prior: Option<Snapshot>,
        plan: &mut Plan,
    ) -> io::Result<()> {
        let target = Target::OriginalPortrait {
            app_id: binding.app_id,
        };
        if let Some(observed) = plan.art_before.get(&target) {
            if *observed != prior {
                return Err(conflict(
                    "the retained color portrait changed during review",
                ));
            }
        } else {
            plan.art_prior_bytes += prior.as_ref().map_or(0, |file| file.bytes.len());
            if plan.art_prior_bytes > super::MAX_ART_BYTES {
                return Err(crate::invalid(
                    "existing artwork exceeds the batch size limit",
                ));
            }
            plan.art_before.insert(target, prior);
        }
        Ok(())
    }
}

fn matching_cached_portrait(desired: &DesiredShortcut, original: &Snapshot) -> Option<String> {
    let portrait = desired
        .artwork
        .iter()
        .find(|art| art.slot == ArtworkSlot::Portrait)?;
    let Some(crate::artwork::CueArtwork::Prepared(crate::ArtworkMetadata {
        source: crate::ArtworkSource::Cached { clean_digest, .. },
        ..
    })) = &portrait.cues
    else {
        return None;
    };
    // Compare the normalized original, before applying badges or grayscale.
    (files::hash(&original.bytes) == *clean_digest).then(|| clean_digest.clone())
}
