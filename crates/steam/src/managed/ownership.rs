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
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) artwork_receipts: BTreeMap<u32, super::reclaim::ArtworkReceipt>,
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

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ShortcutResolution {
    Verified { title: String },
    Missing,
    Ambiguous,
    Unreadable,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Resolution {
    Verified(usize),
    Missing,
    Ambiguous,
    Unreadable,
}

impl Resolution {
    pub(super) fn position(self) -> io::Result<usize> {
        match self {
            Self::Verified(position) => Ok(position),
            Self::Missing => Err(conflict("a previously managed shortcut is missing")),
            Self::Ambiguous => Err(conflict("the managed shortcut identity is ambiguous")),
            Self::Unreadable => Err(conflict("the Steam shortcuts file could not be verified")),
        }
    }
}

/// One index for a validated profile snapshot.
pub(super) struct ShortcutIndex<'a> {
    document: Option<&'a Document>,
    ids: BTreeMap<u32, Option<usize>>,
    markers: BTreeMap<&'a str, Option<usize>>,
    titles: BTreeSet<String>,
}

impl<'a> ShortcutIndex<'a> {
    pub(super) fn new(document: Option<&'a Document>) -> io::Result<Self> {
        let mut index = Self {
            document,
            ids: BTreeMap::new(),
            markers: BTreeMap::new(),
            titles: BTreeSet::new(),
        };
        if let Some(document) = document {
            for (position, record) in document.records.iter().enumerate() {
                let fields = record.fields()?;
                index
                    .ids
                    .entry(shortcuts::app_id(fields)?)
                    .and_modify(|entry| *entry = None)
                    .or_insert(Some(position));
                index
                    .titles
                    .insert(shortcuts::title(fields)?.to_ascii_lowercase());
                for marker in shortcuts::text(fields, "LaunchOptions")?
                    .unwrap_or_default()
                    .split_ascii_whitespace()
                    .map(|arg| arg.trim_matches('"'))
                {
                    index
                        .markers
                        .entry(marker)
                        .and_modify(|entry| *entry = None)
                        .or_insert(Some(position));
                }
            }
        }
        Ok(index)
    }

    pub(super) fn ids(&self) -> BTreeSet<u32> {
        self.ids.keys().copied().collect()
    }

