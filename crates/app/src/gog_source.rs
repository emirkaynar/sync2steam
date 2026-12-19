use std::path::PathBuf;

use sync2steam_core::{InstallationState, StoreProductId};
use sync2steam_stores::gog::{self, GogId, LocalLaunch, Snapshot};

#[cfg(windows)]
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    time::Instant,
};

#[cfg(windows)]
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct PortraitSource {
    root: Option<PathBuf>,
    use_registry: bool,
}

#[cfg(windows)]
impl PortraitSource {
    pub(crate) fn discover() -> Self {
        let (root, use_registry) = source();
        Self { root, use_registry }
    }

    pub(crate) fn directory(&self) -> Option<&Path> {
        self.root.as_deref()
    }

    #[cfg(test)]
    pub(crate) fn fixture(root: PathBuf) -> Self {
        Self {
            root: Some(root),
            use_registry: false,
        }
    }

    pub(crate) fn observe(
        &self,
        sources: &BTreeSet<String>,
        deadline: Instant,
    ) -> BTreeMap<String, InstallationState> {
        let ids = sources
            .iter()
            .filter_map(|source| GogId::parse(source))
            .collect();
        let states =
            gog::portrait_installation(self.root.as_deref(), self.use_registry, &ids, deadline);
        sources
            .iter()
            .map(|source| {
                let status = GogId::parse(source).and_then(|id| states.get(&id).copied());
                (source.clone(), status.unwrap_or(InstallationState::Unknown))
            })
            .collect()
    }
}

#[cfg(all(test, windows, feature = "desktop"))]
thread_local! {
    pub(crate) static FIXTURE: std::cell::RefCell<Option<sync2steam_core::Product>> = const { std::cell::RefCell::new(None) };
}

pub(crate) fn scan() -> Snapshot {
    #[cfg(all(test, windows, feature = "desktop"))]
    if let Some(product) = FIXTURE.with_borrow(Clone::clone) {
        let mut snapshot = gog::discover(None, false);
        snapshot.products.push(product);
        return snapshot;
    }
    let (root, use_registry) = source();
    gog::discover(root.as_deref(), use_registry)
}

fn source() -> (Option<PathBuf>, bool) {
    #[cfg(all(test, windows, feature = "desktop"))]
    if FIXTURE.with_borrow(Option::is_some) {
        return (None, false);
    }
    let explicit = std::env::var_os("SYNC2STEAM_GOG_GALAXY_DIR").map(PathBuf::from);
    let use_registry = explicit.is_none();
    (explicit.or_else(default_root), use_registry)
}

fn default_root() -> Option<PathBuf> {
    #[cfg(windows)]
    let path = PathBuf::from(std::env::var_os("ProgramData")?).join("GOG.com/Galaxy");
    #[cfg(target_os = "macos")]
    let path = PathBuf::from("/Users/Shared/GOG.com/Galaxy");
    #[cfg(any(windows, target_os = "macos"))]
    return path.is_dir().then_some(path);
    #[cfg(not(any(windows, target_os = "macos")))]
    None
}

pub(crate) enum Action {
    Play(LocalLaunch),
    GalaxyPlay(
        GogId,
        #[cfg_attr(
            not(windows),
            allow(
                dead_code,
                reason = "only the Windows Galaxy handoff uses the verified launch"
            )
        )]
        LocalLaunch,
    ),
    Install(GogId),
}

impl Action {
    pub(crate) fn display(&self) -> String {
        match self {
            Self::Play(game) => format!("Launch {}", game.executable.display()),
            Self::GalaxyPlay(id, _) => {
                format!("Launch GOG game {} through Galaxy", id.numeric_id())
            }
            Self::Install(id) => id.galaxy_page(),
        }
    }

    pub(crate) fn description(&self) -> &'static str {
        match self {
            Self::Play(_) => "Launch installed GOG game",
            Self::GalaxyPlay(..) => "Launch installed GOG game through Galaxy",
            Self::Install(_) => "Open the game's install page in GOG Galaxy",
        }
    }
}

