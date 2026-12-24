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

fn mixed_update() -> (Fixture, Plan) {
    let mut fixture = fixture();
    seed_collection_namespace(&fixture.profile);
    fixture.desired.artwork = vec![
        Artwork::from_bytes(ArtworkSlot::Hero, image(ImageFormat::Png, [10, 20, 30])).unwrap(),
    ];
    let plan = fixture
        .profile
        .preview_unified(
            &[ChangeRequest::Upsert(fixture.desired.clone())],
            false,
            Some(&CollectionNames::default()),
            &BTreeMap::new(),
        )
        .unwrap();
    assert_eq!(plan.edits.len(), 6);
    (fixture, plan)
}

fn reopen(fixture: &Fixture) -> ManagedProfile {
    Installation::open(&fixture.root)
        .unwrap()
        .planner(130013, &fixture.state)
        .unwrap()
}

fn assert_before_images(profile: &ManagedProfile, plan: &Plan) {
    for edit in &plan.edits {
        let current = transaction::read(profile, &edit.target).unwrap();
        assert_eq!(
            current.as_ref().map(|file| &file.bytes),
            edit.before.as_ref().map(|file| &file.bytes),
            "{}",
            edit.target.label(),
        );
    }
}

fn interrupt_after_ledger(fixture: &Fixture, plan: &Plan) {
    let profile = &fixture.profile;
    let ledger = Target::Ledger.path(profile);
    let error = profile
        .apply_unified_with(plan, &BTreeMap::new(), &|| {
            if ledger.exists() {
                return Err(io::Error::other("injected after ledger publication"));
            }
            Ok(())
        })
        .unwrap_err();
    assert_eq!(error.to_string(), "injected after ledger publication");
}

#[test]
fn mixed_update_recovers_from_every_apply_fence() {
    let (baseline, plan) = mixed_update();
    let calls = Cell::new(0);
    baseline
        .profile
        .apply_unified_with(&plan, &BTreeMap::new(), &|| {
            calls.set(calls.get() + 1);
            Ok(())
        })
        .unwrap();

    for fail_at in 1..=calls.get() {
        let (fixture, plan) = mixed_update();
        let current = Cell::new(0);
        let error = fixture
            .profile
            .apply_unified_with(&plan, &BTreeMap::new(), &|| {
                current.set(current.get() + 1);
                if current.get() == fail_at {
                    return Err(io::Error::other("injected apply interruption"));
                }
                Ok(())
            })
            .unwrap_err();
        assert_eq!(error.to_string(), "injected apply interruption");
        let restarted = reopen(&fixture);
        let history = restarted.backup_history().unwrap();
        assert!(history.committed.is_empty(), "fence {fail_at}");
        if let Some(active) = history.active {
            assert_eq!(active.files().len(), plan.edits.len());
            restarted.recover_with(&active, &closed).unwrap();
        }
        assert_before_images(&restarted, &plan);
        assert!(!restarted.pending_recovery().unwrap());
    }
}

#[test]
fn a_third_party_edit_at_the_final_apply_fence_blocks_commit_and_recovery() {
    let (baseline, plan) = mixed_update();
    let calls = Cell::new(0);
    baseline
        .profile
        .apply_unified_with(&plan, &BTreeMap::new(), &|| {
            calls.set(calls.get() + 1);
            Ok(())
        })
        .unwrap();
    let (fixture, plan) = mixed_update();
    let current = Cell::new(0);
    let path = Target::CollectionNamespace(7).path(&fixture.profile);
    let external = br#"[["foreign.key",{"key":"foreign.key","version":"900"}]]"#;
    assert!(
        fixture
            .profile
            .apply_unified_with(&plan, &BTreeMap::new(), &|| {
                current.set(current.get() + 1);
                if current.get() == calls.get() {
                    fs::write(&path, external)?;
                }
                Ok(())
            })
            .is_err()
    );
    let restarted = reopen(&fixture);
    let history = restarted.backup_history().unwrap();
    assert!(history.committed.is_empty());
    let active = history.active.unwrap();
    assert!(restarted.recover_with(&active, &closed).is_err());
    assert_eq!(fs::read(path).unwrap(), external);
    assert!(restarted.pending_recovery().unwrap());
}

