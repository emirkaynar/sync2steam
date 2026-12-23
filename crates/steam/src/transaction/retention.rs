use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};

use crate::{conflict, files, managed::ManagedProfile};

use super::{
    journal::{MAX_MANIFEST, Manifest, backup, history, old_name, original, read_manifest},
    pending,
};

pub(crate) const RETAINED_UPDATES: usize = 5;
pub const BACKUP_BUDGET: u64 = 512_000_000;

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BackupSummary {
    pub games_added: usize,
    pub games_removed: usize,
    pub artwork_added: usize,
    pub artwork_removed: usize,
    pub artwork_replaced: usize,
    pub collections_changed: usize,
}

impl BackupSummary {
    pub(crate) fn merge(&mut self, suffix: Self) {
        self.games_added = self.games_added.saturating_add(suffix.games_added);
        self.games_removed = self.games_removed.saturating_add(suffix.games_removed);
        self.artwork_added = self.artwork_added.saturating_add(suffix.artwork_added);
        self.artwork_removed = self.artwork_removed.saturating_add(suffix.artwork_removed);
        self.artwork_replaced = self
            .artwork_replaced
            .saturating_add(suffix.artwork_replaced);
        self.collections_changed = self.collections_changed.max(suffix.collections_changed);
    }
}

/// A single in-progress action can publish multiple consecutive transactions.
#[derive(Debug)]
pub struct BackupUpdate {
    pub(super) id: String,
    pub(super) started: AtomicBool,
}

impl BackupUpdate {
    pub fn new() -> Arc<Self> {
        static SEQUENCE: AtomicU64 = AtomicU64::new(0);
        let time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        Arc::new(Self {
            id: format!(
                "{time:x}-{:x}-{:x}",
                std::process::id(),
                SEQUENCE.fetch_add(1, Ordering::Relaxed)
            ),
            started: AtomicBool::new(false),
        })
    }

    pub(super) fn validate(&self, latest: Option<&Manifest>) -> io::Result<()> {
        if self.started.load(Ordering::Acquire)
            && latest.and_then(|manifest| manifest.update.as_deref()) != Some(&self.id)
        {
            return Err(conflict(
                "another Steam update interrupted this group of changes",
            ));
        }
        Ok(())
    }
}

/// The input and the resulting groups are ordered newest first.
pub(crate) fn update_groups(history: &[Manifest]) -> Vec<&[Manifest]> {
    history
        .chunk_by(|left, right| {
            left.update.is_some() && left.update == right.update && left.number == right.number + 1
        })
        .collect()
}

pub(crate) fn backup_bytes(profile: &ManagedProfile, manifest: &Manifest) -> io::Result<u64> {
    let path = backup(profile, &manifest.id)?;
    let _guard = files::directories(&path, false)?;
    let entries = expected_files(manifest, "committed.json");
    entries.into_keys().try_fold(0u64, |size, name| {
        let name = path.join(name);
        Ok(size.saturating_add(files::ordinary_file_size(&name)?.unwrap_or_default()))
    })
}

fn expected_files<'a>(
    manifest: &'a Manifest,
    marker: &str,
) -> BTreeMap<String, (usize, Option<&'a str>)> {
    let mut entries = BTreeMap::from([
        ("manifest.json".into(), (MAX_MANIFEST, None)),
        (marker.into(), (MAX_MANIFEST, None)),
    ]);
    for (index, file) in manifest.files.iter().enumerate() {
        if let Some(digest) = &file.before {
            entries.insert(
                old_name(index),
                (file.target.limit(), Some(digest.as_str())),
            );
        }
    }
    entries
}

fn retained_count(sizes: impl IntoIterator<Item = u64>, budget: u64) -> usize {
    let mut used = 0u64;
    let mut count = 0;
    for size in sizes {
        if count == RETAINED_UPDATES || (count > 0 && used.saturating_add(size) > budget) {
            break;
        }
        used = used.saturating_add(size);
        count += 1;
    }
    count
}

