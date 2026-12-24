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
fn readd_respects_cleared_portrait_before_and_after_reconciliation() {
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
        assert!(!portrait.exists());
        assert!(
            plan.warnings()
                .iter()
                .any(|warning| warning.contains("cleared"))
        );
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
    let before = fs::read(&hero).unwrap();
    let fresh = upsert(&fixture);
    assert_eq!(fresh.changes()[0].kind, ChangeKind::Add);
    assert!(
        fresh
            .warnings()
            .iter()
            .any(|warning| warning.contains("Hero"))
    );
    profile.apply_with(&fresh, &closed).unwrap();
    assert_eq!(fs::read(hero).unwrap(), before);
    assert_eq!(
        profile
            .artwork_slot_states(&[(fixture.desired.source_id, ArtworkSlot::Hero)])
            .unwrap()
            .into_values()
            .next(),
        Some(crate::ArtworkSlotState::External)
    );
}

#[test]
fn readd_does_not_reach_past_a_newer_claim_for_the_same_id() {
    let mut fixture = fixture();
    let profile = &fixture.profile;
    fixture.desired.artwork =
        vec![Artwork::from_bytes(ArtworkSlot::Hero, image(ImageFormat::Png, [2, 3, 4])).unwrap()];
    let initial = upsert(&fixture);
    profile.apply_with(&initial, &closed).unwrap();
    let id = initial.changes()[0].app_id;
    delete_shortcut(profile, id);
    profile.reconcile_removed_with(&closed).unwrap();
    let mut other = fixture.desired.clone();
    other.source_id = "gog:123".into();
    other.token = "abcd_0123456789abce".into();
    let other_plan = profile.preview(&[ChangeRequest::Upsert(other)]).unwrap();
    let app_id = other_plan.changes()[0].app_id;
    assert_eq!(app_id, id);
    assert_eq!(other_plan.changes()[0].artwork_changes, 0);
    profile.apply_with(&other_plan, &closed).unwrap();
    delete_shortcut(profile, app_id);
    profile.reconcile_removed_with(&closed).unwrap();

    let plan = upsert(&fixture);
    assert_eq!(plan.changes()[0].kind, ChangeKind::Add);
    assert_eq!(plan.changes()[0].artwork_changes, 0);
    assert!(
        plan.warnings()
            .iter()
            .any(|warning| warning.contains("Hero"))
    );
    profile.apply_with(&plan, &closed).unwrap();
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

    let plan = upsert(&fixture);
    assert_eq!(plan.changes()[0].kind, ChangeKind::Add);
    assert_eq!(plan.changes()[0].artwork_changes, 0);
    assert!(
        plan.warnings()
            .iter()
            .any(|warning| warning.contains("Hero"))
    );
    profile.apply_with(&plan, &closed).unwrap();
}

