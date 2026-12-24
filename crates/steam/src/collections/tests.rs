use super::*;
use serde_json::json;

const INSTALLED: u32 = 0x8000_0011;
const UNINSTALLED: u32 = 0x8000_0012;
const UNCONFIRMED: u32 = 0x8000_0013;
const NEW_UNKNOWN: u32 = 0x8000_0014;

fn entry(id: &str, name: &str, members: &[u32]) -> Value {
    let key = format!("{PREFIX}{id}");
    json!([key, {"key": key, "version": "21", "value": json!({
        "id": id, "name": name, "added": members, "removed": []
    }).to_string()}])
}

fn owned(id: &str, name: &str, members: &[u32]) -> OwnedCollection {
    OwnedCollection {
        id: id.into(),
        name: name.into(),
        members: members.iter().copied().collect(),
        previous_removals: vec![],
        attributes: BTreeMap::new(),
    }
}

#[test]
fn shortcut_collections_preserve_legacy_members_while_refreshing_epic_and_aggregate() {
    let config = Path::new("fixture/config");
    let epic_id = repair::collection_id(config, &Purpose::epic());
    let fixture = json!([
        entry("s2s-downloaded", "Downloaded · S2S", &[INSTALLED]),
        entry(&epic_id, "Epic · S2S", &[INSTALLED, 42]),
        entry("manual", "Personal", &[INSTALLED])
    ]);
    let namespace = Namespace::parse(7, &serde_json::to_vec(&fixture).unwrap()).unwrap();
    let ownership = CollectionOwnership {
        namespace_id: 7,
        groups: BTreeMap::from([
            (
                Purpose::Downloaded,
                owned("s2s-downloaded", "Downloaded · S2S", &[INSTALLED]),
            ),
            (Purpose::epic(), owned(&epic_id, "Epic · S2S", &[INSTALLED])),
        ]),
    };
    let (changes, groups) = namespace
        .plan_shortcut_collections(
            config,
            &ShortcutCollectionNames::default(),
            &ShortcutCollectionIntent::default(),
            &ShortcutMembership {
                stores: BTreeMap::from([("epic", BTreeSet::from([UNINSTALLED]))]),
                aggregate: BTreeSet::from([UNINSTALLED, NEW_UNKNOWN]),
                attributable: BTreeSet::from([INSTALLED]),
                ..ShortcutMembership::default()
            },
            Some(&ownership),
        )
        .unwrap();
    assert_eq!(changes.len(), 2);
    assert_eq!(changes[0].id.as_deref(), Some(epic_id.as_str()));
    assert_eq!(changes[0].name, "Epic · S2S");
    assert_eq!(groups[0].manual_preserved, 1);
    assert_eq!(changes[0].removed, BTreeSet::from([INSTALLED]));
    assert_eq!(changes[0].added, BTreeSet::from([UNINSTALLED]));
    assert_eq!(changes[1].name, "S2S ·");
    assert_eq!(changes[1].added, BTreeSet::from([UNINSTALLED, NEW_UNKNOWN]));
}

