use std::{
    ffi::OsString,
    io::{self, Write},
    path::Path,
    process::ExitCode,
};

use sync2steam_core::{Product, ProductEvidence};
use sync2steam_steam::{ArtworkSlot, CollectionNames};

use crate::{
    artwork::{ArtworkCandidate, ArtworkMatch, ArtworkSelection, slot_name},
    steam_sync::{Preview, parse_source_id},
    workspace::Workspace,
};

const USAGE: &str = "Usage: sync2steam [command]
  --version | -V
  configure <epic-manifest-directory> <steam-root>
  library [epic|gog|xbox|game-pass]
  profiles
  background-enable <5m|15m|30m> [--on-battery] [--while-locked] (Windows)
  background-status | background-check | background-off (Windows)
  preview-changes <profile> | apply-changes <profile> [--yes]
  managed <profile>
  preview <profile> <product-id> ...
  apply <profile> <product-id> ...
  preview-status <profile> | apply-status <profile>
  preview-collections <profile> [<downloaded-name> <not-downloaded-name> <epic-name>]
  apply-collections <profile> [<downloaded-name> <not-downloaded-name> <epic-name>] [--yes]
  preview-remove <profile> <product-id> ...
  remove <profile> <product-id> ...
  recover <profile>
  backup <profile> | restore <profile>
  manual-shortcut <product-id>
  launch-action <product-id>
  artwork <product-id>
  artwork-import <product-id> <slot> <file>
  artwork-clear <product-id> <slot>
  artwork-online <on|off>
  artwork-key-status | artwork-key-clear
  artwork-search <title>
  artwork-list <SteamGridDB-game-id> <slot>
  artwork-pin <product-id> <SteamGridDB-game-id> <slot> <image-id>
  artwork-thumbnail <SteamGridDB-game-id> <slot> <image-id>
  help

Product IDs appear in library or managed. Profiles lists Steam profile IDs.
Apply, remove, recover and restore display a plan for interactive confirmation.
Use apply-collections --yes after the profile and optional names to confirm without a prompt.
Artwork slots are portrait, landscape, hero, logo and icon.
Set the optional SteamGridDB API key in desktop Settings.";

