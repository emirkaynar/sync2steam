use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use chrono::{DateTime, SecondsFormat, Utc};
use rusqlite::Connection;
use serde_json::{Value, json};
use sync2steam_core::{AccessEvidence, InstallationState, ProductEvidence, StoreProductId};

use super::{Installs, cache, config, merge, valid_product_id};

const OWNED: &str = "9N0000000001";
const HISTORY: &str = "9N0000000002";
const SUBSCRIPTION: &str = "9N0000000003";
const EXPIRED: &str = "9N0000000004";
const DLC: &str = "9N0000000005";
const TRIAL: &str = "9N0000000006";
const SHARED: &str = "9N0000000007";
const PASS_GRANT: &str = "9N0000000008";
const PARENT_GRANT: &str = "9N0000000009";
const STALE_PARENT_GRANT: &str = "9N0000000010";
const MISSING_PARENT_GRANT: &str = "9N0000000011";
const CHAINED_GRANT: &str = "9N0000000012";

fn summary(id: &str, kind: &str) -> Value {
    json!({
        "data": {
            "StoreId": id, "title": format!("Fixture {id}"), "productKind": kind,
            "availablePlatforms": ["PC"],
            "alternateIds": [{"idType":"PACKAGEFAMILYNAME","id":"Synthetic.Game_123456789abcd"}]
        }
    })
}

fn date(ms: u64) -> String {
    DateTime::<Utc>::from_timestamp_millis(ms as i64)
        .unwrap()
        .to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn entitlement(id: &str, checked: u64, expiry: u64) -> Value {
    json!({
        "lastFetchedMS": checked,
        "data": {
            "productId": id, "status": "Active", "isSatisfiedByPass": false,
            "isTrial": false, "sharingSource": "NONE", "endDateUtc": date(expiry),
            "lifeCycle": {"timeToExpire": expiry}
        }
    })
}

#[test]
fn cache_separates_fresh_and_historical_access_from_the_catalog() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("AsyncCache.db");
    let db = Connection::open(&file).unwrap();
    db.execute_batch("CREATE TABLE AsyncCache(scope, scopeVersion, key, value);")
        .unwrap();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let future = now + 86_400_000;
    let fresh = now - 30_000;
    let mut history = entitlement(HISTORY, fresh, future);
    history["data"]["lifeCycle"]["timeToExpire"] = json!(now - 1000);
    let mut trial = entitlement(TRIAL, fresh, future);
    trial["data"]["isTrial"] = json!(true);
    let mut shared = entitlement(SHARED, fresh, future);
    shared["data"]["sharingSource"] = json!("SHARED");
    let mut pass = entitlement(PASS_GRANT, fresh, future);
    pass["data"]["isSatisfiedByPass"] = json!(true);
    let mut parent = entitlement(PARENT_GRANT, fresh, future);
    parent["data"]["satisfiedByProductId"] = json!(OWNED);
    let mut stale_parent = entitlement(STALE_PARENT_GRANT, fresh, future);
    stale_parent["data"]["satisfiedByProductId"] = json!(HISTORY);
    let mut missing_parent = entitlement(MISSING_PARENT_GRANT, fresh, future);
    missing_parent["data"]["satisfiedByProductId"] = json!("9N9999999999");
    let mut chained = entitlement(CHAINED_GRANT, fresh, future);
    chained["data"]["satisfiedByProductId"] = json!(PARENT_GRANT);
    let send = |scope, item, row: Value| {
        db.execute(
            "INSERT INTO AsyncCache VALUES (?1, 1, ?2, ?3)",
            (scope, item, row.to_string()),
        )
        .unwrap();
    };
    for id in [
        OWNED,
        HISTORY,
        SUBSCRIPTION,
        EXPIRED,
        DLC,
        TRIAL,
        SHARED,
        PASS_GRANT,
        PARENT_GRANT,
        STALE_PARENT_GRANT,
        MISSING_PARENT_GRANT,
        CHAINED_GRANT,
    ] {
        send(
            "product_summary",
            id,
            summary(id, if id == DLC { "ADDON" } else { "GAME" }),
        );
    }
    send(
        "entitlement_data",
        "",
        json!({
            OWNED: entitlement(OWNED, fresh, future),
            HISTORY: history,
            EXPIRED: entitlement(EXPIRED, fresh, now - 1000),
            TRIAL: trial,
            SHARED: shared,
            PASS_GRANT: pass,
            PARENT_GRANT: parent,
            STALE_PARENT_GRANT: stale_parent,
            MISSING_PARENT_GRANT: missing_parent,
            CHAINED_GRANT: chained
        }),
    );
    let catalog = json!({"subscriptions":{"GPPC":{"included":true,"exitDate":future,"isEAPlayFirstTrial":false}}});
    send(
        "game_subscriptions_info",
        "",
        json!({
            "products":{"data":{OWNED: catalog, SUBSCRIPTION: catalog, DLC: catalog}}
        }),
    );
    let result = merge(
        cache::read(&file, None, Instant::now() + Duration::from_secs(5)).unwrap(),
        &Installs {
            complete: true,
            ..Default::default()
        },
    );
    let expected = [
        (
            OWNED,
            AccessEvidence::CachedOwnership,
            ProductEvidence::LauncherCache,
        ),
        (
            HISTORY,
            AccessEvidence::Unknown,
            ProductEvidence::XboxHistory,
        ),
        (
            SUBSCRIPTION,
            AccessEvidence::Unknown,
            ProductEvidence::GamePassCatalog,
        ),
        (
            PARENT_GRANT,
            AccessEvidence::CachedOwnership,
            ProductEvidence::LauncherCache,
        ),
        (
            STALE_PARENT_GRANT,
            AccessEvidence::Unknown,
            ProductEvidence::XboxHistory,
        ),
    ];
    assert_eq!(result.products.len(), expected.len());
    for (row, (id, access, evidence)) in result.products.iter().zip(expected) {
        assert_eq!(row.id, StoreProductId::new("xbox", id).unwrap());
        assert_eq!(
            (row.access, row.evidence, row.installation),
            (access, evidence, InstallationState::NotInstalled)
        );
    }
    assert_eq!(
        result.game_pass.into_iter().collect::<Vec<_>>(),
        [StoreProductId::new("xbox", SUBSCRIPTION).unwrap()]
    );
}

