use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::{
    artwork::ArtworkSlot,
    conflict,
    files::Snapshot,
    invalid,
    shortcuts::{self, Document, Field},
    transaction::{self, Target},
};

use super::{
    ChangeKind, InstallStatus, Location, ManagedProfile, ManagedShortcut, PlannedChange, path_text,
};

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Ledger {
    schema: u32,
    location: Location,
    pub(super) entries: BTreeMap<String, Binding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) collections: Option<crate::collections::CollectionOwnership>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Binding {
    pub(super) app_id: u32,
    pub(super) title: String,
    pub(super) dispatcher: String,
    pub(super) token: String,
    pub(super) status: InstallStatus,
    pub(super) art: BTreeMap<ArtworkSlot, OwnedArt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) color_original: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct OwnedArt {
    pub(super) digest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) metadata: Option<crate::ArtworkMetadata>,
}

impl ManagedProfile {
    pub(crate) fn summarize_backup_edits(
        &self,
        edits: &[transaction::Edit],
    ) -> io::Result<transaction::BackupSummary> {
        let mut summary = transaction::BackupSummary::default();
        for edit in edits {
            match &edit.target {
                Target::Art { .. } => match (&edit.before, &edit.after) {
                    (None, Some(_)) => summary.artwork_added += 1,
                    (Some(_), None) => summary.artwork_removed += 1,
                    (Some(_), Some(_)) => summary.artwork_replaced += 1,
                    (None, None) => {}
                },
                Target::Ledger => {
                    let before = self.ledger(edit.before.as_ref())?;
                    let after = edit
                        .after
                        .as_deref()
                        .map(|bytes| self.parse_ledger(bytes))
                        .unwrap_or_else(|| self.ledger(None))?;
                    summary.games_added = after
                        .entries
                        .keys()
                        .filter(|id| !before.entries.contains_key(*id))
                        .count();
                    summary.games_removed = before
                        .entries
                        .keys()
                        .filter(|id| !after.entries.contains_key(*id))
                        .count();
                    summary.collections_changed = crate::collections::changed_groups(
                        before.collections.as_ref(),
                        after.collections.as_ref(),
                    );
                }
                _ => {}
            }
        }
        Ok(summary)
    }

    /// Retained cache sources for the current ledger and available rollback states.
    /// Pending recovery blocks cleanup because either side of the interrupted write may win.
    pub fn protected_artwork_sources(&self) -> io::Result<BTreeSet<String>> {
        self.check_location()?;
        if transaction::pending(self)? {
            return Err(conflict(
                "recover interrupted artwork before clearing its cache",
            ));
        }
        let current = transaction::read(self, &Target::Ledger)?;
        let mut sources = BTreeSet::new();
        let mut retain = |ledger: Ledger| {
            for art in ledger
                .entries
                .into_values()
                .flat_map(|binding| binding.art.into_values())
            {
                if let Some(crate::ArtworkMetadata {
                    source: crate::ArtworkSource::Cached { digest, .. },
                    ..
                }) = art.metadata
                {
                    sources.insert(digest);
                }
            }
        };
        retain(self.ledger(current.as_ref())?);
        transaction::visit_backup_ledgers(self, |bytes| {
            retain(self.parse_ledger(bytes)?);
            Ok(())
        })?;
        Ok(sources)
    }

    /// Cache cleanup must protect every recorded source until reconciliation commits.
    pub fn recorded_source_ids(&self) -> io::Result<Vec<String>> {
        self.check_location()?;
        let data = transaction::read(self, &Target::Ledger)?;
        Ok(self.ledger(data.as_ref())?.entries.into_keys().collect())
    }

    pub fn managed(&self) -> io::Result<Vec<ManagedShortcut>> {
        self.managed_snapshot(false).map(|(games, _)| games)
    }

    pub fn verified_managed(&self) -> io::Result<Vec<ManagedShortcut>> {
        self.managed_snapshot(true).map(|(games, _)| games)
    }

    /// Read-only Library projection. The flag indicates pending local ownership cleanup.
    pub fn library_shortcuts(&self) -> io::Result<(Vec<ManagedShortcut>, bool)> {
        self.managed_snapshot(false)
    }

