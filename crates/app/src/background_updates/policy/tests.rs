use super::{installation_check::ClientFence, *};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet},
    io,
};
use sync2steam_core::StoreProductId;
use sync2steam_steam::{
    Artwork, ArtworkSlot, ChangeRequest::Upsert, DesiredShortcut, InstallStatus,
};
use sync2steam_stores::gog::portrait_fixture;

const ID: &str = "epic:fixture:product:Example";
const GOG_NUMBER: u32 = 72;
const GOG_ID: &str = "gog:72";

struct Fixture {
    temp: tempfile::TempDir,
    workspace: Workspace,
    settings: Settings,
    scheduler: FakeScheduler,
    key: TaskKey,
}

#[derive(Default)]
struct FakeScheduler {
    current: RefCell<Option<Task>>,
    deny_register: Cell<bool>,
    deny_delete: Cell<bool>,
    registration_count: Cell<usize>,
}

impl TaskSchedulerBackend for FakeScheduler {
    fn read(&self, _name: &str) -> Result<Option<Task>, String> {
        Ok(self.current.borrow().clone())
    }

    fn register(&self, task: &TaskRegistration<'_>, replace: bool) -> Result<Task, String> {
        if self.deny_register.get() {
            return Err("Registration denied".into());
        }
        assert_eq!(replace, self.current.borrow().is_some());
        self.registration_count
            .set(self.registration_count.get() + 1);
        let registered = Task {
            owner: task.owner.into(),
            digest: state::hash(format!("{}{:?}", task.exe, task.schedule).as_bytes()),
            enabled: true,
        };
        *self.current.borrow_mut() = Some(registered.clone());
        Ok(registered)
    }

    fn delete(&self, _name: &str, owner: &str) -> Result<(), String> {
        if self.deny_delete.get() {
            return Err("Removal denied".into());
        }
        assert!(
            self.current
                .borrow()
                .as_ref()
                .is_some_and(|task| task.owner == owner)
        );
        *self.current.borrow_mut() = None;
        Ok(())
    }
}

impl Fixture {
    fn new() -> Self {
        let fixtures = std::env::var_os("SYNC2STEAM_TEST_ROOT")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/fixture-tmp")
            });
        fs::create_dir_all(&fixtures).unwrap();
        let temp = tempfile::tempdir_in(fixtures.canonicalize().unwrap()).unwrap();
        let steam_root = temp.path().join("Steam");
        let epic_manifests = temp.path().join("Manifests");
        let workspace = Workspace {
            root: temp.path().join("app"),
        };
        fs::create_dir_all(steam_root.join("userdata/42/config")).unwrap();
        fs::create_dir_all(steam_root.join("userdata/43/config")).unwrap();
        fs::write(steam_root.join("steam.exe"), []).unwrap();
        fs::create_dir(&epic_manifests).unwrap();
        let settings = Settings {
            steam_root,
            epic_manifests,
            steam_profile: Some(42),
            grayscale_uninstalled_steam: true,
            ..Settings::default()
        };
        workspace.save_settings(&settings).unwrap();
        Self {
            temp,
            settings,
            workspace,
            scheduler: FakeScheduler::default(),
            key: TaskKey {
                name: "Fake Background Task".into(),
                owner: "Sync2Steam.Test".into(),
                sid: "S-1-5-21-1".into(),
            },
        }
    }

    fn enable(&self) -> Result<(), String> {
        self.enable_at(BackgroundSchedule::default())
    }

    fn enable_at(&self, schedule: BackgroundSchedule) -> Result<(), String> {
        let review = self
            .workspace
            .background_review(&self.settings, 42, schedule)?;
        self.workspace
            .enable_background_with(&review, &self.key, &self.scheduler)
    }

    fn use_legacy_portrait_grant(&self) {
        self.enable().unwrap();
        let mut policy = self.workspace.read_background_policy().unwrap();
        policy.schema = PORTRAIT_SCHEMA;
        self.workspace.save_background_policy(&policy).unwrap();
    }

    fn disable(&self) -> Result<(), String> {
        self.workspace.disable_background_with(
            || {
                Ok(TaskKey {
                    name: self.key.name.clone(),
                    owner: self.key.owner.clone(),
                    sid: self.key.sid.clone(),
                })
            },
            &self.scheduler,
        )
    }

    fn status(&self) -> BackgroundState {
        self.workspace
            .background_status_with(&self.key, &self.scheduler)
            .unwrap()
            .state
    }

    fn check(&self, client_open: bool) -> BackgroundSummary {
        self.workspace
            .check_background_with(&self.key, &self.scheduler, true, |_| {
                Ok(if client_open {
                    ClientFence::Live(Box::new(|| Ok(())))
                } else {
                    ClientFence::Closed
                })
            })
            .unwrap()
    }

    fn seed_shortcut(&self) -> ManagedProfile {
        self.seed_shortcut_with(vec![
            Artwork::from_bytes(ArtworkSlot::Portrait, portrait([200, 20, 10])).unwrap(),
        ])
    }

    fn portrait_path(&self, planner: &ManagedProfile) -> PathBuf {
        let id = planner.verified_managed().unwrap()[0].app_id;
        self.settings
            .steam_root
            .join("userdata/42/config/grid")
            .join(format!("{id}p.png"))
    }

    fn seed_shortcut_with(&self, artwork: Vec<sync2steam_steam::Artwork>) -> ManagedProfile {
        self.seed_source(ID, artwork)
    }

    fn seed_source(&self, source: &str, artwork: Vec<Artwork>) -> ManagedProfile {
        let token = state::hash(source.as_bytes());
        self.workspace.register_launch(source, &token).unwrap();
        let planner = self.workspace.planner(&self.settings, 42).unwrap();
        let plan = planner
            .preview(&[Upsert(DesiredShortcut {
                source_id: source.into(),
                title: format!("Fixture game {}", &token[..8]),
                dispatcher: background_executable().unwrap(),
                token,
                status: InstallStatus::Installed,
                retain_portrait_mode: false,
                artwork,
            })])
            .unwrap();
        planner
            .apply_fixture_with_check(&plan, &BTreeMap::new(), &|| Ok(()), || Ok(()))
            .unwrap();
        planner
    }

    fn check_gog(&self, epic: EpicSource, root: &std::path::Path, live: bool) -> BackgroundSummary {
        self.workspace
            .check_background_observing(
                &self.key,
                &self.scheduler,
                true,
                || true,
                |_| Sources {
                    xbox_enabled: false,
                    epic: epic.clone(),
                    gog: Some(gog_source::PortraitSource::fixture(root.to_path_buf())),
                },
                |_| {
                    Ok(if live {
                        ClientFence::Live(Box::new(|| Ok(())))
                    } else {
                        ClientFence::Closed
                    })
                },
            )
            .unwrap()
    }

    fn epic_install(&self) {
        let game = self.temp.path().join("Game");
        fs::create_dir_all(&game).unwrap();
        fs::write(game.join("game.exe"), []).unwrap();
        fs::write(
            self.settings.epic_manifests.join("Example.item"),
            serde_json::to_vec(&serde_json::json!({
                "CatalogNamespace": "fixture",
                "CatalogItemId": "product",
                "AppName": "Example",
                "bIsApplication": true,
                "bIsExecutable": true,
                "InstallLocation": game,
                "LaunchExecutable": "game.exe"
            }))
            .unwrap(),
        )
        .unwrap();
    }
}

