use super::*;
use crate::{
    ShortcutCollectionError, ShortcutCollectionIntent, ShortcutCollectionIssue,
    ShortcutCollectionScope,
};
use serde_json::{Value as Json, json};

fn requests(fixture: &Fixture, games: impl IntoIterator<Item = u32>) -> Vec<ChangeRequest> {
    let portrait = Artwork::from_bytes(
        ArtworkSlot::Portrait,
        image(ImageFormat::Png, [40, 80, 120]),
    )
    .unwrap();
    games
        .into_iter()
        .map(|i| {
            let mut game = fixture.desired.clone();
            game.source_id = if (18..25).contains(&i) {
                format!("gog:{i}")
            } else {
                format!("epic:namespace:catalog:artifact{i}")
            };
            game.title = format!("Fixture game {i}");
            game.token = format!("abcd_{i:012x}");
            game.artwork.push(portrait.clone());
            ChangeRequest::Upsert(game)
        })
        .collect()
}

fn mutate_collection(profile: &ManagedProfile, id: &str, edit: impl FnOnce(&mut Json, &mut Json)) {
    let path = Target::CollectionNamespace(7).path(profile);
    let mut namespace: Vec<(String, Json)> =
        serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let envelope = &mut namespace
        .iter_mut()
        .find(|(key, _)| key == &format!("user-collections.{id}"))
        .unwrap()
        .1;
    let mut payload: Json = serde_json::from_str(envelope["value"].as_str().unwrap()).unwrap();
    edit(envelope, &mut payload);
    envelope["value"] = json!(payload.to_string());
    fs::write(path, serde_json::to_vec(&namespace).unwrap()).unwrap();
}

fn group<'a>(
    plan: &'a Plan,
    scope: &ShortcutCollectionScope,
) -> &'a crate::ShortcutCollectionReview {
    plan.collection_groups()
        .iter()
        .find(|group| group.scope == *scope)
        .unwrap()
}

#[test]
fn repairs_empty_groups_with_missing_shortcut_and_projected_linked_adds() {
    let fixture = fixture();
    let profile = &fixture.profile;
    seed_collection_namespace(profile);
    let gog = ShortcutCollectionScope::Store("gog".into());
    let epic = ShortcutCollectionScope::Store("epic".into());
    let aggregate = ShortcutCollectionScope::Aggregate;
    let mut names = ShortcutCollectionNames::default();
    names.stores.insert("gog".into(), "GOG ·".into());
    let initial = profile
        .preview_add_remove(&requests(&fixture, 0..25), false, &names)
        .unwrap();
    profile.apply_with(&initial, &closed).unwrap();

    let deleted = initial.changes()[0].app_id;
    let shortcuts = Target::Shortcuts.path(profile);
    let mut document = Document::read(Some(&fs::read(&shortcuts).unwrap())).unwrap();
    document
        .records
        .remove(document.record(deleted).unwrap().unwrap());
    fs::write(&shortcuts, document.encode().unwrap()).unwrap();
    for scope in [&epic, &aggregate] {
        mutate_collection(profile, &group(&initial, scope).id, |_, payload| {
            payload["added"] = json!([42]);
        });
    }
    let ledger = profile
        .ledger(
            transaction::read(profile, &Target::Ledger)
                .unwrap()
                .as_ref(),
        )
        .unwrap();
    let namespace = crate::collections::Namespace::read(&profile.config).unwrap();
    let (_, _, data) = crate::collections::Namespace::read_with_files(&profile.config).unwrap();
    assert!(
        crate::collections::Namespace::verify_rollback_preimage(
            namespace.id,
            &data.bytes,
            ledger.collections.as_ref().unwrap(),
        )
        .is_err()
    );

    names.links.insert(
        "epic:namespace:catalog:artifact25".into(),
        BTreeSet::from(["gog:999".into()]),
    );
    let repair = profile
        .preview_add_remove(&requests(&fixture, 25..28), false, &names)
        .unwrap();
    assert_eq!(repair.changes().len(), 3);
    assert_eq!(group(&repair, &epic).added.len(), 20);
    assert_eq!(group(&repair, &aggregate).added.len(), 27);
    assert_eq!(group(&repair, &gog).added.len(), 1);
    assert_eq!(group(&repair, &aggregate).retired, 1);
    assert_eq!(group(&repair, &aggregate).manual_preserved, 1);
    assert_eq!(group(&repair, &epic).manual_preserved, 1);
    assert!(
        repair
            .collection_groups()
            .iter()
            .all(|group| { !group.added.contains(&deleted) && group.removed.is_empty() })
    );
    profile.apply_with(&repair, &closed).unwrap();
    let second = profile.preview_add_remove(&[], false, &names).unwrap();
    assert!(second.files().is_empty());
}