    fn managed_snapshot(&self, verify: bool) -> io::Result<(Vec<ManagedShortcut>, bool)> {
        self.check_location()?;
        let ledger_data = transaction::read(self, &Target::Ledger)?;
        let mut ledger = self.ledger(ledger_data.as_ref())?;
        let mut removed = false;
        if verify || !ledger.entries.is_empty() {
            let shortcuts = transaction::read(self, &Target::Shortcuts)?;
            let document = Document::read(shortcuts.as_ref().map(|file| file.bytes.as_ref()))?;
            if shortcuts.is_some() && !transaction::pending(self)? {
                removed = ledger.exclude_removed(&document)?;
            }
            if verify {
                for binding in ledger.entries.values() {
                    self.verify_binding(&document, binding)?;
                }
            }
        }
        let games = ledger
            .entries
            .into_iter()
            .map(|(source_id, binding)| ManagedShortcut {
                grayscale_portrait: binding
                    .art
                    .get(&ArtworkSlot::Portrait)
                    .and_then(|art| art.metadata.as_ref())
                    .map_or(binding.color_original.is_some(), |metadata| {
                        metadata.spec.grayscale
                    }),
                artwork: binding
                    .art
                    .iter()
                    .filter_map(|(&slot, art)| {
                        art.metadata.clone().map(|metadata| (slot, metadata))
                    })
                    .collect(),
                clean_artwork_digests: binding
                    .art
                    .iter()
                    .filter_map(|(&slot, art)| {
                        let digest = match art.metadata.as_ref().map(|metadata| &metadata.source) {
                            Some(
                                crate::ArtworkSource::Cached { clean_digest, .. }
                                | crate::ArtworkSource::RetainedPortrait { clean_digest },
                            ) => clean_digest,
                            Some(crate::ArtworkSource::Fallback { .. }) => return None,
                            None if slot == ArtworkSlot::Portrait => {
                                binding.color_original.as_ref().unwrap_or(&art.digest)
                            }
                            None => &art.digest,
                        };
                        Some((slot, digest.clone()))
                    })
                    .collect(),
                has_owned_portrait: binding.art.contains_key(&ArtworkSlot::Portrait),
                source_id,
                title: binding.title,
                app_id: binding.app_id,
                status: binding.status,
                token: binding.token,
                dispatcher: PathBuf::from(binding.dispatcher),
            })
            .collect();
        Ok((games, removed))
    }

    pub(super) fn verify_binding(
        &self,
        document: &Document,
        binding: &Binding,
    ) -> io::Result<usize> {
        let position = document
            .record(binding.app_id)?
            .ok_or_else(|| conflict("a previously managed shortcut is missing"))?;
        self.verify_unique_marker(document, binding, Some(position))?;
        let fields = document.records[position].fields()?;
        let expected = [
            ("AppName", binding.title.clone()),
            ("Exe", quote(&binding.dispatcher)),
            ("StartDir", start_dir(&binding.dispatcher)?),
            ("LaunchOptions", binding.options()),
            ("icon", binding.icon(self)?),
        ];
        for (key, value) in expected {
            if shortcuts::text(fields, key)? != Some(value.as_str()) {
                return Err(conflict("an owned shortcut field was edited externally"));
            }
        }
        let tags = shortcuts::tags(fields)?
            .iter()
            .map(Field::text)
            .collect::<io::Result<Vec<_>>>()?;
        if !tags
            .into_iter()
            .filter(|tag| status_tag(tag))
            .eq([binding.status.tag()])
        {
            return Err(conflict(
                "the managed shortcut status tag was edited externally",
            ));
        }
        Ok(position)
    }

    pub(super) fn verify_unique_marker(
        &self,
        document: &Document,
        binding: &Binding,
        position: Option<usize>,
    ) -> io::Result<()> {
        let marker = binding.options();
        for (index, record) in document.records.iter().enumerate() {
            if position != Some(index)
                && shortcuts::text(record.fields()?, "LaunchOptions")? == Some(marker.as_str())
            {
                return Err(conflict(
                    "managed shortcut launch marker appears on another record",
                ));
            }
        }
        Ok(())
    }

    pub(super) fn ledger(&self, data: Option<&Snapshot>) -> io::Result<Ledger> {
        let Some(data) = data else {
            return Ok(Ledger {
                schema: 1,
                location: self.location.clone(),
                entries: BTreeMap::new(),
                collections: None,
            });
        };
        self.parse_ledger(&data.bytes)
    }