#[test]
fn an_existing_schedule_updates_fresh_gog_portraits_without_epic() {
    let fixture = Fixture::new();
    let gog = fixture.temp.path().join("Galaxy");
    portrait_fixture::create(&gog, GOG_NUMBER).unwrap();
    let original = portrait([200, 20, 10]);
    let planner = fixture.seed_source(
        GOG_ID,
        vec![Artwork::from_bytes(ArtworkSlot::Portrait, original.clone()).unwrap()],
    );
    let portrait_path = fixture.portrait_path(&planner);
    fixture.use_legacy_portrait_grant();
    let mut legacy =
        serde_json::to_value(fixture.workspace.read_background_policy().unwrap()).unwrap();
    legacy["consent"]["scope"]["include_gog"] = false.into();
    legacy["consent"]["schedule"]
        .as_object_mut()
        .unwrap()
        .remove("while_locked");
    state::write_json(
        &fixture.workspace.background_dir().join("policy.json"),
        &legacy,
    )
    .unwrap();
    let shortcuts = fixture
        .settings
        .steam_root
        .join("userdata/42/config/shortcuts.vdf");
    let before_shortcuts = fs::read(&shortcuts).unwrap();

    let check = |live| fixture.check_gog(EpicSource::Unavailable, &gog, live);
    assert_eq!(fixture.scheduler.registration_count.get(), 1);
    assert_eq!(fixture.status(), BackgroundState::Enabled);
    portrait_fixture::set_pending(&gog, GOG_NUMBER, true);
    assert_eq!(check(true).result, BackgroundResult::EvidenceUnavailable);
    assert_eq!(fs::read(&portrait_path).unwrap(), original);
    portrait_fixture::set_pending(&gog, GOG_NUMBER, false);
    assert_eq!(check(true).updated_portraits, 1);
    let pixels = image::load_from_memory(&fs::read(&portrait_path).unwrap())
        .unwrap()
        .to_rgb8();
    assert!(pixels.pixels().all(|p| p[0] == p[1] && p[1] == p[2]));

    portrait_fixture::set_installed(&gog, GOG_NUMBER, true);
    assert_eq!(check(false).result, BackgroundResult::Applied);
    assert_eq!(fs::read(&portrait_path).unwrap(), original);
    assert_eq!(fs::read(shortcuts).unwrap(), before_shortcuts);

    let replacement = portrait([20, 100, 200]);
    fs::write(&portrait_path, &replacement).unwrap();
    portrait_fixture::set_installed(&gog, GOG_NUMBER, false);
    assert_eq!(check(true).skipped_portraits, 1);
    assert_eq!(fs::read(portrait_path).unwrap(), replacement);
}

#[test]
fn linked_portrait_follows_the_preferred_copy_in_both_anchor_directions() {
    for anchor in [ID, GOG_ID] {
        let fixture = Fixture::new();
        let gog = fixture.temp.path().join("Galaxy");
        let epic = EpicSource::Legacy(fixture.settings.epic_manifests.clone());
        fixture.epic_install();
        portrait_fixture::create(&gog, GOG_NUMBER).unwrap();
        let original = portrait([200, 20, 10]);
        let planner = fixture.seed_source(
            anchor,
            vec![Artwork::from_bytes(ArtworkSlot::Portrait, original.clone()).unwrap()],
        );
        let portrait_path = fixture.portrait_path(&planner);
        fixture.enable().unwrap();

        let product = |source: &str| {
            let (store, product) = source.split_once(':').unwrap();
            StoreProductId::new(store, product).unwrap()
        };
        let empty = fixture
            .workspace
            .copy_preferences(&fixture.settings, 42)
            .unwrap();
        let mut automatic = empty.clone();
        let alternate = if anchor == ID { GOG_ID } else { ID };
        automatic
            .link(&product(anchor), &product(alternate))
            .unwrap();
        fixture
            .workspace
            .save_copy_preferences(&fixture.settings, 42, &empty, automatic.clone())
            .unwrap();
        let check = || fixture.check_gog(epic.clone(), &gog, true);
        assert_eq!(check().result, BackgroundResult::Current);
        assert_eq!(fs::read(&portrait_path).unwrap(), original);

        let mut pinned = automatic.clone();
        pinned.links.get_mut(anchor).unwrap().pin = Some(GOG_ID.into());
        fixture
            .workspace
            .save_copy_preferences(&fixture.settings, 42, &automatic, pinned.clone())
            .unwrap();
        assert_eq!(check().result, BackgroundResult::Applied);
        assert!(planner.verified_managed().unwrap()[0].grayscale_portrait);
        assert_ne!(fs::read(&portrait_path).unwrap(), original);

        fixture
            .workspace
            .save_copy_preferences(&fixture.settings, 42, &pinned, automatic)
            .unwrap();
        assert_eq!(check().result, BackgroundResult::Applied);
        assert_eq!(fs::read(&portrait_path).unwrap(), original);
    }
}

