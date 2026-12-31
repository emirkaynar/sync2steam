//! Bounded local history shared by the desktop and headless entry points.
use std::{
    fmt::{self, Display, Formatter},
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
};

use chrono::Utc;

use crate::{state, workspace::Workspace};

const LOG_LIMIT: u64 = 1024 * 1024;

// Only allowlisted event labels and numeric fields belong here. Raw errors, paths,
// product identifiers and user-provided text can contain private data.
pub(crate) enum Event {
    #[cfg(all(windows, feature = "desktop"))]
    AppOpened,
    #[cfg(all(windows, feature = "desktop"))]
    AppClosed {
        opened: bool,
    },
    Outcome {
        operation: &'static str,
        elapsed_ms: u128,
        failure: Option<&'static str>,
    },
    #[cfg(all(windows, feature = "desktop"))]
    ShortcutBatch {
        index: usize,
        total: usize,
        additions: usize,
        removals: usize,
        xbox: usize,
        gog: usize,
        epic: usize,
    },
    #[cfg(all(windows, feature = "desktop"))]
    ArtworkPublication {
        elapsed_ms: u128,
        updated: usize,
        pending_icons: usize,
        unresolved: usize,
        changed: bool,
        cached: usize,
        current: usize,
        kept: usize,
        unavailable: usize,
        deferred: usize,
        failed: usize,
    },
    #[cfg(all(windows, feature = "desktop"))]
    IoFailure {
        stage: &'static str,
        kind: io::ErrorKind,
        code: Option<i32>,
        reason: &'static str,
    },
    LibraryScan {
        source: &'static str,
        games: usize,
        installed: usize,
        not_installed: usize,
        installing: usize,
        unknown: usize,
        warnings: usize,
        issues: Vec<&'static str>,
    },
    LaunchStage {
        stage: &'static str,
    },
    EpicHandoff {
        source: &'static str,
        action: &'static str,
    },
    #[cfg(windows)]
    BackgroundCheck {
        source: Option<&'static str>,
        result: &'static str,
        detail: Option<String>,
        pending: usize,
        unknown: usize,
        skipped_portraits: usize,
        updated_portraits: usize,
    },
}

