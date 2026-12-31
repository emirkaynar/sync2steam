use super::*;
use crate::managed::shortcut_changes::write_status_tag;

fn read_document(profile: &ManagedProfile) -> Document {
    Document::read(Some(&fs::read(Target::Shortcuts.path(profile)).unwrap())).unwrap()
}

fn write_document(profile: &ManagedProfile, document: &Document) -> Vec<u8> {
    let bytes = document.encode().unwrap();
    fs::write(Target::Shortcuts.path(profile), &bytes).unwrap();
    bytes
}

#[test]
fn surviving_game_accepts_live_artwork_then_closed_apply_reconciles_the_deletion() {
    let fixture = fixture();
    let profile = &fixture.profile;
    seed_collection_namespace(profile);
    let mut keeper = fixture.desired.clone();
    keeper.source_id = "gog:123".into();
    keeper.token = "abcd_0123456789abce".into();
    keeper.title = "Keeper".into();
    keeper.artwork =
        vec![Artwork::from_bytes(ArtworkSlot::Hero, image(ImageFormat::Png, [1, 2, 3])).unwrap()];
    let names = ShortcutCollectionNames::default();
    let initial = profile
        .preview_add_remove(
            &[
                ChangeRequest::Upsert(fixture.desired.clone()),
                ChangeRequest::Upsert(keeper.clone()),
            ],
            false,
            &names,
        )
        .unwrap();
    profile.apply_with(&initial, &closed).unwrap();
    let mut document = read_document(profile);
    document.records.remove(
        document
            .record(initial.changes()[0].app_id)
            .unwrap()
            .unwrap(),
    );
    let bytes = write_document(profile, &document);
    let (games, removed) = profile.library_shortcuts().unwrap();
    assert!(removed);
    assert_eq!(games.len(), 1);
    assert_eq!(games[0].source_id, keeper.source_id);
    let live = profile
        .preview_live_artwork(
            &[ChangeRequest::RefreshArtwork {
                source_id: keeper.source_id.clone(),
                artwork: vec![
                    Artwork::from_bytes(ArtworkSlot::Hero, image(ImageFormat::Png, [10, 40, 90]))
                        .unwrap(),
                ],
            }],
            false,
        )
        .unwrap();
    profile.apply_live_artwork(&live, closed).unwrap();
    assert_eq!(profile.recorded_source_ids().unwrap().len(), 2);
    assert_eq!(fs::read(Target::Shortcuts.path(profile)).unwrap(), bytes);
    let mut next = fixture.desired.clone();
    next.title = "Another game".into();
    next.source_id = "epic:namespace:another:game".into();
    next.token = "abcd_0123456789abcf".into();
    let plan = profile
        .preview_add_remove(&[ChangeRequest::Upsert(next.clone())], false, &names)
        .unwrap();
    assert_eq!(plan.changes().len(), 1);
    assert_eq!(plan.changes()[0].kind, ChangeKind::Add);
    profile.apply_with(&plan, &closed).unwrap();
    assert_eq!(
        profile.recorded_source_ids().unwrap(),
        [next.source_id, keeper.source_id]
    );
    assert!(!profile.library_shortcuts().unwrap().1);
    assert_eq!(profile.verified_managed().unwrap().len(), 2);
}

