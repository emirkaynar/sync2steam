use super::*;
use crate::{ShortcutCollectionError, ShortcutCollectionScope};
use serde_json::{Value as Json, from_slice, from_str, json, to_vec};

fn entries(profile: &ManagedProfile) -> BTreeMap<String, Json> {
    from_slice::<Vec<_>>(&fs::read(Target::CollectionNamespace(7).path(profile)).unwrap())
        .unwrap()
        .into_iter()
        .collect()
}

fn members(envelope: &Json) -> Json {
    let payload: Json = from_str(envelope["value"].as_str().unwrap()).unwrap();
    payload["added"].clone()
}

#[test]
fn reviewed_rename_preserves_identity_and_rejects_title_conflicts() {
    let fixture = fixture();
    let profile = &fixture.profile;
    seed_collection_namespace(profile);
    foreign_record(profile, "Already used");
    let names = ShortcutCollectionNames::default();
    let initial = profile
        .preview_add_remove(
            &[ChangeRequest::Upsert(fixture.desired.clone())],
            false,
            &names,
        )
        .unwrap();
    profile.apply_with(&initial, &closed).unwrap();
    let binding = profile.verified_managed().unwrap().pop().unwrap();
    let before_collections = entries(profile);
    let request = |old: &str, title: &str| ChangeRequest::Rename {
        source_id: binding.source_id.clone(),
        old_title: old.into(),
        title: title.into(),
    };
    for request in [
        request(&binding.title, "already USED"),
        request(&binding.title, "Invalid\nname"),
    ] {
        assert!(
            profile
                .preview_add_remove(&[request], false, &names)
                .is_err()
        );
    }
    let stale = profile
        .preview_add_remove(&[request("Stale name", "New name")], false, &names)
        .unwrap();
    assert_eq!(
        stale.blocked_shortcuts().collect::<Vec<_>>(),
        [binding.source_id.as_str()]
    );
    assert!(stale.changes().is_empty());
    let mut expected = binding.clone();
    expected.title = "Renamed game".into();
    let plan = profile
        .preview_add_remove(&[request(&binding.title, &expected.title)], false, &names)
        .unwrap();
    assert_eq!(plan.changes()[0].kind, ChangeKind::Update);
    assert_eq!(plan.changes()[0].app_id, binding.app_id);
    assert_eq!(plan.changes()[0].artwork_changes, 0);
    assert!(plan.collection_changes().is_empty());
    let running = || Err(io::Error::from(io::ErrorKind::WouldBlock));
    assert!(profile.apply_with(&plan, &running).is_err());
    profile.apply_with(&plan, &closed).unwrap();
    assert_eq!(profile.verified_managed().unwrap(), [expected]);
    assert_eq!(entries(profile), before_collections);
}