#[test]
fn registration_denial_keeps_consent_off_and_unrelated_task_is_preserved() {
    let fixture = Fixture::new();
    assert_eq!(fixture.status(), BackgroundState::Off);
    fixture.scheduler.deny_register.set(true);
    assert!(fixture.enable().is_err());
    assert_eq!(fixture.status(), BackgroundState::Off);
    fixture.scheduler.deny_register.set(false);
    let foreign = Task {
        owner: "Unrelated".into(),
        digest: "foreign".into(),
        enabled: true,
    };
    *fixture.scheduler.current.borrow_mut() = Some(foreign.clone());
    assert!(fixture.enable().is_err());
    fixture.disable().unwrap();
    assert_eq!(*fixture.scheduler.current.borrow(), Some(foreign));
    assert_eq!(fixture.status(), BackgroundState::Off);
}

#[test]
fn revocation_is_local_before_cleanup_and_repair_is_explicit() {
    let fixture = Fixture::new();
    fixture.enable().unwrap();
    assert_eq!(fixture.status(), BackgroundState::Enabled);
    fixture
        .scheduler
        .current
        .borrow_mut()
        .as_mut()
        .unwrap()
        .digest = "edited".into();
    assert_eq!(fixture.status(), BackgroundState::NeedsRepair);
    assert_eq!(fixture.check(false).result, BackgroundResult::Deferred);
    fixture.enable().unwrap();
    assert_eq!(fixture.status(), BackgroundState::Enabled);
    fixture
        .scheduler
        .current
        .borrow_mut()
        .as_mut()
        .unwrap()
        .enabled = false;
    assert_eq!(fixture.status(), BackgroundState::NeedsRepair);
    assert_eq!(fixture.check(false).result, BackgroundResult::Deferred);
    fixture.enable().unwrap();
    fixture.scheduler.deny_delete.set(true);
    assert!(fixture.disable().is_err());
    assert!(fixture.scheduler.current.borrow().is_some());
    assert_eq!(fixture.status(), BackgroundState::CleanupRequired);
    assert_eq!(fixture.check(false).result, BackgroundResult::Off);
    fixture.scheduler.deny_delete.set(false);
    fixture.disable().unwrap();
    assert!(fixture.scheduler.current.borrow().is_none());
    assert_eq!(fixture.status(), BackgroundState::Off);
}

#[test]
fn switching_back_to_the_authorized_profile_resumes_checks() {
    let fixture = Fixture::new();
    fixture.enable().unwrap();
    let alternate = Settings {
        steam_profile: Some(43),
        ..fixture.settings.clone()
    };
    fixture.workspace.save_settings(&alternate).unwrap();
    assert_eq!(fixture.status(), BackgroundState::NeedsConfirmation);
    assert_eq!(fixture.check(false).result, BackgroundResult::Deferred);
    fixture.workspace.save_settings(&fixture.settings).unwrap();
    assert_eq!(fixture.status(), BackgroundState::Enabled);
    assert_eq!(fixture.check(false).result, BackgroundResult::Current);
}

#[test]
fn default_off_and_empty_checks_write_no_steam_files() {
    let fixture = Fixture::new();
    assert_eq!(fixture.check(false).result, BackgroundResult::Off);
    fixture.enable().unwrap();
    let on_battery = fixture
        .workspace
        .check_background_with(&fixture.key, &fixture.scheduler, false, |_| {
            panic!("An AC-only check must exit before scanning")
        })
        .unwrap();
    assert_eq!(on_battery.result, BackgroundResult::Deferred);
    let held = fixture
        .workspace
        .background_lock("run.lock")
        .unwrap()
        .unwrap();
    assert_eq!(fixture.check(false).result, BackgroundResult::Busy);
    drop(held);
    let checked = fixture.check(false);
    assert_eq!(checked.result, BackgroundResult::Current);
    assert_eq!(checked.pending, 0);
    assert!(!fixture.workspace.root.join("steam").exists());
    assert_eq!(
        fs::read_dir(fixture.settings.steam_root.join("userdata/42/config"))
            .unwrap()
            .count(),
        0
    );
}

#[test]
fn lock_preference_defers_checks_and_fences_a_lock_during_apply() {
    let fixture = Fixture::new();
    let planner = fixture.seed_shortcut();
    let path = fixture.portrait_path(&planner);
    let original = fs::read(&path).unwrap();
    fixture.enable().unwrap();
    let unlocked = Cell::new(false);
    let check = || {
        fixture
            .workspace
            .check_background_observing(
                &fixture.key,
                &fixture.scheduler,
                true,
                || unlocked.get(),
                |settings| Sources {
                    xbox_enabled: false,
                    epic: EpicSource::for_settings(settings),
                    gog: None,
                },
                |_| {
                    unlocked.set(false);
                    Ok(ClientFence::Closed)
                },
            )
            .unwrap()
    };
    let waiting = check();
    assert_eq!(waiting.result, BackgroundResult::Deferred);
    assert!(waiting.message().contains("unlocked Windows session"));
    unlocked.set(true);
    assert_eq!(check().result, BackgroundResult::Deferred);
    assert_eq!(fs::read(&path).unwrap(), original);

    fixture
        .workspace
        .update_background_schedule_with(
            BackgroundSchedule {
                while_locked: true,
                ..Default::default()
            },
            &fixture.key,
            &fixture.scheduler,
        )
        .unwrap();
    assert_eq!(fixture.scheduler.registration_count.get(), 1);
    assert_eq!(check().result, BackgroundResult::Applied);
    assert_ne!(fs::read(&path).unwrap(), original);
}

#[test]
fn revoking_after_detection_fences_the_fresh_apply() {
    let fixture = Fixture::new();
    let planner = fixture.seed_shortcut();
    fixture.enable().unwrap();
    let summary = fixture
        .workspace
        .check_background_with(&fixture.key, &fixture.scheduler, true, |_| {
            fixture.disable().unwrap();
            Ok(ClientFence::Closed)
        })
        .unwrap();
    assert_eq!(summary.result, BackgroundResult::Off);
    assert_eq!(planner.backup_history().unwrap().committed.len(), 1);
    assert_eq!(
        planner.verified_managed().unwrap()[0].status,
        InstallStatus::Installed
    );
}

