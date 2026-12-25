//! A Steam-started, headless watcher for one eligible Epic session.
mod cloud;
mod preview_cloud;
mod process;

use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

use sync2steam_stores::epic::{EpicId, Handoff, InstalledLaunch};
use windows_sys::{
    Win32::{
        Foundation::{
            ERROR_ALREADY_EXISTS, FILETIME, GetLastError, SYSTEMTIME, WAIT_OBJECT_0, WAIT_TIMEOUT,
        },
        Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle},
        System::{
            Threading::{CreateEventW, INFINITE, SetEvent, WaitForSingleObject},
            Time::FileTimeToSystemTime,
        },
    },
    core::w,
};

use self::process::GameScan;
use super::windows_process::{self, Process, ticks};
use crate::{epic_source::EpicSource, platform, state};

const START_LIMIT: Duration = Duration::from_secs(60);
const GAME_HANDOFF: Duration = Duration::from_secs(3);
const GAME_EXIT_QUIET: Duration = Duration::from_secs(5);
const SYNC_LIMIT: Duration = Duration::from_secs(60);
const SAMPLE: Duration = Duration::from_millis(250);
const QUIET: Duration = Duration::from_secs(2);
const MAX_LOG_TAIL: u64 = 1024 * 1024;

pub(super) fn launch(
    handoff: &Handoff,
    game: &EpicId,
    installed: &InstalledLaunch,
    source: &EpicSource,
    enabled: impl Fn() -> bool,
    status: impl Fn(&'static str),
) -> Result<(), String> {
    let handoff_only = |reason| {
        status(reason);
        let result = crate::platform::open_epic(handoff);
        status(if result.is_ok() {
            "epic-handoff-accepted"
        } else {
            "epic-handoff-failed"
        });
        result
    };
    let conflict = claim();
    let Some(baseline) = windows_process::snapshot() else {
        return handoff_only("windows-process-list-unavailable");
    };
    let epic_already_running = baseline.iter().any(process::is_epic);
    let may_close = conflict.is_some() && !epic_already_running;
    let previous: Vec<_> = baseline.into_iter().map(|entry| entry.id).collect();
    let expected_launcher = may_close
        .then(|| match source {
            EpicSource::Legacy(_) => platform::registered_legacy_epic_launcher(),
            EpicSource::Preview(_) => platform::preview_epic_launcher(),
            EpicSource::Unavailable => None,
        })
        .flatten();
    status("activating-epic");
    let before = windows_process::now();
    crate::platform::open_epic(handoff).inspect_err(|_| status("epic-handoff-failed"))?;
    status("epic-handoff-accepted");

    status("looking-for-game");
    let started = Instant::now();
    let found = wait_for_game(START_LIMIT, || {
        let entries = windows_process::snapshot().ok_or("windows-process-list-unavailable")?;
        process::scan_game(
            &entries,
            installed,
            before,
            &previous,
            started.elapsed() >= GAME_HANDOFF,
        )
        .map(GameScan::candidate)
    });
    let mut running = match found {
        Ok(Some(game)) => game,
        Ok(None) => {
            status("manifest-game-process-not-found");
            return Ok(());
        }
        Err(reason) => {
            status(reason);
            return Ok(());
        }
    };
    let first_pid = running.id();
    let first_game_started = running.creation_time();
    let cleanup_deadline = loop {
        status("waiting-for-game-exit");
        // SAFETY: the retained game handle stays live. Gameplay uses only this
        // blocking wait, with no timers, log reads, or periodic process scans.
        if unsafe { WaitForSingleObject(running.raw(), INFINITE) } != WAIT_OBJECT_0 {
            status("game-wait-failed");
            return Ok(());
        }
        status("game-process-exited");
        status("waiting-for-game-directory");
        let deadline = Instant::now() + GAME_EXIT_QUIET + SYNC_LIMIT;
        match wait_for_game_directory(deadline, || {
            let entries = windows_process::snapshot().ok_or("windows-process-list-unavailable")?;
            process::scan_game(&entries, installed, before, &previous, true)
        }) {
            Ok(Some(next)) => running = next,
            Ok(None) => break deadline,
            Err(reason) => {
                status(reason);
                return Ok(());
            }
        }
    };
    drop(previous);
    if epic_already_running {
        status("game-exited-epic-already-running");
        return Ok(());
    }
    let Some(conflict) = conflict.filter(quiet) else {
        status("game-exited-overlapping-launch");
        return Ok(());
    };
    let Some((expected_launcher, game_started)) = expected_launcher.zip(first_game_started) else {
        status("game-exited-epic-session-unverified");
        return Ok(());
    };
    let launcher = windows_process::snapshot().and_then(|entries| {
        process::cold_launcher(&entries, &expected_launcher, before, game_started)
    });
    let Some(launcher) = launcher else {
        status("game-exited-epic-session-unverified");
        return Ok(());
    };
    let (log_path, preview_session) = match source {
        EpicSource::Legacy(_) => (
            std::env::var_os("LOCALAPPDATA").map(|root| {
                PathBuf::from(root).join("EpicGamesLauncher/Saved/Logs/EpicGamesLauncher.log")
            }),
            None,
        ),
        EpicSource::Preview(root) => (
            launcher
                .creation_time()
                .and_then(|started| preview_cloud::log_path(root, started, game_started)),
            running.exit_time(),
        ),
        EpicSource::Unavailable => (None, None),
    };
    let Some(mut log) = log_path.and_then(|path| LaunchLog::for_path(path, before)) else {
        status("epic-log-path-unavailable");
        return Ok(());
    };
    let preview = matches!(source, EpicSource::Preview(_));
    let release = game.release_key();
    let preview_session = preview_session
        .and_then(|exited| preview_cloud::Session::new(&release, first_pid, before, exited));
    if preview && preview_session.is_none() {
        status("game-exit-time-unavailable");
        return Ok(());
    }
    let inspect = |tail: &LogTail<'_>| match &preview_session {
        Some(session) => session.inspect(tail.content),
        None => cloud::inspect_launch(
            tail.content,
            tail.launched_at,
            &release,
            running.id(),
            &installed.directory,
        ),
    };
    let idle =
        || process::idle(&installed.directory, launcher.id(), running.id(), preview) == Some(true);
    let retry_queue_idle = || match (source, &preview_session) {
        (EpicSource::Preview(root), Some(session)) => session.retry_queue_idle(root),
        _ => false,
    };
    status("checking-cloud-sync");
    if let Err(reason) = safe_after_exit(
        &mut log,
        inspect,
        idle,
        preview.then_some(&retry_queue_idle),
        &launcher,
        &conflict,
        cleanup_deadline,
    ) {
        status(reason);
        return Ok(());
    }
    let log_ready = |log: &mut LaunchLog| {
        if preview {
            matches!(log.read(), Ok(Some(tail)) if tail.full_line && inspect(&tail).ready(retry_queue_idle))
        } else {
            log.is_quiet()
        }
    };
    let result = if !enabled() {
        "auto-close-disabled-before-shutdown"
    } else if !quiet(&conflict) || !log_ready(&mut log) || !idle() {
        "launcher-activity-changed-before-shutdown"
    } else {
        launcher.close(preview, || {
            enabled() && idle() && quiet(&conflict) && log_ready(&mut log)
        })
    };
    status(result);
    Ok(())
}

