use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};
#[cfg(windows)]
use std::{io::Write, process::Stdio};

use base64::Engine;

const INSTALLED: &str = "epic:example:installed-item:SampleGame";
const CANDIDATE: &str = "epic:example:cached-item:CachedGame";

struct Fixture {
    root: tempfile::TempDir,
    epic: PathBuf,
    steam: PathBuf,
    install: PathBuf,
    executable: PathBuf,
}

impl Fixture {
    fn create() -> Self {
        let fixture_roots = std::env::var_os("SYNC2STEAM_TEST_ROOT")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../..")
                    .canonicalize()
                    .unwrap()
                    .join("target/fixture-tmp")
            });
        fs::create_dir_all(&fixture_roots).unwrap();
        let root = tempfile::Builder::new()
            .prefix("epic-cli-")
            .tempdir_in(fixture_roots)
            .unwrap();
        let steam = root.path().join("Steam fixture");
        let epic = root.path().join("Epic Data/Manifests");
        let install = root.path().join("Oyun Çalışma");
        let portable = root.path().join("Portable Sync2Steam");
        for path in [
            &steam.join("userdata/42/config"),
            &steam.join("userdata/43"),
            &steam.join("config"),
            &epic,
            &install,
            &portable,
        ] {
            fs::create_dir_all(path).unwrap();
        }
        let executable = portable.join(
            Path::new(env!("CARGO_BIN_EXE_sync2steam"))
                .file_name()
                .unwrap(),
        );
        fs::copy(env!("CARGO_BIN_EXE_sync2steam"), &executable).unwrap();
        fs::write(steam.join("steam.exe"), []).unwrap();
        fs::write(
            steam.join("config/loginusers.vdf"),
            r#""users" {
                "76561197960265770" {
                    "AccountName" "private-login-name"
                    "PersonaName" "Kuzey Işığı"
                }
                "76561197960265827" { "PersonaName" "Orphan" }
            }"#,
        )
        .unwrap();
        fs::write(install.join("game.exe"), []).unwrap();
        write_manifest(
            &epic,
            &install,
            "installed-item",
            "SampleGame",
            "Gün Doğumu",
        );
        let cache = epic.with_file_name("Catalog").join("catcache.bin");
        fs::create_dir_all(cache.parent().unwrap()).unwrap();
        let record = |item, app, title, category, platform| {
            serde_json::json!({
                "namespace": "example", "id": item, "title": title,
                "categories": [{ "path": category }],
                "releaseInfo": [{ "appId": app, "platform": [platform] }]
            })
        };
        let records = [
            record(
                "installed-item",
                "SampleGame",
                "Cached installed copy",
                "games",
                "Windows",
            ),
            record(
                "cached-item",
                "CachedGame",
                "Cached Adventure",
                "games",
                "Windows",
            ),
            record(
                "cached-item",
                "CachedGame",
                "Cached Adventure",
                "games",
                "Windows",
            ),
            record("extra", "Dlc", "Extra content", "addons", "Windows"),
            record("other", "Other", "Other platform", "games", "Mac"),
        ];
        fs::write(
            &cache,
            base64::engine::general_purpose::STANDARD.encode(serde_json::to_vec(&records).unwrap()),
        )
        .unwrap();
        let fixture = Self {
            root,
            epic,
            steam,
            install,
            executable,
        };
        let setup = fixture
            .command()
            .arg("configure")
            .arg(&fixture.epic)
            .arg(&fixture.steam)
            .output()
            .unwrap();
        assert!(setup.status.success(), "{setup:?}");
        fixture
    }

    fn command(&self) -> Command {
        let mut command = Command::new(&self.executable);
        command
            .env("LOCALAPPDATA", self.root.path())
            .env("XDG_STATE_HOME", self.root.path())
            .env(
                "SYNC2STEAM_GOG_GALAXY_DIR",
                self.root.path().join("no-galaxy"),
            );
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command().args(args).output().unwrap()
    }

    fn successful(&self, args: &[&str]) -> String {
        let result = self.run(args);
        assert!(result.status.success(), "{result:?}");
        String::from_utf8(result.stdout).unwrap()
    }

    fn shortcuts(&self) -> PathBuf {
        self.steam.join("userdata/42/config/shortcuts.vdf")
    }

    fn state(&self) -> PathBuf {
        self.root.path().join("Sync2Steam")
    }
}