/// Call under the profile writer lock. Retention touches only application-owned copies.
pub(crate) fn prune_backups(profile: &ManagedProfile) -> io::Result<()> {
    if pending(profile)? {
        return Ok(());
    }
    let dir = profile.state.join("backups");
    let _guard = match files::directories(&dir, false) {
        Ok(guard) => guard,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    for entry in fs::read_dir(&dir)? {
        let name = entry?.file_name();
        let Some(id) = name.to_str().filter(|id| id.starts_with("txn-")) else {
            continue;
        };
        for marker in ["pruning.json", "recovered.json"] {
            if let Some(manifest) = read_manifest(profile, id, marker)? {
                prune_batch(profile, &manifest, marker)?;
                break;
            }
        }
    }
    let history = history(profile)?;
    let groups = update_groups(&history);
    let sizes = groups
        .iter()
        .map(|group| {
            group.iter().try_fold(0u64, |total, manifest| {
                Ok::<_, io::Error>(total.saturating_add(backup_bytes(profile, manifest)?))
            })
        })
        .collect::<io::Result<Vec<_>>>()?;
    let keep = retained_count(sizes, BACKUP_BUDGET);
    for group in groups[keep..].iter().rev() {
        for manifest in group.iter().rev() {
            prune_batch(profile, manifest, "committed.json")?;
        }
    }
    Ok(())
}

fn prune_batch(profile: &ManagedProfile, manifest: &Manifest, marker: &str) -> io::Result<()> {
    let path = backup(profile, &manifest.id)?;
    let guard = files::directories(&path, false)?;
    let expected = expected_files(manifest, marker);
    let names = fs::read_dir(&path)?
        .map(|entry| entry.map(|entry| entry.file_name()))
        .collect::<io::Result<BTreeSet<_>>>()?;
    if names.iter().any(|name| {
        name.to_str()
            .is_none_or(|name| !expected.contains_key(name))
    }) {
        return Err(conflict("unexpected backup files were kept"));
    }
    if marker != "pruning.json" {
        if read_manifest(profile, &manifest.id, marker)?.as_ref() != Some(manifest)
            || read_manifest(profile, &manifest.id, "manifest.json")?.as_ref() != Some(manifest)
        {
            return Err(conflict("the backup changed before cleanup"));
        }
        for (index, file) in manifest.files.iter().enumerate() {
            original(profile, manifest, index, file)?;
        }
        files::move_new(&path.join(marker), &path.join("pruning.json"))?;
    }
    if read_manifest(profile, &manifest.id, "pruning.json")?.as_ref() != Some(manifest) {
        return Err(conflict("the backup cleanup marker changed"));
    }
    for (name, (limit, digest)) in expected.into_iter().filter(|(name, _)| name != marker) {
        if !files::remove_matching(&path.join(name), limit, |bytes| {
            digest.map_or_else(
                || super::decode::<Manifest>(bytes).is_ok_and(|seen| seen == *manifest),
                |digest| files::hash(bytes) == digest,
            )
        })? {
            return Err(conflict("changed backup files were kept"));
        }
    }
    if !files::remove_matching(&path.join("pruning.json"), MAX_MANIFEST, |bytes| {
        super::decode::<Manifest>(bytes).is_ok_and(|seen| seen == *manifest)
    })? {
        return Err(conflict("a changed backup cleanup marker was kept"));
    }
    drop(guard);
    files::remove_empty_dir(&path)
}

#[cfg(test)]
mod tests {
    use super::retained_count;

    #[test]
    fn retention_keeps_a_contiguous_suffix_and_protects_an_oversized_latest_update() {
        assert_eq!(retained_count([100, 100, 100, 100, 100, 1], 1_000), 5);
        assert_eq!(retained_count([300, 300, 20], 512), 1);
        assert_eq!(retained_count([600, 20], 512), 1);
        assert_eq!(retained_count([256, 256], 512), 2);
        assert_eq!(retained_count([], 512), 0);
    }
}