impl Display for Event {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            #[cfg(all(windows, feature = "desktop"))]
            Self::AppOpened => write!(f, "App | Opening Sync2Steam {}", env!("CARGO_PKG_VERSION")),
            #[cfg(all(windows, feature = "desktop"))]
            Self::AppClosed { opened: true } => f.write_str("App | Closed"),
            #[cfg(all(windows, feature = "desktop"))]
            Self::AppClosed { opened: false } => f.write_str("App | Could not open the window"),
            Self::Outcome {
                operation,
                elapsed_ms,
                failure,
            } => {
                write!(f, "{operation} | ")?;
                match failure {
                    Some(reason) => write!(f, "Failed | {reason}")?,
                    None => f.write_str("Completed")?,
                }
                write!(f, " | {elapsed_ms} ms")
            }
            #[cfg(all(windows, feature = "desktop"))]
            Self::ShortcutBatch {
                index,
                total,
                additions,
                removals,
                xbox,
                gog,
                epic,
            } => write!(
                f,
                "Apply batch {index}/{total} | add={additions} remove={removals} GOG={gog} Epic={epic} Xbox={xbox}"
            ),
            #[cfg(all(windows, feature = "desktop"))]
            Self::ArtworkPublication {
                elapsed_ms,
                updated,
                pending_icons,
                unresolved,
                changed,
                cached,
                current,
                kept,
                unavailable,
                deferred,
                failed,
            } => {
                let status = if *changed || *cached > 0 {
                    "Needs review"
                } else if *unresolved > 0 || *pending_icons > 0 {
                    "Partial"
                } else {
                    "Completed"
                };
                write!(
                    f,
                    "Publish artwork | {status} | updated={updated} pending_icons={pending_icons} unresolved={unresolved} cached={cached}"
                )?;
                write!(
                    f,
                    " current={current} kept={kept} unavailable={unavailable} deferred={deferred} failed={failed}"
                )?;
                if *changed {
                    f.write_str(" | Reviewed Steam artwork changed")?;
                }
                if *cached > 0 {
                    f.write_str(" | Cached artwork needs confirmation")?;
                }
                write!(f, " | {elapsed_ms} ms")
            }
            #[cfg(all(windows, feature = "desktop"))]
            Self::IoFailure {
                stage,
                kind,
                code,
                reason,
            } => {
                write!(f, "{stage} | Failed | {reason} | kind={kind:?}")?;
                if let Some(code) = code {
                    write!(f, " os_error={code}")?;
                }
                Ok(())
            }
            Self::LibraryScan {
                source,
                games,
                installed,
                not_installed,
                installing,
                unknown,
                warnings,
                issues,
            } => {
                write!(
                    f,
                    "Library scan | {source}: {games} games, {installed} installed"
                )?;
                if *not_installed > 0 {
                    write!(f, ", {not_installed} not installed")?;
                }
                if *installing > 0 {
                    write!(f, ", {installing} installing")?;
                }
                if *unknown > 0 {
                    write!(f, ", {unknown} with unknown status")?;
                }
                if *warnings > 0 {
                    write!(f, "; {warnings} warnings: {}", issues.join(", "))?;
                }
                Ok(())
            }
            Self::LaunchStage { stage } => {
                f.write_str("Launch | ")?;
                f.write_str(match *stage {
                    "dispatcher-started" => "Steam shortcut opened",
                    "launch-resolution-failed" => "Could not resolve the shortcut",
                    "epic-handoff-accepted" => "Windows accepted the Epic handoff",
                    "epic-handoff-failed" => "Windows could not open Epic",
                    "installer-handoff-failed-falling-back-to-library" => {
                        "Opening the Epic library instead"
                    }
                    "looking-for-game" => "Waiting for the game to start",
                    "waiting-for-game-exit" => "Game process detected",
                    "game-process-exited" => "Game process exited",
                    "checking-cloud-sync" => "Checking Epic cloud sync",
                    "gog-game-launch-requested" => "GOG: Starting the standalone game",
                    "gog-galaxy-play-requested" => "GOG: Requesting game launch through Galaxy",
                    "gog-galaxy-play-accepted" => "GOG: Windows accepted the Galaxy handoff",
                    "gog-install-page-requested" => "GOG: Opening the game's page in Galaxy",
                    "gog-install-page-opened" => "GOG: Windows accepted the install-page handoff",
                    "gog-handoff-failed" => "GOG: Could not complete the launch handoff",
                    "gog-game-tracking-unavailable" => "GOG: Windows process tracking is unavailable",
                    "gog-game-process-ambiguous" => "GOG: More than one new process matched the game",
                    "gog-game-process-not-found" => "GOG: The game process did not appear before the timeout",
                    "gog-game-wait-failed" => "GOG: Windows could not track when the game exited",
                    "gog-session-ended" => "GOG: Game session ended",
                    "gog-cleanup-left-existing-client-open" => "GOG: Galaxy was already open and was left running",
                    "gog-cleanup-checking-cloud-sync" => "GOG: Checking Galaxy cloud sync",
                    "gog-cleanup-client-closed" => "GOG: Galaxy closed",
                    "gog-cleanup-sync-timed-out" => "GOG: Galaxy stayed open because cloud sync did not report completion",
                    "gog-cleanup-queue-busy-or-unverified" => "GOG: Galaxy stayed open because the job queue was busy or could not be verified",
                    "gog-cleanup-game-or-updater-running" => "GOG: Galaxy stayed open because another game or update may be active",
                    "gog-cleanup-unsupported-client-version" => "GOG: Galaxy stayed open because this client version has no verified shutdown rules",
                    "linked-copy-selected-gog" => "Selected the linked GOG copy",
                    "linked-copy-selected-epic" => "Selected the linked Epic copy",
                    "linked-launch-cancelled" => "Cancelled the one-time copy switch",
                    "epic-exited" => "Epic launcher exited",
                    "epic-exited-from-tray" => "Epic launcher exited from the tray",
                    "epic-has-a-visible-owned-window" => "Epic was left open because it has a visible dialog or owned window",
                    "epic-has-an-unrecognized-visible-window" => "Epic was left open because it has an unfamiliar visible window",
                    "epic-has-multiple-visible-windows" => "Epic was left open because it has multiple visible windows",
                    "epic-window-class-unavailable" => "Epic was left open because a launcher window could not be identified",
                    "epic-window-enumeration-failed" => "Epic was left open because Windows could not enumerate its windows",
                    "game-exited-epic-already-running" => "Epic was already open and was left running",
                    "cloud-sync-failed-or-unclear" => "Epic was left open because cloud sync or other launcher activity could not be verified",
                    "epic-cloud-retry-queue-unverified" => "Epic was left open because its cloud retry queue could not be confirmed empty",
                    stage => return f.write_str(&stage.replace('-', " ")),
                })
            }
            Self::EpicHandoff { source, action } => write!(f, "Launch | {source}: {action}"),
            #[cfg(windows)]
            Self::BackgroundCheck {
                source,
                result,
                detail,
                pending,
                unknown,
                skipped_portraits,
                updated_portraits,
            } => {
                f.write_str("Background check | ")?;
                if let Some(source) = source {
                    write!(f, "{source}: ")?;
                }
                f.write_str(result)?;
                if let Some(detail) = detail {
                    write!(f, " ({detail})")?;
                }
                if *pending > 0 {
                    write!(f, "; {pending} pending")?;
                }
                if *unknown > 0 {
                    write!(f, "; {unknown} with unknown status")?;
                }
                if *skipped_portraits > 0 {
                    write!(f, "; {skipped_portraits} covers skipped")?;
                }
                if *updated_portraits > 0 {
                    write!(f, "; {updated_portraits} covers updated")?;
                }
                Ok(())
            }
        }
    }
}