#[test]
fn moves_confirmed_shortcuts_and_preserves_unknown_and_manual_members() {
    let fixture = json!([
        entry("s2s-downloaded", "Downloaded · S2S", &[UNINSTALLED, UNCONFIRMED, 42]),
        entry("s2s-not-downloaded", "Not Downloaded · S2S", &[INSTALLED]),
        entry("s2s-epic", "Epic · S2S", &[INSTALLED, UNINSTALLED, UNCONFIRMED]),
        entry("steam-personal", "Personal", &[INSTALLED, 42]),
        ["unrelated.key", {"value": "unrelated data"}]
    ]);
    let namespace = Namespace::parse(7, &serde_json::to_vec(&fixture).unwrap()).unwrap();
    let ownership = CollectionOwnership {
        namespace_id: 7,
        groups: BTreeMap::from([
            (
                Purpose::Downloaded,
                owned(
                    "s2s-downloaded",
                    "Downloaded · S2S",
                    &[UNINSTALLED, UNCONFIRMED],
                ),
            ),
            (
                Purpose::NotDownloaded,
                owned("s2s-not-downloaded", "Not Downloaded · S2S", &[INSTALLED]),
            ),
            (
                Purpose::epic(),
                owned(
                    "s2s-epic",
                    "Epic · S2S",
                    &[INSTALLED, UNINSTALLED, UNCONFIRMED],
                ),
            ),
        ]),
    };
    let games = BTreeMap::from([
        (INSTALLED, InstallStatus::Installed),
        (UNINSTALLED, InstallStatus::NotInstalled),
        (UNCONFIRMED, InstallStatus::Unknown),
        (NEW_UNKNOWN, InstallStatus::Unknown),
    ]);
    let names = CollectionNames {
        downloaded: "Ready to Play".into(),
        ..CollectionNames::default()
    };
    let changes = namespace.plan(&names, &games, Some(&ownership)).unwrap();
    assert_eq!(changes.len(), 3);
    assert_eq!(changes[0].id.as_deref(), Some("s2s-downloaded"));
    assert_eq!(
        changes[0].previous_name.as_deref(),
        Some("Downloaded · S2S")
    );
    assert_eq!(changes[0].name, "Ready to Play");
    assert_eq!(changes[0].added, BTreeSet::from([INSTALLED]));
    assert_eq!(changes[0].removed, BTreeSet::from([UNINSTALLED]));
    assert_eq!(changes[1].added, BTreeSet::from([UNINSTALLED]));
    assert_eq!(changes[1].removed, BTreeSet::from([INSTALLED]));
    assert_eq!(changes[2].added, BTreeSet::from([NEW_UNKNOWN]));
    assert!(changes[2].removed.is_empty());

    let mut previous = ownership.clone();
    previous.groups.insert(
        Purpose::Downloaded,
        owned("s2s-downloaded", "Ready to Play", &[INSTALLED, UNCONFIRMED]),
    );
    previous.groups.insert(
        Purpose::NotDownloaded,
        owned("s2s-not-downloaded", "Not Downloaded · S2S", &[UNINSTALLED]),
    );
    previous
        .groups
        .get_mut(&Purpose::epic())
        .unwrap()
        .members
        .insert(NEW_UNKNOWN);
    let staged = json!([
        entry(
            "s2s-downloaded",
            "Ready to Play",
            &[INSTALLED, UNCONFIRMED, 42]
        ),
        entry("s2s-not-downloaded", "Not Downloaded · S2S", &[UNINSTALLED]),
        entry(
            "s2s-epic",
            "Epic · S2S",
            &[INSTALLED, UNINSTALLED, UNCONFIRMED, NEW_UNKNOWN]
        ),
    ]);
    let after = Namespace::parse(7, &serde_json::to_vec(&staged).unwrap()).unwrap();
    assert!(
        after
            .plan(&names, &games, Some(&previous))
            .unwrap()
            .is_empty()
    );
    let rename_back = after
        .plan(&CollectionNames::default(), &games, Some(&previous))
        .unwrap();
    assert_eq!(rename_back.len(), 1);
    assert_eq!(rename_back[0].id.as_deref(), Some("s2s-downloaded"));
    assert!(rename_back[0].added.is_empty() && rename_back[0].removed.is_empty());
    assert!(namespace.plan(&names, &games, Some(&previous)).is_err());
}

#[test]
fn rejects_name_collisions_and_ambiguous_data() {
    let manual = entry("manual", "downloaded · S2S", &[42]);
    let fixture = serde_json::to_vec(&json!([manual])).unwrap();
    let namespace = Namespace::parse(7, &fixture).unwrap();
    assert_eq!(
        namespace
            .plan(&CollectionNames::default(), &BTreeMap::new(), None)
            .unwrap_err()
            .kind(),
        io::ErrorKind::AlreadyExists
    );
    let fixture = serde_json::to_vec(&json!([manual, manual])).unwrap();
    assert!(Namespace::parse(7, &fixture).is_err());
    assert!(
        Namespace::parse(
            7,
            br#"[["user-collections.g",{"key":"user-collections.g","value":"{}"}]]"#
        )
        .is_err()
    );
}

#[test]
fn repairs_eligible_members_without_claiming_manual_or_reused_ids() {
    let config = Path::new("fixture/config");
    let id = repair::collection_id(config, &Purpose::Aggregate);
    let ownership = CollectionOwnership {
        namespace_id: 7,
        groups: BTreeMap::from([(
            Purpose::Aggregate,
            owned(&id, "Library", &[INSTALLED, UNINSTALLED, UNCONFIRMED]),
        )]),
    };
    let rows = json!([entry(&id, "Library", &[UNINSTALLED, 42, NEW_UNKNOWN])]);
    let namespace = Namespace::parse(7, &serde_json::to_vec(&rows).unwrap()).unwrap();
    let names = ShortcutCollectionNames {
        stores: BTreeMap::new(),
        aggregate: Some("Library".into()),
        links: BTreeMap::new(),
    };
    let (changes, reviewed) = namespace
        .plan_shortcut_collections(
            config,
            &names,
            &ShortcutCollectionIntent::default(),
            &ShortcutMembership {
                aggregate: BTreeSet::from([INSTALLED, UNINSTALLED, NEW_UNKNOWN]),
                attributable: BTreeSet::from([INSTALLED]),
                detached: BTreeSet::from([UNINSTALLED]),
                unresolved: BTreeSet::from([UNCONFIRMED]),
                snapshot_present: true,
                ..Default::default()
            },
            Some(&ownership),
        )
        .unwrap();
    assert_eq!(changes[0].added, BTreeSet::from([INSTALLED]));
    assert!(changes[0].removed.is_empty());
    assert_eq!(
        changes[0].next_members,
        Some(BTreeSet::from([INSTALLED, UNCONFIRMED]))
    );
    assert_eq!(reviewed[0].manual_preserved, 3);
    assert_eq!(reviewed[0].unresolved, 1);
    assert_eq!(reviewed[0].retired, 1);
}