#[test]
fn root_and_config_reject_unsafe_or_unbounded_inputs() {
    let marker = |relative: &str| {
        let mut bytes = b"RGBX\x01\0\0\0".to_vec();
        bytes.extend(
            relative
                .encode_utf16()
                .chain([0])
                .flat_map(u16::to_le_bytes),
        );
        bytes
    };
    assert_eq!(
        config::gaming_roots(&marker(r"\XboxGames")).unwrap()[0].to_str(),
        Some("XboxGames")
    );
    for path in [
        r"\..\Games",
        r"C:\Games",
        r"\\host\share",
        "Games.",
        "Games/Other",
    ] {
        assert!(config::gaming_roots(&marker(path)).is_none(), "{path}");
    }

    let xml = format!(
        r#"<Game><Identity Name="Synthetic.Game" Publisher="CN=Synthetic"/><StoreId>{OWNED}</StoreId><ExecutableList><Executable Id="Game" Name="dont-run.exe"/></ExecutableList></Game>"#
    );
    let parsed = config::config(xml.as_bytes()).unwrap();
    assert_eq!(
        (&*parsed.store_id, &*parsed.name, &*parsed.publisher),
        (OWNED, "synthetic.game", "CN=Synthetic")
    );
    assert_eq!(parsed.app_ids, ["game"]);
    assert!(config::config(xml.replace("Id=\"Game\"", "Id=\"../Game\"").as_bytes()).is_none());
    assert!(!valid_product_id("9N00000?0001"));
}

