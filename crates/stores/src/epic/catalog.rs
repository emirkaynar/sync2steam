use std::{collections::BTreeMap, io, path::Path};

use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;
use sync2steam_core::{
    AccessEvidence, InstallationEvidence, InstallationState, Product, ProductEvidence,
    StoreProductId,
};

use super::{EpicId, clean_title, invalid, preview::safe_local_path, read_regular};

const MAX_BYTES: u64 = 16 * 1024 * 1024;

pub(super) fn read_catalog(manifests: &Path) -> io::Result<Option<Vec<Product>>> {
    let Some(data_dir) = manifests.parent() else {
        return Ok(None);
    };
    let path = data_dir.join("Catalog").join("catcache.bin");
    let mut encoded = match read_regular(&path, MAX_BYTES) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    encoded.retain(|byte| !byte.is_ascii_whitespace());
    let json = STANDARD
        .decode(encoded)
        .map_err(|_| invalid("invalid Base64 catalog cache"))?;
    candidates(&json).map(Some)
}

#[derive(Deserialize)]
struct PreviewCache {
    items: BTreeMap<String, PreviewItem>,
}

#[derive(Deserialize)]
struct PreviewItem {
    item: CatalogItem,
}

#[derive(Default)]
pub(super) struct PreviewCatalog {
    exact_titles: BTreeMap<StoreProductId, Option<String>>,
    item_titles: BTreeMap<(String, String), Option<String>>,
    candidates: BTreeMap<StoreProductId, Product>,
}

impl PreviewCatalog {
    pub(super) fn read(root: &Path) -> io::Result<Self> {
        let path = root.join("cache/prod/catalog-cache.json");
        if !safe_local_path(&path) {
            return Err(invalid("unsupported Epic Preview catalog path"));
        }
        let bytes = match read_regular(&path, MAX_BYTES) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(error) => return Err(error),
        };
        let json = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
        let cache: PreviewCache = serde_json::from_slice(json)
            .map_err(|_| invalid("unsupported Epic Preview catalog"))?;
        let mut catalog = Self::default();
        for entry in cache.items.into_values() {
            catalog.insert(entry.item);
        }
        catalog
            .candidates
            .retain(|id, _| catalog.exact_titles.get(id).is_some_and(Option::is_some));
        Ok(catalog)
    }

    fn insert(&mut self, item: CatalogItem) {
        let (Some(namespace), Some(catalog_id), Some(title)) = (
            item.namespace.as_deref(),
            item.id.as_deref(),
            item.title.as_deref().and_then(clean_title),
        ) else {
            return;
        };
        let Some(releases) = &item.release_info else {
            if super::valid_id(namespace) && super::valid_id(catalog_id) {
                merge_title(
                    &mut self.item_titles,
                    (namespace.into(), catalog_id.into()),
                    &title,
                );
            }
            return;
        };
        let is_base_game = item.is_base_game();
        for release in releases {
            let Some(id) = release
                .app_id
                .as_deref()
                .and_then(|app| EpicId::new(namespace, catalog_id, app))
                .and_then(|id| id.id())
            else {
                continue;
            };
            merge_title(&mut self.exact_titles, id.clone(), &title);
            if is_base_game && release.supports_windows() {
                self.candidates.insert(id.clone(), candidate(id, &title));
            }
        }
    }

    pub(super) fn title(&self, release: &EpicId, id: &StoreProductId) -> Option<&str> {
        self.exact_titles
            .get(id)
            .or_else(|| {
                self.item_titles
                    .get(&(release.namespace.clone(), release.catalog_item.clone()))
            })?
            .as_deref()
    }

    pub(super) fn into_candidates(self) -> BTreeMap<StoreProductId, Product> {
        self.candidates
    }

    pub(super) fn has_candidate(&self, id: &StoreProductId) -> bool {
        self.candidates.contains_key(id)
    }
}

fn merge_title<K: Ord>(titles: &mut BTreeMap<K, Option<String>>, key: K, title: &str) {
    titles
        .entry(key)
        .and_modify(|current| {
            if current.as_deref() != Some(title) {
                *current = None;
            }
        })
        .or_insert_with(|| Some(title.to_owned()));
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CatalogItem {
    id: Option<String>,
    namespace: Option<String>,
    title: Option<String>,
    categories: Option<Vec<Category>>,
    release_info: Option<Vec<Release>>,
    main_game_item: Option<Parent>,
}

#[derive(Deserialize)]
struct Category {
    path: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Release {
    app_id: Option<String>,
    platform: Option<Vec<String>>,
}

#[derive(Deserialize)]
struct Parent {
    id: Option<String>,
}

impl CatalogItem {
    fn is_base_game(&self) -> bool {
        if self
            .main_game_item
            .as_ref()
            .and_then(|parent| parent.id.as_deref())
            .is_some_and(|id| !id.is_empty())
        {
            return false;
        }
        let Some(categories) = &self.categories else {
            return false;
        };
        let mut paths = categories
            .iter()
            .filter_map(|category| category.path.as_deref());
        !paths.clone().any(|path| path == "addons") && paths.any(|path| path == "games")
    }
}

impl Release {
    fn supports_windows(&self) -> bool {
        self.platform
            .as_ref()
            .is_some_and(|platforms| platforms.iter().any(|platform| platform == "Windows"))
    }
}

fn candidates(json: &[u8]) -> io::Result<Vec<Product>> {
    let items: Vec<CatalogItem> =
        serde_json::from_slice(json).map_err(|_| invalid("unsupported Epic catalog JSON"))?;
    let mut result = Vec::new();
    for item in items {
        if !item.is_base_game() {
            continue;
        }
        let (Some(id), Some(namespace), Some(title), Some(releases)) =
            (item.id, item.namespace, item.title, item.release_info)
        else {
            continue;
        };
        let Some(title) = clean_title(&title) else {
            continue;
        };
        for release in releases {
            if release.supports_windows()
                && let Some(app) = release.app_id
                && let Some(id) = EpicId::new(&namespace, &id, &app).and_then(|id| id.id())
            {
                result.push(candidate(id, &title));
            }
        }
    }
    Ok(result)
}

fn candidate(id: StoreProductId, title: &str) -> Product {
    Product {
        title: title.to_owned(),
        id,
        evidence: ProductEvidence::LauncherCache,
        access: AccessEvidence::Unknown,
        installation: InstallationState::Unknown,
        installation_evidence: InstallationEvidence::Unknown,
    }
}
