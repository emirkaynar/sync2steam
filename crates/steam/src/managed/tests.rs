use std::{cell::Cell, collections::BTreeSet, fs, io::Cursor};

use image::{DynamicImage, ImageFormat, Rgb, RgbImage};

use super::*;
use crate::{
    CollectionNames, Installation, ShortcutCollectionNames,
    artwork::ArtworkSlot,
    shortcuts::{self, Document, Field, Value},
};

mod backup_rollback;
mod collection_repair;
mod reclaim;
mod simple_apply;
mod steam_deletions;

struct Fixture {
    _directory: tempfile::TempDir,
    root: PathBuf,
    state: PathBuf,
    profile: ManagedProfile,
    desired: DesiredShortcut,
}

fn fixture() -> Fixture {
    let fixture_root = std::env::var_os("SYNC2STEAM_TEST_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::current_dir().unwrap());
    fixture_at(fixture_root)
}

fn fixture_at(fixture_root: PathBuf) -> Fixture {
    fs::create_dir_all(&fixture_root).unwrap();
    let directory = tempfile::tempdir_in(fixture_root).unwrap();
    let root = directory.path().join("Synthetic Steam");
    let state = directory.path().join("Application State");
    fs::create_dir_all(root.join("userdata/130013/config")).unwrap();
    fs::create_dir_all(root.join("userdata/130014/config")).unwrap();
    fs::write(root.join("steam.exe"), b"fixture only").unwrap();
    let dispatcher = directory.path().join("Dépêche moi.exe");
    fs::write(&dispatcher, b"fixture only").unwrap();
    let install = Installation::open(&root).unwrap();
    let profile = install.planner(130013, &state).unwrap();
    let desired = DesiredShortcut {
        source_id: "epic:namespace:catalog:artifact".into(),
        title: "Synthetic Game".into(),
        dispatcher,
        token: "abcd_0123456789abcd".into(),
        status: InstallStatus::Installed,
        retain_portrait_mode: false,
        artwork: Vec::new(),
    };
    Fixture {
        _directory: directory,
        root,
        state,
        profile,
        desired,
    }
}

fn closed() -> io::Result<()> {
    Ok(())
}

fn image(format: ImageFormat, color: [u8; 3]) -> Vec<u8> {
    let mut bytes = Cursor::new(Vec::new());
    let image = DynamicImage::ImageRgb8(RgbImage::from_pixel(8, 8, Rgb(color)));
    image.write_to(&mut bytes, format).unwrap();
    bytes.into_inner()
}

fn upsert(fixture: &Fixture) -> Plan {
    fixture
        .profile
        .preview(&[ChangeRequest::Upsert(fixture.desired.clone())])
        .unwrap()
}

fn foreign_record(profile: &ManagedProfile, title: &str) -> Vec<u8> {
    let mut document = Document::read(None).unwrap();
    document
        .add(vec![
            Field::new("appid", Value::Int(0xf102_0304)),
            Field::new("aPpNaMe", Value::Text(title.into())),
            Field::new(
                "unfamiliar",
                Value::Object(vec![Field::new("field", Value::Int(42))]),
            ),
            Field::new(
                "Tags",
                Value::Object(vec![Field::new("17", Value::Text("private tag".into()))]),
            ),
        ])
        .unwrap();
    let bytes = document.encode().unwrap();
    fs::write(Target::Shortcuts.path(profile), &bytes).unwrap();
    bytes
}

#[test]
fn collection_write_updates_owned_groups_and_recovers_an_interruption() {
    let fixture = fixture();
    let profile = &fixture.profile;
    let shortcut_plan = upsert(&fixture);
    profile.apply_with(&shortcut_plan, &closed).unwrap();
    let app_id = shortcut_plan.changes()[0].app_id;
    let shortcuts = fs::read(Target::Shortcuts.path(profile)).unwrap();
    let directory = profile.config.join("cloudstorage");
    fs::create_dir(&directory).unwrap();
    let namespace = Target::CollectionNamespace(7).path(profile);
    let index = Target::CollectionIndex.path(profile);
    let dirty = Target::CollectionModified(7).path(profile);
    let manual = r#"{"key":"user-collections.manual", "version":"90","value":"{\"id\":\"manual\",\"name\":\"Personal\",\"added\":[42],\"removed\":[]}"}"#;
    let original = format!(r#"[["user-collections.manual",{manual}]]"#);
    fs::write(&namespace, &original).unwrap();
    fs::write(&index, br#"[[7,"21"],[3,"0"]]"#).unwrap();
    fs::write(&dirty, br#"["other.key"]"#).unwrap();
    let names = crate::CollectionNames::default();
    let mut confirmed =
        BTreeMap::from([(fixture.desired.source_id.as_str(), InstallStatus::Installed)]);
    let plan = profile.review_collection_write(&names, &confirmed).unwrap();
    assert_eq!(plan.files().len(), 4);
    let original_ledger = fs::read(Target::Ledger.path(profile)).unwrap();
    let refreshed_dirty = b"[\"other.key\",\"new.key\"]";
    fs::write(&dirty, refreshed_dirty).unwrap();
    assert!(
        profile
            .apply_collection_write_with(&plan, &confirmed, &closed)
            .is_err()
    );
    fs::write(&dirty, br#"["other.key"]"#).unwrap();
    let interrupted = || {
        if fs::read(&namespace)? != original.as_bytes() {
            return Err(io::Error::other("fixture interruption"));
        }
        Ok(())
    };
    assert!(
        profile
            .apply_collection_write_with(&plan, &confirmed, &interrupted)
            .is_err()
    );
    let review = profile.preview_recovery().unwrap().unwrap();
    assert_eq!(review.files().len(), 4);
    profile.recover_with(&review, &closed).unwrap();
    assert_eq!(fs::read_to_string(&namespace).unwrap(), original);
    assert_eq!(
        fs::read(Target::Ledger.path(profile)).unwrap(),
        original_ledger
    );

    let plan = profile.review_collection_write(&names, &confirmed).unwrap();
    assert_eq!(
        profile
            .apply_collection_write_with(&plan, &confirmed, &closed)
            .unwrap()
            .files_changed,
        4
    );
    let written = fs::read_to_string(&namespace).unwrap();
    assert!(written.contains(manual));
    assert_eq!(fs::read_to_string(&index).unwrap(), r#"[[7,"93"],[3,"0"]]"#);
    let uploaded: Vec<String> = serde_json::from_slice(&fs::read(&dirty).unwrap()).unwrap();
    assert_eq!(uploaded.len(), 4);
    assert_eq!(uploaded[0], "other.key");
    assert!(
        profile
            .review_collection_write(&names, &confirmed)
            .unwrap()
            .changes()
            .is_empty()
    );

    confirmed.insert(
        fixture.desired.source_id.as_str(),
        InstallStatus::NotInstalled,
    );
    let renamed = crate::CollectionNames {
        downloaded: "Ready".into(),
        ..names
    };
    let update = profile
        .review_collection_write(&renamed, &confirmed)
        .unwrap();
    assert_eq!(update.changes()[0].removed, BTreeSet::from([app_id]));
    assert_eq!(update.changes()[1].added, BTreeSet::from([app_id]));
    assert_eq!(update.files().len(), 3);
    profile
        .apply_collection_write_with(&update, &confirmed, &closed)
        .unwrap();
    assert!(
        profile
            .review_collection_write(&renamed, &confirmed)
            .unwrap()
            .changes()
            .is_empty()
    );
    assert_eq!(
        fs::read(Target::Shortcuts.path(profile)).unwrap(),
        shortcuts
    );
    assert!(profile.preview_restore().is_err());
    let ledger_file = Target::Ledger.path(profile);
    let mut ledger: serde_json::Value =
        serde_json::from_slice(&fs::read(&ledger_file).unwrap()).unwrap();
    let group = &mut ledger["collections"]["groups"]["Downloaded"];
    group["id"] = serde_json::json!("manual");
    group["name"] = serde_json::json!("Personal");
    fs::write(ledger_file, serde_json::to_vec(&ledger).unwrap()).unwrap();
    let requested = crate::CollectionNames {
        downloaded: "Fresh name".into(),
        ..renamed
    };
    let refused = profile
        .review_collection_write(&requested, &confirmed)
        .err()
        .unwrap();
    assert!(refused.to_string().contains("ID does not match"));
}

#[test]
fn collection_preview_reads_only_the_selected_profile_and_verifies_shortcut_ownership() {
    let fixture = fixture();
    let profile = &fixture.profile;
    let plan = upsert(&fixture);
    profile.apply_with(&plan, &closed).unwrap();
    let app_id = plan.changes()[0].app_id;
    let directory = profile.config.join("cloudstorage");
    fs::create_dir(&directory).unwrap();
    fs::write(
        directory.join("cloud-storage-namespaces.json"),
        br#"[[1,"8000"],[7,"20"],[3,"0"]]"#,
    )
    .unwrap();
    let unrelated = directory.join("cloud-storage-namespace-1.json");
    let unrelated_content = br#"[["unrelated",{"key":"unrelated"}]]"#;
    fs::write(&unrelated, unrelated_content).unwrap();
    let namespace = directory.join("cloud-storage-namespace-7.json");
    let prior = br#"[["user-collections.manual",{"key":"user-collections.manual","value":"{\"id\":\"manual\",\"name\":\"Personal\",\"added\":[42],\"removed\":[]}"}]]"#;
    fs::write(&namespace, prior).unwrap();
    let shortcuts = Target::Shortcuts.path(profile);
    let shortcut_before = fs::read(&shortcuts).unwrap();
    let ownership = Target::Ledger.path(profile);
    let ledger_before = fs::read(&ownership).unwrap();

    let confirmed = BTreeMap::from([(
        fixture.desired.source_id.as_str(),
        InstallStatus::NotInstalled,
    )]);
    let names = crate::CollectionNames::default();
    let changes = profile.preview_collections(&names, &confirmed).unwrap();
    assert!(changes[0].added.is_empty());
    assert_eq!(changes[1].added, BTreeSet::from([app_id]));
    assert_eq!(changes[2].added, BTreeSet::from([app_id]));
    assert_eq!(fs::read(&namespace).unwrap(), prior);
    assert_eq!(fs::read(&shortcuts).unwrap(), shortcut_before);
    assert_eq!(fs::read(&ownership).unwrap(), ledger_before);
    let other = Installation::open(&fixture.root)
        .unwrap()
        .planner(130014, &fixture.state)
        .unwrap();
    assert!(other.preview_collections(&names, &confirmed).is_err());
    fs::write(&unrelated, prior).unwrap();
    assert!(
        profile
            .preview_collections(&names, &confirmed)
            .unwrap_err()
            .to_string()
            .contains("multiple Steam namespaces")
    );
    fs::write(&unrelated, unrelated_content).unwrap();
    fs::remove_file(shortcuts).unwrap();
    assert!(
        profile
            .preview_collections(&names, &confirmed)
            .unwrap_err()
            .to_string()
            .contains("previously managed shortcut is missing")
    );
}

#[test]
fn bulk_artwork_updates_owned_slots_and_preserves_shortcut_and_external_art() {
    let mut fixture = fixture();
    let profile = &fixture.profile;
    foreign_record(profile, "Other shortcut");
    fixture.desired.status = InstallStatus::NotInstalled;
    fixture.desired.artwork = vec![
        Artwork::from_bytes(
            ArtworkSlot::Portrait,
            image(ImageFormat::Png, [200, 50, 10]),
        )
        .unwrap(),
    ];
    let initial = profile
        .preview_with_portraits(&[ChangeRequest::Upsert(fixture.desired.clone())], true)
        .unwrap();
    profile.apply_with(&initial, &closed).unwrap();
    let id = initial.changes()[0].app_id;
    let vdf = Target::Shortcuts.path(profile);
    let initial_shortcuts = fs::read(&vdf).unwrap();
    let external_hero = Target::Art {
        app_id: id,
        slot: ArtworkSlot::Hero,
    }
    .path(profile);
    let external = image(ImageFormat::Png, [200, 180, 100]);
    fs::write(&external_hero, &external).unwrap();
    let new_color = image(ImageFormat::Png, [10, 20, 200]);
    let request = ChangeRequest::RefreshArtwork {
        source_id: fixture.desired.source_id.clone(),
        artwork: vec![
            Artwork::from_bytes(ArtworkSlot::Hero, image(ImageFormat::Png, [220, 40, 20])).unwrap(),
            Artwork::from_bytes(ArtworkSlot::Portrait, new_color.clone()).unwrap(),
        ],
    };
    let review = profile.preview(std::slice::from_ref(&request)).unwrap();
    assert_eq!(review.changes()[0].kind, ChangeKind::Update);
    assert_eq!(review.changes()[0].artwork_changes, 1);
    assert!(review.warnings()[0].contains("Kept the Steam Hero"));
    profile.apply_with(&review, &closed).unwrap();
    assert_eq!(fs::read(&vdf).unwrap(), initial_shortcuts);
    assert_eq!(fs::read(&external_hero).unwrap(), external);
    assert_eq!(
        fs::read(Target::OriginalPortrait { app_id: id }.path(profile)).unwrap(),
        new_color
    );
    assert!(profile.managed().unwrap()[0].grayscale_portrait);
    let repeated = profile.preview(&[request]).unwrap();
    assert_eq!(repeated.changes()[0].kind, ChangeKind::Unchanged);
    assert!(repeated.files().is_empty());
}

#[test]
fn reviewed_artwork_and_shortcuts_are_idempotent_recategorized_and_removed_without_touching_foreign_entries()
 {
    let mut fixture = fixture();
    let profile = &fixture.profile;
    let prior = foreign_record(profile, "Foreign name");
    fixture.desired.artwork = vec![
        Artwork::from_bytes(ArtworkSlot::Hero, image(ImageFormat::Jpeg, [220, 150, 16])).unwrap(),
    ];
    let plan = upsert(&fixture);
    assert_eq!(plan.changes()[0].kind, ChangeKind::Add);
    assert!(!fixture.state.exists());
    let id = plan.changes()[0].app_id;
    assert!(plan.changes()[0].dispatcher.ends_with("Dépêche moi.exe"));
    assert_eq!(profile.apply_with(&plan, &closed).unwrap().files_changed, 3);
    assert_eq!(
        profile.managed().unwrap()[0].source_id,
        fixture.desired.source_id
    );

    let hero = profile.config.join("grid").join(format!("{id}_hero.png"));
    assert_eq!(
        image::guess_format(&fs::read(&hero).unwrap()).unwrap(),
        ImageFormat::Png
    );
    let after = fs::read(Target::Shortcuts.path(profile)).unwrap();
    assert_eq!(&after[..prior.len() - 2], &prior[..prior.len() - 2]);
    let noop = upsert(&fixture);
    assert_eq!(noop.changes()[0].kind, ChangeKind::Unchanged);
    assert_eq!(profile.apply_with(&noop, &closed).unwrap().files_changed, 0);

    let mut document = Document::read(Some(&after)).unwrap();
    let position = document.record(id).unwrap().unwrap();
    let Value::Object(fields) = &mut document.records[position].value else {
        panic!("record")
    };
    shortcuts::append_tag(fields, "My collection tag").unwrap();
    fs::write(Target::Shortcuts.path(profile), document.encode().unwrap()).unwrap();

    let mut revised = fixture.desired.clone();
    revised.title = "Renamed game".into();
    revised.status = InstallStatus::NotInstalled;
    revised.token = "unused_new_opaque_token".into();
    revised.artwork.clear();
    let plan = profile.preview(&[ChangeRequest::Upsert(revised)]).unwrap();
    assert_eq!(plan.changes()[0].app_id, id);
    assert_eq!(plan.changes()[0].token, fixture.desired.token);
    profile.apply_with(&plan, &closed).unwrap();
    let after = fs::read(Target::Shortcuts.path(profile)).unwrap();
    let document = Document::read(Some(&after)).unwrap();
    let tags = shortcuts::tags(document.records[position].fields().unwrap()).unwrap();
    assert_eq!(
        tags.iter()
            .map(|tag| tag.text().unwrap())
            .collect::<Vec<_>>(),
        ["Sync2Steam · Not Installed", "My collection tag"]
    );
    assert!(hero.exists());

    let plan = profile
        .preview(&[ChangeRequest::Remove {
            source_id: fixture.desired.source_id.clone(),
        }])
        .unwrap();
    assert_eq!(plan.changes()[0].kind, ChangeKind::Remove);
    profile.apply_with(&plan, &closed).unwrap();
    assert!(!hero.exists());
    assert_eq!(fs::read(Target::Shortcuts.path(profile)).unwrap(), prior);
}

#[test]
fn stale_preview_and_different_profile_are_refused() {
    let fixture = fixture();
    let plan = upsert(&fixture);
    let other = Installation::open(&fixture.root)
        .unwrap()
        .planner(130014, &fixture.state)
        .unwrap();
    assert!(other.apply_with(&plan, &closed).is_err());
    let before = foreign_record(&fixture.profile, "Foreign insertion");
    assert!(fixture.profile.apply_with(&plan, &closed).is_err());
    assert_eq!(
        fs::read(Target::Shortcuts.path(&fixture.profile)).unwrap(),
        before
    );
    assert!(!fixture.state.exists());
}

#[test]
fn portrait_rendering_can_change_without_changing_the_shortcut_status() {
    let mut fixture = fixture();
    let profile = &fixture.profile;
    let color = image(ImageFormat::Png, [240, 51, 21]);
    fixture.desired.status = InstallStatus::Unknown;
    fixture.desired.artwork = vec![
        Artwork::from_bytes(ArtworkSlot::Portrait, color.clone())
            .unwrap()
            .with_portrait_grayscale(Some(true)),
    ];
    let review = profile
        .preview_with_portraits(&[ChangeRequest::Upsert(fixture.desired.clone())], true)
        .unwrap();
    let app_id = review.changes()[0].app_id;
    let portrait = Target::Art {
        app_id,
        slot: ArtworkSlot::Portrait,
    }
    .path(profile);
    profile.apply_with(&review, &closed).unwrap();
    let entry = &profile.verified_managed().unwrap()[0];
    assert_eq!(entry.status, InstallStatus::Unknown);
    assert!(entry.grayscale_portrait);
    assert_ne!(fs::read(&portrait).unwrap(), color);

    let shortcuts = fs::read(Target::Shortcuts.path(profile)).unwrap();
    let replacement = ChangeRequest::RefreshArtwork {
        source_id: fixture.desired.source_id,
        artwork: vec![
            Artwork::from_bytes(ArtworkSlot::Portrait, color.clone())
                .unwrap()
                .with_portrait_grayscale(Some(false)),
        ],
    };
    let review = profile.preview_live_artwork(&[replacement], true).unwrap();
    profile.apply_live_artwork(&review, closed).unwrap();
    assert_eq!(fs::read(&portrait).unwrap(), color);
    assert_eq!(
        fs::read(Target::Shortcuts.path(profile)).unwrap(),
        shortcuts
    );
}

#[test]
fn scheduled_portrait_only_changes_owned_files_and_restores_the_exact_original() {
    let mut fixture = fixture();
    let profile = &fixture.profile;
    let color = image(ImageFormat::Png, [240, 51, 21]);
    fixture.desired.artwork = vec![Artwork::from_bytes(ArtworkSlot::Portrait, color).unwrap()];
    let plan = upsert(&fixture);
    let app_id = plan.changes()[0].app_id;
    let portrait = Target::Art {
        app_id,
        slot: ArtworkSlot::Portrait,
    }
    .path(profile);
    let original = Target::OriginalPortrait { app_id }.path(profile);
    profile.apply_with(&plan, &closed).unwrap();
    let shortcuts = fs::read(Target::Shortcuts.path(profile)).unwrap();
    let color = fs::read(&portrait).unwrap();
    let preview = |grayscale| {
        profile.preview_scheduled_portraits(&BTreeMap::from([(
            fixture.desired.source_id.clone(),
            grayscale,
        )]))
    };
    let refresh =
        |grayscale| profile.apply_scheduled_portraits_live(&preview(grayscale)?, closed, || Ok(()));

    assert_eq!(refresh(true).unwrap().files_changed, 3);
    let mut uncertain = fixture.desired.clone();
    uncertain.retain_portrait_mode = true;
    let review = profile
        .preview_with_portraits(&[ChangeRequest::Upsert(uncertain)], true)
        .unwrap();
    assert!(review.files().is_empty());
    assert_eq!(fs::read(&original).unwrap(), color);
    assert_ne!(fs::read(&portrait).unwrap(), color);
    assert_eq!(refresh(true).unwrap().files_changed, 0);
    assert_eq!(
        profile.managed().unwrap()[0].status,
        InstallStatus::Installed
    );
    assert_eq!(
        fs::read(Target::Shortcuts.path(profile)).unwrap(),
        shortcuts
    );

    assert_eq!(refresh(false).unwrap().files_changed, 3);
    assert_eq!(fs::read(&portrait).unwrap(), color);
    assert!(!original.exists());
    assert_eq!(
        fs::read(Target::Shortcuts.path(profile)).unwrap(),
        shortcuts
    );

    let user_art = image(ImageFormat::Png, [14, 24, 34]);
    fs::write(&portrait, &user_art).unwrap();
    let contested = preview(true).unwrap();
    assert_eq!(contested.plan().warnings().len(), 1);
    assert!(contested.slots().is_empty());
    assert_eq!(fs::read(&portrait).unwrap(), user_art);
}

#[test]
fn legacy_portrait_recovery_allows_playtime_updates_without_writing_shortcuts() {
    let mut fixture = fixture();
    let profile = &fixture.profile;
    fixture.desired.artwork = vec![
        Artwork::from_bytes(
            ArtworkSlot::Portrait,
            image(ImageFormat::Png, [237, 118, 19]),
        )
        .unwrap(),
    ];
    let plan = upsert(&fixture);
    let app_id = plan.changes()[0].app_id;
    let portrait = Target::Art {
        app_id,
        slot: ArtworkSlot::Portrait,
    }
    .path(profile);
    let original = Target::OriginalPortrait { app_id }.path(profile);
    let shortcuts = Target::Shortcuts.path(profile);
    profile.apply_with(&plan, &closed).unwrap();
    let color = fs::read(&portrait).unwrap();
    let mut document = Document::read(Some(&fs::read(&shortcuts).unwrap())).unwrap();
    let mut fields = document.records[0].fields().unwrap().to_vec();
    shortcuts::set(&mut fields, "LastPlayTime", Value::Int(123));
    document.records[0].value = Value::Object(fields.clone());
    let playtime_updated = document.encode().unwrap();

    let review = profile
        .preview_scheduled_portraits(&BTreeMap::from([(fixture.desired.source_id.clone(), true)]))
        .unwrap();
    let interrupt = || {
        if original.is_file() {
            fs::write(&shortcuts, &playtime_updated)?;
            return Err(io::Error::other("Simulated interruption"));
        }
        Ok(())
    };
    assert!(
        profile
            .apply_scheduled_portraits_live(&review, interrupt, || Ok(()))
            .is_err()
    );
    // Older journals identify the shortcut with a single portrait anchor.
    let active = profile.state.join("active.json");
    let mut legacy: serde_json::Value =
        serde_json::from_slice(&fs::read(&active).unwrap()).unwrap();
    let id = legacy["id"].as_str().unwrap();
    let backup = profile.state.join("backups").join(id).join("manifest.json");
    let anchor = legacy["shortcuts_anchor"].as_object_mut().unwrap();
    anchor.remove("live_artwork_ids");
    anchor.insert("portrait_app_id".into(), app_id.into());
    let legacy = serde_json::to_vec(&legacy).unwrap();
    fs::write(active, &legacy).unwrap();
    fs::write(backup, &legacy).unwrap();
    let recovery = profile.preview_recovery().unwrap().unwrap();

    shortcuts::set(
        &mut fields,
        "AppName",
        Value::Text("Edited externally".into()),
    );
    document.records[0].value = Value::Object(fields);
    let conflicting = document.encode().unwrap();
    fs::write(&shortcuts, &conflicting).unwrap();
    assert!(profile.recover_with(&recovery, &closed).is_err());
    assert_eq!(fs::read(&shortcuts).unwrap(), conflicting);

    fs::write(&shortcuts, &playtime_updated).unwrap();
    profile.recover_with(&recovery, &closed).unwrap();
    assert_eq!(fs::read(&shortcuts).unwrap(), playtime_updated);
    assert_eq!(fs::read(&portrait).unwrap(), color);
    assert!(!original.exists());
}

#[test]
fn live_artwork_creates_and_replaces_four_slots_without_changing_shortcuts() {
    let mut fixture = fixture();
    let profile = &fixture.profile;
    fixture.desired.status = InstallStatus::NotInstalled;
    fixture.desired.artwork = vec![
        Artwork::from_bytes(
            ArtworkSlot::Portrait,
            image(ImageFormat::Png, [195, 20, 40]),
        )
        .unwrap(),
        Artwork::from_bytes(ArtworkSlot::Icon, image(ImageFormat::Png, [80, 90, 100])).unwrap(),
    ];
    let initial = profile
        .preview_with_portraits(&[ChangeRequest::Upsert(fixture.desired.clone())], true)
        .unwrap();
    let app_id = initial.changes()[0].app_id;
    profile.apply_with(&initial, &closed).unwrap();
    let slots = [
        ArtworkSlot::Portrait,
        ArtworkSlot::Landscape,
        ArtworkSlot::Hero,
        ArtworkSlot::Logo,
    ];
    let artwork_path = |slot| Target::Art { app_id, slot }.path(profile);
    let icon = artwork_path(ArtworkSlot::Icon);
    let initial_icon = fs::read(&icon).unwrap();
    let positioning = profile.config.join("grid").join(format!("{app_id}.json"));
    fs::write(&positioning, br#"{"nVersion":1}"#).unwrap();
    let vdf = Target::Shortcuts.path(profile);
    let mut document = Document::read(Some(&fs::read(&vdf).unwrap())).unwrap();
    let request = |color| ChangeRequest::RefreshArtwork {
        source_id: fixture.desired.source_id.clone(),
        artwork: slots
            .into_iter()
            .map(|slot| Artwork::from_bytes(slot, image(ImageFormat::Png, color)).unwrap())
            .collect(),
    };
    for (index, color) in [[20, 120, 240], [65, 205, 21]].into_iter().enumerate() {
        let request = request(color);
        let plan = profile
            .preview_live_artwork(std::slice::from_ref(&request), true)
            .unwrap();
        assert_eq!(
            plan.slots()
                .iter()
                .map(|change| change.slot)
                .collect::<Vec<_>>(),
            slots
        );
        assert_eq!(plan.plan().files().len(), 6);
        let Value::Object(fields) = &mut document.records[0].value else {
            panic!("record")
        };
        shortcuts::set(fields, "LastPlayTime", Value::Int(index as u32 + 100));
        let playtime = document.encode().unwrap();
        fs::write(&vdf, &playtime).unwrap();
        assert_eq!(
            profile
                .apply_live_artwork(&plan, closed)
                .unwrap()
                .files_changed,
            6
        );
        let expected = image(ImageFormat::Png, color);
        assert_eq!(
            fs::read(Target::OriginalPortrait { app_id }.path(profile)).unwrap(),
            expected
        );
        assert_ne!(
            fs::read(artwork_path(ArtworkSlot::Portrait)).unwrap(),
            expected
        );
        for slot in &slots[1..] {
            assert_eq!(fs::read(artwork_path(*slot)).unwrap(), expected);
        }
        assert_eq!(fs::read(&icon).unwrap(), initial_icon);
        assert_eq!(fs::read(&positioning).unwrap(), br#"{"nVersion":1}"#);
        assert_eq!(fs::read(&vdf).unwrap(), playtime);
        let repeated = profile.preview_live_artwork(&[request], true).unwrap();
        assert!(repeated.slots().is_empty());
        assert_eq!(
            profile
                .apply_live_artwork(&repeated, closed)
                .unwrap()
                .files_changed,
            0
        );
        assert_eq!(profile.backup_history().unwrap().committed.len(), index + 2);
    }
    let restore = profile.preview_restore().unwrap().unwrap();
    profile.restore_with(&restore, &closed).unwrap();
    assert_eq!(
        fs::read(artwork_path(ArtworkSlot::Hero)).unwrap(),
        image(ImageFormat::Png, [20, 120, 240])
    );
}

#[test]
fn live_artwork_refuses_icon_stale_and_unowned_updates() {
    let mut fixture = fixture();
    let profile = &fixture.profile;
    let artwork =
        |slot| Artwork::from_bytes(slot, image(ImageFormat::Png, [10, 200, 150])).unwrap();
    fixture.desired.artwork = vec![
        Artwork::from_bytes(
            ArtworkSlot::Portrait,
            image(ImageFormat::Png, [195, 20, 40]),
        )
        .unwrap(),
    ];
    let initial = upsert(&fixture);
    let app_id = initial.changes()[0].app_id;
    profile.apply_with(&initial, &closed).unwrap();
    let request = |slots: &[ArtworkSlot]| ChangeRequest::RefreshArtwork {
        source_id: fixture.desired.source_id.clone(),
        artwork: slots.iter().copied().map(artwork).collect(),
    };
    assert!(
        profile
            .preview_live_artwork(&[request(&[ArtworkSlot::Icon])], false)
            .is_err()
    );
    assert!(
        profile
            .preview_live_artwork(
                &[ChangeRequest::Remove {
                    source_id: fixture.desired.source_id.clone(),
                }],
                false
            )
            .is_err()
    );
    let hero_alias = profile
        .config
        .join("grid")
        .join(format!("{app_id}_hero.jpg"));
    let logo = Target::Art {
        app_id,
        slot: ArtworkSlot::Logo,
    }
    .path(profile);
    let original = image(ImageFormat::Png, [55, 6, 178]);
    fs::write(&hero_alias, &original).unwrap();
    fs::write(&logo, &original).unwrap();
    let review = profile
        .preview_live_artwork(
            &[request(&[
                ArtworkSlot::Hero,
                ArtworkSlot::Logo,
                ArtworkSlot::Portrait,
            ])],
            false,
        )
        .unwrap();
    assert_eq!(review.slots().len(), 1);
    assert_eq!(review.slots()[0].slot, ArtworkSlot::Portrait);
    assert_eq!(review.plan().warnings().len(), 2);
    let other = Installation::open(&fixture.root)
        .unwrap()
        .planner(130014, &fixture.state)
        .unwrap();
    assert!(other.apply_live_artwork(&review, closed).is_err());
    let portrait = Target::Art {
        app_id,
        slot: ArtworkSlot::Portrait,
    }
    .path(profile);
    fs::write(&portrait, &original).unwrap();
    assert!(profile.apply_live_artwork(&review, closed).is_err());
    assert_eq!(fs::read(portrait).unwrap(), original);
    assert_eq!(fs::read(logo).unwrap(), original);
    assert_eq!(fs::read(hero_alias).unwrap(), original);
    assert_eq!(profile.backup_history().unwrap().committed.len(), 1);
}

#[test]
fn interrupted_live_sibling_replacement_recovers_verified_displaced_image() {
    let mut fixture = fixture();
    let profile = &fixture.profile;
    let original = image(ImageFormat::Png, [195, 20, 40]);
    fixture.desired.artwork =
        vec![Artwork::from_bytes(ArtworkSlot::Hero, original.clone()).unwrap()];
    let initial = upsert(&fixture);
    let app_id = initial.changes()[0].app_id;
    profile.apply_with(&initial, &closed).unwrap();
    let review = profile
        .preview_live_artwork(
            &[ChangeRequest::RefreshArtwork {
                source_id: fixture.desired.source_id.clone(),
                artwork: vec![
                    Artwork::from_bytes(ArtworkSlot::Hero, image(ImageFormat::Png, [44, 27, 99]))
                        .unwrap(),
                ],
            }],
            false,
        )
        .unwrap();
    let hero = Target::Art {
        app_id,
        slot: ArtworkSlot::Hero,
    }
    .path(profile);
    let grid = hero.parent().unwrap();
    let interrupted = || {
        for entry in fs::read_dir(grid)? {
            let entry = entry?;
            if let Some(stage) = entry
                .file_name()
                .to_str()
                .and_then(|name| name.strip_suffix(".image.tmp"))
            {
                files::move_new(&hero, &grid.join(stage).join("prior"))?;
                return Err(io::Error::other("synthetic interrupted replacement"));
            }
        }
        Ok(())
    };
    let error = profile
        .apply_live_artwork(&review, interrupted)
        .unwrap_err();
    assert_eq!(error.to_string(), "synthetic interrupted replacement");
    assert!(!hero.exists());
    let recovery = profile.preview_recovery().unwrap().unwrap();
    let shortcut = Target::Shortcuts.path(profile);
    let mut document = Document::read(Some(&fs::read(&shortcut).unwrap())).unwrap();
    let mut fields = document.records[0].fields().unwrap().to_vec();
    shortcuts::set(&mut fields, "LastPlayTime", Value::Int(500));
    document.records[0].value = Value::Object(fields.clone());
    let playtime = document.encode().unwrap();
    shortcuts::set(&mut fields, "AppName", Value::Text("Changed title".into()));
    document.records[0].value = Value::Object(fields);
    fs::write(&shortcut, document.encode().unwrap()).unwrap();
    assert!(profile.recover_with(&recovery, &closed).is_err());
    assert!(!hero.exists());
    fs::write(&shortcut, &playtime).unwrap();
    profile.recover_with(&recovery, &closed).unwrap();
    assert_eq!(fs::read(&hero).unwrap(), original);
    assert_eq!(fs::read(&shortcut).unwrap(), playtime);
    assert_eq!(fs::read_dir(grid).unwrap().count(), 1);
    assert!(profile.preview_recovery().unwrap().is_none());
}

#[test]
fn live_artwork_fingerprint_binds_empty_slots_to_the_reviewed_grid() {
    let fixture = fixture();
    let profile = &fixture.profile;
    profile.apply_with(&upsert(&fixture), &closed).unwrap();
    let grid = profile.config.join("grid");
    fs::create_dir(&grid).unwrap();
    let artwork = [ChangeRequest::RefreshArtwork {
        source_id: fixture.desired.source_id.clone(),
        artwork: vec![
            Artwork::from_bytes(
                ArtworkSlot::Landscape,
                image(ImageFormat::Png, [44, 27, 99]),
            )
            .unwrap(),
        ],
    }];
    let plan = profile.preview_live_artwork(&artwork, false).unwrap();
    fs::rename(&grid, profile.config.join("old-grid")).unwrap();
    fs::create_dir(&grid).unwrap();
    let current = profile.preview_live_artwork(&artwork, false).unwrap();
    assert_eq!(plan.slots(), current.slots());
    assert_ne!(plan.fingerprint(), current.fingerprint());
    assert!(profile.apply_live_artwork(&plan, closed).is_err());
    assert_eq!(fs::read_dir(grid).unwrap().count(), 0);
}

#[test]
fn status_refresh_keeps_shortcut_identity_and_retains_color_for_recovery() {
    let mut fixture = fixture();
    let profile = &fixture.profile;
    let color = image(ImageFormat::Png, [240, 51, 21]);
    fixture.desired.status = InstallStatus::NotInstalled;
    fixture.desired.artwork =
        vec![Artwork::from_bytes(ArtworkSlot::Portrait, color.clone()).unwrap()];
    let plan = profile
        .preview_with_portraits(&[ChangeRequest::Upsert(fixture.desired.clone())], true)
        .unwrap();
    let app_id = plan.changes()[0].app_id;
    let portrait = Target::Art {
        app_id,
        slot: ArtworkSlot::Portrait,
    }
    .path(profile);
    let original = Target::OriginalPortrait { app_id }.path(profile);
    let initial = profile.apply_with(&plan, &closed).unwrap();
    assert_eq!(initial.files_changed, 4);
    assert_eq!(fs::read(&original).unwrap(), color);
    let grayscale = fs::read(&portrait).unwrap();
    let pixel = image::load_from_memory(&grayscale)
        .unwrap()
        .into_rgb8()
        .get_pixel(0, 0)
        .0;
    assert_eq!(pixel, [pixel[0]; 3]);
    assert_ne!(grayscale, color);

    let request = |status| ChangeRequest::RefreshStatus {
        source_id: fixture.desired.source_id.clone(),
        status,
    };
    let install = profile
        .preview_with_portraits(&[request(InstallStatus::Installed)], true)
        .unwrap();
    assert_eq!(install.changes()[0].app_id, app_id);
    assert_eq!(install.changes()[0].token, fixture.desired.token);
    profile.apply_with(&install, &closed).unwrap();
    assert_eq!(fs::read(&portrait).unwrap(), color);
    assert!(!original.exists());
    let repeated = profile
        .preview_with_portraits(&[request(InstallStatus::Installed)], true)
        .unwrap();
    assert!(repeated.files().is_empty());

    let undo = profile.preview_restore().unwrap().unwrap();
    profile.restore_with(&undo, &closed).unwrap();
    assert_eq!(fs::read(&original).unwrap(), color);
    assert_eq!(fs::read(&portrait).unwrap(), grayscale);

    let user_art = image(ImageFormat::Png, [14, 24, 34]);
    fs::write(&portrait, &user_art).unwrap();
    let refreshed = profile
        .preview_with_portraits(&[request(InstallStatus::Installed)], true)
        .unwrap();
    assert_eq!(refreshed.warnings().len(), 1);
    profile.apply_with(&refreshed, &closed).unwrap();
    assert_eq!(
        profile.managed().unwrap()[0].status,
        InstallStatus::Installed
    );
    assert_eq!(fs::read(&portrait).unwrap(), user_art);
}

#[test]
fn foreign_title_blocks_add_but_foreign_hero_is_preserved_without_claiming_it() {
    let fixture = fixture();
    foreign_record(&fixture.profile, "synthetic GAME");
    assert!(
        fixture
            .profile
            .preview(&[ChangeRequest::Upsert(fixture.desired.clone())])
            .is_err()
    );
    fs::remove_file(Target::Shortcuts.path(&fixture.profile)).unwrap();
    let id = upsert(&fixture).changes()[0].app_id;
    let grid = fixture.profile.config.join("grid");
    fs::create_dir(&grid).unwrap();
    fs::write(grid.join(format!("{id}_HERO.JPG")), b"foreign bytes").unwrap();
    let add = upsert(&fixture);
    assert!(
        add.warnings()
            .iter()
            .any(|warning| warning.contains("Hero"))
    );
    fixture.profile.apply_with(&add, &closed).unwrap();
    assert_eq!(
        fs::read(grid.join(format!("{id}_HERO.JPG"))).unwrap(),
        b"foreign bytes"
    );
    assert!(
        !fixture.profile.managed().unwrap()[0]
            .artwork
            .contains_key(&ArtworkSlot::Hero)
    );
}

#[test]
fn external_changes_to_owned_fields_or_artwork_block_removal() {
    let mut fixture = fixture();
    fixture.desired.artwork = vec![
        Artwork::from_bytes(ArtworkSlot::Portrait, image(ImageFormat::Png, [0, 20, 60])).unwrap(),
    ];
    let plan = upsert(&fixture);
    fixture.profile.apply_with(&plan, &closed).unwrap();
    let removal = [ChangeRequest::Remove {
        source_id: fixture.desired.source_id,
    }];
    let path = fixture
        .profile
        .config
        .join("grid")
        .join(format!("{}p.png", plan.changes()[0].app_id));
    let original = fs::read(&path).unwrap();
    fs::write(&path, image(ImageFormat::Png, [220, 150, 16])).unwrap();
    assert!(fixture.profile.preview(&removal).is_err());
    fs::write(&path, original).unwrap();
    let path = Target::Shortcuts.path(&fixture.profile);
    let mut document = Document::read(Some(&fs::read(&path).unwrap())).unwrap();
    let Value::Object(fields) = &mut document.records[0].value else {
        panic!("record")
    };
    shortcuts::set(fields, "appname", Value::Text("Personal edit".into()));
    fs::write(&path, document.encode().unwrap()).unwrap();
    assert!(fixture.profile.preview(&removal).is_err());
}

#[test]
fn normal_launcher_replacement_rejects_stale_plan_and_preserves_durable_ownership() {
    let fixture = fixture();
    let original = upsert(&fixture);
    fixture.profile.apply_with(&original, &closed).unwrap();
    let launcher = fixture.root.join("steam.exe");
    fs::rename(&launcher, fixture.root.join("old.exe")).unwrap();
    fs::write(&launcher, b"new fixture launcher").unwrap();
    assert!(fixture.profile.apply_with(&original, &closed).is_err());
    let installation = Installation::open(&fixture.root).unwrap();
    let reselected = installation.planner(130013, &fixture.state).unwrap();
    assert_eq!(
        reselected.managed().unwrap()[0].app_id,
        original.changes()[0].app_id
    );
}

#[test]
fn restore_checks_live_hashes_then_reverts_exact_absent_targets() {
    let mut fixture = fixture();
    fixture.desired.artwork =
        vec![Artwork::from_bytes(ArtworkSlot::Icon, image(ImageFormat::Png, [1, 2, 3])).unwrap()];
    let profile = &fixture.profile;
    profile.apply_with(&upsert(&fixture), &closed).unwrap();
    let reviewed = profile.preview_restore().unwrap().unwrap();
    assert_eq!(reviewed.files().len(), 3);
    let file = Target::Shortcuts.path(profile);
    let prior = fs::read(&file).unwrap();
    fs::write(&file, b"external edit").unwrap();
    assert!(profile.restore_with(&reviewed, &closed).is_err());
    assert_eq!(fs::read(&file).unwrap(), b"external edit");
    fs::write(&file, prior).unwrap();
    let reviewed = profile.preview_restore().unwrap().unwrap();
    assert_eq!(
        profile
            .restore_with(&reviewed, &closed)
            .unwrap()
            .files_changed,
        3
    );
    assert!(!file.exists());
    assert!(profile.managed().unwrap().is_empty());
    assert_eq!(
        fs::read_dir(profile.config.join("grid")).unwrap().count(),
        0
    );
}

#[test]
fn client_restart_interrupts_after_an_asset_and_recovery_removes_only_after_images() {
    let mut fixture = fixture();
    fixture.desired.artwork =
        vec![Artwork::from_bytes(ArtworkSlot::Hero, image(ImageFormat::Png, [1, 2, 3])).unwrap()];
    let profile = &fixture.profile;
    let plan = upsert(&fixture);
    let art = profile
        .config
        .join("grid")
        .join(format!("{}_hero.png", plan.changes()[0].app_id));
    let fence = || {
        if art.exists() {
            Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "simulated client restart",
            ))
        } else {
            Ok(())
        }
    };
    assert!(profile.apply_with(&plan, &fence).is_err());
    assert!(art.exists());
    assert!(profile.pending_recovery().unwrap());
    assert!(!Target::Shortcuts.path(profile).exists());
    assert!(
        profile
            .preview(&[ChangeRequest::Upsert(fixture.desired.clone())])
            .is_err()
    );

    let desired = fs::read(&art).unwrap();
    fs::write(&art, b"an external edit").unwrap();
    let recovery = profile.preview_recovery().unwrap().unwrap();
    assert!(profile.recover_with(&recovery, &closed).is_err());
    assert_eq!(fs::read(&art).unwrap(), b"an external edit");
    fs::write(&art, desired).unwrap();
    assert_eq!(
        profile
            .recover_with(&recovery, &closed)
            .unwrap()
            .files_changed,
        1
    );
    assert!(!profile.pending_recovery().unwrap());
    assert!(!art.exists());
}

#[test]
fn interruption_at_each_client_check_preserves_initial_or_verified_committed_state() {
    for stop in 1..=11 {
        let fixture = fixture();
        let calls = Cell::new(0);
        let fence = || {
            calls.set(calls.get() + 1);
            if calls.get() == stop {
                Err(io::ErrorKind::Interrupted.into())
            } else {
                Ok(())
            }
        };
        let profile = &fixture.profile;
        let result = profile.apply_with(&upsert(&fixture), &fence);
        if result.is_ok() {
            assert_eq!(profile.managed().unwrap().len(), 1);
        } else {
            if let Some(recovery) = profile.preview_recovery().unwrap() {
                profile.recover_with(&recovery, &closed).unwrap();
            }
            assert!(!Target::Shortcuts.path(profile).exists(), "stop {stop}");
            assert!(profile.managed().unwrap().is_empty(), "stop {stop}");
        }
    }
}

#[test]
fn recovers_replacefile_failure_only_with_verified_displaced_original() {
    let fixture = fixture();
    let profile = &fixture.profile;
    let plan = upsert(&fixture);
    profile.apply_with(&plan, &closed).unwrap();
    let target = Target::Shortcuts.path(profile);
    let original = transaction::read(profile, &Target::Shortcuts)
        .unwrap()
        .unwrap();
    let updated = profile
        .preview(&[ChangeRequest::Rename {
            source_id: fixture.desired.source_id.clone(),
            old_title: fixture.desired.title.clone(),
            title: "New shortcut name".into(),
        }])
        .unwrap();
    let stage_path = |recovery: &RecoveryPlan| {
        profile
            .config
            .join(transaction::stage_name(recovery.backup_id(), 0, false))
    };
    let stop_when_staged = || {
        if let Some(review) = profile.preview_recovery()?
            && stage_path(&review).join("replacement").exists()
        {
            return Err(io::ErrorKind::Interrupted.into());
        }
        Ok(())
    };
    assert!(profile.apply_with(&updated, &stop_when_staged).is_err());
    let review = profile.preview_recovery().unwrap().unwrap();
    assert_eq!(
        review.files(),
        ["config/shortcuts.vdf", "Application state/ownership.json"]
    );
    let stage = stage_path(&review);
    let prior = stage.join("prior");
    // ReplaceFileW can displace the original even when installing the replacement fails.
    fs::rename(&target, &prior).unwrap();
    fs::rename(&prior, stage.join("fixture-original")).unwrap();
    fs::write(&prior, b"concurrent writer data").unwrap();
    assert!(profile.recover_with(&review, &closed).is_err());
    assert!(!target.exists());
    assert_eq!(fs::read(&prior).unwrap(), b"concurrent writer data");
    fs::remove_file(&prior).unwrap();
    fs::rename(stage.join("fixture-original"), &prior).unwrap();
    assert_eq!(
        profile
            .recover_with(&review, &closed)
            .unwrap()
            .files_changed,
        1
    );
    assert_eq!(
        transaction::read(profile, &Target::Shortcuts).unwrap(),
        Some(original)
    );
    assert!(!stage.exists());
    assert!(profile.recover_with(&review, &closed).is_err());
}

#[test]
fn resumes_when_recovery_replacement_was_also_interrupted() {
    let fixture = fixture();
    let profile = &fixture.profile;
    profile.apply_with(&upsert(&fixture), &closed).unwrap();
    let target = Target::Shortcuts.path(profile);
    let original = fs::read(&target).unwrap();
    let mut changed = fixture.desired.clone();
    changed.status = InstallStatus::NotInstalled;
    let updated = profile.preview(&[ChangeRequest::Upsert(changed)]).unwrap();
    assert!(
        profile
            .apply_with(&updated, &|| {
                if fs::read(&target)? != original {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                Ok(())
            })
            .is_err()
    );
    let review = profile.preview_recovery().unwrap().unwrap();
    let stage = profile
        .config
        .join(transaction::stage_name(review.backup_id(), 0, true));
    assert!(
        profile
            .recover_with(&review, &|| {
                if stage.join("replacement").exists() {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                Ok(())
            })
            .is_err()
    );
    fs::rename(&target, stage.join("prior")).unwrap();
    assert_eq!(
        profile
            .recover_with(&review, &closed)
            .unwrap()
            .files_changed,
        1
    );
    assert_eq!(fs::read(target).unwrap(), original);
    assert!(!stage.exists());
    assert!(!profile.pending_recovery().unwrap());
}

#[test]
fn rejects_competing_writers_and_hardlinked_input() {
    let fixture = fixture();
    let profile = &fixture.profile;
    let plan = upsert(&fixture);
    let guard = transaction::lock(profile, &closed).unwrap();
    assert!(profile.apply_with(&plan, &closed).is_err());
    drop(guard);
    let outside = fixture._directory.path().join("outside.vdf");
    fs::write(&outside, b"unrelated content").unwrap();
    fs::hard_link(&outside, Target::Shortcuts.path(profile)).unwrap();
    assert!(
        profile
            .preview(&[ChangeRequest::Upsert(fixture.desired)])
            .is_err()
    );
    assert_eq!(fs::read(outside).unwrap(), b"unrelated content");
}

#[test]
fn the_read_only_dispatcher_accepts_a_cargo_style_hard_link() {
    let mut fixture = fixture();
    let dispatcher_link = fixture._directory.path().join("debug dispatcher.exe");
    fs::hard_link(&fixture.desired.dispatcher, &dispatcher_link).unwrap();
    fixture.desired.dispatcher = dispatcher_link;
    assert_eq!(upsert(&fixture).changes()[0].kind, ChangeKind::Add);
}

#[test]
fn rejects_traversal_and_application_state_inside_steam() {
    let fixture = fixture();
    let installation = Installation::open(&fixture.root).unwrap();
    assert!(
        installation
            .planner(130013, &fixture.root.join("unused-state"))
            .is_err()
    );
    assert!(Installation::open(&fixture.root.join("userdata").join("..")).is_err());
    assert!(files::absolute(&fixture.root.join("alternate:stream")).is_err());
    assert!(files::absolute(&fixture.root.join("normalized.")).is_err());
}

#[cfg(windows)]
#[test]
fn a_sharing_violation_preserves_the_original_and_creates_no_journal() {
    use std::os::windows::fs::OpenOptionsExt;

    let fixture = fixture();
    let profile = &fixture.profile;
    let original = foreign_record(profile, "Foreign shortcut");
    let plan = upsert(&fixture);
    let path = Target::Shortcuts.path(profile);
    let locked = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&path)
        .unwrap();
    assert!(profile.apply_with(&plan, &closed).is_err());
    drop(locked);
    assert_eq!(fs::read(path).unwrap(), original);
    assert!(!profile.pending_recovery().unwrap());
    assert!(!fixture.state.exists());
}

fn seed_collection_namespace(profile: &ManagedProfile) {
    fs::create_dir(profile.config.join("cloudstorage")).unwrap();
    fs::write(
        Target::CollectionNamespace(7).path(profile),
        br#"[["user-collections.manual",{"key":"user-collections.manual","version":"5","value":"{\"id\":\"manual\",\"name\":\"Personal\",\"added\":[42],\"removed\":[]}"}]]"#,
    )
    .unwrap();
    fs::write(Target::CollectionIndex.path(profile), br#"[[7,"5"]]"#).unwrap();
}

#[test]
fn unified_apply_uses_projected_ids_and_combines_status_with_portrait_refresh() {
    let fixture = fixture();
    let profile = &fixture.profile;
    seed_collection_namespace(profile);
    let names = CollectionNames::default();
    let mut removed = fixture.desired.clone();
    removed.source_id = "epic:namespace:removed:artifact".into();
    removed.title = "Remove this game".into();
    removed.token = "abcd_0123456789abce".into();
    let mut added = fixture.desired.clone();
    added.source_id = "epic:namespace:added:artifact".into();
    added.title = "Add this game".into();
    added.token = "abcd_0123456789abcf".into();
    added.status = InstallStatus::Unknown;
    let mut confirmed = BTreeMap::from([
        (fixture.desired.source_id.as_str(), InstallStatus::Installed),
        (removed.source_id.as_str(), InstallStatus::Installed),
    ]);
    let initial = profile
        .preview_unified(
            &[
                ChangeRequest::Upsert(fixture.desired.clone()),
                ChangeRequest::Upsert(removed.clone()),
            ],
            true,
            Some(&names),
            &confirmed,
        )
        .unwrap();
    let updated_id = initial.changes()[0].app_id;
    let removed_id = initial.changes()[1].app_id;
    profile
        .apply_unified_with(&initial, &confirmed, &closed)
        .unwrap();
    let shortcuts = Target::Shortcuts.path(profile);
    let mut document = Document::read(Some(&fs::read(&shortcuts).unwrap())).unwrap();
    let row = document.record(updated_id).unwrap().unwrap();
    let mut fields = document.records[row].fields().unwrap().to_vec();
    shortcuts::set(&mut fields, "LastPlayTime", Value::Int(123));
    document.records[row].value = Value::Object(fields);
    fs::write(&shortcuts, document.encode().unwrap()).unwrap();

    let color = image(ImageFormat::Png, [240, 150, 40]);
    let artwork = ChangeRequest::RefreshArtwork {
        source_id: fixture.desired.source_id.clone(),
        artwork: vec![Artwork::from_bytes(ArtworkSlot::Portrait, color.clone()).unwrap()],
    };
    let status = ChangeRequest::RefreshStatus {
        source_id: fixture.desired.source_id.clone(),
        status: InstallStatus::NotInstalled,
    };
    let requests = [
        artwork.clone(),
        ChangeRequest::Upsert(added.clone()),
        status.clone(),
        ChangeRequest::Remove {
            source_id: removed.source_id.clone(),
        },
    ];
    confirmed.insert(
        fixture.desired.source_id.as_str(),
        InstallStatus::NotInstalled,
    );
    let mixed = profile
        .preview_unified(&requests, true, Some(&names), &confirmed)
        .unwrap();
    assert_eq!(mixed.changes().len(), 3);
    let added_id = mixed
        .changes()
        .iter()
        .find(|row| row.kind == ChangeKind::Add)
        .unwrap()
        .app_id;
    assert_eq!(mixed.changes()[0].artwork_changes, 1);
    let collections = mixed.collection_changes();
    assert_eq!(
        collections[0].removed,
        BTreeSet::from([updated_id, removed_id])
    );
    assert_eq!(collections[1].added, BTreeSet::from([updated_id]));
    assert_eq!(collections[2].added, BTreeSet::from([added_id]));
    assert_eq!(collections[2].removed, BTreeSet::from([removed_id]));
    assert!(collections.iter().all(|change| change.id.is_some()));
    assert_eq!(
        mixed
            .edits
            .iter()
            .filter(|edit| edit.target == Target::Ledger)
            .count(),
        1
    );
    assert_eq!(
        mixed
            .edits
            .iter()
            .filter(|edit| edit.target == Target::Shortcuts)
            .count(),
        1
    );

    let mut stale = confirmed.clone();
    stale.insert(added.source_id.as_str(), InstallStatus::NotInstalled);
    assert!(profile.apply_unified_with(&mixed, &stale, &closed).is_err());
    assert!(
        profile
            .apply_checked(&mixed, &confirmed, &closed, || Err(conflict(
                "changed evidence"
            )))
            .is_err()
    );
    assert_eq!(profile.backup_history().unwrap().committed.len(), 1);
    profile
        .apply_unified_with(&mixed, &confirmed, &closed)
        .unwrap();
    let document = Document::read(Some(&fs::read(&shortcuts).unwrap())).unwrap();
    let fields = document.records[document.record(updated_id).unwrap().unwrap()]
        .fields()
        .unwrap();
    assert!(
        fields
            .iter()
            .any(|field| field == &Field::new("LastPlayTime", Value::Int(123)))
    );
    assert_eq!(
        fs::read(Target::OriginalPortrait { app_id: updated_id }.path(profile)).unwrap(),
        color
    );
    assert_eq!(
        profile.backup_history().unwrap().committed[0].restore,
        BackupRestoreStatus::CollectionVersions
    );
    let no_op = profile
        .preview_unified(
            &[status, artwork, ChangeRequest::Upsert(added)],
            true,
            Some(&names),
            &confirmed,
        )
        .unwrap();
    assert_eq!(no_op.shared_state_before(), mixed.shared_state_after());
    assert!(no_op.files().is_empty());
    assert_eq!(
        profile
            .apply_unified_with(&no_op, &confirmed, &closed)
            .unwrap()
            .files_changed,
        0
    );
    assert_eq!(profile.backup_history().unwrap().committed.len(), 2);
}

#[test]
fn mixed_recovery_restores_each_interrupted_target_boundary() {
    for stop in 0..6 {
        let mut fixture = fixture();
        let profile = &fixture.profile;
        seed_collection_namespace(profile);
        fixture.desired.artwork.push(
            Artwork::from_bytes(ArtworkSlot::Hero, image(ImageFormat::Png, [1, 2, 3])).unwrap(),
        );
        let plan = profile
            .preview_unified(
                &[ChangeRequest::Upsert(fixture.desired.clone())],
                false,
                Some(&CollectionNames::default()),
                &BTreeMap::new(),
            )
            .unwrap();
        assert_eq!(plan.edits.len(), 6);
        let target = &plan.edits[stop];
        let fence = || {
            if transaction::read(profile, &target.target)?
                .as_ref()
                .map(|file| file.bytes.as_ref())
                == target.after.as_deref()
            {
                return Err(io::Error::other("fixture interruption"));
            }
            Ok(())
        };
        assert!(
            profile
                .apply_unified_with(&plan, &BTreeMap::new(), &fence)
                .is_err()
        );
        let history = profile.backup_history().unwrap();
        assert!(history.committed.is_empty());
        let active = history.active.unwrap();
        profile.recover_with(&active, &closed).unwrap();
        for edit in &plan.edits {
            let live = transaction::read(profile, &edit.target).unwrap();
            assert_eq!(
                live.as_ref().map(|file| file.bytes.as_ref()),
                edit.before.as_ref().map(|file| file.bytes.as_ref())
            );
        }
        assert!(profile.backup_history().unwrap().active.is_none());
    }
}

#[test]
fn backup_history_reports_only_the_latest_restore_and_validates_originals() {
    let fixture = fixture();
    let profile = &fixture.profile;
    assert!(profile.backup_history().unwrap().committed.is_empty());
    profile.apply_with(&upsert(&fixture), &closed).unwrap();
    let first = profile.backup_history().unwrap().committed.remove(0);
    assert_eq!(first.restore, BackupRestoreStatus::Eligible);
    let approved = profile.preview_backup_restore(&first.id).unwrap();
    let update = profile
        .preview(&[ChangeRequest::RefreshStatusTag {
            source_id: fixture.desired.source_id.clone(),
            status: InstallStatus::NotInstalled,
        }])
        .unwrap();
    profile.apply_with(&update, &closed).unwrap();
    let history = profile.backup_history().unwrap();
    assert_eq!(
        history
            .committed
            .iter()
            .map(|entry| entry.restore)
            .collect::<Vec<_>>(),
        [BackupRestoreStatus::Eligible, BackupRestoreStatus::Older,]
    );
    let other = Installation::open(&fixture.root)
        .unwrap()
        .planner(130014, &fixture.state)
        .unwrap();
    assert!(other.backup_history().unwrap().committed.is_empty());
    assert!(profile.restore_with(&approved, &closed).is_err());
    let newest = &history.committed[0];
    let shortcut_path = Target::Shortcuts.path(profile);
    let reviewed_bytes = fs::read(&shortcut_path).unwrap();
    fs::write(&shortcut_path, b"foreign edit").unwrap();
    assert_eq!(
        profile.backup_history().unwrap().committed[0].restore,
        BackupRestoreStatus::LiveConflict
    );
    fs::write(&shortcut_path, reviewed_bytes).unwrap();
    let exact = profile.preview_backup_restore(&newest.id).unwrap();
    profile.restore_with(&exact, &closed).unwrap();
    assert_eq!(
        profile.backup_history().unwrap().committed[0].sequence,
        newest.sequence + 1
    );
    let original = profile
        .state
        .join("backups")
        .join(&newest.id)
        .join("prior-0");
    fs::write(original, b"corrupt original").unwrap();
    assert!(profile.backup_history().is_err());
}

#[test]
fn collection_undo_reverses_owned_rename_and_membership_with_newer_versions() {
    let fixture = fixture();
    let profile = &fixture.profile;
    seed_collection_namespace(profile);
    let initial = upsert(&fixture);
    let app_id = initial.changes()[0].app_id;
    profile.apply_with(&initial, &closed).unwrap();
    let names = CollectionNames::default();
    let mut confirmed =
        BTreeMap::from([(fixture.desired.source_id.as_str(), InstallStatus::Installed)]);
    let create = profile.review_collection_write(&names, &confirmed).unwrap();
    profile
        .apply_collection_write_with(&create, &confirmed, &closed)
        .unwrap();
    let creation = profile.backup_history().unwrap().committed.remove(0);
    assert!(profile.preview_collection_undo(&creation.id).is_err());

    let rename = CollectionNames {
        downloaded: "Ready now".into(),
        ..names.clone()
    };
    confirmed.insert(
        fixture.desired.source_id.as_str(),
        InstallStatus::NotInstalled,
    );
    let update = profile
        .review_collection_write(&rename, &confirmed)
        .unwrap();
    profile
        .apply_collection_write_with(&update, &confirmed, &closed)
        .unwrap();
    let backup = profile.backup_history().unwrap().committed.remove(0);
    let reviewed = profile.preview_collection_undo(&backup.id).unwrap();
    assert!(
        reviewed
            .changes()
            .iter()
            .any(|change| change.name == names.downloaded && change.added.contains(&app_id))
    );
    assert!(
        reviewed
            .changes()
            .iter()
            .any(|change| change.removed.contains(&app_id))
    );

    let namespace = Target::CollectionNamespace(7).path(profile);
    let dirty_path = Target::CollectionModified(7).path(profile);
    let mut records: Vec<(String, serde_json::Value)> =
        serde_json::from_slice(&fs::read(&namespace).unwrap()).unwrap();
    let foreign = serde_json::json!({"key":"foreign.key","version":"200"});
    records.push(("foreign.key".into(), foreign.clone()));
    fs::write(&namespace, serde_json::to_vec(&records).unwrap()).unwrap();
    let mut dirty: Vec<String> = serde_json::from_slice(&fs::read(&dirty_path).unwrap()).unwrap();
    dirty.push("foreign.key".into());
    fs::write(&dirty_path, serde_json::to_vec(&dirty).unwrap()).unwrap();
    assert!(
        profile
            .apply_collection_undo_with(&reviewed, &closed)
            .is_err()
    );
    let reviewed = profile.preview_collection_undo(&backup.id).unwrap();
    profile
        .apply_collection_undo_with(&reviewed, &closed)
        .unwrap();
    let records: Vec<(String, serde_json::Value)> =
        serde_json::from_slice(&fs::read(&namespace).unwrap()).unwrap();
    assert_eq!(records.last(), Some(&("foreign.key".into(), foreign)));
    assert_eq!(
        fs::read_to_string(Target::CollectionIndex.path(profile)).unwrap(),
        r#"[[7,"202"]]"#
    );
    let dirty: Vec<String> = serde_json::from_slice(&fs::read(&dirty_path).unwrap()).unwrap();
    assert!(dirty.contains(&"foreign.key".into()));
    confirmed.insert(fixture.desired.source_id.as_str(), InstallStatus::Installed);
    assert!(
        profile
            .review_collection_write(&names, &confirmed)
            .unwrap()
            .files()
            .is_empty()
    );
    assert!(profile.preview_collection_undo(&backup.id).is_err());
}

#[test]
fn mixed_apply_rejects_a_recreated_cloud_directory() {
    let fixture = fixture();
    let profile = &fixture.profile;
    seed_collection_namespace(profile);
    let plan = profile
        .preview_unified(
            &[ChangeRequest::Upsert(fixture.desired.clone())],
            false,
            Some(&CollectionNames::default()),
            &BTreeMap::new(),
        )
        .unwrap();
    let original = profile.config.join("cloudstorage");
    fs::rename(&original, profile.config.join("previous-cloudstorage")).unwrap();
    seed_collection_namespace(profile);
    assert!(
        profile
            .apply_unified_with(&plan, &BTreeMap::new(), &closed)
            .is_err()
    );
    assert!(profile.backup_history().unwrap().committed.is_empty());
    assert!(!Target::Shortcuts.path(profile).exists());
}

#[test]
fn tag_only_refresh_keeps_an_owned_grayscale_portrait() {
    let mut fixture = fixture();
    let profile = &fixture.profile;
    fixture.desired.status = InstallStatus::NotInstalled;
    let color = image(ImageFormat::Png, [210, 95, 10]);
    fixture.desired.artwork =
        vec![Artwork::from_bytes(ArtworkSlot::Portrait, color.clone()).unwrap()];
    let publish = profile
        .preview_with_portraits(&[ChangeRequest::Upsert(fixture.desired.clone())], true)
        .unwrap();
    let app_id = publish.changes()[0].app_id;
    profile.apply_with(&publish, &closed).unwrap();
    let art = Target::Art {
        app_id,
        slot: ArtworkSlot::Portrait,
    };
    let original = Target::OriginalPortrait { app_id };
    let grayscale = transaction::read(profile, &art).unwrap();
    fs::remove_file(original.path(profile)).unwrap();
    let implicit = profile
        .preview(&[ChangeRequest::RefreshStatus {
            source_id: fixture.desired.source_id.clone(),
            status: InstallStatus::Installed,
        }])
        .unwrap();
    assert_eq!(implicit.warnings().len(), 1);
    let tag_only = profile
        .preview(&[ChangeRequest::RefreshStatusTag {
            source_id: fixture.desired.source_id.clone(),
            status: InstallStatus::Installed,
        }])
        .unwrap();
    assert!(tag_only.warnings().is_empty());
    assert_eq!(tag_only.files().len(), 2);
    profile.apply_with(&tag_only, &closed).unwrap();
    let verified = profile.verified_managed().unwrap();
    assert_eq!(verified[0].status, InstallStatus::Installed);
    assert!(verified[0].has_owned_portrait && verified[0].grayscale_portrait);
    assert_eq!(transaction::read(profile, &art).unwrap(), grayscale);
    assert!(!original.path(profile).exists());
}

#[cfg(feature = "test-fixtures")]
#[test]
fn fixture_apply_checks_launcher_before_and_during_the_supplied_fence() {
    let fixture = fixture();
    let profile = &fixture.profile;
    let launcher = profile.location.root.join("steam.exe");
    let plan = upsert(&fixture);
    let confirmed = BTreeMap::new();
    let check = Cell::new(false);
    let before_commit = || {
        check.set(true);
        Ok(())
    };

    assert!(
        profile
            .apply_fixture_with_check(&plan, &confirmed, &closed, before_commit)
            .is_err()
    );
    assert!(!check.get());
    fs::write(&launcher, b"").unwrap();
    let change_launcher = || fs::write(&launcher, b"not empty");
    assert!(
        profile
            .apply_fixture_with_check(&plan, &confirmed, &change_launcher, before_commit)
            .is_err()
    );
    assert!(!check.get());
    assert!(profile.backup_history().unwrap().committed.is_empty());
    assert!(!Target::Shortcuts.path(profile).exists());

    fs::write(&launcher, b"").unwrap();
    let outcome = profile
        .apply_fixture_with_check(&plan, &confirmed, &closed, before_commit)
        .unwrap();
    assert!(check.get());
    assert_eq!(outcome.files_changed, 2);
    assert_eq!(profile.backup_history().unwrap().committed.len(), 1);
}

#[test]
fn visual_cues_reuse_a_legacy_original_without_cache_or_new_files() {
    use crate::cues::RenderSpec;
    let mut fixture = fixture();
    let profile = &fixture.profile;
    let color = image(ImageFormat::Png, [210, 95, 10]);
    let digest = files::hash(&color);
    fixture.desired.status = InstallStatus::NotInstalled;
    fixture.desired.artwork =
        vec![Artwork::from_bytes(ArtworkSlot::Portrait, color.clone()).unwrap()];
    let initial = profile
        .preview_with_portraits(&[ChangeRequest::Upsert(fixture.desired.clone())], true)
        .unwrap();
    let app_id = initial.changes()[0].app_id;
    profile.apply_with(&initial, &closed).unwrap();
    let original = Target::OriginalPortrait { app_id };
    let prior = transaction::read(profile, &original).unwrap();
    assert!(prior.is_some());
    for grayscale in [false, true, false] {
        let game = &profile.managed().unwrap()[0];
        let mut art = profile
            .retained_portrait(
                app_id,
                &digest,
                RenderSpec {
                    grayscale,
                    ..Default::default()
                },
            )
            .unwrap();
        if let Some(metadata) = game.artwork.get(&ArtworkSlot::Portrait) {
            art = art.for_owned_source(metadata.clone());
        }
        let review = profile
            .preview_scheduled_cues(&[ChangeRequest::RefreshArtwork {
                source_id: game.source_id.clone(),
                artwork: vec![art],
            }])
            .unwrap();
        profile.apply_live_artwork(&review, closed).unwrap();
        assert_eq!(profile.managed().unwrap()[0].grayscale_portrait, grayscale);
        assert_eq!(transaction::read(profile, &original).unwrap(), prior);
    }
    let grid = Target::Art {
        app_id,
        slot: ArtworkSlot::Portrait,
    }
    .path(profile);
    assert_eq!(fs::read(grid).unwrap(), color);
    fs::write(original.path(profile), b"edited").unwrap();
    assert!(
        profile
            .retained_portrait(app_id, &digest, RenderSpec::default())
            .is_err()
    );
}

#[test]
fn legacy_cue_mismatches_require_explicit_verified_cached_replacements() {
    use crate::cues::RenderSpec;
    let mut f = fixture();
    let profile = &f.profile;
    let slots = [ArtworkSlot::Portrait, ArtworkSlot::Hero];
    let old = image(ImageFormat::Png, [85, 10, 170]);
    f.desired.artwork = slots
        .map(|slot| Artwork::from_bytes(slot, old.clone()).unwrap())
        .into();
    let initial = upsert(&f);
    let app_id = initial.changes()[0].app_id;
    profile.apply_with(&initial, &closed).unwrap();
    let candidate = |slot, color| {
        let format = if slot == ArtworkSlot::Hero {
            ImageFormat::Jpeg
        } else {
            ImageFormat::Png
        };
        Artwork::from_cached_bytes(slot, image(format, color), RenderSpec::default())
            .unwrap()
            .for_owned_clean_digest(files::hash(&old))
    };
    let request = |artwork| {
        [ChangeRequest::RefreshArtwork {
            source_id: f.desired.source_id.clone(),
            artwork,
        }]
    };
    let assets = slots.map(|slot| candidate(slot, [40, 120, 180]));
    let skipped = profile
        .preview_live_artwork(&request(assets.clone().into()), false)
        .unwrap();
    assert!(skipped.slots().is_empty());
    assert_eq!(skipped.plan().warnings().len(), 2);
    let offers = skipped.plan().cached_replacements();
    assert_eq!(offers.len(), 2);
    let retry = profile
        .preview_artwork_only(&request(assets.clone().into()), false)
        .unwrap();
    assert_eq!(retry.cached_replacements(), offers);
    assert!(retry.files().is_empty());
    assert!(offers[0].authorize(assets[1].clone()).is_err());
    assert!(offers[0].authorize(candidate(slots[0], [1, 2, 3])).is_err());
    let approved = request(
        offers
            .iter()
            .zip(assets)
            .map(|(offer, asset)| {
                assert_eq!(offer.source_id(), f.desired.source_id);
                assert_eq!(offer.title(), f.desired.title);
                offer.authorize(asset).unwrap()
            })
            .collect(),
    );
    assert!(profile.preview_scheduled_cues(&approved).is_err());
    let review = profile.preview_live_artwork(&approved, false).unwrap();
    assert_eq!(review.slots().len(), 2);
    assert!(review.plan().warnings().is_empty());
    profile.apply_live_artwork(&review, closed).unwrap();
    let managed = &profile.managed().unwrap()[0];
    for offer in offers {
        assert!(matches!(&managed.artwork[&offer.slot()].source,
            crate::ArtworkSource::Cached { digest, .. } if digest == offer.cached_digest()));
    }
    let stale = profile.preview_artwork_only(&approved, false).unwrap();
    assert!(stale.files().is_empty());
    assert!(stale.cached_replacements().is_empty());
    assert_eq!(stale.warnings().len(), 2);
    assert!(!Target::OriginalPortrait { app_id }.path(profile).exists());
}

#[test]
fn external_legacy_edits_never_offer_or_accept_a_cached_replacement() {
    let mut f = fixture();
    let profile = &f.profile;
    let slot = ArtworkSlot::Hero;
    let old = image(ImageFormat::Png, [1, 2, 3]);
    f.desired
        .artwork
        .push(Artwork::from_bytes(slot, old.clone()).unwrap());
    let initial = upsert(&f);
    let app_id = initial.changes()[0].app_id;
    profile.apply_with(&initial, &closed).unwrap();
    let request = |asset| {
        [ChangeRequest::RefreshArtwork {
            source_id: f.desired.source_id.clone(),
            artwork: vec![asset],
        }]
    };
    let art =
        Artwork::from_cached_bytes(slot, image(ImageFormat::Png, [4, 5, 6]), Default::default())
            .unwrap()
            .for_owned_clean_digest(files::hash(&old));
    let plan = profile
        .preview_artwork_only(&request(art.clone()), false)
        .unwrap();
    let approved = plan.cached_replacements()[0]
        .authorize(art.clone())
        .unwrap();
    let grid = Target::Art { app_id, slot }.path(profile);
    fs::write(&grid, b"external artwork").unwrap();
    for asset in [art, approved] {
        let review = profile
            .preview_live_artwork(&request(asset), false)
            .unwrap();
        assert!(review.slots().is_empty());
        assert!(review.plan().cached_replacements().is_empty());
        assert_eq!(review.plan().warnings().len(), 1);
    }
    assert_eq!(fs::read(grid).unwrap(), b"external artwork");
}

#[test]
fn cached_cues_publish_restore_and_protect_original_without_profile_copy() {
    use crate::cues::RenderSpec;

    let mut fixture = fixture();
    let profile = &fixture.profile;
    let base = image(ImageFormat::Jpeg, [85, 10, 170]);
    let clean = Artwork::from_bytes(ArtworkSlot::Portrait, base.clone()).unwrap();
    fixture.desired.artwork = vec![
        Artwork::from_cached_bytes(
            ArtworkSlot::Portrait,
            base.clone(),
            RenderSpec {
                grayscale: true,
                ..RenderSpec::default()
            },
        )
        .unwrap(),
    ];
    let initial = upsert(&fixture);
    let app_id = initial.changes()[0].app_id;
    profile.apply_with(&initial, &closed).unwrap();
    assert!(!Target::OriginalPortrait { app_id }.path(profile).exists());
    let managed = &profile.managed().unwrap()[0];
    assert!(managed.grayscale_portrait);
    let prior = managed.artwork[&ArtworkSlot::Portrait].clone();
    let legacy = profile
        .preview_scheduled_portraits(&BTreeMap::from([(managed.source_id.clone(), false)]))
        .unwrap();
    assert!(legacy.slots().is_empty());

    let request = ChangeRequest::RefreshArtwork {
        source_id: managed.source_id.clone(),
        artwork: vec![
            Artwork::from_cached_bytes(ArtworkSlot::Portrait, base.clone(), RenderSpec::default())
                .unwrap()
                .for_owned_source(prior),
        ],
    };
    let plan = profile
        .preview_scheduled_grayscale_cues(&[request])
        .unwrap();
    profile.apply_live_artwork(&plan, closed).unwrap();
    let grid = Target::Art {
        app_id,
        slot: ArtworkSlot::Portrait,
    }
    .path(profile);
    assert_eq!(fs::read(grid).unwrap(), clean.bytes.as_ref());
    assert_eq!(
        profile.protected_artwork_sources().unwrap(),
        [files::hash(&base)].into()
    );
}

#[test]
fn scheduled_cues_cannot_create_or_remove_fallbacks() {
    use crate::cues::RenderSpec;

    let fixture = fixture();
    let profile = &fixture.profile;
    let source_id = fixture.desired.source_id.clone();
    let request = |art| ChangeRequest::RefreshArtwork {
        source_id: source_id.clone(),
        artwork: vec![art],
    };
    assert!(
        profile
            .preview_scheduled_cues(&[request(Artwork::fallback_portrait(RenderSpec::default()))])
            .is_err()
    );
    assert!(
        profile
            .preview_scheduled_cues(&[request(Artwork::remove_fallback_portrait())])
            .is_err()
    );
}

#[test]
fn owned_fallback_tracks_committed_title_and_only_removes_unchanged_bytes() {
    use crate::{ArtworkSource, cues::RenderSpec};

    let mut fixture = fixture();
    fixture.desired.artwork = vec![Artwork::fallback_portrait(RenderSpec::default())];
    let initial = upsert(&fixture);
    let app_id = initial.changes()[0].app_id;
    fixture.profile.apply_with(&initial, &closed).unwrap();
    let grid = Target::Art {
        app_id,
        slot: ArtworkSlot::Portrait,
    }
    .path(&fixture.profile);
    let original = fs::read(&grid).unwrap();

    fixture.desired.artwork.clear();
    let old_title = std::mem::replace(&mut fixture.desired.title, "Renamed Game".into());
    let renamed = fixture
        .profile
        .preview(&[ChangeRequest::Rename {
            source_id: fixture.desired.source_id.clone(),
            old_title,
            title: fixture.desired.title.clone(),
        }])
        .unwrap();
    let profile = &fixture.profile;
    profile.apply_with(&renamed, &closed).unwrap();
    let published = fs::read(&grid).unwrap();
    assert_ne!(published, original);
    let managed = &profile.managed().unwrap()[0];
    assert_eq!(
        managed.artwork[&ArtworkSlot::Portrait].source,
        ArtworkSource::Fallback {
            title: fixture.desired.title.clone()
        }
    );

    let remove = ChangeRequest::RefreshArtwork {
        source_id: fixture.desired.source_id.clone(),
        artwork: vec![Artwork::remove_fallback_portrait()],
    };
    fs::write(&grid, &original).unwrap();
    let skipped = profile
        .preview_live_artwork(std::slice::from_ref(&remove), false)
        .unwrap();
    assert!(skipped.slots().is_empty());
    fs::write(&grid, published).unwrap();
    let removal = profile.preview_live_artwork(&[remove], false).unwrap();
    profile.apply_live_artwork(&removal, closed).unwrap();
    assert!(!grid.exists());
    let restore = profile.preview_restore().unwrap().unwrap();
    profile.restore_with(&restore, &closed).unwrap();
    assert!(grid.exists());
}

#[test]
#[ignore = "synthetic 250-game storage experiment"]
fn visual_cues_storage_footprint() {
    use crate::cues::{Corner, RenderSpec};
    use std::time::Instant;

    fn bytes_in(path: &std::path::Path) -> u64 {
        let Ok(entries) = fs::read_dir(path) else {
            return 0;
        };
        entries
            .map(|item| {
                let item = item.unwrap();
                let metadata = item.metadata().unwrap();
                if metadata.is_dir() {
                    bytes_in(&item.path())
                } else {
                    metadata.len()
                }
            })
            .sum()
    }

    let workspace = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap();
    let fixture = fixture_at(workspace.join("target/visual-cues"));
    let profile = &fixture.profile;
    let cache = fixture._directory.path().join("artwork-cache");
    fs::create_dir(&cache).unwrap();
    let base = |width, height, color| {
        let mut output = Cursor::new(Vec::new());
        DynamicImage::ImageRgb8(RgbImage::from_pixel(width, height, Rgb(color)))
            .write_to(&mut output, ImageFormat::Png)
            .unwrap();
        let bytes = output.into_inner();
        fs::write(cache.join(files::hash(&bytes)), &bytes).unwrap();
        bytes
    };
    let portrait = base(600, 900, [105, 35, 65]);
    let hero = base(1920, 620, [54, 89, 174]);
    let snapshot = |path: &std::path::Path| {
        fs::read_dir(path)
            .unwrap()
            .map(|item| {
                let item = item.unwrap();
                let data = fs::read(item.path()).unwrap();
                (item.file_name(), data.len(), files::hash(&data))
            })
            .collect::<BTreeSet<_>>()
    };
    let cache_snapshot = || snapshot(&cache);
    let original_cache = cache_snapshot();
    let profile_originals = || {
        fs::read_dir(&profile.state)
            .unwrap()
            .map(Result::unwrap)
            .filter(|item| {
                item.file_name()
                    .to_string_lossy()
                    .ends_with("-original-portrait.png")
            })
            .map(|item| item.metadata().unwrap().len())
            .sum::<u64>()
    };
    let stage_bytes = Cell::new(0);
    let count_stage = |plan: &Plan| {
        for edit in &plan.edits {
            stage_bytes.set(
                stage_bytes
                    .get()
                    .max(edit.after.as_ref().map_or(0, |bytes| bytes.len())),
            );
        }
    };
    let report = |stage: &str, elapsed: std::time::Duration| {
        println!(
            "{stage}: {elapsed:?}, cache={} files/{} bytes, grid={} bytes, ledger={} bytes, backups={} bytes, profile originals={} bytes",
            cache_snapshot().len(),
            bytes_in(&cache),
            bytes_in(&profile.config.join("grid")),
            fs::metadata(Target::Ledger.path(profile)).unwrap().len(),
            bytes_in(&profile.state.join("backups")),
            profile_originals()
        );
        println!(
            "Largest single staged replacement: {} bytes",
            stage_bytes.replace(0)
        );
        assert_eq!(cache_snapshot(), original_cache);
        assert_eq!(profile_originals(), 0);
    };

    let begin = Instant::now();
    let mut requests = Vec::new();
    let clean_portrait = Artwork::from_cached_bytes(
        ArtworkSlot::Portrait,
        portrait.clone(),
        RenderSpec::default(),
    )
    .unwrap();
    let clean_hero =
        Artwork::from_cached_bytes(ArtworkSlot::Hero, hero.clone(), RenderSpec::default()).unwrap();
    for index in 0..250 {
        let mut item = fixture.desired.clone();
        item.source_id = format!("epic:bench:game:{index}");
        item.title = format!("Synthetic Game {index:03}");
        item.token = format!("bench_{index:016x}");
        item.artwork = vec![clean_hero.clone()];
        if index % 10 != 0 {
            item.artwork.push(clean_portrait.clone());
        }
        requests.push(ChangeRequest::Upsert(item));
    }
    for batch in requests.chunks(25) {
        let reviewed = profile.preview(batch).unwrap();
        count_stage(&reviewed);
        profile.apply_with(&reviewed, &closed).unwrap();
    }
    report("baseline", begin.elapsed());
    let grid = profile.config.join("grid");
    let original_grid = snapshot(&grid);
    let begin = Instant::now();
    let preview_spec = RenderSpec {
        grayscale: true,
        stores: vec![("Epic".into(), 0x245450)],
        ..RenderSpec::default()
    };
    crate::cues::render(ArtworkSlot::Portrait, &portrait, &preview_spec).unwrap();
    crate::cues::fallback("Synthetic Game Preview").unwrap();
    report("in-memory preview", begin.elapsed());

    for (stage, enabled, installed, scheduled) in [
        ("enabled", true, false, false),
        ("installed", true, true, true),
        ("installed unchanged", true, true, true),
        ("uninstalled", true, false, true),
        ("disabled", false, true, false),
    ] {
        let begin = Instant::now();
        let spec_for = |slot| {
            if enabled {
                RenderSpec {
                    grayscale: slot == ArtworkSlot::Portrait && !installed,
                    status: (!installed).then_some(Corner::TopRight),
                    stores: vec![("Epic".into(), 0x245450)],
                    store_corner: Corner::BottomRight,
                }
            } else {
                RenderSpec::default()
            }
        };
        let renders = [
            (
                ArtworkSlot::Portrait,
                Artwork::from_cached_bytes(
                    ArtworkSlot::Portrait,
                    portrait.clone(),
                    spec_for(ArtworkSlot::Portrait),
                )
                .unwrap(),
            ),
            (
                ArtworkSlot::Hero,
                Artwork::from_cached_bytes(
                    ArtworkSlot::Hero,
                    hero.clone(),
                    spec_for(ArtworkSlot::Hero),
                )
                .unwrap(),
            ),
        ];
        let mut batch = Vec::new();
        for managed in profile.managed().unwrap() {
            let mut artwork = Vec::new();
            for (slot, rendered) in &renders {
                let slot = *slot;
                let spec = spec_for(slot);
                let next = match managed.artwork.get(&slot) {
                    Some(prior) if matches!(prior.source, crate::ArtworkSource::Cached { .. }) => {
                        rendered.clone().for_owned_source(prior.clone())
                    }
                    Some(prior) if enabled => {
                        Artwork::fallback_portrait(spec).for_owned_source(prior.clone())
                    }
                    Some(prior) => {
                        Artwork::remove_fallback_portrait().for_owned_source(prior.clone())
                    }
                    None if enabled && slot == ArtworkSlot::Portrait => {
                        Artwork::fallback_portrait(spec)
                    }
                    None => continue,
                };
                artwork.push(next);
            }
            batch.push(ChangeRequest::RefreshArtwork {
                source_id: managed.source_id,
                artwork,
            });
            if batch.len() == 25 {
                let reviewed = if scheduled {
                    profile.preview_scheduled_cues(&batch)
                } else {
                    profile.preview_live_artwork(&batch, false)
                }
                .unwrap();
                count_stage(reviewed.plan());
                let outcome = profile.apply_live_artwork(&reviewed, closed).unwrap();
                if stage == "installed unchanged" {
                    assert_eq!(outcome.files_changed, 0);
                }
                batch.clear();
            }
        }
        assert!(batch.is_empty());
        report(stage, begin.elapsed());
    }
    assert_eq!(snapshot(&grid), original_grid);
}

#[test]
fn changed_managed_artwork_requires_exact_manual_approval() {
    let mut fixture = fixture();
    let profile = &fixture.profile;
    let slots = [
        ArtworkSlot::Portrait,
        ArtworkSlot::Landscape,
        ArtworkSlot::Hero,
        ArtworkSlot::Logo,
    ];
    let original = image(ImageFormat::Png, [195, 20, 40]);
    let external = image(ImageFormat::Png, [44, 21, 89]);
    let selected = image(ImageFormat::Png, [10, 200, 150]);
    fixture.desired.artwork = slots
        .iter()
        .map(|slot| Artwork::from_bytes(*slot, original.clone()).unwrap())
        .collect();
    let initial = upsert(&fixture);
    let app_id = initial.changes()[0].app_id;
    profile.apply_with(&initial, &closed).unwrap();

    for slot in slots {
        let path = Target::Art { app_id, slot }.path(profile);
        fs::write(&path, &external).unwrap();
        let art = if matches!(slot, ArtworkSlot::Portrait | ArtworkSlot::Hero) {
            Artwork::from_cached_bytes(slot, selected.clone(), Default::default()).unwrap()
        } else {
            Artwork::from_bytes(slot, selected.clone()).unwrap()
        };
        let request = |art| ChangeRequest::RefreshArtwork {
            source_id: fixture.desired.source_id.clone(),
            artwork: vec![art],
        };
        let review = profile
            .preview_live_artwork(&[request(art.clone())], false)
            .unwrap();
        assert!(review.slots().is_empty());
        let [approval] = review.plan().changed_artwork() else {
            panic!("expected one replacement approval for {slot:?}");
        };
        assert_eq!(approval.slot(), slot);
        assert_eq!(approval.source_id(), fixture.desired.source_id);
        let altered_selection = Artwork::from_bytes(slot, original.clone())
            .unwrap()
            .with_changed_approval(approval.clone());
        assert!(
            profile
                .preview_live_artwork(&[request(altered_selection)], false)
                .is_err()
        );

        let approved = request(art.with_changed_approval(approval.clone()));
        assert!(
            profile
                .preview_scheduled_cues(std::slice::from_ref(&approved))
                .is_err()
        );
        let reviewed = profile
            .preview_live_artwork(std::slice::from_ref(&approved), false)
            .unwrap();
        assert_eq!(reviewed.slots()[0].slot, slot);
        fs::write(&path, &original).unwrap();
        assert!(profile.apply_live_artwork(&reviewed, closed).is_err());
        assert_eq!(fs::read(&path).unwrap(), original);

        fs::write(&path, &external).unwrap();
        if slot == ArtworkSlot::Logo {
            let plan = profile.preview_artwork_only(&[approved], false).unwrap();
            profile.apply_with(&plan, &closed).unwrap();
        } else {
            profile.apply_live_artwork(&reviewed, closed).unwrap();
        }
        assert_eq!(fs::read(&path).unwrap(), selected);
    }
    assert_eq!(profile.backup_history().unwrap().committed.len(), 5);
    let restore = profile.preview_restore().unwrap().unwrap();
    profile.restore_with(&restore, &closed).unwrap();
    let logo = Target::Art {
        app_id,
        slot: ArtworkSlot::Logo,
    };
    assert_eq!(fs::read(logo.path(profile)).unwrap(), external);
}

mod sync_measurements;
