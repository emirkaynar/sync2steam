//! Keep the Steam dispatcher tied to the game, independently of Galaxy's lifetime.
mod cleanup;
mod cloud;
mod log;

use std::{
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

use sync2steam_stores::gog::{self, GogId, LocalLaunch};
use windows_sys::Win32::{
    Foundation::WAIT_OBJECT_0,
    System::Threading::{INFINITE, WaitForSingleObject},
};

use super::windows_process::{self, Entry, Process};
pub(crate) use cleanup::claim;

pub(crate) fn play(
    id: GogId,
    game: &LocalLaunch,
    galaxy_root: Option<&Path>,
    close_galaxy: impl Fn() -> bool,
    status: impl Fn(&'static str),
) -> Result<(), String> {
    let client = gog::galaxy_client()
        .ok_or("GOG Galaxy is unavailable. Install or repair it, then retry the shortcut.")?;
    let claim = claim();
    let baseline = windows_process::snapshot();
    let mut cleanup = if close_galaxy() {
        baseline.as_ref().and_then(|entries| {
            cleanup::Prepared::new(&client, galaxy_root, id, game, entries, claim.as_ref())
                .inspect_err(|reason| status(reason))
                .ok()
        })
    } else {
        None
    };
    let previous = baseline.map(|entries| {
        entries
            .into_iter()
            .filter(|entry| same_name(entry, &game.executable))
            .map(|entry| entry.id)
            .collect::<Vec<_>>()
    });
    let before = windows_process::now();
    crate::platform::play_with_galaxy(&client, id, &game.directory)?;
    status("gog-galaxy-play-accepted");
    let Some(previous) = previous else {
        status("gog-game-tracking-unavailable");
        return Ok(());
    };
    status("looking-for-game");
    let deadline = Instant::now() + Duration::from_secs(60);
    let (process, cleanup) = loop {
        let Some(entries) = windows_process::snapshot() else {
            status("gog-game-tracking-unavailable");
            return Ok(());
        };
        match find_game(&entries, &game.executable, &previous, before) {
            Ok(Some(process)) => {
                let session = cleanup.take().and_then(|prepared| {
                    prepared
                        .bind(&entries, before, &process)
                        .inspect_err(|reason| status(reason))
                        .ok()
                });
                break (process, session);
            }
            Err(()) => {
                status("gog-game-process-ambiguous");
                return Ok(());
            }
            Ok(None) if Instant::now() >= deadline => {
                status("gog-game-process-not-found");
                return Ok(());
            }
            Ok(None) => thread::sleep(Duration::from_millis(250)),
        }
    };
    drop(previous);
    status("waiting-for-game-exit");
    // SAFETY: the verified game handle is retained for the entire blocking wait.
    // There are no timers, log scans, or process snapshots while the game runs.
    if unsafe { WaitForSingleObject(process.raw(), INFINITE) } == WAIT_OBJECT_0 {
        status("game-process-exited");
        if let Some((mut cleanup, claim)) = cleanup.zip(claim) {
            status(cleanup.run(&claim, close_galaxy, &status));
        } else {
            status("gog-session-ended");
        }
    } else {
        status("gog-game-wait-failed");
    }
    Ok(())
}

fn same_name(entry: &Entry, executable: &Path) -> bool {
    executable
        .file_name()
        .is_some_and(|name| entry.name.eq_ignore_ascii_case(name))
}

fn find_game(
    entries: &[Entry],
    executable: &Path,
    previous: &[u32],
    before: u64,
) -> Result<Option<Process>, ()> {
    let mut found = None;
    for entry in entries
        .iter()
        .filter(|entry| same_name(entry, executable) && !previous.contains(&entry.id))
    {
        let Some(process) = Process::open(entry.id) else {
            continue;
        };
        if process.started_after(before)
            && process.running()
            && process
                .image_path()
                .and_then(|path: PathBuf| path.canonicalize().ok())
                .is_some_and(|path| path.as_os_str().eq_ignore_ascii_case(executable))
            && found.replace(process).is_some()
        {
            return Err(());
        }
    }
    Ok(found)
}

#[cfg(test)]
#[test]
fn tracks_only_a_new_process_for_the_exact_executable() {
    let executable = std::env::current_exe().unwrap().canonicalize().unwrap();
    let pid = std::process::id();
    let entries = [Entry {
        id: pid,
        parent: 0,
        name: executable.file_name().unwrap().into(),
    }];
    assert_eq!(
        find_game(&entries, &executable, &[], 0)
            .unwrap()
            .unwrap()
            .id(),
        pid
    );
    assert!(
        find_game(&entries, &executable, &[pid], 0)
            .unwrap()
            .is_none()
    );
    assert!(
        find_game(&entries, &executable, &[], u64::MAX)
            .unwrap()
            .is_none()
    );
    let other = executable
        .parent()
        .unwrap()
        .join("other")
        .join(&entries[0].name);
    assert!(find_game(&entries, &other, &[], 0).unwrap().is_none());
}