#[test]
fn confirmed_deletions_project_then_commit_only_the_ledger() {
    let mut fixture = fixture();
    let profile = &fixture.profile;
    foreign_record(profile, "Personal shortcut");
    fixture.desired.status = InstallStatus::NotInstalled;
    fixture.desired.artwork = vec![
        Artwork::from_bytes(
            ArtworkSlot::Portrait,
            image(ImageFormat::Png, [240, 51, 21]),
        )
        .unwrap(),
    ];
    let add = |desired: DesiredShortcut| {
        let plan = profile
            .preview_with_portraits(&[ChangeRequest::Upsert(desired)], true)
            .unwrap();
        profile.apply_with(&plan, &closed).unwrap();
        plan.changes()[0].app_id
    };
    let first = add(fixture.desired.clone());
    let mut second = fixture.desired.clone();
    second.source_id = "epic:namespace:second:artifact".into();
    second.title = "Second shortcut".into();
    second.token = "abcd_0123456789abce".into();
    let second = add(second);
    let mut keeper = fixture.desired.clone();
    keeper.source_id = "epic:namespace:third:artifact".into();
    keeper.title = "Third shortcut".into();
    keeper.token = "abcd_0123456789abcf".into();
    let keeper = add(keeper);
    let expected: Vec<_> = profile
        .verified_managed()
        .unwrap()
        .into_iter()
        .filter(|shortcut| shortcut.app_id == keeper)
        .collect();
    assert_eq!(expected.len(), 1);
    let artwork: Vec<_> = [first, second, keeper]
        .into_iter()
        .flat_map(|app_id| {
            [
                Target::Art {
                    app_id,
                    slot: ArtworkSlot::Portrait,
                },
                Target::OriginalPortrait { app_id },
            ]
        })
        .map(|target| {
            let path = target.path(profile);
            let bytes = fs::read(&path).unwrap();
            (path, bytes)
        })
        .collect();
    let ledger = Target::Ledger.path(profile);
    let original_ledger = fs::read(&ledger).unwrap();
    let before = profile.backup_history().unwrap().committed.len();

    let mut document = read_document(profile);
    for app_id in [first, second] {
        document
            .records
            .remove(document.record(app_id).unwrap().unwrap());
    }
    let steam_bytes = write_document(profile, &document);
    assert_eq!(profile.managed().unwrap(), expected);
    assert_eq!(profile.verified_managed().unwrap(), expected);
    assert_eq!(fs::read(&ledger).unwrap(), original_ledger);
    assert_eq!(profile.backup_history().unwrap().committed.len(), before);

    assert_eq!(
        profile
            .reconcile_removed_with(&closed)
            .unwrap()
            .files_changed,
        1
    );
    assert_ne!(fs::read(&ledger).unwrap(), original_ledger);
    assert_eq!(
        profile.backup_history().unwrap().committed.len(),
        before + 1
    );
    assert_eq!(
        fs::read(Target::Shortcuts.path(profile)).unwrap(),
        steam_bytes
    );
    assert_eq!(profile.verified_managed().unwrap(), expected);
    for (path, bytes) in artwork {
        assert_eq!(fs::read(path).unwrap(), bytes);
    }
    assert_eq!(
        profile
            .reconcile_removed_with(&closed)
            .unwrap()
            .files_changed,
        0
    );
    assert_eq!(
        profile.backup_history().unwrap().committed.len(),
        before + 1
    );
}

#[test]
fn valid_empty_document_confirms_last_deletion_but_missing_and_malformed_files_do_not() {
    let fixture = fixture();
    let profile = &fixture.profile;
    profile.apply_with(&upsert(&fixture), &closed).unwrap();
    let path = Target::Shortcuts.path(profile);
    let ledger = Target::Ledger.path(profile);
    let original = fs::read(&ledger).unwrap();

    fs::remove_file(&path).unwrap();
    assert_eq!(
        profile.shortcut_resolutions().unwrap()[&fixture.desired.source_id],
        crate::ShortcutResolution::Unreadable
    );
    assert!(profile.verified_managed().is_err());
    assert!(
        !matches!(profile.reconcile_removed_with(&closed), Ok(outcome) if outcome.files_changed != 0)
    );
    assert_eq!(fs::read(&ledger).unwrap(), original);

    fs::write(&path, b"invalid shortcuts").unwrap();
    assert_eq!(
        profile.shortcut_resolutions().unwrap()[&fixture.desired.source_id],
        crate::ShortcutResolution::Unreadable
    );
    assert!(profile.verified_managed().is_err());
    assert!(
        !matches!(profile.reconcile_removed_with(&closed), Ok(outcome) if outcome.files_changed != 0)
    );
    assert_eq!(fs::read(&ledger).unwrap(), original);

    let empty = write_document(profile, &Document::read(None).unwrap());
    assert_eq!(
        profile.shortcut_resolutions().unwrap()[&fixture.desired.source_id],
        crate::ShortcutResolution::Missing
    );
    assert!(profile.managed().unwrap().is_empty());
    assert!(profile.verified_managed().unwrap().is_empty());
    assert_eq!(
        profile
            .reconcile_removed_with(&closed)
            .unwrap()
            .files_changed,
        1
    );
    assert_eq!(fs::read(path).unwrap(), empty);
}

