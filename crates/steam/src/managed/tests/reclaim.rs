use super::*;

fn delete_shortcut(profile: &ManagedProfile, app_id: u32) {
    let path = Target::Shortcuts.path(profile);
    let mut document = Document::read(Some(&fs::read(&path).unwrap())).unwrap();
    document
        .records
        .remove(document.record(app_id).unwrap().unwrap());
    fs::write(path, document.encode().unwrap()).unwrap();
}

#[test]
fn readd_reclaims_orphan_original_before_and_after_reconciliation() {
    for reconcile in [false, true] {
        let mut fixture = fixture();
        let profile = &fixture.profile;
        fixture.desired.status = InstallStatus::NotInstalled;
        fixture.desired.artwork = vec![
            Artwork::from_bytes(
                ArtworkSlot::Portrait,
                image(ImageFormat::Png, [200, 50, 25]),
            )
            .unwrap(),
        ];
        let initial = profile
            .preview_with_portraits(&[ChangeRequest::Upsert(fixture.desired.clone())], true)
            .unwrap();
        profile.apply_with(&initial, &closed).unwrap();
        let app_id = initial.changes()[0].app_id;
        let portrait = Target::Art {
            app_id,
            slot: ArtworkSlot::Portrait,
        }
        .path(profile);
        let original = Target::OriginalPortrait { app_id }.path(profile);
        let color = fs::read(&original).unwrap();
        let gray = fs::read(&portrait).unwrap();
        delete_shortcut(profile, app_id);
        fs::remove_file(&portrait).unwrap();
        if reconcile {
            profile.reconcile_removed_with(&closed).unwrap();
        }
        fixture.desired.artwork = vec![Artwork::fallback_portrait(Default::default())];
        let plan = profile
            .preview_with_portraits(&[ChangeRequest::Upsert(fixture.desired.clone())], true)
            .unwrap();
        profile.apply_with(&plan, &closed).unwrap();
        assert_eq!(plan.changes()[0].kind, ChangeKind::Add);
        assert_eq!(fs::read(&original).unwrap(), color);
        assert_eq!(fs::read(&portrait).unwrap(), gray);
    }
}

#[test]
fn readd_rejects_artwork_changed_after_review() {
    let mut fixture = fixture();
    let profile = &fixture.profile;
    fixture.desired.artwork = vec![
        Artwork::from_bytes(ArtworkSlot::Hero, image(ImageFormat::Png, [200, 50, 25])).unwrap(),
    ];
    let initial = upsert(&fixture);
    profile.apply_with(&initial, &closed).unwrap();
    let app_id = initial.changes()[0].app_id;
    delete_shortcut(profile, app_id);
    profile.reconcile_removed_with(&closed).unwrap();
    fixture.desired.artwork.clear();
    let plan = upsert(&fixture);
    let hero = Target::Art {
        app_id,
        slot: ArtworkSlot::Hero,
    }
    .path(profile);
    fs::write(&hero, image(ImageFormat::Png, [25, 50, 100])).unwrap();
    assert!(profile.apply_with(&plan, &closed).is_err());
    let error = profile
        .preview(&[ChangeRequest::Upsert(fixture.desired)])
        .err()
        .unwrap();
    let conflict = error
        .get_ref()
        .unwrap()
        .downcast_ref::<crate::ArtworkConflict>()
        .unwrap();
    assert_eq!(conflict.app_id, app_id);
    assert_eq!(conflict.slot, ArtworkSlot::Hero);
    assert_eq!(conflict.kind, crate::ArtworkConflictKind::ForeignGrid);
}

