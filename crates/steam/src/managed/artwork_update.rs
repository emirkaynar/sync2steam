use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::Path,
};

use crate::{
    artwork::{Artwork, ArtworkSlot, CueArtwork, PreparedFallback, grayscale_portrait},
    conflict,
    files::{self, Identity, Snapshot},
    invalid,
    shortcuts::{self, Document, Value},
    transaction::{self, Edit, Target},
};

use super::{
    ChangeKind, ChangeRequest, InstallStatus, MAX_ART_BYTES, ManagedProfile, Plan,
    ownership::{Binding, Ledger, OwnedArt, Resolution, ShortcutIndex},
    replacement::fresh_artwork_selection,
    shortcut_changes::write_status_tag,
};

#[derive(Default)]
pub(crate) struct GridIndex(BTreeMap<String, Vec<String>>);

/// Current Steam-side evidence for a requested slot. Cached source availability
/// is checked separately by the caller that owns the artwork cache.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ArtworkSlotState {
    NeverSupplied,
    Cleared,
    External,
    Intact,
    MissingSource,
    Ambiguous,
}

impl GridIndex {
    pub(crate) fn check(&self, target: &Target) -> io::Result<()> {
        let Target::Art { app_id, slot } = target else {
            return Ok(());
        };
        let stem = slot.stem(*app_id);
        if *slot == ArtworkSlot::Landscape {
            let legacy = ((u64::from(*app_id) << 32) | 0x0200_0000).to_string();
            if self.0.contains_key(&legacy) {
                return Err(conflict("a legacy landscape artwork alias already exists"));
            }
        }
        let wanted = target.name();
        for name in self.0.get(&stem).into_iter().flatten() {
            if *slot == ArtworkSlot::Landscape
                && Path::new(name)
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
            {
                continue;
            }
            if *name != wanted {
                return Err(conflict(
                    "a matching artwork stem already exists with another extension or spelling",
                ));
            }
        }
        Ok(())
    }
}

impl ManagedProfile {
    /// Inspect only the requested files against one shortcut and ledger snapshot.
    /// Publication must revalidate the observations under the writer lock.
    pub fn artwork_slot_states(
        &self,
        requested: &[(String, ArtworkSlot)],
    ) -> io::Result<BTreeMap<(String, ArtworkSlot), ArtworkSlotState>> {
        self.check_location()?;
        if requested.len() > super::MAX_BATCH * ArtworkSlot::ALL.len() {
            return Err(invalid("too many artwork slots to inspect"));
        }
        if requested.is_empty() {
            return Ok(BTreeMap::new());
        }
        let ledger = self.ledger(transaction::read(self, &Target::Ledger)?.as_ref())?;
        let shortcuts = transaction::read(self, &Target::Shortcuts)?;
        let document = Document::read(shortcuts.as_ref().map(|file| file.bytes.as_ref()))?;
        let shortcuts = ShortcutIndex::new(shortcuts.as_ref().map(|_| &document))?;
        let grid = self.grid_index()?;
        requested
            .iter()
            .map(|(source, slot)| {
                let classify = || -> io::Result<ArtworkSlotState> {
                    let Some(binding) = ledger.entries.get(source) else {
                        return Ok(ArtworkSlotState::Ambiguous);
                    };
                    if !matches!(shortcuts.resolve(binding), Resolution::Verified(_)) {
                        return Ok(ArtworkSlotState::Ambiguous);
                    }
                    let app_id = binding.app_id;
                    let target = Target::Art {
                        app_id,
                        slot: *slot,
                    };
                    if grid.check(&target).is_err() {
                        return Ok(ArtworkSlotState::Ambiguous);
                    }
                    let before = transaction::read(self, &target)?;
                    let state = resolved_slot(before.as_ref(), binding.art.get(slot));
                    if state == ArtworkSlotState::Intact && *slot == ArtworkSlot::Portrait {
                        let original =
                            transaction::read(self, &Target::OriginalPortrait { app_id })?;
                        if verify_original(original.as_ref(), binding).is_err() {
                            return Ok(ArtworkSlotState::MissingSource);
                        }
                    }
                    Ok(state)
                };
                Ok(((source.clone(), *slot), classify()?))
            })
            .collect()
    }

