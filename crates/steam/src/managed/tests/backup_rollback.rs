use super::*;

#[test]
fn retains_five_complete_updates_and_rolls_back_to_the_oldest() {
    let fixture = fixture();
    let profile = &fixture.profile;
    let personal = foreign_record(profile, "My personal shortcut");
    profile.apply_with(&upsert(&fixture), &closed).unwrap();

    let update = crate::BackupUpdate::new();
    for group in [
        Some(&update),
        Some(&update),
        Some(&update),
        None,
        None,
        None,
        None,
    ] {
        let owned = profile.verified_managed().unwrap()[0].status;
        let status = if owned == InstallStatus::Installed {
            InstallStatus::NotInstalled
        } else {
            InstallStatus::Installed
        };
        let mut plan = profile
            .preview(&[ChangeRequest::RefreshStatusTag {
                source_id: fixture.desired.source_id.clone(),
                status,
            }])
            .unwrap();
        if let Some(group) = group {
            plan.group_backup(group);
        }
        profile.apply_with(&plan, &closed).unwrap();
    }
    let history = profile.backup_history().unwrap();
    assert_eq!(history.committed.len(), 5);
    let oldest = &history.committed[4];
    assert_eq!(oldest.sequence, 2);
    assert_eq!(transaction::history(profile).unwrap().len(), 7);
    assert!(history.bytes > 0);
    assert!(oldest.summary.is_some());
    let current = profile.preview_rollback(&oldest.id).unwrap();
    assert_eq!(current.updates, 5);

    let vdf = Target::Shortcuts.path(profile);
    let bytes = fs::read(&vdf).unwrap();
    let ledger = Target::Ledger.path(profile);
    let original = fs::read(&ledger).unwrap();
    fs::write(&vdf, &personal).unwrap();
    assert!(profile.rollback_with(&current, &closed).is_err());
    assert_eq!(fs::read(&ledger).unwrap(), original);
    fs::write(&vdf, bytes).unwrap();

    profile.rollback_with(&current, &closed).unwrap();
    assert_eq!(
        profile.verified_managed().unwrap()[0].status,
        InstallStatus::Installed
    );
    let history = profile.backup_history().unwrap();
    assert_eq!(history.committed[0].rolled_back, Some(5));
    let undo = profile.preview_rollback(&history.committed[0].id).unwrap();
    profile.rollback_with(&undo, &closed).unwrap();
    assert_eq!(
        profile.verified_managed().unwrap()[0].status,
        InstallStatus::NotInstalled
    );
    let document = Document::read(Some(&fs::read(vdf).unwrap())).unwrap();
    assert!(document.record(0xf102_0304).unwrap().is_some());
}

#[test]
fn rollback_reverses_mixed_collection_edits_with_forward_versions() {
    use serde_json::{Value as Json, json};
    let fixture = fixture();
    let profile = &fixture.profile;
    seed_collection_namespace(profile);
    let names = ShortcutCollectionNames::default();
    let create = profile
        .preview_add_remove(
            &[ChangeRequest::Upsert(fixture.desired.clone())],
            false,
            &names,
        )
        .unwrap();
    profile.apply_with(&create, &closed).unwrap();
    let mut next = fixture.desired.clone();
    next.source_id = "epic:namespace:another:artifact".into();
    next.title = "Another synthetic game".into();
    next.token = "abcd_0123456789abce".into();
    let rename = ShortcutCollectionNames {
        stores: BTreeMap::from([("epic".into(), "My Epic games".into())]),
        ..names
    };
    let mixed = profile
        .preview_add_remove(&[ChangeRequest::Upsert(next)], false, &rename)
        .unwrap();
    profile.apply_with(&mixed, &closed).unwrap();
    let backup = profile.backup_history().unwrap().committed.remove(0);
    assert_eq!(backup.summary.unwrap().games_added, 1);

    let namespace = Target::CollectionNamespace(7).path(profile);
    let foreign = json!({"key":"foreign.key","version":"500"});
    let mut pairs: Vec<(String, Json)> =
        serde_json::from_slice(&fs::read(&namespace).unwrap()).unwrap();
    pairs.push(("foreign.key".into(), foreign.clone()));
    fs::write(&namespace, serde_json::to_vec(&pairs).unwrap()).unwrap();

    let plan = profile.preview_rollback(&backup.id).unwrap();
    assert_eq!(plan.summary.games_removed, 1);
    assert_eq!(plan.summary.collections_changed, 2);
    profile.rollback_with(&plan, &closed).unwrap();
    assert_eq!(profile.verified_managed().unwrap().len(), 1);
    let pairs: BTreeMap<String, Json> =
        serde_json::from_slice::<Vec<_>>(&fs::read(&namespace).unwrap())
            .unwrap()
            .into_iter()
            .collect();
    assert_eq!(pairs["foreign.key"], foreign);
    assert!(pairs.values().any(|entry| {
        entry["version"]
            .as_str()
            .and_then(|version| version.parse::<u64>().ok())
            .is_some_and(|version| version > 500)
            && entry["value"]
                .as_str()
                .is_some_and(|payload| payload.contains("Epic ·"))
    }));
}

