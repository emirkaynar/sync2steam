use std::{
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    path::{Path, PathBuf},
};

use super::super::windows_process::{Entry, Process, snapshot};
use sync2steam_stores::epic::InstalledLaunch;
use windows_sys::Win32::{
    Foundation::{HWND, WAIT_OBJECT_0},
    System::{
        StationsAndDesktops::{
            CloseDesktop, DESKTOP_ENUMERATE, DESKTOP_READOBJECTS, EnumDesktopWindows,
            OpenInputDesktop,
        },
        Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject},
    },
    UI::WindowsAndMessaging::{
        EnumWindows, GW_OWNER, GetClassNameW, GetWindow, GetWindowThreadProcessId, IsWindowVisible,
        PostMessageW, WM_CLOSE,
    },
};

const EPIC_EXE: &str = "EpicGamesLauncher.exe";
const EOS_RENDERER: &str = "EOSOverlayRenderer-Win64-Shipping.exe";

#[derive(Default)]
struct VisibleWindows(Option<HWND>);

impl VisibleWindows {
    fn consider(
        &mut self,
        window: HWND,
        owned: bool,
        preview_class: Option<&[u16]>,
    ) -> Result<(), &'static str> {
        // Preview registers these as control windows even when its main window stays hidden.
        if preview_class.is_some_and(|class| {
            [
                "tray_icon_app",
                "com.epicgames.eglv2-sic",
                "Tao Thread Event Target",
            ]
            .iter()
            .any(|helper| class.iter().copied().eq(helper.encode_utf16()))
        }) {
            return Ok(());
        }
        if owned {
            return Err("epic-has-a-visible-owned-window");
        }
        if preview_class
            .is_some_and(|class| !class.iter().copied().eq("Tauri Window".encode_utf16()))
        {
            return Err("epic-has-an-unrecognized-visible-window");
        }
        if self.0.is_some() {
            return Err("epic-has-multiple-visible-windows");
        }
        self.0 = Some(window);
        Ok(())
    }
}

pub(super) fn is_epic(entry: &Entry) -> bool {
    entry.name.eq_ignore_ascii_case(EPIC_EXE)
}

fn same_launcher_install(first: &Path, second: &Path) -> bool {
    if first.as_os_str().eq_ignore_ascii_case(second) {
        return true;
    }
    let architecture_parent = |image: &Path| {
        image
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|name| {
                name.eq_ignore_ascii_case("Win32") || name.eq_ignore_ascii_case("Win64")
            })
    };
    architecture_parent(first)
        && architecture_parent(second)
        && first
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case(EPIC_EXE))
        && second
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case(EPIC_EXE))
        && first
            .parent()
            .and_then(Path::parent)
            .zip(second.parent().and_then(Path::parent))
            .is_some_and(|(first, second)| {
                first
                    .file_name()
                    .is_some_and(|name| name.eq_ignore_ascii_case("Binaries"))
                    && first.as_os_str().eq_ignore_ascii_case(second)
            })
}

fn launcher_image(path: PathBuf) -> Option<PathBuf> {
    if !super::state::absolute_local(&path) {
        return None;
    }
    let path = path.canonicalize().ok()?;
    (super::state::absolute_local(&path)
        && path
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case(EPIC_EXE)))
    .then_some(path)
}

pub(super) fn cold_launcher(
    entries: &[Entry],
    expected: &Path,
    launched_at: u64,
    game_started_at: u64,
) -> Option<Process> {
    let mut launchers = entries.iter().filter(|entry| is_epic(entry));
    let entry = launchers.next()?;
    if launchers.next().is_some() {
        return None;
    }
    let process = Process::open(entry.id)?;
    let started = process.creation_time()?;
    if !(launched_at..=game_started_at).contains(&started) {
        return None;
    }
    let image = launcher_image(process.image_path()?)?;
    (same_launcher_install(expected, &image) && process.running()).then_some(process)
}

pub(super) enum GameScan {
    Game(Process),
    Busy,
    Clear,
}

impl GameScan {
    pub(super) fn candidate(self) -> Option<Process> {
        match self {
            Self::Game(process) => Some(process),
            _ => None,
        }
    }
}

