use std::{
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
    fs, io,
    path::{Component, Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};

use serde::Deserialize;
use sync2steam_core::{
    AccessEvidence, InstallationEvidence, InstallationState, Product, ProductEvidence,
    StoreProductId,
};

use super::{
    EpicId, EpicSnapshot, Handoff, InstalledLaunch, catalog::PreviewCatalog, clean_title,
    has_alias, invalid, is_local_volume, read_regular, reparse, valid_id,
};

#[cfg(test)]
mod tests;

const MAX_JOURNAL_BYTES: u64 = 16 * 1024 * 1024;
const MAX_LINE_BYTES: usize = 64 * 1024;
const MAX_LINES: usize = 65_536;
const SCAN_TIMEOUT: Duration = Duration::from_secs(5);
const JOURNAL_FILE: &str = "installations.jsonl";

#[derive(Deserialize)]
struct Header {
    version: u32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Row {
    installation_id: String,
    namespace: Option<String>,
    item_id: Option<String>,
    artifact_id: Option<String>,
    complete: Option<bool>,
    deleted: Option<bool>,
    removed: Option<bool>,
    uninstalled: Option<bool>,
    platform: Option<String>,
    pending_version: Option<String>,
    parent_installation_id: Option<String>,
    main_artifact_id: Option<String>,
    is_fab: Option<bool>,
    dir: Option<PathBuf>,
    launch_executable: Option<PathBuf>,
    display_name: Option<String>,
    title: Option<String>,
    #[serde(skip)]
    deleted_directory: Option<PathBuf>,
}

impl Row {
    fn release(&self) -> Option<EpicId> {
        EpicId::new(
            self.namespace.as_deref()?,
            self.item_id.as_deref()?,
            self.artifact_id.as_deref()?,
        )
    }

    fn is_windows_game(&self) -> bool {
        self.platform
            .as_deref()
            .is_some_and(|platform| platform.eq_ignore_ascii_case("Windows"))
            && self.is_fab != Some(true)
            && !self
                .parent_installation_id
                .as_deref()
                .is_some_and(|parent| !parent.is_empty())
            && !self
                .main_artifact_id
                .as_deref()
                .is_some_and(|main| !main.is_empty() && Some(main) != self.artifact_id.as_deref())
    }

    fn pending(&self) -> bool {
        (self.complete == Some(false) || self.has_pending_version())
            && !self.possible_removal()
            && self.is_windows_game()
    }

    fn has_pending_version(&self) -> bool {
        self.pending_version
            .as_deref()
            .is_some_and(|version| !version.is_empty())
    }

    fn possible_removal(&self) -> bool {
        self.deleted == Some(true) || self.removed == Some(true) || self.uninstalled == Some(true)
    }

    fn completed_paths(&self) -> Option<(&Path, &Path)> {
        if self.complete != Some(true)
            || self.has_pending_version()
            || !self.is_windows_game()
            || self.removed == Some(true)
            || self.uninstalled == Some(true)
        {
            return None;
        }
        let directory = self.dir.as_deref()?;
        let relative = self.launch_executable.as_deref()?;
        if !safe_local_path(directory)
            || !relative.components().all(|part| {
                matches!(part, Component::Normal(name) if ordinary_name(&name.to_string_lossy()))
            })
            || !relative
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
        {
            return None;
        }
        Some((directory, relative))
    }

    fn manifest(&self) -> PathBuf {
        PathBuf::from(".egstore").join(format!("{}.manifest", self.installation_id))
    }

    fn installed(&self) -> Option<InstalledLaunch> {
        if self.deleted == Some(true) {
            return None;
        }
        let (directory, relative) = self.completed_paths()?;
        let directory = directory.canonicalize().ok()?;
        if !safe_local_path(&directory) || !directory.is_dir() {
            return None;
        }
        confined_file(&directory, &self.manifest())?;
        let executable = confined_file(&directory, relative)?;
        Some(InstalledLaunch {
            directory,
            executable,
        })
    }

    fn deletion_confirmed(&self) -> bool {
        let Some(directory) = &self.deleted_directory else {
            return false;
        };
        if !safe_local_path(directory) {
            return false;
        }
        let manifest = directory.join(self.manifest());
        // Verify the drive root and every existing ancestor. A missing local
        // manifest corroborates the tombstone, while an alias or error does not.
        let parents: Vec<_> = manifest.ancestors().skip(1).collect();
        for (index, parent) in parents.into_iter().rev().enumerate() {
            match fs::symlink_metadata(parent) {
                Ok(metadata) if metadata.is_dir() && !reparse(&metadata) => {}
                Err(error) if index != 0 && error.kind() == io::ErrorKind::NotFound => {}
                _ => return false,
            }
        }
        fs::symlink_metadata(manifest).is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
    }

    fn display_title(&self) -> Option<String> {
        self.display_name
            .as_deref()
            .and_then(clean_title)
            .or_else(|| self.title.as_deref().and_then(clean_title))
    }
}

struct CompletedInstall {
    directory: PathBuf,
    executable: PathBuf,
}

impl CompletedInstall {
    fn from_row(row: &Row) -> Option<Self> {
        let (directory, executable) = row.completed_paths()?;
        Some(Self {
            directory: directory.to_path_buf(),
            executable: executable.to_path_buf(),
        })
    }

    fn matches_paths(&self, row: &Row) -> bool {
        row.dir.as_ref().is_none_or(|path| *path == self.directory)
            && row
                .launch_executable
                .as_ref()
                .is_none_or(|path| *path == self.executable)
    }
}

struct InstallationHistory {
    latest: Row,
    completion: Option<CompletedInstall>,
}

#[derive(Eq, PartialEq)]
struct Stamp {
    len: u64,
    modified: SystemTime,
    created: Option<SystemTime>,
}

impl Stamp {
    fn read(path: &Path) -> io::Result<Self> {
        if !safe_local_path(path) {
            return Err(invalid("unsupported Epic Preview journal path"));
        }
        let metadata = fs::symlink_metadata(path)?;
        if !metadata.is_file() || reparse(&metadata) || metadata.len() > MAX_JOURNAL_BYTES {
            return Err(invalid("unsupported Epic Preview journal file"));
        }
        Ok(Self {
            len: metadata.len(),
            modified: metadata.modified()?,
            created: metadata.created().ok(),
        })
    }
}

struct Journal {
    stamp: Stamp,
    partial: bool,
    releases: BTreeMap<StoreProductId, Vec<Row>>,
}

impl Journal {
    fn read(root: &Path, deadline: Instant) -> io::Result<Self> {
        if Instant::now() >= deadline {
            return Err(invalid("Epic Preview journal scan exceeded its budget"));
        }
        let path = root.join(JOURNAL_FILE);
        let stamp = Stamp::read(&path)?;
        let bytes = read_regular(&path, stamp.len)?;
        let json = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
        let mut lines = json.split(|byte| *byte == b'\n');
        let header = lines.next().filter(|line| line.len() <= MAX_LINE_BYTES);
        if header
            .and_then(|line| serde_json::from_slice::<Header>(line).ok())
            .is_none_or(|header| header.version != 1)
        {
            return Err(invalid("unsupported Epic Preview journal header"));
        }

        // The v1 file appends state transitions. A later row for the same install
        // supersedes an earlier one even if the earlier files still exist.
        let mut latest: BTreeMap<String, InstallationHistory> = BTreeMap::new();
        let mut partial = false;
        for (index, line) in lines.enumerate() {
            if index >= MAX_LINES || Instant::now() >= deadline {
                return Err(invalid("Epic Preview journal scan exceeded its budget"));
            }
            if line.len() > MAX_LINE_BYTES {
                partial = true;
                continue;
            }
            if line.iter().all(u8::is_ascii_whitespace) {
                continue;
            }
            let Ok(mut row) = serde_json::from_slice::<Row>(line) else {
                partial = true;
                continue;
            };
            if !valid_id(&row.installation_id) || !ordinary_name(&row.installation_id) {
                partial = true;
                continue;
            }
            // Windows manifest names can alias by case. Keep the exact key on the
            // record and reject a journal with two spellings of that filename.
            let file_key = row.installation_id.to_ascii_lowercase();
            if latest
                .get(&file_key)
                .is_some_and(|history| history.latest.installation_id != row.installation_id)
            {
                partial = true;
                continue;
            }
            if row.deleted == Some(true) {
                // Preview can mark the row incomplete before appending a key-only
                // deletion. Only a matching earlier completion can corroborate it.
                if let Some(history) = latest.get_mut(&file_key) {
                    let previous = &mut history.latest;
                    if row
                        .release()
                        .is_some_and(|id| Some(id) != previous.release())
                    {
                        partial = true;
                    } else {
                        history.completion =
                            history.completion.take().filter(|c| c.matches_paths(&row));
                        previous.deleted = Some(true);
                        previous.deleted_directory =
                            history.completion.as_ref().map(|c| c.directory.clone());
                    }
                    continue;
                }
                if row.release().is_none() {
                    continue;
                }
                row.complete = None;
            }
            if row.release().is_none() {
                partial = true;
                continue;
            }
            let completion = CompletedInstall::from_row(&row);
            match latest.entry(file_key) {
                Entry::Occupied(mut entry) => {
                    let history = entry.get_mut();
                    let same_release = history.latest.release() == row.release();
                    if !same_release {
                        partial = true;
                    }
                    history.completion = completion.or_else(|| {
                        history.completion.take().filter(|previous| {
                            same_release
                                && !history.latest.possible_removal()
                                && !row.possible_removal()
                                && row.is_windows_game()
                                && previous.matches_paths(&row)
                        })
                    });
                    history.latest = row;
                }
                Entry::Vacant(entry) => {
                    entry.insert(InstallationHistory {
                        latest: row,
                        completion,
                    });
                }
            }
        }
        let mut releases: BTreeMap<_, Vec<_>> = BTreeMap::new();
        for InstallationHistory { latest: row, .. } in latest.into_values() {
            if let Some(id) = row.release().and_then(|release| release.id()) {
                releases.entry(id).or_default().push(row);
            } else {
                partial = true;
            }
        }
        let mut journal = Self {
            stamp,
            partial,
            releases,
        };
        journal.partial |= !journal.stable(root, deadline);
        Ok(journal)
    }

    fn stable(&self, root: &Path, deadline: Instant) -> bool {
        Instant::now() < deadline
            && Stamp::read(&root.join(JOURNAL_FILE)).is_ok_and(|stamp| stamp == self.stamp)
    }
}

pub(crate) fn safe_local_path(path: &Path) -> bool {
    is_local_volume(path)
        && path.components().all(|part| match part {
            Component::Normal(name) => ordinary_name(&name.to_string_lossy()),
            _ => true,
        })
        && !has_alias(path)
}

fn ordinary_name(name: &str) -> bool {
    if name.is_empty()
        || name.ends_with([' ', '.'])
        || name.contains([':', '/', '\\', '<', '>', '"', '|', '?', '*'])
        || name.chars().any(char::is_control)
    {
        return false;
    }
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    !matches!(
        stem.as_str(),
        "AUX" | "CON" | "CONIN$" | "CONOUT$" | "NUL" | "PRN"
    ) && !stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|number| {
            matches!(
                number,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
}

fn confined_file(directory: &Path, relative: &Path) -> Option<PathBuf> {
    let path = directory.join(relative);
    if has_alias(&path) {
        return None;
    }
    let metadata = fs::symlink_metadata(&path).ok()?;
    if !metadata.is_file() || reparse(&metadata) {
        return None;
    }
    let path = path.canonicalize().ok()?;
    (path.starts_with(directory) && !has_alias(&path) && path.is_file()).then_some(path)
}

enum Observed<'a> {
    Installed(&'a Row, InstalledLaunch),
    Pending,
    Deleted,
    Unknown,
}

impl Observed<'_> {
    fn state(&self) -> InstallationState {
        match self {
            Self::Installed(..) => InstallationState::Installed,
            Self::Pending => InstallationState::Installing,
            Self::Deleted => InstallationState::NotInstalled,
            Self::Unknown => InstallationState::Unknown,
        }
    }
}

fn observe(rows: &[Row], deadline: Instant) -> Observed<'_> {
    let mut installed = None;
    let mut pending = false;
    let mut all_deleted = !rows.is_empty();
    for row in rows {
        if Instant::now() >= deadline {
            return Observed::Unknown;
        }
        pending |= row.pending();
        all_deleted = all_deleted && row.deletion_confirmed();
        if let Some(launch) = row.installed()
            && installed
                .replace(Observed::Installed(row, launch))
                .is_some()
        {
            return Observed::Unknown;
        }
    }
    if pending {
        return Observed::Pending;
    }
    if all_deleted {
        return Observed::Deleted;
    }
    installed.unwrap_or(Observed::Unknown)
}

/// Discover exact release records and eligible local catalog candidates. Local evidence
/// says nothing about whether the active Epic account owns a release.
pub fn discover(root: &Path) -> EpicSnapshot {
    let deadline = Instant::now() + SCAN_TIMEOUT;
    let mut snapshot = EpicSnapshot::default();
    let journal = Journal::read(root, deadline);
    let catalog = PreviewCatalog::read(root).unwrap_or_else(|_| {
        snapshot
            .warnings
            .push("Epic Preview catalog cache is unreadable or uses an unsupported format.".into());
        PreviewCatalog::default()
    });
    let mut products = BTreeMap::new();
    if let Ok(journal) = journal {
        for (id, rows) in &journal.releases {
            let Some(release) = EpicId::parse(id.as_str()) else {
                continue;
            };
            let status = if journal.partial {
                Observed::Unknown
            } else {
                observe(rows, deadline)
            };
            let row = match &status {
                Observed::Installed(row, _) => Some(*row),
                _ => rows.iter().find(|row| {
                    row.is_windows_game()
                        && (row.pending()
                            || row
                                .launch_executable
                                .as_ref()
                                .is_some_and(|p| !p.as_os_str().is_empty()))
                }),
            };
            let Some(row) = row else {
                continue;
            };
            let title = catalog
                .title(&release, id)
                .map(str::to_owned)
                .or_else(|| row.display_title())
                .or_else(|| match &status {
                    Observed::Installed(_, launch) => {
                        launch.directory.file_name()?.to_str().and_then(clean_title)
                    }
                    _ => None,
                })
                .unwrap_or_else(|| release.artifact().to_owned());
            let installation_evidence = match status {
                Observed::Installed(..) => InstallationEvidence::VerifiedManifest,
                Observed::Pending => InstallationEvidence::IncompleteManifest,
                Observed::Deleted => InstallationEvidence::NoMatchingManifest,
                Observed::Unknown => InstallationEvidence::Unknown,
            };
            products.insert(
                id.clone(),
                Product {
                    id: id.clone(),
                    title,
                    evidence: ProductEvidence::LocalManifest,
                    access: AccessEvidence::Unknown,
                    installation: status.state(),
                    installation_evidence,
                },
            );
        }
        for (id, mut candidate) in catalog.into_candidates() {
            if !journal.releases.contains_key(&id) {
                candidate.installation = InstallationState::NotInstalled;
                candidate.installation_evidence = InstallationEvidence::NoMatchingInstallRecord;
            }
            products.entry(id).or_insert(candidate);
        }
        // A changing or partial journal cannot establish that any release is absent.
        if journal.partial || !journal.stable(root, deadline) {
            snapshot
                .warnings
                .push("Epic Preview installation scan was incomplete.".into());
            for product in products.values_mut() {
                product.installation = InstallationState::Unknown;
                product.installation_evidence = InstallationEvidence::Unknown;
            }
        }
    } else {
        snapshot.warnings.push(
            "Epic Preview installation journal is unavailable or uses an unsupported format."
                .into(),
        );
        products = catalog.into_candidates();
    }
    snapshot.products = products.into_values().collect();
    snapshot
        .products
        .sort_by_cached_key(|product| (product.title.to_lowercase(), product.id.clone()));
    snapshot
}

/// Revalidate exact release evidence at launch time. An eligible local catalog entry
/// can request Epic's installer UI if no journal record conflicts with the request.
pub fn resolve_installed(root: &Path, game: &EpicId) -> (Handoff, Option<InstalledLaunch>) {
    let deadline = Instant::now() + SCAN_TIMEOUT;
    let Some(id) = game.id() else {
        return (Handoff::Library, None);
    };
    let Ok(journal) = Journal::read(root, deadline) else {
        return (Handoff::Library, None);
    };
    if journal.partial {
        return (Handoff::Library, None);
    }
    if let Some(rows) = journal.releases.get(&id) {
        let status = observe(rows, deadline);
        if journal.stable(root, deadline) {
            match status {
                Observed::Installed(_, launch) => {
                    return (Handoff::Launch(game.clone()), Some(launch));
                }
                Observed::Deleted => return (Handoff::Installer(game.clone()), None),
                _ => {}
            }
        }
    } else if PreviewCatalog::read(root).is_ok_and(|catalog| catalog.has_candidate(&id))
        && journal.stable(root, deadline)
    {
        return (Handoff::Installer(game.clone()), None);
    }
    (Handoff::Library, None)
}

/// Observe managed releases in one bounded scan. Only explicit tombstones with local
/// filesystem corroboration can confirm absence. Other uncertain records preserve the last status.
pub fn managed_installation(
    root: &Path,
    wanted: &BTreeSet<String>,
    deadline: Instant,
) -> BTreeMap<String, InstallationState> {
    release_installation(root, wanted, deadline, false)
}

/// For cover rendering, a known Windows release missing from a complete journal
/// can use its uninstalled appearance. This does not establish Steam shortcut status.
pub fn portrait_installation(
    root: &Path,
    wanted: &BTreeSet<String>,
    deadline: Instant,
) -> BTreeMap<String, InstallationState> {
    release_installation(root, wanted, deadline, true)
}

fn release_installation(
    root: &Path,
    wanted: &BTreeSet<String>,
    deadline: Instant,
    use_catalog_absence: bool,
) -> BTreeMap<String, InstallationState> {
    let mut observations: BTreeMap<_, _> = wanted
        .iter()
        .map(|id| (id.clone(), InstallationState::Unknown))
        .collect();
    if wanted.is_empty() {
        return observations;
    }
    let Ok(journal) = Journal::read(root, deadline) else {
        return observations;
    };
    if journal.partial {
        return observations;
    }
    if use_catalog_absence
        && journal
            .releases
            .keys()
            .filter(|id| wanted.contains(id.as_str()))
            .count()
            < wanted.len()
        && Instant::now() < deadline
        && let Ok(catalog) = PreviewCatalog::read(root)
    {
        for id in catalog.into_candidates().into_keys() {
            if !journal.releases.contains_key(&id)
                && let Some(state) = observations.get_mut(id.as_str())
            {
                *state = InstallationState::NotInstalled;
            }
        }
    }
    for (id, rows) in &journal.releases {
        if let Some(status) = observations.get_mut(id.as_str()) {
            *status = observe(rows, deadline).state();
        }
    }
    if !journal.stable(root, deadline) {
        for status in observations.values_mut() {
            *status = InstallationState::Unknown;
        }
    }
    observations
}