#[test]
fn readd_with_receipt_after_other_changes_uses_a_new_cached_selection() {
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
fn readd_after_backup_expiry_uses_receipt_and_fresh_portrait() {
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
    other.artwork.clear();
    for i in 0..transaction::RETAINED_UPDATES {
        other.source_id = format!("gog:{}", 222 + i);
        other.token = format!("another_{i:014x}");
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
    fs::remove_file(&portrait).unwrap();
    let unrelated = image(ImageFormat::Png, [200, 80, 10]);
    let rendered = cached(unrelated.clone()).bytes;
    let review = request(unrelated.clone()).unwrap();
    assert_eq!(review.changes()[0].artwork_changes, 1);
    fs::write(&retained, &unrelated).unwrap();
    assert!(profile.apply_with(&review, &closed).is_err());
    assert!(!portrait.exists());
    assert_eq!(fs::read(&retained).unwrap(), unrelated);
    let preserve = request(unrelated.clone()).unwrap();
    assert_eq!(preserve.changes()[0].artwork_changes, 0);
    assert!(
        preserve
            .warnings()
            .iter()
            .any(|warning| warning.contains("retained color"))
    );
    fs::write(&retained, &original).unwrap();
    let fresh = request(unrelated).unwrap();
    profile.apply_with(&fresh, &closed).unwrap();
    assert_eq!(fs::read(&portrait).unwrap(), rendered.as_ref());
    assert!(!retained.exists());
    assert_eq!(
        profile.verified_managed().unwrap().len(),
        transaction::RETAINED_UPDATES + 1
    );
    let restore = profile.preview_restore().unwrap().unwrap();
    profile.restore_with(&restore, &closed).unwrap();
    assert_eq!(fs::read(retained).unwrap(), original);
    assert!(!portrait.exists());
}

#[test]
fn expired_receipt_preserves_external_hero_and_adds_fresh_portrait() {
    let mut fixture = fixture();
    let profile = &fixture.profile;
    let original = image(ImageFormat::Png, [200, 50, 25]);
    fixture.desired.artwork =
        vec![Artwork::from_bytes(ArtworkSlot::Hero, original.clone()).unwrap()];
    let initial = upsert(&fixture);
    profile.apply_with(&initial, &closed).unwrap();
    let app_id = initial.changes()[0].app_id;
    delete_shortcut(profile, app_id);
    profile.reconcile_removed_with(&closed).unwrap();

    let ledger = Target::Ledger.path(profile);
    let mut recorded: serde_json::Value =
        serde_json::from_slice(&fs::read(&ledger).unwrap()).unwrap();
    recorded["artwork_receipts"][app_id.to_string()]["day"] = 0.into();
    fs::write(&ledger, serde_json::to_vec(&recorded).unwrap()).unwrap();

    let selected = image(ImageFormat::Png, [100, 80, 150]);
    fixture.desired.artwork = vec![
        Artwork::from_bytes(ArtworkSlot::Portrait, selected.clone()).unwrap(),
        Artwork::from_bytes(ArtworkSlot::Hero, selected.clone()).unwrap(),
    ];
    let review = upsert(&fixture);
    assert_eq!(review.changes()[0].artwork_changes, 1);
    profile.apply_with(&review, &closed).unwrap();
    let slot_path = |slot| Target::Art { app_id, slot }.path(profile);
    assert_eq!(fs::read(slot_path(ArtworkSlot::Hero)).unwrap(), original);
    assert_eq!(
        fs::read(slot_path(ArtworkSlot::Portrait)).unwrap(),
        selected
    );
    let states = profile
        .artwork_slot_states(&[
            (fixture.desired.source_id.clone(), ArtworkSlot::Portrait),
            (fixture.desired.source_id.clone(), ArtworkSlot::Hero),
            (fixture.desired.source_id.clone(), ArtworkSlot::Logo),
        ])
        .unwrap();
    assert_eq!(
        states[&(fixture.desired.source_id.clone(), ArtworkSlot::Portrait)],
        crate::ArtworkSlotState::Intact
    );
    assert_eq!(
        states[&(fixture.desired.source_id.clone(), ArtworkSlot::Hero)],
        crate::ArtworkSlotState::External
    );
    assert_eq!(
        states[&(fixture.desired.source_id.clone(), ArtworkSlot::Logo)],
        crate::ArtworkSlotState::NeverSupplied
    );

    let art = Artwork::from_bytes(ArtworkSlot::Hero, selected.clone()).unwrap();
    let request = |art| ChangeRequest::RefreshArtwork {
        source_id: fixture.desired.source_id.clone(),
        artwork: vec![art],
    };
    let offered = profile
        .preview_live_artwork(&[request(art.clone())], false)
        .unwrap();
    assert!(offered.slots().is_empty());
    let [approval] = offered.plan().changed_artwork() else {
        panic!("expected an approval to replace the external hero");
    };
    let approved = profile
        .preview_live_artwork(
            &[request(art.with_changed_approval(approval.clone()))],
            false,
        )
        .unwrap();
    profile.apply_live_artwork(&approved, closed).unwrap();
    assert_eq!(fs::read(slot_path(ArtworkSlot::Hero)).unwrap(), selected);
    let restore = profile.preview_restore().unwrap().unwrap();
    profile.restore_with(&restore, &closed).unwrap();
    assert_eq!(fs::read(slot_path(ArtworkSlot::Hero)).unwrap(), original);
}

#[test]
fn cleared_portrait_and_replaced_hero_are_classified_independently() {
    let mut fixture = fixture();
    let profile = &fixture.profile;
    let initial_bytes = image(ImageFormat::Png, [45, 80, 150]);
    fixture.desired.status = InstallStatus::NotInstalled;
    fixture.desired.artwork = [ArtworkSlot::Portrait, ArtworkSlot::Hero]
        .into_iter()
        .map(|slot| Artwork::from_bytes(slot, initial_bytes.clone()).unwrap())
        .collect();
    let initial = profile
        .preview_with_portraits(&[ChangeRequest::Upsert(fixture.desired.clone())], true)
        .unwrap();
    profile.apply_with(&initial, &closed).unwrap();
    let app_id = initial.changes()[0].app_id;
    let slot_path = |slot| Target::Art { app_id, slot }.path(profile);
    fs::remove_file(Target::OriginalPortrait { app_id }.path(profile)).unwrap();
    assert_eq!(
        profile
            .artwork_slot_states(&[(fixture.desired.source_id.clone(), ArtworkSlot::Portrait)])
            .unwrap()
            .into_values()
            .next(),
        Some(crate::ArtworkSlotState::MissingSource)
    );
    fs::remove_file(slot_path(ArtworkSlot::Portrait)).unwrap();
    let external = image(ImageFormat::Png, [12, 39, 64]);
    fs::write(slot_path(ArtworkSlot::Hero), &external).unwrap();
    let states = profile
        .artwork_slot_states(&[
            (fixture.desired.source_id.clone(), ArtworkSlot::Portrait),
            (fixture.desired.source_id.clone(), ArtworkSlot::Hero),
        ])
        .unwrap();
    assert_eq!(
        states[&(fixture.desired.source_id.clone(), ArtworkSlot::Portrait)],
        crate::ArtworkSlotState::Cleared
    );
    assert_eq!(
        states[&(fixture.desired.source_id.clone(), ArtworkSlot::Hero)],
        crate::ArtworkSlotState::External
    );
    fixture.desired.artwork[0] = fixture.desired.artwork[0]
        .clone()
        .with_portrait_grayscale(Some(false));
    let request = ChangeRequest::RefreshArtwork {
        source_id: fixture.desired.source_id.clone(),
        artwork: fixture.desired.artwork,
    };
    let review = profile.preview_live_artwork(&[request], false).unwrap();
    assert_eq!(review.slots().len(), 1);
    assert_eq!(review.slots()[0].slot, ArtworkSlot::Portrait);
    profile.apply_live_artwork(&review, closed).unwrap();
    assert_eq!(
        fs::read(slot_path(ArtworkSlot::Portrait)).unwrap(),
        initial_bytes
    );
    assert_eq!(fs::read(slot_path(ArtworkSlot::Hero)).unwrap(), external);

    fs::remove_file(slot_path(ArtworkSlot::Portrait)).unwrap();
    let request = ChangeRequest::RefreshArtwork {
        source_id: fixture.desired.source_id.clone(),
        artwork: vec![Artwork::from_bytes(ArtworkSlot::Portrait, initial_bytes.clone()).unwrap()],
    };
    let live_error = profile
        .preview_live_artwork(std::slice::from_ref(&request), false)
        .unwrap_err();
    assert!(live_error.to_string().contains("Close Steam"));
    let closed_review = profile.preview_artwork_only(&[request], false).unwrap();
    profile.apply_with(&closed_review, &closed).unwrap();
    assert_eq!(
        fs::read(slot_path(ArtworkSlot::Portrait)).unwrap(),
        initial_bytes
    );
}

#[test]
fn legacy_ledger_without_receipt_allows_fresh_art_and_keeps_other_profile_remnant() {
    let mut fixture = fixture();
    let profile = &fixture.profile;
    let original = image(ImageFormat::Png, [20, 85, 145]);
    fixture.desired.artwork =
        vec![Artwork::from_bytes(ArtworkSlot::Hero, original.clone()).unwrap()];
    let initial = upsert(&fixture);
    profile.apply_with(&initial, &closed).unwrap();
    let app_id = initial.changes()[0].app_id;
    delete_shortcut(profile, app_id);
    profile.reconcile_removed_with(&closed).unwrap();

    let other = Installation::open(&fixture.root)
        .unwrap()
        .planner(130014, &fixture.state)
        .unwrap();
    let other_hero = Target::Art {
        app_id,
        slot: ArtworkSlot::Hero,
    }
    .path(&other);
    fs::create_dir_all(other_hero.parent().unwrap()).unwrap();
    fs::write(&other_hero, &original).unwrap();
    let fresh = image(ImageFormat::Png, [45, 10, 50]);
    fixture.desired.artwork = vec![
        Artwork::from_bytes(ArtworkSlot::Hero, fresh.clone()).unwrap(),
        Artwork::from_bytes(ArtworkSlot::Portrait, fresh.clone()).unwrap(),
    ];
    let other_plan = other
        .preview(&[ChangeRequest::Upsert(fixture.desired.clone())])
        .unwrap();
    assert_eq!(other_plan.changes()[0].artwork_changes, 1);
    other.apply_with(&other_plan, &closed).unwrap();
    assert_eq!(fs::read(other_hero).unwrap(), original);

    let ledger = Target::Ledger.path(profile);
    let mut recorded: serde_json::Value =
        serde_json::from_slice(&fs::read(&ledger).unwrap()).unwrap();
    recorded
        .as_object_mut()
        .unwrap()
        .remove("artwork_receipts")
        .unwrap();
    fs::write(&ledger, serde_json::to_vec(&recorded).unwrap()).unwrap();
    let current_plan = upsert(&fixture);
    assert_eq!(current_plan.changes()[0].artwork_changes, 1);
    profile.apply_with(&current_plan, &closed).unwrap();
    let hero = Target::Art {
        app_id,
        slot: ArtworkSlot::Hero,
    }
    .path(profile);
    assert_eq!(fs::read(hero).unwrap(), original);
}
