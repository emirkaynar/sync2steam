use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
    fs,
    io::{self, Read},
    path::Path,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use chrono::DateTime;
use rusqlite::{Connection, OpenFlags, types::ValueRef};
use serde::Deserialize;
use serde_json::Value;

use super::{MAX_ENTRIES, valid_family, valid_product_id, valid_title};

const MAX_DATABASE: u64 = 256 * 1024 * 1024;
const MAX_TOTAL: usize = 48 * 1024 * 1024;
const MAX_SUMMARY: usize = 256 * 1024;
const MAX_AGGREGATE: usize = 8 * 1024 * 1024;
const MAX_AGE_MS: u64 = 24 * 60 * 60 * 1000;
const KINDS: [&str; 3] = [
    "product_summary",
    "entitlement_data",
    "game_subscriptions_info",
];

#[derive(Default)]
pub(super) struct Cache {
    pub games: BTreeMap<String, Game>,
    pub owned: BTreeSet<String>,
    pub history: BTreeSet<String>,
    pub game_pass: BTreeSet<String>,
    pub partial: bool,
}

#[derive(Deserialize)]
struct Summary {
    data: SummaryData,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SummaryData {
    #[serde(rename = "StoreId")]
    store_id: String,
    title: String,
    product_kind: String,
    available_platforms: Vec<String>,
    alternate_ids: Vec<AlternateId>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AlternateId {
    id_type: String,
    id: String,
}

#[derive(Eq, PartialEq)]
pub(super) struct Game {
    pub title: String,
    pub families: BTreeSet<String>,
}

fn summary(bytes: &[u8]) -> Option<(String, Game)> {
    let Summary { data } = serde_json::from_slice(bytes).ok()?;
    if !valid_product_id(&data.store_id)
        || data.product_kind != "GAME"
        || !data
            .available_platforms
            .iter()
            .any(|platform| platform == "PC")
    {
        return None;
    }
    let title = valid_title(&data.title)?.to_owned();
    let families: BTreeSet<_> = data
        .alternate_ids
        .into_iter()
        .filter(|entry| entry.id_type == "PACKAGEFAMILYNAME" && valid_family(&entry.id))
        .map(|entry| entry.id.to_ascii_lowercase())
        .collect();
    (!families.is_empty()).then_some((data.store_id, Game { title, families }))
}

fn entitlement<'a>(id: &str, record: &'a Value, now: u64) -> Option<(bool, Option<&'a str>)> {
    let fetched = record.get("lastFetchedMS")?.as_u64()?;
    if fetched == 0 || fetched > now {
        return None;
    }
    let data = record.get("data")?;
    if data.get("productId")?.as_str()? != id
        || data.get("status")?.as_str()? != "Active"
        || data.get("isSatisfiedByPass")?.as_bool()?
        || data.get("isTrial")?.as_bool()?
        || data.get("sharingSource")?.as_str()? != "NONE"
    {
        return None;
    }
    let lifecycle_expiry = data.pointer("/lifeCycle/timeToExpire")?.as_u64()?;
    if date_ms(data.get("endDateUtc")?)? <= now {
        return None;
    }
    let parent = match data.get("satisfiedByProductId") {
        None | Some(Value::Null) => None,
        Some(value) => match value.as_str()? {
            parent if parent.is_empty() || parent == id => None,
            parent if valid_product_id(parent) => Some(parent),
            _ => return None,
        },
    };
    Some((
        lifecycle_expiry > now && now - fetched <= MAX_AGE_MS,
        parent,
    ))
}

fn access(id: &str, rows: &Value, now: u64) -> Option<bool> {
    let (fresh, parent) = entitlement(id, rows.get(id)?, now)?;
    let Some(parent) = parent else {
        return Some(fresh);
    };
    let (parent_fresh, ancestor) = entitlement(parent, rows.get(parent)?, now)?;
    ancestor.is_none().then_some(fresh && parent_fresh)
}

fn date_ms(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| {
        DateTime::parse_from_rfc3339(value.as_str()?)
            .ok()?
            .timestamp_millis()
            .try_into()
            .ok()
    })
}

