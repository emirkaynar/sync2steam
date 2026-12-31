use std::{collections::BTreeSet, io};

use gpui_kit::component::{Disableable, button::ButtonVariants};
use gpui_kit::{Context, Div, ParentElement, Styled, Window, div};
use sync2steam_steam::{
    Plan, ShortcutCollectionError, ShortcutCollectionIssue, ShortcutCollectionNames,
    ShortcutCollectionScope as Scope,
};

use crate::{
    desktop::{
        controls::button,
        shell::{Desktop, notice, quiet},
    },
    library::copies::CopyPreferences,
    settings::Settings,
    steam_sync::CollectionPreferences,
    workspace::Workspace,
};

#[derive(Default, Clone)]
pub(super) struct Options {
    skip: BTreeSet<Scope>,
    recreate: BTreeSet<Scope>,
}

#[derive(Default)]
pub(super) enum Review {
    #[default]
    Idle,
    Ready(Box<Prepared>),
    Attention {
        message: String,
        scope: Scope,
        missing: bool,
        options: Options,
    },
    Message(String, bool),
}

pub(super) struct Prepared {
    plan: Plan,
    preferences: CollectionPreferences,
    copies: CopyPreferences,
    settings: Settings,
    skipped: usize,
}

impl Workspace {
    fn review_groups(&self, settings: Settings, options: Options) -> Result<Review, String> {
        let profile = settings.steam_profile.ok_or("Select a Steam profile.")?;
        let preferences = self.collection_preferences(&settings, profile)?;
        if !preferences.enabled || settings != self.settings()? {
            return Err("Save your Steam settings before syncing collections.".into());
        }
        let copies = self.copy_preferences(&settings, profile)?;
        let mut stores = preferences.enabled_store_names(&settings);
        stores.retain(|store, _| !options.skip.contains(&Scope::Store(store.clone())));
        let names = ShortcutCollectionNames {
            stores,
            aggregate: (!options.skip.contains(&Scope::Aggregate))
                .then(|| preferences.aggregate.clone()),
            links: copies
                .links
                .iter()
                .map(|(id, link)| (id.clone(), link.alternates().map(str::to_owned).collect()))
                .collect(),
        };
        if names.stores.is_empty() && names.aggregate.is_none() {
            return Ok(Review::Message(
                "All collections were skipped.".into(),
                false,
            ));
        }
        let mut intent = preferences.collection_intent(&names);
        intent.recreate.clone_from(&options.recreate);
        let planner = self.planner(&settings, profile)?;
        let plan =
            match planner.preview_add_remove_with_collection_intent(&[], false, &names, &intent) {
                Ok(plan) => plan,
                Err(error) => {
                    if let Some(issue) = error
                        .get_ref()
                        .and_then(|e| e.downcast_ref::<ShortcutCollectionError>())
                    {
                        return Ok(Review::Attention {
                            message: issue.to_string(),
                            scope: issue.scope.clone(),
                            missing: issue.reason() == ShortcutCollectionIssue::Missing,
                            options,
                        });
                    }
                    return Err(format!("Couldn’t review Steam collections. {error}"));
                }
            };
        Ok(Review::Ready(Box::new(Prepared {
            plan,
            preferences,
            copies,
            settings,
            skipped: options.skip.len(),
        })))
    }

    fn sync_groups(&self, prepared: &Prepared) -> Result<CollectionPreferences, String> {
        let Prepared {
            plan,
            settings,
            preferences,
            copies,
            ..
        } = prepared;
        let profile = plan.account();
        let _artwork = self.lock_artwork()?;
        self.with_background_policy_lock(|| {
            let validate = || -> Result<(), String> {
                if self.settings()? != *settings
                    || settings.steam_profile != Some(profile)
                    || self.collection_preferences(settings, profile)? != *preferences
                    || self.copy_preferences(settings, profile)? != *copies
                {
                    return Err(
                        "The profile, links or collection names changed. Review collections again."
                            .into(),
                    );
                }
                Ok(())
            };
            validate()?;
            let planner = self.planner(settings, profile)?;
            planner
                .apply_unified_with_check(plan, &Default::default(), || {
                    validate().map_err(io::Error::other)
                })
                .map_err(|e| format!("Couldn’t sync collections. {e}"))?;
            self.acknowledge_collection_names(
                settings,
                profile,
                preferences,
                plan.collection_groups(),
            )?;
            self.collection_preferences(settings, profile)
        })
    }
}

