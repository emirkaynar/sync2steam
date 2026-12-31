//! Local Xbox PC evidence and revalidated launch actions.

use std::collections::BTreeSet;
use sync2steam_core::{Product, StoreProductId};

#[cfg(not(target_arch = "wasm32"))]
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};
#[cfg(not(target_arch = "wasm32"))]
use sync2steam_core::{AccessEvidence, InstallationEvidence, InstallationState, ProductEvidence};

#[cfg(not(target_arch = "wasm32"))]
mod cache;
#[cfg(all(not(target_arch = "wasm32"), any(test, windows)))]
mod config;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;
#[cfg(windows)]
mod windows;

#[cfg(not(target_arch = "wasm32"))]
const SCAN_LIMIT: Duration = Duration::from_secs(4);
#[cfg(not(target_arch = "wasm32"))]
const MAX_ENTRIES: usize = 10_000;

#[derive(Default)]
pub struct XboxSnapshot {
    pub products: Vec<Product>,
    /// Products visible through the PC Game Pass catalog alone.
    pub game_pass: BTreeSet<StoreProductId>,
    pub warnings: Vec<&'static str>,
}

#[derive(Debug, Eq, PartialEq)]
pub enum XboxAction {
    Activate(String),
    Store(String),
}

pub fn valid_product_id(id: &str) -> bool {
    id.len() == 12
        && id
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
}

#[cfg(not(target_arch = "wasm32"))]
fn valid_family(family: &str) -> bool {
    family.split_once('_').is_some_and(|(name, publisher)| {
        (3..=50).contains(&name.len())
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
            && publisher.len() == 13
            && publisher.bytes().all(|b| b.is_ascii_alphanumeric())
    })
}

#[cfg(not(target_arch = "wasm32"))]
fn valid_title(title: &str) -> Option<&str> {
    let title = title.trim();
    (!title.is_empty() && title.len() <= 512 && !title.chars().any(char::is_control))
        .then_some(title)
}

#[cfg(not(target_arch = "wasm32"))]
pub fn scan() -> XboxSnapshot {
    scan_local(None).0
}

#[cfg(target_arch = "wasm32")]
pub fn scan() -> XboxSnapshot {
    XboxSnapshot::default()
}

#[cfg(target_arch = "wasm32")]
pub fn resolve(_: &StoreProductId) -> Result<XboxAction, String> {
    Err("Xbox PC activation requires Windows.".into())
}

#[cfg(not(target_arch = "wasm32"))]
pub fn resolve(product: &StoreProductId) -> Result<XboxAction, String> {
    let id = product
        .as_str()
        .strip_prefix("xbox:")
        .filter(|id| valid_product_id(id))
        .ok_or("Invalid Xbox Store product ID.")?;
    let (snapshot, installed) = scan_local(Some(id));
    resolve_evidence(product, id, snapshot, installed)
}

#[cfg(not(target_arch = "wasm32"))]
fn resolve_evidence(
    product: &StoreProductId,
    id: &str,
    snapshot: XboxSnapshot,
    mut installed: Installs,
) -> Result<XboxAction, String> {
    let row = snapshot
        .products
        .iter()
        .find(|row| &row.id == product)
        .ok_or("Xbox PC product could not be verified in local sources.")?;
    match row.installation {
        InstallationState::Installed => {
            let mut apps = installed.launches.remove(id).unwrap_or_default();
            if apps.len() == 1 {
                return Ok(XboxAction::Activate(apps.pop_first().expect("one app")));
            }
            Err("Xbox PC game has no unique registered launch entry.".into())
        }
        InstallationState::NotInstalled => Ok(XboxAction::Store(id.to_owned())),
        _ => Err("Xbox PC installation could not be verified.".into()),
    }
}

#[derive(Default)]
#[cfg(not(target_arch = "wasm32"))]
struct Installs {
    launches: BTreeMap<String, BTreeSet<String>>,
    titles: BTreeMap<String, String>,
    uncertain: BTreeSet<String>,
    complete: bool,
}

#[cfg(not(target_arch = "wasm32"))]
fn scan_local(target: Option<&str>) -> (XboxSnapshot, Installs) {
    let deadline = Instant::now() + SCAN_LIMIT;
    let cache_path = std::env::var_os("LOCALAPPDATA").map(|dir| {
        std::path::PathBuf::from(dir)
            .join("Packages/Microsoft.GamingApp_8wekyb3d8bbwe/LocalState/AsyncCache.db")
    });
    let cached = cache_path
        .as_deref()
        .map(|path| cache::read(path, target, deadline));
    let mut warnings = Vec::new();
    let cache = match cached {
        Some(Ok(cache)) => cache,
        Some(Err(error)) if error.kind() != std::io::ErrorKind::NotFound => {
            warnings.push("Xbox app cache is unreadable or uses an unsupported format.");
            cache::Cache::default()
        }
        _ => cache::Cache::default(),
    };
    if cache.partial {
        warnings.push("Some Xbox app cache records could not be verified.");
    }
    #[cfg(windows)]
    let installed = windows::installed(&cache, target, deadline);
    #[cfg(not(windows))]
    let installed = Installs::default();
    if cfg!(windows) && !installed.complete {
        warnings.push("Windows Xbox PC installation scan is incomplete.");
    }
    let mut snapshot = merge(cache, &installed);
    snapshot.warnings = warnings;
    (snapshot, installed)
}

#[cfg(not(target_arch = "wasm32"))]
fn merge(cache: cache::Cache, installs: &Installs) -> XboxSnapshot {
    let mut snapshot = XboxSnapshot::default();
    let mut ids = cache
        .games
        .keys()
        .chain(installs.titles.keys())
        .collect::<BTreeSet<_>>();
    ids.extend(installs.launches.keys());
    for id in ids {
        let Some(title) = cache
            .games
            .get(id)
            .map(|game| &game.title)
            .or_else(|| installs.titles.get(id))
        else {
            continue;
        };
        let installed = installs.launches.contains_key(id);
        let owned = cache.owned.contains(id);
        let history = cache.history.contains(id);
        let game_pass = cache.game_pass.contains(id) && !owned && !history;
        if !(installed || owned || history || game_pass) {
            continue;
        }
        let uncertain = installs.uncertain.contains(id);
        let Some(id) = StoreProductId::new("xbox", id) else {
            continue;
        };
        if game_pass {
            snapshot.game_pass.insert(id.clone());
        }
        let (installation, installation_evidence) = if installed {
            (
                InstallationState::Installed,
                InstallationEvidence::VerifiedManifest,
            )
        } else if installs.complete && !uncertain {
            (
                InstallationState::NotInstalled,
                InstallationEvidence::NoMatchingInstallRecord,
            )
        } else {
            (InstallationState::Unknown, InstallationEvidence::Unknown)
        };
        snapshot.products.push(Product {
            id,
            title: title.clone(),
            installation,
            installation_evidence,
            evidence: if game_pass {
                ProductEvidence::GamePassCatalog
            } else if installed {
                ProductEvidence::LocalManifest
            } else if history {
                ProductEvidence::XboxHistory
            } else {
                ProductEvidence::LauncherCache
            },
            access: if owned {
                AccessEvidence::CachedOwnership
            } else {
                AccessEvidence::Unknown
            },
        });
    }
    snapshot
}