fn pc_game_pass(record: &Value, now: u64) -> bool {
    let Some(pc) = record.pointer("/subscriptions/GPPC") else {
        return false;
    };
    pc.get("included").and_then(Value::as_bool) == Some(true)
        && pc
            .get("isEAPlayFirstTrial")
            .is_none_or(|trial| trial.as_bool() == Some(false))
        && pc
            .get("exitDate")
            .is_none_or(|date| date.is_null() || date_ms(date).is_some_and(|ms| ms > now))
}

pub(super) fn read(path: &Path, target: Option<&str>, deadline: Instant) -> io::Result<Cache> {
    for path in [
        path.to_owned(),
        path.with_file_name("AsyncCache.db-wal"),
        path.with_file_name("AsyncCache.db-shm"),
    ] {
        if !crate::epic::preview::safe_local_path(&path) {
            return Err(io::Error::other("Unsafe Xbox cache path"));
        }
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_file() && meta.len() <= MAX_DATABASE => (),
            Err(error)
                if error.kind() == io::ErrorKind::NotFound
                    && path.extension().is_some_and(|ext| ext != "db") => {}
            Err(error) => return Err(error),
            _ => {
                return Err(io::Error::other(
                    "Xbox cache size or file type is unsupported",
                ));
            }
        }
    }
    let mut header = [0; 20];
    fs::File::open(path)?.read_exact(&mut header)?;
    let wal = path.with_file_name("AsyncCache.db-wal");
    let shm = path.with_file_name("AsyncCache.db-shm");
    if header[18..] != [2, 2] {
        return query(path, target, deadline, false).map_err(io::Error::other);
    }
    if absent(&wal) && absent(&shm) {
        let before = fs::metadata(path)?;
        let cached = query(path, target, deadline, true).map_err(io::Error::other)?;
        let after = fs::metadata(path)?;
        if !absent(&wal)
            || !absent(&shm)
            || before.modified()? != after.modified()?
            || before.len() != after.len()
        {
            return Err(io::Error::other("Xbox cache changed during read"));
        }
        return Ok(cached);
    }
    // SQLite can create its WAL files even for a read-only main database. Require a
    // live WAL and shared-memory index when the database has pending WAL state.
    let _wal = (pin_sidecar(&wal)?, pin_sidecar(&shm)?);
    query(path, target, deadline, false).map_err(io::Error::other)
}

fn absent(path: &Path) -> bool {
    fs::symlink_metadata(path).is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
}

fn pin_sidecar(path: &Path) -> io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};
        options.share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE);
    }
    options
        .open(path)
        .map_err(|_| io::Error::other("Xbox cache WAL state is unavailable"))
}

fn read_only_uri(path: &Path, immutable: bool) -> Option<String> {
    let mut uri = "file:".to_owned();
    if cfg!(windows) {
        uri.push('/');
    }
    for byte in path.to_str()?.bytes() {
        match byte {
            b'\\' if cfg!(windows) => uri.push('/'),
            b'/' | b':' | b'.' | b'_' | b'-' | b'~' => uri.push(char::from(byte)),
            byte if byte.is_ascii_alphanumeric() => uri.push(char::from(byte)),
            other => write!(uri, "%{other:02X}").ok()?,
        }
    }
    uri.push_str("?mode=ro&readonly_shm=1");
    if immutable {
        uri.push_str("&immutable=1");
    }
    Some(uri)
}

