use std::{
    collections::{BTreeMap, BTreeSet},
    fmt, io,
    path::PathBuf,
};

use sync2steam_steam::{ArtworkSlot, SharedPlanState};

use sync2steam_core::StoreProductId;
use sync2steam_steam::{ApplyOutcome, ChangeRequest, ManagedProfile, Plan, PlannedChange};

use crate::{
    artwork::{self, portrait_installation::Evidence, slot_name},
    settings::Settings,
    workspace::Workspace,
};

const MAX_GAMES: usize = 32;
const MAX_INPUT_BYTES: usize = 128 * 1024 * 1024;

#[derive(Clone, Debug)]
pub(super) struct ArtworkGame {
    pub source_id: String,
    pub title: String,
    has_owned_portrait: bool,
}

#[derive(Clone, Eq, PartialEq)]
struct SelectionStamp {
    path: PathBuf,
    provider_id: Option<u32>,
    game_id: Option<u32>,
    automatic: bool,
    digest: String,
}

#[derive(Clone, Eq, PartialEq)]
enum SavedSlot {
    Missing,
    Fallback,
    Unavailable(String),
    Ready(SelectionStamp),
}

struct LoadedArtwork<'a> {
    game: &'a ArtworkGame,
    slots: Vec<SavedSlot>,
    request: Option<ChangeRequest>,
    bytes: usize,
}

pub(super) struct ArtworkContinuation {
    games: Vec<ArtworkGame>,
    saved_slots: Vec<Vec<SavedSlot>>,
    fingerprint: String,
    pub changes: Vec<PlannedChange>,
    pub files: Vec<String>,
    pub warnings: Vec<String>,
}

#[derive(Debug)]
pub(super) struct ArtworkContinuationError {
    pub committed: ApplyOutcome,
    pub completed_batches: usize,
    pub message: String,
    pub remaining: Vec<ArtworkGame>,
}

impl fmt::Display for ArtworkContinuationError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "Artwork publication stopped after {} continuation batches and {} committed file changes. {} Review the remaining {} games again.",
            self.completed_batches,
            self.committed.files_changed,
            self.message,
            self.remaining.len(),
        )?;
        for game in &self.remaining {
            write!(formatter, "\n{} ({})", game.title, game.source_id)?;
        }
        Ok(())
    }
}

impl Workspace {
    pub(super) fn preview_managed_artwork_batches(
        &self,
        planner: &ManagedProfile,
        settings: &Settings,
        first: &Plan,
        excluded: &BTreeSet<String>,
        selected: Option<&BTreeSet<String>>,
        evidence: Option<&Evidence>,
    ) -> Result<Vec<ArtworkContinuation>, String> {
        let games: Vec<_> = planner
            .verified_shortcut_bindings()
            .map_err(|error| format!("Managed shortcuts: {error}"))?
            .into_iter()
            .filter(|entry| !excluded.contains(&entry.source_id))
            .filter(|entry| selected.is_none_or(|ids| ids.contains(&entry.source_id)))
            .map(|entry| ArtworkGame {
                source_id: entry.source_id,
                title: entry.title,
                has_owned_portrait: entry.has_owned_portrait,
            })
            .collect();
        let shared_before = first.shared_state_before();
        let mut continuations = Vec::new();
        if games.is_empty() {
            let now = planner
                .preview(&[])
                .map_err(|error| format!("Recheck managed artwork scope: {error}"))?;
            if now.shared_state_before() != shared_before {
                return Err(shared_state_changed());
            }
            return Ok(continuations);
        }
        let mut review = |games: &[LoadedArtwork<'_>]| {
            let plan = preview_chunk(planner, settings, games).map_err(|error| {
                let message = if games.len() == 1 {
                    format!("Review artwork for {}: {error}", games[0].game.title)
                } else {
                    format!("Review managed artwork: {error}")
                };
                if is_batch_limit(&error) {
                    ReviewError::Capacity(message)
                } else {
                    ReviewError::Conflict(message)
                }
            })?;
            if plan.shared_state_before() != shared_before {
                return Err(ReviewError::Conflict(shared_state_changed()));
            }
            let mut warnings = saved_artwork_warnings(games);
            warnings.extend_from_slice(plan.warnings());
            continuations.push(ArtworkContinuation {
                games: games.iter().map(|loaded| loaded.game.clone()).collect(),
                saved_slots: games.iter().map(|loaded| loaded.slots.clone()).collect(),
                fingerprint: plan.artwork_fingerprint(),
                changes: plan.changes().to_vec(),
                files: plan.files(),
                warnings,
            });
            Ok(())
        };

        review_loaded_artwork(
            games
                .iter()
                .map(|game| self.load_managed_artwork(settings, game, evidence)),
            &mut review,
        )?;
        Ok(continuations)
    }

