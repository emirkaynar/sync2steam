use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, Metadata},
    io::{self, Read},
    path::{Component, Path, PathBuf},
};

use serde::Deserialize;
use sync2steam_core::{
    AccessEvidence, InstallationEvidence, InstallationState, Product, ProductEvidence,
    StoreProductId,
};

mod catalog;
mod managed;
pub mod preview;

pub use managed::{is_local_volume, managed_installation};

pub(super) fn steamgriddb_lookup(product: &StoreProductId) -> Option<super::SteamGridDbLookup> {
    let game = EpicId::parse(product.as_str())?;
    Some(super::SteamGridDbLookup {
        platform: "egs",
        id: game.app,
    })
}

const MAX_MANIFESTS: usize = 8192;
const MAX_MANIFEST: u64 = 1024 * 1024;

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Manifest {
    #[serde(default)]
    display_name: String,
    #[serde(default)]
    app_name: String,
    #[serde(default)]
    catalog_namespace: String,
    #[serde(default)]
    catalog_item_id: String,
    #[serde(default)]
    install_location: PathBuf,
    #[serde(default)]
    launch_executable: PathBuf,
    #[serde(default)]
    main_game_app_name: String,
    #[serde(default, rename = "bIsApplication")]
    is_application: bool,
    #[serde(default, rename = "bIsExecutable")]
    is_executable: bool,
    #[serde(default, rename = "bIsIncompleteInstall")]
    incomplete: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EpicId {
    namespace: String,
    catalog_item: String,
    app: String,
}

impl EpicId {
    pub fn artifact(&self) -> &str {
        &self.app
    }

    pub fn release_key(&self) -> String {
        format!("{}:{}:{}", self.namespace, self.catalog_item, self.app)
    }

    pub fn parse(id: &str) -> Option<Self> {
        let mut values = id.strip_prefix("epic:")?.split(':');
        let product = Self::new(values.next()?, values.next()?, values.next()?)?;
        values.next().is_none().then_some(product)
    }

    fn new(namespace: &str, catalog_item: &str, app: &str) -> Option<Self> {
        [namespace, catalog_item, app]
            .iter()
            .all(|id| valid_id(id))
            .then(|| Self {
                namespace: namespace.into(),
                catalog_item: catalog_item.into(),
                app: app.into(),
            })
    }

    fn id(&self) -> Option<StoreProductId> {
        StoreProductId::new(
            "epic",
            &format!("{}:{}:{}", self.namespace, self.catalog_item, self.app),
        )
    }

    fn activation(&self, action: &str) -> String {
        format!(
            "com.epicgames.launcher://apps/{}%3A{}%3A{}?action={action}",
            self.namespace, self.catalog_item, self.app,
        )
    }
}

#[derive(Clone, Debug, Default)]
pub struct EpicSnapshot {
    pub products: Vec<Product>,
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Handoff {
    Launch(EpicId),
    Installer(EpicId),
    Library,
}

impl Handoff {
    pub fn uri(&self) -> Cow<'_, str> {
        match self {
            Self::Launch(game) => game.activation("launch&silent=true").into(),
            Self::Installer(game) => game.activation("installer").into(),
            Self::Library => "com.epicgames.launcher://store/library".into(),
        }
    }
}

/// Resolve one release against current manifests and the local catalog.
pub fn resolve(manifests: &Path, game: &EpicId) -> Handoff {
    resolve_installed(manifests, game).0
}

pub struct InstalledLaunch {
    pub directory: PathBuf,
    pub executable: PathBuf,
}

pub fn resolve_installed(manifests: &Path, game: &EpicId) -> (Handoff, Option<InstalledLaunch>) {
    let Ok((matching, incomplete_scan)) = matching_manifest(manifests, game, false) else {
        return (Handoff::Library, None);
    };
    let status = matching.as_ref().map(Manifest::inspect_installation);
    let action = match status {
        Some((InstallationState::Installed, installed)) => {
            return (Handoff::Launch(game.clone()), installed);
        }
        _ if game
            .id()
            .is_some_and(|id| pending_ids(manifests).contains(&id)) =>
        {
            Handoff::Library
        }
        Some((InstallationState::NotInstalled, _)) if !incomplete_scan => {
            Handoff::Installer(game.clone())
        }
        // The catalog identifies the exact release even when another manifest
        // is unreadable. Epic still decides whether it can show install options.
        None if let Some(id) = game.id()
            && catalog::read_catalog(manifests).is_ok_and(|catalog| {
                catalog.is_some_and(|products| products.iter().any(|product| product.id == id))
            }) =>
        {
            Handoff::Installer(game.clone())
        }
        _ => Handoff::Library,
    };
    (action, None)
}

/// Confirm absence for a known product after resolving its installer handoff.
/// Incomplete scans and pending manifests provide no negative evidence.
pub fn confirmed_uninstalled(manifests: &Path, game: &EpicId) -> bool {
    // Epic moves completed manifests out of Pending. Inspect that directory first
    // so a move between the two scans cannot hide the release from both.
    match matching_manifest(&manifests.join("Pending"), game, true) {
        Ok((None, false)) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        _ => return false,
    }
    let Ok((manifest, false)) = matching_manifest(manifests, game, true) else {
        return false;
    };
    manifest.is_none_or(|manifest| manifest.installation() == InstallationState::NotInstalled)
}

fn matching_manifest(
    manifests: &Path,
    game: &EpicId,
    require_complete_identity: bool,
) -> io::Result<(Option<Manifest>, bool)> {
    let mut matching = None;
    let mut incomplete_scan = false;
    for path in manifest_paths(manifests)? {
        let Ok(manifest) = read_manifest(&path) else {
            incomplete_scan = true;
            continue;
        };
        // An in-progress manifest may omit its application and executable flags.
        let id = if require_complete_identity {
            let Some(id) = manifest.release_id() else {
                incomplete_scan = true;
                continue;
            };
            Some(id)
        } else {
            manifest.id()
        };
        if id.as_ref() == Some(game) && matching.replace(manifest).is_some() {
            return Err(invalid("duplicate Epic manifest identity"));
        }
    }
    Ok((matching, incomplete_scan))
}

fn pending_ids(manifests: &Path) -> BTreeSet<StoreProductId> {
    manifest_paths(&manifests.join("Pending"))
        .into_iter()
        .flatten()
        .filter_map(|path| read_manifest(&path).ok()?.id()?.id())
        .collect()
}

/// Read pending releases before relying on absence from the completed manifest folder.
pub fn pending_releases(manifests: &Path) -> io::Result<BTreeSet<StoreProductId>> {
    let paths = match manifest_paths(&manifests.join("Pending")) {
        Ok(paths) => paths,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(BTreeSet::new()),
        Err(error) => return Err(error),
    };
    paths
        .into_iter()
        .map(|path| {
            read_manifest(&path)?
                .release_id()
                .and_then(|id| id.id())
                .ok_or_else(|| invalid("pending Epic manifest lacks a release identity"))
        })
        .collect()
}

pub fn discover(manifests: &Path) -> EpicSnapshot {
    let mut snapshot = EpicSnapshot::default();
    let mut registered = BTreeMap::new();
    let mut ambiguous = BTreeSet::new();
    match manifest_paths(manifests) {
        Ok(paths) => {
            for path in paths {
                match read_manifest(&path).and_then(Manifest::product) {
                    Ok(Some(product)) => {
                        if ambiguous.contains(&product.id) {
                            continue;
                        }
                        if registered.remove(&product.id).is_some() {
                            ambiguous.insert(product.id);
                            snapshot
                                .warnings
                                .push("Skipped duplicate Epic manifest identity.".into());
                        } else {
                            registered.insert(product.id.clone(), product);
                        }
                    }
                    Ok(None) => {}
                    Err(_) => snapshot
                        .warnings
                        .push("Skipped an unreadable or unsupported Epic manifest.".into()),
                }
            }
        }
        Err(_) => snapshot.warnings.push(
            "Epic legacy install scan is unavailable. Set the Epic manifest directory in Settings."
                .into(),
        ),
    }
    let manifests_read = snapshot.warnings.is_empty();
    match catalog::read_catalog(manifests) {
        Ok(Some(products)) => {
            for mut product in products {
                if !ambiguous.contains(&product.id) {
                    if manifests_read {
                        product.installation = InstallationState::NotInstalled;
                        product.installation_evidence = InstallationEvidence::NoMatchingManifest;
                    }
                    registered.entry(product.id.clone()).or_insert(product);
                }
            }
        }
        Ok(None) => {}
        Err(_) => snapshot
            .warnings
            .push("Epic catalog cache is unreadable or uses an unsupported format.".into()),
    }
    let pending = pending_ids(manifests);
    snapshot.products = registered
        .into_values()
        .map(|mut product| {
            if product.installation != InstallationState::Installed && pending.contains(&product.id)
            {
                product.installation = InstallationState::Installing;
                product.installation_evidence = InstallationEvidence::IncompleteManifest;
            }
            product
        })
        .collect();
    snapshot
        .products
        .sort_by_cached_key(|product| (product.title.to_lowercase(), product.id.clone()));
    snapshot
}

fn manifest_paths(manifests: &Path) -> io::Result<Vec<PathBuf>> {
    if !supported_local_path(manifests) || has_alias(manifests) {
        return Err(invalid(
            "Epic manifest directory must be an absolute local path",
        ));
    }
    let mut paths = Vec::new();
    for entry in fs::read_dir(manifests)? {
        let entry = entry?;
        let path = entry.path();
        if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("item"))
        {
            paths.push(path);
            if paths.len() > MAX_MANIFESTS {
                return Err(invalid("too many Epic manifests"));
            }
        }
    }
    paths.sort();
    Ok(paths)
}