#[test]
fn previews_custom_collection_names_without_creating_steam_files() {
    let fixture = Fixture::create();
    let directory = fixture.shortcuts().with_file_name("cloudstorage");
    fs::create_dir(&directory).unwrap();
    fs::write(
        directory.join("cloud-storage-namespaces.json"),
        br#"[[7,"21"]]"#,
    )
    .unwrap();
    let original =
        br#"[["user-collections.old",{"key":"user-collections.old","is_deleted":true}]]"#;
    let namespace = directory.join("cloud-storage-namespace-7.json");
    fs::write(&namespace, original).unwrap();
    let output = fixture.successful(&[
        "preview-collections",
        "42",
        "Ready",
        "Available",
        "From Epic",
    ]);
    assert!(output.contains("Read-only Steam collections preview for profile 42"));
    assert!(output.contains("Create Ready"));
    assert!(output.contains("Create Available"));
    assert!(output.contains("Create From Epic"));
    let rejected = fixture.run(&["apply-collections", "42"]);
    assert!(!rejected.status.success());
    assert!(
        String::from_utf8_lossy(&rejected.stderr)
            .contains("Confirmation requires an interactive terminal")
    );
    assert_eq!(fs::read(&namespace).unwrap(), original);
    assert_eq!(fs::read_dir(&directory).unwrap().count(), 2);
    assert!(!fixture.shortcuts().exists());
    assert!(!fixture.state().join("steam").exists());

    let confirmed = fixture.run(&[
        "apply-collections",
        "42",
        "Ready",
        "Available",
        "From Epic",
        "--yes",
    ]);
    let stdout = String::from_utf8_lossy(&confirmed.stdout);
    assert!(stdout.contains("Create Ready"), "{confirmed:?}");
    assert!(!stdout.contains("Type YES"), "{confirmed:?}");
    #[cfg(windows)]
    if confirmed.status.success() {
        assert!(
            stdout.contains("Verified 4 changed file(s)."),
            "{confirmed:?}"
        );
        assert!(
            fs::read_to_string(&namespace)
                .unwrap()
                .contains("From Epic")
        );
    } else {
        assert!(
            String::from_utf8_lossy(&confirmed.stderr).contains("Exit Steam normally"),
            "{confirmed:?}"
        );
        assert_eq!(fs::read(&namespace).unwrap(), original);
    }
    #[cfg(unix)]
    {
        assert!(!confirmed.status.success(), "{confirmed:?}");
        assert!(
            String::from_utf8_lossy(&confirmed.stderr)
                .contains("managed Steam writes require Windows"),
            "{confirmed:?}"
        );
        assert_eq!(fs::read(namespace).unwrap(), original);
        assert_eq!(fs::read_dir(directory).unwrap().count(), 2);
        assert!(!fixture.state().join("steam").exists());
    }
    assert!(!fixture.shortcuts().exists());
}