    pub(super) fn resolve(&self, binding: &Binding) -> Resolution {
        let Some(document) = self.document else {
            return Resolution::Unreadable;
        };
        let marker = self.markers.get(binding.token.as_str());
        match self.ids.get(&binding.app_id) {
            Some(Some(position))
                if marker == Some(&Some(*position))
                    && document.records[*position]
                        .fields()
                        .is_ok_and(|fields| binding.matches_launch(fields)) =>
            {
                Resolution::Verified(*position)
            }
            None if marker.is_none()
                && !self.titles.contains(&binding.title.to_ascii_lowercase()) =>
            {
                Resolution::Missing
            }
            _ => Resolution::Ambiguous,
        }
    }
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
            let receipt_art = ledger
                .artwork_receipts
                .into_values()
                .filter(super::reclaim::ArtworkReceipt::is_current)
                .flat_map(|receipt| receipt.art.into_values());
            for art in ledger
                .entries
                .into_values()
                .flat_map(|binding| binding.art.into_values())
                .chain(receipt_art)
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
        self.managed_snapshot(false, false).map(|(games, _)| games)
    }

    pub fn verified_managed(&self) -> io::Result<Vec<ManagedShortcut>> {
        self.managed_snapshot(true, false).map(|(games, _)| games)
    }

    /// Current verified bindings for callers that can handle each target independently.
    pub fn verified_shortcut_bindings(&self) -> io::Result<Vec<ManagedShortcut>> {
        self.managed_snapshot(false, true).map(|(games, _)| games)
    }

    pub fn shortcut_resolutions(&self) -> io::Result<BTreeMap<String, ShortcutResolution>> {
        self.check_location()?;
        let data = transaction::read(self, &Target::Ledger)?;
        let ledger = self.ledger(data.as_ref())?;
        let pending = transaction::pending(self)?;
        let document = transaction::read(self, &Target::Shortcuts)
            .ok()
            .flatten()
            .and_then(|file| Document::read(Some(&file.bytes)).ok());
        let index = ShortcutIndex::new(document.as_ref())?;
        ledger
            .entries
            .into_iter()
            .map(|(source, binding)| {
                let resolution = match index.resolve(&binding) {
                    Resolution::Verified(position) => ShortcutResolution::Verified {
                        title: shortcuts::title(
                            document.as_ref().expect("verified document").records[position]
                                .fields()?,
                        )?
                        .into(),
                    },
                    Resolution::Missing if !pending => ShortcutResolution::Missing,
                    Resolution::Missing | Resolution::Unreadable => ShortcutResolution::Unreadable,
                    Resolution::Ambiguous => ShortcutResolution::Ambiguous,
                };
                Ok((source, resolution))
            })
            .collect()
    }

    /// Read-only Library projection. The flag indicates pending local ownership cleanup.
    pub fn library_shortcuts(&self) -> io::Result<(Vec<ManagedShortcut>, bool)> {
        self.managed_snapshot(false, false)
    }

    fn managed_snapshot(
        &self,
        verify: bool,
        subset: bool,
    ) -> io::Result<(Vec<ManagedShortcut>, bool)> {
        self.check_location()?;
        let ledger_data = transaction::read(self, &Target::Ledger)?;
        let mut ledger = self.ledger(ledger_data.as_ref())?;
        let mut removed = false;
        let mut verified_titles = BTreeSet::new();
        if verify || !ledger.entries.is_empty() {
            let shortcuts = transaction::read(self, &Target::Shortcuts)?;
            let document = Document::read(shortcuts.as_ref().map(|file| file.bytes.as_ref()))?;
            let index = ShortcutIndex::new(shortcuts.as_ref().map(|_| &document))?;
            if !transaction::pending(self)? {
                removed = ledger.exclude_removed_indexed(&index);
            }
            let mut unverified = Vec::new();
            for (source, binding) in &mut ledger.entries {
                match index.resolve(binding) {
                    Resolution::Verified(position) => {
                        let title = shortcuts::title(document.records[position].fields()?)?;
                        if title == binding.title {
                            verified_titles.insert(source.clone());
                        }
                        binding.title = title.into();
                    }
                    resolution if verify => {
                        resolution.position()?;
                    }
                    _ if subset => unverified.push(source.clone()),
                    _ => {}
                }
            }
            for source in unverified {
                ledger.entries.remove(&source);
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
                title_matches_ledger: verified_titles.contains(&source_id),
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
        ShortcutIndex::new(Some(document))?
            .resolve(binding)
            .position()
    }

    pub(super) fn verify_remove_fields(
        &self,
        fields: &[Field],
        binding: &Binding,
    ) -> io::Result<()> {
        let expected = [
            ("AppName", binding.title.clone()),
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
        Ok(())
    }

    pub(super) fn verify_unique_marker(
        &self,
        document: &Document,
        binding: &Binding,
        position: Option<usize>,
    ) -> io::Result<()> {
        let index = ShortcutIndex::new(Some(document))?;
        if let Some(marker) = index.markers.get(binding.token.as_str())
            && (marker.is_none() || *marker != position)
        {
            return Err(conflict(
                "managed shortcut launch marker appears on another record",
            ));
        }
        Ok(())
    }

    pub(super) fn ledger(&self, data: Option<&Snapshot>) -> io::Result<Ledger> {
        let Some(data) = data else {
            return Ok(Ledger {
                schema: 1,
                location: self.location.clone(),
                entries: BTreeMap::new(),
                artwork_receipts: BTreeMap::new(),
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
                || !valid_owned_art(&binding.art, &binding.color_original)
            {
                return Err(invalid("malformed managed binding"));
            }
        }
        result.validate_artwork_receipts()?;
        Ok(result)
    }
}

pub(super) fn valid_owned_art(
    artwork: &BTreeMap<ArtworkSlot, OwnedArt>,
    color_original: &Option<String>,
) -> bool {
    !(color_original.as_ref().is_some_and(|digest| {
        !transaction::is_digest(digest) || !artwork.contains_key(&ArtworkSlot::Portrait)
    }) || artwork.iter().any(|(&slot, art)| {
        !transaction::is_digest(&art.digest)
            || art.metadata.as_ref().is_some_and(|metadata| {
                metadata.renderer_version == 0
                    || !matches!(slot, ArtworkSlot::Portrait | ArtworkSlot::Hero)
                    || (slot == ArtworkSlot::Hero && metadata.spec.grayscale)
                    || (slot == ArtworkSlot::Portrait
                        && color_original.is_some()
                        && !matches!(
                            metadata.source,
                            crate::ArtworkSource::RetainedPortrait { .. }
                        ))
                    || match &metadata.source {
                        crate::ArtworkSource::RetainedPortrait { clean_digest } => {
                            slot != ArtworkSlot::Portrait
                                || color_original.as_ref() != Some(clean_digest)
                        }
                        crate::ArtworkSource::Cached {
                            digest,
                            clean_digest,
                            ..
                        } => {
                            !transaction::is_digest(digest) || !transaction::is_digest(clean_digest)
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
    }))
}

impl Binding {
    fn matches_launch(&self, fields: &[Field]) -> bool {
        let Ok(directory) = start_dir(&self.dispatcher) else {
            return false;
        };
        [
            ("Exe", quote(&self.dispatcher)),
            ("StartDir", directory),
            ("LaunchOptions", self.options()),
        ]
        .into_iter()
        .all(|(key, expected)| {
            shortcuts::text(fields, key).is_ok_and(|actual| actual == Some(&expected))
        })
    }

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