fn read_manifest(path: &Path) -> io::Result<Manifest> {
    let data = read_regular(path, MAX_MANIFEST)?;
    decode_manifest(&data)
}

fn decode_manifest(data: &[u8]) -> io::Result<Manifest> {
    let json = data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(data);
    serde_json::from_slice(json).map_err(Into::into)
}

impl Manifest {
    fn id(&self) -> Option<EpicId> {
        if !self.is_application
            || !self.is_executable
            || (!self.main_game_app_name.is_empty() && self.main_game_app_name != self.app_name)
        {
            return None;
        }
        self.release_id()
    }

    fn release_id(&self) -> Option<EpicId> {
        EpicId::new(
            &self.catalog_namespace,
            &self.catalog_item_id,
            &self.app_name,
        )
    }

    fn product(self) -> io::Result<Option<Product>> {
        if !self.is_application
            || !self.is_executable
            || (!self.main_game_app_name.is_empty() && self.main_game_app_name != self.app_name)
        {
            return Ok(None);
        }
        let id = self
            .id()
            .and_then(|id| id.id())
            .ok_or_else(|| invalid("invalid Epic release identifier"))?;
        let title = clean_title(&self.display_name)
            .ok_or_else(|| invalid("missing or invalid game title"))?;
        let installation = self.installation();
        let installation_evidence = match installation {
            InstallationState::Installed => InstallationEvidence::VerifiedManifest,
            InstallationState::NotInstalled => InstallationEvidence::MissingLocation,
            InstallationState::Installing => InstallationEvidence::IncompleteManifest,
            InstallationState::Unknown => InstallationEvidence::Unknown,
        };
        Ok(Some(Product {
            id,
            installation,
            installation_evidence,
            evidence: ProductEvidence::LocalManifest,
            title,
            access: AccessEvidence::Unknown,
        }))
    }