#[test]
fn add_remove_renames_existing_epic_and_preserves_legacy_and_manual_collection_data() {
    let fixture = fixture();
    let profile = &fixture.profile;
    seed_collection_namespace(profile);
    let initial = upsert(&fixture);
    let removed_id = initial.changes()[0].app_id;
    profile.apply_with(&initial, &closed).unwrap();
    let legacy = profile
        .review_collection_write(&CollectionNames::default(), &BTreeMap::new())
        .unwrap();
    let epic_key = format!(
        "user-collections.{}",
        legacy.changes()[2].id.as_ref().unwrap()
    );
    profile
        .apply_collection_write_with(&legacy, &BTreeMap::new(), &closed)
        .unwrap();
    let mut before = entries(profile);
    let epic = before.get_mut(&epic_key).unwrap();
    let mut payload: Json = from_str(epic["value"].as_str().unwrap()).unwrap();
    payload["added"] = json!([removed_id, 88]);
    epic["value"] = json!(payload.to_string());
    fs::write(
        Target::CollectionNamespace(7).path(profile),
        to_vec(&before.iter().collect::<Vec<_>>()).unwrap(),
    )
    .unwrap();

    let mut added = fixture.desired.clone();
    added.source_id = "epic:namespace:another:artifact".into();
    added.title = "Another synthetic game".into();
    added.token = "abcd_0123456789abce".into();
    let names = ShortcutCollectionNames::default();
    let review = profile
        .preview_add_remove_with_collection_intent(
            &[
                ChangeRequest::Upsert(added),
                ChangeRequest::Remove {
                    source_id: fixture.desired.source_id.clone(),
                },
            ],
            false,
            &names,
            &crate::ShortcutCollectionIntent {
                rename: BTreeSet::from([crate::ShortcutCollectionScope::Store("epic".into())]),
                ..Default::default()
            },
        )
        .unwrap();
    let added_id = review.changes()[0].app_id;
    let [epic, aggregate] = review.collection_changes() else {
        panic!("expected Epic and aggregate");
    };
    assert_eq!(
        epic_key,
        format!("user-collections.{}", epic.id.as_ref().unwrap())
    );
    assert_eq!(epic.name, "Epic ·");
    assert_eq!(epic.removed, BTreeSet::from([removed_id]));
    assert_eq!(aggregate.name, "S2S ·");
    let aggregate_key = format!("user-collections.{}", aggregate.id.as_ref().unwrap());
    profile.apply_with(&review, &closed).unwrap();
    let after = entries(profile);
    assert_eq!(members(&after[&epic_key]), json!([88, added_id]));
    assert_eq!(members(&after[&aggregate_key]), json!([added_id]));
    for (key, envelope) in &before {
        if key != &epic_key {
            assert_eq!(envelope, &after[key]);
        }
    }

    let rename = ShortcutCollectionNames {
        stores: BTreeMap::from([("epic".into(), "My Epic Games".into())]),
        aggregate: Some("My S2S Games".into()),
        links: BTreeMap::new(),
    };
    let no_shortcuts = profile.preview_add_remove(&[], false, &rename).unwrap();
    assert!(no_shortcuts.files().is_empty());
    let removal = profile
        .preview_add_remove_with_collection_intent(
            &[ChangeRequest::Remove {
                source_id: "epic:namespace:another:artifact".into(),
            }],
            false,
            &rename,
            &crate::ShortcutCollectionIntent {
                rename: BTreeSet::from([
                    crate::ShortcutCollectionScope::Store("epic".into()),
                    crate::ShortcutCollectionScope::Aggregate,
                ]),
                ..Default::default()
            },
        )
        .unwrap();
    profile.apply_with(&removal, &closed).unwrap();
    let renamed = entries(profile);
    assert_eq!(members(&renamed[&epic_key]), json!([88]));
    assert_eq!(members(&renamed[&aggregate_key]), json!([]));
    assert!(
        renamed[&epic_key]["value"]
            .as_str()
            .unwrap()
            .contains("My Epic Games")
    );
    assert!(
        renamed[&aggregate_key]["value"]
            .as_str()
            .unwrap()
            .contains("My S2S Games")
    );
}

#[test]
fn add_remove_applies_shortcuts_without_a_proven_collection_namespace() {
    let fixture = fixture();
    let profile = &fixture.profile;
    let plan = profile
        .preview_add_remove(
            &[ChangeRequest::Upsert(fixture.desired.clone())],
            false,
            &ShortcutCollectionNames::default(),
        )
        .unwrap();
    assert!(plan.collection_changes().is_empty());
    assert_eq!(plan.warnings().len(), 1);
    profile.apply_with(&plan, &closed).unwrap();
    assert_eq!(profile.verified_managed().unwrap().len(), 1);
    assert!(!profile.config.join("cloudstorage").exists());
}

