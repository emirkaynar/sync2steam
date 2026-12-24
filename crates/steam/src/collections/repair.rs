use super::*;

#[derive(Default)]
pub(crate) struct ShortcutMembership<'a> {
    pub stores: BTreeMap<&'a str, BTreeSet<u32>>,
    pub aggregate: BTreeSet<u32>,
    pub attributable: BTreeSet<u32>,
    pub missing: BTreeSet<u32>,
    pub unresolved: BTreeSet<u32>,
    pub detached: BTreeSet<u32>,
    pub snapshot_present: bool,
}

impl Namespace {
    pub(crate) fn plan_shortcut_collections(
        &self,
        config: &Path,
        names: &ShortcutCollectionNames,
        intent: &ShortcutCollectionIntent,
        membership: &ShortcutMembership<'_>,
        ownership: Option<&CollectionOwnership>,
    ) -> io::Result<(Vec<CollectionChange>, Vec<ShortcutCollectionReview>)> {
        if ownership.is_some_and(|owned| owned.namespace_id != self.id) {
            return Err(ShortcutCollectionError::scoped(
                ShortcutCollectionScope::All,
                conflict("the Steam collection namespace changed"),
            ));
        }
        let empty = BTreeSet::new();
        let groups = names
            .stores
            .iter()
            .map(|(store, name)| {
                (
                    Purpose::Store(store.clone()),
                    ShortcutCollectionScope::Store(store.clone()),
                    name,
                    membership.stores.get(store.as_str()).unwrap_or(&empty),
                )
            })
            .chain(names.aggregate.iter().map(|name| {
                (
                    Purpose::Aggregate,
                    ShortcutCollectionScope::Aggregate,
                    name,
                    &membership.aggregate,
                )
            }));
        let mut changes = Vec::new();
        let mut reviews = Vec::new();
        let mut desired_names = BTreeSet::new();
        for (purpose, scope, configured_name, wanted) in groups {
            use ShortcutCollectionIssue::*;
            let error = |reason, message| {
                ShortcutCollectionError::with_reason(scope.clone(), reason, conflict(message))
            };
            let prior = ownership.and_then(|owned| owned.groups.get(&purpose));
            if prior.is_none() && wanted.is_empty() {
                continue;
            }
            let id = collection_id(config, &purpose);
            if prior.is_some_and(|prior| {
                prior.id != id
                    || prior.members.iter().any(|id| id & 0x8000_0000 == 0)
                    || ownership.is_some_and(|ownership| {
                        ownership
                            .groups
                            .iter()
                            .any(|(other, group)| other != &purpose && group.id == prior.id)
                    })
            }) {
                return Err(error(
                    Ambiguous,
                    "the saved collection identity is ambiguous",
                ));
            }
            let current = match (prior, self.entries.get(&id)) {
                (_, Some(None)) => {
                    return Err(error(
                        Tombstoned,
                        "Steam has a deletion record for this collection",
                    ));
                }
                (None, Some(Some(_))) => {
                    return Err(error(
                        Ambiguous,
                        "the reserved collection ID is already in use",
                    ));
                }
                (_, entry) => entry.and_then(Option::as_ref),
            };
            let (live, removals) = match current {
                Some(entry) => {
                    let (Some(added), Some(removed)) = (&entry.added, &entry.removed) else {
                        return Err(error(
                            Unsupported,
                            "the Steam collection has an unsupported membership format",
                        ));
                    };
                    if entry
                        .attributes
                        .get("filterSpec")
                        .is_some_and(|filter| !filter.is_null())
                    {
                        return Err(error(
                            Unsupported,
                            "the Steam collection uses a dynamic filter",
                        ));
                    }
                    let live: BTreeSet<_> = added.iter().copied().collect();
                    let removals: BTreeSet<_> = removed.iter().copied().collect();
                    if live.len() != added.len() || removals.len() != removed.len() {
                        return Err(error(
                            Ambiguous,
                            "the Steam collection has duplicate member IDs",
                        ));
                    }
                    (live, removals)
                }
                None => (BTreeSet::new(), BTreeSet::new()),
            };
            let name = current
                .filter(|_| !intent.rename.contains(&scope))
                .map(|entry| entry.name.as_str())
                .or_else(|| {
                    prior
                        .filter(|_| !intent.rename.contains(&scope))
                        .map(|prior| prior.name.as_str())
                })
                .unwrap_or(configured_name.trim());
            if current.is_none_or(|entry| entry.name != name)
                && (name.is_empty()
                    || name.chars().count() > 128
                    || name.chars().any(char::is_control))
            {
                return Err(error(
                    Unsupported,
                    "use a collection name of 1–128 characters without control characters",
                ));
            }
            let folded_name = name.trim().to_uppercase();
            if !desired_names.insert(folded_name.clone())
                || self
                    .entries
                    .values()
                    .flatten()
                    .any(|entry| entry.id != id && entry.name.trim().to_uppercase() == folded_name)
            {
                return Err(error(
                    NameCollision,
                    "another Steam collection uses this name",
                ));
            }
            if prior.is_some() && current.is_none() && !intent.recreate.contains(&scope) {
                return Err(error(Missing, "the managed Steam collection is missing"));
            }
            let added: BTreeSet<_> = wanted.difference(&live).copied().collect();
            if !added.is_disjoint(&removals) {
                return Err(error(
                    RemovalConflict,
                    "Steam has a removal record for a proposed member",
                ));
            }
            let mut removed = BTreeSet::new();
            let mut next = added.clone();
            let mut unresolved = 0;
            let mut retired = 0;
            let mut live_contributions = 0;
            if let Some(prior) = prior {
                for &member in &prior.members {
                    let present = live.contains(&member);
                    if membership.detached.contains(&member) {
                        retired += 1;
                    } else if membership.unresolved.contains(&member) {
                        unresolved += 1;
                        next.insert(member);
                        live_contributions += usize::from(present);
                    } else if wanted.contains(&member) {
                        next.insert(member);
                        live_contributions += usize::from(present);
                    } else if membership.attributable.contains(&member)
                        || membership.missing.contains(&member)
                        || (!present && membership.snapshot_present)
                    {
                        if present {
                            removed.insert(member);
                            live_contributions += 1;
                        } else {
                            retired += 1;
                        }
                    } else {
                        unresolved += 1;
                        next.insert(member);
                        live_contributions += usize::from(present);
                    }
                }
            }
            // A previous contribution can survive a remove/re-add between snapshots.
            // Presence alone never establishes a new contribution.
            if current.is_none()
                || !added.is_empty()
                || !removed.is_empty()
                || prior.is_some_and(|prior| {
                    prior.name != name
                        || prior.members != next
                        || current.is_some_and(|entry| {
                            entry.name != name
                                || entry.attributes != prior.attributes
                                || entry.removed.as_ref() != Some(&prior.previous_removals)
                        })
                })
            {
                changes.push(CollectionChange {
                    purpose,
                    name: name.into(),
                    previous_name: current.map(|entry| entry.name.clone()),
                    id: Some(id.clone()),
                    added: added.clone(),
                    removed: removed.clone(),
                    next_members: Some(next),
                });
            }
            reviews.push(ShortcutCollectionReview {
                scope,
                id,
                name: name.into(),
                added,
                removed,
                manual_preserved: live.len() - live_contributions,
                unresolved,
                retired,
            });
        }
        Ok((changes, reviews))
    }
}

pub(super) fn collection_id(config: &Path, purpose: &Purpose) -> String {
    let purpose = String::from(purpose.clone());
    let input = format!("{}:{purpose}", config.display());
    format!("s2s-{}", &files::hash(input.as_bytes())[..24])
}