#[test]
fn mixed_update_recovery_resumes_from_every_recovery_fence() {
    let (baseline, plan) = mixed_update();
    interrupt_after_ledger(&baseline, &plan);
    let active = baseline.profile.preview_recovery().unwrap().unwrap();
    let calls = Cell::new(0);
    baseline
        .profile
        .recover_with(&active, &|| {
            calls.set(calls.get() + 1);
            Ok(())
        })
        .unwrap();

    for fail_at in 1..=calls.get() {
        let (fixture, plan) = mixed_update();
        interrupt_after_ledger(&fixture, &plan);
        let active = fixture.profile.preview_recovery().unwrap().unwrap();
        let current = Cell::new(0);
        let error = fixture
            .profile
            .recover_with(&active, &|| {
                current.set(current.get() + 1);
                if current.get() == fail_at {
                    return Err(io::Error::other("injected recovery interruption"));
                }
                Ok(())
            })
            .unwrap_err();
        assert_eq!(error.to_string(), "injected recovery interruption");
        let restarted = reopen(&fixture);
        let history = restarted.backup_history().unwrap();
        assert!(history.committed.is_empty(), "fence {fail_at}");
        restarted
            .recover_with(&history.active.unwrap(), &closed)
            .unwrap();
        assert_before_images(&restarted, &plan);
        assert!(!restarted.pending_recovery().unwrap());
    }
}

#[test]
fn old_journal_fields_are_optional_and_future_schema_preserves_the_pending_update() {
    let (fixture, plan) = mixed_update();
    let profile = &fixture.profile;
    let ledger = Target::Ledger.path(profile);
    interrupt_after_ledger(&fixture, &plan);
    let active = profile.preview_recovery().unwrap().unwrap();
    let journal = profile.state.join("active.json");
    let manifest = profile
        .state
        .join("backups")
        .join(active.backup_id())
        .join("manifest.json");
    let mut legacy: serde_json::Value =
        serde_json::from_slice(&fs::read(&journal).unwrap()).unwrap();
    let fields = legacy.as_object_mut().unwrap();
    fields.remove("started_at");
    fields.remove("summary");
    let legacy_bytes = serde_json::to_vec(&legacy).unwrap();
    legacy["schema"] = 2.into();
    let future_bytes = serde_json::to_vec(&legacy).unwrap();
    for path in [&journal, &manifest] {
        fs::write(path, &future_bytes).unwrap();
    }
    let restarted = reopen(&fixture);
    let applied_ledger = fs::read(&ledger).unwrap();
    assert!(restarted.preview_recovery().is_err());
    assert!(restarted.recover_with(&active, &closed).is_err());
    assert_eq!(fs::read(&ledger).unwrap(), applied_ledger);
    for path in [&journal, &manifest] {
        assert_eq!(fs::read(path).unwrap(), future_bytes);
        fs::write(path, &legacy_bytes).unwrap();
    }
    let active = restarted.preview_recovery().unwrap().unwrap();
    restarted.recover_with(&active, &closed).unwrap();
    assert_before_images(&restarted, &plan);
}