#[test]
fn open_and_closed_checks_change_only_the_portrait_and_its_ownership() {
    let fixture = Fixture::new();
    let planner = fixture.seed_shortcut();
    let grid = fixture.portrait_path(&planner);
    let color = fs::read(&grid).unwrap();
    let shortcuts = fixture
        .settings
        .steam_root
        .join("userdata/42/config/shortcuts.vdf");
    let original_shortcuts = fs::read(&shortcuts).unwrap();
    let cloud = shortcuts.with_file_name("cloudstorage");
    fs::create_dir(&cloud).unwrap();
    let collections = cloud.join("cloud-storage-namespace-7.json");
    fs::write(&collections, b"collections fixture").unwrap();

    fixture.enable().unwrap();
    let mismatched = fixture
        .workspace
        .check_background_with(&fixture.key, &fixture.scheduler, true, |_| {
            Err(io::ErrorKind::NotFound.into())
        })
        .unwrap();
    assert_eq!(mismatched.result, BackgroundResult::ClientUnverified);
    assert_eq!(fs::read(&grid).unwrap(), color);

    assert_eq!(fixture.check(true).result, BackgroundResult::Applied);
    assert!(planner.verified_managed().unwrap()[0].grayscale_portrait);
    let grayscale = fs::read(&grid).unwrap();
    assert_ne!(grayscale, color);
    assert_eq!(fixture.check(true).result, BackgroundResult::Current);
    assert_eq!(planner.backup_history().unwrap().committed.len(), 2);

    let manifests = &fixture.settings.epic_manifests;
    let item = manifests.join("Example.item");
    fs::write(&item, b"{").unwrap();
    assert_eq!(
        fixture.check(true).result,
        BackgroundResult::EvidenceUnavailable
    );
    assert_eq!(fs::read(&grid).unwrap(), grayscale);

    fixture.epic_install();
    let pending = manifests.join("Pending");
    fs::create_dir(&pending).unwrap();
    fs::rename(&item, pending.join("Example.item")).unwrap();
    assert_eq!(
        fixture.check(false).result,
        BackgroundResult::EvidenceUnavailable
    );
    assert_eq!(fs::read(&grid).unwrap(), grayscale);
    fs::rename(pending.join("Example.item"), &item).unwrap();

    assert_eq!(fixture.check(false).result, BackgroundResult::Applied);
    assert_eq!(fs::read(&grid).unwrap(), color);
    assert_eq!(fs::read(&shortcuts).unwrap(), original_shortcuts);
    assert_eq!(fs::read(&collections).unwrap(), b"collections fixture");
    assert_eq!(
        planner.verified_managed().unwrap()[0].status,
        InstallStatus::Installed
    );
    assert_eq!(planner.backup_history().unwrap().committed.len(), 3);

    fs::remove_file(&item).unwrap();
    assert_eq!(fixture.check(false).result, BackgroundResult::Applied);
    assert_eq!(fs::read(&grid).unwrap(), grayscale);
    fixture.epic_install();
    assert_eq!(fixture.check(true).result, BackgroundResult::Applied);
    assert_eq!(fs::read(&grid).unwrap(), color);
    assert_eq!(fs::read(&shortcuts).unwrap(), original_shortcuts);
    assert_eq!(fs::read(&collections).unwrap(), b"collections fixture");

    let user_portrait = portrait([20, 200, 10]);
    fs::write(&grid, &user_portrait).unwrap();
    fs::remove_file(item).unwrap();
    let skipped = fixture.check(true);
    assert_eq!(skipped.skipped_portraits, 1);
    assert_eq!(fs::read(&grid).unwrap(), user_portrait);
    assert_eq!(planner.backup_history().unwrap().committed.len(), 5);
}

#[test]
fn preview_installation_changes_update_the_owned_portrait_and_hero() {
    let fixture = Fixture::new();
    let make_artwork = |slot, width, height| {
        let mut png = io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            width,
            height,
            image::Rgb([200, 20, 10]),
        ))
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
        let bytes = png.into_inner();
        let cache = fixture.workspace.root.join("artwork/cache");
        fs::create_dir_all(&cache).unwrap();
        fs::write(cache.join(format!("{}.png", state::hash(&bytes))), &bytes).unwrap();
        Artwork::from_cached_bytes(slot, bytes, Default::default()).unwrap()
    };
    let planner = fixture.seed_shortcut_with(vec![
        make_artwork(ArtworkSlot::Portrait, 250, 375),
        make_artwork(ArtworkSlot::Hero, 600, 340),
    ]);
    let mut settings = fixture.settings.clone();
    settings.visual_cues.portrait.status = true;
    settings.visual_cues.hero.status = true;
    fixture.workspace.save_settings(&settings).unwrap();
    let review = fixture
        .workspace
        .background_review(&settings, 42, BackgroundSchedule::default())
        .unwrap();
    fixture
        .workspace
        .enable_background_with(&review, &fixture.key, &fixture.scheduler)
        .unwrap();
    let preview = fixture.temp.path().join("Preview");
    let install = fixture.temp.path().join("Preview Game");
    fs::create_dir(&preview).unwrap();
    fs::create_dir_all(install.join(".egstore")).unwrap();
    fs::write(install.join("game.exe"), []).unwrap();
    let manifest = install.join(".egstore/game-install.manifest");
    fs::write(&manifest, []).unwrap();
    let journal = preview.join("installations.jsonl");
    let complete = serde_json::json!({
        "installationId": "game-install", "complete": true, "dir": install,
        "platform": "Windows", "namespace": "fixture", "itemId": "product",
        "artifactId": "Example", "launchExecutable": "game.exe",
    });
    let header = r#"{"version":1,"entries":0}"#;
    let mut incomplete = complete.clone();
    incomplete["complete"] = false.into();
    let deleted = r#"{"installationId":"game-install","deleted":true}"#;
    let check = || {
        fixture
            .workspace
            .check_background_from(
                &fixture.key,
                &fixture.scheduler,
                true,
                |_| EpicSource::Preview(preview.clone()),
                |_| Ok(ClientFence::Live(Box::new(|| Ok(())))),
            )
            .unwrap()
    };
    let portrait = fixture.portrait_path(&planner);
    let entry = planner.verified_managed().unwrap().remove(0);
    let hero = portrait.with_file_name(format!("{}_hero.png", entry.app_id));
    let color = fs::read(&portrait).unwrap();
    let clean_hero = fs::read(&hero).unwrap();
    let shortcuts = fixture
        .settings
        .steam_root
        .join("userdata/42/config/shortcuts.vdf");
    let original_shortcuts = fs::read(&shortcuts).unwrap();

    fs::write(&journal, format!("{header}\n{complete}\n")).unwrap();
    assert_eq!(check().result, BackgroundResult::Current);
    // The journal marker and absence of the installed manifest must agree.
    fs::write(
        &journal,
        format!("{header}\n{complete}\n{incomplete}\n{deleted}\n"),
    )
    .unwrap();
    assert_eq!(check().result, BackgroundResult::EvidenceUnavailable);
    assert_eq!(fs::read(&portrait).unwrap(), color);
    assert_eq!(fs::read(&hero).unwrap(), clean_hero);
    fs::remove_file(&manifest).unwrap();
    let uninstalled = check();
    assert_eq!(uninstalled.result, BackgroundResult::Applied);
    assert_eq!(
        (uninstalled.updated_portraits, uninstalled.updated_heroes),
        (1, 1)
    );
    let grayscale = fs::read(&portrait).unwrap();
    let badged_hero = fs::read(&hero).unwrap();
    assert_ne!(grayscale, color);
    assert_ne!(badged_hero, clean_hero);
    assert_eq!(check().result, BackgroundResult::Current);
    assert_eq!(fixture.status(), BackgroundState::Enabled);

    // Journal compaction alone supplies no new download status.
    fs::write(&journal, format!("{header}\n")).unwrap();
    assert_eq!(check().result, BackgroundResult::EvidenceUnavailable);
    assert_eq!(fs::read(&portrait).unwrap(), grayscale);
    assert_eq!(fs::read(&hero).unwrap(), badged_hero);
    fs::write(&manifest, []).unwrap();
    fs::write(
        &journal,
        format!("{header}\n{complete}\n{incomplete}\n{deleted}\n{incomplete}\n{complete}\n"),
    )
    .unwrap();
    assert_eq!(check().result, BackgroundResult::Applied);
    assert_eq!(fs::read(&portrait).unwrap(), color);
    assert_eq!(fs::read(&hero).unwrap(), clean_hero);
    assert_eq!(fs::read(&shortcuts).unwrap(), original_shortcuts);
    assert_eq!(planner.backup_history().unwrap().committed.len(), 3);
}