#[test]
fn cached_game_uses_the_same_preview_flow_and_keeps_its_token_after_installation() {
    let fixture = Fixture::create();
    let output = fixture.successful(&["library"]);
    assert!(
        output.contains(&format!(
            "{CANDIDATE}\tCached Adventure\tNot installed\tEpic catalog cache"
        )),
        "{output}"
    );
    assert!(
        output.contains(&format!("{INSTALLED}\tGün Doğumu\tInstalled")),
        "{output}"
    );
    assert_eq!(output.matches("Cached Adventure").count(), 1);
    for excluded in ["Cached installed copy", "Extra content", "Other platform"] {
        assert!(!output.contains(excluded), "{output}");
    }

    #[cfg(windows)]
    {
        let preview = fixture.successful(&["preview", "42", INSTALLED, CANDIDATE]);
        for expected in ["Gün Doğumu", "Cached Adventure", "NotInstalled"] {
            assert!(preview.contains(expected), "{preview}");
        }
    }
    let manual = fixture.successful(&["manual-shortcut", CANDIDATE]);
    assert!(
        manual.contains("Action: Open this game's installation options in Epic Games Launcher")
    );
    assert!(
        manual.lines().any(|line| line.starts_with("Target: \"")
            && line.contains("Portable Sync2Steam")
            && line.ends_with('"')),
        "{manual}"
    );
    assert!(manual.lines().any(|line| line.starts_with("Start in: \"") && line.ends_with("Portable Sync2Steam\"")), "{manual}");
    let token = manual
        .lines()
        .find_map(|line| line.strip_prefix("Launch options: --launch "))
        .unwrap();
    assert_eq!(token.len(), 64);
    let record = fixture.state().join("launch").join(format!("{token}.json"));
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&fs::read(record).unwrap()).unwrap(),
        serde_json::json!({ "source_id": CANDIDATE })
    );
    assert!(!fixture.shortcuts().exists());

    let unreadable = fixture.epic.join("partial.item");
    fs::write(&unreadable, b"{").unwrap();
    let library = fixture.successful(&["library"]);
    assert!(
        library.contains(&format!(
            "{CANDIDATE}\tCached Adventure\tInstallation unknown"
        )),
        "{library}"
    );
    let action = fixture.successful(&["launch-action", CANDIDATE]);
    assert_eq!(
        action.trim(),
        "com.epicgames.launcher://apps/example%3Acached-item%3ACachedGame?action=installer"
    );
    fs::remove_file(unreadable).unwrap();

    write_manifest(
        &fixture.epic,
        &fixture.install,
        "cached-item",
        "CachedGame",
        "Cached Adventure",
    );
    let installed = fixture.successful(&["library"]);
    assert!(
        installed.contains(&format!("{CANDIDATE}\tCached Adventure\tInstalled")),
        "{installed}"
    );
    let installed_manual = fixture.successful(&["manual-shortcut", CANDIDATE]);
    assert!(installed_manual.contains("Action: Launch via Epic Games Launcher"));
    assert!(installed_manual.contains(token));
    assert!(!fixture.shortcuts().exists());
}

#[test]
fn independently_reports_profiles_corrupt_metadata_and_unavailable_scans() {
    let fixture = Fixture::create();
    let output = fixture.successful(&["profiles"]);
    assert!(output.contains("Kuzey Işığı (42)"), "{output}");
    assert!(output.lines().any(|line| line.trim() == "43"), "{output}");
    assert!(!output.contains("private-login-name"));
    assert!(!output.contains("Orphan"));

    fs::write(fixture.steam.join("config/loginusers.vdf"), b"\"users\" {").unwrap();
    let output = fixture.successful(&["profiles"]);
    assert!(output.lines().any(|line| line.trim() == "42"), "{output}");

    let cache = fixture.epic.with_file_name("Catalog").join("catcache.bin");
    fs::write(&cache, b"not-base64!!").unwrap();
    let discovery = fixture.run(&["library"]);
    assert!(discovery.status.success());
    assert!(String::from_utf8_lossy(&discovery.stdout).contains("Gün Doğumu"));
    assert!(String::from_utf8_lossy(&discovery.stderr).contains("Epic catalog"));
    assert_eq!(fs::read(&cache).unwrap(), b"not-base64!!");

    fs::rename(
        &fixture.steam,
        fixture.root.path().join("Unavailable Steam"),
    )
    .unwrap();
    assert!(fixture.run(&["library"]).status.success());
    assert!(!fixture.run(&["profiles"]).status.success());
    let manual = fixture.successful(&["manual-shortcut", INSTALLED]);
    assert!(
        manual.contains("Action: Launch via Epic Games Launcher"),
        "{manual}"
    );
}