pub(crate) const UNKNOWN: &str = "Unclassified error (details withheld)";

#[cfg(all(windows, feature = "desktop"))]
pub(crate) fn artwork_conflict_reason(kind: sync2steam_steam::ArtworkConflictKind) -> &'static str {
    match kind {
        sync2steam_steam::ArtworkConflictKind::ForeignGrid => {
            "Existing Steam artwork would be overwritten"
        }
        sync2steam_steam::ArtworkConflictKind::RetainedColorPortrait => {
            "Retained color portrait could not be verified"
        }
    }
}

// Return constants only. Even an apparently familiar error can have a path,
// title, credential or another log line appended to it.
pub(crate) fn failure_reason(message: &str) -> &'static str {
    let message = message
        .strip_prefix("Could not save Steam changes: ")
        .unwrap_or(message);
    match message {
        "Installation status changed. Try Apply again." => "Epic installation evidence changed",
        "Cover installation evidence changed. Refresh and try Apply again." => {
            "Cover installation evidence changed"
        }
        "The selected GOG games changed. Try Apply again." => "GOG product changed or missing",
        "Steam settings changed. Try Apply again." => "Settings or linked copies changed",
        "An artwork choice changed. Try Apply again." => "Artwork selection changed",
        "An icon choice changed. Try Apply again." => "Pending icon changed",
        "Steam or the selected games changed. Apply again to continue." => "Reviewed batch changed",
        "Steam collections changed. Apply again to continue."
        | "Steam collections changed during the transaction" => "Steam collections changed",
        "This Steam library changed. Refresh and select the games again." => {
            "Steam library changed"
        }
        "Steam, ownership, or artwork changed after review; preview again"
        | "reviewed inputs changed while acquiring the write lock"
        | "transaction input changed since preview" => "Reviewed Steam files changed",
        "shortcuts changed during the transaction" | "shortcuts changed since preview" => {
            "Shortcuts file changed"
        }
        "artwork changed after review" => "Steam artwork changed",
        "A display title changed. Try Apply again." => "Display title changed",
        "Artwork requires another batch."
        | "reviewed artwork batch exceeds its size limit"
        | "too many shortcuts in one reviewed batch" => "Reviewed batch exceeds its capacity",
        "Select games to add or remove." => "No valid shortcut selection",
        "another transaction needs recovery"
        | "Open Settings → Advanced to recover the previous change." => {
            "Previous transaction needs recovery"
        }
        "The Steam plan has an invalid launch binding." => "Invalid shortcut launch binding",
        "The launch token is already registered for another product." => {
            "Launch registration conflict"
        }
        "Steam executable is unavailable" => "Steam executable unavailable",
        "Steam did not close. Close any running game, exit Steam, and try again." => {
            "Steam did not close"
        }
        "Steam opened before the changes could be saved. Apply again." => {
            "Steam reopened before write"
        }
        "Selected GOG game is unavailable. Refresh the library." => "Selected GOG game unavailable",
        "Steam closed, restarted or switched profiles. Check the selected profile and apply again." => {
            "Steam session changed"
        }
        "Steam opened while preparing changes. Apply again." => "Steam opened during preparation",
        "Your Steam shortcuts changed. Refresh the Library and select the affected games again." => {
            "Shortcut selection changed"
        }
        "Recover the interrupted Steam update in Backups, then try again." => {
            "Previous transaction needs recovery"
        }
        "Switch to the selected Steam profile or exit Steam, then try again." => {
            "Active Steam profile could not be verified"
        }
        "A background update is entering or finishing a Steam transaction. Try again shortly." => {
            "Background transaction in progress"
        }
        "The Steam destination changed. Select the games again." => "Steam destination changed",
        "Steam or its settings changed while preparing Apply." => {
            "Steam settings changed during preparation"
        }
        "Two selected games would use the same Steam shortcut. Change the selection and try again." => {
            "Shortcut identity collision"
        }
        _ => UNKNOWN,
    }
}

