use std::{
    io::Cursor,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use image::{ImageFormat, ImageReader, Limits};
use serde::{Deserialize, Serialize};
use sync2steam_core::StoreProductId;
use sync2steam_steam::ArtworkSlot;

use crate::{platform, settings::Settings, state, workspace::Workspace};

use super::{
    ArtworkCandidate,
    batch::{LookupKey, LookupOutcome, lookup_batch, store_lookup},
    cache::product_directories,
    matching::{self, match_game},
    provider::{active_key, cdn_url, first_available_artwork},
    slot_name,
    storage::ContentPolicy,
};

const MATCH_RECHECK_SECONDS: u64 = 7 * 24 * 60 * 60;
const MAX_THUMBNAIL: usize = 512 * 1024;
const LOOKUP_REVISION: u8 = 3;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) enum LibraryArtworkGroup {
    Platform(&'static str),
    Game,
    Title,
}

#[derive(Clone)]
pub(crate) enum LibraryArtworkLookup {
    Platform(LookupKey),
    Game(u32),
    Title,
}

impl LibraryArtworkLookup {
    pub(crate) fn group(&self) -> LibraryArtworkGroup {
        match self {
            Self::Platform(LookupKey::Platform { platform, .. }) => {
                LibraryArtworkGroup::Platform(platform)
            }
            Self::Game(_) | Self::Platform(LookupKey::Game(_)) => LibraryArtworkGroup::Game,
            Self::Title => LibraryArtworkGroup::Title,
        }
    }

    fn key(&self) -> Option<LookupKey> {
        match self {
            Self::Platform(lookup) => Some(lookup.clone()),
            Self::Game(game) => Some(LookupKey::Game(*game)),
            Self::Title => None,
        }
    }
}

pub(crate) enum LibraryArtworkPlan {
    Skip,
    Lookup(LibraryArtworkLookup),
}

#[derive(Clone)]
pub(crate) struct LibraryArtworkRequest {
    pub id: StoreProductId,
    pub title: String,
    pub lookup: LibraryArtworkLookup,
}

pub(crate) enum LibraryArtworkOutcome {
    Retry(LibraryArtworkLookup),
    RetrySingle,
    Download(LibraryArtworkDownload),
    Finished,
    Failed(String),
}

pub(crate) struct LibraryArtworkDownload(Vec<ArtworkCandidate>);

#[derive(Deserialize, Serialize)]
struct Match {
    game: Option<u32>,
    title: String,
    observed: u64,
    #[serde(default)]
    revision: u8,
    #[serde(default)]
    library_only: bool,
}

#[derive(Deserialize, Serialize)]
struct Thumbnail {
    preferences: String,
    observed: u64,
    candidate: Option<Candidate>,
    digest: Option<String>,
    #[serde(default)]
    revision: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    content: Option<ContentPolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    unavailable_preferences: Option<String>,
}

#[derive(Deserialize, Serialize)]
struct Candidate {
    id: u32,
    game: Option<u32>,
    image: String,
}

impl Candidate {
    fn asset(self, slot: ArtworkSlot) -> Option<ArtworkCandidate> {
        Some(ArtworkCandidate {
            id: self.id,
            game_id: self.game.unwrap_or(0),
            slot,
            width: 0,
            height: 0,
            author: None,
            image: cdn_url(&self.image)?,
            thumbnail: None,
        })
    }
}

impl Workspace {
    fn library_art_path(&self, id: &StoreProductId, file: &str) -> PathBuf {
        self.root
            .join("artwork/library")
            .join(state::hash(id.as_str().as_bytes()))
            .join(file)
    }

    fn thumbnail_path(&self, id: &StoreProductId, slot: ArtworkSlot) -> PathBuf {
        self.library_art_path(id, &format!("{}.png", slot_name(slot)))
    }

    fn thumbnail_record(&self, id: &StoreProductId, slot: ArtworkSlot) -> Option<Thumbnail> {
        state::read_json(&self.library_art_path(id, &format!("{}.json", slot_name(slot)))).ok()?
    }

    pub(super) fn has_library_thumbnail(&self, id: &StoreProductId, slot: ArtworkSlot) -> bool {
        self.thumbnail_record(id, slot).is_some_and(|record| {
            record.digest.is_some()
                && state::safe_path(&self.thumbnail_path(id, slot)).is_ok()
                && self.thumbnail_path(id, slot).is_file()
        })
    }

    pub(super) fn remember_thumbnail_content_policy(
        &self,
        directory: &Path,
        fingerprints: &[(ArtworkSlot, String)],
        policy: ContentPolicy,
    ) -> Result<(), String> {
        for (_, directory) in product_directories(directory)? {
            for (slot, fingerprint) in fingerprints {
                let path = directory.join(format!("{}.json", slot_name(*slot)));
                if let Some(mut record) = state::read_json::<Thumbnail>(&path)
                    .map_err(|error| format!("Read cached artwork policy: {error}"))?
                    && record.content.is_none()
                    && &record.preferences == fingerprint
                {
                    record.content = Some(policy);
                    state::write_json(&path, &record)
                        .map_err(|error| format!("Save cached artwork policy: {error}"))?;
                }
            }
        }
        Ok(())
    }

    pub(crate) fn cached_candidate(
        &self,
        settings: &Settings,
        id: &StoreProductId,
        game: u32,
        slot: ArtworkSlot,
    ) -> Option<ArtworkCandidate> {
        let record = self.thumbnail_record(id, slot)?;
        if record.preferences != super::preferences_fingerprint(settings, slot).ok()? {
            return None;
        }
        let candidate = record.candidate?;
        if candidate.game == Some(game)
            || (candidate.game.is_none()
                && store_lookup(id).is_some()
                && self.manual_artwork_match(id) == Ok(None))
        {
            candidate.asset(slot)
        } else {
            None
        }
    }

    /// Return cached bytes with their current-preferences status. Manual art
    /// remains current across preference changes.
    pub(crate) fn cached_library_preview(
        &self,
        settings: &Settings,
        id: &StoreProductId,
        slot: ArtworkSlot,
    ) -> Option<(Vec<u8>, bool)> {
        let selection = self
            .artwork_choice_for_preferences(settings, id, slot)
            .ok()
            .flatten();
        if let Some(choice) = &selection
            && !choice.automatic
        {
            return choice.bytes().ok().map(|bytes| (bytes, true));
        }
        let fingerprint = super::preferences_fingerprint(settings, slot).ok()?;
        if let Some(choice) = &selection
            && self.choice_uses_preferences(id, slot, &fingerprint) == Ok(true)
            && let Ok(bytes) = choice.bytes()
        {
            return Some((bytes, true));
        }
        let derived = self.thumbnail_record(id, slot).and_then(|record| {
            let current = record.preferences == fingerprint;
            if (!current
                && !record
                    .content
                    .is_some_and(|policy| ContentPolicy::from_settings(settings).admits(policy)))
                || selection.as_ref().is_some_and(|choice| {
                    record
                        .candidate
                        .as_ref()
                        .is_some_and(|candidate| choice.provider_id != Some(candidate.id))
                        && self.choice_uses_preferences(id, slot, &fingerprint) == Ok(true)
                })
            {
                return None;
            }
            let path = self.thumbnail_path(id, slot);
            let bytes = state::read_file(&path, MAX_THUMBNAIL).ok()?;
            (record.digest.as_deref() == Some(state::hash(&bytes).as_str()))
                .then_some((bytes, current))
        });
        derived.or_else(|| {
            let bytes = selection?.bytes().ok()?;
            let current = self.choice_uses_preferences(id, slot, &fingerprint) == Ok(true);
            Some((bytes, current))
        })
    }

    pub(crate) fn library_artwork_plan(
        &self,
        settings: &Settings,
        id: &StoreProductId,
        title: &str,
        slot: ArtworkSlot,
    ) -> Result<LibraryArtworkPlan, String> {
        if self.game_artwork_gate(id)?.paused {
            return Ok(LibraryArtworkPlan::Skip);
        }
        let choice = self.artwork_choice(id, slot)?;
        if choice.as_ref().is_some_and(|choice| !choice.automatic) {
            return Ok(LibraryArtworkPlan::Skip);
        }
        let fingerprint = super::preferences_fingerprint(settings, slot)?;
        if let Some(record) = self.thumbnail_record(id, slot) {
            if record.revision == LOOKUP_REVISION
                && recent(record.observed)
                && record.unavailable_preferences.as_ref() == Some(&fingerprint)
            {
                return Ok(LibraryArtworkPlan::Skip);
            }
            if record.preferences == fingerprint {
                match record.digest {
                    Some(digest)
                        if state::read_file(&self.thumbnail_path(id, slot), MAX_THUMBNAIL)
                            .is_ok_and(|bytes| state::hash(&bytes) == digest) =>
                    {
                        return Ok(LibraryArtworkPlan::Skip);
                    }
                    None if record.revision == LOOKUP_REVISION && recent(record.observed) => {
                        return Ok(LibraryArtworkPlan::Skip);
                    }
                    _ => {}
                }
            }
        }
        if let Some(choice) = choice
            && self.choice_uses_preferences(id, slot, &fingerprint)?
            && choice.bytes().is_ok()
        {
            return Ok(LibraryArtworkPlan::Skip);
        }
        self.library_artwork_lookup(id, title, false)
    }

    pub(crate) fn library_artwork_refresh_plan(
        &self,
        _settings: &Settings,
        id: &StoreProductId,
        title: &str,
        slot: ArtworkSlot,
    ) -> Result<LibraryArtworkPlan, String> {
        if self.game_artwork_gate(id)?.paused
            || self
                .artwork_choice(id, slot)?
                .is_some_and(|choice| !choice.automatic)
        {
            return Ok(LibraryArtworkPlan::Skip);
        }
        self.library_artwork_lookup(id, title, true)
    }

    fn library_artwork_lookup(
        &self,
        id: &StoreProductId,
        title: &str,
        forced: bool,
    ) -> Result<LibraryArtworkPlan, String> {
        if let Some(game) = self.manual_artwork_match(id)? {
            return Ok(LibraryArtworkPlan::Lookup(LibraryArtworkLookup::Game(game)));
        }
        if let Some(saved) = self.saved_artwork_match(id, title) {
            if let Some(game) = saved.game {
                return Ok(LibraryArtworkPlan::Lookup(LibraryArtworkLookup::Game(game)));
            }
            if !forced && saved.revision == LOOKUP_REVISION {
                // A cached title miss also backs off other library slots.
                return Ok(LibraryArtworkPlan::Skip);
            }
        }
        Ok(LibraryArtworkPlan::Lookup(store_lookup(id).map_or(
            LibraryArtworkLookup::Title,
            LibraryArtworkLookup::Platform,
        )))
    }

    pub(crate) fn lookup_library_artwork(
        &self,
        settings: &Settings,
        slot: ArtworkSlot,
        requests: &[LibraryArtworkRequest],
    ) -> Result<Vec<LibraryArtworkOutcome>, String> {
        let key = active_key(settings)?;
        self.lookup_library_artwork_with(&platform::Network, &key, settings, slot, requests)
    }

    fn lookup_library_artwork_with(
        &self,
        transport: &impl super::Transport,
        key: &str,
        settings: &Settings,
        slot: ArtworkSlot,
        requests: &[LibraryArtworkRequest],
    ) -> Result<Vec<LibraryArtworkOutcome>, String> {
        let Some(first) = requests.first() else {
            return Ok(Vec::new());
        };
        if first.lookup.group() == LibraryArtworkGroup::Title {
            if requests.len() != 1 {
                return Err("SteamGridDB title lookup expects one game.".into());
            }
            let game = matching::match_title(transport, key, &first.id, &first.title)?;
            self.save_artwork_match(&first.id, &first.title, game, true)?;
            return Ok(vec![game.map_or(LibraryArtworkOutcome::Finished, |game| {
                LibraryArtworkOutcome::Retry(LibraryArtworkLookup::Game(game))
            })]);
        }
        let keys = requests
            .iter()
            .map(|request| request.lookup.key())
            .collect::<Option<Vec<_>>>()
            .ok_or("SteamGridDB lookup group contains a title.")?;
        let outcomes = lookup_batch(transport, key, &keys, slot, &settings.artwork_preferences)?;
        if requests.len() != outcomes.len() {
            return Err("SteamGridDB returned an incomplete artwork batch.".into());
        }
        Ok(requests
            .iter()
            .zip(outcomes)
            .map(|(request, outcome)| match outcome {
                LookupOutcome::Found(assets) if !assets.is_empty() => {
                    LibraryArtworkOutcome::Download(LibraryArtworkDownload(assets))
                }
                LookupOutcome::Unmapped
                    if matches!(request.lookup, LibraryArtworkLookup::Platform(_)) =>
                {
                    LibraryArtworkOutcome::Retry(LibraryArtworkLookup::Title)
                }
                LookupOutcome::Found(_) | LookupOutcome::Unmapped => {
                    match self.save_library_thumbnail(&request.id, slot, settings, None, None, None)
                    {
                        Ok(_) => LibraryArtworkOutcome::Finished,
                        Err(error) => LibraryArtworkOutcome::Failed(error),
                    }
                }
                LookupOutcome::Failed(error) => LibraryArtworkOutcome::Failed(error),
                LookupOutcome::UnsupportedBatch => LibraryArtworkOutcome::RetrySingle,
            })
            .collect())
    }

    pub(crate) fn download_library_artwork(
        &self,
        settings: &Settings,
        id: &StoreProductId,
        slot: ArtworkSlot,
        download: &LibraryArtworkDownload,
    ) -> Result<Option<Vec<u8>>, String> {
        if let Some(choice) = self.artwork_choice(id, slot)?
            && !choice.automatic
        {
            return choice.bytes().map(Some);
        }
        let gate = self.game_artwork_gate(id)?;
        if gate.paused {
            return Ok(None);
        }
        let Some((asset, bytes)) =
            first_available_artwork(&platform::Network, download.0.iter().cloned(), true)?
        else {
            return Ok(None);
        };
        let candidate = Candidate {
            id: asset.id,
            game: (asset.game_id != 0).then_some(asset.game_id),
            image: asset.image.to_string(),
        };
        self.save_library_thumbnail(
            id,
            slot,
            settings,
            Some(candidate),
            Some(&bytes),
            Some(gate),
        )
    }

    pub(crate) fn refresh_library_artwork(
        &self,
        settings: &Settings,
        id: &StoreProductId,
        slot: ArtworkSlot,
        download: &LibraryArtworkDownload,
    ) -> Result<Option<Vec<u8>>, String> {
        let path = self.choice_path(id, slot);
        let Some(current) = self.read_choice(&path)? else {
            return self.download_library_artwork(settings, id, slot, download);
        };
        let gate = self.game_artwork_gate(id)?;
        if gate.paused || current.automatic_preferences.is_none() {
            return Ok(None);
        }
        let Some((asset, bytes)) =
            first_available_artwork(&platform::Network, download.0.iter().cloned(), false)?
        else {
            return Ok(None);
        };
        {
            let _lock = self.wait_for_artwork_writer("cache.lock")?;
            if self.game_artwork_gate(id)? != gate
                || self.read_choice(&path)?.as_ref() != Some(&current)
            {
                return Ok(None);
            }
            let (mut choice, _) = self.cache(&bytes, Some((asset.game_id, asset.id)), false)?;
            choice.automatic_preferences = Some(super::preferences_fingerprint(settings, slot)?);
            choice.automatic_content = Some(ContentPolicy::from_settings(settings));
            state::write_json(&path, &choice)
                .map_err(|error| format!("Save refreshed artwork: {error}"))?;
        }
        let candidate = Candidate {
            id: asset.id,
            game: (asset.game_id != 0).then_some(asset.game_id),
            image: asset.image.to_string(),
        };
        self.save_library_thumbnail(
            id,
            slot,
            settings,
            Some(candidate),
            Some(&bytes),
            Some(gate),
        )
    }

    fn save_library_thumbnail(
        &self,
        id: &StoreProductId,
        slot: ArtworkSlot,
        settings: &Settings,
        candidate: Option<Candidate>,
        bytes: Option<&[u8]>,
        expected: Option<super::game_cache::ArtworkGate>,
    ) -> Result<Option<Vec<u8>>, String> {
        let encoded = bytes
            .map(|bytes| encode_thumbnail(slot, bytes))
            .transpose()?;
        let _lock = self.wait_for_artwork_writer("library-cache.lock")?;
        let gate = self.game_artwork_gate(id)?;
        if gate.paused || expected.is_some_and(|expected| expected != gate) {
            return Ok(None);
        }
        let preferences = super::preferences_fingerprint(settings, slot)?;
        let record_path = self.library_art_path(id, &format!("{}.json", slot_name(slot)));
        if encoded.is_none()
            && let Some(mut record) = self.thumbnail_record(id, slot)
            && record.digest.is_some()
        {
            record.observed = now();
            record.revision = LOOKUP_REVISION;
            record.unavailable_preferences = Some(preferences);
            state::write_json(&record_path, &record)
                .map_err(|error| format!("Save thumbnail index: {error}"))?;
            return Ok(None);
        }
        let digest = if let Some(encoded) = &encoded {
            state::write_file(&self.thumbnail_path(id, slot), encoded)
                .map_err(|error| format!("Save library thumbnail: {error}"))?;
            Some(state::hash(encoded))
        } else {
            None
        };
        let record = Thumbnail {
            preferences,
            observed: now(),
            candidate,
            digest,
            revision: LOOKUP_REVISION,
            content: Some(ContentPolicy::from_settings(settings)),
            unavailable_preferences: None,
        };
        state::write_json(&record_path, &record)
            .map_err(|error| format!("Save thumbnail index: {error}"))?;
        Ok(encoded)
    }

    #[cfg(all(windows, feature = "desktop"))]
    pub(crate) fn refresh_game_artwork(
        &self,
        settings: &Settings,
        id: &StoreProductId,
        title: &str,
    ) -> Result<(Vec<super::ArtworkSelection>, usize), String> {
        if settings.offline_artwork {
            return Err("Online artwork is disabled.".into());
        }
        let key = active_key(settings)?;
        self.refresh_game_artwork_with(&platform::Network, &key, settings, id, title)
    }

    #[cfg(all(windows, feature = "desktop"))]
    fn refresh_game_artwork_with(
        &self,
        transport: &impl super::Transport,
        key: &str,
        settings: &Settings,
        id: &StoreProductId,
        title: &str,
    ) -> Result<(Vec<super::ArtworkSelection>, usize), String> {
        let gate = {
            let _library = self.wait_for_artwork_writer("library-cache.lock")?;
            let _choices = self.wait_for_artwork_writer("cache.lock")?;
            self.set_game_artwork_pause(id, false)?;
            self.game_artwork_gate(id)?
        };
        let manual = self.manual_artwork_match(id)?;
        let game = match manual {
            Some(game) => Some(game),
            None => {
                let fresh = match_game(transport, key, id, title)?;
                if let Some(game) = fresh {
                    self.save_artwork_match(id, title, Some(game), false)?;
                }
                fresh
            }
        };
        let game = game.ok_or("No SteamGridDB match was found. Existing artwork was kept.")?;
        let mut updated = Vec::new();
        let mut unavailable = 0;
        for slot in super::SLOTS {
            let path = self.choice_path(id, slot);
            let Ok(current) = self.read_choice(&path) else {
                unavailable += 1;
                continue;
            };
            if current
                .as_ref()
                .is_some_and(|choice| choice.automatic_preferences.is_none())
            {
                continue;
            }
            let refresh = || {
                let assets = super::provider::candidates(
                    transport,
                    key,
                    game,
                    slot,
                    &settings.artwork_preferences,
                )?;
                let Some((asset, bytes)) = first_available_artwork(transport, assets, false)?
                else {
                    return Ok::<_, String>(None);
                };
                let _library = self.wait_for_artwork_writer("library-cache.lock")?;
                let _choices = self.wait_for_artwork_writer("cache.lock")?;
                if self.game_artwork_gate(id)? != gate
                    || self.read_choice(&path)? != current
                    || self.manual_artwork_match(id)? != manual
                {
                    return Ok(None);
                }
                let (mut choice, _) = self.cache(&bytes, Some((asset.game_id, asset.id)), false)?;
                choice.automatic_preferences =
                    Some(super::preferences_fingerprint(settings, slot)?);
                choice.automatic_content = Some(ContentPolicy::from_settings(settings));
                state::write_json(&path, &choice)
                    .map_err(|error| format!("Save refreshed artwork: {error}"))?;
                Ok(Some(self.artwork_selection(choice, slot)))
            };
            match refresh() {
                Ok(Some(choice)) => updated.push(choice),
                Ok(None) | Err(_) => unavailable += 1,
            }
        }
        Ok((updated, unavailable))
    }

    pub(crate) fn resolve_artwork_match(
        &self,
        key: &str,
        id: &StoreProductId,
        title: &str,
    ) -> Result<Option<u32>, String> {
        if let Some(game) = self.manual_artwork_match(id)? {
            return Ok(Some(game));
        }
        if let Some(saved) = self.saved_artwork_match(id, title)
            && (saved.game.is_some() || (!saved.library_only && saved.revision == LOOKUP_REVISION))
        {
            return Ok(saved.game);
        }
        let game = match_game(&platform::Network, key, id, title)?;
        self.save_artwork_match(id, title, game, false)?;
        Ok(game)
    }

    fn manual_artwork_match(&self, id: &StoreProductId) -> Result<Option<u32>, String> {
        if let Some(game) = self.explicit_artwork_match(id)? {
            return Ok(Some(game.id));
        }
        Ok(self
            .artwork_status(id)?
            .into_iter()
            .filter(|art| !art.automatic)
            .find_map(|art| art.game_id))
    }

    pub(crate) fn explicit_artwork_match(
        &self,
        id: &StoreProductId,
    ) -> Result<Option<super::ArtworkMatch>, String> {
        state::read_json(&self.library_art_path(id, "manual-match.json"))
            .map_err(|error| format!("Read artwork match: {error}"))
    }

    #[cfg(any(feature = "desktop", feature = "web-preview", test))]
    pub(crate) fn remember_manual_artwork_match(
        &self,
        id: &StoreProductId,
        game: &super::ArtworkMatch,
    ) -> Result<(), String> {
        if game.id == 0 || !super::provider::display_text(&game.name, 200) {
            return Err("This SteamGridDB match is invalid.".into());
        }
        let _lock = self.wait_for_artwork_writer("cache.lock")?;
        state::write_json(&self.library_art_path(id, "manual-match.json"), game)
            .map_err(|error| format!("Save artwork match: {error}"))?;
        self.resume_game_artwork(id)
    }

    #[cfg(any(feature = "desktop", feature = "web-preview", test))]
    pub(crate) fn resolved_artwork_match(
        &self,
        settings: &Settings,
        id: &StoreProductId,
        title: &str,
    ) -> Result<Option<super::ArtworkMatch>, String> {
        if let Some(game) = self.explicit_artwork_match(id)? {
            return Ok(Some(game));
        }
        let key = active_key(settings)?;
        let game = self.resolve_artwork_match(&key, id, title)?;
        Ok(game.map(|id| super::ArtworkMatch {
            id,
            name: title.to_owned(),
            year: None,
        }))
    }

    fn saved_artwork_match(&self, id: &StoreProductId, title: &str) -> Option<Match> {
        let path = self.library_art_path(id, "match.json");
        state::read_json::<Match>(&path)
            .ok()
            .flatten()
            .filter(|saved| recent(saved.observed) && saved.title == matching::exact_title(title))
    }

    fn save_artwork_match(
        &self,
        id: &StoreProductId,
        title: &str,
        game: Option<u32>,
        library_only: bool,
    ) -> Result<(), String> {
        let _lock = self.wait_for_artwork_writer("library-cache.lock")?;
        if library_only
            && game.is_none()
            && self.saved_artwork_match(id, title).is_some_and(|saved| {
                saved.game.is_some() || (!saved.library_only && saved.revision == LOOKUP_REVISION)
            })
        {
            return Ok(());
        }
        state::write_json(
            &self.library_art_path(id, "match.json"),
            &Match {
                game,
                title: matching::exact_title(title),
                observed: now(),
                revision: LOOKUP_REVISION,
                library_only,
            },
        )
        .map_err(|error| format!("Save SteamGridDB match: {error}"))
    }
}

fn encode_thumbnail(slot: ArtworkSlot, data: &[u8]) -> Result<Vec<u8>, String> {
    let mut reader = ImageReader::new(Cursor::new(data))
        .with_guessed_format()
        .map_err(|_| "Invalid thumbnail format.")?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode().map_err(|_| "Invalid thumbnail image.")?;
    let (width, height) = if slot == ArtworkSlot::Icon {
        (64, 64)
    } else {
        (256, 384)
    };
    let mut output = Cursor::new(Vec::new());
    let image = if image.width() > width || image.height() > height {
        image.thumbnail(width, height)
    } else {
        image
    };
    image
        .write_to(&mut output, ImageFormat::Png)
        .map_err(|_| "Could not encode library thumbnail.")?;
    let bytes = output.into_inner();
    if bytes.len() > MAX_THUMBNAIL {
        return Err("Library thumbnail is too large.".into());
    }
    Ok(bytes)
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn recent(observed: u64) -> bool {
    now()
        .checked_sub(observed)
        .is_some_and(|age| age < MATCH_RECHECK_SECONDS)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::artwork::{Request, Response, Transport};

    #[test]
    fn explicit_game_match_persists_independently_of_any_artwork_choice() {
        let root = tempfile::tempdir().unwrap();
        let workspace = Workspace {
            root: root.path().to_owned(),
        };
        let product = StoreProductId::new("epic", "namespace:item:Example").unwrap();
        let game = super::super::ArtworkMatch {
            id: 351,
            name: "Example".into(),
            year: Some(2015),
        };
        workspace
            .remember_manual_artwork_match(&product, &game)
            .unwrap();
        assert!(workspace.artwork_status(&product).unwrap().is_empty());
        let match_after = workspace
            .resolved_artwork_match(&Settings::default(), &product, "Different display title")
            .unwrap()
            .unwrap();
        assert_eq!((match_after.id, match_after.year), (351, Some(2015)));
        assert!(matches!(
            workspace
                .library_artwork_plan(
                    &Settings::default(),
                    &product,
                    "Example",
                    ArtworkSlot::Portrait
                )
                .unwrap(),
            LibraryArtworkPlan::Lookup(LibraryArtworkLookup::Game(351))
        ));
    }

    #[test]
    fn library_lookup_plan_uses_artifact_before_title_search() {
        let root = tempfile::tempdir().unwrap();
        let workspace = Workspace {
            root: root.path().to_owned(),
        };
        let settings = Settings::default();
        let id = StoreProductId::new("epic", "namespace:item:FakeArtifact").unwrap();
        let slot = ArtworkSlot::Portrait;
        assert!(matches!(
            workspace.library_artwork_plan(&settings, &id, "Example?", slot).unwrap(),
            LibraryArtworkPlan::Lookup(LibraryArtworkLookup::Platform(LookupKey::Platform {
                platform: "egs", id,
            })) if id == "FakeArtifact"
        ));
        workspace
            .save_library_thumbnail(&id, slot, &settings, None, Some(&png([12, 25, 45])), None)
            .unwrap();
        assert!(matches!(
            workspace
                .library_artwork_plan(&settings, &id, "Example?", slot)
                .unwrap(),
            LibraryArtworkPlan::Skip
        ));
    }

    #[test]
    fn library_routes_unmapped_platform_art_to_title_fallback_and_caches_match() {
        let root = tempfile::tempdir().unwrap();
        let workspace = Workspace {
            root: root.path().to_owned(),
        };
        let settings = Settings::default();
        let id = StoreProductId::new("epic", "namespace:item:FakeArtifact").unwrap();
        let title = "Example?";
        let slot = ArtworkSlot::Portrait;
        let LibraryArtworkPlan::Lookup(lookup) = workspace
            .library_artwork_plan(&settings, &id, title, slot)
            .unwrap()
        else {
            panic!("expected a library lookup");
        };
        let mut request = LibraryArtworkRequest {
            id: id.clone(),
            title: title.into(),
            lookup,
        };
        let fixture = ColdLookup {
            calls: std::cell::Cell::new(0),
        };
        let lookup = |request: &LibraryArtworkRequest| {
            workspace
                .lookup_library_artwork_with(
                    &fixture,
                    "fixture-key",
                    &settings,
                    slot,
                    std::slice::from_ref(request),
                )
                .unwrap()
        };
        assert!(matches!(
            &lookup(&request)[..],
            [LibraryArtworkOutcome::Retry(LibraryArtworkLookup::Title)]
        ));
        request.lookup = LibraryArtworkLookup::Title;
        assert!(matches!(
            &lookup(&request)[..],
            [LibraryArtworkOutcome::Retry(LibraryArtworkLookup::Game(42))]
        ));
        assert!(matches!(
            workspace
                .library_artwork_plan(&settings, &id, title, ArtworkSlot::Icon)
                .unwrap(),
            LibraryArtworkPlan::Lookup(LibraryArtworkLookup::Game(42))
        ));
        assert_eq!(fixture.calls.get(), 3);
    }

    struct ColdLookup {
        calls: std::cell::Cell<usize>,
    }

    impl Transport for ColdLookup {
        fn get(&self, request: Request<'_>) -> Result<Response, String> {
            let call = self.calls.get();
            self.calls.set(call + 1);
            assert_eq!(request.key, Some("fixture-key"));
            let (status, body) = match call {
                0 => {
                    assert!(request.path.starts_with("/api/v2/grids/egs/FakeArtifact?"));
                    (404, "")
                }
                1 => {
                    assert_eq!(request.path, "/api/v2/search/autocomplete/Example%3F");
                    (404, "")
                }
                2 => {
                    assert_eq!(request.path, "/api/v2/search/autocomplete/example");
                    (
                        200,
                        r#"{"success":true,"data":[{"id":42,"name":"Example™"}]}"#,
                    )
                }
                _ => panic!("unexpected request {}", request.path),
            };
            Ok(Response {
                status,
                content_type: Some("application/json".into()),
                retry_after: None,
                body: body.as_bytes().to_vec(),
            })
        }
    }

    #[test]
    fn lookup_revision_retries_old_misses_and_keeps_saved_artwork() {
        let root = tempfile::tempdir().unwrap();
        let workspace = Workspace {
            root: root.path().to_owned(),
        };
        let settings = Settings::default();
        let id = StoreProductId::new("xbox", "ABCD12345678").unwrap();
        let title = "Minecraft Preview for Windows";
        let slot = ArtworkSlot::Portrait;
        let path = workspace.library_art_path(&id, "match.json");
        let mut saved = Match {
            game: None,
            title: matching::exact_title(title),
            observed: now(),
            revision: LOOKUP_REVISION - 1,
            library_only: false,
        };
        state::write_json(&path, &saved).unwrap();
        workspace
            .save_library_thumbnail(&id, slot, &settings, None, None, None)
            .unwrap();
        let mut thumbnail = workspace.thumbnail_record(&id, slot).unwrap();
        thumbnail.revision = LOOKUP_REVISION - 1;
        let thumbnail_path = workspace.library_art_path(&id, "portrait.json");
        state::write_json(&thumbnail_path, &thumbnail).unwrap();

        let plan = || {
            workspace
                .library_artwork_plan(&settings, &id, title, slot)
                .unwrap()
        };
        assert!(matches!(
            plan(),
            LibraryArtworkPlan::Lookup(LibraryArtworkLookup::Title)
        ));

        saved.game = Some(42);
        state::write_json(&path, &saved).unwrap();
        assert!(matches!(
            plan(),
            LibraryArtworkPlan::Lookup(LibraryArtworkLookup::Game(42))
        ));
        assert_eq!(
            workspace.resolve_artwork_match("fixture-key", &id, title),
            Ok(Some(42))
        );

        workspace
            .remember_manual_artwork_match(
                &id,
                &super::super::ArtworkMatch {
                    id: 51,
                    name: "Chosen game".into(),
                    year: None,
                },
            )
            .unwrap();
        assert!(matches!(
            plan(),
            LibraryArtworkPlan::Lookup(LibraryArtworkLookup::Game(51))
        ));
        assert_eq!(
            workspace.resolve_artwork_match("fixture-key", &id, title),
            Ok(Some(51))
        );

        workspace
            .save_library_thumbnail(&id, slot, &settings, None, Some(&png([12, 25, 45])), None)
            .unwrap();
        let mut thumbnail = workspace.thumbnail_record(&id, slot).unwrap();
        thumbnail.revision = LOOKUP_REVISION - 1;
        state::write_json(&thumbnail_path, &thumbnail).unwrap();
        assert!(matches!(plan(), LibraryArtworkPlan::Skip));
    }

    #[test]
    fn cached_thumbnail_survives_reopen_and_yields_to_manual_art() {
        let dir = tempfile::tempdir().unwrap();
        let id = StoreProductId::new("epic", "namespace:item:FakeArtifact").unwrap();
        let slot = ArtworkSlot::Portrait;
        let settings = Settings::default();
        let original = png([12, 25, 45]);

        let workspace = Workspace {
            root: dir.path().to_owned(),
        };
        workspace
            .save_library_thumbnail(&id, slot, &settings, None, Some(&original), None)
            .unwrap();
        let workspace = Workspace {
            root: dir.path().to_owned(),
        };
        let cached = workspace
            .cached_library_preview(&settings, &id, slot)
            .unwrap();
        assert!(cached.1);
        assert_eq!(
            image::load_from_memory(&cached.0)
                .unwrap()
                .to_rgb8()
                .get_pixel(0, 0)
                .0,
            [12, 25, 45]
        );

        let manual = png([220, 25, 45]);
        let image_path = dir.path().join("manual.png");
        state::write_file(&image_path, &manual).unwrap();
        workspace.import_artwork(&id, slot, &image_path).unwrap();
        assert_eq!(
            workspace.cached_library_preview(&settings, &id, slot),
            Some((manual, true))
        );
    }

    fn png(color: [u8; 3]) -> Vec<u8> {
        let mut bytes = Cursor::new(Vec::new());
        image::RgbImage::from_pixel(3, 4, image::Rgb(color))
            .write_to(&mut bytes, ImageFormat::Png)
            .unwrap();
        bytes.into_inner()
    }

    #[test]
    fn style_refresh_keeps_previous_preview_but_stricter_content_hides_it() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace {
            root: dir.path().to_owned(),
        };
        let id = StoreProductId::new("epic", "namespace:item:Artifact").unwrap();
        let slot = ArtworkSlot::Portrait;
        let mut settings = Settings::default();
        settings.artwork_preferences.adult = true;
        workspace
            .save_library_thumbnail(&id, slot, &settings, None, Some(&png([12, 25, 45])), None)
            .unwrap();
        let mut legacy = workspace.thumbnail_record(&id, slot).unwrap();
        legacy.content = None;
        let record_path = workspace.library_art_path(&id, "portrait.json");
        state::write_json(&record_path, &legacy).unwrap();
        workspace
            .remember_artwork_content_policy(&settings)
            .unwrap();
        settings.artwork_preferences.slot_mut(slot).style = "alternate".into();
        workspace
            .save_library_thumbnail(&id, slot, &settings, None, None, None)
            .unwrap();
        assert!(matches!(
            workspace.cached_library_preview(&settings, &id, slot),
            Some((_, false))
        ));
        assert!(matches!(
            workspace
                .library_artwork_plan(&settings, &id, "Example", slot)
                .unwrap(),
            LibraryArtworkPlan::Skip
        ));
        assert!(matches!(
            workspace
                .library_artwork_refresh_plan(&settings, &id, "Example", slot)
                .unwrap(),
            LibraryArtworkPlan::Lookup(_)
        ));
        settings.artwork_preferences.adult = false;
        assert!(
            workspace
                .cached_library_preview(&settings, &id, slot)
                .is_none()
        );
    }

    struct Fixtures {
        artifact_match: bool,
        title_results: &'static str,
    }

    impl Transport for Fixtures {
        fn get(&self, request: Request<'_>) -> Result<Response, String> {
            assert_eq!(request.key, Some("fixture-key"));
            let (status, body) = match request.path.as_str() {
                "/api/v2/games/egs/FakeArtifact" if self.artifact_match => (
                    200,
                    r#"{"success":true,"data":{"id":42,"name":"Mapped edition"}}"#.to_owned(),
                ),
                "/api/v2/games/egs/FakeArtifact" => (404, String::new()),
                "/api/v2/search/autocomplete/Example%20Remastered" => {
                    assert!(!self.artifact_match, "artifact lookup should win");
                    (
                        200,
                        format!(r#"{{"success":true,"data":{}}}"#, self.title_results),
                    )
                }
                path if path.starts_with("/api/v2/search/autocomplete/")
                    && !self.artifact_match =>
                {
                    (404, String::new())
                }
                _ => panic!("unexpected artwork request {}", request.path),
            };
            Ok(Response {
                status,
                body: body.into_bytes(),
                retry_after: None,
                content_type: Some("application/json".into()),
            })
        }
    }

    #[cfg(all(windows, feature = "desktop"))]
    #[test]
    fn game_refresh_rechecks_the_match_and_preserves_choices_when_no_art_is_available() {
        struct NoArt;
        impl Transport for NoArt {
            fn get(&self, request: Request<'_>) -> Result<Response, String> {
                assert_eq!(request.key, Some("fixture-key"));
                let body = if request.path == "/api/v2/games/egs/FakeArtifact" {
                    r#"{"success":true,"data":{"id":42,"name":"Fresh match"}}"#
                } else {
                    assert!(request.path.contains("/game/42?"), "{}", request.path);
                    assert!(!request.path.starts_with("/api/v2/heroes/"), "manual pin");
                    r#"{"success":true,"data":[]}"#
                };
                Ok(Response {
                    status: 200,
                    content_type: Some("application/json".into()),
                    retry_after: None,
                    body: body.as_bytes().to_vec(),
                })
            }
        }
        let root = tempfile::tempdir().unwrap();
        let workspace = Workspace {
            root: root.path().to_owned(),
        };
        let id = StoreProductId::new("epic", "namespace:item:FakeArtifact").unwrap();
        let settings = Settings::default();
        let original = png([12, 25, 45]);
        workspace
            .save_artwork(&id, ArtworkSlot::Hero, &original, None)
            .unwrap();
        workspace
            .save_artwork(&id, ArtworkSlot::Portrait, &original, None)
            .unwrap();
        let path = workspace.choice_path(&id, ArtworkSlot::Portrait);
        let mut choice = workspace.read_choice(&path).unwrap().unwrap();
        choice.automatic_preferences =
            Some(super::super::preferences_fingerprint(&settings, ArtworkSlot::Portrait).unwrap());
        state::write_json(&path, &choice).unwrap();
        workspace
            .save_artwork_match(&id, "Example", Some(7), false)
            .unwrap();

        let (updated, unavailable) = workspace
            .refresh_game_artwork_with(&NoArt, "fixture-key", &settings, &id, "Example")
            .unwrap();
        assert!(updated.is_empty());
        assert_eq!(unavailable, 4);
        assert!(workspace.read_choice(&path).unwrap() == Some(choice));
        assert!(
            !workspace
                .artwork_choice(&id, ArtworkSlot::Hero)
                .unwrap()
                .unwrap()
                .automatic
        );
    }

    #[test]
    fn artwork_matching_prefers_epic_id_and_only_uses_unique_exact_editions() {
        let id = StoreProductId::new("epic", "namespace:item:FakeArtifact").unwrap();
        let fixtures = Fixtures {
            artifact_match: true,
            title_results: "[]",
        };
        assert_eq!(
            match_game(&fixtures, "fixture-key", &id, "Example Remastered"),
            Ok(Some(42))
        );

        for (title_results, expected) in [
            (
                r#"[{"id":1,"name":"Example"},{"id":2,"name":"EXAMPLE  REMASTERED"}]"#,
                Some(2),
            ),
            (
                r#"[{"id":1,"name":"Example"},{"id":2,"name":"Example Remastered Deluxe"}]"#,
                None,
            ),
            (
                r#"[{"id":1,"name":"Example Remastered"},{"id":2,"name":"Example Remastered"}]"#,
                None,
            ),
        ] {
            let fixtures = Fixtures {
                artifact_match: false,
                title_results,
            };
            assert_eq!(
                match_game(&fixtures, "fixture-key", &id, "Example Remastered"),
                Ok(expected)
            );
        }
    }

    #[test]
    fn artwork_matching_tries_both_numeral_styles_and_keeps_edition_words() {
        use std::cell::RefCell;

        struct SearchFixture {
            steps: RefCell<Vec<String>>,
            conflicting_id: bool,
        }
        impl Transport for SearchFixture {
            fn get(&self, request: Request<'_>) -> Result<Response, String> {
                self.steps.borrow_mut().push(request.path.clone());
                let data = match request.path.as_str() {
                    "/api/v2/search/autocomplete/atelier%202%20and%20friends%20goty" => {
                        r#"[{"id":60,"name":"Atelier II & Friends: GOTY Edition"},
                            {"id":61,"name":"Atelier II & Friends: Deluxe Edition"},
                            {"id":62,"name":"Atelier III & Friends: GOTY Edition"}]"#
                    }
                    "/api/v2/search/autocomplete/atelier%20ii%20and%20friends%20goty"
                        if self.conflicting_id =>
                    {
                        r#"[{"id":90,"name":"Atelier II and Friends: Game of the Year Edition"}]"#
                    }
                    "/api/v2/search/autocomplete/atelier%20ii%20and%20friends%20goty" => {
                        r#"[{"id":60,"name":"Atelier II & Friends: GOTY Edition"}]"#
                    }
                    _ => "[]",
                };
                let status = if request.path.contains("/games/egs/") {
                    404
                } else {
                    200
                };
                Ok(Response {
                    status,
                    body: format!(r#"{{"success":true,"data":{data}}}"#).into_bytes(),
                    retry_after: None,
                    content_type: Some("application/json".into()),
                })
            }
        }

        let id = StoreProductId::new("epic", "namespace:item:FakeArtifact").unwrap();
        for title in [
            "Atéliér™ Ⅱ & Friends – Game of the Year Edition",
            "Atéliér® 2 and Friends: Game of the Year Edition",
        ] {
            let fixture = SearchFixture {
                steps: RefCell::new(Vec::new()),
                conflicting_id: false,
            };
            assert_eq!(
                match_game(&fixture, "fixture-key", &id, title),
                Ok(Some(60)),
                "{title}"
            );
            assert!(fixture.steps.borrow().len() <= 5, "{title}");
        }
        let ambiguous = SearchFixture {
            steps: RefCell::new(Vec::new()),
            conflicting_id: true,
        };
        assert_eq!(
            match_game(
                &ambiguous,
                "fixture-key",
                &id,
                "Atéliér™ Ⅱ & Friends – Game of the Year Edition"
            ),
            Ok(None)
        );
    }
}