    pub(super) fn validate_artwork_batches(
        &self,
        planner: &ManagedProfile,
        settings: &Settings,
        first: &Plan,
        batches: &[ArtworkContinuation],
        evidence: Option<&Evidence>,
    ) -> Result<(), String> {
        if batches.is_empty() {
            return Ok(());
        }
        let shared_before = first.shared_state_before();
        for batch in batches {
            self.rebuild_artwork_batch(planner, settings, batch, &shared_before, evidence)?;
        }
        Ok(())
    }

    pub(super) fn apply_artwork_batches(
        &self,
        planner: &ManagedProfile,
        settings: &Settings,
        first: &Plan,
        batches: &[ArtworkContinuation],
        (outcome, evidence): (ApplyOutcome, Option<&Evidence>),
        mut revalidate: impl FnMut() -> Result<(), String>,
    ) -> Result<ApplyOutcome, ArtworkContinuationError> {
        let mut shared_before = first.shared_state_after();
        apply_in_order(batches, outcome, |batch| {
            revalidate()?;
            let mut plan =
                self.rebuild_artwork_batch(planner, settings, batch, &shared_before, evidence)?;
            plan.continue_backup_from(first);
            let applied = planner
                .apply_unified_with_check(&plan, &BTreeMap::new(), || {
                    revalidate().map_err(io::Error::other)?;
                    self.load_reviewed_artwork(settings, batch, evidence)
                        .map(|_| ())
                        .map_err(io::Error::other)
                })
                .map_err(|error| {
                    if planner.pending_recovery().is_ok_and(|pending| pending) {
                        format!("Apply Steam artwork: {error}. Review the interrupted Steam transaction before retrying.")
                    } else {
                        format!("Apply Steam artwork: {error}")
                    }
                })?;
            shared_before = plan.shared_state_after();
            Ok(applied)
        })
    }

    fn rebuild_artwork_batch(
        &self,
        planner: &ManagedProfile,
        settings: &Settings,
        batch: &ArtworkContinuation,
        shared_before: &SharedPlanState,
        evidence: Option<&Evidence>,
    ) -> Result<Plan, String> {
        let loaded = self.load_reviewed_artwork(settings, batch, evidence)?;
        let plan = preview_chunk(planner, settings, &loaded)
            .map_err(|error| format!("Recheck Steam artwork: {error}"))?;
        if &plan.shared_state_before() != shared_before {
            return Err(shared_state_changed());
        }
        if plan.artwork_fingerprint() != batch.fingerprint
            || plan.changes() != batch.changes
            || plan.files() != batch.files
        {
            return Err("Steam artwork changed after review. Review the artwork again.".into());
        }
        Ok(plan)
    }