impl Workspace {
    #[cfg(all(windows, feature = "desktop"))]
    pub(crate) fn diagnostics_directory(&self) -> Result<PathBuf, String> {
        let directory = log_directory(&self.root);
        state::safe_path(&directory).map_err(|_| "The logs folder is unavailable.")?;
        if !directory.is_dir() {
            return Err("The logs folder is unavailable.".into());
        }
        Ok(directory)
    }

    #[cfg(all(windows, feature = "desktop"))]
    pub(crate) fn log_io_failure(&self, stage: &'static str, error: &io::Error) {
        let reason = error
            .get_ref()
            .and_then(|source| source.downcast_ref::<sync2steam_steam::ArtworkConflict>())
            .map_or_else(
                || failure_reason(&error.to_string()),
                |conflict| artwork_conflict_reason(conflict.kind),
            );
        self.log(Event::IoFailure {
            stage,
            kind: error.kind(),
            code: error.raw_os_error(),
            reason,
        });
    }

    pub(crate) fn log(&self, event: Event) {
        let date = Utc::now().format("%Y-%m-%d %H:%M:%S UTC");
        let line = format!("{date} | {event}\n");
        // Logging must never slow a launch by waiting for another writer or fail the action.
        let _ = append(&self.root, line.as_bytes(), LOG_LIMIT);
    }

    pub(crate) fn log_operation<T>(
        &self,
        name: &'static str,
        action: impl FnOnce() -> Result<T, String>,
    ) -> Result<T, String> {
        let started = std::time::Instant::now();
        let result = action();
        self.log(Event::Outcome {
            operation: name,
            elapsed_ms: started.elapsed().as_millis(),
            failure: result.as_ref().err().map(|error| failure_reason(error)),
        });
        result
    }
}

fn log_directory(root: &Path) -> PathBuf {
    root.join("logs")
}

fn append(root: &Path, line: &[u8], limit: u64) -> io::Result<()> {
    let directory = log_directory(root);
    let lock_path = directory.join("write.lock");
    state::safe_path(&lock_path)?;
    fs::create_dir_all(&directory)?;
    let lock = open_regular(&lock_path, false)?;
    lock.try_lock()?;

    let path = directory.join("sync2steam.log");
    let mut log = open_regular(&path, true)?;
    if log.metadata()?.len().saturating_add(line.len() as u64) > limit {
        drop(log);
        let previous = directory.join("sync2steam.previous.log");
        state::safe_path(&previous)?;
        fs::rename(&path, previous)?;
        log = open_regular(&path, true)?;
    }
    log.write_all(line)
}

fn open_regular(path: &Path, append: bool) -> io::Result<File> {
    state::safe_path(path)?;
    let mut options = OpenOptions::new();
    options.create(true);
    if append {
        options.append(true);
    } else {
        options.write(true);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    if !file.metadata()?.is_file() || !single_link(&file)? {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Unsafe diagnostic file",
        ));
    }
    Ok(file)
}

#[cfg(windows)]
fn single_link(file: &File) -> io::Result<bool> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT, GetFileInformationByHandle,
    };
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the open file and output structure stay live for this synchronous call.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(info.nNumberOfLinks == 1 && info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT == 0)
}

#[cfg(unix)]
fn single_link(file: &File) -> io::Result<bool> {
    use std::os::unix::fs::MetadataExt;
    Ok(file.metadata()?.nlink() == 1)
}

