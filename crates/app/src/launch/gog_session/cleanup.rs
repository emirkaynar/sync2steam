use std::{
    collections::HashSet,
    os::windows::{
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::CommandExt,
    },
    path::Path,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use sync2steam_stores::gog::{self, GogId, LocalLaunch};
use windows_sys::{
    Win32::{
        Foundation::{ERROR_ALREADY_EXISTS, GetLastError, WAIT_OBJECT_0, WAIT_TIMEOUT},
        System::Threading::{CREATE_NO_WINDOW, CreateEventW, SetEvent, WaitForSingleObject},
    },
    core::w,
};

use super::{
    cloud::Evidence,
    log::Log,
    windows_process::{self, Entry, Process},
};

const SYNC_LIMIT: Duration = Duration::from_secs(45);
const SAMPLE: Duration = Duration::from_millis(500);
const SETTLE: Duration = Duration::from_secs(2);

pub(crate) fn claim() -> Option<OwnedHandle> {
    // SAFETY: the name has static storage and the valid handle is owned here.
    let raw = unsafe {
        CreateEventW(
            std::ptr::null(),
            1,
            0,
            w!("Local\\Sync2Steam-GalaxyExitWatcher"),
        )
    };
    let already_claimed = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    if raw.is_null() {
        return None;
    }
    let event = unsafe { OwnedHandle::from_raw_handle(raw) };
    if already_claimed {
        // Other shortcut sessions, including install-page handoffs, invalidate
        // the earliest session before they activate Galaxy.
        unsafe { SetEvent(event.as_raw_handle()) };
        None
    } else {
        Some(event)
    }
}

fn no_other_shortcut(claim: &OwnedHandle) -> bool {
    // SAFETY: the session retains the event for the entire check.
    unsafe { WaitForSingleObject(claim.as_raw_handle(), 0) == WAIT_TIMEOUT }
}

pub(super) struct Prepared<'a> {
    client: &'a Path,
    root: &'a Path,
    id: GogId,
    game: &'a LocalLaunch,
    log: Log,
}

impl<'a> Prepared<'a> {
    pub(super) fn new(
        client: &'a Path,
        root: Option<&'a Path>,
        id: GogId,
        game: &'a LocalLaunch,
        before: &[Entry],
        claim: Option<&OwnedHandle>,
    ) -> Result<Self, &'static str> {
        if before.iter().any(is_galaxy) {
            return Err("gog-cleanup-left-existing-client-open");
        }
        if claim.is_none_or(|claim| !no_other_shortcut(claim)) {
            return Err("gog-cleanup-overlapping-shortcuts");
        }
        if !gog::supported_galaxy_shutdown(client) {
            return Err("gog-cleanup-unsupported-client-version");
        }
        let root = root.ok_or("gog-cleanup-missing-local-data")?;
        let log = Log::capture(root).map_err(|_| "gog-cleanup-log-unavailable")?;
        Ok(Self {
            client,
            root,
            id,
            game,
            log,
        })
    }

    pub(super) fn bind(
        self,
        entries: &[Entry],
        launched_at: u64,
        game: &Process,
    ) -> Result<Session<'a>, &'static str> {
        let launcher = sole_galaxy(entries)
            .and_then(|entry| Process::open(entry.id))
            .filter(|launcher| owns_client(launcher, self.client))
            .filter(|launcher| {
                launcher
                    .creation_time()
                    .zip(game.creation_time())
                    .is_some_and(|(launcher_time, game_time)| {
                        (launched_at..=game_time).contains(&launcher_time)
                    })
            })
            .ok_or("gog-cleanup-client-ownership-unverified")?;
        Ok(Session {
            prepared: self,
            launcher,
            launched_at,
            game_process: game.id(),
        })
    }
}

pub(super) struct Session<'a> {
    prepared: Prepared<'a>,
    launcher: Process,
    launched_at: u64,
    game_process: u32,
}