#[cfg(windows)]
#[test]
fn requires_an_explicit_valid_profile_and_preserves_foreign_and_malformed_shortcuts() {
    let fixture = Fixture::create();
    let invalid_profile = fixture.run(&["preview", "1200", INSTALLED]);
    assert!(!invalid_profile.status.success(), "{invalid_profile:?}");
    let preview = fixture.successful(&["preview", "42", INSTALLED]);
    let id: u32 = preview
        .lines()
        .find_map(|line| line.strip_prefix("Add\t"))
        .unwrap()
        .split('\t')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    assert!(preview.contains("Gün Doğumu"));
    assert!(!fixture.shortcuts().exists());

    let encode = |app_id: u32| {
        let mut bytes = b"\x00shortcuts\x00\x000\x00\x02AppID\x00".to_vec();
        bytes.extend(app_id.to_le_bytes());
        bytes.extend(
            b"\x01AppName\x00Unrelated game\x00\x00tags\x00\x010\x00Example\x00\x08\x08\x08\x08",
        );
        bytes
    };
    let unrelated = encode(id ^ 1);
    fs::write(fixture.shortcuts(), &unrelated).unwrap();
    fixture.successful(&["preview", "42", INSTALLED]);
    assert_eq!(fs::read(fixture.shortcuts()).unwrap(), unrelated);

    let collision = encode(id);
    fs::write(fixture.shortcuts(), &collision).unwrap();
    assert!(!fixture.run(&["preview", "42", INSTALLED]).status.success());
    assert_eq!(fs::read(fixture.shortcuts()).unwrap(), collision);

    let malformed = b"\x00shortcuts\x00\xff";
    fs::write(fixture.shortcuts(), malformed).unwrap();
    let blocked = fixture.run(&["preview", "42", INSTALLED]);
    assert!(!blocked.status.success(), "{blocked:?}");
    assert_eq!(fs::read(fixture.shortcuts()).unwrap(), malformed);
}

#[test]
fn updates_offline_artwork_choice_and_rejects_invalid_bytes() {
    let fixture = Fixture::create();
    let settings_path = fixture.state().join("settings.json");
    let mut settings: serde_json::Value =
        serde_json::from_slice(&fs::read(&settings_path).unwrap()).unwrap();
    settings["offline_artwork"] = true.into();
    fs::write(settings_path, serde_json::to_vec(&settings).unwrap()).unwrap();
    let offline = fixture.run(&["artwork-search", "Fabricated Game"]);
    assert!(!offline.status.success(), "{offline:?}");
    assert!(
        String::from_utf8_lossy(&offline.stderr).contains("Offline artwork mode"),
        "{offline:?}"
    );
    let png = fixture.root.path().join("sample with spaces.png");
    image::RgbImage::from_pixel(2, 4, image::Rgb([135, 32, 84]))
        .save(&png)
        .unwrap();
    let import = fixture
        .command()
        .args(["artwork-import", INSTALLED, "portrait"])
        .arg(&png)
        .output()
        .unwrap();
    assert!(import.status.success(), "{import:?}");
    let selected = fixture.successful(&["artwork", INSTALLED]);
    assert!(selected.contains("portrait"), "{selected}");
    #[cfg(windows)]
    {
        let preview = fixture.successful(&["preview", "42", INSTALLED]);
        assert!(preview.contains("1 artwork change(s)"), "{preview}");
    }
    fs::write(&png, b"not a PNG").unwrap();
    let rejected = fixture
        .command()
        .args(["artwork-import", INSTALLED, "portrait"])
        .arg(&png)
        .output()
        .unwrap();
    assert!(!rejected.status.success(), "{rejected:?}");
    assert_eq!(fixture.successful(&["artwork", INSTALLED]), selected);
    fixture.successful(&["artwork-clear", INSTALLED, "portrait"]);
    assert!(fixture.successful(&["artwork", INSTALLED]).is_empty());
    assert!(!fixture.shortcuts().exists());
}

