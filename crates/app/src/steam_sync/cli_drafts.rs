use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use sync2steam_core::InstallationState;
use sync2steam_steam::{
    ApplyOutcome, ChangeKind, ChangeRequest, DesiredShortcut, InstallStatus,
    ShortcutCollectionNames, ShortcutCollectionReview, ShortcutResolution,
};

use crate::{launch::current_dispatcher, settings::Settings, state, workspace::Workspace};

use super::{
    Observations, Preview,
    artwork_inputs::{ArtworkContext, Choices, needs_artwork_evidence},
    collection_preferences::CollectionPreferences,
    observe_installation, parse_source_id,
};

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct LibraryDraft {
    pub additions: BTreeSet<String>,
    pub updates: BTreeSet<String>,
    pub removals: BTreeSet<String>,
    #[cfg(all(windows, feature = "desktop"))]
    #[serde(skip)]
    pub(super) renames: BTreeMap<String, super::apply_selection::RenameSelection>,
    pub status: bool,
    pub artwork: bool,
    pub collections: bool,
}

pub(super) struct ReviewedLibrary {
    draft: LibraryDraft,
    remaining: LibraryDraft,
    settings: Settings,
    copies: crate::library::copies::CopyPreferences,
    preferences: CollectionPreferences,
    observed: Observations,
    choices: Choices,
    hidden_badges: BTreeSet<String>,
    batches: Vec<super::batches::ArtworkContinuation>,
}

impl Preview {
    pub fn collection_groups(&self) -> &[ShortcutCollectionReview] {
        self.plan.collection_groups()
    }

    pub fn batch_count(&self) -> usize {
        self.unified
            .as_ref()
            .map_or(usize::from(!self.files.is_empty()), |review| {
                usize::from(!self.plan.files().is_empty())
                    + review
                        .batches
                        .iter()
                        .filter(|batch| !batch.files.is_empty())
                        .count()
            })
    }
}

fn confirmed(observed: &Observations) -> BTreeMap<&str, InstallStatus> {
    observed
        .states
        .iter()
        .filter_map(|(id, state)| {
            Some((
                id.as_str(),
                match state {
                    InstallationState::Installed => InstallStatus::Installed,
                    InstallationState::NotInstalled => InstallStatus::NotInstalled,
                    _ => return None,
                },
            ))
        })
        .collect()
}

impl Workspace {
    pub fn library_draft(&self, settings: &Settings, profile: u32) -> Result<LibraryDraft, String> {
        state::read_json(&self.profile_state_file(settings, profile, "draft.json")?)
            .map(Option::unwrap_or_default)
            .map_err(|e| format!("Read library draft: {e}"))
    }

    #[cfg(test)]
    pub fn replace_library_draft(
        &self,
        settings: &Settings,
        profile: u32,
        expected: &LibraryDraft,
        draft: &LibraryDraft,
    ) -> Result<(), String> {
        let _lock = self.lock_draft(settings, profile)?;
        if self.library_draft(settings, profile)? != *expected {
            return Err(
                "The draft changed in another window. Refresh the library and retry.".into(),
            );
        }
        self.write_library_draft(settings, profile, draft)
    }

    fn lock_draft(&self, settings: &Settings, profile: u32) -> Result<std::fs::File, String> {
        let path = self.profile_state_file(settings, profile, "draft.lock")?;
        let acquire = || -> std::io::Result<std::fs::File> {
            state::safe_path(&path)?;
            std::fs::create_dir_all(
                path.parent()
                    .ok_or_else(|| std::io::Error::other("Missing profile directory"))?,
            )?;
            state::safe_path(&path)?;
            let lock = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(path)?;
            lock.try_lock()?;
            Ok(lock)
        };
        acquire().map_err(|e| {
            format!("Cannot lock the library draft. Check whether another Apply is running: {e}")
        })
    }

    fn write_library_draft(
        &self,
        settings: &Settings,
        profile: u32,
        draft: &LibraryDraft,
    ) -> Result<(), String> {
        let data = serde_json::to_vec(draft).map_err(|e| e.to_string())?;
        if data.len() > 128 * 1024 {
            return Err("Too many games in this draft. Apply the current changes first.".into());
        }
        state::write_file(
            &self.profile_state_file(settings, profile, "draft.json")?,
            &data,
        )
        .map_err(|e| format!("Save library draft: {e}"))
    }

