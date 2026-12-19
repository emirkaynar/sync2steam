use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;
use serde_json::Value;
use sync2steam_core::StoreProductId;
use sync2steam_steam::ArtworkSlot;

use super::{
    ArtworkCandidate, ArtworkPreferences, Transport,
    provider::{
        API_BAD_REQUEST, ImageDto, MatchDto, RESPONSE_TOO_LARGE, api_data, candidate_path,
        preferred_grid_dimensions, select_candidates,
    },
};

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) enum LookupKey {
    Game(u32),
    Platform { platform: &'static str, id: String },
}

impl LookupKey {
    pub(crate) fn same_group(&self, other: &Self) -> bool {
        self.route() == other.route()
    }

    pub(crate) fn route(&self) -> &'static str {
        match self {
            Self::Game(_) => "game",
            Self::Platform { platform, .. } => platform,
        }
    }

    fn segment(&self) -> Option<String> {
        match self {
            Self::Game(id) if *id != 0 => Some(id.to_string()),
            Self::Platform { platform, id }
                if *platform != "game" && valid_segment(platform) && valid_segment(id) =>
            {
                Some(id.clone())
            }
            _ => None,
        }
    }

    fn game_id(&self) -> Option<u32> {
        match *self {
            Self::Game(id) => Some(id),
            Self::Platform { .. } => None,
        }
    }
}