impl Desktop {
    fn review_groups(&mut self, options: Options, window: &Window, cx: &mut Context<Self>) {
        let Some(workspace) = self.workspace() else {
            return;
        };
        let settings = self.settings.clone();
        self.collections.review = Review::Idle;
        self.job(
            "Checking collections…",
            move || workspace.review_groups(settings, options),
            |this, result, _, _| {
                this.collections.review =
                    result.unwrap_or_else(|error| Review::Message(error, true));
            },
            window,
            cx,
        );
    }

    fn sync_groups(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(workspace) = self.workspace() else {
            return;
        };
        let Review::Ready(prepared) = std::mem::take(&mut self.collections.review) else {
            return;
        };
        if prepared.settings != self.settings || self.collections.value(cx) != prepared.preferences
        {
            self.collections.review =
                Review::Message("Settings changed. Review collections again.".into(), true);
            return;
        }
        let skipped = prepared.skipped;
        self.job(
            "Syncing collections…",
            move || workspace.sync_groups(&prepared),
            move |this, result, _, _| {
                this.collections.review = match result {
                    Ok(prefs) => {
                        this.collections.saved = Ok(prefs);
                        let message = if skipped == 0 {
                            "Collections synced.".into()
                        } else {
                            format!("Collections synced · {skipped} skipped")
                        };
                        Review::Message(message, false)
                    }
                    Err(error) => Review::Message(error, true),
                };
            },
            window,
            cx,
        );
    }

