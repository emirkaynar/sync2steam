use std::time::{Instant, SystemTime};

use super::*;

const MAX_DIRECTORY_ENTRIES: usize = 16_384;
const MAX_SCAN_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Eq, PartialEq)]
struct Stamp {
    len: u64,
    created: Option<SystemTime>,
    modified: SystemTime,
}

impl Stamp {
    fn new(metadata: &Metadata) -> io::Result<Self> {
        Ok(Self {
            len: metadata.len(),
            created: metadata.created().ok(),
            modified: metadata.modified()?,
        })
    }
}

#[derive(Eq, PartialEq)]
struct Directory {
    stamp: Stamp,
    manifests: BTreeMap<PathBuf, Stamp>,
}

impl Directory {
    fn read(path: &Path, deadline: Instant) -> io::Result<Self> {
        if !is_local_volume(path) || has_alias(path) {
            return Err(invalid("unsupported Epic manifest directory"));
        }
        let metadata = fs::symlink_metadata(path)?;
        if !metadata.is_dir() || reparse(&metadata) {
            return Err(invalid("unsupported Epic manifest directory"));
        }
        let mut manifests = BTreeMap::new();
        for (index, entry) in fs::read_dir(path)?.enumerate() {
            if index >= MAX_DIRECTORY_ENTRIES || Instant::now() >= deadline {
                return Err(invalid("Epic manifest scan exceeded its budget"));
            }
            let entry = entry?;
            let path = entry.path();
            if path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("item"))
            {
                let metadata = fs::symlink_metadata(&path)?;
                if manifests.len() >= MAX_MANIFESTS || !metadata.is_file() || reparse(&metadata) {
                    return Err(invalid("unsupported Epic manifest entry"));
                }
                manifests.insert(path, Stamp::new(&metadata)?);
            }
        }
        Ok(Self {
            stamp: Stamp::new(&metadata)?,
            manifests,
        })
    }
}