#[test]
fn a_healthy_edit_and_a_proven_deletion_survive_an_ambiguous_shortcut() {
    let fixture = fixture();
    let profile = &fixture.profile;
    let ambiguous = DesiredShortcut {
        source_id: "gog:321".into(),
        title: "Ambiguous".into(),
        token: "abcd_0123456789abce".into(),
        ..fixture.desired.clone()
    };
    let deleted = DesiredShortcut {
        source_id: "gog:322".into(),
        title: "Deleted".into(),
        token: "abcd_0123456789abcf".into(),
        ..fixture.desired.clone()
    };
    let plan = profile
        .preview(&[
            ChangeRequest::Upsert(deleted.clone()),
            ChangeRequest::Upsert(ambiguous.clone()),
            ChangeRequest::Upsert(fixture.desired.clone()),
        ])
        .unwrap();
    profile.apply_with(&plan, &closed).unwrap();
    let healthy_id = plan.changes()[2].app_id;
    let mut document = read_document(profile);
    document.records.remove(0);
    let mut ambiguous_fields = document.records[0].fields().unwrap().to_vec();
    shortcuts::set(
        &mut ambiguous_fields,
        "Exe",
        Value::Text("Foreign.exe".into()),
    );
    document.records[0].value = Value::Object(ambiguous_fields);
    let ambiguous_before = document.records[0].clone();
    let mut fields = document.records[1].fields().unwrap().to_vec();
    shortcuts::set(&mut fields, "AppName", Value::Text("My Steam Name".into()));
    shortcuts::set(&mut fields, "icon", Value::Text("Custom.ico".into()));
    shortcuts::set(&mut fields, "Unknown", Value::Int(456));
    shortcuts::append_tag(&mut fields, "My Category").unwrap();
    document.records[1].value = Value::Object(fields.clone());
    write_document(profile, &document);

    let resolutions = profile.shortcut_resolutions().unwrap();
    assert_eq!(
        resolutions[&ambiguous.source_id],
        crate::ShortcutResolution::Ambiguous
    );
    assert_eq!(
        resolutions[&deleted.source_id],
        crate::ShortcutResolution::Missing
    );
    assert_eq!(
        resolutions[&fixture.desired.source_id],
        crate::ShortcutResolution::Verified {
            title: "My Steam Name".into(),
        }
    );
    let mut update = fixture.desired.clone();
    update.title = "A local display title".into();
    update.status = InstallStatus::NotInstalled;
    let review = profile
        .preview(&[
            ChangeRequest::Remove {
                source_id: ambiguous.source_id.clone(),
            },
            ChangeRequest::Upsert(update),
        ])
        .unwrap();
    assert_eq!(
        review.blocked_shortcuts().collect::<Vec<_>>(),
        [&ambiguous.source_id]
    );
    assert_eq!(review.changes()[0].title, "My Steam Name");
    profile.apply_with(&review, &closed).unwrap();
    let manually_renamed = profile.verified_shortcut_bindings().unwrap();
    let manually_renamed = manually_renamed
        .iter()
        .find(|entry| entry.source_id == fixture.desired.source_id)
        .unwrap();
    assert_eq!(manually_renamed.title, "My Steam Name");
    assert!(!manually_renamed.title_matches_ledger);
    let updated = read_document(profile);
    assert_eq!(updated.records[0], ambiguous_before);
    write_status_tag(&mut fields, InstallStatus::NotInstalled).unwrap();
    assert_eq!(
        updated.records[updated.record(healthy_id).unwrap().unwrap()]
            .fields()
            .unwrap(),
        fields
    );
    assert!(
        !profile
            .recorded_source_ids()
            .unwrap()
            .contains(&deleted.source_id)
    );

    let rename = ChangeRequest::Rename {
        source_id: fixture.desired.source_id.clone(),
        old_title: "My Steam Name".into(),
        title: "Reviewed Name".into(),
    };
    let review = profile.preview(std::slice::from_ref(&rename)).unwrap();
    shortcuts::set(&mut fields, "AppName", Value::Text("Changed Again".into()));
    let mut edited = updated;
    edited.records[1].value = Value::Object(fields);
    let bytes = write_document(profile, &edited);
    assert!(profile.apply_with(&review, &closed).is_err());
    let stale = profile.preview(&[rename]).unwrap();
    assert_eq!(
        stale.blocked_shortcuts().collect::<Vec<_>>(),
        [&fixture.desired.source_id]
    );
    assert_eq!(fs::read(Target::Shortcuts.path(profile)).unwrap(), bytes);
}

#[test]
fn a_duplicate_launch_marker_blocks_its_binding_but_preserves_other_records() {
    let fixture = fixture();
    let profile = &fixture.profile;
    let initial = upsert(&fixture);
    profile.apply_with(&initial, &closed).unwrap();
    let mut document = read_document(profile);
    document
        .add(vec![
            Field::new("appid", Value::Int(initial.changes()[0].app_id ^ 1)),
            Field::new("AppName", Value::Text("Duplicate marker".into())),
            Field::new(
                "LaunchOptions",
                Value::Text(format!("--launch {}", fixture.desired.token)),
            ),
        ])
        .unwrap();
    let bytes = write_document(profile, &document);
    let plan = profile
        .preview(&[ChangeRequest::RefreshStatusTag {
            source_id: fixture.desired.source_id.clone(),
            status: InstallStatus::NotInstalled,
        }])
        .unwrap();
    assert_eq!(
        plan.blocked_shortcuts().collect::<Vec<_>>(),
        [&fixture.desired.source_id]
    );
    assert_eq!(profile.apply_with(&plan, &closed).unwrap().files_changed, 0);
    assert_eq!(fs::read(Target::Shortcuts.path(profile)).unwrap(), bytes);
}

