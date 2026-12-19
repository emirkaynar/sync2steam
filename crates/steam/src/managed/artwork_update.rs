use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::Path,
};

use crate::{
    artwork::{Artwork, ArtworkSlot, grayscale_portrait},
    conflict,
    files::{self, Identity, Snapshot},
    invalid,
    shortcuts::{self, Document, Value},
    transaction::{self, Edit, Target},
};

use super::{
    ChangeKind, ChangeRequest, InstallStatus, MAX_ART_BYTES, ManagedProfile, Plan,
    ownership::{Binding, Ledger, OwnedArt},
    shortcut_changes::write_status_tag,
};

#[derive(Default)]
pub(crate) struct GridIndex(BTreeMap<String, Vec<String>>);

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
            Err(error) if status.is_none() && error.kind() == io::ErrorKind::AlreadyExists => {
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
            let result = if art.slot == ArtworkSlot::Portrait {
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
                    verify_art(before.as_ref(), binding.art.get(&art.slot))?;
                    if before.as_ref().map(|file| file.bytes.as_ref()) != Some(&*art.bytes) {
                        plan.edits
                            .push(Edit::new(target, before, Some(art.bytes.clone())));
                    }
                    binding.art.insert(
                        art.slot,
                        OwnedArt {
                            digest: files::hash(&art.bytes),
                        },
                    );
                    Ok(())
                })()
            };
            match result {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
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
        if let Err(error) = verify_art(before.as_ref(), owned) {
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
        if let Err(error) = verify_original(original_before.as_ref(), binding) {
            if selection.is_some() {
                return Err(error);
            }
            plan.warnings.push(format!(
                "Kept the Steam portrait for {}. {error}.",
                binding.title
            ));
            return Ok(());
        }
        plan.art_prior_bytes += original_before.as_ref().map_or(0, |file| file.bytes.len());
        plan.art_before
            .insert(original.clone(), original_before.clone());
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
            },
        );
        Ok(())
    }
}

pub(super) fn verify_art(before: Option<&Snapshot>, owned: Option<&OwnedArt>) -> io::Result<()> {
    match (before, owned) {
        (None, None) => Ok(()),
        (Some(before), Some(owned)) if files::hash(&before.bytes) == owned.digest => Ok(()),
        _ => Err(conflict("artwork is unmanaged or was edited externally")),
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