#[test]
fn readd_does_not_reach_past_a_newer_claim_for_the_same_id() {
    let mut fixture = fixture();
    let profile = &fixture.profile;
    fixture.desired.artwork =
        vec![Artwork::from_bytes(ArtworkSlot::Hero, image(ImageFormat::Png, [2, 3, 4])).unwrap()];
    let initial = upsert(&fixture);
    profile.apply_with(&initial, &closed).unwrap();
    let remove = profile
        .preview(&[ChangeRequest::Remove {
            source_id: fixture.desired.source_id.clone(),
        }])
        .unwrap();
    profile.apply_with(&remove, &closed).unwrap();
    let mut other = fixture.desired.clone();
    other.source_id = "gog:123".into();
    other.token = "abcd_0123456789abce".into();
    let other_plan = profile.preview(&[ChangeRequest::Upsert(other)]).unwrap();
    let app_id = other_plan.changes()[0].app_id;
    assert_eq!(app_id, initial.changes()[0].app_id);
    profile.apply_with(&other_plan, &closed).unwrap();
    delete_shortcut(profile, app_id);
    profile.reconcile_removed_with(&closed).unwrap();

    let error = profile
        .preview(&[ChangeRequest::Upsert(fixture.desired)])
        .err()
        .unwrap();
    let conflict = error
        .get_ref()
        .unwrap()
        .downcast_ref::<crate::ArtworkConflict>()
        .unwrap();
    assert_eq!(conflict.slot, ArtworkSlot::Hero);
    assert_eq!(conflict.kind, crate::ArtworkConflictKind::ForeignGrid);
}

#[test]
fn readd_rejects_identical_artwork_reintroduced_after_managed_removal() {
    let mut fixture = fixture();
    let profile = &fixture.profile;
    fixture.desired.artwork =
        vec![Artwork::from_bytes(ArtworkSlot::Hero, image(ImageFormat::Png, [2, 3, 4])).unwrap()];
    let initial = upsert(&fixture);
    profile.apply_with(&initial, &closed).unwrap();
    let app_id = initial.changes()[0].app_id;
    let hero = Target::Art {
        app_id,
        slot: ArtworkSlot::Hero,
    }
    .path(profile);
    let image = fs::read(&hero).unwrap();
    let remove = profile
        .preview(&[ChangeRequest::Remove {
            source_id: fixture.desired.source_id.clone(),
        }])
        .unwrap();
    profile.apply_with(&remove, &closed).unwrap();
    fs::write(hero, image).unwrap();

    let error = profile
        .preview(&[ChangeRequest::Upsert(fixture.desired)])
        .err()
        .unwrap();
    let conflict = error
        .get_ref()
        .unwrap()
        .downcast_ref::<crate::ArtworkConflict>()
        .unwrap();
    assert_eq!(conflict.slot, ArtworkSlot::Hero);
    assert_eq!(conflict.kind, crate::ArtworkConflictKind::ForeignGrid);
}

#[test]
fn readd_from_history_after_other_changes_uses_a_new_cached_selection() {
    let mut fixture = fixture();
    let profile = &fixture.profile;
    fixture.desired.status = InstallStatus::NotInstalled;
    let original = image(ImageFormat::Png, [30, 65, 90]);
    fixture.desired.artwork =
        vec![Artwork::from_bytes(ArtworkSlot::Portrait, original.clone()).unwrap()];
    let first = profile
        .preview_with_portraits(&[ChangeRequest::Upsert(fixture.desired.clone())], true)
        .unwrap();
    profile.apply_with(&first, &closed).unwrap();
    let app_id = first.changes()[0].app_id;
    let portrait = Target::Art {
        app_id,
        slot: ArtworkSlot::Portrait,
    }
    .path(profile);
    delete_shortcut(profile, app_id);
    let mut other = fixture.desired.clone();
    other.source_id = "gog:123".into();
    other.title = "Another game".into();
    other.token = "abcd_0123456789abce".into();
    other.artwork.clear();
    let add = profile
        .preview(&[ChangeRequest::Upsert(other.clone())])
        .unwrap();
    profile.apply_with(&add, &closed).unwrap();
    let edit = profile
        .preview(&[ChangeRequest::RefreshArtwork {
            source_id: other.source_id,
            artwork: vec![Artwork::from_bytes(ArtworkSlot::Hero, original.clone()).unwrap()],
        }])
        .unwrap();
    profile.apply_with(&edit, &closed).unwrap();
    fs::remove_file(&portrait).unwrap();

    let replacement = image(ImageFormat::Png, [120, 50, 10]);
    fixture.desired.token = "abcd_0123456789abcf".into();
    fixture.desired.artwork = vec![
        Artwork::from_cached_bytes(
            ArtworkSlot::Portrait,
            replacement.clone(),
            Default::default(),
        )
        .unwrap(),
    ];
    let plan = upsert(&fixture);
    let retained = Target::OriginalPortrait { app_id }.path(profile);
    assert_eq!(fs::read(&retained).unwrap(), original);
    profile.apply_with(&plan, &closed).unwrap();
    assert_eq!(profile.verified_managed().unwrap().len(), 2);
    assert_eq!(fs::read(&portrait).unwrap(), replacement);
    assert!(!retained.exists());
    let restore = profile.preview_restore().unwrap().unwrap();
    profile.restore_with(&restore, &closed).unwrap();
    assert_eq!(fs::read(retained).unwrap(), original);
    assert!(!portrait.exists());
}