#[cfg(windows)]
#[test]
fn previews_all_five_artwork_targets_without_writing_steam_files() {
    let fixture = Fixture::create();
    let png = fixture.root.path().join("artwork.png");
    image::RgbaImage::from_pixel(2, 4, image::Rgba([50, 170, 130, 128]))
        .save(&png)
        .unwrap();
    for slot in ["portrait", "landscape", "hero", "logo", "icon"] {
        let output = fixture
            .command()
            .args(["artwork-import", INSTALLED, slot])
            .arg(&png)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    }
    let preview = fixture.successful(&["preview", "42", INSTALLED]);
    let app_id = preview
        .lines()
        .find_map(|line| line.strip_prefix("Add\t")?.split('\t').next())
        .unwrap();
    for suffix in ["p", "", "_hero", "_logo", "_icon"] {
        assert!(
            preview.contains(&format!("{app_id}{suffix}.png")),
            "{preview}"
        );
    }
    assert!(preview.contains("5 artwork change(s)"), "{preview}");
    assert!(!fixture.shortcuts().exists());
    assert!(!fixture.steam.join("userdata/42/config/grid").exists());
}

#[test]
fn configure_rejects_relative_paths_and_preserves_saved_settings() {
    let fixture = Fixture::create();
    let settings = fixture.state().join("settings.json");
    let original = fs::read(&settings).unwrap();
    let result = fixture
        .command()
        .arg("configure")
        .arg("relative-manifests")
        .arg(&fixture.steam)
        .output()
        .unwrap();
    assert!(!result.status.success(), "{result:?}");
    assert!(
        String::from_utf8_lossy(&result.stderr).contains("absolute local path"),
        "{result:?}"
    );
    assert_eq!(fs::read(&settings).unwrap(), original);
}

#[cfg(windows)]
#[test]
fn configure_rejects_network_devices_alternate_streams_and_aliases() {
    let fixture = Fixture::create();
    for epic in [
        r"\\example.invalid\share\Manifests",
        r"\\.\C:\Manifests",
        r"C:\Manifests:stream",
        r"C:\Manifests\NUL.txt",
        r"C:\Manifests\Alias.",
    ] {
        let result = fixture
            .command()
            .args(["configure", epic])
            .arg(&fixture.steam)
            .output()
            .unwrap();
        assert!(!result.status.success(), "{epic}: {result:?}");
        assert!(
            String::from_utf8_lossy(&result.stderr).contains("absolute local path"),
            "{result:?}"
        );
    }
    let output = fixture.successful(&["library"]);
    assert!(output.contains(INSTALLED), "{output}");
}

