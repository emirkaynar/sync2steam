use std::{
    collections::{BTreeMap, BTreeSet},
    io,
};

use crate::{
    artwork::ArtworkSlot,
    candidate_app_id, conflict, files, invalid,
    shortcuts::{self, Document, Field, Value},
    transaction::{self, Edit, Target},
};

use super::{
    ChangeKind, DesiredShortcut, InstallStatus, ManagedProfile, Plan,
    artwork_update::{GridIndex, verify_art, verify_original},
    ownership::{Binding, Ledger, OwnedArt, quote, start_dir, status_tag, validate_token},
    path_text,
};

impl ManagedProfile {
    pub(super) fn upsert(
        &self,
        desired: &DesiredShortcut,
        ledger: &mut Ledger,
        document: &mut Document,
        plan: &mut Plan,
        artwork_index: &GridIndex,
    ) -> io::Result<()> {
        if desired.title.trim().is_empty()
            || desired.title.len() > 1024
            || desired.title.chars().any(char::is_control)
        {
            return Err(invalid(
                "shortcut title is empty, too long, or contains a control character",
            ));
        }

        let existing = ledger.entries.get(&desired.source_id);
        if existing.is_none_or(|binding| !binding.title.eq_ignore_ascii_case(&desired.title))
            && document
                .list()?
                .iter()
                .any(|shortcut| shortcut.name.eq_ignore_ascii_case(&desired.title))
        {
            return Err(conflict(
                "a shortcut already uses this title; choose a distinct display title",
            ));
        }
        let mut reclaimed_original = None;
        let (mut binding, old_fields, position) = if let Some(binding) = existing {
            let position = self.verify_binding(document, binding)?;
            (
                binding.clone(),
                document.records[position].fields()?.to_vec(),
                Some(position),
            )
        } else {
            validate_token(&desired.token)?;
            if ledger
                .entries
                .values()
                .any(|binding| binding.token == desired.token)
            {
                return Err(conflict("shortcut token already belongs to another source"));
            }
            let dispatcher = files::absolute(&desired.dispatcher)?;
            let directory = dispatcher
                .parent()
                .ok_or_else(|| invalid("dispatcher directory is missing"))?;
            let filename = dispatcher
                .file_name()
                .ok_or_else(|| invalid("dispatcher filename is missing"))?;
            let dispatcher = files::canonical_dir(directory)?.join(filename);
            files::fixed_volume(&dispatcher)?;
            if !dispatcher
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
                || files::file_identity(&dispatcher, false)?.is_none()
            {
                return Err(invalid("choose an existing stable dispatcher executable"));
            }
            let dispatcher = path_text(&dispatcher)?;
            let app_id = candidate_app_id(&quote(&dispatcher), &desired.title);
            if document.record(app_id)?.is_some() {
                return Err(conflict(
                    "shortcut ID collides with an existing record; choose a different title",
                ));
            }
            if ledger
                .entries
                .values()
                .any(|binding| binding.app_id == app_id)
            {
                return Err(conflict("shortcut ID collides with a managed binding"));
            }
            let mut binding = Binding {
                app_id,
                title: desired.title.clone(),
                dispatcher,
                token: desired.token.clone(),
                status: desired.status,
                art: BTreeMap::new(),
                color_original: None,
            };
            self.verify_unique_marker(document, &binding, None)?;
            reclaimed_original =
                self.reclaim_artwork(desired, &mut binding, plan, artwork_index)?;
            (binding, default_fields(app_id), None)
        };

        let mut slots = BTreeSet::new();
        let before_edits = plan.edits.len();
        let renamed = binding.title != desired.title;
        binding.title.clone_from(&desired.title);
        binding.status = desired.status;
        let grayscale = plan.grayscale
            && if desired.retain_portrait_mode {
                binding.color_original.is_some()
            } else {
                desired.status == InstallStatus::NotInstalled
            };
        let mut portrait_selected = false;
        for art in &desired.artwork {
            if !slots.insert(art.slot) {
                return Err(invalid("multiple assets were specified for one slot"));
            }
            if position.is_none()
                && matches!(&art.cues, Some(crate::artwork::CueArtwork::Fallback(..)))
                && (reclaimed_original.is_some()
                    || binding
                        .art
                        .get(&ArtworkSlot::Portrait)
                        .is_some_and(|owned| {
                            !owned.metadata.as_ref().is_some_and(|metadata| {
                                matches!(metadata.source, crate::ArtworkSource::Fallback { .. })
                            })
                        }))
            {
                continue;
            }
            portrait_selected |= art.slot == ArtworkSlot::Portrait;
            if art.cues.is_some() {
                self.plan_cue_artwork(None, &mut binding, art, plan, artwork_index)?;
                continue;
            }
            if art.slot == ArtworkSlot::Portrait {
                let grayscale = art.portrait_grayscale.unwrap_or(grayscale);
                self.plan_portrait_mode(&mut binding, Some(art), grayscale, plan, artwork_index)?;
                continue;
            }
            let (target, before) = self.art_at(binding.app_id, art.slot, plan, artwork_index)?;
            verify_art(before.as_ref(), binding.art.get(&art.slot))?;
            if before.as_ref().map(|file| file.bytes.as_ref()) != Some(art.bytes.as_ref()) {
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
        }
        if !portrait_selected
            && !binding.art.contains_key(&ArtworkSlot::Portrait)
            && let Some(original) = &reclaimed_original
        {
            let restored = crate::Artwork {
                slot: ArtworkSlot::Portrait,
                bytes: original.bytes.clone(),
                portrait_grayscale: None,
                cues: None,
                expected: None,
                expected_clean: None,
                replacement: None,
                changed_approval: None,
            };
            self.plan_portrait_mode(
                &mut binding,
                Some(&restored),
                grayscale,
                plan,
                artwork_index,
            )?;
        } else if !portrait_selected
            && !(renamed && self.rename_fallback(&mut binding, plan, artwork_index)?)
        {
            self.plan_portrait_mode(&mut binding, None, grayscale, plan, artwork_index)?;
        }
        if position.is_none() {
            self.anchor_reclaimed_original(&binding, reclaimed_original, plan)?;
        }

        let mut fields = old_fields.clone();
        write_binding(&mut fields, self, &binding)?;
        let artwork_changes = plan.edits[before_edits..]
            .iter()
            .filter(|edit| matches!(edit.target, Target::Art { .. }))
            .count();
        let kind = if let Some(position) = position {
            if fields == old_fields && plan.edits.len() == before_edits {
                ChangeKind::Unchanged
            } else {
                document.records[position].value = Value::Object(fields);
                ChangeKind::Update
            }
        } else {
            document.add(fields)?;
            ChangeKind::Add
        };
        plan.changes
            .push(binding.change(&desired.source_id, kind, artwork_changes));
        ledger.entries.insert(desired.source_id.clone(), binding);
        Ok(())
    }

    pub(super) fn refresh_status(
        &self,
        source_id: &str,
        (status, update_portrait): (InstallStatus, bool),
        ledger: &mut Ledger,
        document: &mut Document,
        plan: &mut Plan,
        artwork_index: &GridIndex,
    ) -> io::Result<()> {
        let binding = ledger
            .entries
            .get_mut(source_id)
            .ok_or_else(|| invalid("the selected source has no managed binding"))?;
        let position = self.verify_binding(document, binding)?;
        let changed = binding.status != status;
        binding.status = status;
        let before = plan.edits.len();
        if update_portrait {
            self.plan_portrait(binding, None, plan, artwork_index)?;
        }
        if changed {
            let mut fields = document.records[position].fields()?.to_vec();
            write_status_tag(&mut fields, binding.status)?;
            document.records[position].value = Value::Object(fields);
        }
        let portrait_changed = plan.edits[before..]
            .iter()
            .any(|edit| matches!(edit.target, Target::Art { .. }));
        let kind = if changed || plan.edits.len() != before {
            ChangeKind::Update
        } else {
            ChangeKind::Unchanged
        };
        plan.changes
            .push(binding.change(source_id, kind, usize::from(portrait_changed)));
        Ok(())
    }

    fn rename_fallback(
        &self,
        binding: &mut Binding,
        plan: &mut Plan,
        artwork_index: &GridIndex,
    ) -> io::Result<bool> {
        let Some(metadata) = binding
            .art
            .get(&ArtworkSlot::Portrait)
            .and_then(|owned| owned.metadata.as_ref())
            .filter(|metadata| matches!(metadata.source, crate::ArtworkSource::Fallback { .. }))
        else {
            return Ok(false);
        };
        let art = crate::Artwork::fallback_portrait(metadata.spec.clone())
            .for_owned_source(metadata.clone());
        if let Err(error) = self.plan_cue_artwork(None, binding, &art, plan, artwork_index) {
            if error.kind() != io::ErrorKind::AlreadyExists {
                return Err(error);
            }
            plan.warnings.push(format!(
                "Kept the Steam portrait for {}. {error}.",
                binding.title
            ));
        }
        Ok(true)
    }

    pub(super) fn rename(
        &self,
        source_id: &str,
        (old_title, title): (&str, &str),
        ledger: &mut Ledger,
        document: &mut Document,
        plan: &mut Plan,
        artwork_index: &GridIndex,
    ) -> io::Result<()> {
        if title.trim().is_empty() || title.len() > 1024 || title.chars().any(char::is_control) {
            return Err(invalid(
                "shortcut title is empty, too long, or contains a control character",
            ));
        }
        let binding = ledger
            .entries
            .get_mut(source_id)
            .ok_or_else(|| invalid("the selected source has no managed binding"))?;
        let position = self.verify_binding(document, binding)?;
        if binding.title != old_title || title == old_title {
            return Err(conflict("the shortcut name changed since it was selected"));
        }
        if document.list()?.iter().any(|shortcut| {
            shortcut.app_id != binding.app_id && shortcut.name.eq_ignore_ascii_case(title)
        }) {
            return Err(conflict(
                "a shortcut already uses this title; choose a distinct display title",
            ));
        }
        let mut fields = document.records[position].fields()?.to_vec();
        shortcuts::set(&mut fields, "AppName", Value::Text(title.to_owned()));
        document.records[position].value = Value::Object(fields);
        binding.title = title.to_owned();
        let prior = plan.edits.len();
        self.rename_fallback(binding, plan, artwork_index)?;
        plan.changes
            .push(binding.change(source_id, ChangeKind::Update, plan.edits.len() - prior));
        Ok(())
    }

    pub(super) fn remove(
        &self,
        source_id: &str,
        ledger: &mut Ledger,
        document: &mut Document,
        plan: &mut Plan,
        artwork_index: &GridIndex,
    ) -> io::Result<()> {
        let binding = ledger
            .entries
            .remove(source_id)
            .ok_or_else(|| invalid("the selected source has no managed binding"))?;
        let position = self.verify_binding(document, &binding)?;
        for (slot, art) in &binding.art {
            let (target, file) = self.art_at(binding.app_id, *slot, plan, artwork_index)?;
            verify_art(file.as_ref(), Some(art))?;
            plan.edits.push(Edit::new(target, file, None));
        }
        if binding.color_original.is_some() {
            let original = Target::OriginalPortrait {
                app_id: binding.app_id,
            };
            let before = transaction::read(self, &original)?;
            verify_original(before.as_ref(), &binding)?;
            plan.edits.push(Edit::new(original, before, None));
        }
        document.records.remove(position);
        plan.changes
            .push(binding.change(source_id, ChangeKind::Remove, binding.art.len()));
        Ok(())
    }
}

fn write_binding(
    fields: &mut Vec<Field>,
    profile: &ManagedProfile,
    binding: &Binding,
) -> io::Result<()> {
    for (key, value) in [
        ("AppName", binding.title.clone()),
        ("Exe", quote(&binding.dispatcher)),
        ("StartDir", start_dir(&binding.dispatcher)?),
        ("LaunchOptions", binding.options()),
        ("icon", binding.icon(profile)?),
    ] {
        shortcuts::set(fields, key, Value::Text(value));
    }
    write_status_tag(fields, binding.status)
}

pub(super) fn write_status_tag(fields: &mut Vec<Field>, status: InstallStatus) -> io::Result<()> {
    let new_tag = status.tag();
    let original_tags = shortcuts::tags(fields)?;
    if let Some(index) = original_tags
        .iter()
        .position(|field| field.text().is_ok_and(status_tag))
    {
        if original_tags[index].text()? != new_tag {
            let mut tags = original_tags.to_vec();
            tags[index].value = Value::Text(new_tag.into());
            shortcuts::set(fields, "tags", Value::Object(tags));
        }
    } else {
        shortcuts::append_tag(fields, new_tag)?;
    }
    Ok(())
}

fn default_fields(app_id: u32) -> Vec<Field> {
    let mut fields = vec![Field::new("appid", Value::Int(app_id))];
    fields.push(Field::new("ShortcutPath", Value::Text(String::new())));
    for (key, value) in [
        ("IsHidden", 0),
        ("AllowDesktopConfig", 1),
        ("AllowOverlay", 1),
        ("OpenVR", 0),
        ("Devkit", 0),
        ("DevkitOverrideAppID", 0),
        ("LastPlayTime", 0),
    ] {
        fields.push(Field::new(key, Value::Int(value)));
    }
    fields.push(Field::new("DevkitGameID", Value::Text(String::new())));
    fields
}