fn pending(path: &Path, deadline: Instant) -> io::Result<Option<Directory>> {
    match Directory::read(path, deadline) {
        Ok(directory) => Ok(Some(directory)),
        Err(error)
            if error.kind() == io::ErrorKind::NotFound
                && fs::symlink_metadata(path)
                    .is_err_and(|error| error.kind() == io::ErrorKind::NotFound) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

fn observe(
    root: &Path,
    wanted: &BTreeSet<String>,
    deadline: Instant,
    after_pending: impl FnOnce(),
) -> io::Result<BTreeMap<String, InstallationState>> {
    let pending_root = root.join("Pending");
    let pending_before = pending(&pending_root, deadline)?;
    let mut bytes = 0;
    let mut in_progress = BTreeSet::new();
    let mut completed = BTreeMap::new();
    let mut read = |directory: &Directory| {
        directory
            .manifests
            .iter()
            .map(|(path, stamp)| {
                bytes += stamp.len;
                if Instant::now() >= deadline || bytes > MAX_SCAN_BYTES {
                    return Err(invalid("Epic manifest scan exceeded its budget"));
                }
                let manifest = decode_manifest(&read_regular(path, stamp.len.min(MAX_MANIFEST))?)?;
                let id = manifest
                    .release_id()
                    .and_then(|id| id.id())
                    .ok_or_else(|| invalid("Epic manifest lacks a release identity"))?;
                Ok((id, manifest))
            })
            .collect::<io::Result<Vec<_>>>()
    };
    if let Some(directory) = &pending_before {
        for (id, _) in read(directory)? {
            if wanted.contains(id.as_str()) {
                in_progress.insert(id.to_string());
            }
        }
    }
    after_pending();
    let completed_before = Directory::read(root, deadline)?;
    for (id, manifest) in read(&completed_before)? {
        if !wanted.contains(id.as_str()) {
            continue;
        }
        let status = if manifest.id().is_some() && is_local_volume(&manifest.install_location) {
            manifest.installation()
        } else {
            InstallationState::Unknown
        };
        completed
            .entry(id.to_string())
            .and_modify(|status| *status = InstallationState::Unknown)
            .or_insert(status);
    }
    if Instant::now() >= deadline
        || Directory::read(root, deadline)? != completed_before
        || pending(&pending_root, deadline)? != pending_before
    {
        return Err(invalid("Epic manifests changed during the scan"));
    }
    Ok(wanted
        .iter()
        .map(|id| {
            let status = if in_progress.contains(id) {
                // Completed and Pending can overlap during a move.
                InstallationState::Installing
            } else {
                completed
                    .get(id)
                    .copied()
                    .unwrap_or(InstallationState::NotInstalled)
            };
            (id.clone(), status)
        })
        .collect())
}

/// Require an absolute local path and exclude mapped network drives on Windows.
pub fn is_local_volume(path: &Path) -> bool {
    if !supported_local_path(path) {
        return false;
    }
    #[cfg(windows)]
    {
        use std::path::Prefix;
        use windows_sys::Win32::{
            Storage::FileSystem::GetDriveTypeW,
            System::WindowsProgramming::{DRIVE_FIXED, DRIVE_RAMDISK, DRIVE_REMOVABLE},
        };

        let Some(Component::Prefix(prefix)) = path.components().next() else {
            return false;
        };
        let (Prefix::Disk(drive) | Prefix::VerbatimDisk(drive)) = prefix.kind() else {
            return false;
        };
        let root = [u16::from(drive), u16::from(b':'), u16::from(b'\\'), 0];
        // SAFETY: the buffer is a null-terminated drive root and Windows only reads it.
        let kind = unsafe { GetDriveTypeW(root.as_ptr()) };
        matches!(kind, DRIVE_FIXED | DRIVE_RAMDISK | DRIVE_REMOVABLE)
    }
    #[cfg(not(windows))]
    true
}

/// Read local installation evidence for exact release IDs from verified managed bindings.
/// Absence needs a complete, stable manifest scan. The catalog supplies no evidence here.
pub fn managed_installation(
    root: &Path,
    wanted: &BTreeSet<String>,
    deadline: Instant,
) -> BTreeMap<String, InstallationState> {
    let supported = wanted
        .iter()
        .filter(|id| EpicId::parse(id).is_some())
        .cloned()
        .collect::<BTreeSet<_>>();
    let observations = if supported.is_empty() {
        BTreeMap::new()
    } else {
        observe(root, &supported, deadline, || {}).unwrap_or_default()
    };
    wanted
        .iter()
        .map(|id| {
            (
                id.clone(),
                observations
                    .get(id)
                    .copied()
                    .unwrap_or(InstallationState::Unknown),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    const ID: &str = "epic:ns:item:game";

    fn observed(root: &Path) -> InstallationState {
        managed_installation(
            root,
            &BTreeSet::from([ID.into()]),
            Instant::now() + Duration::from_secs(5),
        )[ID]
    }

    #[test]
    fn stable_absence_requires_a_readable_root_and_pending_records() {
        let root = tempfile::tempdir().unwrap();
        let manifests = root.path().join("Manifests");
        assert_eq!(observed(&manifests), InstallationState::Unknown);
        fs::create_dir(&manifests).unwrap();
        assert_eq!(observed(&manifests), InstallationState::NotInstalled);

        let pending = manifests.join("Pending");
        fs::create_dir(&pending).unwrap();
        fs::write(pending.join("a.item"), b"{").unwrap();
        assert_eq!(observed(&manifests), InstallationState::Unknown);
        fs::write(
            pending.join("a.item"),
            br#"{"CatalogNamespace":"ns","CatalogItemId":"item","AppName":"game"}"#,
        )
        .unwrap();
        assert_eq!(observed(&manifests), InstallationState::Installing);
    }

    #[test]
    fn duplicate_matches_and_missing_executable_keep_last_published_status() {
        let root = tempfile::tempdir().unwrap();
        let game = root.path().join("game");
        let manifests = root.path().join("Manifests");
        fs::create_dir(&game).unwrap();
        fs::create_dir(&manifests).unwrap();
        fs::write(game.join("game.exe"), []).unwrap();
        let manifest = serde_json::json!({
            "CatalogNamespace": "ns", "CatalogItemId": "item", "AppName": "game",
            "bIsApplication": true, "bIsExecutable": true,
            "InstallLocation": game, "LaunchExecutable": "game.exe"
        })
        .to_string();
        fs::write(manifests.join("a.item"), &manifest).unwrap();
        assert_eq!(observed(&manifests), InstallationState::Installed);
        fs::write(manifests.join("b.item"), &manifest).unwrap();
        assert_eq!(observed(&manifests), InstallationState::Unknown);
        fs::remove_file(manifests.join("b.item")).unwrap();
        fs::remove_file(game.join("game.exe")).unwrap();
        assert_eq!(observed(&manifests), InstallationState::Unknown);
        fs::remove_file(manifests.join("a.item")).unwrap();
        assert_eq!(observed(&manifests), InstallationState::NotInstalled);
    }

    #[test]
    fn completed_move_while_reading_pending_requires_a_new_observation() {
        let root = tempfile::tempdir().unwrap();
        let manifests = root.path().join("Manifests");
        let pending = manifests.join("Pending");
        fs::create_dir_all(&pending).unwrap();
        let game = root.path().join("game");
        fs::create_dir(&game).unwrap();
        fs::write(game.join("game.exe"), []).unwrap();
        let source = pending.join("install.item");
        let target = manifests.join("install.item");
        fs::write(
            &source,
            serde_json::json!({
                "CatalogNamespace": "ns", "CatalogItemId": "item", "AppName": "game",
                "bIsApplication": true, "bIsExecutable": true,
                "InstallLocation": game, "LaunchExecutable": "game.exe"
            })
            .to_string(),
        )
        .unwrap();
        let result = observe(
            &manifests,
            &BTreeSet::from([ID.into()]),
            Instant::now() + Duration::from_secs(5),
            || {
                fs::rename(&source, &target).unwrap();
            },
        );
        assert!(result.is_err());
        assert_eq!(observed(&manifests), InstallationState::Installed);
    }
}