#[cfg(not(any(windows, unix)))]
fn single_link(_: &File) -> io::Result<bool> {
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(all(windows, feature = "desktop"))]
    #[test]
    fn diagnostics_directory_matches_the_active_log_location() {
        let root = tempfile::tempdir().unwrap();
        let workspace = Workspace {
            root: root.path().to_owned(),
        };

        assert!(workspace.diagnostics_directory().is_err());
        append(root.path(), b"synthetic log entry\n", LOG_LIMIT).unwrap();
        let directory = workspace.diagnostics_directory().unwrap();
        assert_eq!(
            fs::read(directory.join("sync2steam.log")).unwrap(),
            b"synthetic log entry\n"
        );
    }

    #[test]
    fn operation_diagnostics_explain_known_failures_and_never_echo_input() {
        let root = tempfile::tempdir().unwrap();
        let workspace = Workspace {
            root: root.path().to_owned(),
        };
        for message in [
            "Could not save Steam changes: The selected GOG games changed. Try Apply again.",
            "C:/private/game?token=secret\nforged",
        ] {
            let result: Result<(), String> =
                workspace.log_operation("Apply Steam changes", || Err(message.into()));
            assert_eq!(result.unwrap_err(), message);
        }
        let log = fs::read_to_string(root.path().join("logs/sync2steam.log")).unwrap();
        assert_eq!(log.lines().count(), 2);
        assert!(log.contains("Failed | GOG product changed or missing"));
        assert!(log.contains("details withheld"));
        assert!(!log.contains("private") && !log.contains("secret"));
    }

    #[test]
    fn rotation_preserves_only_the_active_and_previous_history() {
        let root = tempfile::tempdir().unwrap();
        for line in [b"first\n".as_slice(), b"second\n", b"third\n"] {
            append(root.path(), line, 8).unwrap();
        }
        let logs = root.path().join("logs");
        assert_eq!(fs::read(logs.join("sync2steam.log")).unwrap(), b"third\n");
        assert_eq!(
            fs::read(logs.join("sync2steam.previous.log")).unwrap(),
            b"second\n"
        );
    }

    #[test]
    fn a_concurrent_writer_does_not_block_an_operation() {
        let root = tempfile::tempdir().unwrap();
        append(root.path(), b"first\n", 64).unwrap();
        let lock = open_regular(&root.path().join("logs/write.lock"), false).unwrap();
        lock.try_lock().unwrap();
        let workspace = Workspace {
            root: root.path().to_owned(),
        };
        let action = workspace.log_operation("test", || Ok(42));
        assert_eq!(action, Ok(42));
        assert_eq!(
            fs::read(root.path().join("logs/sync2steam.log")).unwrap(),
            b"first\n"
        );
    }

    #[cfg(any(windows, unix))]
    #[test]
    fn refuses_to_append_to_a_hard_link() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("other-file");
        fs::write(&source, b"keep").unwrap();
        fs::create_dir(root.path().join("logs")).unwrap();
        fs::hard_link(&source, root.path().join("logs/sync2steam.log")).unwrap();
        assert!(append(root.path(), b"new\n", 64).is_err());
        assert_eq!(fs::read(source).unwrap(), b"keep");
    }

    #[cfg(all(windows, feature = "desktop"))]
    #[test]
    fn artwork_publication_reports_review_partial_and_completed_outcomes() {
        let event = |pending_icons, unresolved, changed, cached| {
            Event::ArtworkPublication {
                elapsed_ms: 10,
                updated: 3,
                pending_icons,
                unresolved,
                changed,
                cached,
                current: 5,
                kept: 2,
                unavailable: 1,
                deferred: 8,
                failed: 0,
            }
            .to_string()
        };
        let review = event(2, 1, true, 4);
        assert!(review.contains("Needs review | updated=3 pending_icons=2 unresolved=1 cached=4"));
        assert!(review.contains("Reviewed Steam artwork changed"));
        assert!(review.contains("Cached artwork needs confirmation"));
        assert!(review.contains("current=5 kept=2 unavailable=1 deferred=8 failed=0"));
        assert!(event(0, 1, false, 0).contains("Partial"));
        assert!(event(1, 0, false, 0).contains("Partial"));
        assert!(event(0, 0, false, 0).contains("Completed"));
    }
}