fn claim() -> Option<OwnedHandle> {
    // SAFETY: the name is static, and the returned handle is owned by this call.
    let raw = unsafe {
        CreateEventW(
            std::ptr::null(),
            1,
            0,
            w!("Local\\Sync2Steam-EpicExitWatcher"),
        )
    };
    // Read last error before performing another Windows operation.
    let already_claimed = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    if raw.is_null() {
        return None;
    }
    let event = unsafe { OwnedHandle::from_raw_handle(raw) };
    if already_claimed {
        // Disqualify cleanup in the first dispatch before opening another game.
        unsafe { SetEvent(event.as_raw_handle()) };
        return None;
    }
    Some(event)
}

fn quiet(handle: &OwnedHandle) -> bool {
    // SAFETY: borrowed handle is valid for a nonblocking query.
    unsafe { WaitForSingleObject(handle.as_raw_handle(), 0) == WAIT_TIMEOUT }
}

fn wait_for_game(
    limit: Duration,
    mut sample: impl FnMut() -> Result<Option<Process>, &'static str>,
) -> Result<Option<Process>, &'static str> {
    let deadline = Instant::now() + limit;
    while Instant::now() < deadline {
        if let Some(process) = sample()? {
            return Ok(Some(process));
        }
        thread::sleep(SAMPLE.min(deadline.saturating_duration_since(Instant::now())));
    }
    Ok(None)
}

