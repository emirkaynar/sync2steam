use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsStr,
    fs, io,
    os::windows::ffi::OsStrExt,
    path::PathBuf,
    time::Instant,
};

use windows::{
    ApplicationModel::Package,
    Management::Deployment::PackageManager,
    Win32::System::WinRT::{
        RO_INIT_MULTITHREADED, RO_INIT_SINGLETHREADED, RoInitialize, RoUninitialize,
    },
    core::HSTRING,
};
use windows_sys::Win32::{
    Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives},
    System::WindowsProgramming::DRIVE_FIXED,
};

use super::{
    Installs, MAX_ENTRIES,
    cache::Cache,
    config::{Config, config, gaming_roots, valid_app_id},
    valid_family, valid_title,
};
use crate::epic::{preview::safe_local_path, read_regular};

struct Apartment;

impl Apartment {
    fn enter() -> windows::core::Result<Self> {
        // SAFETY: WinRT initialization applies to this thread. Each successful call is paired
        // with one RoUninitialize through the returned thread-local guard.
        match unsafe { RoInitialize(RO_INIT_MULTITHREADED) } {
            Ok(()) => Ok(Self),
            // SAFETY: The thread already uses an STA. Initialization and drop stay on it.
            Err(error) if error.code().0 == 0x8001_0106_u32 as i32 => {
                unsafe { RoInitialize(RO_INIT_SINGLETHREADED) }.map(|()| Self)
            }
            Err(error) => Err(error),
        }
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: This guard is retained on the initializing thread.
        unsafe { RoUninitialize() };
    }
}

struct Manifest {
    config: Config,
    folder: PathBuf,
}

fn manifests(deadline: Instant) -> (Vec<Manifest>, bool) {
    // SAFETY: GetLogicalDrives reads the system bitmask and takes no buffers.
    let drives = unsafe { GetLogicalDrives() };
    let mut manifests = Vec::new();
    let mut complete = drives != 0;
    let mut scanned = 0;
    for letter in b'A'..=b'Z' {
        if drives & (1 << (letter - b'A')) == 0 {
            continue;
        }
        let volume = PathBuf::from(format!("{}:\\", char::from(letter)));
        let root: Vec<_> = OsStr::new(&volume).encode_wide().chain([0]).collect();
        // SAFETY: root is valid, terminated and alive until the call returns.
        if unsafe { GetDriveTypeW(root.as_ptr()) } != DRIVE_FIXED {
            continue;
        }
        if Instant::now() >= deadline {
            return (manifests, false);
        }
        let layout = volume.join(".GamingRoot");
        match fs::symlink_metadata(&layout) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            _ => (),
        }
        let Some(roots) = read_regular(&layout, 32 * 1024)
            .ok()
            .and_then(|data| gaming_roots(&data))
        else {
            complete = false;
            continue;
        };
        for root in roots {
            let path = volume.join(root);
            let entries = safe_local_path(&path)
                .then(|| fs::read_dir(path))
                .and_then(Result::ok);
            let Some(entries) = entries else {
                complete = false;
                continue;
            };
            for entry in entries {
                scanned += 1;
                if scanned > MAX_ENTRIES || Instant::now() >= deadline {
                    return (manifests, false);
                }
                let Ok(entry) = entry else {
                    complete = false;
                    continue;
                };
                if !entry.file_type().is_ok_and(|file_type| file_type.is_dir()) {
                    continue;
                }
                if !safe_local_path(&entry.path()) {
                    complete = false;
                    continue;
                }
                let content = entry.path().join("Content");
                let path = content.join("MicrosoftGame.config");
                match read_regular(&path, 256 * 1024) {
                    Ok(bytes) => match (config(&bytes), content.canonicalize()) {
                        (Some(config), Ok(folder)) => manifests.push(Manifest { config, folder }),
                        _ => complete = false,
                    },
                    Err(error) if error.kind() == io::ErrorKind::NotFound => (),
                    Err(_) => complete = false,
                }
            }
        }
    }
    (manifests, complete)
}

fn registered_apps(package: &Package, family: &str) -> Option<BTreeSet<String>> {
    let entries = package.GetAppListEntries().ok()?;
    let size = entries.Size().ok()?;
    if size > 64 {
        return None;
    }
    let mut apps = BTreeSet::new();
    for index in 0..size {
        let app = entries
            .GetAt(index)
            .ok()?
            .AppUserModelId()
            .ok()?
            .to_string();
        let (prefix, app_id) = app.split_once('!')?;
        if !prefix.eq_ignore_ascii_case(family) || !valid_app_id(app_id) {
            return None;
        }
        apps.insert(app);
    }
    Some(apps)
}

