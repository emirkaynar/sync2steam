use std::{
    collections::BTreeSet,
    fs, io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use rusqlite::{Connection, OpenFlags};
use serde::Deserialize;

use super::{Cache, GogId, MAX_ENTRIES, safe_path, valid_title};

const MAX_DATABASE: u64 = 256 * 1024 * 1024;

// Join ownership to the account's library row. Purchase dates also include linked games,
// and an owned release can be an invisible component of a different product.
const LIBRARY: &str = "
    SELECT DISTINCT l.releaseKey, (SELECT p.value FROM GamePieces p
        JOIN GamePieceTypes t ON t.id = p.gamePieceTypeId
        WHERE p.releaseKey = l.releaseKey AND t.type IN ('originalTitle', 'title')
        AND (p.userId IS NULL OR p.userId = l.userId)
        ORDER BY t.type, p.languageId, p.value LIMIT 1)
    FROM LibraryReleases l
    JOIN LicensedReleases license ON license.libraryId = l.id
    JOIN ReleaseProperties r ON r.releaseKey = l.releaseKey
    WHERE l.releaseKey GLOB 'gog_*' AND license.isOwned = 1
        AND r.isDlc = 0 AND r.isVisibleInLibrary = 1
        AND NOT EXISTS (SELECT 1 FROM UserReleaseProperties u
                        WHERE u.userId = l.userId AND u.releaseKey = l.releaseKey AND u.isHidden = 1)
    AND (?2 IS NULL OR l.releaseKey = ?2)
    LIMIT ?1";

#[derive(Deserialize)]
struct Title {
    title: String,
}

pub(super) fn read(
    root: &Path,
    target: Option<GogId>,
    requested: Option<&BTreeSet<GogId>>,
    deadline: Option<Instant>,
) -> io::Result<Cache> {
    let path = ["storage", "Storage"]
        .into_iter()
        .map(|folder| root.join(folder).join("galaxy-2.0.db"))
        .find(|path| {
            safe_path(path)
                && fs::symlink_metadata(path).is_ok_and(|m| m.is_file() && m.len() <= MAX_DATABASE)
        })
        .ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, "No supported GOG Galaxy database")
        })?;
    query(&path, target, requested, deadline).map_err(io::Error::other)
}

fn query(
    path: &Path,
    target: Option<GogId>,
    requested: Option<&BTreeSet<GogId>>,
    deadline: Option<Instant>,
) -> rusqlite::Result<Cache> {
    let mut db = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    db.busy_timeout(deadline.map_or(Duration::from_millis(250), |stop| {
        stop.saturating_duration_since(Instant::now())
            .min(Duration::from_millis(40))
    }))?;
    if let Some(deadline) = deadline {
        db.progress_handler(1000, Some(move || Instant::now() >= deadline))?;
    }
    db.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA query_only=ON;")?;
    let tx = db.transaction()?;
    let mut cache = Cache::default();
    let mut installed = tx.prepare(
        "SELECT CAST(productId AS TEXT), installationPath FROM InstalledBaseProducts
         WHERE ?2 IS NULL OR productId = ?2 LIMIT ?1",
    )?;
    let limit = MAX_ENTRIES as i64 + 1;
    for (index, row) in installed
        .query_map((limit, target.map(|id| id.0.to_string())), |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?
        .enumerate()
    {
        if index >= MAX_ENTRIES {
            return Err(rusqlite::Error::InvalidQuery);
        }
        let (id, path) = row?;
        if let Some(id) =
            GogId::numeric(&id).filter(|id| requested.is_none_or(|ids| ids.contains(id)))
        {
            cache.installs.insert((id, PathBuf::from(path)));
        }
    }
    let accounts: u32 = tx.query_row(
        "SELECT COUNT(DISTINCT userId) FROM LibraryReleases",
        [],
        |row| row.get(0),
    )?;
    if accounts > 1 {
        return Ok(cache);
    }
    let mut library = tx.prepare(LIBRARY)?;
    let mut complete = true;
    for (index, row) in library
        .query_map((limit, target.map(|id| format!("gog_{}", id.0))), |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
        })?
        .enumerate()
    {
        if index >= MAX_ENTRIES {
            return Err(rusqlite::Error::InvalidQuery);
        }
        let (key, title) = row?;
        let id = key.strip_prefix("gog_").and_then(GogId::numeric);
        if requested.is_some_and(|ids| id.is_none_or(|id| !ids.contains(&id))) {
            continue;
        }
        let title = title
            .as_deref()
            .and_then(|value| serde_json::from_str::<Title>(value).ok())
            .and_then(|title| valid_title(title.title));
        match (id, title) {
            (Some(id), Some(title)) => {
                cache.library.insert(id, title);
            }
            _ => complete = false,
        }
    }
    cache.complete = complete;
    Ok(cache)
}
