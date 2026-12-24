use serde_json::{Map, json, value::to_raw_value};

use super::*;
use crate::transaction::{Edit, Target};

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct CollectionFiles {
    pub index: files::Snapshot,
    pub namespace: files::Snapshot,
    pub modified: Option<files::Snapshot>,
}

impl Namespace {
    pub(crate) fn stage_changes(
        &self,
        profile: &crate::ManagedProfile,
        before: CollectionFiles,
        changes: &mut [CollectionChange],
        ownership: &mut Option<CollectionOwnership>,
        timestamp: u64,
    ) -> io::Result<Vec<Edit>> {
        let CollectionFiles {
            index,
            namespace: data,
            modified: old_modified,
        } = before;
        let mut index_rows: Vec<(u32, String)> = serde_json::from_slice(&index.bytes)?;
        let index_version = index_rows
            .iter_mut()
            .find(|(id, _)| *id == self.id)
            .map(|(_, version)| version)
            .ok_or_else(|| invalid("Steam collection namespace disappeared from the index"))?;
        let mut highest = version_number(&Value::String(index_version.clone()))?;
        let mut pairs: Vec<(String, Box<RawValue>)> = serde_json::from_slice(&data.bytes)?;
        let mut positions = BTreeMap::new();
        for (position, (key, envelope)) in pairs.iter().enumerate() {
            positions.insert(key.clone(), position);
            let entry: Map<String, Value> = serde_json::from_str(envelope.get())?;
            if let Some(version) = entry.get("version") {
                highest = highest.max(version_number(version)?);
            }
        }
        let modified = Target::CollectionModified(self.id);
        let mut dirty: Vec<String> = old_modified
            .as_ref()
            .map(|file| serde_json::from_slice(&file.bytes))
            .transpose()?
            .unwrap_or_default();
        let owned = ownership.get_or_insert_with(|| CollectionOwnership {
            namespace_id: self.id,
            groups: BTreeMap::new(),
        });
        let mut wrote_namespace = false;
        for change in changes {
            let id = super::repair::collection_id(&profile.config, &change.purpose);
            if change.id.as_ref().is_some_and(|expected| expected != &id)
                || (change.previous_name.is_none() && self.entries.contains_key(&id))
            {
                return Err(change.purpose.collection_error(conflict(
                    "the Steam collection ID does not match this managed group",
                )));
            }
            let key = format!("{PREFIX}{id}");
            let current = self.entries.get(&id).and_then(Option::as_ref);
            let mut added = current
                .and_then(|entry| entry.added.clone())
                .unwrap_or_default();
            added.retain(|app_id| !change.removed.contains(app_id));
            added.extend(&change.added);
            let owned_members = change.next_members.clone().unwrap_or_else(|| {
                let mut members = owned
                    .groups
                    .get(&change.purpose)
                    .map(|group| group.members.clone())
                    .unwrap_or_default();
                members.retain(|app_id| !change.removed.contains(app_id));
                members.extend(&change.added);
                members
            });
            let previous_removals = current
                .and_then(|entry| entry.removed.clone())
                .unwrap_or_default();
            let attributes = current
                .map(|entry| entry.attributes.clone())
                .unwrap_or_default();
            change.id = Some(id.clone());
            owned.groups.insert(
                change.purpose.clone(),
                OwnedCollection {
                    id: id.clone(),
                    name: change.name.clone(),
                    members: owned_members,
                    previous_removals: previous_removals.clone(),
                    attributes: attributes.clone(),
                },
            );
            if change.previous_name.as_ref() == Some(&change.name)
                && change.added.is_empty()
                && change.removed.is_empty()
            {
                continue;
            }
            wrote_namespace = true;
            let mut payload: Map<String, Value> = attributes.clone().into_iter().collect();
            payload.extend([
                ("id".into(), json!(id)),
                ("name".into(), json!(change.name)),
                ("added".into(), json!(added)),
                ("removed".into(), json!(previous_removals)),
            ]);
            highest = highest
                .checked_add(1)
                .ok_or_else(|| invalid("Steam collection version exhausted"))?;
            let position = positions.get(&key).copied();
            let mut envelope: Map<String, Value> = position
                .map(|position| serde_json::from_str(pairs[position].1.get()))
                .transpose()?
                .unwrap_or_default();
            envelope
                .entry("conflictResolutionMethod")
                .or_insert_with(|| json!("custom"));
            envelope
                .entry("strMethodId")
                .or_insert_with(|| json!("union-collections"));
            envelope.extend([
                ("key".into(), json!(key)),
                ("timestamp".into(), json!(timestamp)),
                ("version".into(), json!(highest.to_string())),
                ("value".into(), json!(serde_json::to_string(&payload)?)),
            ]);
            let encoded = to_raw_value(&envelope)?;
            if let Some(position) = position {
                pairs[position].1 = encoded;
            } else {
                pairs.push((key.clone(), encoded));
            }
            if !dirty.contains(&key) {
                dirty.push(key);
            }
        }
        if !wrote_namespace {
            return Ok(Vec::new());
        }
        *index_version = highest.to_string();
        let mut edits = vec![Edit::new(
            Target::CollectionNamespace(self.id),
            Some(data),
            Some(serde_json::to_vec(&pairs)?.into()),
        )];
        let dirty_bytes = serde_json::to_vec(&dirty)?;
        if old_modified
            .as_ref()
            .is_none_or(|snapshot| snapshot.bytes.as_ref() != dirty_bytes)
        {
            edits.push(Edit::new(modified, old_modified, Some(dirty_bytes.into())));
        }
        edits.push(Edit::new(
            Target::CollectionIndex,
            Some(index),
            Some(serde_json::to_vec(&index_rows)?.into()),
        ));
        Ok(edits)
    }
}

fn version_number(value: &Value) -> io::Result<u64> {
    value
        .as_u64()
        .or_else(|| value.as_str()?.parse().ok())
        .ok_or_else(|| invalid("unsupported Steam collection version"))
}