    /// Reuse a verified pre-cue grayscale portrait's original in place.
    pub fn retained_portrait(
        &self,
        app_id: u32,
        digest: &str,
        spec: crate::cues::RenderSpec,
    ) -> io::Result<Artwork> {
        self.check_location()?;
        let original = transaction::read(self, &Target::OriginalPortrait { app_id })?
            .filter(|file| files::hash(&file.bytes) == digest)
            .ok_or_else(|| conflict("the retained color portrait is missing or changed"))?;
        let mut art =
            Artwork::from_cached_bytes(ArtworkSlot::Portrait, original.bytes.to_vec(), spec)?;
        let Some(CueArtwork::Prepared(metadata)) = &mut art.cues else {
            return Err(invalid("expected prepared portrait"));
        };
        metadata.source = crate::ArtworkSource::RetainedPortrait {
            clean_digest: digest.to_owned(),
        };
        Ok(art.for_owned_clean_digest(digest.to_owned()))
    }

    /// Review direct artwork publication for the ordinary closed-client transaction.
    /// Icons are reviewed separately with add/remove.
    pub fn preview_artwork_only(
        &self,
        requested: &[ChangeRequest],
        grayscale: bool,
    ) -> io::Result<Plan> {
        if requested.iter().any(|request| {
            !matches!(request, ChangeRequest::RefreshArtwork { artwork, .. }
                if artwork.iter().all(|art| art.slot != ArtworkSlot::Icon))
        }) {
            return Err(invalid(
                "only portrait, landscape, hero and logo can be published directly",
            ));
        }
        self.preview_with_portraits(requested, grayscale)
    }

    pub(super) fn refresh_artwork(
        &self,
        source_id: &str,
        (status, artwork): (Option<InstallStatus>, &[Artwork]),
        ledger: &mut Ledger,
        document: &mut Document,
        plan: &mut Plan,
        artwork_index: &GridIndex,
    ) -> io::Result<()> {
        let binding = ledger
            .entries
            .get_mut(source_id)
            .ok_or_else(|| invalid("the selected source has no managed binding"))?;
        let position = match self.verify_binding(document, binding) {
            Ok(position) => position,
            Err(error)
                if status.is_none()
                    && artwork.iter().all(|art| art.changed_approval.is_none())
                    && error.kind() == io::ErrorKind::AlreadyExists =>
            {
                plan.warnings
                    .push(format!("Skipped {}. {error}.", binding.title));
                return Ok(());
            }
            Err(error) => return Err(error),
        };

        let status_changed = status.is_some_and(|status| binding.status != status);
        if let Some(status) = status {
            binding.status = status;
        }
        let previous_icon = binding.icon(self)?;
        let first_edit = plan.edits.len();
        let mut slots = BTreeSet::new();
        for art in artwork {
            if !slots.insert(art.slot) {
                return Err(invalid("multiple assets were specified for one slot"));
            }
            let result = if art.cues.is_some() {
                self.plan_cue_artwork(Some(source_id), binding, art, plan, artwork_index)
            } else if art.slot == ArtworkSlot::Portrait {
                let previous_mode =
                    if status.is_none() && binding.art.contains_key(&ArtworkSlot::Portrait) {
                        binding.color_original.is_some()
                    } else {
                        plan.grayscale && binding.status == InstallStatus::NotInstalled
                    };
                let grayscale = art.portrait_grayscale.unwrap_or(previous_mode);
                self.plan_portrait_mode(binding, Some(art), grayscale, plan, artwork_index)
            } else {
                (|| {
                    let (target, before) =
                        self.art_at(binding.app_id, art.slot, plan, artwork_index)?;
                    self.verify_selected_artwork(plan, binding, art, before.as_ref())?;
                    if before.as_ref().map(|file| file.bytes.as_ref()) != Some(&*art.bytes) {
                        plan.edits
                            .push(Edit::new(target, before, Some(art.bytes.clone())));
                    }
                    binding.art.insert(
                        art.slot,
                        OwnedArt {
                            digest: files::hash(&art.bytes),
                            metadata: None,
                        },
                    );
                    Ok(())
                })()
            };
            match result {
                Ok(()) => {}
                Err(error)
                    if art.changed_approval.is_none()
                        && error.kind() == io::ErrorKind::AlreadyExists =>
                {
                    plan.warnings.push(format!(
                        "Kept the Steam {:?} for {}. {error}.",
                        art.slot, binding.title
                    ));
                }
                Err(error) => return Err(error),
            }
        }
        if status.is_some() && !slots.contains(&ArtworkSlot::Portrait) {
            self.plan_portrait(binding, None, plan, artwork_index)?;
        }

        let icon = binding.icon(self)?;
        if status_changed || icon != previous_icon {
            let mut fields = document.records[position].fields()?.to_vec();
            if status_changed {
                write_status_tag(&mut fields, binding.status)?;
            }
            if icon != previous_icon {
                shortcuts::set(&mut fields, "icon", Value::Text(icon));
            }
            document.records[position].value = Value::Object(fields);
        }
        let artwork_changes = plan.edits[first_edit..]
            .iter()
            .filter(|edit| matches!(edit.target, Target::Art { .. }))
            .count();
        let kind = if !status_changed && plan.edits.len() == first_edit {
            ChangeKind::Unchanged
        } else {
            ChangeKind::Update
        };
        plan.changes
            .push(binding.change(source_id, kind, artwork_changes));
        Ok(())
    }

