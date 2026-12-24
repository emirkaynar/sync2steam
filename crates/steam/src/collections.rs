use std::{
    collections::{BTreeMap, BTreeSet},
    fmt, io,
    path::Path,
};

use serde::{Deserialize, Serialize};
use serde_json::{Value, value::RawValue};

use crate::{InstallStatus, conflict, files, invalid};

const PREFIX: &str = "user-collections.";
const MAX_NAMESPACE_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CollectionNames {
    pub downloaded: String,
    pub not_downloaded: String,
    pub epic: String,
}

impl Default for CollectionNames {
    fn default() -> Self {
        Self {
            downloaded: "Downloaded · S2S".into(),
            not_downloaded: "Not Downloaded · S2S".into(),
            epic: "Epic · S2S".into(),
        }
    }
}

/// Collection names and exact copy links reviewed for an add/remove transaction.
/// Omit a store or the aggregate name to skip its collection.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ShortcutCollectionNames {
    pub stores: BTreeMap<String, String>,
    pub aggregate: Option<String>,
    pub links: BTreeMap<String, BTreeSet<String>>,
}

impl Default for ShortcutCollectionNames {
    fn default() -> Self {
        Self {
            stores: BTreeMap::from([("epic".into(), "Epic ·".into())]),
            aggregate: Some("S2S ·".into()),
            links: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum ShortcutCollectionScope {
    Store(String),
    Aggregate,
    All,
}

/// Explicit actions for individual groups in a reviewed shortcut collection request.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ShortcutCollectionIntent {
    pub rename: BTreeSet<ShortcutCollectionScope>,
    pub recreate: BTreeSet<ShortcutCollectionScope>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ShortcutCollectionIssue {
    Missing,
    Tombstoned,
    Unsupported,
    Ambiguous,
    NameCollision,
    RemovalConflict,
    Namespace,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ShortcutCollectionReview {
    pub scope: ShortcutCollectionScope,
    pub id: String,
    pub name: String,
    pub added: BTreeSet<u32>,
    pub removed: BTreeSet<u32>,
    pub manual_preserved: usize,
    pub unresolved: usize,
    pub retired: usize,
}

/// A collection-specific preview error that can be addressed by an explicit skip.
#[derive(Debug)]
pub struct ShortcutCollectionError {
    pub scope: ShortcutCollectionScope,
    reason: ShortcutCollectionIssue,
    source: io::Error,
}

impl fmt::Display for ShortcutCollectionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let label = match &self.scope {
            ShortcutCollectionScope::Store(store) => {
                return write!(formatter, "{store} collection: {}", self.source);
            }
            ShortcutCollectionScope::Aggregate => "Sync2Steam collection",
            ShortcutCollectionScope::All => "Steam collections",
        };
        write!(formatter, "{label}: {}", self.source)
    }
}

impl std::error::Error for ShortcutCollectionError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.source)
    }
}

impl ShortcutCollectionError {
    pub fn reason(&self) -> ShortcutCollectionIssue {
        self.reason
    }

    pub(crate) fn scoped(scope: ShortcutCollectionScope, source: io::Error) -> io::Error {
        Self::with_reason(scope, ShortcutCollectionIssue::Namespace, source)
    }