pub(super) fn scan_game(
    entries: &[Entry],
    installed: &InstalledLaunch,
    before: u64,
    previous: &[u32],
    allow_directory: bool,
) -> Result<GameScan, &'static str> {
    let filename = installed
        .executable
        .file_name()
        .ok_or("manifest-executable-unavailable")?;
    let mut exact = None;
    let mut from_directory = None;
    let mut ambiguous_directory = false;
    let mut folder_busy = false;
    for entry in entries {
        let same_name = entry.name.eq_ignore_ascii_case(filename);
        if previous.contains(&entry.id) || (!same_name && !allow_directory) {
            continue;
        }
        let Some(process) = Process::open(entry.id).filter(|process| process.started_after(before))
        else {
            continue;
        };
        let Some(image) = process
            .image_path()
            .filter(|path| super::state::absolute_local(path))
            .and_then(|path| path.canonicalize().ok())
        else {
            continue;
        };
        if !process.running() {
            continue;
        }
        if image
            .as_os_str()
            .eq_ignore_ascii_case(&installed.executable)
        {
            if exact.replace(process).is_some() {
                return Err("multiple-matching-game-processes");
            }
        } else if allow_directory
            && installed.directory.file_name().is_some()
            && image.starts_with(&installed.directory)
        {
            folder_busy = true;
            if !auxiliary_process(entry) && from_directory.replace(process).is_some() {
                ambiguous_directory = true;
            }
        }
    }
    Ok(
        if let Some(game) = exact.or_else(|| from_directory.filter(|_| !ambiguous_directory)) {
            GameScan::Game(game)
        } else if folder_busy {
            GameScan::Busy
        } else {
            GameScan::Clear
        },
    )
}

fn auxiliary_process(entry: &Entry) -> bool {
    [
        EPIC_EXE,
        "EpicWebHelper.exe",
        "crs-handler.exe",
        "CrashReportClient.exe",
        "crashpad_handler.exe",
    ]
    .iter()
    .any(|name| entry.name.eq_ignore_ascii_case(name))
}

pub(super) fn idle(directory: &Path, launcher: u32, game: u32, preview: bool) -> Option<bool> {
    let entries = snapshot()?;
    let mut epic_children = vec![launcher];
    let mut cursor = 0;
    while let Some(&pid) = epic_children.get(cursor) {
        cursor += 1;
        for child in entries.iter().filter(|entry| entry.parent == pid) {
            if epic_children.contains(&child.id) {
                continue;
            }
            if !(child.name.eq_ignore_ascii_case("EpicWebHelper.exe")
                || eos_overlay_helper(child)
                || preview && webview_helper(child))
            {
                return Some(false);
            }
            epic_children.push(child.id);
        }
    }
    for entry in &entries {
        if entry.id != launcher && is_epic(entry) {
            return Some(false);
        }
        if entry.id == game || entry.id == launcher {
            continue;
        }
        if let Some(image) = Process::open(entry.id).and_then(|p| p.image_path())
            && super::state::absolute_local(&image)
            && image
                .canonicalize()
                .is_ok_and(|image| image.starts_with(directory))
        {
            return Some(false);
        }
    }
    Some(true)
}

fn webview_helper(entry: &Entry) -> bool {
    if !entry.name.eq_ignore_ascii_case("msedgewebview2.exe") {
        return false;
    }
    let Some(image) = Process::open(entry.id)
        .and_then(|p| p.image_path())
        .and_then(|p| p.canonicalize().ok())
    else {
        return false;
    };
    ["ProgramFiles(x86)", "ProgramFiles", "LOCALAPPDATA"]
        .into_iter()
        .filter_map(std::env::var_os)
        .filter_map(|root| {
            PathBuf::from(root)
                .join("Microsoft/EdgeWebView/Application")
                .canonicalize()
                .ok()
        })
        .any(|root| is_webview_image(&image, &root))
}

fn is_webview_image(image: &Path, root: &Path) -> bool {
    let Ok(relative) = image.strip_prefix(root) else {
        return false;
    };
    let mut parts = relative.iter();
    let (Some(version), Some(exe), None) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    exe.eq_ignore_ascii_case("msedgewebview2.exe")
        && version.to_str().is_some_and(|version| {
            let mut parts = version.split('.');
            parts.clone().count() == 4
                && parts
                    .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
        })
}

fn eos_overlay_helper(entry: &Entry) -> bool {
    if !entry.name.eq_ignore_ascii_case(EOS_RENDERER) {
        return false;
    }
    let Some(root) = std::env::var_os("ProgramFiles(x86)")
        .map(PathBuf::from)
        .and_then(|path| {
            path.join("Epic Games/Epic Online Services/managedArtifacts")
                .canonicalize()
                .ok()
        })
    else {
        return false;
    };
    Process::open(entry.id)
        .and_then(|process| process.image_path())
        .and_then(|image| image.canonicalize().ok())
        .is_some_and(|image| is_eos_overlay_path(&image, &root))
}

fn is_eos_overlay_path(image: &Path, root: &Path) -> bool {
    image.strip_prefix(root).is_ok_and(|relative| {
        relative.components().count() == 2
            && relative
                .file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case(EOS_RENDERER))
    })
}