#[test]
fn preview_catalog_game_gets_grayscale_without_an_uninstall_record() {
    let fixture = Fixture::new();
    let planner = fixture.seed_shortcut();
    fixture.enable().unwrap();
    let preview = fixture.temp.path().join("Preview");
    fs::create_dir_all(preview.join("cache/prod")).unwrap();
    fs::write(
        preview.join("cache/prod/catalog-cache.json"),
        serde_json::json!({"items": {"game": {"item": {
            "namespace": "fixture", "id": "product", "title": "Example",
            "categories": [{"path": "games"}],
            "releaseInfo": [{"appId": "Example", "platform": ["Windows"]}]
        }}}})
        .to_string(),
    )
    .unwrap();
    let journal = preview.join("installations.jsonl");
    fs::write(&journal, "{\"version\":1}\n").unwrap();
    let portrait = fixture.portrait_path(&planner);
    let color = fs::read(&portrait).unwrap();
    let shortcuts = fixture
        .settings
        .steam_root
        .join("userdata/42/config/shortcuts.vdf");
    let before_shortcuts = fs::read(&shortcuts).unwrap();
    let check = || {
        fixture
            .workspace
            .check_background_from(
                &fixture.key,
                &fixture.scheduler,
                true,
                |_| EpicSource::Preview(preview.clone()),
                |_| Ok(ClientFence::Live(Box::new(|| Ok(())))),
            )
            .unwrap()
            .result
    };
    fs::write(
        &journal,
        "{\"version\":1}\n{\"installationId\":\"pending\",\"platform\":\"Windows\",\"namespace\":\"fixture\",\"itemId\":\"product\",\"artifactId\":\"Example\",\"complete\":false}\n",
    )
    .unwrap();
    assert_eq!(check(), BackgroundResult::EvidenceUnavailable);
    assert_eq!(fs::read(&portrait).unwrap(), color);
    fs::write(&journal, "{\"version\":1}\n").unwrap();
    assert_eq!(check(), BackgroundResult::Applied);
    let published = image::load_from_memory(&fs::read(&portrait).unwrap())
        .unwrap()
        .to_rgba8();
    assert_ne!(fs::read(&portrait).unwrap(), color);
    assert!(published.pixels().all(|p| p[0] == p[1] && p[1] == p[2]));
    assert_eq!(fs::read(&shortcuts).unwrap(), before_shortcuts);
    assert_eq!(check(), BackgroundResult::Current);
}

#[test]
fn a_managed_shortcut_without_eligible_artwork_gets_no_scheduled_writes() {
    let fixture = Fixture::new();
    let planner = fixture.seed_shortcut_with(Vec::new());
    fixture.enable().unwrap();
    let checked = fixture.check(false);
    assert_eq!(checked.result, BackgroundResult::Current);
    assert_eq!(checked.skipped_portraits, 1);
    assert!(checked.message().contains("No eligible Sync2Steam artwork"));
    assert_eq!(
        planner.verified_managed().unwrap()[0].status,
        InstallStatus::Installed
    );
    assert_eq!(planner.backup_history().unwrap().committed.len(), 1);
}

#[test]
fn legacy_scope_keeps_its_schedule_inert_until_confirmed_again() {
    let fixture = Fixture::new();
    let planner = fixture.seed_shortcut();
    let schedule = BackgroundSchedule {
        cadence: BackgroundCadence::Hourly,
        on_battery: true,
        while_locked: false,
    };
    fixture.enable_at(schedule).unwrap();
    let mut policy = fixture.workspace.read_background_policy().unwrap();
    policy.schema = LEGACY_SCHEMA;
    fixture.workspace.save_background_policy(&policy).unwrap();
    let status = fixture
        .workspace
        .background_status_with(&fixture.key, &fixture.scheduler)
        .unwrap();
    assert_eq!(status.state, BackgroundState::NeedsConfirmation);
    assert_eq!(status.schedule, Some(schedule));
    assert_eq!(fixture.check(true).result, BackgroundResult::Deferred);
    assert_eq!(planner.backup_history().unwrap().committed.len(), 1);

    fixture.enable_at(schedule).unwrap();
    assert_eq!(fixture.scheduler.registration_count.get(), 1);
    assert_eq!(fixture.status(), BackgroundState::Enabled);
    assert_eq!(fixture.check(true).result, BackgroundResult::Applied);
}