    fn with_reason(
        scope: ShortcutCollectionScope,
        reason: ShortcutCollectionIssue,
        source: io::Error,
    ) -> io::Error {
        io::Error::new(
            source.kind(),
            Self {
                scope,
                reason,
                source,
            },
        )
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CollectionChange {
    purpose: Purpose,
    pub name: String,
    pub previous_name: Option<String>,
    pub id: Option<String>,
    pub added: BTreeSet<u32>,
    pub removed: BTreeSet<u32>,
    next_members: Option<BTreeSet<u32>>,
}

impl CollectionChange {
    pub fn summary(&self) -> String {
        let action = match &self.previous_name {
            None => format!("Create {}", self.name),
            Some(previous) if *previous != self.name => {
                format!("Rename {previous} to {}", self.name)
            }
            Some(_) if self.added.is_empty() && self.removed.is_empty() => {
                return format!("Update ownership for {}", self.name);
            }
            Some(_) => format!("Update {}", self.name),
        };
        format!("{action} (+{} / −{})", self.added.len(), self.removed.len())
    }
}

#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(try_from = "String", into = "String")]
enum Purpose {
    Downloaded,
    NotDownloaded,
    Store(String),
    Aggregate,
}

impl Purpose {
    fn scope(&self) -> Option<ShortcutCollectionScope> {
        match self {
            Self::Store(store) => Some(ShortcutCollectionScope::Store(store.clone())),
            Self::Aggregate => Some(ShortcutCollectionScope::Aggregate),
            _ => None,
        }
    }

    fn collection_error(&self, source: io::Error) -> io::Error {
        match self.scope() {
            Some(scope) => ShortcutCollectionError::scoped(scope, source),
            None => source,
        }
    }

    fn epic() -> Self {
        Self::Store("epic".into())
    }
}

impl From<Purpose> for String {
    fn from(purpose: Purpose) -> Self {
        match purpose {
            Purpose::Downloaded => "Downloaded".into(),
            Purpose::NotDownloaded => "NotDownloaded".into(),
            Purpose::Store(store) if store == "epic" => "Epic".into(),
            Purpose::Store(store) => format!("Store:{store}"),
            Purpose::Aggregate => "Aggregate".into(),
        }
    }
}

impl TryFrom<String> for Purpose {
    type Error = &'static str;

    fn try_from(key: String) -> Result<Self, Self::Error> {
        match key.as_str() {
            "Downloaded" => Ok(Self::Downloaded),
            "NotDownloaded" => Ok(Self::NotDownloaded),
            "Epic" => Ok(Self::epic()),
            "Aggregate" => Ok(Self::Aggregate),
            key => key
                .strip_prefix("Store:")
                .filter(|store| *store != "epic" && valid_store_key(store))
                .map(|store| Self::Store(store.to_owned()))
                .ok_or("invalid managed collection group"),
        }
    }
}

pub(crate) fn valid_store_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 64
        && key
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte == b'-')
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CollectionOwnership {
    namespace_id: u32,
    groups: BTreeMap<Purpose, OwnedCollection>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct OwnedCollection {
    id: String,
    name: String,
    members: BTreeSet<u32>,
    previous_removals: Vec<u32>,
    attributes: BTreeMap<String, Value>,
}

pub(crate) fn changed_groups(
    before: Option<&CollectionOwnership>,
    after: Option<&CollectionOwnership>,
) -> usize {
    before
        .into_iter()
        .chain(after)
        .flat_map(|state| state.groups.keys())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .filter(|purpose| {
            before.and_then(|state| state.groups.get(purpose))
                != after.and_then(|state| state.groups.get(purpose))
        })
        .count()
}

#[derive(Deserialize)]
struct Envelope {
    key: String,
    #[serde(default)]
    is_deleted: bool,
    value: Option<String>,
}

#[derive(Deserialize)]
struct Collection {
    id: String,
    name: String,
    #[serde(default, deserialize_with = "collection_members")]
    added: Option<Vec<u32>>,
    #[serde(default, deserialize_with = "collection_members")]
    removed: Option<Vec<u32>>,
    #[serde(flatten)]
    attributes: BTreeMap<String, Value>,
}

fn collection_members<'de, D: serde::Deserializer<'de>>(
    input: D,
) -> Result<Option<Vec<u32>>, D::Error> {
    let raw = Value::deserialize(input)?;
    // A recognized group can use a different membership shape. Leave its raw
    // envelope available to the writer when that group is skipped.
    Ok(serde_json::from_value(raw).ok())
}

pub(crate) struct Namespace {
    pub(crate) id: u32,
    entries: BTreeMap<String, Option<Collection>>,
}

impl Namespace {
    pub(crate) fn owned_status_ids(
        &self,
        ownership: &CollectionOwnership,
    ) -> io::Result<Option<(String, String)>> {
        if self.id != ownership.namespace_id {
            return Err(conflict("the Steam collection namespace changed"));
        }
        let (Some(downloaded), Some(not_downloaded)) = (
            ownership.groups.get(&Purpose::Downloaded),
            ownership.groups.get(&Purpose::NotDownloaded),
        ) else {
            return Ok(None);
        };
        if downloaded.id == not_downloaded.id {
            return Err(invalid("two managed collection groups share an ID"));
        }
        self.verify(downloaded)?;
        self.verify(not_downloaded)?;
        Ok(Some((downloaded.id.clone(), not_downloaded.id.clone())))
    }

    pub(crate) fn read(config: &Path) -> io::Result<Self> {
        Self::read_with_files(config).map(|(namespace, _, _)| namespace)
    }

    pub(crate) fn read_with_files(
        config: &Path,
    ) -> io::Result<(Self, files::Snapshot, files::Snapshot)> {
        let directory = config.join("cloudstorage");
        let _guard = Self::collection_directory(config)?;
        let index = files::read(&directory.join("cloud-storage-namespaces.json"), 64 * 1024)?
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::Unsupported,
                    "Steam collection namespace index is missing",
                )
            })?;
        let declared: Vec<(u32, String)> = serde_json::from_slice(&index.bytes)?;
        if declared.len() > 32 {
            return Err(invalid("too many Steam cloud storage namespaces"));
        }
        let mut seen = BTreeSet::new();
        let mut collections = None;
        for (id, version) in declared {
            if !seen.insert(id) || version.parse::<u64>().is_err() {
                return Err(invalid("malformed Steam namespace index"));
            }
            let path = directory.join(format!("cloud-storage-namespace-{id}.json"));
            let Some(data) = files::read(&path, MAX_NAMESPACE_BYTES)? else {
                if version != "0" {
                    return Err(invalid("a declared Steam namespace is missing"));
                }
                continue;
            };
            let candidate = Self::parse(id, &data.bytes)?;
            if !candidate.entries.is_empty() && collections.replace((candidate, data)).is_some() {
                return Err(conflict(
                    "multiple Steam namespaces contain collection records",
                ));
            }
        }
        collections
            .map(|(candidate, data)| (candidate, index, data))
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::Unsupported,
                    "no proven Steam collection namespace for this profile",
                )
            })
    }

    pub(crate) fn collection_directory(config: &Path) -> io::Result<files::Directories> {
        files::directories(&config.join("cloudstorage"), false).map_err(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                io::Error::new(
                    io::ErrorKind::Unsupported,
                    "no Steam collection namespace is available for this profile",
                )
            } else {
                error
            }
        })
    }

    fn parse(id: u32, bytes: &[u8]) -> io::Result<Self> {
        let pairs: Vec<(String, &RawValue)> = serde_json::from_slice(bytes)?;
        let mut seen = BTreeSet::new();
        let mut entries = BTreeMap::new();
        for (key, value) in pairs {
            if !seen.insert(key.clone()) {
                return Err(invalid("duplicate Steam namespace key"));
            }
            let Some(id) = key.strip_prefix(PREFIX) else {
                continue;
            };
            let envelope: Envelope = serde_json::from_str(value.get())?;
            if id.is_empty() || key != envelope.key {
                return Err(invalid("invalid Steam collection key"));
            }
            let collection = if envelope.is_deleted {
                None
            } else {
                let payload = envelope
                    .value
                    .ok_or_else(|| invalid("missing Steam collection payload"))?;
                let data: Collection = serde_json::from_str(&payload)?;
                if data.id != id
                    || data.name.trim().is_empty()
                    || data.name.chars().any(char::is_control)
                {
                    return Err(invalid("invalid Steam collection identity"));
                }
                Some(data)
            };
            entries.insert(id.to_owned(), collection);
        }
        Ok(Self { id, entries })
    }

    pub(crate) fn plan(
        &self,
        names: &CollectionNames,
        games: &BTreeMap<u32, InstallStatus>,
        ownership: Option<&CollectionOwnership>,
    ) -> io::Result<Vec<CollectionChange>> {
        if ownership.is_some_and(|owned| owned.namespace_id != self.id) {
            return Err(conflict("the Steam collection namespace changed"));
        }
        let groups = [
            (Purpose::Downloaded, names.downloaded.trim()),
            (Purpose::NotDownloaded, names.not_downloaded.trim()),
            (Purpose::epic(), names.epic.trim()),
        ];
        self.plan_groups(
            groups,
            ownership,
            false,
            |_, error| error,
            |purpose, owned| {
                Ok(games
                    .iter()
                    .filter_map(|(&id, &status)| {
                        let belongs = match (purpose, status) {
                            (Purpose::Store(_), _)
                            | (Purpose::Downloaded, InstallStatus::Installed)
                            | (Purpose::NotDownloaded, InstallStatus::NotInstalled) => true,
                            (_, InstallStatus::Unknown) => {
                                owned.is_some_and(|group| group.members.contains(&id))
                            }
                            _ => false,
                        };
                        belongs.then_some(id)
                    })
                    .collect())
            },
        )
    }

    pub(crate) fn plan_history_undo(
        &self,
        prior: Option<&CollectionOwnership>,
        current: &CollectionOwnership,
        managed_ids: &BTreeSet<u32>,
    ) -> io::Result<Vec<CollectionChange>> {
        if prior.is_some_and(|prior| prior.namespace_id != self.id)
            || current.namespace_id != self.id
        {
            return Err(conflict("the Steam collection namespace changed"));
        }
        if prior.is_some_and(|prior| {
            prior
                .groups
                .keys()
                .any(|purpose| !current.groups.contains_key(purpose))
        }) {
            return Err(conflict(
                "this rollback requires recreating a Steam collection",
            ));
        }
        let groups = current.groups.iter().filter_map(|(purpose, group)| {
            let wanted = prior.and_then(|prior| prior.groups.get(purpose));
            (wanted != Some(group))
                .then_some((purpose.clone(), wanted.unwrap_or(group).name.as_str()))
        });
        self.plan_groups(
            groups,
            Some(current),
            true,
            |_, error| error,
            |purpose, owned| {
                let Some(wanted) = prior.and_then(|prior| prior.groups.get(purpose)) else {
                    return Ok(BTreeSet::new());
                };
                if owned.is_none_or(|owned| {
                    owned.id != wanted.id
                        || owned.attributes != wanted.attributes
                        || owned.previous_removals != wanted.previous_removals
                }) || !wanted.members.is_subset(managed_ids)
                {
                    return Err(conflict(
                        "a managed collection changed outside the supported rollback scope",
                    ));
                }
                Ok(wanted.members.clone())
            },
        )
    }

    pub(crate) fn verify_rollback_preimage(
        id: u32,
        bytes: &[u8],
        ownership: &CollectionOwnership,
    ) -> io::Result<()> {
        if ownership.namespace_id != id {
            return Err(conflict("the Steam collection namespace changed"));
        }
        let namespace = Self::parse(id, bytes)?;
        let mut seen = BTreeSet::new();
        for group in ownership.groups.values() {
            if !seen.insert(&group.id) {
                return Err(conflict("two managed Steam collections share an ID"));
            }
            namespace.verify(group)?;
        }
        Ok(())
    }

    pub(crate) fn plan_undo(
        &self,
        before: &CollectionOwnership,
        current: &CollectionOwnership,
        managed_ids: &BTreeSet<u32>,
    ) -> io::Result<Vec<CollectionChange>> {
        if before.namespace_id != self.id || current.namespace_id != self.id {
            return Err(conflict("the Steam collection namespace changed"));
        }
        let group = |purpose| {
            before
                .groups
                .get(&purpose)
                .map(|owned| (purpose, owned.name.as_str()))
                .ok_or_else(|| conflict("this backup requires deleting a managed collection"))
        };
        let groups = [
            group(Purpose::Downloaded)?,
            group(Purpose::NotDownloaded)?,
            group(Purpose::epic())?,
        ];
        self.plan_groups(
            groups,
            Some(current),
            true,
            |_, error| error,
            |purpose, owned| {
                let prior = &before.groups[purpose];
                if owned.is_none_or(|owned| {
                    owned.id != prior.id
                        || owned.attributes != prior.attributes
                        || owned.previous_removals != prior.previous_removals
                }) || !prior.members.is_subset(managed_ids)
                {
                    return Err(conflict(
                        "managed collection records can no longer be fully undone",
                    ));
                }
                Ok(prior.members.clone())
            },
        )
    }

    fn plan_groups<'a>(
        &self,
        groups: impl IntoIterator<Item = (Purpose, &'a str)>,
        ownership: Option<&CollectionOwnership>,
        exact_membership: bool,
        map_error: impl Fn(&Purpose, io::Error) -> io::Error,
        wanted: impl Fn(&Purpose, Option<&OwnedCollection>) -> io::Result<BTreeSet<u32>>,
    ) -> io::Result<Vec<CollectionChange>> {
        let mut desired_names = BTreeSet::new();
        let mut changes = Vec::new();
        for (purpose, name) in groups {
            let error = |source| map_error(&purpose, source);
            if name.is_empty() || name.chars().count() > 128 || name.chars().any(char::is_control) {
                return Err(error(invalid(
                    "use collection names of 1–128 characters without control characters",
                )));
            }
            let folded_name = name.to_uppercase();
            let owned = ownership.and_then(|owned| owned.groups.get(&purpose));
            if !desired_names.insert(folded_name.clone())
                || self.entries.values().flatten().any(|entry| {
                    owned.is_none_or(|owned| owned.id != entry.id)
                        && entry.name.trim().to_uppercase() == folded_name
                })
            {
                return Err(error(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!(
                        "A Steam collection already uses the name {name}. Choose a different name."
                    ),
                )));
            }
            if let Some(owned) = owned
                && ownership.is_some_and(|ledger| {
                    ledger
                        .groups
                        .iter()
                        .any(|(other, group)| other != &purpose && group.id == owned.id)
                })
            {
                return Err(error(invalid("two managed collection groups share an ID")));
            }
            let current = owned
                .map(|owned| self.verify(owned))
                .transpose()
                .map_err(error)?;
            let previous = owned.map(|owned| &owned.members);
            let wanted = wanted(&purpose, owned)?;
            if exact_membership
                && current.as_ref().is_some_and(|present| {
                    wanted
                        .intersection(present)
                        .any(|id| previous.is_none_or(|previous| !previous.contains(id)))
                })
            {
                return Err(conflict(
                    "undo would take ownership of a manual collection member",
                ));
            }
            let added: BTreeSet<_> = wanted
                .iter()
                .copied()
                .filter(|id| current.as_ref().is_none_or(|present| !present.contains(id)))
                .collect();
            let removed: BTreeSet<_> = previous
                .into_iter()
                .flatten()
                .copied()
                .filter(|id| !wanted.contains(id))
                .collect();
            if owned.is_none_or(|owned| owned.name != name)
                || !added.is_empty()
                || !removed.is_empty()
            {
                changes.push(CollectionChange {
                    purpose,
                    name: name.into(),
                    previous_name: owned.map(|owned| owned.name.clone()),
                    id: owned.map(|owned| owned.id.clone()),
                    added,
                    removed,
                    next_members: None,
                });
            }
        }
        Ok(changes)
    }

    fn verify(&self, owned: &OwnedCollection) -> io::Result<BTreeSet<u32>> {
        let entry = self
            .entries
            .get(&owned.id)
            .and_then(Option::as_ref)
            .ok_or_else(|| conflict("a managed Steam collection is missing or deleted"))?;
        let members = entry.added.as_ref().ok_or_else(|| {
            invalid("a managed Steam collection has an unsupported membership format")
        })?;
        let present: BTreeSet<_> = members.iter().copied().collect();
        if entry.name != owned.name
            || entry
                .attributes
                .get("filterSpec")
                .is_some_and(|filter| !filter.is_null())
            || entry.removed.as_ref() != Some(&owned.previous_removals)
            || entry.attributes != owned.attributes
            || present.len() != members.len()
            || owned.members.iter().any(|id| id & 0x8000_0000 == 0)
            || !owned.members.is_subset(&present)
        {
            return Err(conflict(
                "a managed Steam collection was edited outside Sync2Steam",
            ));
        }
        Ok(present)
    }
}

mod repair;
mod write;
pub(crate) use repair::ShortcutMembership;
pub(crate) use write::CollectionFiles;

#[cfg(test)]
mod tests;