    fn load_reviewed_artwork<'a>(
        &self,
        settings: &Settings,
        batch: &'a ArtworkContinuation,
        evidence: Option<&Evidence>,
    ) -> Result<Vec<LoadedArtwork<'a>>, String> {
        let mut loaded = Vec::with_capacity(batch.games.len());
        for (game, reviewed) in batch.games.iter().zip(&batch.saved_slots) {
            let current = self.load_managed_artwork(settings, game, evidence);
            if &current.slots != reviewed {
                return Err(format!(
                    "Saved artwork for {} changed after review. Review the artwork again.",
                    game.title
                ));
            }
            loaded.push(current);
        }
        Ok(loaded)
    }

    fn load_managed_artwork<'a>(
        &self,
        settings: &Settings,
        game: &'a ArtworkGame,
        evidence: Option<&Evidence>,
    ) -> LoadedArtwork<'a> {
        self.load_artwork_slots(settings, game, &artwork::SLOTS, evidence)
    }

    fn load_artwork_slots<'a>(
        &self,
        settings: &Settings,
        game: &'a ArtworkGame,
        slots: &[ArtworkSlot],
        evidence: Option<&Evidence>,
    ) -> LoadedArtwork<'a> {
        let mut loaded = LoadedArtwork {
            game,
            slots: Vec::new(),
            request: None,
            bytes: 0,
        };
        let Some(id) = game
            .source_id
            .split_once(':')
            .and_then(|(store, product)| StoreProductId::new(store, product))
        else {
            return loaded;
        };

        let mut assets = Vec::new();
        for &slot in slots {
            let selected = self
                .artwork_choice_for_preferences(settings, &id, slot)
                .and_then(|choice| {
                    choice
                        .map(|choice| {
                            let asset =
                                self.cue_asset(settings, &game.source_id, &choice, evidence)?;
                            let stamp = SelectionStamp {
                                path: choice.path,
                                provider_id: choice.provider_id,
                                game_id: choice.game_id,
                                automatic: choice.automatic,
                                digest: choice.digest,
                            };
                            Ok((asset, stamp))
                        })
                        .transpose()
                });
            loaded.slots.push(match selected {
                Ok(Some((asset, stamp))) => {
                    loaded.bytes += asset.size();
                    assets.push(asset);
                    SavedSlot::Ready(stamp)
                }
                Ok(None) if slot == ArtworkSlot::Portrait && !game.has_owned_portrait => {
                    match self.cue_fallback(settings, &game.source_id, evidence) {
                        Ok(asset) => {
                            loaded.bytes += asset.size();
                            assets.push(asset);
                            SavedSlot::Fallback
                        }
                        Err(error) => SavedSlot::Unavailable(error),
                    }
                }
                Ok(None) => SavedSlot::Missing,
                Err(error) => SavedSlot::Unavailable(error),
            });
        }
        loaded.request = Some(ChangeRequest::RefreshArtwork {
            source_id: game.source_id.clone(),
            artwork: assets,
        });
        loaded
    }
}