pub fn run(arguments: &[OsString]) -> ExitCode {
    let Some((command, args)) = arguments.split_first() else {
        return usage_error();
    };
    let Some(command) = command.to_str() else {
        return usage_error();
    };
    #[cfg(windows)]
    let command = if command == "--background-check" {
        "background-check"
    } else {
        command
    };
    let (args, confirmed) = match args.split_last() {
        Some((flag, positional))
            if matches!(command, "apply-collections" | "apply-changes") && flag == "--yes" =>
        {
            (positional, true)
        }
        _ => (args, false),
    };
    let valid = match command {
        #[cfg(windows)]
        "background-enable" => args.split_first().is_some_and(|(_, flags)| {
            flags.iter().enumerate().all(|(index, flag)| {
                matches!(
                    flag.to_str(),
                    Some("--on-battery" | "--while-locked" | "--visual-cues")
                ) && !flags[..index].contains(flag)
            })
        }),
        #[cfg(windows)]
        "background-status" | "background-check" | "background-off" => args.is_empty(),
        "library" => {
            args.is_empty()
                || matches!(args, [store] if matches!(store.to_str(), Some("epic" | "gog" | "xbox" | "game-pass")))
        }
        "help" | "--help" | "-h" | "--version" | "-V" | "profiles" | "artwork-key-status"
        | "artwork-key-clear" => args.is_empty(),
        "managed" | "preview-changes" | "apply-changes" | "preview-status" | "apply-status"
        | "recover" | "backup" | "restore" | "manual-shortcut" | "launch-action" | "artwork"
        | "artwork-online" | "artwork-search" => args.len() == 1,
        "configure" | "artwork-clear" | "artwork-list" => args.len() == 2,
        "artwork-import" | "artwork-thumbnail" => args.len() == 3,
        "artwork-pin" => args.len() == 4,
        "preview-collections" | "apply-collections" => matches!(args.len(), 1 | 4),
        "preview" | "apply" | "preview-remove" | "remove" => args.len() >= 2,
        _ => false,
    };
    if !valid {
        return usage_error();
    }
    if matches!(command, "help" | "--help" | "-h") {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    if matches!(command, "--version" | "-V") {
        println!("Sync2Steam {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    match execute(command, args, confirmed) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn execute(command: &str, arguments: &[OsString], confirmed: bool) -> Result<(), String> {
    let workspace = Workspace::open()?;
    #[cfg(windows)]
    if matches!(
        command,
        "background-enable" | "background-status" | "background-check" | "background-off"
    ) {
        return background(command, arguments, &workspace);
    }
    if command == "configure" {
        workspace.configure_paths(arguments[0].clone().into(), arguments[1].clone().into())?;
        println!("Saved local Epic and Steam paths.");
        return Ok(());
    }
    let mut settings = workspace.settings()?;
    let argument = |index: usize| {
        arguments[index]
            .to_str()
            .ok_or_else(|| "This argument must be valid Unicode.".to_owned())
    };
    match command {
        "library" => {
            let store = arguments.first().and_then(|arg| arg.to_str());
            if matches!(store, None | Some("epic")) {
                let snapshot = workspace.scan(&settings);
                print_warnings(&snapshot.warnings);
                print_library("Epic", &snapshot.products);
            }
            if matches!(store, None | Some("gog")) {
                let snapshot = crate::gog_source::scan();
                print_warnings(&snapshot.warnings);
                print_library("GOG", &snapshot.products);
            }
            if matches!(store, Some("xbox" | "game-pass")) && !settings.xbox_enabled {
                return Err("Enable Xbox in Settings → Stores first.".into());
            }
            if store == Some("game-pass") && !settings.include_game_pass() {
                return Err(
                    "Enable the Game Pass catalog in Settings → Stores → Xbox first.".into(),
                );
            }
            if settings.xbox_enabled && matches!(store, None | Some("xbox" | "game-pass")) {
                let mut snapshot = workspace.scan_xbox(&settings);
                for warning in snapshot.warnings {
                    eprintln!("{warning}");
                }
                let pass = store == Some("game-pass");
                snapshot
                    .products
                    .retain(|p| snapshot.game_pass.contains(&p.id) == pass);
                print_library(
                    if pass { "Xbox Game Pass" } else { "Xbox" },
                    &snapshot.products,
                );
            }
        }
        "profiles" => {
            for profile in workspace.profiles(&settings)? {
                println!("{profile}");
            }
        }
        "preview-changes" | "apply-changes" => {
            let profile = number(argument(0)?)?;
            let draft = workspace.library_draft(&settings, profile)?;
            let preview = workspace.preview_library_changes(&settings, profile, &draft)?;
            print_preview(&preview);
            if command == "apply-changes" && !preview.files.is_empty() && (confirmed || confirm()?)
            {
                let outcome = workspace.apply(&preview)?;
                println!("Verified {} changed file(s).", outcome.files_changed);
            }
        }
        "managed" => {
            let profile = number(argument(0)?)?;
            for item in workspace.managed(&settings, profile)? {
                println!(
                    "{}\t{}\t{}\t{:?}",
                    item.source_id, item.app_id, item.title, item.status
                );
            }
            if workspace.pending_recovery(&settings, profile)? {
                println!("This profile has an interrupted transaction. Use recover.");
            }
        }
        "preview" | "apply" | "preview-remove" | "remove" => {
            let profile = number(argument(0)?)?;
            let mut upserts = Vec::new();
            let mut removals = Vec::new();
            for index in 1..arguments.len() {
                let id = argument(index)?;
                if matches!(command, "preview-remove" | "remove") {
                    removals.push(id.to_owned());
                } else {
                    upserts.push(parse_source_id(id)?);
                }
            }
            let preview = workspace.preview(&settings, profile, &upserts, &removals)?;
            print_preview(&preview);
            if matches!(command, "apply" | "remove") && confirm()? {
                let outcome = workspace.apply(&preview)?;
                println!("Verified {} changed file(s).", outcome.files_changed);
            }
        }
        "preview-collections" | "apply-collections" => {
            let profile = number(argument(0)?)?;
            let names = if arguments.len() == 4 {
                CollectionNames {
                    downloaded: argument(1)?.into(),
                    not_downloaded: argument(2)?.into(),
                    epic: argument(3)?.into(),
                }
            } else {
                CollectionNames::default()
            };
            if command == "apply-collections" {
                let plan = workspace.review_collection_write(&settings, profile, &names)?;
                println!("Experimental Steam collections write for profile {profile}.");
                println!("Steam installation: {}", plan.steam_root().display());
                if plan.changes().is_empty() {
                    println!("No collection changes to apply.");
                    return Ok(());
                }
                for change in plan.changes() {
                    println!("{}", change.summary());
                }
                print_files(&plan.files());
                if !confirmed {
                    println!(
                        "Exit Steam completely before confirming. Reopen Steam after verification."
                    );
                }
                if confirmed || confirm()? {
                    let outcome = workspace.apply_collection_write(profile, &plan)?;
                    println!("Verified {} changed file(s).", outcome.files_changed);
                }
            } else {
                let changes = workspace.preview_collections(&settings, profile, &names)?;
                println!("Read-only Steam collections preview for profile {profile}.");
                for change in changes {
                    println!("{}", change.summary());
                }
            }
        }
        "preview-status" | "apply-status" => {
            let profile = number(argument(0)?)?;
            let preview = workspace.preview_status(&settings, profile)?;
            print_preview(&preview);
            if command == "apply-status" && !preview.files.is_empty() && confirm()? {
                let outcome = workspace.apply(&preview)?;
                println!("Verified {} changed file(s).", outcome.files_changed);
            }
        }
        "recover" => {
            let profile = number(argument(0)?)?;
            let Some(preview) = workspace.preview_recovery(&settings, profile)? else {
                println!("No interrupted Steam transaction for profile {profile}.");
                return Ok(());
            };
            println!(
                "Recover transaction {} for Steam profile {} at {}",
                preview.backup_id,
                preview.profile,
                preview.steam_root().display()
            );
            print_files(&preview.files);
            if confirm()? {
                let outcome = workspace.recover(&preview)?;
                println!("Verified {} recovered file(s).", outcome.files_changed);
            }
        }
        "backup" | "restore" => {
            let profile = number(argument(0)?)?;
            let Some(preview) = workspace.preview_restore(&settings, profile)? else {
                println!("No committed Sync2Steam backup for profile {profile}.");
                return Ok(());
            };
            println!(
                "Backup {} for Steam profile {} at {}",
                preview.backup_id,
                preview.profile,
                preview.steam_root().display()
            );
            print_files(&preview.files);
            if command == "restore" && confirm()? {
                let outcome = workspace.restore(&preview)?;
                println!("Verified {} restored file(s).", outcome.files_changed);
            }
        }
        "launch-action" => {
            let id = parse_source_id(argument(0)?)?;
            workspace.cli_product(&settings, &id)?;
            println!("{}", workspace.launch_action(&settings, &id)?);
        }
        "manual-shortcut" => {
            let shortcut = workspace.manual_launch(&settings, &parse_source_id(argument(0)?)?)?;
            println!(
                "Name: {}\nTarget: {}\nStart in: {}\nLaunch options: {}\nAction: {}",
                shortcut.title,
                shortcut.target,
                shortcut.start_in,
                shortcut.launch_options,
                shortcut.handoff,
            );
        }
        "artwork" | "artwork-import" | "artwork-clear" => {
            let id = parse_source_id(argument(0)?)?;
            workspace.cli_product(&settings, &id)?;
            match command {
                "artwork" => {
                    for ArtworkSelection {
                        slot,
                        path,
                        game_id,
                        provider_id,
                        automatic,
                        ..
                    } in workspace.artwork_status(&id)?
                    {
                        println!(
                            "{}\t{}\tSteamGridDB {game_id:?}/{provider_id:?}\t{}",
                            slot_name(slot),
                            path.display(),
                            if automatic { "automatic" } else { "manual" }
                        );
                    }
                }
                "artwork-import" => {
                    workspace.import_artwork(&id, slot(argument(1)?)?, Path::new(&arguments[2]))?;
                    println!(
                        "Saved a local artwork choice. Preview the selected shortcut to publish it."
                    );
                }
                _ => {
                    workspace.clear_artwork(&id, slot(argument(1)?)?)?;
                    println!("Cleared the local artwork choice.");
                }
            }
        }
        "artwork-online" => {
            settings.offline_artwork = match argument(0)? {
                "on" => false,
                "off" => true,
                _ => return Err("Choose on or off.".into()),
            };
            workspace.save_settings(&settings)?;
        }
        "artwork-key-status" => {
            println!(
                "SteamGridDB key {}",
                if workspace.key_present()? {
                    "configured"
                } else {
                    "missing"
                }
            );
        }
        "artwork-key-clear" => workspace.set_artwork_key(None)?,
        "artwork-search" => {
            for ArtworkMatch { id, name, year } in
                workspace.search_artwork(&settings, argument(0)?)?
            {
                let year = year.map_or_else(String::new, |year| year.to_string());
                println!("{id}\t{name}\t{year}");
            }
        }
        "artwork-list" | "artwork-thumbnail" | "artwork-pin" => {
            let offset = usize::from(command == "artwork-pin");
            let game_id = number(argument(offset)?)?;
            let candidates =
                workspace.artwork_candidates(&settings, game_id, slot(argument(offset + 1)?)?)?;
            if command == "artwork-list" {
                for ArtworkCandidate {
                    id,
                    game_id,
                    slot,
                    width,
                    height,
                    author,
                    ..
                } in candidates
                {
                    println!(
                        "{id}\t{game_id}\t{}\t{width}×{height}\t{}",
                        slot_name(slot),
                        author.unwrap_or_default()
                    );
                }
            } else {
                let image_id = number(argument(offset + 2)?)?;
                let candidate = candidates
                    .iter()
                    .find(|candidate| candidate.id == image_id)
                    .ok_or("The image no longer appears among the available results.")?;
                if command == "artwork-thumbnail" {
                    println!(
                        "{}",
                        workspace.thumbnail_artwork(&settings, candidate)?.display()
                    );
                } else {
                    let id = parse_source_id(argument(0)?)?;
                    workspace.cli_product(&settings, &id)?;
                    workspace.pin_artwork(&settings, &id, candidate)?;
                    println!(
                        "Saved a SteamGridDB artwork choice. Preview the selected shortcut to publish it."
                    );
                }
            }
        }
        _ => return Err("Unsupported command.".into()),
    }
    Ok(())
}

#[cfg(windows)]
fn background(command: &str, args: &[OsString], workspace: &Workspace) -> Result<(), String> {
    use crate::background_updates::{BackgroundCadence, BackgroundSchedule};

    match command {
        "background-enable" => {
            let cadence = match args[0].to_str() {
                Some("5m") => BackgroundCadence::FiveMinutes,
                Some("15m") => BackgroundCadence::FifteenMinutes,
                Some("30m") => BackgroundCadence::ThirtyMinutes,
                Some("1h") => BackgroundCadence::Hourly,
                Some("4h") => BackgroundCadence::FourHours,
                _ => return Err("Choose 5m, 15m, or 30m for background checks.".into()),
            };
            let settings = workspace.settings()?;
            let profile = settings
                .steam_profile
                .ok_or("Save a Steam profile in Settings first.")?;
            let schedule = BackgroundSchedule {
                cadence,
                on_battery: args[1..].iter().any(|arg| arg == "--on-battery"),
                while_locked: args[1..].iter().any(|arg| arg == "--while-locked"),
            };
            let review = workspace.background_review(&settings, profile, schedule)?;
            println!(
                "Refresh artwork for {} eligible managed games in Steam profile {} ({}).",
                review.eligible_games,
                review.profile,
                review.steam_root.display()
            );
            println!(
                "{}",
                if review.schedule.while_locked {
                    "Checks may run while Windows is locked."
                } else {
                    "Checks wait for an unlocked Windows session."
                }
            );
            println!("Read local Epic, GOG and enabled Xbox installation data.");
            println!(
                "Windows will schedule checks every {} while you are signed in and the PC is awake. {}",
                review.schedule.cadence.label(),
                if review.schedule.on_battery {
                    "Checks may start on battery."
                } else {
                    "Checks start on AC power."
                }
            );
            println!(
                "Allow Sync2Steam to refresh visual cues on existing owned portraits and heroes using artwork saved on this PC."
            );
            println!(
                "Updates can run while Steam is open on this profile or while Steam is closed."
            );
            if confirm()? {
                workspace.enable_background(&review)?;
                println!("Background updates enabled.");
            }
        }
        "background-status" => {
            let status = workspace.background_status()?;
            println!("{} · {:?}", status.task_name, status.state);
            if status.legacy_portrait_only {
                println!(
                    "This schedule covers grayscale portraits. To include all enabled cues, run background-enable <cadence>."
                );
            } else if status.state == crate::background_updates::BackgroundState::NeedsConfirmation
            {
                println!("Confirm the Steam profile using background-enable <cadence>.");
            }
            if let Some(schedule) = status.schedule {
                println!(
                    "Every {} · {} · {}",
                    schedule.cadence.label(),
                    if schedule.on_battery {
                        "AC and battery"
                    } else {
                        "AC starts only"
                    },
                    if schedule.while_locked {
                        "Locked or unlocked"
                    } else {
                        "Unlocked only"
                    }
                );
            }
            if let Some(summary) = status.summary {
                println!(
                    "{:?} · checked at Unix time {}",
                    summary.result, summary.last_checked
                );
                print_background_counts(&summary);
            }
        }
        "background-check" => {
            let summary = workspace.check_background_now()?;
            println!("{}", summary.message());
            print_background_counts(&summary);
        }
        "background-off" => {
            workspace.disable_background()?;
            println!("Background updates turned off.");
        }
        _ => unreachable!("validated background command"),
    }
    Ok(())
}

#[cfg(windows)]
fn print_background_counts(summary: &crate::background_updates::BackgroundSummary) {
    println!(
        "Portraits · {} updated · {} skipped · {} deferred",
        summary.updated_portraits, summary.skipped_portraits, summary.pending_portraits
    );
    println!(
        "Heroes · {} updated · {} skipped · {} deferred",
        summary.updated_heroes, summary.skipped_heroes, summary.pending_heroes
    );
    println!("{} with unknown installation status", summary.unknown);
    if summary.skipped_portraits > 0 || summary.skipped_heroes > 0 {
        println!("Check skipped images in Details → Artwork before choosing a replacement.");
    }
}

fn print_warnings(warnings: &[String]) {
    for warning in warnings {
        eprintln!("{warning}");
    }
}

fn print_preview(preview: &Preview) {
    if preview.batch_count() > 1 {
        println!("{} backed-up batches", preview.batch_count());
    }
    println!(
        "Steam profile {} at {}",
        preview.profile,
        preview.steam_root().display()
    );
    println!(
        "Dispatcher for new shortcuts: {}",
        preview.dispatcher.display()
    );
    print_warnings(&preview.warnings);
    for collection in &preview.collection_changes {
        println!("{}", collection.summary());
    }
    for group in preview.collection_groups() {
        println!(
            "{} · {} manual members kept · {} unresolved · {} old records retired",
            group.name, group.manual_preserved, group.unresolved, group.retired
        );
    }
    for change in &preview.changes {
        println!(
            "{:?}\t{}\t{}\t{}\t{:?}\t{} artwork change(s)\t{}",
            change.kind,
            change.app_id,
            change.source_id,
            change.title,
            change.status,
            change.artwork_changes,
            change.dispatcher.display()
        );
    }
    print_files(&preview.files);
}

fn print_files(files: &[String]) {
    if files.is_empty() {
        println!("No file changes.");
    }
    for file in files {
        println!("  {file}");
    }
}

fn confirm() -> Result<bool, String> {
    use io::IsTerminal;
    if !io::stdin().is_terminal() {
        return Err(
            "Confirmation requires an interactive terminal. No Steam files changed.".into(),
        );
    }
    print!("Type YES to confirm: ");
    io::stdout()
        .flush()
        .map_err(|error| format!("Display confirmation: {error}"))?;
    let mut reply = String::new();
    io::stdin()
        .read_line(&mut reply)
        .map_err(|error| format!("Read confirmation: {error}"))?;
    let confirmed = reply.trim() == "YES";
    if !confirmed {
        println!("Canceled.");
    }
    Ok(confirmed)
}

fn print_library(store: &str, products: &[Product]) {
    for product in products {
        let evidence = match (store, product.evidence) {
            ("Epic", ProductEvidence::LocalManifest) => "local Epic manifest",
            ("Epic", ProductEvidence::LauncherCache) => "Epic catalog cache",
            (_, ProductEvidence::GamePassCatalog) => "Game Pass catalog",
            (_, ProductEvidence::XboxHistory) => "Xbox history (access unverified)",
            ("Xbox" | "Xbox Game Pass", ProductEvidence::LocalManifest) => {
                "local Xbox installation"
            }
            ("Xbox" | "Xbox Game Pass", ProductEvidence::LauncherCache) => "cached Xbox library",
            (_, ProductEvidence::LocalManifest) => "local GOG manifest",
            (_, ProductEvidence::LauncherCache) => "cached GOG library",
        };
        println!(
            "{}\t{}\t{}\t{evidence}",
            product.id,
            crate::title::presentation(&product.id, &product.title),
            product.installation
        );
    }
    println!("{} {store} products", products.len());
}

fn number(value: &str) -> Result<u32, String> {
    value
        .parse::<u32>()
        .ok()
        .filter(|id| *id > 0)
        .ok_or_else(|| "Choose a positive numeric ID.".into())
}

fn slot(name: &str) -> Result<ArtworkSlot, String> {
    match name {
        "portrait" => Ok(ArtworkSlot::Portrait),
        "landscape" => Ok(ArtworkSlot::Landscape),
        "hero" => Ok(ArtworkSlot::Hero),
        "logo" => Ok(ArtworkSlot::Logo),
        "icon" => Ok(ArtworkSlot::Icon),
        _ => Err("Unknown artwork slot.".into()),
    }
}

fn usage_error() -> ExitCode {
    eprintln!("{USAGE}");
    ExitCode::from(2)
}