    pub(super) fn collection_review(&self, disabled: bool, cx: &Context<Self>) -> Div {
        let mut body = div().flex().flex_col().gap_2();
        let dirty = self.collections.saved.as_ref() != Ok(&self.collections.value(cx))
            || self.library.copies != self.copy_editor.settings_draft;
        if dirty {
            return body.child(quiet("Save your changes before syncing collections.", cx));
        }
        let disabled = disabled || self.is_busy() || self.pending_recovery;
        let mut actions = div().flex().items_center().gap_2();
        match &self.collections.review {
            Review::Ready(review) => {
                let plan = &review.plan;
                for change in plan.collection_changes() {
                    body = body.child(quiet(change.summary(), cx));
                }
                for group in plan.collection_groups() {
                    if group.manual_preserved + group.unresolved + group.retired > 0 {
                        body = body.child(quiet(format!("{} · {} manual members kept · {} unresolved · {} old records retired",
                            group.name, group.manual_preserved, group.unresolved, group.retired), cx));
                    }
                }
                for warning in plan.warnings() {
                    body = body.child(notice(warning.clone(), true, cx));
                }
                if review.skipped > 0 {
                    body = body.child(quiet(
                        format!("{} collections skipped for this sync.", review.skipped),
                        cx,
                    ));
                }
                if plan.files().is_empty() && plan.warnings().is_empty() {
                    body = body.child(quiet("No collection changes needed.", cx));
                } else if !plan.files().is_empty() {
                    if plan.collection_changes().is_empty() {
                        body = body.child(quiet("Clear obsolete local management records.", cx));
                    }
                    body = body.child(quiet(
                        "Exit Steam before applying. Pending game changes stay selected.",
                        cx,
                    ));
                    actions = actions.child(
                        button("apply-collection-sync", cx)
                            .primary()
                            .label("Apply changes")
                            .disabled(disabled)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.sync_groups(window, cx)),
                            ),
                    );
                }
            }
            Review::Attention {
                message,
                scope,
                missing,
                options,
            } => {
                body = body.child(notice(message.clone(), true, cx));
                if *scope != Scope::All {
                    if *missing {
                        let mut retry = options.clone();
                        retry.recreate.insert(scope.clone());
                        actions = actions.child(
                            button("recreate-group", cx)
                                .label("Review recreation")
                                .disabled(disabled)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.review_groups(retry.clone(), window, cx)
                                })),
                        );
                    }
                    let mut next = options.clone();
                    next.skip.insert(scope.clone());
                    next.recreate.remove(scope);
                    actions = actions.child(
                        button("skip-group", cx)
                            .label("Skip this collection")
                            .disabled(disabled)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.review_groups(next.clone(), window, cx)
                            })),
                    );
                }
            }
            Review::Message(message, issue) => {
                body = body.child(notice(message.clone(), *issue, cx))
            }
            Review::Idle => {}
        }
        if matches!(
            self.collections.review,
            Review::Ready(_) | Review::Attention { .. }
        ) {
            actions = actions.child(
                button("cancel-collection-sync", cx)
                    .label("Dismiss")
                    .disabled(disabled)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.collections.review = Review::Idle;
                        cx.notify();
                    })),
            );
        } else {
            actions = actions.child(
                button("review-collection-sync", cx)
                    .label("Sync collections…")
                    .disabled(disabled)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.review_groups(Options::default(), window, cx)
                    })),
            );
        }
        body.child(actions)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{launch::current_dispatcher, state, steam_sync::LibraryDraft};
    use std::fs;
    use sync2steam_steam::{ChangeRequest, DesiredShortcut, InstallStatus};

    #[test]
    fn collection_only_review_ignores_shortcut_drafts_and_rechecks_preferences() {
        let scratch =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/fixture-tmp");
        fs::create_dir_all(&scratch).unwrap();
        let tmp = tempfile::tempdir_in(scratch.canonicalize().unwrap()).unwrap();
        let workspace = Workspace {
            root: tmp.path().join("app"),
        };
        let settings = Settings {
            steam_root: tmp.path().join("Steam"),
            steam_profile: Some(42),
            epic_manifests: tmp.path().join("Manifests"),
            ..Default::default()
        };
        let config = settings.steam_root.join("userdata/42/config");
        let cloud = config.join("cloudstorage");
        fs::create_dir_all(&cloud).unwrap();
        fs::write(settings.steam_root.join("steam.exe"), []).unwrap();
        fs::write(cloud.join("cloud-storage-namespaces.json"), br#"[[7,"5"]]"#).unwrap();
        let namespace = cloud.join("cloud-storage-namespace-7.json");
        let manual = serde_json::json!({"key":"user-collections.manual","version":"5",
            "value":serde_json::json!({"id":"manual","name":"Favorites","added":[42],"removed":[]}).to_string()});
        fs::write(
            &namespace,
            serde_json::json!([["user-collections.manual", manual]]).to_string(),
        )
        .unwrap();
        workspace.save_settings(&settings).unwrap();
        let mut prefs = CollectionPreferences {
            enabled: true,
            ..Default::default()
        };
        workspace
            .save_collection_preferences(&settings, 42, &prefs)
            .unwrap();
        let planner = workspace.planner(&settings, 42).unwrap();
        let source = "epic:fixture:catalog:one";
        let seed = planner
            .preview(&[ChangeRequest::Upsert(DesiredShortcut {
                source_id: source.into(),
                title: "One".into(),
                dispatcher: current_dispatcher().unwrap(),
                token: state::hash(source.as_bytes()),
                status: InstallStatus::Unknown,
                retain_portrait_mode: false,
                artwork: Vec::new(),
            })])
            .unwrap();
        let apply = |plan: &Plan| {
            planner
                .apply_fixture_with_check(plan, &Default::default(), &|| Ok(()), || Ok(()))
                .unwrap()
        };
        apply(&seed);
        let shortcuts = config.join("shortcuts.vdf");
        let original = fs::read(&shortcuts).unwrap();
        let mut draft = LibraryDraft::default();
        draft.removals.insert(source.into());
        workspace
            .replace_library_draft(&settings, 42, &LibraryDraft::default(), &draft)
            .unwrap();
        let review = || {
            let Review::Ready(prepared) = workspace
                .review_groups(settings.clone(), Options::default())
                .unwrap()
            else {
                panic!("expected a collection-only plan")
            };
            prepared
        };
        let before = fs::read(&namespace).unwrap();
        let first = review();
        assert!(first.plan.changes().is_empty());
        assert_eq!(first.plan.collection_changes().len(), 2);
        assert_eq!(fs::read(&namespace).unwrap(), before);
        prefs.epic = "Epic games".into();
        workspace
            .save_collection_preferences(&settings, 42, &prefs)
            .unwrap();
        assert!(
            workspace
                .sync_groups(&first)
                .unwrap_err()
                .contains("names changed")
        );
        assert_eq!(fs::read(&namespace).unwrap(), before);
        let current = review();
        apply(&current.plan);
        workspace
            .with_background_policy_lock(|| {
                workspace.acknowledge_collection_names(
                    &settings,
                    42,
                    &current.preferences,
                    current.plan.collection_groups(),
                )
            })
            .unwrap();
        assert!(review().plan.files().is_empty());
        assert_eq!(
            workspace.collection_preferences(&settings, 42).unwrap(),
            prefs
        );
        assert_eq!(workspace.library_draft(&settings, 42).unwrap(), draft);
        assert_eq!(fs::read(shortcuts).unwrap(), original);
    }
}
