use std::{fs, io::Cursor, path::Path};

use image::{ImageFormat, Rgb, RgbImage};
use sync2steam_steam::{Artwork, ChangeRequest, DesiredShortcut, InstallStatus};

use super::*;

#[test]
fn only_displayed_cache_choices_are_offered_and_retry_never_repeats_approval() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target");
    let temp = tempfile::tempdir_in(root.canonicalize().unwrap()).unwrap();
    let workspace = Workspace {
        root: temp.path().join("state"),
    };
    let steam = temp.path().join("fixture");
    fs::create_dir_all(steam.join("userdata/42/config")).unwrap();
    fs::write(steam.join("steam.exe"), []).unwrap();
    let dispatcher = temp.path().join("dispatcher.exe");
    fs::write(&dispatcher, []).unwrap();
    let planner = workspace.planner_at(&steam, 42).unwrap();
    let png = |color| {
        let mut bytes = Cursor::new(Vec::new());
        RgbImage::from_pixel(12, 18, Rgb(color))
            .write_to(&mut bytes, ImageFormat::Png)
            .unwrap();
        bytes.into_inner()
    };
    let original = png([10, 20, 30]);
    let choice = png([50, 60, 70]);
    let mut add = Vec::new();
    let mut refresh = Vec::new();
    for (index, slot) in [ArtworkSlot::Portrait, ArtworkSlot::Hero, ArtworkSlot::Hero]
        .into_iter()
        .enumerate()
    {
        let id = StoreProductId::new("epic", &format!("namespace:item:game{index}")).unwrap();
        workspace.save_artwork(&id, slot, &choice, None).unwrap();
        add.push(ChangeRequest::Upsert(DesiredShortcut {
            source_id: id.to_string(),
            title: format!("Fixture {index}"),
            dispatcher: dispatcher.clone(),
            token: format!("fixture_{index:016x}"),
            status: InstallStatus::Installed,
            retain_portrait_mode: false,
            artwork: vec![Artwork::from_bytes(slot, original.clone()).unwrap()],
        }));
        refresh.push(ChangeRequest::RefreshArtwork {
            source_id: id.to_string(),
            artwork: vec![
                Artwork::from_cached_bytes(slot, choice.clone(), Default::default())
                    .unwrap()
                    .for_owned_clean_digest(crate::state::hash(&original)),
            ],
        });
    }
    let initial = planner.preview(&add).unwrap();
    planner
        .apply_fixture_with_check(&initial, &BTreeMap::new(), &|| Ok(()), || Ok(()))
        .unwrap();
    let plan = planner.preview_artwork_only(&refresh, false).unwrap();
    assert_eq!(
        plan.artwork_warnings()
            .filter(|(_, item)| item.is_some())
            .count(),
        3
    );
    let mut result = ArtworkResult {
        unresolved: plan.warnings().len(),
        replacements: plan.cached_replacements().to_vec(),
        ..Default::default()
    };
    let mut publication = ArtworkPublication::default();
    assert_eq!(
        publication.finish_cues(CueRefresh::All, Some(&mut result), false),
        3
    );
    assert!(publication.offer_retry().is_none());
    let shown = publication.listed_replacements().unwrap();
    assert_eq!(shown.len(), 2);
    assert_eq!(shown[0].slot(), ArtworkSlot::Portrait);
    assert_eq!(shown[1].slot(), ArtworkSlot::Hero);
    let action = CueRefresh::Replace(shown.to_vec());
    publication.finish_cues(action, Some(&mut ArtworkResult::default()), false);
    let remaining = publication.listed_replacements().unwrap();
    assert_eq!(remaining.len(), 1);
    let item = &remaining[0];
    assert_eq!(item.title(), "Fixture 2");
    let settings = Settings::default();
    workspace.check_cached_choice(&settings, item).unwrap();
    let id = crate::steam_sync::parse_source_id(item.source_id()).unwrap();
    workspace
        .save_artwork(&id, item.slot(), &original, None)
        .unwrap();
    assert!(workspace.check_cached_choice(&settings, item).is_err());
    publication.finish_cues(CueRefresh::Replace(remaining.to_vec()), None, false);
    assert!(publication.listed_replacements().is_none());
    assert!(matches!(publication.retry_cues, Some(CueRefresh::All)));
    let mut mixed = ArtworkResult {
        unresolved: 4,
        replacements: plan.cached_replacements().to_vec(),
        ..Default::default()
    };
    publication.finish_cues(CueRefresh::All, Some(&mut mixed), false);
    publication.advance_replacements(2);
    publication.advance_replacements(1);
    assert!(publication.offer_retry().is_none());
    publication.clear_offer();
    assert!(publication.offer_retry().is_none());
    assert!(publication.listed_replacements().is_none());
}

#[test]
fn mixed_artwork_result_reports_updates_and_preserved_slots_without_retry() {
    let mut result = ArtworkResult {
        updated: 24,
        unresolved: 2,
        slots: ArtworkSlotCounts {
            kept: 2,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut publication = ArtworkPublication::default();
    publication.finish_cues(CueRefresh::All, Some(&mut result), false);
    assert_eq!(result.summary(), "24 updated · 2 kept in Steam");
    assert!(publication.offer_retry().is_none());
}

#[test]
fn issue_details_preserve_each_failure_and_dismiss_without_retrying_an_approval() {
    let mut publication = ArtworkPublication {
        retry_cues: Some(CueRefresh::All),
        ..Default::default()
    };
    let issues = vec![
        "Game A · Portrait — file changed".to_string(),
        "Game B · Hero — no original available".to_string(),
    ];
    publication.set_issues(issues.clone(), true);
    let (shown, retry) = publication.issues().unwrap();
    assert_eq!(shown, issues);
    assert!(retry);
    publication.expanded = true;
    publication.dismiss_issues();
    assert!(!publication.expanded);
    assert!(publication.issues().is_none());
    assert!(publication.offer_retry().is_none());
    publication.set_issues(issues, false);
    assert!(!publication.issues().unwrap().1);
    publication.clear_offer();
    assert!(publication.issues().is_none());
}