pub(crate) fn resolve(id: &StoreProductId) -> Result<Action, String> {
    let gog_id = GogId::parse(id.as_str()).ok_or("Invalid GOG product ID.")?;
    let (root, use_registry) = source();
    let snapshot = gog::discover_product(root.as_deref(), use_registry, gog_id);
    if let Some(game) = snapshot.launch(gog_id) {
        if snapshot.galaxy_managed(gog_id) {
            return Ok(Action::GalaxyPlay(gog_id, game.clone()));
        }
        return Ok(Action::Play(game.clone()));
    }
    let product = snapshot
        .products
        .iter()
        .find(|product| &product.id == id)
        .ok_or("This GOG game is unavailable in the current local library.")?;
    if product.installation == InstallationState::NotInstalled {
        return Ok(Action::Install(gog_id));
    }
    Err("Could not verify the GOG installation. Check its install folder and retry.".into())
}

pub(crate) fn open(
    action: Action,
    close_galaxy: impl Fn() -> bool,
    status: impl Fn(&'static str),
) -> Result<(), String> {
    #[cfg(windows)]
    {
        match action {
            Action::Play(game) => {
                let status = spawn_local(&game)?
                    .wait()
                    .map_err(|error| format!("Could not wait for the GOG game: {error}"))?;
                if !status.success() {
                    return Err(format!("The GOG game exited with {status}."));
                }
                Ok(())
            }
            Action::GalaxyPlay(id, game) => {
                live_handoff()?;
                crate::launch::gog_session::play(
                    id,
                    &game,
                    default_root().as_deref(),
                    close_galaxy,
                    status,
                )
            }
            Action::Install(id) => {
                live_handoff()?;
                let _claim = crate::launch::gog_session::claim();
                crate::platform::open_gog(id)?;
                status("gog-install-page-opened");
                Ok(())
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (action, close_galaxy, status);
        Err("GOG shortcut launch is available on Windows in this build.".into())
    }
}

#[cfg(windows)]
pub(crate) fn spawn_local(launch: &LocalLaunch) -> Result<std::process::Child, String> {
    std::process::Command::new(&launch.executable)
        .current_dir(&launch.working_dir)
        .args(windows_arguments(&launch.arguments)?)
        .spawn()
        .map_err(|error| format!("Could not start the GOG game: {error}"))
}

#[cfg(windows)]
fn live_handoff() -> Result<(), String> {
    if std::env::var_os("SYNC2STEAM_GOG_GALAXY_DIR").is_some() {
        return Err("A local GOG inventory override cannot open the live Galaxy client.".into());
    }
    Ok(())
}

#[cfg(windows)]
fn windows_arguments(arguments: &str) -> Result<Vec<std::ffi::OsString>, String> {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt};
    use windows_sys::Win32::{Foundation::LocalFree, UI::Shell::CommandLineToArgvW};

    // CommandLineToArgvW applies special parsing to argv[0]. Supply a fixed placeholder.
    let command: Vec<u16> = format!("gog-game {arguments}")
        .encode_utf16()
        .chain([0])
        .collect();
    let mut count = 0;
    // SAFETY: command is terminated, and count is writable.
    let argv = unsafe { CommandLineToArgvW(command.as_ptr(), &mut count) };
    if argv.is_null() {
        return Err("Could not read the GOG launch arguments.".into());
    }
    // SAFETY: Windows returns count terminated strings in one allocation.
    // Copy them before releasing it with LocalFree.
    let arguments = unsafe {
        let arguments = std::slice::from_raw_parts(argv, count as usize)
            .iter()
            .skip(1)
            .map(|&arg| OsString::from_wide(windows::core::PWSTR(arg).as_wide()))
            .collect();
        LocalFree(argv.cast());
        arguments
    };
    Ok(arguments)
}
