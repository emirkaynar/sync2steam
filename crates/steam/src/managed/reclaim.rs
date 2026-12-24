use std::{
    collections::{BTreeMap, BTreeSet},
    fmt, io,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};

use crate::{
    ArtworkSlot,
    artwork::{Artwork, CueArtwork},
    conflict,
    files::{self, Snapshot},
    transaction::{self, Target},
};

use super::{
    DesiredShortcut, ManagedProfile, Plan,
    artwork_update::{GridIndex, verify_art, verify_original},
    ownership::{Binding, Ledger, OwnedArt, valid_owned_art, validate_source},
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

const RECEIPT_DAYS: u64 = 30;
const MAX_RECEIPTS: usize = 256;

/// Scoped to the containing ledger's validated Steam profile.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ArtworkReceipt {
    source_id: String,
    dispatcher: String,
    day: u64,
    pub(super) art: BTreeMap<ArtworkSlot, OwnedArt>,
    color_original: Option<String>,
}

fn today() -> Option<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|age| age.as_secs() / 86_400)
}

impl ArtworkReceipt {
    pub(super) fn is_current(&self) -> bool {
        today()
            .and_then(|day| day.checked_sub(self.day))
            .is_some_and(|age| age < RECEIPT_DAYS)
    }
}

impl Ledger {
    pub(super) fn validate_artwork_receipts(&self) -> io::Result<()> {
        if self.artwork_receipts.len() > MAX_RECEIPTS {
            return Err(crate::invalid("too many artwork receipts"));
        }
        for (&app_id, receipt) in &self.artwork_receipts {
            validate_source(&receipt.source_id)?;
            if app_id & 0x8000_0000 == 0
                || !Path::new(&receipt.dispatcher).is_absolute()
                || receipt.dispatcher.contains(['"', '\0'])
                || receipt.art.is_empty()
                || !valid_owned_art(&receipt.art, &receipt.color_original)
            {
                return Err(crate::invalid("malformed artwork receipt"));
            }
        }
        Ok(())
    }

    /// Reuse always consumes the old evidence, even if existing files cannot be reclaimed.
    pub(super) fn prune_artwork_receipts(&mut self, ids: &BTreeSet<u32>) -> bool {
        let before = self.artwork_receipts.len();
        self.artwork_receipts
            .retain(|id, receipt| !ids.contains(id) && receipt.is_current());
        self.artwork_receipts.len() != before
    }

    pub(super) fn retire_artwork(&mut self, source_id: &str, binding: &Binding) -> io::Result<()> {
        self.artwork_receipts.remove(&binding.app_id);
        let Some(day) = today().filter(|_| !binding.art.is_empty()) else {
            return Ok(());
        };
        if self.artwork_receipts.len() == MAX_RECEIPTS
            && let Some(id) = self
                .artwork_receipts
                .iter()
                .min_by_key(|(id, receipt)| (receipt.day, **id))
                .map(|(&id, _)| id)
        {
            self.artwork_receipts.remove(&id);
        }
        self.artwork_receipts.insert(
            binding.app_id,
            ArtworkReceipt {
                source_id: source_id.into(),
                dispatcher: binding.dispatcher.clone(),
                day,
                art: binding.art.clone(),
                color_original: binding.color_original.clone(),
            },
        );
        Ok(())
    }
}

impl ManagedProfile {
    pub(super) fn reclaim_artwork(
        &self,
        desired: &DesiredShortcut,
        binding: &mut Binding,
        plan: &mut Plan,
        index: &GridIndex,
        ledger: &mut Ledger,
    ) -> io::Result<(Option<Snapshot>, BTreeSet<ArtworkSlot>)> {
        let app_id = binding.app_id;
        let receipt = ledger.artwork_receipts.remove(&app_id).filter(|receipt| {
            receipt.is_current()
                && receipt.source_id == desired.source_id
                && receipt.dispatcher == binding.dispatcher
        });
        let original = transaction::read(self, &Target::OriginalPortrait { app_id })?;
        binding.color_original = receipt
            .as_ref()
            .and_then(|prior| prior.color_original.clone());
        let original_verified = verify_original(original.as_ref(), binding).is_ok();
        let mut blocked = BTreeSet::new();
        for slot in ArtworkSlot::ALL {
            let prior = receipt.as_ref().and_then(|prior| prior.art.get(&slot));
            let target = Target::Art { app_id, slot };
            let ambiguous = index.check(&target).is_err();
            let before = if ambiguous {
                None
            } else {
                self.art_at(app_id, slot, plan, index)?.1
            };
            let foreign =
                ambiguous || (before.is_some() && verify_art(before.as_ref(), prior).is_err());
            let original_unavailable = slot == ArtworkSlot::Portrait
                && !original_verified
                && (original.is_some() || before.is_some() || ambiguous);
            if !foreign
                && !original_unavailable
                && before.is_none()
                && let Some(prior) = prior
                && desired.artwork.iter().any(|art| {
                    art.slot == slot
                        && repeats_cleared_selection(art, prior, binding.color_original.as_deref())
                })
            {
                blocked.insert(slot);
                plan.warnings.push(format!(
                    "Kept the cleared Steam {:?} for {}.",
                    slot, desired.title
                ));
            }
            if foreign || original_unavailable {
                blocked.insert(slot);
                let kind = if foreign {
                    ArtworkConflictKind::ForeignGrid
                } else {
                    ArtworkConflictKind::RetainedColorPortrait
                };
                let conflict = ArtworkConflict {
                    source_id: desired.source_id.clone(),
                    app_id,
                    slot,
                    kind,
                };
                plan.warnings.push(format!(
                    "Kept the Steam {:?} for {}. {conflict}.",
                    slot, desired.title
                ));
            }
            // An absent file retains its prior record so fallback and cue refresh
            // can distinguish a clear from a never-published slot. An unverified
            // icon must not be referenced by the new shortcut.
            if let Some(prior) = prior
                && !(slot == ArtworkSlot::Icon && (foreign || before.is_none()))
            {
                binding.art.insert(slot, prior.clone());
            }
        }
        Ok((original, blocked))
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

fn repeats_cleared_selection(art: &Artwork, prior: &OwnedArt, original: Option<&str>) -> bool {
    match &art.cues {
        Some(CueArtwork::Fallback(..) | CueArtwork::RemoveFallback) => true,
        Some(CueArtwork::Prepared(next)) => {
            prior
                .metadata
                .as_ref()
                .is_some_and(|old| old.source == next.source)
                || matches!(&next.source, crate::ArtworkSource::Cached { clean_digest, .. }
                    if art.slot == ArtworkSlot::Portrait && original == Some(clean_digest))
                || files::hash(&art.bytes) == prior.digest
        }
        None => {
            let digest = files::hash(&art.bytes);
            digest == prior.digest
                || (art.slot == ArtworkSlot::Portrait && original == Some(digest.as_str()))
        }
    }
}