#[test]
fn a_legacy_ledger_survives_interruption_and_repeated_apply_is_inert() {
    let fixture = fixture();
    let profile = &fixture.profile;
    foreign_record(profile, "Manual shortcut");
    profile.apply_with(&upsert(&fixture), &closed).unwrap();
    let ledger = Target::Ledger.path(profile);
    let mut legacy: serde_json::Value =
        serde_json::from_slice(&fs::read(&ledger).unwrap()).unwrap();
    let fields = legacy.as_object_mut().unwrap();
    fields.remove("artwork_receipts");
    fields.remove("collections");
    let legacy_bytes = serde_json::to_vec(&legacy).unwrap();
    legacy["schema"] = 2.into();
    let future_bytes = serde_json::to_vec(&legacy).unwrap();
    let request = [ChangeRequest::RefreshStatusTag {
        source_id: fixture.desired.source_id.clone(),
        status: InstallStatus::NotInstalled,
    }];
    fs::write(&ledger, &future_bytes).unwrap();
    assert!(profile.preview(&request).is_err());
    assert_eq!(fs::read(&ledger).unwrap(), future_bytes);

    fs::write(&ledger, &legacy_bytes).unwrap();
    let reviewed = profile.preview(&request).unwrap();
    assert_eq!(fs::read(&ledger).unwrap(), legacy_bytes);
    let error = profile
        .apply_with(&reviewed, &|| {
            if fs::read(&ledger)? != legacy_bytes {
                return Err(io::Error::other(
                    "injected after updating the legacy ledger",
                ));
            }
            Ok(())
        })
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "injected after updating the legacy ledger"
    );

    let restarted = reopen(&fixture);
    let active = restarted.preview_recovery().unwrap().unwrap();
    restarted.recover_with(&active, &closed).unwrap();
    assert_before_images(&restarted, &reviewed);
    // Recovery may have replaced the inode. A fresh review binds the next Apply.
    let reviewed = restarted.preview(&request).unwrap();
    restarted.apply_with(&reviewed, &closed).unwrap();
    let committed = restarted.backup_history().unwrap();
    let updated = fs::read(&ledger).unwrap();
    let repeated = restarted.preview(&request).unwrap();
    assert_eq!(
        restarted
            .apply_with(&repeated, &closed)
            .unwrap()
            .files_changed,
        0
    );
    assert_eq!(fs::read(ledger).unwrap(), updated);
    assert_eq!(
        restarted.backup_history().unwrap().committed,
        committed.committed
    );
    assert_eq!(restarted.verified_managed().unwrap().len(), 1);
}

#[test]
fn undo_preserves_later_manual_shortcuts_and_artwork_by_declining() {
    let mut fixture = fixture();
    fixture.desired.artwork = vec![
        Artwork::from_bytes(ArtworkSlot::Hero, image(ImageFormat::Png, [10, 20, 30])).unwrap(),
    ];
    let profile = &fixture.profile;
    let plan = upsert(&fixture);
    profile.apply_with(&plan, &closed).unwrap();
    let backup = profile.backup_history().unwrap().committed.remove(0);
    let undo = profile.preview_rollback(&backup.id).unwrap();
    let shortcut = Target::Shortcuts.path(profile);
    let original = fs::read(&shortcut).unwrap();
    let mut doc = Document::read(Some(&original)).unwrap();
    doc.add(vec![
        Field::new("appid", Value::Int(0xf102_0304)),
        Field::new("appname", Value::Text("Manual shortcut".into())),
    ])
    .unwrap();
    let external = doc.encode().unwrap();
    fs::write(&shortcut, &external).unwrap();
    assert!(profile.preview_rollback(&backup.id).is_err());
    assert!(profile.rollback_with(&undo, &closed).is_err());
    assert_eq!(fs::read(&shortcut).unwrap(), external);
    fs::write(&shortcut, original).unwrap();

    let art = Target::Art {
        app_id: plan.changes()[0].app_id,
        slot: ArtworkSlot::Hero,
    }
    .path(profile);
    let external = image(ImageFormat::Png, [30, 20, 10]);
    fs::write(&art, &external).unwrap();
    assert!(profile.preview_rollback(&backup.id).is_err());
    assert!(profile.rollback_with(&undo, &closed).is_err());
    assert_eq!(fs::read(art).unwrap(), external);
    assert!(!profile.pending_recovery().unwrap());
}