impl Process {
    pub(super) fn close(&self, preview: bool, tray_ready: impl FnOnce() -> bool) -> &'static str {
        self.close_with_window_probe(|| self.visible_window(preview), tray_ready)
    }

    pub(super) fn close_with_window_probe(
        &self,
        mut visible_window: impl FnMut() -> Result<Option<HWND>, &'static str>,
        tray_ready: impl FnOnce() -> bool,
    ) -> &'static str {
        if !self.running() {
            return "epic-exited";
        }
        let window = match visible_window() {
            Ok(window) => window,
            Err(reason) => return reason,
        };
        if let Some(window) = window {
            let mut owner = 0;
            // SAFETY: owner is valid and the request is the standard graceful close.
            unsafe {
                GetWindowThreadProcessId(window, &mut owner);
                if owner != self.id() || PostMessageW(window, WM_CLOSE, 0, 0) == 0 {
                    return "epic-close-request-failed";
                }
            }
            // SAFETY: the launcher handle stays live throughout the wait.
            if unsafe { WaitForSingleObject(self.raw(), 5000) } == WAIT_OBJECT_0 {
                return "epic-exited";
            }
            match visible_window() {
                Ok(None) => {}
                Ok(Some(_)) => return "epic-remained-open-after-close-request",
                Err(reason) => return reason,
            }
        }
        if !tray_ready() {
            return "launcher-activity-changed-before-shutdown";
        }
        match visible_window() {
            Ok(None) => self.end_tray_process(),
            Ok(Some(_)) => "launcher-activity-changed-before-shutdown",
            Err(reason) => reason,
        }
    }

    fn end_tray_process(&self) -> &'static str {
        if !self.running() {
            return "epic-exited";
        }
        // SAFETY: self holds the verified process handle, which prevents PID
        // reuse. Obtain termination rights only for that exact process.
        let raw = unsafe { OpenProcess(PROCESS_TERMINATE, 0, self.id()) };
        if raw.is_null() {
            return "epic-tray-exit-request-failed";
        }
        let termination = unsafe { OwnedHandle::from_raw_handle(raw) };
        // SAFETY: the handle is restricted to the one verified launcher.
        if unsafe { TerminateProcess(termination.as_raw_handle(), 1) } == 0 {
            return "epic-tray-exit-request-failed";
        }
        // SAFETY: the launcher handle stays live and has wait access.
        if unsafe { WaitForSingleObject(self.raw(), 5000) } == WAIT_OBJECT_0 {
            "epic-exited-from-tray"
        } else {
            "epic-tray-exit-timed-out"
        }
    }

    fn visible_window(&self, preview: bool) -> Result<Option<HWND>, &'static str> {
        struct WindowSearch {
            pid: u32,
            preview: bool,
            found_process: bool,
            windows: VisibleWindows,
            error: Option<&'static str>,
        }
        unsafe extern "system" fn visit(window: HWND, state: isize) -> i32 {
            // SAFETY: enumeration is synchronous and the caller keeps the state pointer live.
            let state = unsafe { &mut *(state as *mut WindowSearch) };
            let mut pid = 0;
            unsafe { GetWindowThreadProcessId(window, &mut pid) };
            if pid != state.pid {
                return 1;
            }
            state.found_process = true;
            if unsafe { IsWindowVisible(window) } != 0 {
                let mut name = [0u16; 256];
                let preview_class = if state.preview {
                    // SAFETY: the window is borrowed for this callback and the buffer is writable.
                    let len =
                        unsafe { GetClassNameW(window, name.as_mut_ptr(), name.len() as i32) };
                    if len <= 0 || len as usize >= name.len() - 1 {
                        state.error = Some("epic-window-class-unavailable");
                        return 0;
                    }
                    Some(&name[..len as usize])
                } else {
                    None
                };
                let owned = !unsafe { GetWindow(window, GW_OWNER) }.is_null();
                if let Err(reason) = state.windows.consider(window, owned, preview_class) {
                    state.error = Some(reason);
                    return 0;
                }
            }
            1
        }
        let mut search = WindowSearch {
            pid: self.id(),
            preview,
            found_process: false,
            windows: VisibleWindows::default(),
            error: None,
        };
        // SAFETY: visitor borrows the stack state synchronously and only queries windows.
        let mut enumerated =
            unsafe { EnumWindows(Some(visit), &mut search as *mut WindowSearch as isize) };
        if preview && search.error.is_none() && (enumerated == 0 || !search.found_process) {
            // A shortcut can run on a different desktop from Preview. Query the input desktop
            // without switching to it, and require a window from the tracked process there.
            // SAFETY: uses read-only access and a non-inheritable handle.
            let desktop =
                unsafe { OpenInputDesktop(0, 0, DESKTOP_READOBJECTS | DESKTOP_ENUMERATE) };
            if desktop.is_null() {
                return Err("epic-window-enumeration-failed");
            }
            search.windows = VisibleWindows::default();
            search.found_process = false;
            // SAFETY: the callback is synchronous and the input desktop handle is closed once.
            unsafe {
                enumerated = EnumDesktopWindows(
                    desktop,
                    Some(visit),
                    &mut search as *mut WindowSearch as isize,
                );
                CloseDesktop(desktop);
            }
        }
        if let Some(reason) = search.error {
            return Err(reason);
        }
        if enumerated == 0 || (preview && !search.found_process) {
            return Err("epic-window-enumeration-failed");
        }
        Ok(search.windows.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ignores_only_known_preview_control_windows() {
        let first = 1usize as HWND;
        let second = 2usize as HWND;
        let tray: Vec<_> = "tray_icon_app".encode_utf16().collect();
        let single_instance: Vec<_> = "com.epicgames.eglv2-sic".encode_utf16().collect();
        let event_target: Vec<_> = "Tao Thread Event Target".encode_utf16().collect();
        let main: Vec<_> = "Tauri Window".encode_utf16().collect();
        let dialog: Vec<_> = "#32770".encode_utf16().collect();
        let mut windows = VisibleWindows::default();
        assert!(windows.consider(first, false, Some(&tray)).is_ok());
        assert!(
            windows
                .consider(first, true, Some(&single_instance))
                .is_ok()
        );
        assert!(windows.0.is_none());
        assert!(windows.consider(second, false, Some(&event_target)).is_ok());
        assert!(windows.0.is_none());
        assert_eq!(
            windows.consider(second, false, Some(&dialog)),
            Err("epic-has-an-unrecognized-visible-window")
        );
        assert!(windows.consider(first, false, Some(&main)).is_ok());
        assert!(windows.consider(second, false, Some(&tray)).is_ok());
        assert_eq!(windows.0, Some(first));
        assert_eq!(
            windows.consider(second, true, Some(&dialog)),
            Err("epic-has-a-visible-owned-window")
        );
        assert_eq!(
            windows.consider(second, false, Some(&main)),
            Err("epic-has-multiple-visible-windows")
        );
        let mut legacy = VisibleWindows::default();
        assert!(legacy.consider(first, false, None).is_ok());
        assert_eq!(legacy.0, Some(first));
    }

    #[test]
    fn a_preview_webview_helper_must_be_in_the_versioned_runtime() {
        let root = Path::new(r"C:\Program Files (x86)\Microsoft\EdgeWebView\Application");
        assert!(is_webview_image(
            &root.join("139.0.3405.102/msedgewebview2.exe"),
            root
        ));
        assert!(!is_webview_image(
            &root.join("fixture/msedgewebview2.exe"),
            root
        ));
        assert!(!is_webview_image(
            &root.join("139.0.3405.102/other.exe"),
            root
        ));
        assert!(!is_webview_image(
            Path::new(r"D:\Games\139.0.3405.102\msedgewebview2.exe"),
            root
        ));
    }

    #[test]
    fn only_the_installed_eos_renderer_is_an_idle_overlay_helper() {
        let root =
            Path::new(r"C:\Program Files (x86)\Epic Games\Epic Online Services\managedArtifacts");
        assert!(is_eos_overlay_path(
            &root.join("build").join(EOS_RENDERER),
            root
        ));
        assert!(!is_eos_overlay_path(
            Path::new(r"D:\Games\EOSOverlayRenderer-Win64-Shipping.exe"),
            root
        ));
        assert!(!is_eos_overlay_path(
            &root.join("build").join("Other.exe"),
            root
        ));
    }

    #[test]
    fn epic_successor_can_use_either_architecture_in_the_same_install() {
        let image =
            Path::new(r"C:\Epic Games\Launcher\Portal\Binaries\Win32\EpicGamesLauncher.exe");
        let same = Path::new(r"c:\epic games\launcher\portal\binaries\Win32\epicgameslauncher.exe");
        let sibling =
            Path::new(r"C:\Epic Games\Launcher\Portal\Binaries\Win64\EpicGamesLauncher.exe");
        let unrelated = Path::new(r"D:\Other\Launcher\Portal\Binaries\Win64\EpicGamesLauncher.exe");
        let wrong_program =
            Path::new(r"C:\Epic Games\Launcher\Portal\Binaries\Win64\EpicWebHelper.exe");
        assert!(same_launcher_install(image, same));
        assert!(same_launcher_install(image, sibling));
        assert!(!same_launcher_install(image, unrelated));
        assert!(!same_launcher_install(image, wrong_program));
    }
}