#[test]
fn readd_after_backup_expiry_requires_matching_clean_portrait_and_empty_grid() {
    let mut fixture = fixture();
    let profile = &fixture.profile;
    let original = image(ImageFormat::Png, [19, 85, 221]);
    fixture.desired.status = InstallStatus::NotInstalled;
    fixture.desired.artwork =
        vec![Artwork::from_bytes(ArtworkSlot::Portrait, original.clone()).unwrap()];
    let first = profile
        .preview_with_portraits(&[ChangeRequest::Upsert(fixture.desired.clone())], true)
        .unwrap();
    profile.apply_with(&first, &closed).unwrap();
    let app_id = first.changes()[0].app_id;
    let retained = Target::OriginalPortrait { app_id }.path(profile);
    let portrait = Target::Art {
        app_id,
        slot: ArtworkSlot::Portrait,
    }
    .path(profile);
    delete_shortcut(profile, app_id);
    profile.reconcile_removed_with(&closed).unwrap();
    let mut other = fixture.desired.clone();
    other.source_id = "gog:222".into();
    other.token = "another_0123456789abce".into();
    for i in 0..transaction::RETAINED_UPDATES {
        other.title = format!("Another game {i}");
        let plan = profile
            .preview(&[ChangeRequest::Upsert(other.clone())])
            .unwrap();
        profile.apply_with(&plan, &closed).unwrap();
    }
    let cached = |bytes| {
        Artwork::from_cached_bytes(
            ArtworkSlot::Portrait,
            bytes,
            crate::cues::RenderSpec {
                grayscale: true,
                ..Default::default()
            },
        )
        .unwrap()
    };
    let request = |bytes| {
        let mut desired = fixture.desired.clone();
        desired.artwork = vec![cached(bytes)];
        profile.preview(&[ChangeRequest::Upsert(desired)])
    };
    // Cache equality cannot authorize a Steam grid file, even if it is unchanged.
    assert!(request(original.clone()).is_err());
    let rendered = cached(original.clone()).bytes;
    assert_ne!(rendered.as_ref(), original.as_slice());
    fs::remove_file(&portrait).unwrap();
    let unrelated = image(ImageFormat::Png, [200, 80, 10]);
    assert!(request(unrelated.clone()).is_err());
    assert_eq!(fs::read(&retained).unwrap(), original);
    let review = request(original.clone()).unwrap();
    fs::write(&retained, &unrelated).unwrap();
    assert!(profile.apply_with(&review, &closed).is_err());
    assert!(!portrait.exists());
    assert_eq!(fs::read(&retained).unwrap(), unrelated);
    fs::write(&retained, &original).unwrap();
    let fresh = request(original.clone()).unwrap();
    profile.apply_with(&fresh, &closed).unwrap();
    assert_eq!(fs::read(&portrait).unwrap(), rendered.as_ref());
    assert!(!retained.exists());
    assert_eq!(profile.verified_managed().unwrap().len(), 2);
    let restore = profile.preview_restore().unwrap().unwrap();
    profile.restore_with(&restore, &closed).unwrap();
    assert_eq!(fs::read(retained).unwrap(), original);
    assert!(!portrait.exists());
}