    pub(super) fn parse_ledger(&self, data: &[u8]) -> io::Result<Ledger> {
        let result: Ledger = transaction::decode(data)?;
        if result.schema != 1 || result.location != self.location || result.entries.len() > 20_000 {
            return Err(conflict(
                "ownership ledger belongs to a different destination or version",
            ));
        }
        let mut app_ids = BTreeSet::new();
        let mut tokens = BTreeSet::new();
        for (source, binding) in &result.entries {
            validate_source(source)?;
            validate_token(&binding.token)?;
            if binding.app_id & 0x8000_0000 == 0
                || !app_ids.insert(binding.app_id)
                || !tokens.insert(&binding.token)
                || !Path::new(&binding.dispatcher).is_absolute()
                || binding.dispatcher.contains(['"', '\0'])
                || binding.color_original.as_ref().is_some_and(|digest| {
                    !transaction::is_digest(digest)
                        || !binding.art.contains_key(&ArtworkSlot::Portrait)
                })
                || binding.art.iter().any(|(&slot, art)| {
                    !transaction::is_digest(&art.digest)
                        || art.metadata.as_ref().is_some_and(|metadata| {
                            metadata.renderer_version == 0
                                || !matches!(slot, ArtworkSlot::Portrait | ArtworkSlot::Hero)
                                || (slot == ArtworkSlot::Hero && metadata.spec.grayscale)
                                || (slot == ArtworkSlot::Portrait
                                    && binding.color_original.is_some()
                                    && !matches!(
                                        metadata.source,
                                        crate::ArtworkSource::RetainedPortrait { .. }
                                    ))
                                || match &metadata.source {
                                    crate::ArtworkSource::RetainedPortrait { clean_digest } => {
                                        slot != ArtworkSlot::Portrait
                                            || binding.color_original.as_ref() != Some(clean_digest)
                                    }
                                    crate::ArtworkSource::Cached {
                                        digest,
                                        clean_digest,
                                        ..
                                    } => {
                                        !transaction::is_digest(digest)
                                            || !transaction::is_digest(clean_digest)
                                    }
                                    crate::ArtworkSource::Fallback { title } => {
                                        slot != ArtworkSlot::Portrait
                                            || metadata.spec.grayscale
                                            || title.trim().is_empty()
                                            || title.len() > 1024
                                            || title.chars().any(char::is_control)
                                    }
                                }
                        })
                })
            {
                return Err(invalid("malformed managed binding"));
            }
        }
        Ok(result)
    }
}

impl Binding {
    pub(super) fn options(&self) -> String {
        format!("--launch {}", self.token)
    }

    pub(super) fn icon(&self, profile: &ManagedProfile) -> io::Result<String> {
        self.art.get(&ArtworkSlot::Icon).map_or_else(
            || Ok(String::new()),
            |_| {
                path_text(
                    &Target::Art {
                        app_id: self.app_id,
                        slot: ArtworkSlot::Icon,
                    }
                    .path(profile),
                )
            },
        )
    }

    pub(super) fn change(
        &self,
        source_id: &str,
        kind: ChangeKind,
        artwork_changes: usize,
    ) -> PlannedChange {
        PlannedChange {
            source_id: source_id.into(),
            title: self.title.clone(),
            app_id: self.app_id,
            kind,
            artwork_changes,
            dispatcher: PathBuf::from(&self.dispatcher),
            token: self.token.clone(),
            status: self.status,
        }
    }
}

pub(super) fn status_tag(value: &str) -> bool {
    [
        InstallStatus::Installed,
        InstallStatus::NotInstalled,
        InstallStatus::Unknown,
    ]
    .iter()
    .any(|status| value.eq_ignore_ascii_case(status.tag()))
}

pub(super) fn quote(text: &str) -> String {
    format!("\"{text}\"")
}

pub(super) fn start_dir(dispatcher: &str) -> io::Result<String> {
    let dir = Path::new(dispatcher)
        .parent()
        .ok_or_else(|| invalid("stored dispatcher has no directory"))?;
    Ok(quote(&path_text(dir)?))
}

pub(super) fn validate_token(token: &str) -> io::Result<()> {
    if !(16..=128).contains(&token.len())
        || !token
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        return Err(invalid("invalid opaque launch token"));
    }
    Ok(())
}

pub(super) fn validate_source(source: &str) -> io::Result<()> {
    if source.is_empty() || source.len() > 1024 || source.chars().any(char::is_control) {
        return Err(invalid("invalid stable source identifier"));
    }
    Ok(())
}
