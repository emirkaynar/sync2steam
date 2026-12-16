//! Bounded local history shared by the desktop and headless entry points.
use std::{
    fmt::{self, Display, Formatter},
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::Path,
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
        succeeded: bool,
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
                succeeded,
            } => {
                let result = if *succeeded { "Completed" } else { "Failed" };
                write!(f, "{operation} | {result}")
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

impl Workspace {
    pub(crate) fn log(&self, event: Event) {
        let date = Utc::now().format("%Y-%m-%d %H:%M:%S UTC");
        let line = format!("{date} | {event}\n");
        // Logging must never slow a launch by waiting for another writer or fail the action.
        let _ = append(&self.root, line.as_bytes(), LOG_LIMIT);
    }

    pub(crate) fn log_operation<T, E>(
        &self,
        name: &'static str,
        action: impl FnOnce() -> Result<T, E>,
    ) -> Result<T, E> {
        let result = action();
        self.log(Event::Outcome {
            operation: name,
            succeeded: result.is_ok(),
        });
        result
    }
}

fn append(root: &Path, line: &[u8], limit: u64) -> io::Result<()> {
    let directory = root.join("logs");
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
        let action = workspace.log_operation("test", || Ok::<_, ()>(42));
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
}
