use super::*;
use rusqlite::Connection;
use serde_json::json;

#[test]
fn joins_owned_gog_releases_with_verified_installs_and_ignores_linked_and_hidden_rows() {
    let target = std::env::var_os("SYNC2STEAM_TEST_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../..")
                .canonicalize()
                .unwrap()
                .join("target/fixture-tmp")
        });
    fs::create_dir_all(&target).unwrap();
    let fixture = tempfile::tempdir_in(target).unwrap();
    let root = fixture.path();
    let database = root.join("storage/galaxy-2.0.db");
    fs::create_dir(root.join("storage")).unwrap();
    let folder = root.join("games/Example");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("game.exe"), []).unwrap();
    fs::write(
        folder.join("goggame-17.info"),
        json!({
            "gameId":"17", "name":"Standalone example",
            "playTasks":[{"type":"FileTask", "isPrimary":true, "path":"game.exe"}]
        })
        .to_string(),
    )
    .unwrap();
    fs::write(folder.join("goggame-11.info"), json!({
        "gameId":"11", "rootGameId":"11", "name":"Installed example",
        "playTasks":[{"type":"FileTask", "isPrimary":true, "path":"game.exe", "arguments":"--mode \"two words\""}]
    }).to_string()).unwrap();
    fs::write(
        root.join("config.json"),
        json!({"installationPaths":[],"libraryPath":root.join("games")}).to_string(),
    )
    .unwrap();
    {
        let db = Connection::open(&database).unwrap();
        db.execute_batch(r#"
            CREATE TABLE LibraryReleases(id INTEGER PRIMARY KEY, userId INTEGER, releaseKey TEXT);
            CREATE TABLE LicensedReleases(libraryId INTEGER, isOwned INTEGER);
            CREATE TABLE ReleaseProperties(releaseKey TEXT PRIMARY KEY, isDlc INTEGER, isVisibleInLibrary INTEGER);
            CREATE TABLE UserReleaseProperties(userId INTEGER, releaseKey TEXT, isHidden INTEGER);
            CREATE TABLE GamePieces(releaseKey TEXT, gamePieceTypeId INTEGER, userId INTEGER, languageId INTEGER, value TEXT);
            CREATE TABLE GamePieceTypes(id INTEGER, type TEXT);
            CREATE TABLE InstalledBaseProducts(productId INTEGER, installationPath TEXT);
            INSERT INTO GamePieceTypes VALUES (1,'originalTitle');
            INSERT INTO LibraryReleases VALUES (1,1,'gog_11'),(2,1,'gog_12'),(3,1,'gog_13'),(4,1,'gog_14'),(5,1,'steam_11'),(6,1,'uplay_11'),(7,1,'gog_15'),(8,1,'gog_16');
            INSERT INTO LicensedReleases SELECT id, id <> 7 FROM LibraryReleases;
            INSERT INTO ReleaseProperties SELECT releaseKey, id = 3, id <> 4 FROM LibraryReleases;
            INSERT INTO UserReleaseProperties VALUES (1,'gog_16',1);
            INSERT INTO GamePieces SELECT releaseKey,1,NULL,NULL,json_object('title',releaseKey) FROM LibraryReleases;
        "#).unwrap();
        db.execute(
            "INSERT INTO InstalledBaseProducts VALUES (11,?1)",
            [folder.to_str().unwrap()],
        )
        .unwrap();
    }
    let bytes = fs::read(&database).unwrap();
    let snapshot = discover(Some(root), false);
    assert!(snapshot.warnings.is_empty(), "{:?}", snapshot.warnings);
    assert_eq!(
        snapshot
            .products
            .iter()
            .map(|item| (item.id.as_str(), item.installation, item.access))
            .collect::<Vec<_>>(),
        [
            (
                "gog:11",
                InstallationState::Installed,
                AccessEvidence::CachedOwnership
            ),
            (
                "gog:12",
                InstallationState::NotInstalled,
                AccessEvidence::CachedOwnership
            ),
            (
                "gog:17",
                InstallationState::Installed,
                AccessEvidence::Unknown
            ),
        ]
    );
    let installed_id = GogId::parse("gog:11").unwrap();
    let standalone_id = GogId::parse("gog:17").unwrap();
    assert!(snapshot.galaxy_managed(installed_id));
    assert!(!snapshot.galaxy_managed(standalone_id));
    let target = discover_product(Some(root), false, installed_id);
    assert_eq!(target.products, snapshot.products[..1]);
    assert_eq!(target.launch(installed_id), snapshot.launch(installed_id));
    assert!(target.launch(standalone_id).is_none());
    assert_eq!(
        snapshot
            .launch(GogId::parse("gog:11").unwrap())
            .unwrap()
            .arguments,
        "--mode \"two words\""
    );
    assert_eq!(fs::read(&database).unwrap(), bytes);

    fs::remove_file(folder.join("game.exe")).unwrap();
    let moved = discover(Some(root), false);
    assert_eq!(moved.products[0].installation, InstallationState::Unknown);
    assert_eq!(
        moved.products[1].installation,
        InstallationState::NotInstalled
    );
    assert!(moved.launch(GogId::parse("gog:11").unwrap()).is_none());
}