#[test]
fn turning_grayscale_off_pauses_checks_until_it_is_enabled_again() {
    let fixture = Fixture::new();
    let planner = fixture.seed_shortcut();
    fixture.enable().unwrap();
    let disabled = Settings {
        grayscale_uninstalled_steam: false,
        ..fixture.settings.clone()
    };
    fixture.workspace.save_settings(&disabled).unwrap();
    assert_eq!(fixture.status(), BackgroundState::Paused);
    assert!(
        fixture
            .workspace
            .background_review(&disabled, 42, BackgroundSchedule::default())
            .is_err()
    );
    assert_eq!(fixture.check(false).result, BackgroundResult::Deferred);
    assert_eq!(planner.backup_history().unwrap().committed.len(), 1);
    fixture.workspace.save_settings(&fixture.settings).unwrap();
    assert_eq!(fixture.status(), BackgroundState::Enabled);
    assert_eq!(fixture.check(false).result, BackgroundResult::Applied);
    assert_eq!(fixture.scheduler.registration_count.get(), 1);
}

#[test]
fn the_same_enable_action_upgrades_a_legacy_grant_and_remains_profile_scoped() {
    let fixture = Fixture::new();
    fixture.use_legacy_portrait_grant();
    let mut badge_only = fixture.settings.clone();
    badge_only.grayscale_uninstalled_steam = false;
    badge_only.visual_cues.hero.status = true;
    fixture.workspace.save_settings(&badge_only).unwrap();
    assert_eq!(fixture.status(), BackgroundState::Paused);
    assert_eq!(
        fixture.workspace.read_background_policy().unwrap().schema,
        PORTRAIT_SCHEMA
    );
    assert_eq!(fixture.check(false).result, BackgroundResult::Deferred);

    let review = fixture
        .workspace
        .background_review(&badge_only, 42, BackgroundSchedule::default())
        .unwrap();
    fixture
        .workspace
        .enable_background_with(&review, &fixture.key, &fixture.scheduler)
        .unwrap();
    assert_eq!(
        fixture.workspace.read_background_policy().unwrap().schema,
        CUE_SCHEMA
    );
    assert_eq!(fixture.status(), BackgroundState::Enabled);
    assert_eq!(fixture.scheduler.registration_count.get(), 1);

    let mut no_badges = badge_only.clone();
    no_badges.visual_cues.hero.status = false;
    fixture.workspace.save_settings(&no_badges).unwrap();
    assert_eq!(fixture.status(), BackgroundState::Paused);
    assert_eq!(fixture.check(false).result, BackgroundResult::Deferred);

    badge_only.steam_profile = Some(43);
    fixture.workspace.save_settings(&badge_only).unwrap();
    assert_eq!(fixture.status(), BackgroundState::NeedsConfirmation);
    assert_eq!(fixture.check(false).result, BackgroundResult::Deferred);
}

#[test]
fn legacy_consent_defers_badged_portraits() {
    let fixture = Fixture::new();
    let mut png = io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
        250,
        375,
        image::Rgb([200, 20, 10]),
    ))
    .write_to(&mut png, image::ImageFormat::Png)
    .unwrap();
    let planner = fixture.seed_shortcut_with(vec![
        Artwork::from_cached_bytes(
            ArtworkSlot::Portrait,
            png.into_inner(),
            sync2steam_steam::cues::RenderSpec {
                status: Some(sync2steam_steam::cues::Corner::TopRight),
                ..Default::default()
            },
        )
        .unwrap(),
    ]);
    fixture.use_legacy_portrait_grant();
    let path = fixture.portrait_path(&planner);
    let before = fs::read(&path).unwrap();
    let check = fixture.check(false);
    assert_eq!(check.result, BackgroundResult::Deferred);
    assert_eq!(check.skipped_portraits, 1);
    assert!(
        check
            .message()
            .contains("Update Steam artwork automatically")
    );
    assert_eq!(fs::read(path).unwrap(), before);
    assert_eq!(planner.backup_history().unwrap().committed.len(), 1);
}