    pub(crate) fn grid_identity(&self) -> io::Result<Option<Vec<Identity>>> {
        match files::directories(&self.config.join("grid"), false) {
            Ok(directories) => Ok(Some(directories.identities)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub(crate) fn grid_index(&self) -> io::Result<GridIndex> {
        let grid = self.config.join("grid");
        let _guard = match files::directories(&grid, false) {
            Ok(guard) => guard,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(GridIndex::default());
            }
            Err(error) => return Err(error),
        };
        let mut result = GridIndex::default();
        for (index, entry) in fs::read_dir(grid)?.enumerate() {
            if index >= 100_000 {
                return Err(invalid("Steam grid exceeds the path inspection limit"));
            }
            let entry = entry?;
            let name = entry.file_name();
            let name = name
                .to_str()
                .ok_or_else(|| invalid("non-Unicode artwork path is unsupported"))?;
            let file = Path::new(name);
            if let Some(stem) = file.file_stem().and_then(|name| name.to_str()) {
                result
                    .0
                    .entry(stem.to_ascii_lowercase())
                    .or_default()
                    .push(name.into());
            }
        }
        Ok(result)
    }

    pub(super) fn art_at(
        &self,
        app_id: u32,
        slot: ArtworkSlot,
        plan: &mut Plan,
        artwork_index: &GridIndex,
    ) -> io::Result<(Target, Option<Snapshot>)> {
        let target = Target::Art { app_id, slot };
        artwork_index.check(&target)?;
        let prior = transaction::read(self, &target)?;
        if let Some(prior) = &prior
            && !plan.art_before.contains_key(&target)
        {
            plan.art_prior_bytes = plan.art_prior_bytes.saturating_add(prior.bytes.len());
            if plan.art_prior_bytes > MAX_ART_BYTES {
                return Err(invalid("existing artwork exceeds the batch size limit"));
            }
        }
        plan.art_before.insert(target.clone(), prior.clone());
        Ok((target, prior))
    }

    pub(super) fn plan_cue_artwork(
        &self,
        source_id: Option<&str>,
        binding: &mut Binding,
        art: &Artwork,
        plan: &mut Plan,
        artwork_index: &GridIndex,
    ) -> io::Result<()> {
        use crate::{ArtworkMetadata, ArtworkSource, cues};

        let owned = binding.art.get(&art.slot);
        let metadata = owned.and_then(|art| art.metadata.as_ref());
        if art
            .expected
            .as_ref()
            .is_some_and(|expected| Some(expected) != metadata)
        {
            return Err(conflict("the owned artwork source changed"));
        }
        if let Some(expected) = &art.expected_clean {
            let prior_clean = owned.filter(|owned| owned.metadata.is_none()).map(|owned| {
                if art.slot == ArtworkSlot::Portrait {
                    binding.color_original.as_ref().unwrap_or(&owned.digest)
                } else {
                    &owned.digest
                }
            });
            if prior_clean != Some(expected) {
                return Err(conflict("the legacy artwork source changed"));
            }
        }
        let (target, before) = self.art_at(binding.app_id, art.slot, plan, artwork_index)?;
        self.verify_selected_artwork(plan, binding, art, before.as_ref())?;
        let fallback = metadata
            .is_some_and(|metadata| matches!(metadata.source, ArtworkSource::Fallback { .. }));
        let (published, next) = match art.cues.as_ref().expect("cue artwork") {
            CueArtwork::Prepared(next) => {
                let clean_digest = match &next.source {
                    ArtworkSource::Cached { clean_digest, .. } => clean_digest,
                    ArtworkSource::RetainedPortrait { clean_digest }
                        if binding.color_original.as_ref() == Some(clean_digest) =>
                    {
                        clean_digest
                    }
                    _ => return Err(conflict("the original artwork source changed")),
                };
                if art
                    .expected
                    .as_ref()
                    .is_some_and(|expected| expected.source != next.source)
                {
                    return Err(conflict("artwork does not reproduce the owned source"));
                }
                if art
                    .expected_clean
                    .as_ref()
                    .is_some_and(|old| old != clean_digest)
                {
                    // Only a verified, unchanged pre-cue image is replaceable.
                    // A missing file, foreign edit or retained original stays a conflict.
                    let candidate = match (source_id, owned, &next.source) {
                        (Some(id), Some(old), ArtworkSource::Cached { digest, .. })
                            if art.slot != ArtworkSlot::Portrait
                                || binding.color_original.is_none() =>
                        {
                            super::CachedReplacement {
                                location: self.location.clone(),
                                source_id: id.to_owned(),
                                app_id: binding.app_id,
                                token: binding.token.clone(),
                                title: binding.title.clone(),
                                slot: art.slot,
                                published: old.digest.clone(),
                                cached: digest.clone(),
                            }
                        }
                        _ => return Err(conflict("artwork does not reproduce the owned source")),
                    };
                    if art.replacement.as_deref() != Some(&candidate) {
                        plan.cached_warning_indices.push(plan.warnings.len());
                        plan.cached_replacements.push(candidate);
                        return Err(conflict("artwork does not reproduce the owned source"));
                    }
                } else if art.replacement.is_some() {
                    return Err(conflict("the listed artwork changed"));
                }
                (Some(art.bytes.clone()), Some(next.clone()))
            }
            CueArtwork::Fallback(spec, prepared) => {
                if owned.is_some() && !fallback {
                    return Err(conflict("the Steam slot is not empty"));
                }
                let mut spec = spec.clone();
                spec.grayscale = false;
                if spec.stores.is_empty() {
                    spec.store_corner = cues::Corner::default();
                }
                let next = ArtworkMetadata {
                    source: ArtworkSource::Fallback {
                        title: binding.title.clone(),
                    },
                    spec,
                    renderer_version: cues::renderer_version(art.slot),
                };
                if metadata == Some(&next) {
                    return Ok(());
                }
                let rendered = if let Some(prepared) =
                    prepared.get().filter(|asset| asset.title == binding.title)
                {
                    prepared.bytes.clone()
                } else {
                    let rendered = cues::fallback(&binding.title).and_then(|base| {
                        if next.spec == cues::RenderSpec::default() {
                            Ok(base)
                        } else {
                            cues::render(art.slot, &base, &next.spec)
                        }
                    });
                    let bytes = match rendered {
                        Ok(rendered) => std::sync::Arc::<[u8]>::from(rendered),
                        Err(error) => {
                            plan.warnings.push(format!(
                                "Skipped the fallback portrait for {}. {error}.",
                                binding.title
                            ));
                            return Ok(());
                        }
                    };
                    let _ = prepared.set(PreparedFallback {
                        title: binding.title.clone(),
                        bytes: bytes.clone(),
                    });
                    bytes
                };
                (Some(rendered), Some(next))
            }
            CueArtwork::RemoveFallback if fallback => (None, None),
            CueArtwork::RemoveFallback => {
                return Err(conflict("the Steam slot has no owned generated fallback"));
            }
        };
        if art.slot == ArtworkSlot::Portrait {
            let original = Target::OriginalPortrait {
                app_id: binding.app_id,
            };
            let prior = transaction::read(self, &original)?;
            self.anchor_reclaimed_original(binding, prior.clone(), plan)?;
            if !(prior.is_none() && before.is_none() && fresh_artwork_selection(art)) {
                verify_original(prior.as_ref(), binding)?;
            }
            if !matches!(
                next.as_ref().map(|m| &m.source),
                Some(ArtworkSource::RetainedPortrait { .. })
            ) {
                binding.color_original = None;
                if let Some(prior) = prior {
                    plan.edits.push(Edit::new(original, Some(prior), None));
                }
            }
        }
        if before.as_ref().map(|file| file.bytes.as_ref()) != published.as_deref() {
            plan.portrait_after_bytes += published.as_ref().map_or(0, |bytes| bytes.len());
            plan.edits
                .push(Edit::new(target, before, published.clone()));
        }
        if plan.art_prior_bytes > MAX_ART_BYTES || plan.portrait_after_bytes > MAX_ART_BYTES {
            return Err(invalid("reviewed artwork exceeds the artwork size limit"));
        }
        if let Some(bytes) = published {
            binding.art.insert(
                art.slot,
                OwnedArt {
                    digest: files::hash(&bytes),
                    metadata: next,
                },
            );
        } else {
            binding.art.remove(&art.slot);
        }
        Ok(())
    }

    pub(super) fn plan_portrait(
        &self,
        binding: &mut Binding,
        selection: Option<&Artwork>,
        plan: &mut Plan,
        artwork_index: &GridIndex,
    ) -> io::Result<()> {
        let grayscale = plan.grayscale && binding.status == InstallStatus::NotInstalled;
        self.plan_portrait_mode(binding, selection, grayscale, plan, artwork_index)
    }

    pub(super) fn plan_portrait_mode(
        &self,
        binding: &mut Binding,
        selection: Option<&Artwork>,
        grayscale: bool,
        plan: &mut Plan,
        artwork_index: &GridIndex,
    ) -> io::Result<()> {
        let owned = binding.art.get(&ArtworkSlot::Portrait);
        if selection.is_none() && owned.and_then(|owned| owned.metadata.as_ref()).is_some() {
            if grayscale
                != owned
                    .and_then(|owned| owned.metadata.as_ref())
                    .is_some_and(|metadata| metadata.spec.grayscale)
            {
                plan.warnings.push(format!(
                    "Refresh visual cues for {} to update its portrait.",
                    binding.title
                ));
            }
            return Ok(());
        }
        if selection.is_none() && (owned.is_none() || grayscale == binding.color_original.is_some())
        {
            return Ok(());
        }
        let portrait = Target::Art {
            app_id: binding.app_id,
            slot: ArtworkSlot::Portrait,
        };
        if selection.is_none() && artwork_index.check(&portrait).is_err() {
            plan.warnings.push(format!(
                "Kept the externally changed Steam portrait for {}.",
                binding.title
            ));
            return Ok(());
        }
        let (portrait, before) =
            self.art_at(binding.app_id, ArtworkSlot::Portrait, plan, artwork_index)?;
        let verification = match selection {
            Some(art) => self.verify_selected_artwork(plan, binding, art, before.as_ref()),
            None => verify_art(before.as_ref(), owned),
        };
        if let Err(error) = verification {
            if selection.is_some() {
                return Err(error);
            }
            plan.warnings.push(format!(
                "Kept the externally changed Steam portrait for {}.",
                binding.title
            ));
            return Ok(());
        }
        let original = Target::OriginalPortrait {
            app_id: binding.app_id,
        };
        let original_before = transaction::read(self, &original)?;
        if !(original_before.is_none()
            && before.is_none()
            && selection.is_some_and(fresh_artwork_selection))
            && let Err(error) = verify_original(original_before.as_ref(), binding)
        {
            if selection.is_some() {
                return Err(error);
            }
            plan.warnings.push(format!(
                "Kept the Steam portrait for {}. {error}.",
                binding.title
            ));
            return Ok(());
        }
        self.anchor_reclaimed_original(binding, original_before.clone(), plan)?;
        let color = selection
            .map(|art| art.bytes.clone())
            .or_else(|| {
                original_before
                    .as_ref()
                    .or(before.as_ref())
                    .map(|snapshot| snapshot.bytes.clone())
            })
            .ok_or_else(|| invalid("the managed portrait is missing"))?;
        let (published, retained) = if grayscale {
            (grayscale_portrait(&color)?, Some(color))
        } else {
            (color, None)
        };
        let original_changed =
            original_before.as_ref().map(|file| file.bytes.as_ref()) != retained.as_deref();
        let portrait_changed =
            before.as_ref().map(|file| file.bytes.as_ref()) != Some(published.as_ref());
        if !portrait_changed && selection.is_some_and(|art| art.changed_approval.is_some()) {
            return Err(conflict(
                "the selected portrait matches the current Steam file",
            ));
        }
        if original_changed {
            plan.portrait_after_bytes += retained.as_ref().map_or(0, |bytes| bytes.len());
        }
        if portrait_changed {
            plan.portrait_after_bytes += published.len();
        }
        if plan.art_prior_bytes > MAX_ART_BYTES || plan.portrait_after_bytes > MAX_ART_BYTES {
            return Err(invalid(
                "reviewed portrait batch exceeds the artwork size limit",
            ));
        }
        if original_changed {
            plan.edits
                .push(Edit::new(original, original_before, retained.clone()));
        }
        if portrait_changed {
            plan.edits
                .push(Edit::new(portrait, before, Some(published.clone())));
        }
        binding.color_original = retained.as_deref().map(files::hash);
        binding.art.insert(
            ArtworkSlot::Portrait,
            OwnedArt {
                digest: files::hash(&published),
                metadata: None,
            },
        );
        Ok(())
    }
}

fn resolved_slot(before: Option<&Snapshot>, owned: Option<&OwnedArt>) -> ArtworkSlotState {
    match (before, owned) {
        (None, None) => ArtworkSlotState::NeverSupplied,
        (None, Some(_)) => ArtworkSlotState::Cleared,
        (Some(before), Some(owned)) if files::hash(&before.bytes) == owned.digest => {
            ArtworkSlotState::Intact
        }
        (Some(_), _) => ArtworkSlotState::External,
    }
}

pub(super) fn verify_art(before: Option<&Snapshot>, owned: Option<&OwnedArt>) -> io::Result<()> {
    match resolved_slot(before, owned) {
        ArtworkSlotState::NeverSupplied | ArtworkSlotState::Intact => Ok(()),
        ArtworkSlotState::Cleared => Err(conflict(
            "The recorded file was cleared. Choose new artwork or restore it from backup",
        )),
        ArtworkSlotState::External => Err(conflict(
            "This Steam image is external. Choose a replacement in Details → Artwork to review it",
        )),
        ArtworkSlotState::Ambiguous | ArtworkSlotState::MissingSource => unreachable!(),
    }
}

pub(super) fn verify_original(before: Option<&Snapshot>, binding: &Binding) -> io::Result<()> {
    match (before, binding.color_original.as_deref()) {
        (None, None) => Ok(()),
        (Some(file), Some(digest)) if files::hash(&file.bytes) == digest => Ok(()),
        _ => Err(conflict(
            "the retained color portrait is missing or was edited externally",
        )),
    }
}
