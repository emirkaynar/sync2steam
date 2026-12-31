//! Dispatch a managed shortcut to its original launcher.
#[cfg(windows)]
mod copies;
#[cfg(windows)]
mod epic_session;
#[cfg(windows)]
pub(crate) mod gog_session;
#[cfg(windows)]
mod windows_process;
use std::{
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use sync2steam_core::StoreProductId;
use sync2steam_stores::{
    epic::{EpicId, Handoff, InstalledLaunch},
    gog::GogId,
};

use crate::{
    diagnostics::Event, epic_source::EpicSource, gog_source, platform, settings::Settings, state,
    workspace::Workspace,
};

pub struct ManualLaunch {
    pub title: String,
    pub target: String,
    pub start_in: String,
    pub launch_options: String,
    pub handoff: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct LaunchRecord {
    source_id: String,
}

#[derive(Serialize)]
struct LaunchStatus<'a> {
    dispatcher_pid: u32,
    unix_time_seconds: u64,
    stage: &'a str,
}

impl Workspace {
    pub fn launch_action(
        &self,
        settings: &Settings,
        id: &StoreProductId,
    ) -> Result<String, String> {
        if id.store() == "xbox" {
            return crate::xbox::action(settings, id)
                .and_then(|action| crate::xbox::target(&action));
        }
        if id.store() == "gog" {
            return Ok(gog_source::resolve(id)?.display());
        }
        let game = EpicId::parse(id.as_str()).ok_or("Unsupported launch product.")?;
        Ok(EpicSource::for_settings(settings)
            .launch(&game)
            .0
            .uri()
            .into_owned())
    }

    pub fn manual_launch(
        &self,
        settings: &Settings,
        id: &StoreProductId,
    ) -> Result<ManualLaunch, String> {
        let product = self.cli_product(settings, id)?;
        let handoff = if id.store() == "xbox" {
            match crate::xbox::action(settings, id)? {
                sync2steam_stores::xbox::XboxAction::Activate(_) => {
                    "Launch the registered Xbox game"
                }
                sync2steam_stores::xbox::XboxAction::Store(_) => "Open the game in Microsoft Store",
            }
        } else if id.store() == "gog" {
            gog_source::resolve(id)?.description()
        } else {
            let game = EpicId::parse(id.as_str()).ok_or("Unsupported launch product.")?;
            match EpicSource::for_settings(settings).launch(&game).0 {
                Handoff::Launch(_) => "Launch via Epic Games Launcher",
                Handoff::Installer(_) => {
                    "Open this game's installation options in Epic Games Launcher"
                }
                Handoff::Library => "Open the Epic Games Launcher library",
            }
        };
        let dispatcher = current_dispatcher()?;
        let target = quoted(&dispatcher)?;
        let start_in = quoted(dispatcher.parent().ok_or("Invalid executable path.")?)?;
        let token = state::hash(id.as_str().as_bytes());
        self.register_launch(id.as_str(), &token)?;
        Ok(ManualLaunch {
            title: crate::title::presentation(id, &product.title),
            target,
            start_in,
            launch_options: format!("--launch {token}"),
            handoff: handoff.into(),
        })
    }

    pub fn dispatch(&self, token: &str) -> Result<(), String> {
        let status = |stage| {
            if !matches!(
                stage,
                "activating-epic"
                    | "handed-off-without-auto-close"
                    | "installation-or-library-handoff"
                    | "waiting-for-game-directory"
            ) {
                self.log(Event::LaunchStage { stage });
            }
            if !matches!(
                stage,
                "epic-handoff-accepted"
                    | "epic-handoff-failed"
                    | "game-process-exited"
                    | "installer-handoff-failed-falling-back-to-library"
            ) {
                self.record_launch_status(stage);
            }
        };
        status("dispatcher-started");
        let product = self
            .registered_product(token)
            .inspect_err(|_| status("launch-resolution-failed"))?;
        let settings = self.saved_settings();
        #[cfg(windows)]
        if let Some(action) = self
            .resolve_linked_launch(token, &product, &settings)
            .inspect_err(|_| status("launch-resolution-failed"))?
        {
            return match action {
                copies::Action::Xbox(action) => {
                    status("linked-copy-selected-xbox");
                    crate::xbox::dispatch(action, status)
                }
                copies::Action::Gog(action) => {
                    status("linked-copy-selected-gog");
                    self.dispatch_gog(action, status)
                }
                copies::Action::Epic(prepared) => {
                    status("linked-copy-selected-epic");
                    self.dispatch_epic(prepared, status)
                }
                copies::Action::Cancelled => {
                    status("linked-launch-cancelled");
                    Ok(())
                }
            };
        }
        if product.store() == "xbox" {
            let action = settings
                .as_ref()
                .map_err(|_| "Cannot read Xbox settings.")?
                .as_ref()
                .ok_or("Xbox is disabled.")?;
            let action = crate::xbox::action(action, &product)
                .inspect_err(|_| status("launch-resolution-failed"))?;
            return crate::xbox::dispatch(action, status);
        }
        if product.store() == "gog" {
            let action = gog_source::resolve(&product)
                .inspect_err(|_| status("launch-resolution-failed"))?;
            return self.dispatch_gog(action, status);
        }
        let game =
            EpicId::parse(product.as_str()).ok_or("Invalid stored Epic release identity.")?;
        self.dispatch_epic(resolve_dispatch(&game, &settings), status)
    }

    fn dispatch_epic(
        &self,
        prepared: PreparedLaunch,
        status: impl Copy + Fn(&'static str),
    ) -> Result<(), String> {
        let handoff = prepared.handoff;
        self.log(Event::EpicHandoff {
            source: prepared.source.label(),
            action: match handoff {
                Handoff::Launch(_) => "Requesting game launch",
                Handoff::Installer(_) => "Opening installer",
                Handoff::Library => "Opening library",
            },
        });
        let result = open_epic_session(
            &handoff,
            &prepared.source,
            prepared.tracked,
            || {
                self.saved_settings()
                    .ok()
                    .flatten()
                    .is_some_and(|settings| settings.close_epic_after_game)
            },
            status,
        );
        if matches!(handoff, Handoff::Installer(_)) {
            return result.or_else(|_| {
                status("installer-handoff-failed-falling-back-to-library");
                open_epic_session(&Handoff::Library, &prepared.source, None, || false, status)
            });
        }
        result
    }

    fn record_launch_status(&self, stage: &str) {
        let status = LaunchStatus {
            dispatcher_pid: std::process::id(),
            unix_time_seconds: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs(),
            stage,
        };
        // A diagnostic write failure must never stop the game from opening.
        let _ = state::write_json(&self.root.join("last-launch.json"), &status);
    }

    #[cfg(test)]
    fn resolve_dispatch(&self, token: &str) -> Result<(Handoff, Option<InstalledLaunch>), String> {
        let prepared = resolve_dispatch(&self.registered_game(token)?, &self.saved_settings());
        Ok((prepared.handoff, prepared.tracked))
    }

    #[cfg(test)]
    pub(super) fn registered_game(&self, token: &str) -> Result<EpicId, String> {
        let product = self.registered_product(token)?;
        EpicId::parse(product.as_str())
            .ok_or_else(|| "Invalid stored Epic release identity.".into())
    }

    pub(crate) fn registered_product(&self, token: &str) -> Result<StoreProductId, String> {
        let record: LaunchRecord = state::read_json(&self.launch_path(token)?)
            .map_err(|error| format!("Read launch record: {error}"))?
            .ok_or(
                "This shortcut is missing its local launch record. Create it again in Sync2Steam.",
            )?;
        if state::hash(record.source_id.as_bytes()) != token {
            return Err("This shortcut's launch record does not match its token.".into());
        }
        launch_product(&record.source_id)
            .ok_or_else(|| "Invalid stored launch product identity.".into())
    }

    pub(super) fn register_launch(&self, source_id: &str, token: &str) -> Result<(), String> {
        if launch_product(source_id).is_none() || state::hash(source_id.as_bytes()) != token {
            return Err("The Steam plan has an invalid launch binding.".into());
        }
        let path = self.launch_path(token)?;
        if let Some(record) = state::read_json::<LaunchRecord>(&path)
            .map_err(|error| format!("Read launch record: {error}"))?
        {
            if record.source_id == source_id {
                return Ok(());
            }
            return Err("The launch token is already registered for another product.".into());
        }
        state::write_json(
            &path,
            &LaunchRecord {
                source_id: source_id.into(),
            },
        )
        .map_err(|error| format!("Save launch record: {error}"))
    }

    fn launch_path(&self, token: &str) -> Result<PathBuf, String> {
        if token.len() != 64
            || !token
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err("Invalid Sync2Steam launch token.".into());
        }
        Ok(self.root.join("launch").join(format!("{token}.json")))
    }
}

impl Workspace {
    fn dispatch_gog(
        &self,
        action: gog_source::Action,
        status: impl Copy + Fn(&'static str),
    ) -> Result<(), String> {
        let stage = match action {
            gog_source::Action::Play(_) => "gog-game-launch-requested",
            gog_source::Action::GalaxyPlay(..) => "gog-galaxy-play-requested",
            gog_source::Action::Install(_) => "gog-install-page-requested",
        };
        status(stage);
        gog_source::open(
            action,
            || {
                self.saved_settings()
                    .ok()
                    .flatten()
                    .is_some_and(|settings| settings.close_galaxy_after_game)
            },
            status,
        )
        .inspect_err(|_| status("gog-handoff-failed"))
    }
}

fn launch_product(source_id: &str) -> Option<StoreProductId> {
    if EpicId::parse(source_id).is_some()
        || GogId::parse(source_id).is_some()
        || source_id
            .strip_prefix("xbox:")
            .is_some_and(sync2steam_stores::xbox::valid_product_id)
    {
        return crate::steam_sync::parse_source_id(source_id).ok();
    }
    None
}

struct PreparedLaunch {
    source: EpicSource,
    handoff: Handoff,
    tracked: Option<InstalledLaunch>,
}

fn resolve_dispatch(game: &EpicId, settings: &Result<Option<Settings>, String>) -> PreparedLaunch {
    // A saved product can still fall back to the launcher if settings are unreadable.
    match settings {
        Ok(Some(settings)) => prepare_launch(
            &EpicSource::for_settings(settings),
            game,
            settings.close_epic_after_game,
        ),
        Ok(None) => prepare_launch(&EpicSource::for_settings(&Settings::default()), game, false),
        Err(_) => prepare_launch(&EpicSource::Unavailable, game, false),
    }
}

fn prepare_launch(source: &EpicSource, game: &EpicId, close_after_game: bool) -> PreparedLaunch {
    let (handoff, installed) = source.launch(game);
    PreparedLaunch {
        source: source.clone(),
        handoff,
        tracked: if close_after_game { installed } else { None },
    }
}

pub(super) fn current_dispatcher() -> Result<PathBuf, String> {
    let dispatcher =
        std::env::current_exe().map_err(|error| format!("Current executable: {error}"))?;
    if !state::absolute_local(&dispatcher) {
        return Err(
            "Install Sync2Steam to a durable local executable path before publishing.".into(),
        );
    }
    Ok(dispatcher)
}

fn quoted(path: &Path) -> Result<String, String> {
    let value = path
        .to_str()
        .filter(|value| !value.contains('"') && !value.chars().any(char::is_control))
        .ok_or("The dispatcher path cannot be represented in Steam's shortcut fields.")?;
    Ok(format!("\"{value}\""))
}

fn open_epic_session(
    handoff: &Handoff,
    source: &EpicSource,
    installed: Option<InstalledLaunch>,
    enabled: impl Fn() -> bool,
    status: impl Fn(&'static str),
) -> Result<(), String> {
    #[cfg(windows)]
    if let (Handoff::Launch(game), Some(installed)) = (handoff, installed.as_ref()) {
        return epic_session::launch(handoff, game, installed, source, enabled, status);
    }
    #[cfg(not(windows))]
    let _ = (installed, enabled, source);
    status(match handoff {
        Handoff::Launch(_) => "handed-off-without-auto-close",
        _ => "installation-or-library-handoff",
    });
    let result = platform::open_epic(handoff);
    status(if result.is_ok() {
        "epic-handoff-accepted"
    } else {
        "epic-handoff-failed"
    });
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use sync2steam_stores::epic;

    #[test]
    fn old_launch_portrait_settings_load_and_drop_the_obsolete_field_on_save() {
        let settings: Settings = serde_json::from_value(serde_json::json!({
            "launch_portrait_target": {"profile": 42, "steam_root": "Fixture"},
            "close_epic_after_game": true,
            "grayscale_uninstalled_steam": true
        }))
        .unwrap();
        assert!(settings.close_epic_after_game && settings.grayscale_uninstalled_steam);
        assert!(
            serde_json::to_value(settings)
                .unwrap()
                .get("launch_portrait_target")
                .is_none()
        );
    }

    #[test]
    fn dispatch_preparation_uses_current_installation_evidence_for_the_saved_product() {
        let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .canonicalize()
            .unwrap();
        let fixture_roots = workspace.join("target/fixture-tmp");
        fs::create_dir_all(&fixture_roots).unwrap();
        let root = tempfile::tempdir_in(fixture_roots).unwrap();
        let workspace = Workspace {
            root: root.path().join("State"),
        };
        let manifests = root.path().join("Synthetic Manifests");
        let installation = root.path().join("Oyun Çalışma");
        fs::create_dir(&manifests).unwrap();
        fs::create_dir(&installation).unwrap();
        let executable = installation.join("game.exe");
        fs::write(&executable, []).unwrap();
        fs::write(
            manifests.join("game.item"),
            serde_json::json!({
                "DisplayName": "Sample Game",
                "AppName": "SampleGame",
                "CatalogNamespace": "example",
                "CatalogItemId": "sample-item",
                "InstallLocation": installation,
                "LaunchExecutable": "game.exe",
                "bIsApplication": true,
                "bIsExecutable": true
            })
            .to_string(),
        )
        .unwrap();
        workspace
            .save_settings(&Settings {
                epic_manifests: manifests.clone(),
                ..Settings::default()
            })
            .unwrap();

        let source_id = "epic:example:sample-item:SampleGame";
        let game = EpicId::parse(source_id).unwrap();
        let token = state::hash(source_id.as_bytes());
        workspace.register_launch(source_id, &token).unwrap();
        let prepared = workspace.resolve_dispatch(&token).unwrap();
        assert!(prepared.1.is_none());
        assert_eq!(
            prepared.0.uri(),
            "com.epicgames.launcher://apps/example%3Asample-item%3ASampleGame?action=launch&silent=true"
        );

        workspace
            .save_settings(&Settings {
                epic_manifests: manifests.clone(),
                close_epic_after_game: true,
                ..Settings::default()
            })
            .unwrap();
        let tracked = workspace.resolve_dispatch(&token).unwrap();
        assert_eq!(tracked.0, prepared.0);
        let tracked = tracked.1.unwrap();
        assert_eq!(tracked.directory, installation.canonicalize().unwrap());
        assert_eq!(tracked.executable, executable.canonicalize().unwrap());
        let pending = manifests.join("Pending");
        fs::create_dir(&pending).unwrap();
        let pending_item = pending.join("game.item");
        let completed_item = manifests.join("game.item");
        let catalog = root.path().join("Catalog");
        fs::create_dir(&catalog).unwrap();
        use base64::{Engine, engine::general_purpose::STANDARD};
        fs::write(catalog.join("catcache.bin"), STANDARD.encode(br#"[{"id":"sample-item","namespace":"example","title":"Sample Game","categories":[{"path":"games"}],"releaseInfo":[{"appId":"SampleGame","platform":["Windows"]}]}]"#)).unwrap();
        fs::copy(&completed_item, &pending_item).unwrap();
        assert!(matches!(
            workspace.resolve_dispatch(&token).unwrap().0,
            Handoff::Launch(_)
        ));
        fs::remove_file(&completed_item).unwrap();
        assert!(!epic::confirmed_uninstalled(&manifests, &game));
        assert_eq!(
            workspace.resolve_dispatch(&token).unwrap().0,
            Handoff::Library
        );
        let scan = epic::discover(&manifests);
        assert_eq!(
            scan.products[0].installation,
            sync2steam_core::InstallationState::Installing
        );
        fs::rename(&pending_item, completed_item).unwrap();
        assert!(!epic::confirmed_uninstalled(&manifests, &game));
        assert!(matches!(
            workspace.resolve_dispatch(&token).unwrap().0,
            Handoff::Launch(_)
        ));
        fs::remove_file(executable).unwrap();
        assert!(workspace.resolve_dispatch(&token).unwrap().1.is_none());
        assert_eq!(
            workspace.resolve_dispatch(&token).unwrap().0,
            Handoff::Library
        );
        fs::remove_dir(installation).unwrap();
        assert!(epic::confirmed_uninstalled(&manifests, &game));
        fs::write(&pending_item, br#"{"CatalogNamespace":"example","CatalogItemId":"sample-item","AppName":"SampleGame"}"#).unwrap();
        assert!(!epic::confirmed_uninstalled(&manifests, &game));
        fs::write(&pending_item, b"{}").unwrap();
        assert!(!epic::confirmed_uninstalled(&manifests, &game));
        fs::remove_file(pending_item).unwrap();
        assert_eq!(
            workspace.resolve_dispatch(&token).unwrap().0.uri(),
            "com.epicgames.launcher://apps/example%3Asample-item%3ASampleGame?action=installer"
        );
        fs::write(manifests.join("unreadable.item"), b"{").unwrap();
        assert!(!epic::confirmed_uninstalled(&manifests, &game));
        assert_eq!(
            workspace.resolve_dispatch(&token).unwrap().0,
            Handoff::Library
        );
        assert_eq!(
            fs::read_dir(workspace.root.join("launch")).unwrap().count(),
            1
        );
    }

    #[test]
    fn migrated_release_uses_the_same_shortcut_token_and_positive_installation_evidence() {
        use std::{
            collections::BTreeSet,
            time::{Duration, Instant},
        };
        use sync2steam_core::InstallationState;

        let root = tempfile::tempdir().unwrap();
        let workspace = Workspace {
            root: root.path().join("State"),
        };
        let legacy = root.path().join("Manifests");
        let preview = root.path().join("Preview");
        let game_dir = root.path().join("Game");
        fs::create_dir(&legacy).unwrap();
        fs::create_dir(&preview).unwrap();
        fs::create_dir_all(game_dir.join(".egstore")).unwrap();
        fs::write(game_dir.join(".egstore/install-1.manifest"), b"fixture").unwrap();
        fs::write(game_dir.join("game.exe"), b"fixture").unwrap();
        fs::write(
            legacy.join("game.item"),
            serde_json::json!({
                "DisplayName": "Sample Game", "AppName": "SampleGame",
                "CatalogNamespace": "ns", "CatalogItemId": "item", "InstallLocation": game_dir,
                "LaunchExecutable": "game.exe", "bIsApplication": true, "bIsExecutable": true,
            })
            .to_string(),
        )
        .unwrap();

        let source_id = "epic:ns:item:SampleGame";
        let token = state::hash(source_id.as_bytes());
        workspace.register_launch(source_id, &token).unwrap();
        let game = workspace.registered_game(&token).unwrap();
        let previous = prepare_launch(&EpicSource::Legacy(legacy), &game, true);
        assert_eq!(previous.handoff, Handoff::Launch(game.clone()));
        assert!(previous.tracked.is_some());

        let mut completed = serde_json::json!({
            "installationId": "install-1", "complete": true, "dir": game_dir,
            "platform": "Windows", "namespace": "ns", "itemId": "item",
            "artifactId": "SampleGame", "launchExecutable": "game.exe",
        });
        let journal = preview.join("installations.jsonl");
        fs::write(
            &journal,
            format!("{{\"version\":1,\"entries\":0}}\n{completed}\n"),
        )
        .unwrap();
        let current = EpicSource::Preview(preview);
        let action = prepare_launch(&current, &workspace.registered_game(&token).unwrap(), true);
        assert_eq!(action.handoff.uri(), previous.handoff.uri());
        assert!(action.tracked.is_some());
        assert_eq!(current.scan().products[0].id.as_str(), source_id);
        let ids = BTreeSet::from([source_id.to_owned()]);
        let observe = || current.observe(&ids, Instant::now() + Duration::from_secs(5))[source_id];
        assert_eq!(observe(), InstallationState::Installed);

        // A later in-progress record wins even if the old game files still exist.
        let old = completed.clone();
        completed["complete"] = false.into();
        fs::write(&journal, format!("{{\"version\":1}}\n{old}\n{completed}\n")).unwrap();
        assert_eq!(observe(), InstallationState::Installing);
        assert_eq!(
            prepare_launch(&current, &game, true).handoff,
            Handoff::Library
        );
        assert_eq!(
            fs::read_dir(workspace.root.join("launch")).unwrap().count(),
            1
        );
    }
}