pub(super) fn installed(cache: &Cache, target: Option<&str>, deadline: Instant) -> Installs {
    let (manifests, complete) = manifests(deadline);
    let mut installs = Installs {
        complete,
        ..Default::default()
    };
    let mut families = BTreeMap::<&str, BTreeSet<&str>>::new();
    for (id, game) in &cache.games {
        for family in &game.families {
            families.entry(family).or_default().insert(id);
        }
    }
    let mut configs = BTreeMap::<&str, Vec<&Manifest>>::new();
    for manifest in &manifests {
        configs
            .entry(&manifest.config.name)
            .or_default()
            .push(manifest);
        installs.uncertain.insert(manifest.config.store_id.clone());
    }
    if enumerate_packages(cache, target, deadline, &families, &configs, &mut installs).is_none() {
        installs.complete = false;
    }
    installs
}

fn enumerate_packages(
    cache: &Cache,
    target: Option<&str>,
    deadline: Instant,
    families: &BTreeMap<&str, BTreeSet<&str>>,
    configs: &BTreeMap<&str, Vec<&Manifest>>,
    installs: &mut Installs,
) -> Option<()> {
    let _apartment = Apartment::enter().ok()?;
    let manager = PackageManager::new().ok()?;
    let packages = manager.FindPackagesByUserSecurityId(&HSTRING::new()).ok()?;
    let iterator = packages.First().ok()?;
    let mut count = 0;
    while iterator.HasCurrent().ok()? {
        count += 1;
        if count > MAX_ENTRIES || Instant::now() >= deadline {
            return None;
        }
        let package = iterator.Current().ok()?;
        if observe_package(&package, cache, target, families, configs, installs).is_none() {
            installs.complete = false;
        }
        iterator.MoveNext().ok()?;
    }
    Some(())
}

fn observe_package(
    package: &Package,
    cache: &Cache,
    target: Option<&str>,
    families: &BTreeMap<&str, BTreeSet<&str>>,
    configs: &BTreeMap<&str, Vec<&Manifest>>,
    installs: &mut Installs,
) -> Option<()> {
    let identity = package.Id().ok()?;
    let family = identity.FamilyName().ok()?.to_string().to_ascii_lowercase();
    if !valid_family(&family) {
        return Some(());
    }
    let name = identity.Name().ok()?.to_string().to_ascii_lowercase();
    let catalog_ids = families.get(family.as_str());
    let matched = configs
        .get(name.as_str())
        .map(Vec::as_slice)
        .unwrap_or_default();
    if catalog_ids.is_none() && matched.is_empty() {
        return Some(());
    }
    if package.IsFramework().ok()?
        || package.IsResourcePackage().ok()?
        || package.IsBundle().ok()?
    {
        return Some(());
    }
    let publisher = identity.Publisher().ok()?.to_string();
    let registered_configs = matching_configs(package, cache, &family, &publisher, matched);
    let id = match registered_configs.as_slice() {
        [config] => config.store_id.as_str(),
        [] => {
            let Some(ids) = catalog_ids else {
                return Some(());
            };
            if ids.len() != 1 || !matched.is_empty() {
                installs
                    .uncertain
                    .extend(ids.iter().map(|id| (*id).to_owned()));
                return Some(());
            }
            ids.first().copied()?
        }
        _ => return Some(()),
    };
    if target.is_some_and(|target| target != id) {
        return Some(());
    }
    installs.uncertain.insert(id.to_owned());
    if !package.Status().ok()?.VerifyIsOK().ok()? {
        return Some(());
    }
    let Some(mut apps) = registered_apps(package, &family) else {
        return Some(());
    };
    if let [config] = registered_configs.as_slice() {
        apps.retain(|app| {
            app.split_once('!').is_some_and(|(_, app_id)| {
                config
                    .app_ids
                    .iter()
                    .any(|expected| expected.eq_ignore_ascii_case(app_id))
            })
        });
    }
    if apps.is_empty() {
        return Some(());
    }
    if let Ok(title) = package.DisplayName()
        && let Some(title) = valid_title(&title.to_string())
    {
        installs
            .titles
            .entry(id.to_owned())
            .or_insert_with(|| title.to_owned());
    }
    installs
        .launches
        .entry(id.to_owned())
        .or_default()
        .extend(apps);
    Some(())
}

fn matching_configs<'a>(
    package: &Package,
    cache: &Cache,
    family: &str,
    publisher: &str,
    manifests: &[&'a Manifest],
) -> Vec<&'a Config> {
    if manifests.is_empty() {
        return Vec::new();
    }
    let locations: Vec<_> = [
        package.EffectivePath(),
        package.InstalledPath(),
        package.MutablePath(),
    ]
    .into_iter()
    .filter_map(Result::ok)
    .map(|path| PathBuf::from(path.to_string()))
    .filter(|path| path.is_absolute())
    .filter_map(|path| path.canonicalize().ok())
    .collect();
    manifests
        .iter()
        .filter(|manifest| locations.contains(&manifest.folder))
        .map(|manifest| &manifest.config)
        .filter(|config| {
            config.publisher.eq_ignore_ascii_case(publisher)
                && cache
                    .games
                    .get(&config.store_id)
                    .is_none_or(|game| game.families.contains(family))
        })
        .collect()
}
