//! Read-only Galaxy job and installation evidence for graceful shutdown.

use std::{
    collections::BTreeSet,
    fs,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use rusqlite::{Connection, OpenFlags, Transaction};
use windows_sys::{
    Win32::Storage::FileSystem::{
        GetFileVersionInfoSizeW, GetFileVersionInfoW, VS_FIXEDFILEINFO, VerQueryValueW,
    },
    core::w,
};

use super::{GogId, LocalLaunch, MAX_ENTRIES, installed_manifest, safe_path};

// Schema observed in the retail Windows 2.1.13.83 queue. Views or future,
// missing, or altered tables cannot prove the queue is empty.
const JOB_SCHEMA: &[(&str, &str)] = &[
    (
        "CloudSavesBackupDownloadJobs",
        "jobId,gameName,productId,language,downloadProgress",
    ),
    ("DBInfo", "version"),
    (
        "ExtrasDownloadJobs",
        "jobId,gameName,productId,dlcId,extrasId,downloadTitle,language,downloadSize,downloadProgress,parentGameReleaseKey",
    ),
    ("ExtrasDownloadJobs_Files", "jobId,fileId"),
    (
        "GameActivationJobs",
        "jobId,gameName,gameId,activationPatchFilename,argument,fileMD5,fileSize,message,releaseDate,downloadSize,downloadProgress",
    ),
    (
        "InstallProductJobs",
        "jobId,gameName,productId,languageCode,desktopShortcut,autoUpdateEnabled,selectedBranch,installationPrefix,downloadSize,downloadProgress,overallDownloadProgress",
    ),
    ("InstallProductJobs_DLCs", "jobId,dlc"),
    ("Jobs", "jobId,jobType,jobOrderIndex,operationPhase"),
    (
        "UpdateProductJobs",
        "jobId,gameName,productId,languageCode,selectedBranch,buildId,downloadSize,patchingSize,verificationSize,downloadProgress,patchingProgress,verificationProgress,overallDownloadProgress,isVerifying",
    ),
    ("UpdateProductJobs_DLCs", "jobId,dlc"),
];

pub fn supported_galaxy_shutdown(client: &Path) -> bool {
    product_version(client) == Some([2, 1, 13, 83])
}

fn product_version(path: &Path) -> Option<[u16; 4]> {
    if !safe_path(path) {
        return None;
    }
    let path: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: the path is NUL-terminated. The version APIs access only the
    // caller's allocated buffer and return a pointer into it.
    unsafe {
        let size = GetFileVersionInfoSizeW(path.as_ptr(), std::ptr::null_mut());
        if size == 0 || size > 1024 * 1024 {
            return None;
        }
        let mut data = vec![0_u8; size as usize];
        if GetFileVersionInfoW(path.as_ptr(), 0, size, data.as_mut_ptr().cast()) == 0 {
            return None;
        }
        let mut info = std::ptr::null_mut();
        let mut len = 0;
        if VerQueryValueW(data.as_ptr().cast(), w!("\\"), &mut info, &mut len) == 0
            || len as usize != std::mem::size_of::<VS_FIXEDFILEINFO>()
            || info.is_null()
        {
            return None;
        }
        let info = info.cast::<VS_FIXEDFILEINFO>().read_unaligned();
        (info.dwSignature == 0xFEEF04BD).then_some([
            (info.dwProductVersionMS >> 16) as u16,
            info.dwProductVersionMS as u16,
            (info.dwProductVersionLS >> 16) as u16,
            info.dwProductVersionLS as u16,
        ])
    }
}

fn open_read_only(root: &Path, name: &str, max_bytes: u64) -> Option<Connection> {
    let path = root.join("storage").join(name);
    for file in [
        path.clone(),
        path.with_file_name(format!("{name}-wal")),
        path.with_file_name(format!("{name}-shm")),
        path.with_file_name(format!("{name}-journal")),
    ] {
        if !safe_path(&file) {
            return None;
        }
        match fs::symlink_metadata(&file) {
            Ok(metadata) if metadata.is_file() && metadata.len() <= max_bytes => {}
            Err(error) if file != path && error.kind() == std::io::ErrorKind::NotFound => {}
            _ => return None,
        }
    }
    let db = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()?;
    db.busy_timeout(Duration::from_millis(40)).ok()?;
    db.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA query_only=ON;")
        .ok()?;
    Some(db)
}

/// True only for a complete, readable retail job store with no pending work.
pub fn galaxy_jobs_idle(root: &Path) -> bool {
    open_read_only(root, "jobs.db", 16 * 1024 * 1024).and_then(|mut db| queue_idle(&mut db).ok())
        == Some(true)
}

fn queue_idle(db: &mut Connection) -> rusqlite::Result<bool> {
    let tx = db.transaction()?;
    if !recognizes_jobs(&tx)? {
        return Ok(false);
    }
    for &(table, _) in JOB_SCHEMA {
        if table != "DBInfo"
            && tx.query_row(
                &format!("SELECT EXISTS(SELECT 1 FROM main.\"{table}\")"),
                [],
                |row| row.get::<_, bool>(0),
            )?
        {
            return Ok(false);
        }
    }
    Ok(true)
}

fn recognizes_jobs(tx: &Transaction<'_>) -> rusqlite::Result<bool> {
    let mut tables = tx.prepare(
        "SELECT type, name FROM main.sqlite_schema
         WHERE type IN ('table','view') AND name NOT GLOB 'sqlite_*'
         ORDER BY name COLLATE BINARY LIMIT ?1",
    )?;
    let actual = tables.query_map([JOB_SCHEMA.len() as i64 + 1], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    for (row, &(table, expected)) in actual.zip(JOB_SCHEMA) {
        let (kind, name) = row?;
        if kind != "table" || name != table {
            return Ok(false);
        }
        let mut columns = tx.prepare("SELECT name FROM pragma_table_info(?1) ORDER BY cid")?;
        let actual = columns
            .query_map([table], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if !actual.iter().map(String::as_str).eq(expected.split(',')) {
            return Ok(false);
        }
    }
    let total: i64 = tx.query_row(
        "SELECT COUNT(*) FROM main.sqlite_schema
         WHERE type IN ('table','view') AND name NOT GLOB 'sqlite_*'",
        [],
        |row| row.get(0),
    )?;
    let version_count: u32 = tx.query_row(
        "SELECT COUNT(*) FROM (SELECT version FROM main.DBInfo LIMIT 2)",
        [],
        |row| row.get(0),
    )?;
    Ok(total == JOB_SCHEMA.len() as i64 && version_count == 1)
}

/// Pending install/update identities, or unknown if a job cannot be attributed.
pub(super) fn portrait_jobs(root: &Path, deadline: Instant) -> Option<BTreeSet<GogId>> {
    if Instant::now() >= deadline {
        return None;
    }
    let mut db = open_read_only(root, "jobs.db", 16 * 1024 * 1024)?;
    db.progress_handler(1000, Some(move || Instant::now() >= deadline))
        .ok()?;
    pending_install_jobs(&mut db).ok().flatten()
}

#[cfg(any(test, feature = "test-fixtures"))]
pub(super) fn job_fixture(db: &Connection) -> rusqlite::Result<()> {
    let tx = db.unchecked_transaction()?;
    for &(table, columns) in JOB_SCHEMA {
        tx.execute(&format!("CREATE TABLE {table}({columns})"), [])?;
    }
    tx.execute("INSERT INTO DBInfo VALUES (1)", [])?;
    tx.commit()
}

fn pending_install_jobs(db: &mut Connection) -> rusqlite::Result<Option<BTreeSet<GogId>>> {
    let tx = db.transaction()?;
    if !recognizes_jobs(&tx)?
        || tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM main.Jobs j
             WHERE NOT EXISTS(SELECT 1 FROM main.InstallProductJobs i WHERE i.jobId = j.jobId)
             AND NOT EXISTS(SELECT 1 FROM main.UpdateProductJobs u WHERE u.jobId = j.jobId)
             AND NOT EXISTS(SELECT 1 FROM main.ExtrasDownloadJobs e WHERE e.jobId = j.jobId)
             AND NOT EXISTS(SELECT 1 FROM main.CloudSavesBackupDownloadJobs c WHERE c.jobId = j.jobId))",
            [],
            |row| row.get::<_, bool>(0),
        )?
    {
        return Ok(None);
    }
    let mut query = tx.prepare(
        "SELECT CAST(productId AS TEXT) FROM main.InstallProductJobs UNION
         SELECT CAST(productId AS TEXT) FROM main.UpdateProductJobs LIMIT ?1",
    )?;
    let mut rows = query.query([MAX_ENTRIES as i64 + 1])?;
    let mut jobs = BTreeSet::new();
    while let Some(row) = rows.next()? {
        let Some(id) = GogId::numeric(&row.get::<_, String>(0)?) else {
            return Ok(None);
        };
        if jobs.len() >= MAX_ENTRIES {
            return Ok(None);
        }
        jobs.insert(id);
    }
    Ok(Some(jobs))
}

/// Read only the completed Galaxy installation records, with their known game
/// directories and entry executables. Missing evidence cannot prove idleness.
pub fn galaxy_installed_launches(root: &Path) -> Option<Vec<(GogId, LocalLaunch)>> {
    let db = open_read_only(root, "galaxy-2.0.db", 256 * 1024 * 1024)?;
    let mut statements = db
        .prepare("SELECT CAST(productId AS TEXT), installationPath FROM main.InstalledBaseProducts LIMIT ?1")
        .ok()?;
    let mut rows = statements.query([MAX_ENTRIES as i64 + 1]).ok()?;
    let mut launches = Vec::new();
    let mut products = BTreeSet::new();
    while let Some(row) = rows.next().ok()? {
        if launches.len() >= MAX_ENTRIES {
            return None;
        }
        let id = GogId::numeric(&row.get::<_, String>(0).ok()?)?;
        if !products.insert(id) {
            return None;
        }
        let path = PathBuf::from(row.get::<_, String>(1).ok()?);
        let (_, launch) = installed_manifest(id, &path).ok()??;
        launch.directory.parent()?;
        launches.push((id, launch));
    }
    Some(launches)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn queue() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        job_fixture(&db).unwrap();
        db
    }

    #[test]
    fn confirmed_empty_queue_rejects_every_kind_of_pending_row() {
        let mut db = queue();
        assert!(queue_idle(&mut db).unwrap());
        for &(table, _) in JOB_SCHEMA.iter().filter(|(name, _)| *name != "DBInfo") {
            db.execute(&format!("INSERT INTO {table} (jobId) VALUES (42)"), [])
                .unwrap();
            assert!(!queue_idle(&mut db).unwrap(), "{table}");
            db.execute(&format!("DELETE FROM {table}"), []).unwrap();
        }
        assert!(queue_idle(&mut db).unwrap());
    }

    #[test]
    fn missing_changed_and_future_schemas_never_report_idle() {
        for schema_change in [
            "DROP TABLE Jobs",
            "ALTER TABLE Jobs ADD COLUMN unknownField",
            "CREATE TABLE FutureJobs(jobId)",
            "DROP TABLE Jobs; CREATE VIEW Jobs AS SELECT 1 AS jobId WHERE 0",
            "DELETE FROM DBInfo",
            "INSERT INTO DBInfo VALUES (2)",
        ] {
            let mut db = queue();
            db.execute_batch(schema_change).unwrap();
            assert!(!queue_idle(&mut db).unwrap_or(false), "{schema_change}");
        }
    }

    #[test]
    fn real_sqlite_queue_probe_does_not_create_or_change_the_database() {
        let target = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .canonicalize()
            .unwrap()
            .join("target");
        fs::create_dir_all(&target).unwrap();
        let root = tempfile::tempdir_in(target).unwrap();
        let storage = root.path().join("storage");
        fs::create_dir(&storage).unwrap();
        let path = storage.join("jobs.db");
        assert!(!galaxy_jobs_idle(root.path()));
        assert!(!path.exists());
        let db = Connection::open(&path).unwrap();
        for &(table, columns) in JOB_SCHEMA {
            db.execute(&format!("CREATE TABLE {table}({columns})"), [])
                .unwrap();
        }
        db.execute("INSERT INTO DBInfo VALUES (1)", []).unwrap();
        drop(db);
        let before = fs::read(&path).unwrap();
        assert!(galaxy_jobs_idle(root.path()));
        assert_eq!(fs::read(&path).unwrap(), before);
    }
}