fn wait_for_game_directory(
    deadline: Instant,
    mut sample: impl FnMut() -> Result<GameScan, &'static str>,
) -> Result<Option<Process>, &'static str> {
    let mut clear_since = None::<Instant>;
    while Instant::now() < deadline {
        match sample()? {
            GameScan::Game(game) => return Ok(Some(game)),
            GameScan::Busy => clear_since = None,
            GameScan::Clear => {
                if clear_since.get_or_insert_with(Instant::now).elapsed() >= GAME_EXIT_QUIET {
                    return Ok(None);
                }
            }
        }
        thread::sleep(SAMPLE);
    }
    Err("game-directory-still-active")
}

fn safe_after_exit(
    log: &mut LaunchLog,
    inspect: impl Fn(&LogTail<'_>) -> cloud::Evidence,
    idle: impl Fn() -> bool,
    preview_retry_queue_idle: Option<&impl Fn() -> bool>,
    launcher: &Process,
    conflict: &OwnedHandle,
    deadline: Instant,
) -> Result<(), &'static str> {
    let mut complete_since = None;
    let mut evidence = cloud::Evidence::Waiting;
    while Instant::now() < deadline && quiet(conflict) && launcher.running() {
        let Some(tail) = log.read()? else {
            complete_since = None;
            thread::sleep(SAMPLE);
            continue;
        };
        if tail.changed {
            evidence = inspect(&tail);
        }
        match evidence {
            cloud::Evidence::Unsafe => return Err("cloud-sync-failed-or-unclear"),
            _ if !tail.full_line
                || !evidence.ready(|| preview_retry_queue_idle.is_some_and(|idle| idle())) =>
            {
                complete_since = None;
            }
            _ => {
                if (preview_retry_queue_idle.is_none() && tail.changed) || complete_since.is_none()
                {
                    complete_since = Some(Instant::now());
                }
                if complete_since.is_some_and(|start| start.elapsed() >= QUIET) {
                    return (idle() && quiet(conflict) && launcher.running())
                        .then_some(())
                        .ok_or("epic-no-longer-eligible-to-close");
                }
            }
        }
        thread::sleep(SAMPLE);
    }
    if !quiet(conflict) || !launcher.running() {
        Err("cloud-sync-check-interrupted")
    } else if log.identity.is_none() {
        Err("epic-log-unavailable-after-exit")
    } else if evidence == cloud::Evidence::CompleteAfterRetry
        && !preview_retry_queue_idle.is_some_and(|idle| idle())
    {
        Err("epic-cloud-retry-queue-unverified")
    } else {
        Err("cloud-sync-verification-timed-out")
    }
}

type FileIdentity = (u32, u64, u64);

struct LaunchLog {
    path: PathBuf,
    launched_at: String,
    identity: Option<FileIdentity>,
    offset: u64,
    bytes: Vec<u8>,
}

struct LogTail<'a> {
    content: &'a str,
    launched_at: &'a str,
    changed: bool,
    full_line: bool,
}

impl LaunchLog {
    fn for_path(path: PathBuf, before: u64) -> Option<Self> {
        let launched_at = format_log_time(before)?;
        state::safe_path(&path).ok()?;
        Some(Self {
            path,
            launched_at,
            identity: None,
            offset: 0,
            bytes: Vec::new(),
        })
    }

    fn is_quiet(&mut self) -> bool {
        matches!(self.read(), Ok(Some(tail)) if !tail.changed && tail.full_line)
    }