#[test]
fn dispatch_rejects_traversal_unknown_tokens_and_modified_records() {
    let fixture = Fixture::create();
    for token in [
        "../settings",
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
    ] {
        let output = fixture.run(&["--launch", token]);
        assert!(!output.status.success(), "{output:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("launch token")
                || String::from_utf8_lossy(&output.stderr).contains("launch record")
        );
    }
    let manual = fixture.successful(&["manual-shortcut", INSTALLED]);
    let token = manual
        .lines()
        .find_map(|line| line.strip_prefix("Launch options: --launch "))
        .unwrap();
    let record = fixture.state().join("launch").join(format!("{token}.json"));
    fs::write(
        record,
        serde_json::to_vec(&serde_json::json!({ "source_id": CANDIDATE })).unwrap(),
    )
    .unwrap();
    let output = fixture.run(&["--launch", token]);
    assert!(!output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("does not match"));
    let status: serde_json::Value =
        serde_json::from_slice(&fs::read(fixture.state().join("last-launch.json")).unwrap())
            .unwrap();
    assert_eq!(status["stage"], "launch-resolution-failed");
    assert!(status["dispatcher_pid"].as_u64().is_some_and(|pid| pid > 0));
    assert_eq!(status.as_object().unwrap().len(), 3);

    let log = fs::read_to_string(fixture.state().join("logs/sync2steam.log")).unwrap();
    let entries: Vec<_> = log
        .lines()
        .map(|line| {
            let (date, entry) = line.split_once(" | ").unwrap();
            chrono::NaiveDateTime::parse_from_str(date, "%Y-%m-%d %H:%M:%S UTC").unwrap();
            entry
        })
        .collect();
    assert!(
        entries
            .iter()
            .any(|entry| entry.starts_with("Library scan | Epic Legacy:"))
    );
    assert_eq!(
        entries
            .iter()
            .filter(|&&entry| entry == "Launch | Could not resolve the shortcut")
            .count(),
        3
    );
    assert_eq!(
        entries
            .iter()
            .filter(|entry| entry.starts_with("Save settings | "))
            .count(),
        1
    );
    for private in [
        token,
        INSTALLED,
        CANDIDATE,
        "../settings",
        "com.epicgames.launcher://",
        "operation_id",
        "{",
    ] {
        assert!(!log.contains(private));
    }
    assert!(!log.contains(fixture.root.path().file_name().unwrap().to_str().unwrap()));
}

#[cfg(windows)]
#[test]
fn piped_input_cannot_publish_a_steam_preview() {
    let fixture = Fixture::create();
    let mut process = fixture
        .command()
        .args(["apply", "42", INSTALLED])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    process.stdin.take().unwrap().write_all(b"YES\n").unwrap();
    let result = process.wait_with_output().unwrap();
    assert!(!result.status.success(), "{result:?}");
    assert!(
        String::from_utf8_lossy(&result.stdout).contains("Add"),
        "{result:?}"
    );
    assert!(
        String::from_utf8_lossy(&result.stderr).contains("interactive terminal"),
        "{result:?}"
    );
    assert!(!fixture.shortcuts().exists());
    assert!(!fixture.state().join("launch").exists());
    assert!(!fixture.state().join("steam").exists());
}

#[cfg(unix)]
#[test]
fn managed_shortcuts_require_windows_before_any_files_are_written() {
    let fixture = Fixture::create();
    for command in ["preview", "apply"] {
        let result = fixture.run(&[command, "42", INSTALLED]);
        assert!(!result.status.success(), "{result:?}");
        assert!(
            String::from_utf8_lossy(&result.stderr)
                .contains("managed Steam writes require Windows"),
            "{result:?}"
        );
    }
    assert_eq!(
        fs::read_dir(fixture.steam.join("userdata/42/config"))
            .unwrap()
            .count(),
        0
    );
    assert!(!fixture.state().join("launch").exists());
    assert!(!fixture.state().join("steam").exists());
}

#[test]
fn empty_managed_profile_has_no_backup_or_interrupted_write() {
    let fixture = Fixture::create();
    assert!(fixture.successful(&["managed", "42"]).is_empty());
    for command in ["backup", "restore"] {
        let output = fixture.successful(&[command, "42"]);
        assert!(
            output.contains("No committed Sync2Steam backup"),
            "{output}"
        );
    }
    let output = fixture.successful(&["recover", "42"]);
    assert!(
        output.contains("No interrupted Steam transaction"),
        "{output}"
    );
    assert!(!fixture.state().join("steam").exists());
    assert!(!fixture.shortcuts().exists());
}

fn write_manifest(epic: &Path, install: &Path, item: &str, app: &str, title: &str) {
    fs::write(
        epic.join(format!("{app}.item")),
        serde_json::to_vec(&serde_json::json!({
            "DisplayName": title,
            "AppName": app,
            "CatalogNamespace": "example",
            "CatalogItemId": item,
            "InstallLocation": install,
            "LaunchExecutable": "game.exe",
            "bIsApplication": true,
            "bIsExecutable": true
        }))
        .unwrap(),
    )
    .unwrap();
}
