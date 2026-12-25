use std::{
    collections::BTreeSet,
    fs,
    path::PathBuf,
    time::{Duration, Instant},
};

use serde_json::{Value, json};
use sync2steam_core::{AccessEvidence, InstallationEvidence, InstallationState, ProductEvidence};

use super::{discover, managed_installation, resolve_installed};
use crate::epic::{EpicId, Handoff};

const ID: &str = "epic:ns:item:Game";
const CANDIDATE: &str = "epic:ns:cached:Candidate";

struct Fixture {
    _root: tempfile::TempDir,
    data: PathBuf,
    game: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("Preview data");
        let game = root.path().join("Game folder");
        fs::create_dir_all(data.join("cache/prod")).unwrap();
        fs::create_dir_all(game.join(".egstore")).unwrap();
        fs::create_dir_all(game.join("Binaries")).unwrap();
        fs::write(game.join(".egstore/install-1.manifest"), b"fixture").unwrap();
        fs::write(game.join("Binaries/game.exe"), b"fixture").unwrap();
        Self {
            _root: root,
            data,
            game,
        }
    }

    fn row(&self, complete: bool) -> Value {
        json!({
            "installationId": "install-1", "complete": complete, "dir": self.game,
            "platform": "Windows", "namespace": "ns", "itemId": "item", "artifactId": "Game",
            "launchExecutable": "Binaries/game.exe",
            "launchCommand": "ignore this launcher field"
        })
    }

    fn journal(&self, rows: &[Value]) {
        let mut content = String::from("\u{feff}{\"version\":1,\"entries\":0}\r\n");
        for row in rows {
            content.push_str(&row.to_string());
            content.push_str("\r\n");
        }
        fs::write(self.data.join("installations.jsonl"), content).unwrap();
    }

    fn catalog(&self, items: Value) {
        fs::write(
            self.data.join("cache/prod/catalog-cache.json"),
            json!({"items": items}).to_string(),
        )
        .unwrap();
    }

    fn status(&self, id: &str) -> InstallationState {
        managed_installation(
            &self.data,
            &BTreeSet::from([id.into()]),
            Instant::now() + Duration::from_secs(5),
        )[id]
    }
}

#[test]
fn joins_preview_title_and_preserves_release_identity_through_an_update() {
    let fixture = Fixture::new();
    fixture.catalog(json!({
        "opaque-1": { "item": { "id": "item", "namespace": "ns", "title": "Gün Doğumu",
            "releaseInfo": [{"appId": "Game"}] } },
        "opaque-2": { "item": { "id": "item", "namespace": "other", "title": "Wrong game",
            "releaseInfo": [{"appId": "Game"}] } },
        "opaque-3": { "item": { "id": "item", "namespace": "ns", "title": "Wrong artifact",
            "releaseInfo": [{"appId": "Other"}] } }
    }));
    fixture.journal(&[fixture.row(false), fixture.row(true)]);
    let snapshot = discover(&fixture.data);
    assert!(snapshot.warnings.is_empty());
    assert_eq!(snapshot.products.len(), 1);
    let product = &snapshot.products[0];
    assert_eq!(product.id.as_str(), ID);
    assert_eq!(product.title, "Gün Doğumu");
    assert_eq!(product.installation, InstallationState::Installed);
    assert_eq!(product.access, AccessEvidence::Unknown);
    let game = EpicId::parse(ID).unwrap();
    let (action, installed) = resolve_installed(&fixture.data, &game);
    assert_eq!(
        action.uri(),
        "com.epicgames.launcher://apps/ns%3Aitem%3AGame?action=launch&silent=true"
    );
    assert_eq!(
        installed.unwrap().executable,
        fixture
            .game
            .join("Binaries/game.exe")
            .canonicalize()
            .unwrap()
    );

    fixture.journal(&[fixture.row(true), fixture.row(false)]);
    assert_eq!(fixture.status(ID), InstallationState::Installing);
    assert_eq!(resolve_installed(&fixture.data, &game).0, Handoff::Library);

    let mut update = fixture.row(true);
    update["pendingVersion"] = json!("2.0.0");
    fixture.journal(&[fixture.row(true), update]);
    assert_eq!(fixture.status(ID), InstallationState::Installing);
    assert_eq!(resolve_installed(&fixture.data, &game).0, Handoff::Library);
}

#[test]
fn excludes_attached_and_fab_installation_rows_from_base_game_discovery() {
    let fixture = Fixture::new();
    for (field, marker) in [
        ("parentInstallationId", json!("parent-1")),
        ("mainArtifactId", json!("MainGame")),
        ("isFab", json!(true)),
    ] {
        let mut row = fixture.row(true);
        row[field] = marker;
        fixture.journal(&[row]);
        assert!(discover(&fixture.data).products.is_empty(), "{field}");
        assert_eq!(fixture.status(ID), InstallationState::Unknown, "{field}");
    }
}