    fn installation(&self) -> InstallationState {
        self.inspect_installation().0
    }

    fn inspect_installation(&self) -> (InstallationState, Option<InstalledLaunch>) {
        if self.incomplete {
            return (InstallationState::Installing, None);
        }
        if !supported_local_path(&self.install_location)
            || has_alias(&self.install_location)
            || self
                .launch_executable
                .components()
                .any(|part| !matches!(part, Component::Normal(_)))
            || !self
                .launch_executable
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
        {
            return (InstallationState::Unknown, None);
        }
        let installed = match self.install_location.canonicalize() {
            Ok(path) => path,
            Err(error)
                if error.kind() == io::ErrorKind::NotFound
                    && self
                        .install_location
                        .ancestors()
                        .filter(|path| path.is_absolute())
                        .last()
                        .is_some_and(Path::is_dir)
                    && fs::symlink_metadata(&self.install_location)
                        .is_err_and(|error| error.kind() == io::ErrorKind::NotFound) =>
            {
                return (InstallationState::NotInstalled, None);
            }
            Err(_) => return (InstallationState::Unknown, None),
        };
        let executable = installed.join(&self.launch_executable);
        if !has_alias(&executable)
            && let Ok(executable) = executable.canonicalize()
            && executable.starts_with(&installed)
            && executable.is_file()
        {
            (
                InstallationState::Installed,
                Some(InstalledLaunch {
                    directory: installed,
                    executable,
                }),
            )
        } else {
            (InstallationState::Unknown, None)
        }
    }
}