#[test]
fn interrupted_sync2steam_removal_is_reserved_for_recovery() {
    let fixture = fixture();
    let profile = &fixture.profile;
    profile.apply_with(&upsert(&fixture), &closed).unwrap();
    let ledger = Target::Ledger.path(profile);
    let before = fs::read(&ledger).unwrap();
    let plan = profile
        .preview(&[ChangeRequest::Remove {
            source_id: fixture.desired.source_id.clone(),
        }])
        .unwrap();
    let stop_after_vdf = || {
        if read_document(profile).records.is_empty() {
            Err(io::ErrorKind::WouldBlock.into())
        } else {
            Ok(())
        }
    };
    assert!(profile.apply_with(&plan, &stop_after_vdf).is_err());
    assert!(profile.pending_recovery().unwrap());
    assert!(!profile.library_shortcuts().unwrap().1);
    assert!(profile.verified_managed().is_err());
    assert!(profile.reconcile_removed_with(&closed).is_err());
    assert_eq!(fs::read(&ledger).unwrap(), before);
    let recovery = profile.preview_recovery().unwrap().unwrap();
    profile.recover_with(&recovery, &closed).unwrap();
    assert_eq!(profile.verified_managed().unwrap().len(), 1);
}

#[test]
fn moved_marker_and_reused_app_id_do_not_confirm_deletion() {
    let fixture = fixture();
    let profile = &fixture.profile;
    let plan = upsert(&fixture);
    let app_id = plan.changes()[0].app_id;
    profile.apply_with(&plan, &closed).unwrap();
    let ledger = Target::Ledger.path(profile);
    let original = fs::read(&ledger).unwrap();

    let mut moved = read_document(profile);
    let Value::Object(fields) = &mut moved.records[0].value else {
        panic!("expected a shortcut object");
    };
    shortcuts::set(fields, "appid", Value::Int(app_id ^ 1));
    write_document(profile, &moved);
    assert_eq!(
        profile.shortcut_resolutions().unwrap()[&fixture.desired.source_id],
        crate::ShortcutResolution::Ambiguous
    );
    assert!(profile.verified_managed().is_err());
    assert!(profile.reconcile_removed_with(&closed).is_err());
    assert_eq!(fs::read(&ledger).unwrap(), original);

    let mut reused = Document::read(None).unwrap();
    reused
        .add(vec![
            Field::new("appid", Value::Int(app_id)),
            Field::new("appname", Value::Text("Personal shortcut".into())),
        ])
        .unwrap();
    write_document(profile, &reused);
    assert_eq!(
        profile.shortcut_resolutions().unwrap()[&fixture.desired.source_id],
        crate::ShortcutResolution::Ambiguous
    );
    assert!(profile.verified_managed().is_err());
    assert!(profile.reconcile_removed_with(&closed).is_err());
    assert_eq!(fs::read(ledger).unwrap(), original);
}

#[test]
fn reconciliation_requires_closed_steam_and_revalidates_after_taking_the_lock() {
    let fixture = fixture();
    let profile = &fixture.profile;
    profile.apply_with(&upsert(&fixture), &closed).unwrap();
    let shortcuts = Target::Shortcuts.path(profile);
    let populated = fs::read(&shortcuts).unwrap();
    let ledger = Target::Ledger.path(profile);
    let original = fs::read(&ledger).unwrap();
    let empty = write_document(profile, &Document::read(None).unwrap());

    let open = || Err(io::Error::other("fixture Steam is open"));
    assert!(profile.reconcile_removed_with(&open).is_err());
    assert_eq!(fs::read(&ledger).unwrap(), original);
    assert_eq!(fs::read(&shortcuts).unwrap(), empty);

    let fence_calls = Cell::new(0);
    let reappeared = || {
        let calls = fence_calls.get() + 1;
        fence_calls.set(calls);
        if calls == 2 {
            fs::write(&shortcuts, &populated)?;
        }
        Ok(())
    };
    let outcome = profile.reconcile_removed_with(&reappeared);
    assert!(fence_calls.get() >= 2);
    assert!(!matches!(outcome, Ok(outcome) if outcome.files_changed != 0));
    assert_eq!(fs::read(&ledger).unwrap(), original);
    assert_eq!(fs::read(&shortcuts).unwrap(), populated);
    assert_eq!(profile.verified_managed().unwrap().len(), 1);
}