#[test]
fn missing_partial_and_unverified_removal_evidence_remain_unknown() {
    use std::io::Write;

    let fixture = Fixture::new();
    assert_eq!(fixture.status(ID), InstallationState::Unknown);
    fixture.journal(&[]);
    assert_eq!(fixture.status(ID), InstallationState::Unknown);
    fixture.journal(&[fixture.row(true)]);
    assert_eq!(fixture.status(ID), InstallationState::Installed);
    fs::OpenOptions::new()
        .append(true)
        .open(fixture.data.join("installations.jsonl"))
        .unwrap()
        .write_all(b"{\"installationId\":")
        .unwrap();
    assert_eq!(fixture.status(ID), InstallationState::Unknown);
    let snapshot = discover(&fixture.data);
    assert_eq!(
        snapshot.products[0].installation,
        InstallationState::Unknown
    );
    assert!(!snapshot.warnings.is_empty());

    let mut removed = fixture.row(true);
    removed["removed"] = json!(true);
    fixture.journal(&[fixture.row(true), removed]);
    assert_eq!(fixture.status(ID), InstallationState::Unknown);
    assert_eq!(
        resolve_installed(&fixture.data, &EpicId::parse(ID).unwrap()).0,
        Handoff::Library
    );
}

#[test]
fn installation_key_tombstones_supersede_completions_without_affecting_other_releases() {
    let fixture = Fixture::new();
    let mut another = fixture.row(false);
    another["installationId"] = json!("install-2");
    another["itemId"] = json!("another");
    fixture.journal(&[
        fixture.row(true),
        another,
        json!({"installationId": "install-1", "deleted": true, "writtenAt": "2026-11-14T16:29:13Z"}),
        json!({"installationId": "compacted-out", "deleted": true}),
    ]);
    assert_eq!(fixture.status(ID), InstallationState::Unknown);
    assert_eq!(
        fixture.status("epic:ns:another:Game"),
        InstallationState::Installing
    );
    assert!(discover(&fixture.data).warnings.is_empty());
}

#[test]
fn deletion_needs_matching_history_and_missing_manifest_and_can_be_followed_by_reinstall() {
    let fixture = Fixture::new();
    let tombstone = json!({"installationId": "install-1", "deleted": true});
    fixture.journal(&[fixture.row(true), tombstone.clone()]);
    assert_eq!(fixture.status(ID), InstallationState::Unknown);

    fs::remove_file(fixture.game.join(".egstore/install-1.manifest")).unwrap();
    assert_eq!(fixture.status(ID), InstallationState::NotInstalled);
    let game = EpicId::parse(ID).unwrap();
    assert_eq!(
        resolve_installed(&fixture.data, &game).0,
        Handoff::Installer(game.clone())
    );

    let mut new_install = fixture.row(false);
    new_install["installationId"] = json!("new-install");
    fixture.journal(&[fixture.row(true), tombstone.clone(), new_install.clone()]);
    assert_eq!(fixture.status(ID), InstallationState::Installing);

    new_install["complete"] = json!(true);
    fixture.journal(&[fixture.row(true), tombstone.clone(), new_install]);
    assert_eq!(fixture.status(ID), InstallationState::Unknown);
    fs::write(
        fixture.game.join(".egstore/new-install.manifest"),
        b"fixture",
    )
    .unwrap();
    assert_eq!(fixture.status(ID), InstallationState::Installed);

    fixture.journal(&[tombstone]);
    assert_eq!(fixture.status(ID), InstallationState::Unknown);
    fixture.journal(&[]);
    assert_eq!(fixture.status(ID), InstallationState::Unknown);
}

#[test]
fn deletion_after_incomplete_uninstall_keeps_the_last_completion() {
    let fixture = Fixture::new();
    let tombstone = json!({"installationId": "install-1", "deleted": true});
    let completed = fixture.row(true);
    let incomplete = fixture.row(false);
    fixture.journal(&[incomplete.clone(), completed.clone()]);
    assert_eq!(fixture.status(ID), InstallationState::Installed);
    fixture.journal(&[completed.clone(), incomplete.clone()]);
    assert_eq!(fixture.status(ID), InstallationState::Installing);
    let deleted = [completed.clone(), incomplete.clone(), tombstone.clone()];
    fixture.journal(&deleted);
    assert_eq!(fixture.status(ID), InstallationState::Unknown);

    let manifest = fixture.game.join(".egstore/install-1.manifest");
    fs::remove_file(&manifest).unwrap();
    assert_eq!(fixture.status(ID), InstallationState::NotInstalled);

    let mut conflicting = incomplete.clone();
    conflicting["dir"] = json!(fixture.game.join("different-install"));
    fixture.journal(&[completed.clone(), conflicting, tombstone]);
    assert_eq!(fixture.status(ID), InstallationState::Unknown);

    fixture.journal(&[&deleted[..], &[incomplete, completed]].concat());
    fs::write(manifest, b"fixture").unwrap();
    assert_eq!(fixture.status(ID), InstallationState::Installed);
}