    pub fn preview_library_changes(
        &self,
        settings: &Settings,
        profile: u32,
        draft: &LibraryDraft,
    ) -> Result<Preview, String> {
        if !draft.additions.is_disjoint(&draft.removals) {
            return Err("A queued game cannot be added and removed in the same review.".into());
        }
        let planner = self.planner(settings, profile)?;
        let managed = planner
            .verified_shortcut_bindings()
            .map_err(|e| format!("Read managed shortcuts: {e}"))?;
        let resolutions = if draft.additions.is_empty() && !draft.status && !draft.artwork {
            BTreeMap::new()
        } else {
            planner
                .shortcut_resolutions()
                .map_err(|e| format!("Verify managed shortcuts: {e}"))?
        };
        let current: BTreeSet<_> = managed
            .iter()
            .map(|entry| entry.source_id.as_str())
            .collect();
        let additions = draft
            .additions
            .iter()
            .filter(|source| {
                matches!(
                    resolutions.get(*source),
                    None | Some(ShortcutResolution::Missing)
                )
            })
            .cloned()
            .collect::<BTreeSet<_>>();
        let unresolved = resolutions
            .iter()
            .filter(|(_, resolution)| {
                matches!(
                    resolution,
                    ShortcutResolution::Ambiguous | ShortcutResolution::Unreadable
                )
            })
            .map(|(source, _)| source);
        let mut remaining = LibraryDraft {
            additions: draft.additions.difference(&additions).cloned().collect(),
            removals: draft
                .removals
                .iter()
                .filter(|source| !current.contains(source.as_str()))
                .cloned()
                .collect(),
            updates: draft
                .updates
                .iter()
                .filter(|source| !current.contains(source.as_str()))
                .cloned()
                .collect(),
            status: draft.status && unresolved.clone().next().is_some(),
            ..Default::default()
        };
        if draft.artwork {
            remaining.updates.extend(unresolved.cloned());
        }
        self.validate_copy_additions(settings, profile, additions.iter().map(String::as_str))?;
        let copies = self.copy_preferences(settings, profile)?;
        let prefs = self.collection_preferences(settings, profile)?;
        let collections = prefs.enabled && (draft != &LibraryDraft::default());
        let mut wanted = additions.clone();
        if draft.status {
            wanted.extend(
                managed
                    .iter()
                    .filter(|g| !draft.removals.contains(&g.source_id))
                    .map(|g| g.source_id.clone()),
            );
        }
        let observed = observe_installation(settings, &wanted);
        let mut artwork_ids = additions.clone();
        artwork_ids.extend(
            managed
                .iter()
                .filter(|entry| {
                    !draft.removals.contains(&entry.source_id)
                        && (draft.artwork || draft.updates.contains(&entry.source_id))
                })
                .map(|entry| entry.source_id.clone()),
        );
        let portrait_inputs = (needs_artwork_evidence(settings) && !artwork_ids.is_empty())
            .then(|| self.review_portrait_installation(settings, profile, &artwork_ids))
            .transpose()?;
        let hidden_badges = self.hidden_badges(settings, profile)?;
        let mut artwork_settings = settings.clone();
        artwork_settings.steam_profile = Some(profile);
        let artwork_evidence = portrait_inputs.as_ref().map(|inputs| &inputs.evidence);
        let confirmed = confirmed(&observed);
        let dispatcher = current_dispatcher()?;
        let mut requests = Vec::new();
        let mut choices = Choices::new();
        let mut warnings = Vec::new();
        let mut bytes = 0;
        let mut covered = BTreeSet::new();
        let mut title_inputs = BTreeMap::new();
        let mut store_inputs = Vec::new();
        if !additions.is_empty() {
            let titles = self.title_overrides(settings, profile)?;
            let snapshot = if additions.iter().any(|id| id.starts_with("epic:")) {
                self.scan_epic(&observed.source)
            } else {
                Default::default()
            };
            warnings.extend(snapshot.warnings.iter().cloned());
            let mut other = Vec::new();
            if additions.iter().any(|id| id.starts_with("gog:")) {
                other.extend(crate::gog_source::scan().products);
            }
            if settings.xbox_enabled && additions.iter().any(|id| id.starts_with("xbox:")) {
                other.extend(self.scan_xbox(settings).products);
            }
            for source in &additions {
                let id = parse_source_id(source)?;
                let product = if id.store() == "epic" {
                    Self::selected_product(&snapshot, &id)?
                } else {
                    let product = other
                        .iter()
                        .find(|p| p.id == id)
                        .ok_or("Selected store game is unavailable. Refresh the library.")?;
                    store_inputs.push(product.clone());
                    product
                };
                let title = titles.get(&product.id).cloned();
                title_inputs.insert(product.id.clone(), title.clone());
                let art = self.review_assets(
                    &artwork_settings,
                    source,
                    ArtworkContext {
                        evidence: artwork_evidence,
                        allow_fallback: true,
                        synthetic_portrait_mode: None,
                    },
                    &mut choices,
                    &mut bytes,
                    &mut warnings,
                )?;
                let grayscale = artwork_evidence.and_then(|observed| observed.grayscale(source));
                requests.push(ChangeRequest::Upsert(DesiredShortcut {
                    source_id: source.clone(),
                    title: title
                        .unwrap_or_else(|| crate::title::presentation(&product.id, &product.title)),
                    dispatcher: dispatcher.clone(),
                    token: state::hash(source.as_bytes()),
                    status: confirmed
                        .get(source.as_str())
                        .copied()
                        .unwrap_or(InstallStatus::Unknown),
                    retain_portrait_mode: grayscale.is_none(),
                    artwork: art,
                }));
                covered.insert(source.clone());
            }
        }
        for entry in managed {
            let source = entry.source_id;
            if draft.removals.contains(&source) {
                requests.push(ChangeRequest::Remove {
                    source_id: source.clone(),
                });
                covered.insert(source);
                continue;
            }
            let status = confirmed.get(source.as_str()).copied();
            let refresh = draft.status
                && status.is_some_and(|s| {
                    s != entry.status
                        || entry.has_owned_portrait
                            && entry.grayscale_portrait
                                != (settings.grayscale_uninstalled_steam
                                    && s == InstallStatus::NotInstalled)
                });
            if refresh {
                requests.push(ChangeRequest::RefreshStatus {
                    source_id: source.clone(),
                    status: status.unwrap_or(entry.status),
                });
            }
            if refresh && (draft.artwork || draft.updates.contains(&source)) {
                let art = self.review_assets(
                    &artwork_settings,
                    &source,
                    ArtworkContext {
                        evidence: artwork_evidence,
                        allow_fallback: !entry.has_owned_portrait,
                        synthetic_portrait_mode: None,
                    },
                    &mut choices,
                    &mut bytes,
                    &mut warnings,
                )?;
                requests.push(ChangeRequest::RefreshArtwork {
                    source_id: source.clone(),
                    artwork: art,
                });
                covered.insert(source);
            }
        }
        let plan = if collections {
            let names = ShortcutCollectionNames {
                stores: prefs.enabled_store_names(settings),
                aggregate: Some(prefs.aggregate.clone()),
                links: copies
                    .links
                    .iter()
                    .map(|(anchor, link)| {
                        (
                            anchor.clone(),
                            link.alternates().map(str::to_owned).collect(),
                        )
                    })
                    .collect(),
            };
            planner.preview_unified_with_shortcut_collections(
                &requests,
                settings.grayscale_uninstalled_steam,
                &names,
                &prefs.collection_intent(&names),
                &confirmed,
            )
        } else {
            planner.preview_unified(
                &requests,
                settings.grayscale_uninstalled_steam,
                None,
                &confirmed,
            )
        }
        .map_err(|e| format!("Review Steam changes: {e}"))?;
        for source in plan.blocked_shortcuts() {
            if draft.additions.contains(source) {
                remaining.additions.insert(source.into());
            }
            if draft.removals.contains(source) {
                remaining.removals.insert(source.into());
            }
            if draft.updates.contains(source) || draft.artwork {
                remaining.updates.insert(source.into());
            }
            covered.insert(source.into());
            remaining.status |= draft.status;
        }
        let pending: BTreeSet<_> = remaining
            .additions
            .iter()
            .chain(&remaining.removals)
            .chain(&remaining.updates)
            .collect();
        for source in pending {
            warnings.push(format!("Pending {source}. The selected Steam shortcut could not be verified for this change."));
        }
        if remaining.status {
            warnings.push(
                "Some status updates remain pending because their shortcuts could not be verified."
                    .into(),
            );
        }
        let batches = if draft.artwork || !draft.updates.is_empty() {
            let selected = (!draft.artwork).then_some(&draft.updates);
            self.preview_managed_artwork_batches(
                &planner,
                &artwork_settings,
                &plan,
                &covered,
                selected,
                artwork_evidence,
            )?
        } else {
            vec![]
        };
        let mut changes = plan.changes().to_vec();
        let mut files = plan.files();
        warnings.extend_from_slice(plan.warnings());
        for batch in &batches {
            changes.extend_from_slice(&batch.changes);
            files.extend_from_slice(&batch.files);
            warnings.extend_from_slice(&batch.warnings);
        }
        Ok(Preview {
            changes,
            files,
            collection_changes: plan.collection_changes().to_vec(),
            warnings,
            profile,
            dispatcher,
            plan,
            state_root: self.root.clone(),
            register_launch: false,
            status_inputs: None,
            portrait_inputs,
            legacy_artwork_inputs: None,
            store_inputs,
            title_inputs,
            #[cfg(all(windows, feature = "desktop"))]
            shortcut_selection: None,
            unified: Some(Box::new(ReviewedLibrary {
                draft: draft.clone(),
                remaining,
                settings: settings.clone(),
                copies,
                preferences: prefs,
                observed,
                choices,
                hidden_badges,
                batches,
            })),
        })
    }

