//! Read-only GOG Galaxy inventory and local installation evidence.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Component, Path, PathBuf},
    time::Instant,
};

use serde::Deserialize;
use sync2steam_core::{
    AccessEvidence, InstallationEvidence, InstallationState, Product, ProductEvidence,
    StoreProductId,
};

#[cfg(not(target_arch = "wasm32"))]
mod galaxy;
#[cfg(windows)]
mod idle;
#[cfg(all(windows, any(test, feature = "test-fixtures")))]
pub mod portrait_fixture;
#[cfg(test)]
mod tests;
#[cfg(windows)]
mod windows;

#[cfg(windows)]
pub use idle::{galaxy_installed_launches, galaxy_jobs_idle, supported_galaxy_shutdown};

const MAX_CONFIG: u64 = 1024 * 1024;
const MAX_MANIFEST: u64 = 1024 * 1024;
#[cfg(not(target_arch = "wasm32"))]
const MAX_ENTRIES: usize = 10_000;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct GogId(u64);

impl GogId {
    pub fn parse(id: &str) -> Option<Self> {
        Self::numeric(id.strip_prefix("gog:")?)
    }

    fn numeric(text: &str) -> Option<Self> {
        let value: u64 = text.parse().ok()?;
        (value > 0 && value.to_string() == text).then_some(Self(value))
    }

    fn product(self) -> StoreProductId {
        StoreProductId::new("gog", &self.0.to_string()).expect("numeric GOG product ID")
    }

    pub fn galaxy_page(self) -> String {
        format!("goggalaxy://openGameView/{}", self.0)
    }