#[test]
fn deletion_requires_a_well_formed_earlier_completion() {
    let fixture = Fixture::new();
    fs::remove_file(fixture.game.join(".egstore/install-1.manifest")).unwrap();
    let tombstone = json!({"installationId": "install-1", "deleted": true});
    for (field, value) in [
        ("dir", json!("relative")),
        ("launchExecutable", json!("../outside.exe")),
        ("complete", json!(false)),
        ("platform", json!("Mac")),
    ] {
        let mut earlier = fixture.row(true);
        earlier[field] = value;
        fixture.journal(&[earlier, tombstone.clone()]);
        assert_eq!(fixture.status(ID), InstallationState::Unknown, "{field}");
    }
    let mut orphan = fixture.row(true);
    orphan["deleted"] = json!(true);
    fixture.journal(&[orphan]);
    assert_eq!(fixture.status(ID), InstallationState::Unknown);
}

#[test]
fn eligible_cache_data_allows_exact_install_handoff_without_implying_access() {
    let fixture = Fixture::new();
    fixture.catalog(json!({
        "candidate": { "item": { "id": "cached", "namespace": "ns", "title": "Cached game",
            "categories": [{"path": "games"}],
            "releaseInfo": [{"appId": "Candidate", "platform": ["Windows"]}] } },
        "extra": { "item": { "id": "extra", "namespace": "ns", "title": "Extra",
            "categories": [{"path": "addons"}],
            "releaseInfo": [{"appId": "Extra", "platform": ["Windows"]}] } },
        "unknown": { "item": { "id": "another", "namespace": "ns", "title": "Unknown platform",
            "categories": [{"path": "games"}], "releaseInfo": [{"appId": "Another"}] } }
    }));
    fixture.journal(&[]);
    let snapshot = discover(&fixture.data);
    assert_eq!(snapshot.products.len(), 1);
    let product = &snapshot.products[0];
    assert_eq!(product.id.as_str(), CANDIDATE);
    assert_eq!(product.access, AccessEvidence::Unknown);
    assert_eq!(product.evidence, ProductEvidence::LauncherCache);
    assert_eq!(product.installation, InstallationState::NotInstalled);
    assert_eq!(
        product.installation_evidence,
        InstallationEvidence::NoMatchingInstallRecord
    );
    assert_eq!(fixture.status(CANDIDATE), InstallationState::Unknown);
    let game = EpicId::parse(CANDIDATE).unwrap();
    assert_eq!(
        resolve_installed(&fixture.data, &game).0.uri(),
        "com.epicgames.launcher://apps/ns%3Acached%3ACandidate?action=installer"
    );

    fixture.journal(&[fixture.row(true)]);
    let mixed = discover(&fixture.data);
    assert!(
        mixed
            .products
            .iter()
            .any(|product| product.id.as_str() == ID
                && product.installation == InstallationState::Installed)
    );
    assert!(
        mixed
            .products
            .iter()
            .any(|product| product.id.as_str() == CANDIDATE
                && product.installation == InstallationState::NotInstalled)
    );

    let mut matching = fixture.row(false);
    matching["itemId"] = json!("cached");
    matching["artifactId"] = json!("Candidate");
    fixture.journal(&[matching.clone()]);
    assert_eq!(
        discover(&fixture.data).products[0].installation,
        InstallationState::Installing
    );
    matching["complete"] = json!(true);
    fs::remove_file(fixture.game.join("Binaries/game.exe")).unwrap();
    fixture.journal(&[matching]);
    assert_eq!(
        discover(&fixture.data).products[0].installation,
        InstallationState::Unknown
    );
    fs::write(
        fixture.data.join("installations.jsonl"),
        b"{\"version\":1}\n{\"",
    )
    .unwrap();
    assert_eq!(
        discover(&fixture.data).products[0].installation,
        InstallationState::Unknown
    );
    fs::remove_file(fixture.data.join("installations.jsonl")).unwrap();
    assert_eq!(
        discover(&fixture.data).products[0].installation,
        InstallationState::Unknown
    );
    assert_eq!(resolve_installed(&fixture.data, &game).0, Handoff::Library);
}