#[test]
fn a_missing_backup_image_blocks_undo_before_any_write() {
    let fixture = fixture();
    let profile = &fixture.profile;
    let personal = foreign_record(profile, "Manual shortcut");
    profile.apply_with(&upsert(&fixture), &closed).unwrap();
    let backup = profile.backup_history().unwrap().committed.remove(0);
    let undo = profile.preview_rollback(&backup.id).unwrap();
    let journal = profile.state.join("backups").join(&backup.id);
    assert_eq!(fs::read(journal.join("prior-0")).unwrap(), personal);
    fs::remove_file(journal.join("prior-0")).unwrap();
    let shortcut = Target::Shortcuts.path(profile);
    let current = fs::read(&shortcut).unwrap();
    assert!(profile.preview_rollback(&backup.id).is_err());
    assert!(profile.rollback_with(&undo, &closed).is_err());
    assert_eq!(fs::read(shortcut).unwrap(), current);
    assert!(!profile.pending_recovery().unwrap());
}

#[test]
fn history_undo_declines_collection_repairs_with_and_without_ledger_edits() {
    for writes_ledger in [false, true] {
        let (fixture, initial) = mixed_update();
        let profile = &fixture.profile;
        profile
            .apply_unified_with(&initial, &BTreeMap::new(), &closed)
            .unwrap();
        let names = CollectionNames {
            epic: "Renamed Epic collection".into(),
            ..CollectionNames::default()
        };
        let mut plan = profile
            .preview_unified(&[], false, Some(&names), &BTreeMap::new())
            .unwrap();
        let namespace = Target::CollectionNamespace(7);
        let namespace_path = namespace.path(profile);
        let mut pairs: Vec<(String, serde_json::Value)> =
            serde_json::from_slice(&fs::read(&namespace_path).unwrap()).unwrap();
        for (key, envelope) in &mut pairs {
            if key != "user-collections.manual" {
                let mut payload: serde_json::Value =
                    serde_json::from_str(envelope["value"].as_str().unwrap()).unwrap();
                payload["added"] = serde_json::json!([]);
                envelope["value"] = payload.to_string().into();
            }
        }
        fs::write(&namespace_path, serde_json::to_vec(&pairs).unwrap()).unwrap();
        let review = plan.collections.as_mut().unwrap();
        review.before.namespace = transaction::read(profile, &namespace).unwrap().unwrap();
        plan.edits
            .iter_mut()
            .find(|edit| edit.target == namespace)
            .unwrap()
            .before = Some(review.before.namespace.clone());
        if !writes_ledger {
            plan.edits.retain(|edit| edit.target != Target::Ledger);
        }

        // Install a historical delta with ordinary repair semantics. The undo path must
        // detect it from the backed-up image even when a ledger delta was also recorded.
        let guard = transaction::lock(profile, &closed).unwrap();
        let grid = profile.grid_identity().unwrap();
        transaction::commit(
            profile,
            &plan.edits,
            &plan.art_before,
            transaction::DirectoryChecks {
                grid: grid.as_deref(),
                cloudstorage: Some(review.check()),
            },
            plan.shortcuts_before.as_ref(),
            transaction::CommitScope::Closed(None),
            &closed,
        )
        .unwrap();
        drop(guard);
        let backup = profile.backup_history().unwrap().committed.remove(0);
        let applied = fs::read(&namespace_path).unwrap();
        let refusal = profile
            .preview_rollback(&backup.id)
            .unwrap_err()
            .to_string();
        let expected = if writes_ledger {
            "a managed Steam collection was edited outside Sync2Steam"
        } else {
            "a collection-only repair has no ownership change to reverse"
        };
        assert_eq!(refusal, expected);
        assert_eq!(fs::read(&namespace_path).unwrap(), applied);
        assert!(!profile.pending_recovery().unwrap());
    }
}