    fn read(&mut self) -> Result<Option<LogTail<'_>>, &'static str> {
        let Some(mut file) = open_log(&self.path) else {
            return Ok(None);
        };
        let (Some(identity), Ok(metadata)) = (file_identity(&file), file.metadata()) else {
            return Ok(None);
        };
        if self.identity.is_some_and(|previous| previous != identity) {
            return Err("epic-log-changed-or-unreadable");
        }
        let Some(added) = metadata.len().checked_sub(self.offset) else {
            return Err("epic-log-changed-or-unreadable");
        };
        if metadata.len() > MAX_LOG_TAIL {
            return Err("epic-log-exceeds-limit");
        }
        if added != 0 {
            if file.seek(SeekFrom::Start(self.offset)).is_err() {
                return Ok(None);
            }
            let mut tail = (&mut file).take(added);
            let old_len = self.bytes.len();
            if tail.read_to_end(&mut self.bytes).ok() != Some(added as usize) {
                self.bytes.truncate(old_len);
                return Ok(None);
            }
            self.offset += added;
        }
        self.identity = Some(identity);
        // Keep incomplete lines for the next read, including split UTF-8.
        let end = self
            .bytes
            .iter()
            .rposition(|&byte| byte == b'\n')
            .map_or(0, |pos| pos + 1);
        Ok(Some(LogTail {
            content: std::str::from_utf8(&self.bytes[..end])
                .map_err(|_| "epic-log-changed-or-unreadable")?,
            launched_at: &self.launched_at,
            changed: added != 0,
            full_line: end == self.bytes.len(),
        }))
    }
}

fn format_log_time(time: u64) -> Option<String> {
    let source = FILETIME {
        dwLowDateTime: time as u32,
        dwHighDateTime: (time >> 32) as u32,
    };
    let mut utc = SYSTEMTIME::default();
    // SAFETY: both timestamp structures remain live for the conversion.
    if unsafe { FileTimeToSystemTime(&source, &mut utc) } == 0 {
        return None;
    }
    Some(format!(
        "{:04}.{:02}.{:02}-{:02}.{:02}.{:02}:{:03}",
        utc.wYear, utc.wMonth, utc.wDay, utc.wHour, utc.wMinute, utc.wSecond, utc.wMilliseconds
    ))
}

fn open_log(path: &Path) -> Option<File> {
    state::safe_path(path).ok()?;
    let file = File::open(path).ok()?;
    file.metadata().ok()?.is_file().then_some(file)
}