    pub fn numeric_id(self) -> u64 {
        self.0
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LocalLaunch {
    pub directory: PathBuf,
    pub executable: PathBuf,
    pub working_dir: PathBuf,
    pub arguments: String,
}

#[derive(Default)]
pub struct Snapshot {
    pub products: Vec<Product>,
    pub warnings: Vec<String>,
    launches: BTreeMap<GogId, (LocalLaunch, bool)>,
}

impl Snapshot {
    pub fn launch(&self, id: GogId) -> Option<&LocalLaunch> {
        self.launches.get(&id).map(|(launch, _)| launch)
    }

    pub fn galaxy_managed(&self, id: GogId) -> bool {
        self.launches.get(&id).is_some_and(|(_, managed)| *managed)
    }
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct GalaxyConfig {
    library_path: Option<PathBuf>,
    #[serde(default)]
    installation_paths: Vec<PathBuf>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Manifest {
    game_id: String,
    root_game_id: Option<String>,
    name: String,
    #[serde(default)]
    play_tasks: Vec<PlayTask>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PlayTask {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    is_primary: bool,
    path: Option<PathBuf>,
    working_dir: Option<PathBuf>,
    arguments: Option<String>,
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path, limit: u64) -> io::Result<T> {
    let data = super::epic::read_regular(path, limit)?;
    let bytes = data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&data);
    serde_json::from_slice(bytes).map_err(io::Error::other)
}

fn safe_path(path: &Path) -> bool {
    super::epic::preview::safe_local_path(path)
}

fn valid_title(text: String) -> Option<String> {
    let text = text.trim();
    (!text.is_empty() && text.len() <= 512 && !text.chars().any(char::is_control))
        .then(|| text.to_owned())
}

fn relative_path(path: &Path) -> bool {
    !path.as_os_str().is_empty()
        && path
            .components()
            .all(|part| matches!(part, Component::Normal(_) | Component::CurDir))
}

fn installed_manifest(id: GogId, folder: &Path) -> io::Result<Option<(String, LocalLaunch)>> {
    if !safe_path(folder) || !folder.is_dir() {
        return Err(io::Error::other("GOG install folder is unavailable"));
    }
    let manifest: Manifest =
        read_json(&folder.join(format!("goggame-{}.info", id.0)), MAX_MANIFEST)?;
    if GogId::numeric(&manifest.game_id) != Some(id) {
        return Err(io::Error::other(
            "GOG manifest ID differs from the install record",
        ));
    }
    if manifest
        .root_game_id
        .as_ref()
        .is_some_and(|root| !root.is_empty() && root != &manifest.game_id)
    {
        return Ok(None);
    }
    let title = valid_title(manifest.name).ok_or_else(|| io::Error::other("Invalid GOG title"))?;
    let mut primary = manifest
        .play_tasks
        .into_iter()
        .filter(|task| task.is_primary && task.kind == "FileTask");
    let task = primary
        .next()
        .filter(|_| primary.next().is_none())
        .ok_or_else(|| io::Error::other("GOG play task is missing or ambiguous"))?;
    let executable = task
        .path
        .filter(|path| relative_path(path))
        .map(|path| folder.join(path))
        .filter(|path| safe_path(path) && path.is_file())
        .ok_or_else(|| io::Error::other("GOG play executable is unavailable"))?;
    #[cfg(windows)]
    if !executable
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
    {
        return Err(io::Error::other("Unsupported GOG play executable"));
    }
    let working_dir = match task.working_dir.filter(|path| !path.as_os_str().is_empty()) {
        Some(path) if relative_path(&path) => folder.join(path),
        Some(_) => return Err(io::Error::other("Invalid GOG working directory")),
        None => folder.to_owned(),
    };
    let arguments = task.arguments.unwrap_or_default();
    if !working_dir.is_dir()
        || !safe_path(&working_dir)
        || arguments.len() > 16_384
        || arguments.chars().any(char::is_control)
    {
        return Err(io::Error::other("Invalid GOG play task"));
    }
    Ok(Some((
        title,
        LocalLaunch {
            directory: folder.canonicalize()?,
            executable: executable.canonicalize()?,
            working_dir: working_dir.canonicalize()?,
            arguments,
        },
    )))
}

type Installs = BTreeSet<(GogId, PathBuf)>;

fn scan_dir(
    root: &Path,
    installs: &mut Installs,
    budget: &mut usize,
    target: Option<GogId>,
    deadline: Option<Instant>,
) -> io::Result<()> {
    if !safe_path(root) {
        return Err(io::Error::other("Invalid GOG library folder"));
    }
    for child in fs::read_dir(root)? {
        consume_entry(budget, deadline)?;
        let child = child?;
        if !child.file_type()?.is_dir() || !safe_path(&child.path()) {
            continue;
        }
        for folder in [child.path(), child.path().join("game")] {
            if !safe_path(&folder) || !folder.is_dir() {
                continue;
            }
            if let Some(id) = target {
                consume_entry(budget, deadline)?;
                if folder.join(format!("goggame-{}.info", id.0)).try_exists()? {
                    installs.insert((id, folder));
                }
                continue;
            }
            for file in fs::read_dir(&folder)? {
                consume_entry(budget, deadline)?;
                let file = file?;
                if let Some(id) = file
                    .file_name()
                    .to_str()
                    .and_then(|name| name.strip_prefix("goggame-"))
                    .and_then(|name| name.strip_suffix(".info"))
                    .and_then(GogId::numeric)
                {
                    installs.insert((id, folder.clone()));
                }
            }
        }
    }
    Ok(())
}

fn consume_entry(budget: &mut usize, deadline: Option<Instant>) -> io::Result<()> {
    if deadline.is_some_and(|stop| Instant::now() >= stop) {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "GOG scan timed out",
        ));
    }
    *budget = budget
        .checked_sub(1)
        .ok_or_else(|| io::Error::other("GOG folder scan exceeded its limit"))?;
    Ok(())
}

#[derive(Default)]
struct Cache {
    library: BTreeMap<GogId, String>,
    installs: Installs,
    complete: bool,
}

/// An explicit root isolates the scan to that Galaxy installation and its folders.
pub fn discover(galaxy_data: Option<&Path>, use_registry: bool) -> Snapshot {
    discover_matching(galaxy_data, use_registry, None, None)
}

pub fn discover_product(galaxy_data: Option<&Path>, use_registry: bool, id: GogId) -> Snapshot {
    discover_matching(galaxy_data, use_registry, Some(id), None)
}

#[cfg(windows)]
pub fn portrait_installation(
    galaxy_data: Option<&Path>,
    use_registry: bool,
    ids: &BTreeSet<GogId>,
    deadline: Instant,
) -> BTreeMap<GogId, InstallationState> {
    let mut states = ids
        .iter()
        .map(|id| (*id, InstallationState::Unknown))
        .collect::<BTreeMap<_, _>>();
    if ids.is_empty() || Instant::now() >= deadline {
        return states;
    }
    let before = galaxy_data.and_then(|root| idle::portrait_jobs(root, deadline));
    let target = ids.first().copied().filter(|_| ids.len() == 1);
    let snapshot = discover_matching(galaxy_data, use_registry, target, Some((ids, deadline)));
    let after = galaxy_data.and_then(|root| idle::portrait_jobs(root, deadline));
    if Instant::now() >= deadline {
        return states;
    }
    for product in &snapshot.products {
        let Some(id) = GogId::parse(product.id.as_str()).filter(|id| ids.contains(id)) else {
            continue;
        };
        use InstallationState::{Installed, Installing, NotInstalled, Unknown};
        let pending = [&before, &after]
            .into_iter()
            .flatten()
            .any(|queue| queue.contains(&id));
        let confirmed_queue = before.is_some() && after.is_some();
        let status = if pending {
            Installing
        } else {
            match product.installation {
                Installed if confirmed_queue || galaxy_data.is_none() => Installed,
                NotInstalled if confirmed_queue => NotInstalled,
                _ => Unknown,
            }
        };
        states.insert(id, status);
    }
    states
}

#[cfg(windows)]
pub fn galaxy_client() -> Option<PathBuf> {
    windows::galaxy_client()
}

fn discover_matching(
    galaxy_data: Option<&Path>,
    use_registry: bool,
    target: Option<GogId>,
    portrait_query: Option<(&BTreeSet<GogId>, Instant)>,
) -> Snapshot {
    let deadline = portrait_query.map(|(_, deadline)| deadline);
    let requested = portrait_query.map(|(ids, _)| ids);
    let mut result = Snapshot::default();
    let mut installs = Installs::new();
    let mut complete = true;
    #[cfg(windows)]
    if use_registry && !windows::installed(&mut installs, target, deadline) {
        complete = false;
        result
            .warnings
            .push("Some GOG registry locations could not be read.".into());
    }
    #[cfg(not(windows))]
    let _ = use_registry;

    let mut cache = Cache::default();
    if let Some(root) = galaxy_data {
        let mut budget = 50_000;
        let config = read_json::<GalaxyConfig>(&root.join("config.json"), MAX_CONFIG);
        match config {
            Ok(mut config) => {
                if config.installation_paths.is_empty() {
                    config.installation_paths.extend(config.library_path);
                }
                for folder in config
                    .installation_paths
                    .into_iter()
                    .collect::<BTreeSet<_>>()
                {
                    if scan_dir(&folder, &mut installs, &mut budget, target, deadline).is_err() {
                        complete = false;
                        result
                            .warnings
                            .push("A GOG install folder could not be scanned.".into());
                    }
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(_) => {
                complete = false;
                result
                    .warnings
                    .push("GOG Galaxy install folders could not be read.".into());
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        match galaxy::read(root, target, requested, deadline) {
            Ok(found) => {
                if !found.complete {
                    result.warnings.push(
                        "Some cached GOG library entries could not be attributed or read.".into(),
                    );
                }
                cache = found;
            }
            Err(_) => result
                .warnings
                .push("GOG Galaxy’s cached library is unavailable or unsupported.".into()),
        }
    }
    installs.extend(cache.installs.iter().cloned());
    let mut local = BTreeMap::new();
    let mut uncertain = BTreeSet::new();
    let mut ambiguous = BTreeSet::new();
    for (id, folder) in installs {
        if requested.is_some_and(|ids| !ids.contains(&id)) {
            continue;
        }
        if deadline.is_some_and(|stop| Instant::now() >= stop) {
            return Snapshot::default();
        }
        let galaxy_managed = cache.installs.contains(&(id, folder.clone()));
        match installed_manifest(id, &folder) {
            Ok(Some((title, task))) => {
                local.entry(id).or_insert(title);
                match result.launches.entry(id) {
                    std::collections::btree_map::Entry::Vacant(entry) => {
                        entry.insert((task, galaxy_managed));
                    }
                    std::collections::btree_map::Entry::Occupied(mut entry) => {
                        let (previous, managed) = entry.get_mut();
                        if *previous == task {
                            *managed |= galaxy_managed;
                        } else {
                            ambiguous.insert(id);
                        }
                    }
                }
            }
            Ok(None) => {}
            Err(_) => {
                uncertain.insert(id);
            }
        }
    }
    for id in &ambiguous {
        result.launches.remove(id);
    }
    uncertain.extend(ambiguous);
    if !uncertain.is_empty() {
        result
            .warnings
            .push("Some GOG installation records could not be verified.".into());
    }
    let ids: BTreeSet<_> = cache.library.keys().chain(local.keys()).copied().collect();
    for id in ids {
        let cached = cache.library.remove(&id);
        let evidence = if local.contains_key(&id) {
            ProductEvidence::LocalManifest
        } else {
            ProductEvidence::LauncherCache
        };
        let access = if cached.is_some() {
            AccessEvidence::CachedOwnership
        } else {
            AccessEvidence::Unknown
        };
        let Some(title) = cached.or_else(|| local.remove(&id)) else {
            continue;
        };
        let (installation, installation_evidence) = if result.launches.contains_key(&id) {
            (
                InstallationState::Installed,
                InstallationEvidence::VerifiedManifest,
            )
        } else if complete && cache.complete && !uncertain.contains(&id) {
            (
                InstallationState::NotInstalled,
                InstallationEvidence::NoMatchingInstallRecord,
            )
        } else {
            (InstallationState::Unknown, InstallationEvidence::Unknown)
        };
        result.products.push(Product {
            id: id.product(),
            title,
            installation,
            installation_evidence,
            evidence,
            access,
        });
    }
    result
        .products
        .sort_by_cached_key(|item| (item.title.to_lowercase(), item.id.clone()));
    result.warnings.dedup();
    result
}