fn supported_local_path(path: &Path) -> bool {
    if !path.is_absolute()
        || path
            .components()
            .any(|part| matches!(part, Component::ParentDir))
    {
        return false;
    }
    #[cfg(windows)]
    {
        use std::path::Prefix;
        matches!(path.components().next(), Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
    }
    #[cfg(not(windows))]
    true
}

fn reparse(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    metadata.file_type().is_symlink()
}

pub(super) fn read_regular(path: &Path, limit: u64) -> io::Result<Vec<u8>> {
    if !supported_local_path(path) || has_alias(path) {
        return Err(invalid("Epic data path uses an unsupported link or volume"));
    }
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_file() || metadata.len() > limit {
        return Err(invalid(
            "Epic data file is unsupported or exceeds the size limit",
        ));
    }
    let mut data = Vec::new();
    File::open(path)?.take(limit + 1).read_to_end(&mut data)?;
    if data.len() as u64 > limit {
        return Err(invalid("Epic data file exceeds the size limit"));
    }
    Ok(data)
}

fn has_alias(path: &Path) -> bool {
    let parents: Vec<_> = path
        .ancestors()
        .filter(|parent| parent.is_absolute())
        .collect();
    parents
        .into_iter()
        .rev()
        .any(|part| fs::symlink_metadata(part).is_ok_and(|metadata| reparse(&metadata)))
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 255
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
}

fn valid_title(title: &str) -> bool {
    !title.trim().is_empty() && title.len() <= 512 && !title.chars().any(char::is_control)
}

fn clean_title(title: &str) -> Option<String> {
    if !valid_title(title) {
        return None;
    }
    if !title.contains('?') {
        return Some(title.to_owned());
    }

    // Epic can put an ASCII '?' where a symbol or apostrophe belongs.
    let mut cleaned = String::with_capacity(title.len());
    let mut start = 0;
    for (index, _) in title.match_indices('?') {
        let preceding = &title[start..index];
        let following = &title[index + 1..];
        cleaned.push_str(preceding);
        if preceding.ends_with(char::is_alphanumeric)
            && let Some(suffix) = following.strip_prefix(['s', 'S'])
            && suffix.chars().next().is_none_or(|character| {
                character.is_whitespace()
                    || (character.is_ascii_punctuation() && !matches!(character, '_' | '?'))
            })
        {
            cleaned.push('\'');
        }
        start = index + 1;
    }
    cleaned.push_str(&title[start..]);
    let cleaned = cleaned.trim();
    valid_title(cleaned).then(|| cleaned.to_owned())
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use serde_json::json;

    use super::*;

    #[test]
    fn discovers_installed_epic_games_with_clean_titles() {
        let root = tempfile::tempdir().unwrap();
        let manifests = root.path().join("Manifests");
        let install = root.path().join("Install");
        fs::create_dir(&manifests).unwrap();
        fs::create_dir(&install).unwrap();
        fs::write(install.join("Game.exe"), []).unwrap();
        let fixtures = [
            ("apex", "Apex Legends?", "Apex Legends"),
            ("lego", "LEGO? 2K Drive", "LEGO 2K Drive"),
            ("director", "Director?s Cut", "Director's Cut"),
            ("unicode", "Pokémon™ — L’été？", "Pokémon™ — L’été？"),
        ];
        for (app, display_name, _) in fixtures
            .into_iter()
            .chain([("empty", "  ??  ", ""), ("control", "Broken?\nTitle", "")])
        {
            let manifest = json!({
                "AppName": app,
                "CatalogNamespace": "namespace",
                "CatalogItemId": app,
                "DisplayName": display_name,
                "InstallLocation": install,
                "LaunchExecutable": "Game.exe",
                "bIsApplication": true,
                "bIsExecutable": true,
            });
            fs::write(manifests.join(format!("{app}.item")), manifest.to_string()).unwrap();
        }

        let snapshot = discover(&manifests);
        assert_eq!(snapshot.warnings.len(), 2);
        assert_eq!(snapshot.products.len(), fixtures.len());
        for (app, _, title) in fixtures {
            let id = format!("epic:namespace:{app}:{app}");
            let product = snapshot
                .products
                .iter()
                .find(|product| product.id.as_str() == id)
                .unwrap();
            assert_eq!(product.title, title);
            assert_eq!(product.installation, InstallationState::Installed);
        }
    }

    #[test]
    fn discovers_uninstalled_epic_games_with_clean_titles() {
        let root = tempfile::tempdir().unwrap();
        let manifests = root.path().join("Manifests");
        let catalog = root.path().join("Catalog");
        fs::create_dir(&manifests).unwrap();
        fs::create_dir(&catalog).unwrap();
        let long_title = format!("{}?", "é".repeat(257));
        let fixtures = [
            ("apex", "Apex Legends?", "Apex Legends"),
            ("lego", "LEGO? 2K Drive", "LEGO 2K Drive"),
            ("director", "Director?s Cut", "Director's Cut"),
            ("unicode", "Pokémon?™ — L’été？", "Pokémon™ — L’été？"),
            ("suffix", "A?side Story", "Aside Story"),
        ];
        let items: Vec<_> = fixtures
            .into_iter()
            .chain([
                ("empty", "  ??  ", ""),
                ("control", "Broken?\nTitle", ""),
                ("long", &long_title, ""),
            ])
            .map(|(app, title, _)| {
                json!({
                    "id": app,
                    "namespace": "namespace",
                    "title": title,
                    "categories": [{"path": "games"}],
                    "releaseInfo": [{"appId": app, "platform": ["Windows"]}],
                })
            })
            .collect();
        fs::write(
            catalog.join("catcache.bin"),
            STANDARD.encode(serde_json::to_vec(&items).unwrap()),
        )
        .unwrap();

        let snapshot = discover(&manifests);
        assert!(snapshot.warnings.is_empty());
        assert_eq!(snapshot.products.len(), fixtures.len());
        for (app, _, title) in fixtures {
            let id = format!("epic:namespace:{app}:{app}");
            let product = snapshot
                .products
                .iter()
                .find(|product| product.id.as_str() == id)
                .unwrap();
            assert_eq!(product.title, title);
            assert_eq!(product.installation, InstallationState::NotInstalled);
        }
    }
}