fn query(
    path: &Path,
    target: Option<&str>,
    deadline: Instant,
    immutable: bool,
) -> rusqlite::Result<Cache> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    let uri =
        read_only_uri(path, immutable).ok_or(rusqlite::Error::InvalidPath(path.to_owned()))?;
    let mut db = Connection::open_with_flags(
        uri,
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_URI,
    )?;
    db.busy_timeout(Duration::from_millis(100))?;
    db.progress_handler(1000, Some(move || Instant::now() >= deadline))?;
    db.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA query_only=ON;")?;
    let is_table = db.query_row(
        "SELECT type = 'table' FROM sqlite_schema WHERE name = 'AsyncCache'",
        [],
        |row| row.get::<_, bool>(0),
    )?;
    if !is_table {
        return Err(rusqlite::Error::InvalidQuery);
    }
    let mut statement = db.prepare(
        "SELECT scope, CASE WHEN length(CAST(value AS BLOB)) <= ?1 THEN value END
         FROM AsyncCache
         WHERE scope IN ('product_summary', 'entitlement_data', 'game_subscriptions_info')
         LIMIT ?2",
    )?;
    let mut rows = statement.query((MAX_AGGREGATE as i64, MAX_ENTRIES as i64 + 1))?;
    let mut cache = Cache::default();
    let mut conflicts = BTreeSet::new();
    let mut aggregate = [None, None];
    let mut seen = [false, false];
    let mut total = 0;
    let mut scanned = 0;
    loop {
        let row = match rows.next() {
            Ok(Some(row)) => row,
            Ok(None) => break,
            Err(_) => {
                cache.partial = true;
                aggregate = [None, None];
                break;
            }
        };
        scanned += 1;
        if scanned > MAX_ENTRIES || Instant::now() >= deadline {
            cache.partial = true;
            aggregate = [None, None];
            break;
        }
        let scope = row.get_ref(0).ok().and_then(|value| value.as_str().ok());
        let Some(kind) = KINDS.iter().position(|kind| scope == Some(kind)) else {
            cache.partial = true;
            continue;
        };
        let bytes = match row.get_ref(1)? {
            ValueRef::Text(bytes) | ValueRef::Blob(bytes) => Some(bytes),
            _ => None,
        };
        total += bytes.map_or(0, <[u8]>::len);
        if total > MAX_TOTAL {
            cache.partial = true;
            aggregate = [None, None];
            break;
        }
        if kind == 0 {
            let Some(bytes) = bytes.filter(|value| value.len() <= MAX_SUMMARY) else {
                cache.partial = true;
                continue;
            };
            if let Some((id, game)) = summary(bytes) {
                match cache.games.entry(id) {
                    std::collections::btree_map::Entry::Occupied(old) if old.get() != &game => {
                        conflicts.insert(old.key().clone());
                    }
                    std::collections::btree_map::Entry::Vacant(entry) => {
                        entry.insert(game);
                    }
                    _ => (),
                }
            }
            continue;
        }
        let index = kind - 1;
        if seen[index] {
            aggregate[index] = None;
            cache.partial = true;
        } else {
            seen[index] = true;
            aggregate[index] = bytes.and_then(|data| serde_json::from_slice::<Value>(data).ok());
            cache.partial |= aggregate[index].is_none();
        }
    }
    cache.partial |= !conflicts.is_empty();
    cache.games.retain(|id, _| !conflicts.contains(id));
    let [entitlements, subscriptions] = aggregate;
    for id in cache
        .games
        .keys()
        .filter(|id| target.is_none_or(|wanted| *id == wanted))
    {
        match entitlements.as_ref().and_then(|rows| access(id, rows, now)) {
            Some(true) => {
                cache.owned.insert(id.clone());
            }
            Some(false) => {
                cache.history.insert(id.clone());
            }
            None => (),
        }
        if subscriptions
            .as_ref()
            .and_then(|value| value.pointer("/products/data"))
            .and_then(|entries| entries.get(id))
            .is_some_and(|record| pc_game_pass(record, now))
        {
            cache.game_pass.insert(id.clone());
        }
    }
    Ok(cache)
}