#[cfg(windows)]
#[test]
#[ignore = "requires explicit authorization to inspect the current Windows user Xbox cache and packages"]
fn xbox_authorized_local_probe() {
    let snapshot = super::scan();
    let installed = snapshot
        .products
        .iter()
        .filter(|row| row.installation == InstallationState::Installed)
        .count();
    assert!(snapshot.products.len() <= super::MAX_ENTRIES);
    println!(
        "Xbox rows: {}, installed: {installed}, Game Pass catalog: {}, warnings: {}",
        snapshot.products.len(),
        snapshot.game_pass.len(),
        snapshot.warnings.len()
    );
    if let Ok(id) = std::env::var("SYNC2STEAM_XBOX_PROBE_PRODUCT") {
        assert!(valid_product_id(&id));
        let id = StoreProductId::new("xbox", &id).unwrap();
        match super::resolve(&id) {
            Ok(super::XboxAction::Activate(_)) => println!("Resolved packaged activation."),
            Ok(super::XboxAction::Store(_)) => println!("Resolved Microsoft Store handoff."),
            Err(error) => println!("Xbox action unavailable. {error}"),
        }
    }
}

#[test]
fn launch_requires_an_unambiguous_registration_or_verified_absence() {
    let id = StoreProductId::new("xbox", OWNED).unwrap();
    let decide = |install: Installs| {
        let mut cache = cache::Cache::default();
        cache.games.insert(
            OWNED.to_owned(),
            cache::Game {
                title: "Synthetic Xbox game".into(),
                families: ["synthetic.game_123456789abcd".to_owned()].into(),
            },
        );
        cache.owned.insert(OWNED.to_owned());
        let snapshot = merge(cache, &install);
        super::resolve_evidence(&id, OWNED, snapshot, install)
    };
    let from_apps = |apps: &[&str]| Installs {
        complete: true,
        launches: [(
            OWNED.to_owned(),
            apps.iter().map(|id| (*id).to_owned()).collect(),
        )]
        .into(),
        ..Default::default()
    };
    assert!(decide(Installs::default()).is_err());
    assert_eq!(
        decide(Installs {
            complete: true,
            ..Default::default()
        }),
        Ok(super::XboxAction::Store(OWNED.into())),
    );
    let launch = "Synthetic.Game_123456789abcd!Game";
    assert_eq!(
        decide(from_apps(&[launch])),
        Ok(super::XboxAction::Activate(launch.into()))
    );
    assert!(decide(from_apps(&[launch, "Synthetic.Game_123456789abcd!Editor"])).is_err());
}

#[test]
fn reads_existing_sqlite_wal_without_changing_cache_bytes() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("Cache #1");
    std::fs::create_dir(&dir).unwrap();
    let file = dir.join("AsyncCache.db");
    let db = Connection::open(&file).unwrap();
    db.execute_batch(
        "PRAGMA journal_mode=WAL; CREATE TABLE AsyncCache(scope, scopeVersion, key, value);",
    )
    .unwrap();
    db.execute(
        "INSERT INTO AsyncCache VALUES ('product_summary', 1, ?1, ?2)",
        (OWNED, summary(OWNED, "GAME").to_string()),
    )
    .unwrap();
    let wal = dir.join("AsyncCache.db-wal");
    let before = (std::fs::read(&file).unwrap(), std::fs::read(&wal).unwrap());
    let result = cache::read(&file, None, Instant::now() + Duration::from_secs(5)).unwrap();
    assert!(result.games.contains_key(OWNED));
    assert_eq!(
        before,
        (std::fs::read(&file).unwrap(), std::fs::read(&wal).unwrap())
    );
    drop(db);
    assert!(!wal.exists());
    let before = std::fs::read(&file).unwrap();
    let result = cache::read(&file, None, Instant::now() + Duration::from_secs(5)).unwrap();
    assert!(result.games.contains_key(OWNED));
    assert_eq!(before, std::fs::read(&file).unwrap());
    assert!(!wal.exists());
    assert!(!dir.join("AsyncCache.db-shm").exists());
}