    pub(super) fn apply_library_changes(
        &self,
        preview: &Preview,
        review: &ReviewedLibrary,
    ) -> Result<ApplyOutcome, String> {
        let settings = self.settings()?;
        let profile = preview.profile;
        let _artwork_lock = self.lock_artwork()?;
        let _draft_lock = self.lock_draft(&settings, profile)?;
        let planner = self.planner(&settings, profile)?;
        let ids = review.observed.states.keys().cloned().collect();
        let validate = || -> Result<(), String> {
            if self.settings()? != review.settings
                || self.collection_preferences(&settings, profile)? != review.preferences
                || self.library_draft(&settings, profile)? != review.draft
                || self.hidden_badges(&settings, profile)? != review.hidden_badges
                || self.copy_preferences(&settings, profile)? != review.copies
            {
                return Err("Settings or the library draft changed. Review again.".into());
            }
            if !review.observed.states.is_empty()
                && observe_installation(&settings, &ids) != review.observed
            {
                return Err("Installation status changed. Review the updated library.".into());
            }
            super::validate_store_inputs(&settings, &preview.store_inputs)?;
            self.validate_title_inputs(&settings, profile, &preview.title_inputs)?;
            if let Some(observed) = &preview.portrait_inputs
                && self.review_portrait_installation(
                    &settings,
                    profile,
                    &observed.evidence.modes.keys().cloned().collect(),
                )? != *observed
            {
                return Err("Installation status changed. Review the updated library.".into());
            }
            Ok(())
        };
        validate()?;
        let mut artwork_settings = settings.clone();
        artwork_settings.steam_profile = Some(profile);
        let artwork_evidence = preview
            .portrait_inputs
            .as_ref()
            .map(|inputs| &inputs.evidence);
        self.validate_artwork_batches(
            &planner,
            &artwork_settings,
            &preview.plan,
            &review.batches,
            artwork_evidence,
        )?;
        let validate_choices = || self.validate_artwork_choices(&settings, &review.choices);
        validate_choices()?;
        if !planner.writes_available() {
            return Err("Exit Steam completely before applying changes.".into());
        }
        let additions = preview
            .plan
            .changes()
            .iter()
            .filter(|change| change.kind == ChangeKind::Add);
        for change in additions.clone() {
            self.register_launch(&change.source_id, &change.token)?;
        }
        let mut first = preview.plan.clone();
        first.group_backup(&sync2steam_steam::BackupUpdate::new());
        let outcome = planner
            .apply_unified_with_check(&first, &confirmed(&review.observed), || {
                validate()
                    .and_then(|()| validate_choices())
                    .and_then(|()| {
                        self.validate_copy_additions(
                            &settings,
                            profile,
                            additions.clone().map(|change| change.source_id.as_str()),
                        )
                    })
                    .map_err(std::io::Error::other)
            })
            .map_err(|e| format!("Apply Steam changes: {e}"))?;
        let outcome = self
            .apply_artwork_batches(
                &planner,
                &artwork_settings,
                &first,
                &review.batches,
                (outcome, artwork_evidence),
                validate,
            )
            .map_err(|error| {
                let mut message = error.to_string();
                let mut pending = review.remaining.clone();
                pending
                    .updates
                    .extend(error.remaining.iter().map(|game| game.source_id.clone()));
                if self.library_draft(&settings, profile).ok().as_ref() == Some(&review.draft)
                    && let Err(save) = self.write_library_draft(&settings, profile, &pending)
                {
                    message.push_str(&format!(" Could not save remaining artwork work: {save}"));
                }
                message
            })?;
        if self.library_draft(&settings, profile)? == review.draft {
            self.write_library_draft(&settings, profile, &review.remaining)
                .map_err(|e| {
                    format!(
                        "Steam changes verified, but the remaining draft could not be saved: {e}"
                    )
                })?;
        }
        #[cfg(windows)]
        if !preview.plan.collection_groups().is_empty() {
            self.with_background_policy_lock(|| {
                self.acknowledge_collection_names(
                    &settings,
                    profile,
                    &review.preferences,
                    preview.plan.collection_groups(),
                )
            })?;
        }
        Ok(outcome)
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (tempfile::TempDir, Workspace, Settings) {
        let scratch = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/fixture-tmp")
            .canonicalize()
            .unwrap_or_else(|_| std::env::temp_dir());
        let root = tempfile::tempdir_in(scratch).unwrap();
        let steam = root.path().join("Steam");
        std::fs::create_dir_all(steam.join("userdata/42/config")).unwrap();
        std::fs::create_dir_all(steam.join("userdata/43/config")).unwrap();
        std::fs::write(steam.join("steam.exe"), []).unwrap();
        let workspace = Workspace {
            root: root.path().join("app"),
        };
        let settings = Settings {
            steam_root: steam,
            steam_profile: Some(42),
            epic_manifests: root.path().join("Manifests"),
            ..Default::default()
        };
        workspace.save_settings(&settings).unwrap();
        (root, workspace, settings)
    }

    #[test]
    fn profile_drafts_survive_restart_and_stale_confirmation_is_rejected() {
        let (_root, workspace, settings) = fixture();
        let draft = LibraryDraft {
            status: true,
            ..Default::default()
        };
        workspace
            .replace_library_draft(&settings, 42, &LibraryDraft::default(), &draft)
            .unwrap();
        let reopened = Workspace {
            root: workspace.root.clone(),
        };
        assert_eq!(reopened.library_draft(&settings, 42).unwrap(), draft);
        assert_eq!(
            reopened.library_draft(&settings, 43).unwrap(),
            LibraryDraft::default()
        );
        let preview = reopened
            .preview_library_changes(&settings, 42, &draft)
            .unwrap();
        assert!(preview.files.is_empty());
        reopened
            .replace_library_draft(&settings, 42, &draft, &LibraryDraft::default())
            .unwrap();
        assert!(
            reopened
                .apply(&preview)
                .unwrap_err()
                .contains("draft changed")
        );
        assert!(
            !settings
                .steam_root
                .join("userdata/42/config/shortcuts.vdf")
                .exists()
        );
    }

    #[test]
    fn missing_removal_stays_pending_without_planning_a_write() {
        let (_root, workspace, settings) = fixture();
        let missing = "epic:fixture:catalog:missing";
        let draft = LibraryDraft {
            removals: BTreeSet::from([missing.into()]),
            ..Default::default()
        };
        workspace
            .replace_library_draft(&settings, 42, &LibraryDraft::default(), &draft)
            .unwrap();
        let review = workspace
            .preview_library_changes(&settings, 42, &draft)
            .unwrap();
        assert!(review.changes.is_empty());
        assert!(review.files.is_empty());
        assert!(
            review
                .warnings
                .iter()
                .any(|warning| warning.contains(missing))
        );
        assert_eq!(review.unified.unwrap().remaining, draft);
        assert_eq!(workspace.library_draft(&settings, 42).unwrap(), draft);
    }

    // Seeding the healthy shortcut requires the Windows managed writer.
    #[cfg(windows)]
    #[test]
    fn mixed_review_keeps_the_missing_removal_pending() {
        let (_root, workspace, settings) = fixture();
        let planner = workspace.planner(&settings, 42).unwrap();
        let healthy = "epic:fixture:catalog:healthy";
        let missing = "epic:fixture:catalog:missing";
        let seed = planner
            .preview(&[ChangeRequest::Upsert(DesiredShortcut {
                source_id: healthy.into(),
                title: "Healthy shortcut".into(),
                dispatcher: current_dispatcher().unwrap(),
                token: state::hash(healthy.as_bytes()),
                status: InstallStatus::Unknown,
                retain_portrait_mode: false,
                artwork: Vec::new(),
            })])
            .unwrap();
        planner
            .apply_fixture_with_check(&seed, &BTreeMap::new(), &|| Ok(()), || Ok(()))
            .unwrap();
        let draft = LibraryDraft {
            removals: BTreeSet::from([healthy.into(), missing.into()]),
            ..Default::default()
        };
        workspace
            .replace_library_draft(&settings, 42, &LibraryDraft::default(), &draft)
            .unwrap();
        let review = workspace
            .preview_library_changes(&settings, 42, &draft)
            .unwrap();
        assert_eq!(review.changes.len(), 1);
        assert_eq!(review.changes[0].source_id, healthy);
        assert_eq!(review.changes[0].kind, ChangeKind::Remove);
        assert_eq!(
            review.unified.unwrap().remaining.removals,
            BTreeSet::from([missing.into()]),
        );
        assert_eq!(workspace.library_draft(&settings, 42).unwrap(), draft);
        assert_eq!(planner.verified_shortcut_bindings().unwrap().len(), 1);
    }
}