#[test]
fn requires_safe_paths_matching_manifest_and_regular_executable() {
    let fixture = Fixture::new();
    for (field, value) in [
        ("installationId", json!("../install-1")),
        ("launchExecutable", json!("../outside.exe")),
        (
            "launchExecutable",
            json!(fixture.game.join("Binaries/game.exe")),
        ),
        ("launchExecutable", json!("Binaries/game.exe:stream.exe")),
        ("dir", json!("relative")),
    ] {
        let mut row = fixture.row(true);
        row[field] = value;
        fixture.journal(&[row]);
        assert_eq!(fixture.status(ID), InstallationState::Unknown, "{field}");
    }
    fixture.journal(&[fixture.row(true)]);
    fs::remove_file(fixture.game.join(".egstore/install-1.manifest")).unwrap();
    assert_eq!(fixture.status(ID), InstallationState::Unknown);
    fs::create_dir(fixture.game.join(".egstore/install-1.manifest")).unwrap();
    assert_eq!(fixture.status(ID), InstallationState::Unknown);
}

#[test]
fn does_not_pick_between_multiple_verified_installations_of_the_same_release() {
    let fixture = Fixture::new();
    fs::write(fixture.game.join(".egstore/install-2.manifest"), b"fixture").unwrap();
    let mut duplicate = fixture.row(true);
    duplicate["installationId"] = json!("install-2");
    fixture.journal(&[fixture.row(true), duplicate]);
    assert_eq!(fixture.status(ID), InstallationState::Unknown);

    let mut different_release = fixture.row(false);
    different_release["installationId"] = json!("install-2");
    different_release["itemId"] = json!("different-item");
    fixture.journal(&[fixture.row(true), different_release]);
    assert_eq!(fixture.status(ID), InstallationState::Installed);
    assert_eq!(
        fixture.status("epic:ns:different-item:Game"),
        InstallationState::Installing
    );
    assert_eq!(
        fixture.status("epic:ns:item:game"),
        InstallationState::Unknown
    );
}

#[test]
fn journal_format_and_scan_budget_fail_closed() {
    let fixture = Fixture::new();
    fixture.journal(&[fixture.row(true)]);
    assert_eq!(
        managed_installation(&fixture.data, &BTreeSet::from([ID.into()]), Instant::now())[ID],
        InstallationState::Unknown
    );

    let mut oversized = fixture.row(true);
    oversized["ignored"] = json!("x".repeat(super::MAX_LINE_BYTES));
    fixture.journal(&[fixture.row(true), oversized]);
    assert_eq!(fixture.status(ID), InstallationState::Unknown);

    fs::write(
        fixture.data.join("installations.jsonl"),
        format!("{{\"version\":2}}\n{}\n", fixture.row(true)),
    )
    .unwrap();
    assert_eq!(fixture.status(ID), InstallationState::Unknown);
    assert!(!discover(&fixture.data).warnings.is_empty());
}

#[test]
fn differently_cased_ids_cannot_alias_one_installation_manifest() {
    let fixture = Fixture::new();
    fixture.journal(&[
        fixture.row(true),
        json!({"installationId": "INSTALL-1", "deleted": true}),
    ]);
    assert_eq!(fixture.status(ID), InstallationState::Unknown);
    assert!(!discover(&fixture.data).warnings.is_empty());
}

#[cfg(unix)]
#[test]
fn rejects_linked_journals_installations_and_executables() {
    use std::os::unix::fs::symlink;

    let fixture = Fixture::new();
    let alias = fixture.data.join("alias");
    symlink(&fixture.game, &alias).unwrap();
    let mut row = fixture.row(true);
    row["dir"] = json!(alias);
    fixture.journal(&[row]);
    assert_eq!(fixture.status(ID), InstallationState::Unknown);

    let executable = fixture.game.join("Binaries/game.exe");
    let renamed = executable.with_file_name("original.exe");
    fs::rename(&executable, &renamed).unwrap();
    symlink(&renamed, &executable).unwrap();
    fixture.journal(&[fixture.row(true)]);
    assert_eq!(fixture.status(ID), InstallationState::Unknown);

    let journal = fixture.data.join("installations.jsonl");
    let renamed = journal.with_file_name("original.jsonl");
    fs::rename(&journal, &renamed).unwrap();
    symlink(&renamed, &journal).unwrap();
    assert_eq!(fixture.status(ID), InstallationState::Unknown);
}