fn file_identity(file: &File) -> Option<FileIdentity> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: an open file handle and writable output structure are live.
    (unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } != 0).then_some((
        info.dwVolumeSerialNumber,
        (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
        ticks(info.ftCreationTime),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        io::Write,
        os::windows::{fs::OpenOptionsExt, process::CommandExt},
        process::{Child, Command, Stdio},
    };
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

    struct FixtureProcess(Child);

    impl FixtureProcess {
        fn spawn(executable: &Path) -> Self {
            Self(
                Command::new(executable)
                    .args(["/D", "/Q", "/C", "set /P fixture="])
                    .creation_flags(CREATE_NO_WINDOW)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .unwrap(),
            )
        }
    }

    impl Drop for FixtureProcess {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn fixture_executable(directory: &Path, name: &str) -> PathBuf {
        let source =
            PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32/cmd.exe");
        let destination = directory.join(name);
        fs::copy(source, &destination).unwrap();
        destination
    }

    #[test]
    fn a_nonzero_exit_enters_the_directory_quiet_period() {
        let directory = tempfile::tempdir().unwrap();
        let executable = fixture_executable(directory.path(), "ExitFixture.exe");
        let mut child = Command::new(executable)
            .args(["/D", "/Q", "/C", "exit 17"])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .unwrap();
        let game = Process::open(child.id()).unwrap();
        assert_eq!(child.wait().unwrap().code(), Some(17));
        // SAFETY: the fixture owns the game handle and has waited for exit.
        assert_eq!(unsafe { WaitForSingleObject(game.raw(), 0) }, WAIT_OBJECT_0);
        let mut scans = 0;
        let started = Instant::now();
        let found = wait_for_game_directory(started + Duration::from_secs(20), || {
            scans += 1;
            Ok(if scans == 2 {
                GameScan::Busy
            } else {
                GameScan::Clear
            })
        })
        .unwrap();
        assert!(found.is_none());
        assert!(started.elapsed() >= GAME_EXIT_QUIET + SAMPLE);
    }

    #[test]
    fn tray_fallback_ends_only_its_target_and_requires_final_approval() {
        let directory = tempfile::tempdir().unwrap();
        let executable = fixture_executable(directory.path(), "TrayFixture.exe");
        let target = FixtureProcess::spawn(&executable);
        let unrelated = FixtureProcess::spawn(&executable);
        let process = Process::open(target.0.id()).unwrap();
        let spare = Process::open(unrelated.0.id()).unwrap();
        // Window enumeration depends on an interactive Windows desktop.
        // Provide the tray-only observation while keeping real fixture processes.
        let tray_only = || Ok(None);
        assert_eq!(
            process.close_with_window_probe(
                || Err("epic-window-enumeration-failed"),
                || {
                    panic!("An enumeration failure cannot authorize the tray fallback");
                }
            ),
            "epic-window-enumeration-failed"
        );
        assert_eq!(
            process.close_with_window_probe(tray_only, || false),
            "launcher-activity-changed-before-shutdown"
        );
        let mut observations = [Ok(None), Err("epic-has-a-visible-owned-window")].into_iter();
        assert_eq!(
            process.close_with_window_probe(|| observations.next().unwrap(), || true),
            "epic-has-a-visible-owned-window"
        );
        assert!(process.running());
        assert_eq!(
            process.close_with_window_probe(tray_only, || true),
            "epic-exited-from-tray"
        );
        assert!(!process.running());
        assert!(spare.running());
    }

    #[test]
    fn cold_launch_resolves_a_surviving_launcher_without_ancestry() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().canonicalize().unwrap();
        let expected = fixture_executable(&path, "EpicGamesLauncher.exe");
        let before = windows_process::now();
        let mut original = FixtureProcess::spawn(&expected);
        let survivor = FixtureProcess::spawn(&expected);
        drop(original.0.stdin.take());
        original.0.wait().unwrap();
        let survivor_started = Process::open(survivor.0.id())
            .unwrap()
            .creation_time()
            .unwrap();
        let entries: Vec<_> = windows_process::snapshot()
            .unwrap()
            .into_iter()
            .filter(|entry| entry.id == survivor.0.id())
            .collect();
        let found = process::cold_launcher(&entries, &expected, before, survivor_started).unwrap();
        assert_eq!(found.id(), survivor.0.id());
        assert!(
            process::cold_launcher(&entries, &expected, survivor_started + 1, u64::MAX).is_none()
        );
        assert!(
            process::cold_launcher(&entries, &expected, before, survivor_started - 1).is_none()
        );
        assert!(
            process::cold_launcher(
                &entries,
                &expected.with_file_name("Other.exe"),
                before,
                u64::MAX
            )
            .is_none()
        );

        let other = FixtureProcess::spawn(&expected);
        let entries: Vec<_> = windows_process::snapshot()
            .unwrap()
            .into_iter()
            .filter(|entry| [survivor.0.id(), other.0.id()].contains(&entry.id))
            .collect();
        assert!(process::cold_launcher(&entries, &expected, before, u64::MAX).is_none());
    }

    #[test]
    fn game_discovery_continues_after_epic_ownership_is_lost() {
        let directory = tempfile::tempdir().unwrap();
        let directory_path = directory.path().canonicalize().unwrap();
        let installed = InstalledLaunch {
            executable: fixture_executable(&directory_path, "Game.exe"),
            directory: directory_path.clone(),
        };
        let launcher_path = fixture_executable(&directory_path, "EpicGamesLauncher.exe");
        let baseline: Vec<_> = windows_process::snapshot()
            .unwrap()
            .into_iter()
            .map(|entry| entry.id)
            .collect();
        let before = windows_process::now();
        let mut bootstrap = FixtureProcess::spawn(&launcher_path);
        drop(bootstrap.0.stdin.take());
        bootstrap.0.wait().unwrap();
        let mut game = None;
        let mut scans = 0;
        let found = wait_for_game(Duration::from_secs(5), || {
            scans += 1;
            if scans == 3 {
                game = Some(FixtureProcess::spawn(&installed.executable));
            }
            let entries = windows_process::snapshot().unwrap();
            process::scan_game(&entries, &installed, before, &baseline, false)
                .map(GameScan::candidate)
        })
        .unwrap()
        .unwrap();
        assert_eq!(found.id(), game.as_ref().unwrap().0.id());
        assert!(scans >= 3);
    }

    #[test]
    fn folder_fallback_requires_one_candidate_and_prefers_exact_manifest_path() {
        let directory = tempfile::tempdir().unwrap();
        let directory_path = directory.path().canonicalize().unwrap();
        let installed = InstalledLaunch {
            executable: fixture_executable(&directory_path, "Game.exe"),
            directory: directory_path.clone(),
        };
        let shipping = fixture_executable(&directory_path, "GameShipping.exe");
        let auxiliary = fixture_executable(&directory_path, "crs-handler.exe");
        let ambiguous = fixture_executable(&directory_path, "Other.exe");
        let previous: Vec<_> = windows_process::snapshot()
            .unwrap()
            .into_iter()
            .map(|entry| entry.id)
            .collect();
        let before = windows_process::now();
        let _reporter = FixtureProcess::spawn(&auxiliary);
        assert!(matches!(
            process::scan_game(
                &windows_process::snapshot().unwrap(),
                &installed,
                before,
                &previous,
                true
            ),
            Ok(GameScan::Busy)
        ));
        let actual = FixtureProcess::spawn(&shipping);
        let find = |allow_directory| {
            process::scan_game(
                &windows_process::snapshot().unwrap(),
                &installed,
                before,
                &previous,
                allow_directory,
            )
            .unwrap()
            .candidate()
            .map(|process| process.id())
        };
        assert_eq!(find(false), None);
        assert_eq!(find(true), Some(actual.0.id()));
        let _ambiguous = FixtureProcess::spawn(&ambiguous);
        assert_eq!(find(true), None);
        let exact = FixtureProcess::spawn(&installed.executable);
        assert_eq!(find(true), Some(exact.0.id()));
    }

    #[test]
    fn launch_cutoff_uses_epics_utc_log_format() {
        let filetime = (11_644_473_600 + 1_795_470_661) * 10_000_000;
        assert_eq!(
            format_log_time(filetime).as_deref(),
            Some("2026.11.23-21.51.01:000")
        );
    }

    #[test]
    fn cleanup_reads_late_logs_and_completes_partial_lines_without_a_startup_checkpoint() {
        let fixture = tempfile::tempdir().unwrap();
        let path = fixture
            .path()
            .canonicalize()
            .unwrap()
            .join("epic-fixture.log");
        let mut log = LaunchLog {
            path: path.clone(),
            launched_at: "2026.11.23-21.49.42:000".into(),
            identity: None,
            offset: 0,
            bytes: Vec::new(),
        };
        assert!(log.read().unwrap().is_none());
        assert!(log.identity.is_none());
        fs::write(&path, b"startup\n").unwrap();
        let mut writer = fs::OpenOptions::new().append(true).open(&path).unwrap();

        writer.write_all(b"game end\npartial").unwrap();
        let tail = log.read().unwrap().unwrap();
        assert_eq!(tail.content, "startup\ngame end\n");
        assert!(!tail.full_line);

        writer.write_all(b" line\n").unwrap();
        let tail = log.read().unwrap().unwrap();
        assert_eq!(tail.content, "startup\ngame end\npartial line\n");
        assert!(tail.full_line);

        drop(writer);
        let exclusive = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&path)
            .unwrap();
        assert!(log.read().unwrap().is_none());
        assert!(log.identity.is_some());
        drop(exclusive);
        assert!(log.is_quiet());
        fs::write(&path, b"replacement\n").unwrap();
        assert!(log.read().is_err());
    }
}
