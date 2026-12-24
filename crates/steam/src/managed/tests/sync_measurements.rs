use std::time::Instant;

use super::*;
use crate::cues::RenderSpec;

// Run in release mode with --ignored --exact --nocapture --test-threads=1.
#[test]
#[ignore = "synthetic Steam sync measurements with up to 1,000 managed games"]
fn routine_sync_measurements() {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap();
    let fixture_root = std::env::var_os("SYNC2STEAM_TEST_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|| workspace.join("target/sync-measurements"));
    for count in [25, 300, 1_000] {
        measure_profile(&fixture_root, count);
    }
}

fn measure_profile(fixture_root: &Path, count: usize) {
    let fixture = fixture_at(fixture_root.to_owned());
    let profile = &fixture.profile;
    let cache = fixture._directory.path().join("artwork-cache");
    fs::create_dir(&cache).unwrap();
    let portrait = image(ImageFormat::Png, [105, 35, 65]);
    let hero = image(ImageFormat::Png, [54, 89, 174]);
    for bytes in [&portrait, &hero] {
        fs::write(cache.join(files::hash(bytes)), bytes).unwrap();
    }
    let originals = directory_snapshot(&cache);
    let artwork = [
        Artwork::from_cached_bytes(ArtworkSlot::Portrait, portrait, RenderSpec::default()).unwrap(),
        Artwork::from_cached_bytes(ArtworkSlot::Hero, hero, RenderSpec::default()).unwrap(),
    ];

    let games: Vec<_> = (0..count)
        .map(|index| DesiredShortcut {
            source_id: format!("epic:benchmark:game:{index}"),
            title: format!("Synthetic Game {index:04}"),
            token: format!("bench_{index:016x}"),
            artwork: artwork.to_vec(),
            ..fixture.desired.clone()
        })
        .collect();
    let seed: Vec<_> = games.iter().cloned().map(ChangeRequest::Upsert).collect();
    let initial = profile.preview(&seed).unwrap();
    assert_eq!(initial.changes().len(), count);
    // Materialize the reviewed fixture directly. Seeding and its backup history are outside the measurements.
    for edit in &initial.edits {
        let path = edit.target.path(profile);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, edit.after.as_ref().unwrap()).unwrap();
    }
    seed_collection_namespace(profile);
    let confirmed: BTreeMap<_, _> = games
        .iter()
        .map(|item| (item.source_id.as_str(), item.status))
        .collect();
    let grid = profile.config.join("grid");
    let mut original_grid = directory_snapshot(&grid);
    assert_eq!(original_grid.len(), 2 * count);
    let original_shortcuts = transaction::read(profile, &Target::Shortcuts).unwrap();
    let original_ledger = transaction::read(profile, &Target::Ledger).unwrap();
    let original_cloud = directory_snapshot(&profile.config.join("cloudstorage"));
    let status_requests: Vec<_> = games
        .iter()
        .map(|item| ChangeRequest::RefreshStatusTag {
            source_id: item.source_id.clone(),
            status: item.status,
        })
        .collect();

    let (reviewed, review_ms) = timed(|| profile.preview(&status_requests));
    let (outcome, apply_ms) = timed(|| profile.apply_with(&reviewed, &closed));
    assert_eq!(reviewed.changes().len(), count);
    assert!(
        reviewed
            .changes()
            .iter()
            .all(|change| change.kind == ChangeKind::Unchanged)
    );
    assert!(reviewed.art_before.is_empty());
    assert!(reviewed.files().is_empty());
    assert_eq!(outcome.files_changed, 0);
    assert_eq!(
        transaction::read(profile, &Target::Ledger).unwrap(),
        original_ledger
    );
    assert_eq!(
        transaction::read(profile, &Target::Shortcuts).unwrap(),
        original_shortcuts
    );
    assert_eq!(directory_snapshot(&grid), original_grid);
    assert_eq!(
        directory_snapshot(&profile.config.join("cloudstorage")),
        original_cloud
    );
    assert!(profile.backup_history().unwrap().committed.is_empty());
    report(
        count,
        "no-op status sync",
        review_ms,
        apply_ms,
        outcome,
        0,
        0,
    );

    let names = CollectionNames::default();
    let review_collections = || profile.review_collection_write(&names, &confirmed);
    let (reviewed, review_ms) = timed(review_collections);
    let (outcome, apply_ms) =
        timed(|| profile.apply_collection_write_with(&reviewed, &confirmed, &closed));
    assert!(!reviewed.changes().is_empty());
    assert!(
        reviewed
            .files()
            .iter()
            .all(|path| path.starts_with("config/cloudstorage/")
                || path == "Application state/ownership.json")
    );
    assert_eq!(outcome.files_changed, reviewed.files().len());
    assert_eq!(directory_snapshot(&grid), original_grid);
    assert_eq!(
        transaction::read(profile, &Target::Shortcuts).unwrap(),
        original_shortcuts
    );
    report(
        count,
        "collection-only write",
        review_ms,
        apply_ms,
        outcome,
        0,
        0,
    );

    let (reviewed, review_ms) = timed(review_collections);
    let (outcome, apply_ms) =
        timed(|| profile.apply_collection_write_with(&reviewed, &confirmed, &closed));
    assert!(reviewed.changes().is_empty());
    assert!(reviewed.files().is_empty());
    assert_eq!(outcome.files_changed, 0);
    report(
        count,
        "converged collections",
        review_ms,
        apply_ms,
        outcome,
        0,
        0,
    );

    // Settings uses the projected store and aggregate membership path. The
    // existing Epic group is full, so only the new aggregate needs members.
    let names = ShortcutCollectionNames::default();
    for (operation, initial) in [
        ("sync collections", true),
        ("repeat sync collections", false),
    ] {
        let (review, review_ms) = timed(|| profile.preview_add_remove(&[], false, &names));
        assert!(review.changes().is_empty());
        assert!(review.art_before.is_empty());
        assert_eq!(
            review
                .collection_groups()
                .iter()
                .map(|group| group.added.len())
                .sum::<usize>(),
            if initial { count } else { 0 }
        );
        let (outcome, apply_ms) = timed(|| profile.apply_with(&review, &closed));
        assert_eq!(outcome.files_changed != 0, initial);
        assert_eq!(
            transaction::read(profile, &Target::Shortcuts).unwrap(),
            original_shortcuts
        );
        assert_eq!(directory_snapshot(&grid), original_grid);
        report(count, operation, review_ms, apply_ms, outcome, 0, 0);
    }

    let source = &games[count / 2].source_id;
    let managed = profile
        .managed()
        .unwrap()
        .into_iter()
        .find(|game| &game.source_id == source)
        .unwrap();
    let slot = ArtworkSlot::Portrait;
    let prior = &managed.artwork[&slot];
    let crate::ArtworkSource::Cached { digest, .. } = &prior.source else {
        panic!("fixture must use a cached original");
    };
    let ((reviewed, expected), review_ms) = timed(|| {
        let original = files::read(&cache.join(digest), crate::artwork::MAX_ART)?.unwrap();
        let selected = Artwork::from_cached_bytes(
            slot,
            original.bytes.to_vec(),
            RenderSpec {
                grayscale: true,
                ..RenderSpec::default()
            },
        )?
        .for_owned_source(prior.clone());
        let expected = selected.bytes.clone();
        let reviewed = profile.preview_live_artwork(
            &[ChangeRequest::RefreshArtwork {
                source_id: source.clone(),
                artwork: vec![selected],
            }],
            false,
        )?;
        Ok((reviewed, expected))
    });
    let (outcome, apply_ms) = timed(|| profile.apply_live_artwork(&reviewed, closed));
    let changed_target = Target::Art {
        app_id: managed.app_id,
        slot,
    };
    assert_eq!(reviewed.slots().len(), 1);
    let retained_original = Target::OriginalPortrait {
        app_id: managed.app_id,
    };
    assert!(reviewed.plan().art_before.contains_key(&changed_target));
    assert!(reviewed.plan().art_before.iter().all(|(target, snapshot)| {
        target == &changed_target || (target == &retained_original && snapshot.is_none())
    }));
    assert_eq!(
        reviewed
            .plan()
            .edits
            .iter()
            .map(|edit| &edit.target)
            .collect::<BTreeSet<_>>(),
        BTreeSet::from([&changed_target, &Target::Ledger])
    );
    assert_eq!(outcome.files_changed, 2);
    let changed_name = changed_target.name();
    let mut current_grid = directory_snapshot(&grid);
    assert_eq!(current_grid.remove(&changed_name).unwrap().bytes, expected);
    assert_ne!(original_grid.remove(&changed_name).unwrap().bytes, expected);
    assert_eq!(current_grid, original_grid);
    assert_eq!(
        transaction::read(profile, &Target::Shortcuts).unwrap(),
        original_shortcuts
    );
    report(count, "single portrait", review_ms, apply_ms, outcome, 1, 1);

    let protected = profile.protected_artwork_sources().unwrap();
    assert_eq!(protected.len(), 2);
    assert_eq!(directory_snapshot(&cache), originals);
    let protected_bytes: usize = protected
        .iter()
        .map(|digest| originals[digest].bytes.len())
        .sum();
    println!(
        "games={count} protected_source_files={} protected_source_bytes={protected_bytes} cache_growth_bytes=0",
        protected.len()
    );
}

fn timed<T>(work: impl FnOnce() -> io::Result<T>) -> (T, f64) {
    let start = Instant::now();
    let result = work().unwrap();
    (result, start.elapsed().as_secs_f64() * 1_000.0)
}

fn directory_snapshot(directory: &Path) -> BTreeMap<String, Snapshot> {
    fs::read_dir(directory)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            let name = entry.file_name().into_string().unwrap();
            let snapshot = files::read(&entry.path(), 16 * 1024 * 1024)
                .unwrap()
                .unwrap();
            (name, snapshot)
        })
        .collect()
}

fn report(
    games: usize,
    operation: &str,
    review_ms: f64,
    apply_ms: f64,
    outcome: ApplyOutcome,
    reviewed_art_slots: usize,
    input_image_decodes: usize,
) {
    // These counters describe the review scope and prepared inputs, not lower-level I/O.
    println!(
        "games={games} operation={operation:?} review_ms={review_ms:.2} apply_ms={apply_ms:.2} changed_targets={} reviewed_art_slots={reviewed_art_slots} input_image_decodes={input_image_decodes}",
        outcome.files_changed
    );
}