#[test]
fn hero_only_check_renders_on_change_and_fences_revocation() {
    let fixture = Fixture::new();
    let mut png = io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
        600,
        340,
        image::Rgb([200, 20, 10]),
    ))
    .write_to(&mut png, image::ImageFormat::Png)
    .unwrap();
    let bytes = png.into_inner();
    let original = fixture
        .workspace
        .root
        .join("artwork/cache")
        .join(format!("{}.png", state::hash(&bytes)));
    fs::create_dir_all(original.parent().unwrap()).unwrap();
    fs::write(&original, &bytes).unwrap();
    let planner = fixture.seed_shortcut_with(vec![
        Artwork::from_cached_bytes(ArtworkSlot::Hero, bytes, Default::default()).unwrap(),
    ]);
    let entry = planner.verified_managed().unwrap().remove(0);
    let hero = fixture
        .settings
        .steam_root
        .join("userdata/42/config/grid")
        .join(format!("{}_hero.png", entry.app_id));
    let before = fs::read(&hero).unwrap();

    let mut settings = fixture.settings.clone();
    settings.grayscale_uninstalled_steam = false;
    settings.visual_cues.hero.status = true;
    fixture.workspace.save_settings(&settings).unwrap();
    let review = fixture
        .workspace
        .background_review(&settings, 42, BackgroundSchedule::default())
        .unwrap();
    assert_eq!(review.eligible_games, 1);
    fixture
        .workspace
        .enable_background_with(&review, &fixture.key, &fixture.scheduler)
        .unwrap();

    let revoked = fixture
        .workspace
        .check_background_with(&fixture.key, &fixture.scheduler, true, |_| {
            fixture.disable().unwrap();
            Ok(ClientFence::Closed)
        })
        .unwrap();
    assert_eq!(revoked.result, BackgroundResult::Off);
    assert_eq!(fs::read(&hero).unwrap(), before);
    assert_eq!(planner.backup_history().unwrap().committed.len(), 1);

    fixture
        .workspace
        .enable_background_with(&review, &fixture.key, &fixture.scheduler)
        .unwrap();
    let stale = fixture
        .workspace
        .check_background_with(&fixture.key, &fixture.scheduler, true, |_| {
            fixture.epic_install();
            Ok(ClientFence::Closed)
        })
        .unwrap();
    assert_eq!(stale.result, BackgroundResult::Deferred);
    assert_eq!(fs::read(&hero).unwrap(), before);
    assert_eq!(planner.backup_history().unwrap().committed.len(), 1);
    fs::remove_file(settings.epic_manifests.join("Example.item")).unwrap();

    let changed_source = fixture
        .workspace
        .check_background_with(&fixture.key, &fixture.scheduler, true, |_| {
            fs::write(&original, b"externally edited")?;
            Ok(ClientFence::Closed)
        })
        .unwrap();
    assert_eq!(changed_source.result, BackgroundResult::Deferred);
    assert_eq!(fs::read(&hero).unwrap(), before);
    assert_eq!(planner.backup_history().unwrap().committed.len(), 1);
    fs::write(&original, &before).unwrap();

    // These earlier entries are eligible but have no enabled portrait cues.
    // The first check still reaches the changed hero after the consent cursor resets.
    for source in [
        "epic:fixture:product:A",
        "epic:fixture:product:B",
        "epic:fixture:product:C",
    ] {
        fixture.seed_source(
            source,
            vec![Artwork::from_bytes(ArtworkSlot::Portrait, portrait([20, 10, 100])).unwrap()],
        );
    }
    let before_apply = planner.backup_history().unwrap().committed.len();
    let applied = fixture.check(false);
    assert_eq!(applied.result, BackgroundResult::Applied);
    assert_eq!(applied.updated_heroes, 1);
    assert_eq!(applied.updated_portraits, 0);
    let updated = fs::read(&hero).unwrap();
    assert_ne!(updated, before);

    // An unchanged review can proceed without reading the now-unavailable source.
    fs::remove_file(&original).unwrap();
    let current = fixture.check(true);
    assert_eq!(current.result, BackgroundResult::Current);
    assert_eq!(current.skipped_heroes, 0);
    assert_eq!(fs::read(&hero).unwrap(), updated);
    assert_eq!(
        planner.backup_history().unwrap().committed.len(),
        before_apply + 1
    );
}

#[test]
fn the_same_profile_keeps_its_grant_after_a_manifest_folder_change() {
    let fixture = Fixture::new();
    let planner = fixture.seed_shortcut();
    fixture.enable().unwrap();

    let manifests = &fixture.settings.epic_manifests;
    fs::rename(manifests, manifests.with_extension("old")).unwrap();
    fs::create_dir(manifests).unwrap();
    assert_eq!(fixture.status(), BackgroundState::Enabled);

    let moved = Settings {
        epic_manifests: fixture.temp.path().join("MovedManifests"),
        ..fixture.settings.clone()
    };
    fs::rename(manifests, &moved.epic_manifests).unwrap();
    fixture.workspace.save_settings(&moved).unwrap();
    assert_eq!(fixture.status(), BackgroundState::Enabled);
    assert_eq!(fixture.check(false).result, BackgroundResult::Applied);
    assert!(planner.verified_managed().unwrap()[0].grayscale_portrait);
    assert_eq!(fixture.scheduler.registration_count.get(), 1);
}

#[test]
fn an_older_schema_two_pause_keeps_same_profile_consent() {
    let fixture = Fixture::new();
    fixture.use_legacy_portrait_grant();
    let policy_path = fixture.workspace.background_dir().join("policy.json");
    let mut policy: serde_json::Value = state::read_json(&policy_path).unwrap().unwrap();
    policy["paused"] = true.into();
    policy["consent"]["scope"]["manifest_id"] = serde_json::json!([123, 456]);
    state::write_json(&policy_path, &policy).unwrap();
    assert_eq!(fixture.status(), BackgroundState::Enabled);
    assert_eq!(fixture.check(false).result, BackgroundResult::Current);
}

#[test]
fn changing_schedule_preserves_consent_and_the_last_check() {
    let fixture = Fixture::new();
    fixture.enable().unwrap();
    let previous = fixture.check(false);
    let schedule = BackgroundSchedule {
        cadence: BackgroundCadence::FiveMinutes,
        on_battery: true,
        while_locked: false,
    };
    let update = || {
        fixture.workspace.update_background_schedule_with(
            schedule,
            &fixture.key,
            &fixture.scheduler,
        )
    };
    fixture.scheduler.deny_register.set(true);
    assert!(update().is_err());
    assert_eq!(fixture.status(), BackgroundState::Enabled);
    fixture.scheduler.deny_register.set(false);
    update().unwrap();
    let status = fixture
        .workspace
        .background_status_with(&fixture.key, &fixture.scheduler)
        .unwrap();
    assert_eq!(status.state, BackgroundState::Enabled);
    assert_eq!(status.schedule, Some(schedule));
    assert_eq!(status.summary, Some(previous));
    assert_eq!(fixture.scheduler.registration_count.get(), 2);
    assert_eq!(
        fixture
            .workspace
            .check_background_with(&fixture.key, &fixture.scheduler, false, |_| Ok(
                ClientFence::Closed
            ))
            .unwrap()
            .result,
        BackgroundResult::Current
    );
}

#[test]
fn a_conflicted_shortcut_does_not_block_an_unrelated_portrait() {
    for live in [false, true] {
        let fixture = Fixture::new();
        let planner = fixture.seed_shortcut();
        let grid = fixture.portrait_path(&planner);
        let color = fs::read(&grid).unwrap();
        let other = "epic:fixture:product:Other";
        fixture.seed_source(other, vec![]);
        fixture.enable().unwrap();

        let shortcuts = grid.parent().unwrap().with_file_name("shortcuts.vdf");
        let mut edited = fs::read(&shortcuts).unwrap();
        let token = state::hash(other.as_bytes());
        let start = edited
            .windows(token.len())
            .position(|bytes| bytes == token.as_bytes())
            .unwrap();
        edited[start] = if edited[start] == b'0' { b'1' } else { b'0' };

        let checked = if live {
            fixture
                .workspace
                .check_background_with(&fixture.key, &fixture.scheduler, true, |_| {
                    fs::write(&shortcuts, &edited)?;
                    Ok(ClientFence::Live(Box::new(|| Ok(()))))
                })
                .unwrap()
        } else {
            fs::write(&shortcuts, &edited).unwrap();
            fixture.check(false)
        };
        assert_eq!(checked.result, BackgroundResult::Applied, "{checked:?}");
        assert_eq!(checked.updated_portraits, 1);
        assert_ne!(fs::read(&grid).unwrap(), color);
        assert_eq!(fs::read(&shortcuts).unwrap(), edited);
        assert!(planner.verified_managed().is_err());
        assert_eq!(planner.verified_shortcut_bindings().unwrap().len(), 1);
    }
}