#[test]
fn retires_obsolete_absent_member_and_adopts_live_metadata_without_steam_write() {
    let fixture = fixture();
    let profile = &fixture.profile;
    seed_collection_namespace(profile);
    let epic = ShortcutCollectionScope::Store("epic".into());
    let names = ShortcutCollectionNames {
        aggregate: None,
        ..Default::default()
    };
    let initial = profile
        .preview_add_remove(&requests(&fixture, [0]), false, &names)
        .unwrap();
    let id = group(&initial, &epic).id.clone();
    profile.apply_with(&initial, &closed).unwrap();

    let shortcuts = Target::Shortcuts.path(profile);
    fs::write(&shortcuts, Document::read(None).unwrap().encode().unwrap()).unwrap();
    mutate_collection(profile, &id, |envelope, payload| {
        payload["added"] = json!([42]);
        payload["name"] = json!("Steam rename");
        payload["removed"] = json!([43]);
        payload["favorite"] = json!(true);
        envelope["custom"] = json!({"keep": true});
    });
    let steam_paths = [
        shortcuts,
        Target::CollectionNamespace(7).path(profile),
        Target::CollectionModified(7).path(profile),
        Target::CollectionIndex.path(profile),
    ];
    let steam_bytes = steam_paths.each_ref().map(|path| fs::read(path).unwrap());
    let repair = profile.preview_add_remove(&[], false, &names).unwrap();
    let planned = group(&repair, &epic);
    assert_eq!(planned.name, "Steam rename");
    assert_eq!(planned.retired, 1);
    assert_eq!(planned.manual_preserved, 1);
    assert_eq!(repair.files(), [Target::Ledger.label()]);
    profile.apply_with(&repair, &closed).unwrap();
    assert_eq!(
        steam_paths.each_ref().map(|path| fs::read(path).unwrap()),
        steam_bytes
    );
    assert!(
        profile
            .preview_add_remove(&[], false, &names)
            .unwrap()
            .files()
            .is_empty()
    );

    let intent = ShortcutCollectionIntent {
        rename: BTreeSet::from([epic.clone()]),
        ..Default::default()
    };
    let rename = profile
        .preview_add_remove_with_collection_intent(&[], false, &names, &intent)
        .unwrap();
    assert_eq!(group(&rename, &epic).name, names.stores["epic"]);
    mutate_collection(profile, &id, |_, payload| {
        payload["favorite"] = json!(false);
    });
    assert!(profile.apply_with(&rename, &closed).is_err());
    let rename = profile
        .preview_add_remove_with_collection_intent(&[], false, &names, &intent)
        .unwrap();
    profile.apply_with(&rename, &closed).unwrap();
    let namespace: Vec<(String, Json)> =
        serde_json::from_slice(&fs::read(Target::CollectionNamespace(7).path(profile)).unwrap())
            .unwrap();
    let (_, envelope) = namespace
        .iter()
        .find(|(key, _)| key.ends_with(&id))
        .unwrap();
    let payload: Json = serde_json::from_str(envelope["value"].as_str().unwrap()).unwrap();
    assert_eq!(envelope["custom"], json!({"keep": true}));
    assert_eq!(payload["favorite"], json!(false));
    assert_eq!(payload["removed"], json!([43]));
    assert_eq!(payload["added"], json!([42]));
}

#[test]
fn distinguishes_removal_conflicts_tombstones_and_proven_missing_groups() {
    let fixture = fixture();
    let profile = &fixture.profile;
    seed_collection_namespace(profile);
    let names = ShortcutCollectionNames::default();
    let epic = ShortcutCollectionScope::Store("epic".into());
    let initial = profile
        .preview_add_remove(&requests(&fixture, [0]), false, &names)
        .unwrap();
    let id = group(&initial, &epic).id.clone();
    let member = initial.changes()[0].app_id;
    profile.apply_with(&initial, &closed).unwrap();
    let reason = |error: &io::Error| {
        let scoped = error
            .get_ref()
            .unwrap()
            .downcast_ref::<ShortcutCollectionError>()
            .unwrap();
        assert_eq!(scoped.scope, epic);
        scoped.reason()
    };
    let refresh = || {
        profile
            .preview_add_remove(&[], false, &names)
            .err()
            .unwrap()
    };
    mutate_collection(profile, &id, |_, payload| {
        payload["filterSpec"] = json!({"filter": "fixture"});
    });
    assert_eq!(reason(&refresh()), ShortcutCollectionIssue::Unsupported);
    mutate_collection(profile, &id, |_, payload| {
        payload.as_object_mut().unwrap().remove("filterSpec");
        payload["added"] = json!([member, member]);
    });
    assert_eq!(reason(&refresh()), ShortcutCollectionIssue::Ambiguous);
    mutate_collection(profile, &id, |_, payload| {
        payload["added"] = json!([]);
        payload["removed"] = json!([member]);
    });
    assert_eq!(reason(&refresh()), ShortcutCollectionIssue::RemovalConflict);
    let mut skip = names.clone();
    skip.stores.remove("epic");
    assert!(
        profile
            .preview_add_remove(&[], false, &skip)
            .unwrap()
            .files()
            .is_empty()
    );

    let intent = ShortcutCollectionIntent {
        recreate: BTreeSet::from([epic.clone()]),
        ..Default::default()
    };
    mutate_collection(profile, &id, |envelope, _| {
        envelope["is_deleted"] = json!(true)
    });
    let recreate =
        || profile.preview_add_remove_with_collection_intent(&[], false, &names, &intent);
    assert_eq!(
        reason(&recreate().err().unwrap()),
        ShortcutCollectionIssue::Tombstoned
    );
    let path = Target::CollectionNamespace(7).path(profile);
    let mut rows: Vec<(String, Json)> = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    rows.retain(|(key, _)| key != &format!("user-collections.{id}"));
    let mut collision = rows.clone();
    let foreign = "user-collections.foreign";
    collision.push((
        foreign.into(),
        json!({
            "key": foreign, "version": "1", "value": json!({
                "id": "foreign", "name": names.stores["epic"], "added": [], "removed": []
            }).to_string()
        }),
    ));
    fs::write(&path, serde_json::to_vec(&collision).unwrap()).unwrap();
    assert_eq!(reason(&refresh()), ShortcutCollectionIssue::NameCollision);
    fs::write(path, serde_json::to_vec(&rows).unwrap()).unwrap();
    assert_eq!(reason(&refresh()), ShortcutCollectionIssue::Missing);
    let recreation = recreate().unwrap();
    assert_eq!(group(&recreation, &epic).added, BTreeSet::from([member]));
    profile.apply_with(&recreation, &closed).unwrap();
    assert!(
        profile
            .preview_add_remove(&[], false, &names)
            .unwrap()
            .files()
            .is_empty()
    );
}