#[test]
fn rollback_of_first_gog_collection_keeps_its_id_and_manual_members() {
    use serde_json::{Value as Json, json};
    let fixture = fixture();
    let profile = &fixture.profile;
    seed_collection_namespace(profile);
    let mut game = fixture.desired.clone();
    game.source_id = "gog:123".into();
    let names = ShortcutCollectionNames {
        stores: BTreeMap::from([
            ("epic".into(), "Epic ·".into()),
            ("gog".into(), "GOG ·".into()),
        ]),
        ..ShortcutCollectionNames::default()
    };
    let request = [ChangeRequest::Upsert(game)];
    let create = profile.preview_add_remove(&request, false, &names).unwrap();
    assert_eq!(create.collection_changes().len(), 2);
    let gog_id = create
        .collection_changes()
        .iter()
        .find(|change| change.name == "GOG ·")
        .unwrap()
        .id
        .clone()
        .unwrap();
    profile.apply_with(&create, &closed).unwrap();

    let namespace = Target::CollectionNamespace(7).path(profile);
    let gog_key = format!("user-collections.{gog_id}");
    let read_pairs = || -> Vec<(String, Json)> {
        serde_json::from_slice(&fs::read(&namespace).unwrap()).unwrap()
    };
    let mut before = read_pairs();
    let (_, envelope) = before.iter_mut().find(|(key, _)| key == &gog_key).unwrap();
    let mut payload: Json = serde_json::from_str(envelope["value"].as_str().unwrap()).unwrap();
    payload["added"].as_array_mut().unwrap().push(json!(42));
    envelope["value"] = json!(payload.to_string());
    fs::write(&namespace, serde_json::to_vec(&before).unwrap()).unwrap();

    let backup = profile.backup_history().unwrap().committed.remove(0);
    let rollback = profile.preview_rollback(&backup.id).unwrap();
    assert_eq!(rollback.summary.collections_changed, 2);
    profile.rollback_with(&rollback, &closed).unwrap();
    assert!(profile.verified_managed().unwrap().is_empty());

    let after = read_pairs().into_iter().collect::<BTreeMap<_, _>>();
    let payload: Json = serde_json::from_str(after[&gog_key]["value"].as_str().unwrap()).unwrap();
    assert_eq!(payload["added"], json!([42]));
    assert_eq!(payload["id"], json!(gog_id));
    let readd = profile.preview_add_remove(&request, false, &names).unwrap();
    assert!(
        readd
            .collection_changes()
            .iter()
            .any(|change| change.id.as_ref() == Some(&gog_id))
    );
}

#[test]
fn an_interrupted_rollback_preserves_the_pre_rollback_state_for_recovery() {
    let fixture = fixture();
    let profile = &fixture.profile;
    profile.apply_with(&upsert(&fixture), &closed).unwrap();
    let vdf = Target::Shortcuts.path(profile);
    let ledger = Target::Ledger.path(profile);
    let original = (fs::read(&vdf).unwrap(), fs::read(&ledger).unwrap());
    let backup = &profile.backup_history().unwrap().committed[0];
    let plan = profile.preview_rollback(&backup.id).unwrap();
    let interrupt = || {
        if vdf.exists() {
            Ok(())
        } else {
            Err(io::Error::other(
                "simulated interruption after shortcut removal",
            ))
        }
    };
    assert!(profile.rollback_with(&plan, &interrupt).is_err());
    let history = profile.backup_history().unwrap();
    assert_eq!(history.committed.len(), 1);
    let active = history.active.unwrap();
    let dir = profile.state.join("backups").join(active.backup_id());
    profile.maintain_backup_history().unwrap();
    assert!(dir.join("manifest.json").is_file());
    profile.recover_with(&active, &closed).unwrap();
    assert_eq!(fs::read(&vdf).unwrap(), original.0);
    assert_eq!(fs::read(&ledger).unwrap(), original.1);
    assert!(profile.backup_history().unwrap().active.is_none());
    assert!(!dir.join("manifest.json").exists());
}
