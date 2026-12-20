use std::process::Command;

#[test]
fn help_lists_the_working_headless_commands() {
    let output = Command::new(env!("CARGO_BIN_EXE_sync2steam"))
        .arg("--help")
        .output()
        .expect("run the Sync2Steam executable");

    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    for command in [
        "--version",
        "-V",
        "library",
        "profiles",
        "preview",
        "apply",
        "remove",
        "backup",
        "manual-shortcut",
    ] {
        assert!(stdout.contains(command), "{stdout}");
    }
}

#[test]
fn version_flags_print_the_package_version_without_creating_state() {
    let temp = tempfile::tempdir().unwrap();
    for flag in ["--version", "-V"] {
        let output = Command::new(env!("CARGO_BIN_EXE_sync2steam"))
            .env("LOCALAPPDATA", temp.path())
            .env("XDG_STATE_HOME", temp.path())
            .arg(flag)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            concat!("Sync2Steam ", env!("CARGO_PKG_VERSION"), "\n")
        );
        assert!(output.stderr.is_empty());
    }
    assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 0);
}

#[test]
fn version_flags_reject_extra_arguments_without_a_workspace() {
    for flag in ["--version", "-V"] {
        let output = Command::new(env!("CARGO_BIN_EXE_sync2steam"))
            .env_remove("LOCALAPPDATA")
            .env_remove("XDG_STATE_HOME")
            .env_remove("HOME")
            .args([flag, "extra"])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        assert!(output.stdout.is_empty());
        assert!(String::from_utf8_lossy(&output.stderr).contains("Usage: sync2steam"));
    }
}

#[test]
fn obsolete_flags_and_unknown_arguments_exit_with_usage_error() {
    for argument in [
        "--unexpected",
        "--headless-preview",
        "--fixture-ui",
        "--local-library",
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_sync2steam"))
            .arg(argument)
            .output()
            .expect("run the Sync2Steam executable");
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        assert!(String::from_utf8_lossy(&output.stderr).contains("Usage: sync2steam"));
    }
}

#[cfg(windows)]
#[test]
fn manual_background_commands_explain_missing_consent_without_creating_state() {
    let temp = tempfile::tempdir().unwrap();
    for command in ["--background-check", "background-check"] {
        let output = Command::new(env!("CARGO_BIN_EXE_sync2steam"))
            .env("LOCALAPPDATA", temp.path())
            .arg(command)
            .output()
            .expect("run the one-shot background entry point");
        assert!(output.status.success(), "{output:?}");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(stdout.contains("Background updates are off"), "{output:?}");
        assert!(output.stderr.is_empty());
    }
    assert!(!temp.path().join("Sync2Steam").exists());
}

#[cfg(windows)]
#[test]
fn scheduled_check_leaves_legacy_consent_inert() {
    let temp = tempfile::tempdir().unwrap();
    let background = temp.path().join("Sync2Steam/background");
    std::fs::create_dir_all(&background).unwrap();
    let policy = serde_json::to_vec(&serde_json::json!({
        "schema": 1,
        "revision": 3,
        "paused": false,
        "cleanup_required": false,
        "consent": {
            "scope": {
                "steam_root": "fixture-steam", "steam_id": [0, 0],
                "epic_manifests": "fixture-manifests", "manifest_id": [0, 0],
                "profile": 42, "profile_id": [0, 0], "config_id": [0, 0],
                "grayscale": true, "preferences": {}, "collections": null
            },
            "executable": "fixture.exe", "task_digest": "fixture",
            "schedule": {"cadence": "FourHours", "on_battery": false}
        }
    }))
    .unwrap();
    let policy_path = background.join("policy.json");
    std::fs::write(&policy_path, &policy).unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_sync2steam"))
        .env("LOCALAPPDATA", temp.path())
        .arg("--background-check")
        .output()
        .expect("run the one-shot background entry point with legacy consent");
    assert!(output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("Confirm background updates again"),
        "{output:?}"
    );
    assert!(output.stderr.is_empty());
    assert_eq!(std::fs::read(policy_path).unwrap(), policy);
    assert_eq!(std::fs::read_dir(background).unwrap().count(), 1);
}

#[cfg(not(feature = "desktop"))]
#[test]
fn no_arguments_prints_help_in_the_headless_build() {
    let temp = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_sync2steam"))
        .env("LOCALAPPDATA", temp.path())
        .env("XDG_STATE_HOME", temp.path())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stdout).starts_with("Usage: sync2steam"));
}