#[test]
fn scheduled_cues_preserve_a_replaced_or_missing_slot_and_refresh_the_other() {
    use sync2steam_steam::ArtworkSlot::{Hero, Portrait};

    for blocked in [Portrait, Hero] {
        let fixture = Fixture::new();
        let cache = fixture.workspace.root.join("artwork/cache");
        fs::create_dir_all(&cache).unwrap();
        let artwork = [(Portrait, 900), (Hero, 340)]
            .into_iter()
            .map(|(slot, height)| {
                let mut png = io::Cursor::new(Vec::new());
                image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
                    600,
                    height,
                    image::Rgb([200, 20, 10]),
                ))
                .write_to(&mut png, image::ImageFormat::Png)
                .unwrap();
                let bytes = png.into_inner();
                fs::write(cache.join(format!("{}.png", state::hash(&bytes))), &bytes).unwrap();
                Artwork::from_cached_bytes(slot, bytes, Default::default()).unwrap()
            })
            .collect();
        let planner = fixture.seed_shortcut_with(artwork);
        let portrait_path = fixture.portrait_path(&planner);
        let app_id = planner.verified_managed().unwrap()[0].app_id;
        let hero = portrait_path.with_file_name(format!("{app_id}_hero.png"));
        let (healthy, blocked_path, replacement) = if blocked == Portrait {
            (&hero, &portrait_path, Some(portrait([10, 20, 200])))
        } else {
            (&portrait_path, &hero, None)
        };
        if let Some(bytes) = &replacement {
            fs::write(blocked_path, bytes).unwrap();
        } else {
            fs::remove_file(blocked_path).unwrap();
        }
        let before = fs::read(healthy).unwrap();
        let grid = healthy.parent().unwrap();
        let grid_names = || {
            fs::read_dir(grid)
                .unwrap()
                .map(|entry| entry.unwrap().file_name())
                .collect::<BTreeSet<_>>()
        };
        let names_before = grid_names();
        let config = grid.parent().unwrap();
        let shortcuts = config.join("shortcuts.vdf");
        let shortcut_bytes = fs::read(&shortcuts).unwrap();
        let cloud = config.join("cloudstorage");
        fs::create_dir(&cloud).unwrap();
        let collections = cloud.join("cloud-storage-namespace-7.json");
        fs::write(&collections, b"collections fixture").unwrap();

        let mut settings = fixture.settings.clone();
        settings.visual_cues.hero.status = true;
        fixture.workspace.save_settings(&settings).unwrap();
        let review = fixture
            .workspace
            .background_review(&settings, 42, BackgroundSchedule::default())
            .unwrap();
        fixture
            .workspace
            .enable_background_with(&review, &fixture.key, &fixture.scheduler)
            .unwrap();

        let checked = fixture.check(blocked == Portrait);
        assert_eq!(checked.result, BackgroundResult::Applied, "{checked:?}");
        assert_eq!(checked.updated_portraits, usize::from(blocked == Hero));
        assert_eq!(checked.updated_heroes, usize::from(blocked == Portrait));
        assert_eq!(checked.skipped_portraits, usize::from(blocked == Portrait));
        assert_eq!(checked.skipped_heroes, usize::from(blocked == Hero));
        assert_ne!(fs::read(healthy).unwrap(), before);
        if let Some(bytes) = replacement {
            assert_eq!(fs::read(blocked_path).unwrap(), bytes);
        } else {
            assert!(!blocked_path.exists());
        }
        assert_eq!(grid_names(), names_before);
        assert_eq!(fs::read(shortcuts).unwrap(), shortcut_bytes);
        assert_eq!(fs::read(collections).unwrap(), b"collections fixture");
        assert_eq!(planner.backup_history().unwrap().committed.len(), 2);
    }
}

#[test]
fn changed_evidence_inside_the_live_writer_check_discards_the_preview() {
    let fixture = Fixture::new();
    let planner = fixture.seed_shortcut();
    fixture.enable().unwrap();
    let fence_calls = Cell::new(0);
    let checked = fixture
        .workspace
        .check_background_with(&fixture.key, &fixture.scheduler, true, |_| {
            Ok(ClientFence::Live(Box::new(|| {
                fence_calls.set(fence_calls.get() + 1);
                if fence_calls.get() == 2 {
                    fixture.epic_install();
                }
                Ok(())
            })))
        })
        .unwrap();
    assert_eq!(checked.result, BackgroundResult::Deferred);
    assert_eq!(planner.backup_history().unwrap().committed.len(), 1);
    assert_eq!(fixture.check(false).result, BackgroundResult::Current);
}

#[test]
fn replacing_a_directory_during_a_check_discards_only_that_preview() {
    let fixture = Fixture::new();
    let planner = fixture.seed_shortcut();
    fixture.enable().unwrap();
    let manifests = &fixture.settings.epic_manifests;
    let checked = fixture
        .workspace
        .check_background_with(&fixture.key, &fixture.scheduler, true, |_| {
            fs::rename(manifests, manifests.with_extension("old")).unwrap();
            fs::create_dir(manifests).unwrap();
            Ok(ClientFence::Live(Box::new(|| Ok(()))))
        })
        .unwrap();
    assert_eq!(checked.result, BackgroundResult::Deferred);
    assert_eq!(planner.backup_history().unwrap().committed.len(), 1);
    assert_eq!(fixture.status(), BackgroundState::Enabled);
    assert_eq!(fixture.check(false).result, BackgroundResult::Applied);
}

fn portrait(color: [u8; 3]) -> Vec<u8> {
    let mut png = io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(2, 2, image::Rgb(color)))
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    png.into_inner()
}