#[test]
fn linked_groups_use_the_existing_shortcut_in_each_store_collection() {
    for (anchor, alternate) in [
        ("epic:fixture:one:app", "gog:123"),
        ("gog:123", "epic:fixture:one:app"),
    ] {
        let fixture = fixture();
        let profile = &fixture.profile;
        seed_collection_namespace(profile);
        let mut owned = fixture.desired.clone();
        owned.source_id = anchor.into();
        let initial = profile.preview(&[ChangeRequest::Upsert(owned)]).unwrap();
        let linked_app = initial.changes()[0].app_id;
        profile.apply_with(&initial, &closed).unwrap();

        let mut extra = fixture.desired.clone();
        extra.source_id = "future-store:an-opaque-release".into();
        extra.title = "Synthetic game from another store".into();
        extra.token = "abcd_0123456789abce".into();
        let names = ShortcutCollectionNames {
            stores: BTreeMap::from([
                ("epic".into(), "Epic ·".into()),
                ("gog".into(), "GOG ·".into()),
                ("future-store".into(), "Future store ·".into()),
            ]),
            links: BTreeMap::from([(anchor.into(), BTreeSet::from([alternate.into()]))]),
            ..ShortcutCollectionNames::default()
        };
        let additions = profile
            .preview_add_remove(&[ChangeRequest::Upsert(extra.clone())], false, &names)
            .unwrap();
        let extra_app = additions.changes()[0].app_id;
        let membership = additions
            .collection_changes()
            .iter()
            .map(|change| (change.name.as_str(), change.added.clone()))
            .collect::<BTreeMap<_, _>>();
        assert_eq!(membership["Epic ·"], BTreeSet::from([linked_app]));
        assert_eq!(membership["GOG ·"], BTreeSet::from([linked_app]));
        assert_eq!(membership["Future store ·"], BTreeSet::from([extra_app]));
        assert_eq!(membership["S2S ·"], BTreeSet::from([linked_app, extra_app]));
        profile.apply_with(&additions, &closed).unwrap();

        let mut unlinked = names;
        unlinked.links.clear();
        let removal = profile
            .preview_add_remove(
                &[ChangeRequest::Remove {
                    source_id: extra.source_id,
                }],
                false,
                &unlinked,
            )
            .unwrap();
        let removed = removal
            .collection_changes()
            .iter()
            .map(|change| (change.name.as_str(), change.removed.clone()))
            .collect::<BTreeMap<_, _>>();
        let (keep, drop) = if anchor.starts_with("epic:") {
            ("Epic ·", "GOG ·")
        } else {
            ("GOG ·", "Epic ·")
        };
        assert!(!removed.contains_key(keep));
        assert_eq!(removed[drop], BTreeSet::from([linked_app]));
        assert_eq!(removed["Future store ·"], BTreeSet::from([extra_app]));
        assert_eq!(removed["S2S ·"], BTreeSet::from([extra_app]));
        profile.apply_with(&removal, &closed).unwrap();
        assert_eq!(profile.verified_managed().unwrap()[0].app_id, linked_app);
    }
}

#[test]
fn missing_namespace_allows_shortcuts_and_conflicting_collection_can_be_explicitly_skipped() {
    let fixture = fixture();
    let profile = &fixture.profile;
    let requests = [ChangeRequest::Upsert(fixture.desired.clone())];
    let names = ShortcutCollectionNames {
        stores: BTreeMap::from([("epic".into(), "personal".into())]),
        ..ShortcutCollectionNames::default()
    };
    let fallback = profile
        .preview_add_remove(&requests, false, &names)
        .unwrap();
    assert!(fallback.collection_changes().is_empty());
    assert_eq!(fallback.warnings().len(), 1);
    seed_collection_namespace(profile);
    assert!(profile.apply_with(&fallback, &closed).is_err());
    assert!(!Target::Shortcuts.path(profile).exists());

    let error = profile
        .preview_add_remove(&requests, false, &names)
        .unwrap_err();
    let collection = error
        .get_ref()
        .unwrap()
        .downcast_ref::<ShortcutCollectionError>()
        .unwrap();
    assert_eq!(
        collection.scope,
        ShortcutCollectionScope::Store("epic".into())
    );
    let skip = ShortcutCollectionNames {
        stores: BTreeMap::new(),
        ..names
    };
    let retry = profile.preview_add_remove(&requests, false, &skip).unwrap();
    assert_eq!(retry.collection_changes().len(), 1);
    assert_eq!(retry.collection_changes()[0].name, "S2S ·");
    profile.apply_with(&retry, &closed).unwrap();

    let shortcuts = Target::Shortcuts.path(profile);
    let mut document = Document::read(Some(&fs::read(&shortcuts).unwrap())).unwrap();
    let mut fields = document.records[0].fields().unwrap().to_vec();
    shortcuts::set(
        &mut fields,
        "AppName",
        Value::Text("Changed manually".into()),
    );
    document.records[0].value = Value::Object(fields);
    fs::write(&shortcuts, document.encode().unwrap()).unwrap();
    let error = profile
        .preview_add_remove(
            &[ChangeRequest::Remove {
                source_id: fixture.desired.source_id.clone(),
            }],
            false,
            &skip,
        )
        .unwrap_err();
    assert!(!error.get_ref().unwrap().is::<ShortcutCollectionError>());
}