fn review_loaded_artwork<'a>(
    games: impl Iterator<Item = LoadedArtwork<'a>>,
    review: &mut impl FnMut(&[LoadedArtwork<'a>]) -> Result<(), ReviewError>,
) -> Result<(), String> {
    let mut pending = Vec::new();
    let mut bytes = 0;
    for loaded in games {
        if pending.len() == MAX_GAMES || bytes + loaded.bytes > MAX_INPUT_BYTES {
            review_in_order(&pending, review)?;
            pending.clear();
            bytes = 0;
        }
        bytes += loaded.bytes;
        pending.push(loaded);
    }
    review_in_order(&pending, review)
}

fn preview_chunk(
    planner: &ManagedProfile,
    settings: &Settings,
    games: &[LoadedArtwork<'_>],
) -> io::Result<Plan> {
    let requests: Vec<_> = games
        .iter()
        .filter_map(|loaded| loaded.request.clone())
        .collect();
    planner.preview_with_portraits(&requests, settings.grayscale_uninstalled_steam)
}

fn saved_artwork_warnings(games: &[LoadedArtwork<'_>]) -> Vec<String> {
    let mut warnings = Vec::new();
    let mut missing = 0;
    for loaded in games {
        if loaded.request.is_none() {
            warnings.push(format!(
                "Skipped {} because its game ID is unavailable.",
                loaded.game.title
            ));
        }
        for (slot, selection) in artwork::SLOTS.into_iter().zip(&loaded.slots) {
            match selection {
                SavedSlot::Missing => missing += 1,
                SavedSlot::Unavailable(error) => warnings.push(format!(
                    "{} {} artwork skipped: {error}",
                    loaded.game.title,
                    slot_name(slot)
                )),
                SavedSlot::Ready(_) | SavedSlot::Fallback => {}
            }
        }
    }
    if missing != 0 {
        warnings.push(format!(
            "{missing} artwork slots have no saved image. Existing artwork will be kept."
        ));
    }
    warnings
}

fn shared_state_changed() -> String {
    "The Steam shortcuts or ownership state changed during artwork publication. Review the remaining artwork again.".into()
}

fn apply_in_order(
    batches: &[ArtworkContinuation],
    mut committed: ApplyOutcome,
    mut apply: impl FnMut(&ArtworkContinuation) -> Result<ApplyOutcome, String>,
) -> Result<ApplyOutcome, ArtworkContinuationError> {
    for (index, batch) in batches.iter().enumerate() {
        match apply(batch) {
            Ok(applied) => committed.files_changed += applied.files_changed,
            Err(message) => {
                return Err(ArtworkContinuationError {
                    committed,
                    completed_batches: index,
                    message,
                    remaining: batches[index..]
                        .iter()
                        .flat_map(|batch| &batch.games)
                        .cloned()
                        .collect(),
                });
            }
        }
    }
    Ok(committed)
}

pub(crate) enum ReviewError {
    Capacity(String),
    Conflict(String),
}

impl From<String> for ReviewError {
    fn from(message: String) -> Self {
        Self::Conflict(message)
    }
}

pub(crate) fn review_in_order<T>(
    games: &[T],
    review: &mut impl FnMut(&[T]) -> Result<(), ReviewError>,
) -> Result<(), String> {
    if games.is_empty() {
        return Ok(());
    }
    match review(games) {
        Ok(()) => Ok(()),
        Err(ReviewError::Capacity(_)) if games.len() > 1 => {
            let (earlier, later) = games.split_at(games.len() / 2);
            review_in_order(earlier, review)?;
            review_in_order(later, review)
        }
        Err(ReviewError::Capacity(message) | ReviewError::Conflict(message)) => Err(message),
    }
}

pub(crate) fn is_batch_limit(error: &io::Error) -> bool {
    if error.kind() != io::ErrorKind::InvalidData {
        return false;
    }
    // These are the planner and journal limits that splitting artwork work can resolve.
    matches!(
        error.to_string().as_str(),
        "reviewed artwork batch exceeds its size limit"
            | "existing artwork exceeds the batch size limit"
            | "reviewed portrait batch exceeds the artwork size limit"
            | "transaction backup exceeds the batch limit"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capacity_split_keeps_every_game_in_review_order() {
        let mut reviewed = Vec::new();
        review_in_order(&[1, 2, 3, 4, 5, 6, 7], &mut |games| {
            if games.len() > 2 {
                return Err(ReviewError::Capacity("fixture limit".into()));
            }
            reviewed.extend_from_slice(games);
            Ok(())
        })
        .unwrap();
        assert_eq!(reviewed, [1, 2, 3, 4, 5, 6, 7]);
    }

    #[test]
    fn indivisible_game_above_capacity_stops_the_review() {
        let mut reviewed = Vec::new();
        let result = review_in_order(&[1, 2, 3], &mut |games| {
            if games.contains(&2) {
                return Err(ReviewError::Capacity(
                    "game 2 exceeds the fixture limit".into(),
                ));
            }
            reviewed.extend_from_slice(games);
            Ok(())
        });
        assert_eq!(result.unwrap_err(), "game 2 exceeds the fixture limit");
        assert_eq!(reviewed, [1]);
    }

    #[test]
    fn a_conflict_stops_the_review_without_splitting() {
        let result = review_in_order(&[1, 2, 3], &mut |games| {
            assert_eq!(games, [1, 2, 3]);
            Err(ReviewError::Conflict("profile changed".into()))
        });
        assert_eq!(result.unwrap_err(), "profile changed");
    }

    #[test]
    fn newly_saved_artwork_expires_the_reviewed_game() {
        use sync2steam_steam::ArtworkSlot;

        let directory = tempfile::tempdir().unwrap();
        let workspace = Workspace {
            root: directory.path().join("State"),
        };
        let settings = Settings::default();
        let id = StoreProductId::new("epic", "fixture:item:release").unwrap();
        let game = ArtworkGame {
            source_id: id.to_string(),
            title: "Fixture game".into(),
            has_owned_portrait: false,
        };
        let saved = workspace.load_managed_artwork(&settings, &game, None).slots;
        let batch = ArtworkContinuation {
            games: vec![game],
            saved_slots: vec![saved],
            fingerprint: String::new(),
            changes: Vec::new(),
            files: Vec::new(),
            warnings: Vec::new(),
        };
        assert!(
            workspace
                .load_reviewed_artwork(&settings, &batch, None)
                .is_ok()
        );

        let path = directory.path().join("cover.png");
        image::RgbaImage::from_pixel(1, 1, image::Rgba([100, 150, 200, 255]))
            .save(&path)
            .unwrap();
        workspace
            .import_artwork(&id, ArtworkSlot::Portrait, &path)
            .unwrap();
        let result = workspace.load_reviewed_artwork(&settings, &batch, None);
        assert!(matches!(result, Err(message) if message.contains("Fixture game")));
    }

    #[cfg(windows)]
    #[test]
    fn an_empty_continuation_scope_still_requires_the_reviewed_shortcuts() {
        use std::{fs, path::Path};

        let fixture_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/fixture-tmp");
        fs::create_dir_all(&fixture_root).unwrap();
        let fixture = tempfile::tempdir_in(fixture_root.canonicalize().unwrap()).unwrap();
        let steam_root = fixture.path().join("Synthetic Steam");
        let config = steam_root.join("userdata/41/config");
        fs::create_dir_all(&config).unwrap();
        fs::write(steam_root.join("steam.exe"), b"fixture only").unwrap();
        let workspace = Workspace {
            root: fixture.path().join("State"),
        };
        let settings = Settings {
            steam_root,
            ..Settings::default()
        };
        let planner = workspace.planner(&settings, 41).unwrap();
        let first = planner.preview(&[]).unwrap();
        let empty = workspace
            .preview_managed_artwork_batches(
                &planner,
                &settings,
                &first,
                &BTreeSet::new(),
                None,
                None,
            )
            .unwrap();
        assert!(empty.is_empty());

        fs::write(config.join("shortcuts.vdf"), b"\0shortcuts\0\x08\x08").unwrap();
        let result = workspace.preview_managed_artwork_batches(
            &planner,
            &settings,
            &first,
            &BTreeSet::new(),
            None,
            None,
        );
        assert!(matches!(result, Err(message) if message == shared_state_changed()));
    }

    #[test]
    fn an_interrupted_continuation_reports_all_remaining_games_in_order() {
        let batches = ["One", "Two", "Three"].map(|name| ArtworkContinuation {
            games: vec![ArtworkGame {
                source_id: format!("epic:fixture:item:{name}"),
                title: name.into(),
                has_owned_portrait: false,
            }],
            saved_slots: Vec::new(),
            fingerprint: String::new(),
            changes: Vec::new(),
            files: Vec::new(),
            warnings: Vec::new(),
        });
        let mut attempted = Vec::new();
        let error = apply_in_order(&batches, ApplyOutcome { files_changed: 3 }, |batch| {
            let title = batch.games[0].title.clone();
            attempted.push(title.clone());
            if title == "One" {
                Ok(ApplyOutcome { files_changed: 2 })
            } else {
                Err("Steam restarted.".into())
            }
        })
        .unwrap_err();
        assert_eq!(attempted, ["One", "Two"]);
        assert_eq!(error.committed.files_changed, 5);
        assert_eq!(error.completed_batches, 1);
        assert!(
            error
                .remaining
                .iter()
                .map(|game| game.source_id.as_str())
                .eq(["epic:fixture:item:Two", "epic:fixture:item:Three"])
        );
    }
}