impl Session<'_> {
    pub(super) fn run(
        &mut self,
        claim: &OwnedHandle,
        enabled: impl Fn() -> bool,
        status: impl Fn(&'static str),
    ) -> &'static str {
        status("gog-cleanup-checking-cloud-sync");
        let deadline = Instant::now() + SYNC_LIMIT;
        let mut complete_since = None::<Instant>;
        while Instant::now() < deadline {
            if !enabled() {
                return "gog-cleanup-disabled";
            }
            if !self.launcher.running() {
                return "gog-cleanup-client-exited";
            }
            if !no_other_shortcut(claim) {
                return "gog-cleanup-overlapping-shortcuts";
            }
            match self.cloud() {
                Ok(Evidence::Complete) => {
                    if complete_since.get_or_insert_with(Instant::now).elapsed() >= SETTLE {
                        return self.try_shutdown(claim, enabled);
                    }
                }
                Ok(Evidence::Waiting) => complete_since = None,
                Ok(Evidence::Unsafe) => return "gog-cleanup-unconfirmed-cloud-or-client-activity",
                Err(_) => return "gog-cleanup-log-unavailable",
            }
            thread::sleep(SAMPLE);
        }
        "gog-cleanup-sync-timed-out"
    }

    fn cloud(&mut self) -> std::io::Result<Evidence> {
        self.prepared.log.read(
            self.launched_at,
            self.prepared.id.numeric_id(),
            self.game_process,
        )
    }

    fn try_shutdown(&mut self, claim: &OwnedHandle, enabled: impl Fn() -> bool) -> &'static str {
        if !gog::galaxy_jobs_idle(self.prepared.root) {
            return "gog-cleanup-queue-busy-or-unverified";
        }
        let Some(installations) = gog::galaxy_installed_launches(self.prepared.root) else {
            return "gog-cleanup-installations-unverified";
        };
        if !installations
            .iter()
            .any(|(id, launch)| *id == self.prepared.id && launch == self.prepared.game)
        {
            return "gog-cleanup-installations-unverified";
        }
        let installations = GameImages::new(&installations);
        let Some(entries) = windows_process::snapshot() else {
            return "gog-cleanup-processes-unverified";
        };
        if galaxy_busy(&entries, &installations) {
            return "gog-cleanup-game-or-updater-running";
        }
        if sole_galaxy(&entries).map(|entry| entry.id) != Some(self.launcher.id())
            || !owns_client(&self.launcher, self.prepared.client)
            || gog::galaxy_client().as_deref() != Some(self.prepared.client)
            || !gog::supported_galaxy_shutdown(self.prepared.client)
            || !gog::galaxy_jobs_idle(self.prepared.root)
            || self.cloud().ok() != Some(Evidence::Complete)
            || !enabled()
            || !no_other_shortcut(claim)
            || !self.launcher.running()
        {
            return "gog-cleanup-activity-changed";
        }
        if Command::new(self.prepared.client)
            .arg("/command=shutdown")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .is_err()
        {
            return "gog-cleanup-shutdown-request-failed";
        }
        // SAFETY: verify the original retained client handle, never the short
        // command process, and never force termination.
        if unsafe { WaitForSingleObject(self.launcher.raw(), 5_000) } == WAIT_OBJECT_0 {
            "gog-cleanup-client-closed"
        } else {
            "gog-cleanup-client-still-open"
        }
    }
}

fn is_galaxy(entry: &Entry) -> bool {
    entry.name.eq_ignore_ascii_case("GalaxyClient.exe")
}

fn sole_galaxy(entries: &[Entry]) -> Option<&Entry> {
    let mut galaxy = entries.iter().filter(|entry| is_galaxy(entry));
    galaxy.next().filter(|_| galaxy.next().is_none())
}

fn owns_client(process: &Process, client: &Path) -> bool {
    process.running()
        && process
            .image_path()
            .and_then(|path| path.canonicalize().ok())
            .is_some_and(|path| path.as_os_str().eq_ignore_ascii_case(client))
}

struct GameImages {
    directories: HashSet<std::ffi::OsString>,
    process_names: HashSet<std::ffi::OsString>,
}

impl GameImages {
    fn new(installations: &[(GogId, LocalLaunch)]) -> Self {
        Self {
            directories: installations
                .iter()
                .map(|(_, launch)| launch.directory.as_os_str().to_ascii_lowercase())
                .collect(),
            process_names: installations
                .iter()
                .filter_map(|(_, launch)| launch.executable.file_name())
                .map(std::ffi::OsStr::to_ascii_lowercase)
                .collect(),
        }
    }

    fn covers(&self, path: &Path) -> bool {
        path.ancestors().skip(1).any(|parent| {
            self.directories
                .contains(&parent.as_os_str().to_ascii_lowercase())
        })
    }
}

fn galaxy_busy(entries: &[Entry], installations: &GameImages) -> bool {
    entries.iter().any(|entry| {
        if ["GalaxyUpdater.exe", "GalaxyInstaller.exe"]
            .iter()
            .any(|name| entry.name.eq_ignore_ascii_case(name))
        {
            return true;
        }
        let known_game = installations
            .process_names
            .contains(&entry.name.to_ascii_lowercase());
        let Some(process) = Process::open(entry.id) else {
            return known_game;
        };
        if !process.running() {
            return false;
        }
        match process
            .image_path()
            .and_then(|path| path.canonicalize().ok())
        {
            Some(path) => installations.covers(&path),
            None => known_game,
        }
    })
}

#[cfg(test)]
#[test]
fn rejects_ambiguous_clients_and_detects_nested_game_executables() {
    let entry = |id, name: &str| Entry {
        id,
        name: name.into(),
        parent: 0,
    };
    assert!(sole_galaxy(&[]).is_none());
    assert!(sole_galaxy(&[entry(3, "GalaxyClient.exe"), entry(4, "galaxyclient.exe")]).is_none());
    assert_eq!(
        sole_galaxy(&[
            entry(3, "GalaxyClient.exe"),
            entry(4, "GalaxyClientService.exe")
        ])
        .unwrap()
        .id,
        3
    );
    let installed = [(
        GogId::parse("gog:11").unwrap(),
        LocalLaunch {
            directory: Path::new(r"C:\Games\A Game").into(),
            executable: Path::new(r"C:\Games\A Game\game.exe").into(),
            working_dir: Path::new(r"C:\Games\A Game").into(),
            arguments: String::new(),
        },
    )];
    let images = GameImages::new(&installed);
    assert!(images.covers(Path::new(r"c:\games\a game\bin\alternate.exe")));
    assert!(!images.covers(Path::new(r"C:\Games\A Game 2\game.exe")));
    assert!(galaxy_busy(&[entry(u32::MAX, "GAME.EXE")], &images));
    assert!(galaxy_busy(
        &[entry(u32::MAX, "GalaxyUpdater.exe")],
        &images
    ));
    assert!(!galaxy_busy(&[entry(u32::MAX, "unrelated.exe")], &images));
}