#[test]
fn direct_artwork_keeps_shortcuts_and_collections_and_pending_icons_require_add_remove() {
    let fixture = fixture();
    let profile = &fixture.profile;
    seed_collection_namespace(profile);
    let names = ShortcutCollectionNames::default();
    let initial = profile
        .preview_add_remove(
            &[ChangeRequest::Upsert(fixture.desired.clone())],
            false,
            &names,
        )
        .unwrap();
    let app_id = initial.changes()[0].app_id;
    profile.apply_with(&initial, &closed).unwrap();
    let collections_before = entries(profile);
    let shortcuts = Target::Shortcuts.path(profile);
    let shortcuts_before = fs::read(&shortcuts).unwrap();
    let portrait = image(ImageFormat::Png, [30, 120, 230]);
    let artwork = ChangeRequest::RefreshArtwork {
        source_id: fixture.desired.source_id.clone(),
        artwork: vec![Artwork::from_bytes(ArtworkSlot::Portrait, portrait.clone()).unwrap()],
    };
    let direct = profile.preview_artwork_only(&[artwork], false).unwrap();
    profile.apply_with(&direct, &closed).unwrap();
    assert_eq!(fs::read(&shortcuts).unwrap(), shortcuts_before);
    assert_eq!(entries(profile), collections_before);
    let portrait_target = Target::Art {
        app_id,
        slot: ArtworkSlot::Portrait,
    };
    assert_eq!(fs::read(portrait_target.path(profile)).unwrap(), portrait);

    let icon = image(ImageFormat::Png, [230, 120, 30]);
    let pending = ChangeRequest::RefreshArtwork {
        source_id: fixture.desired.source_id.clone(),
        artwork: vec![Artwork::from_bytes(ArtworkSlot::Icon, icon.clone()).unwrap()],
    };
    assert!(
        profile
            .preview_artwork_only(std::slice::from_ref(&pending), false)
            .is_err()
    );
    assert!(
        profile
            .preview_add_remove(std::slice::from_ref(&pending), false, &names)
            .is_err()
    );
    let mut added = fixture.desired.clone();
    added.source_id = "epic:namespace:another:artifact".into();
    added.title = "Another synthetic game".into();
    added.token = "abcd_0123456789abce".into();
    let combined = profile
        .preview_add_remove(&[ChangeRequest::Upsert(added), pending], false, &names)
        .unwrap();
    profile.apply_with(&combined, &closed).unwrap();
    let document = Document::read(Some(&fs::read(&shortcuts).unwrap())).unwrap();
    let position = document.record(app_id).unwrap().unwrap();
    let fields = document.records[position].fields().unwrap();
    let icon_target = Target::Art {
        app_id,
        slot: ArtworkSlot::Icon,
    }
    .path(profile);
    let steam_icon_path = path_text(&icon_target).unwrap();
    assert_eq!(
        shortcuts::text(fields, "icon").unwrap(),
        Some(steam_icon_path.as_str())
    );
    assert_eq!(fs::read(icon_target).unwrap(), icon);
    assert_eq!(fs::read(portrait_target.path(profile)).unwrap(), portrait);
}