fn valid_segment(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && !matches!(value, "." | "..")
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

pub(crate) fn store_lookup(product: &StoreProductId) -> Option<LookupKey> {
    let lookup = sync2steam_stores::steamgriddb_lookup(product)?;
    let key = LookupKey::Platform {
        platform: lookup.platform,
        id: lookup.id,
    };
    key.segment()?;
    Some(key)
}

pub(super) fn platform_game(
    transport: &impl Transport,
    key: &str,
    lookup: &LookupKey,
) -> Result<Option<u32>, String> {
    let LookupKey::Platform { platform, .. } = lookup else {
        return Ok(lookup.game_id());
    };
    let Some(id) = lookup.segment() else {
        return Ok(None);
    };
    let found: Option<MatchDto> =
        api_data(transport, key, format!("/api/v2/games/{platform}/{id}"))?;
    Ok(found.map(|game| game.id).filter(|id| *id != 0))
}

#[derive(Clone, Debug)]
pub(super) enum LookupOutcome {
    Found(Vec<ArtworkCandidate>),
    Unmapped,
    Failed(String),
    UnsupportedBatch,
}

pub(super) fn lookup_batch(
    transport: &impl Transport,
    key: &str,
    ids: &[LookupKey],
    slot: ArtworkSlot,
    preferences: &ArtworkPreferences,
) -> Result<Vec<LookupOutcome>, String> {
    let Some(first) = ids.first() else {
        return Ok(Vec::new());
    };
    if !ids.iter().all(|id| first.same_group(id)) {
        return Err("SteamGridDB artwork requests must share a platform.".into());
    }
    let lookup = |ids, dimensions| {
        lookup_dimensions(
            transport,
            key,
            first.route(),
            ids,
            slot,
            preferences,
            dimensions,
        )
    };
    let Some(dimensions) = preferred_grid_dimensions(slot) else {
        return lookup(ids, None);
    };
    let mut results = lookup(ids, Some(dimensions))?;
    let empty: Vec<_> = results
        .iter()
        .enumerate()
        .filter_map(|(i, result)| match result {
            LookupOutcome::Found(assets) if assets.is_empty() => Some(i),
            _ => None,
        })
        .collect();
    if !empty.is_empty() {
        let missing: Vec<_> = empty.iter().map(|&i| ids[i].clone()).collect();
        let relaxed = lookup(&missing, None)
            .unwrap_or_else(|error| vec![LookupOutcome::Failed(error); missing.len()]);
        for (i, result) in empty.into_iter().zip(relaxed) {
            // The first pass identified a game, even if it had no suitable cover.
            if !matches!(result, LookupOutcome::Unmapped) {
                results[i] = result;
            }
        }
    }
    Ok(results)
}

fn lookup_dimensions(
    transport: &impl Transport,
    key: &str,
    platform: &str,
    ids: &[LookupKey],
    slot: ArtworkSlot,
    preferences: &ArtworkPreferences,
    dimensions: Option<&str>,
) -> Result<Vec<LookupOutcome>, String> {
    let segments: Vec<_> = ids
        .iter()
        .map(|id| id.segment().ok_or("Invalid SteamGridDB lookup ID."))
        .collect::<Result<_, _>>()?;
    let mut seen = BTreeSet::new();
    let unique: Vec<_> = segments
        .iter()
        .filter(|segment| seen.insert(*segment))
        .cloned()
        .collect();
    let mut path = candidate_path(platform, &unique.join(","), slot, preferences);
    if let Some(dimensions) = dimensions {
        path.push_str("&dimensions=");
        path.push_str(dimensions);
    }
    let selection = preferences.slot(slot);
    if unique.len() == 1 {
        let rows: Option<Vec<ImageDto>> = api_data(transport, key, path)?;
        let result = rows.map_or(LookupOutcome::Unmapped, |rows| {
            LookupOutcome::Found(select_candidates(
                rows,
                ids[0].game_id().unwrap_or(0),
                slot,
                selection,
            ))
        });
        return Ok(vec![result; ids.len()]);
    }
    let unassociated = || vec![LookupOutcome::UnsupportedBatch; ids.len()];
    let payload: Value = match api_data(transport, key, path) {
        Ok(Some(payload)) => payload,
        Ok(None) => return Ok(unassociated()),
        Err(error) if matches!(error.as_str(), API_BAD_REQUEST | RESPONSE_TOO_LARGE) => {
            return Ok(unassociated());
        }
        Err(error) => return Err(error),
    };
    let Some(mut items) = associate_batch(payload, &unique) else {
        return Ok(unassociated());
    };
    let mut outcomes = BTreeMap::new();
    for (id, segment) in ids.iter().zip(&segments) {
        if let Some(item) = items.remove(segment) {
            let outcome = item.outcome(id.game_id(), slot, selection);
            outcomes.insert(segment, outcome);
        }
    }
    Ok(segments
        .iter()
        .map(|segment| {
            outcomes
                .get(segment)
                .cloned()
                .unwrap_or(LookupOutcome::UnsupportedBatch)
        })
        .collect())
}

#[derive(Deserialize)]
struct BatchItem {
    requested_id: Option<String>,
    success: bool,
    status: Option<u16>,
    data: Option<Vec<ImageDto>>,
}

impl BatchItem {
    fn outcome(
        self,
        game_id: Option<u32>,
        slot: ArtworkSlot,
        preferences: &super::SlotPreferences,
    ) -> LookupOutcome {
        if self.success
            && self.status.is_none_or(|status| status == 200)
            && let Some(rows) = self.data
        {
            return LookupOutcome::Found(select_candidates(
                rows,
                game_id.unwrap_or(0),
                slot,
                preferences,
            ));
        }
        match self.status {
            Some(404) if !self.success => LookupOutcome::Unmapped,
            Some(429) => LookupOutcome::Failed(
                "SteamGridDB is rate limited. Wait before trying again.".into(),
            ),
            _ => {
                LookupOutcome::Failed("SteamGridDB could not complete the artwork request.".into())
            }
        }
    }
}

fn associate_batch(payload: Value, ids: &[String]) -> Option<BTreeMap<String, BatchItem>> {
    let matched: BTreeMap<String, BatchItem> = if payload.is_array() {
        // Known SteamGridDB fixtures are positional and have no requested key.
        // Only an explicit key permits associating an item to a request.
        let responses = serde_json::from_value::<Vec<BatchItem>>(payload).ok()?;
        let mut matched = BTreeMap::new();
        for row in responses {
            if matched.insert(row.requested_id.clone()?, row).is_some() {
                return None;
            }
        }
        matched
    } else {
        serde_json::from_value(payload).ok()?
    };
    (!matched.is_empty()
        && matched.iter().all(|(id, row)| {
            ids.contains(id)
                && row
                    .requested_id
                    .as_ref()
                    .is_none_or(|requested| requested == id)
        }))
    .then_some(matched)
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, collections::VecDeque};

    use serde_json::json;

    use super::*;
    use crate::artwork::{Request, Response};

    struct Fixture {
        responses: RefCell<VecDeque<Option<Value>>>,
        paths: RefCell<Vec<String>>,
    }

    impl Fixture {
        fn new(responses: impl IntoIterator<Item = Option<Value>>) -> Self {
            Self {
                responses: RefCell::new(responses.into_iter().collect()),
                paths: RefCell::default(),
            }
        }
    }

    impl Transport for Fixture {
        fn get(&self, request: Request<'_>) -> Result<Response, String> {
            self.paths.borrow_mut().push(request.path);
            assert_eq!(request.key, Some("fixture-key"));
            let response = self.responses.borrow_mut().pop_front().unwrap();
            Ok(Response {
                status: if response.is_some() { 200 } else { 404 },
                content_type: Some("application/json".into()),
                retry_after: None,
                body: serde_json::to_vec(&json!({"success":true,"data":response})).unwrap(),
            })
        }
    }

    fn art(id: u32) -> Value {
        json!({
            "id": id,
            "width": 600,
            "height": 900,
            "url": "https://cdn2.steamgriddb.com/grid/fixture.png"
        })
    }

    #[test]
    fn platform_keys_are_connector_defined_and_grouped_by_route() {
        let product = StoreProductId::new("epic", "namespace:item:Artifact").unwrap();
        assert_eq!(
            store_lookup(&product),
            Some(LookupKey::Platform {
                platform: "egs",
                id: "Artifact".into(),
            }),
        );
        let steam = LookupKey::Platform {
            platform: "steam",
            id: "42".into(),
        };
        assert!(!steam.same_group(&store_lookup(&product).unwrap()));
        assert!(!steam.same_group(&LookupKey::Game(42)));
        let transport = Fixture::new([]);
        assert!(
            lookup_batch(
                &transport,
                "fixture-key",
                &[steam, LookupKey::Game(42)],
                ArtworkSlot::Icon,
                &ArtworkPreferences::default(),
            )
            .is_err()
        );
        assert!(transport.paths.borrow().is_empty());
    }

    #[test]
    fn associates_explicit_keys_in_reordered_partial_batch() {
        let ids = [LookupKey::Game(19), LookupKey::Game(8), LookupKey::Game(19)];
        let transport = Fixture::new([Some(json!([
            {"requested_id":"8","success":false,"status":404},
            {"requested_id":"19","success":true,"status":200,"data":[art(6)]},
        ]))]);
        let result = lookup_batch(
            &transport,
            "fixture-key",
            &ids,
            ArtworkSlot::Portrait,
            &ArtworkPreferences::default(),
        )
        .unwrap();
        assert!(
            matches!(&result[0], LookupOutcome::Found(rows) if rows[0].id == 6 && rows[0].game_id == 19)
        );
        assert!(matches!(result[1], LookupOutcome::Unmapped));
        assert!(matches!(&result[2], LookupOutcome::Found(rows) if rows[0].id == 6));
        let paths = transport.paths.borrow();
        assert_eq!(paths.len(), 1);
        assert!(paths[0].starts_with("/api/v2/grids/game/19,8?"));
        assert!(paths[0].contains("&dimensions=600x900"));
    }

    #[test]
    fn anonymous_or_conflicting_batch_is_never_assigned_by_position() {
        let ids = [LookupKey::Game(19), LookupKey::Game(8)];
        for payload in [
            json!([
                {"success":true,"status":200,"data":[art(6)]},
                {"success":false,"status":404},
            ]),
            json!([
                {"requested_id":"19","success":true,"status":200,"data":[art(6)]},
                {"requested_id":"19","success":false,"status":404},
            ]),
            json!({
                "8":{"requested_id":"19","success":true,"status":200,"data":[art(6)]},
                "19":{"success":false,"status":404},
            }),
        ] {
            let transport = Fixture::new([Some(payload)]);
            let result = lookup_batch(
                &transport,
                "fixture-key",
                &ids,
                ArtworkSlot::Portrait,
                &ArtworkPreferences::default(),
            )
            .unwrap();
            assert!(
                result
                    .iter()
                    .all(|outcome| matches!(outcome, LookupOutcome::UnsupportedBatch))
            );
        }
    }

    #[test]
    fn omitted_response_retries_only_that_id() {
        let transport = Fixture::new([Some(json!([
            {"requested_id":"19","success":true,"data":[art(6)]},
        ]))]);
        let result = lookup_batch(
            &transport,
            "fixture-key",
            &[LookupKey::Game(8), LookupKey::Game(19)],
            ArtworkSlot::Portrait,
            &ArtworkPreferences::default(),
        )
        .unwrap();
        assert!(matches!(&result[..], [
            LookupOutcome::UnsupportedBatch,
            LookupOutcome::Found(rows),
        ] if rows[0].id == 6 && rows[0].game_id == 19));
        assert_eq!(transport.paths.borrow().len(), 1);
    }

    #[test]
    fn single_platform_asset_can_relax_only_dimensions_without_researching_title() {
        let transport = Fixture::new([Some(json!([])), Some(json!([art(5)]))]);
        let result = lookup_batch(
            &transport,
            "fixture-key",
            &[LookupKey::Platform {
                platform: "egs",
                id: "Artifact".into(),
            }],
            ArtworkSlot::Portrait,
            &ArtworkPreferences::default(),
        )
        .unwrap();
        assert!(
            matches!(&result[0], LookupOutcome::Found(rows) if rows[0].id == 5 && rows[0].game_id == 0)
        );
        let paths = transport.paths.borrow();
        assert_eq!(paths.len(), 2);
        assert!(
            paths
                .iter()
                .all(|path| path.starts_with("/api/v2/grids/egs/Artifact?"))
        );
        assert!(paths[0].contains("&dimensions="));
        assert!(!paths[1].contains("&dimensions="));
    }
}
