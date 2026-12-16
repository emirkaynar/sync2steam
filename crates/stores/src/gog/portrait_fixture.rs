//! Synthetic Galaxy databases for scheduled portrait tests.

use std::{fs, io, path::Path};

use rusqlite::{Connection, params};

const LIBRARY: &str = "
    CREATE TABLE LibraryReleases(id INTEGER PRIMARY KEY, userId INTEGER, releaseKey TEXT);
    CREATE TABLE LicensedReleases(libraryId INTEGER, isOwned INTEGER);
    CREATE TABLE ReleaseProperties(releaseKey TEXT PRIMARY KEY, isDlc INTEGER, isVisibleInLibrary INTEGER);
    CREATE TABLE UserReleaseProperties(userId INTEGER, releaseKey TEXT, isHidden INTEGER);
    CREATE TABLE GamePieces(releaseKey TEXT, gamePieceTypeId INTEGER, userId INTEGER, languageId INTEGER, value TEXT);
    CREATE TABLE GamePieceTypes(id INTEGER, type TEXT);
    CREATE TABLE InstalledBaseProducts(productId INTEGER, installationPath TEXT);
    INSERT INTO GamePieceTypes VALUES (1,'originalTitle');
";

pub fn create(root: &Path, numeric_id: u32) -> io::Result<()> {
    fs::create_dir(root)?;
    fs::create_dir(root.join("storage"))?;
    let db = Connection::open(root.join("storage/galaxy-2.0.db")).map_err(io::Error::other)?;
    db.execute_batch(LIBRARY).map_err(io::Error::other)?;
    let key = format!("gog_{numeric_id}");
    for statement in [
        "INSERT INTO LibraryReleases VALUES (1,1,?1)",
        "INSERT INTO ReleaseProperties VALUES (?1,0,1)",
        "INSERT INTO GamePieces VALUES (?1,1,NULL,NULL,'{\"title\":\"Galaxy fixture\"}')",
    ] {
        db.execute(statement, [&key]).map_err(io::Error::other)?;
    }
    db.execute("INSERT INTO LicensedReleases VALUES (1,1)", [])
        .map_err(io::Error::other)?;
    let jobs = Connection::open(root.join("storage/jobs.db")).map_err(io::Error::other)?;
    super::idle::job_fixture(&jobs).map_err(io::Error::other)
}

pub fn set_installed(root: &Path, numeric_id: u32, installed: bool) {
    let directory = root.join("FixtureGame");
    let db = Connection::open(root.join("storage/galaxy-2.0.db")).unwrap();
    db.execute(
        "DELETE FROM InstalledBaseProducts WHERE productId = ?1",
        [numeric_id],
    )
    .unwrap();
    if installed {
        fs::create_dir_all(&directory).unwrap();
        fs::write(directory.join("game.exe"), []).unwrap();
        let manifest = serde_json::json!({
            "gameId": numeric_id.to_string(), "name": "Galaxy fixture",
            "playTasks": [{"type": "FileTask", "isPrimary": true, "path": "game.exe"}],
        });
        fs::write(
            directory.join(format!("goggame-{numeric_id}.info")),
            manifest.to_string(),
        )
        .unwrap();
        db.execute(
            "INSERT INTO InstalledBaseProducts VALUES (?1,?2)",
            params![numeric_id, directory.to_str().unwrap()],
        )
        .unwrap();
    }
}

pub fn set_pending(root: &Path, numeric_id: u32, pending: bool) {
    let db = Connection::open(root.join("storage/jobs.db")).unwrap();
    db.execute(
        "DELETE FROM InstallProductJobs WHERE productId = ?1",
        [numeric_id],
    )
    .unwrap();
    if pending {
        db.execute(
            "INSERT INTO InstallProductJobs (jobId, productId) VALUES (?1,?1)",
            [numeric_id],
        )
        .unwrap();
    }
}
