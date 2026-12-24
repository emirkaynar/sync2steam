use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui_kit::component::{
    WindowExt, button::ButtonVariants, checkbox::Checkbox, dialog::DialogEntrance,
};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    Context, InteractiveElement, ParentElement, StatefulInteractiveElement, Styled, Window, div, px,
};
use sync2steam_core::StoreProductId;
use sync2steam_steam::{ChangeKind, Installation, PlannedChange};

use crate::desktop::{controls::button, design, notices::PREPARE_APPLY_ERROR};
use crate::{
    artwork::SLOTS,
    desktop::shell::{Desktop, Page, Palette, quiet},
    library::{model::ShortcutIntent, session::TargetState},
    platform::live_session::LiveSteamSession,
    steam_sync::{
        CollectionSkip, LibraryDraft, ShortcutApplyResult, ShortcutSelection,
        ShortcutSelectionError,
    },
};

use super::{apply_selection::RenameSelection, apply_ui::steam_running};

type Selection = BTreeMap<StoreProductId, ShortcutIntent>;
pub(crate) type ShortcutArtworkProgress = Arc<Mutex<Option<(usize, usize)>>>;

fn prepare_selected_artwork(
    games: &[(StoreProductId, String)],
    mut prepare: impl FnMut(&StoreProductId, &str) -> Result<(), String>,
    mut progress: impl FnMut(usize, usize),
) -> usize {
    let mut incomplete = 0;
    for (index, (id, title)) in games.iter().enumerate() {
        progress(index, games.len());
        if prepare(id, title).is_err() {
            incomplete += 1;
        }
    }
    progress(games.len(), games.len());
    incomplete
}

pub(crate) enum ShortcutPrompt {
    Review {
        plan: Box<ShortcutSelection>,
        selection: Selection,
        session: Option<LiveSteamSession>,
    },
    Restart {
        plan: Box<ShortcutSelection>,
        selection: Selection,
        session: LiveSteamSession,
        remember: bool,
    },
    Collection {
        message: String,
        skip: CollectionSkip,
        selection: Selection,
        restart_noted: bool,
    },
}

fn expected_draft(selection: &Selection) -> LibraryDraft {
    let mut draft = LibraryDraft::default();
    for (id, intent) in selection {
        match intent {
            ShortcutIntent::Add => {
                draft.additions.insert(id.to_string());
            }
            ShortcutIntent::Remove { .. } => {
                draft.removals.insert(id.to_string());
            }
            ShortcutIntent::Rename {
                title,
                desired,
                saved,
                ..
            } => {
                draft.renames.insert(
                    id.to_string(),
                    RenameSelection {
                        old_title: title.clone(),
                        title: desired.clone(),
                        saved: saved.clone(),
                    },
                );
            }
        };
    }
    draft
}

#[cfg(test)]
fn matches_selection(selection: &Selection, changes: &[PlannedChange]) -> bool {
    matches_review(selection, changes, &BTreeMap::new())
}

fn matches_review(
    selection: &Selection,
    changes: &[PlannedChange],
    blocked: &BTreeMap<String, String>,
) -> bool {
    let expected: BTreeMap<_, _> = selection
        .iter()
        .map(|(id, intent)| (id.as_str(), intent))
        .collect();
    let mut covered = BTreeSet::new();
    for change in changes {
        let id = change.source_id.as_str();
        if !matches!(change.kind, ChangeKind::Add | ChangeKind::Remove)
            && !(change.kind == ChangeKind::Update
                && (change.artwork_changes == 0
                    || matches!(expected.get(id), Some(ShortcutIntent::Rename { .. }))))
        {
            continue;
        }
        if blocked.contains_key(id) {
            return false;
        }
        let matches = match (expected.get(id), change.kind) {
            (Some(ShortcutIntent::Add), ChangeKind::Add) => true,
            (
                Some(ShortcutIntent::Rename {
                    app_id,
                    token,
                    desired,
                    dispatcher,
                    ..
                }),
                ChangeKind::Update,
            ) => {
                *app_id == change.app_id
                    && *token == change.token
                    && *desired == change.title
                    && *dispatcher == change.dispatcher
            }
            (
                Some(ShortcutIntent::Remove {
                    app_id,
                    token,
                    dispatcher,
                    ..
                }),
                ChangeKind::Remove,
            ) => {
                *app_id == change.app_id
                    && *token == change.token
                    && *dispatcher == change.dispatcher
            }
            _ => false,
        };
        if !matches || !covered.insert(id) {
            return false;
        }
    }
    expected
        .keys()
        .all(|id| covered.contains(id) || blocked.contains_key(*id))
}

fn selection_changed() -> String {
    "Your Steam shortcuts changed. Refresh the Library and select the affected games again.".into()
}

fn steam_session_changed() -> String {
    "Steam closed, restarted or switched profiles. Check the selected profile and apply again."
        .into()
}

impl Desktop {
    pub(crate) fn apply_selected_shortcuts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prepare_shortcut_apply(
            CollectionSkip::default(),
            self.restart_note_shown(),
            window,
            cx,
        );
    }

    fn prepare_shortcut_apply(
        &mut self,
        skip: CollectionSkip,
        restart_noted: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_apply_shortcuts() || self.shortcut_prompt.is_some() {
            return;
        }
        let (Some(workspace), Some(account)) = (self.workspace(), self.valid_account()) else {
            return;
        };
        let settings = self.settings.clone();
        let selection = self.library.selected.clone();
        let draft = expected_draft(&selection);
        let expected = selection.clone();
        let skip_allowed = skip.clone();
        let artwork = self
            .snapshot
            .as_ref()
            .filter(|_| {
                settings.automatic_artwork
                    && !settings.offline_artwork
                    && !draft.additions.is_empty()
            })
            .map(|snapshot| {
                snapshot
                    .products
                    .iter()
                    .filter(|product| draft.additions.contains(product.id.as_str()))
                    .map(|product| (product.id.clone(), product.title.clone()))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let progress = (!artwork.is_empty()).then(|| Arc::new(Mutex::new(None)));
        let progress_updates = progress.clone();
        self.shortcut_artwork_progress = progress;
        self.shortcut_apply_active = true;
        self.library_job(
            "Preparing changes…",
            "Couldn’t apply changes",
            move || {
                let started = std::time::Instant::now();
                let result = (|| -> Result<_, String> {
                if workspace.pending_recovery(&settings, account)? {
                    return Ok((
                        Err(ShortcutSelectionError::Other(
                            "Recover the interrupted Steam update in Backups, then try again."
                                .into(),
                        )),
                        Some(TargetState::load(&workspace, &settings, account)),
                    ));
                }
                let session = match LiveSteamSession::open(&settings.steam_root, account) {
                    Ok(session) => session,
                    Err(_) => {
                        return Ok((
                            Err(ShortcutSelectionError::Other(
                                "Switch to the selected Steam profile or exit Steam, then try again."
                                    .into(),
                            )),
                            Some(TargetState::load(&workspace, &settings, account)),
                        ));
                    }
                };
                let mut incomplete = 0;
                if let Some(progress) = progress_updates {
                    let set_progress = |value| {
                        if let Ok(mut current) = progress.lock() {
                            *current = value;
                        }
                    };
                    incomplete = prepare_selected_artwork(
                        &artwork,
                        |id, title| workspace.prepare_artwork(
                            &settings, id, title, &SLOTS,
                        ),
                        |done, total| set_progress(Some((done, total))),
                    );
                    set_progress(None);
                }
                let plan = workspace
                    .preview_shortcut_selection(&settings, account, &draft, skip)
                    .and_then(|mut plan| {
                        if !matches_review(&expected, &plan.changes, &plan.blocked) {
                            return Err(ShortcutSelectionError::Other(selection_changed()));
                        }
                        if let Some(session) = &session {
                            session.verify().map_err(|_| {
                                ShortcutSelectionError::Other(steam_session_changed())
                            })?;
                        } else if steam_running().map_err(ShortcutSelectionError::Other)? {
                            return Err(ShortcutSelectionError::Other(
                                "Steam opened while preparing changes. Apply again.".into(),
                            ));
                        }
                        if incomplete > 0 {
                            plan.warnings.push(format!(
                                "Some artwork could not be downloaded for {incomplete} games. You can retry from Details."
                            ));
                        }
                        Ok((plan, session))
                    });
                let target = plan.as_ref().is_err_and(|error| !matches!(error, ShortcutSelectionError::Collection { .. }))
                    .then(|| TargetState::load(&workspace, &settings, account));
                Ok((plan, target))
                })();
                let failure = match &result {
                    Err(error) => Some(crate::diagnostics::failure_reason(error)),
                    Ok((Err(error), _)) => Some(error.diagnostic_reason()),
                    Ok((Ok(_), _)) => None,
                };
                workspace.log(crate::diagnostics::Event::Outcome {
                    operation: "Prepare Steam changes",
                    elapsed_ms: started.elapsed().as_millis(),
                    failure,
                });
                result
            },
            move |this, result, window, cx| {
                this.shortcut_artwork_progress = None;
                this.shortcut_apply_active = false;
                let Some((plan, target)) =
                    this.accept(result.map_err(|error| format!("{PREPARE_APPLY_ERROR}{error}")))
                else {
                    return;
                };
                if let Some(target) = target {
                    this.accept_target(Some(target));
                }
                match plan {
                    Ok((plan, session)) => {
                        this.steam_running = Some(session.is_some());
                        this.authorize_shortcut_apply(
                            plan,
                            selection,
                            restart_noted,
                            session,
                            window,
                            cx,
                        );
                    }
                    Err(ShortcutSelectionError::Collection { message, skip }) => {
                        this.open_shortcut_prompt(
                            ShortcutPrompt::Collection {
                                message,
                                skip: skip_allowed.including(skip),
                                selection,
                                restart_noted,
                            },
                            window,
                            cx,
                        );
                    }
                    Err(error) => this.error = Some(format!("{PREPARE_APPLY_ERROR}{error}")),
                }
            },
            window,
            cx,
        );
        if let Some(progress) = self.shortcut_artwork_progress.clone() {
            cx.spawn_in(window, async move |view, cx| {
                let mut previous = None;
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(120))
                        .await;
                    let active = view
                        .update_in(cx, |this, _, cx| {
                            let active = this
                                .shortcut_artwork_progress
                                .as_ref()
                                .is_some_and(|current| Arc::ptr_eq(current, &progress));
                            let counts = this.shortcut_apply_counts();
                            if active && counts != previous {
                                previous = counts;
                                cx.notify();
                            }
                            active
                        })
                        .unwrap_or(false);
                    if !active {
                        break;
                    }
                }
            })
            .detach();
        }
    }

    fn authorize_shortcut_apply(
        &mut self,
        plan: ShortcutSelection,
        selection: Selection,
        restart_noted: bool,
        session: Option<LiveSteamSession>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let action = restart_action(
            session.is_some(),
            self.settings.ask_before_steam_restart,
            restart_noted,
        );
        if !plan.has_writes
            || (action != RestartAction::Confirm
                && (!plan.blocked.is_empty()
                    || !plan.warnings.is_empty()
                    || !plan.collection_groups.is_empty()
                    || selection
                        .values()
                        .any(|intent| matches!(intent, ShortcutIntent::Rename { .. }))))
        {
            self.open_shortcut_prompt(
                ShortcutPrompt::Review {
                    plan: Box::new(plan),
                    selection,
                    session,
                },
                window,
                cx,
            );
            return;
        }
        match action {
            RestartAction::Confirm => {
                if let Some(session) = session {
                    self.open_shortcut_prompt(
                        ShortcutPrompt::Restart {
                            plan: Box::new(plan),
                            selection,
                            session,
                            remember: false,
                        },
                        window,
                        cx,
                    );
                }
            }
            RestartAction::DisplayNotice => {
                self.footer.report(
                    "Steam is open. Select Apply to restart it and save your changes.",
                    true,
                );
            }
            RestartAction::Apply => {
                self.start_shortcut_write(plan, selection, session, false, window, cx)
            }
        }
    }

    fn start_shortcut_write(
        &mut self,
        mut plan: ShortcutSelection,
        selection: Selection,
        session: Option<LiveSteamSession>,
        remember: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(workspace) = self.workspace() else {
            return;
        };
        if self.page != Page::Library
            || self.valid_account() != Some(plan.profile)
            || self.library.selected != selection
            || !self.can_apply_shortcuts()
        {
            self.error = Some(selection_changed());
            self.footer.report("Couldn’t apply changes", true);
            cx.notify();
            return;
        }
        self.shortcut_apply_active = true;
        let Some(session) = session else {
            self.write_shortcuts(plan, None, window, cx);
            return;
        };

        let settings = self.settings.clone();
        self.library_job(
            "Closing Steam…",
            "Couldn’t apply changes",
            move || {
                let mut saved = None;
                let closed = workspace.log_operation("Prepare and close Steam", || {
                    workspace.preflight_shortcut_selection(&plan)?;
                    let client = workspace.steam_lifecycle(plan.steam_root())?;
                    let verify_session = || session.verify().map_err(|_| steam_session_changed());
                    verify_session()?;
                    if remember {
                        saved = Some(workspace.remember_restart_preference(&mut plan)?);
                        workspace.preflight_shortcut_selection(&plan)?;
                        verify_session()?;
                    }
                    let closed = client.request_shutdown(|| session.verify()).map_err(|_| {
                        "Steam did not close. Close any running game, exit Steam, and try again.".to_owned()
                    })?;
                    Ok(closed.then_some(client))
                });
                let target = closed.is_err().then(|| {
                    TargetState::load(&workspace, saved.as_ref().unwrap_or(&settings), plan.profile)
                });
                Ok((plan, saved, closed, target))
            },
            move |this, result, window, cx| {
                if let Some((plan, saved, closed, target)) = this.accept(result) {
                    if let Some(saved) = saved {
                        this.settings.ask_before_steam_restart = saved.ask_before_steam_restart;
                    }
                    if let Some(target) = target {
                        this.accept_target(Some(target));
                    }
                    if let Some(client) = this.accept(closed) {
                        this.steam_running = Some(false);
                        this.write_shortcuts(plan, client, window, cx);
                        return;
                    }
                }
                this.shortcut_apply_active = false;
            },
            window,
            cx,
        );
    }

    fn write_shortcuts(
        &mut self,
        plan: ShortcutSelection,
        restart: Option<Installation>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(workspace) = self.workspace() else {
            return;
        };
        let settings = self.settings.clone();
        let account = plan.profile;
        let root = settings.steam_root.clone();
        let restart_log = workspace.clone();
        self.library_job(
            "Applying changes…",
            "Couldn’t apply changes",
            move || {
                let mut result = match workspace.log_operation("Verify Steam closed", || {
                    if steam_running()? {
                        return Err(
                            "Steam opened before the changes could be saved. Apply again.".into(),
                        );
                    }
                    Ok(())
                }) {
                    Ok(()) => workspace.apply_shortcut_selection(&plan),
                    Err(error) => ShortcutApplyResult {
                        error: Some(error),
                        ..ShortcutApplyResult::default()
                    },
                };
                result.blocked.extend(plan.blocked.keys().cloned());
                result.warnings.extend(plan.warnings);
                let target = TargetState::load(&workspace, &settings, account);
                Ok((result, target))
            },
            move |this, result, window, cx| {
                let Some((result, target)) = this.accept(result) else {
                    this.shortcut_apply_active = false;
                    return;
                };
                this.library
                    .selected
                    .retain(|id, _| !result.completed.contains(id.as_str()));
                let blocked: Vec<_> = this
                    .library
                    .selected
                    .iter()
                    .filter(|(id, _)| result.blocked.contains(id.as_str()))
                    .map(|(id, intent)| (id.clone(), intent.clone()))
                    .collect();
                this.accept_target(Some(target));
                if this.valid_account() == Some(account) && this.settings.steam_root == root {
                    this.library.selected.extend(blocked);
                }
                if let Some(client) = restart {
                    this.library_job(
                        "Reopening Steam…",
                        "Couldn’t reopen Steam",
                        move || {
                            restart_log.log_operation("Reopen Steam", || {
                                if steam_running()? {
                                    return Ok(());
                                }
                                client
                                    .reopen_client()
                                    .inspect_err(|error| {
                                        restart_log.log_io_failure("Start Steam process", error)
                                    })
                                    .map_err(|error| error.to_string())
                            })
                        },
                        move |this, reopening, window, cx| {
                            this.steam_running = reopening.is_ok().then_some(true);
                            this.finish_shortcut_write(result, reopening.is_ok(), window, cx);
                        },
                        window,
                        cx,
                    );
                } else {
                    this.finish_shortcut_write(result, true, window, cx);
                }
            },
            window,
            cx,
        );
    }

    fn finish_shortcut_write(
        &mut self,
        result: ShortcutApplyResult,
        reopened: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.shortcut_apply_active = false;
        if let Some(mut error) = result.error {
            let label = apply_failure_label(result.additions, result.removals, &error);
            if !reopened {
                error.push_str(" Steam also failed to reopen. Open Steam manually.");
            }
            self.error = Some(error);
            self.footer.report(label, true);
            return;
        }

        let mut notes = Vec::new();
        if result
            .warnings
            .iter()
            .any(|warning| warning.starts_with("Some artwork could not"))
        {
            notes.push("Some artwork skipped");
        }
        if result
            .warnings
            .iter()
            .any(|warning| warning.to_ascii_lowercase().contains("collection"))
        {
            notes.push("Check Steam collections");
        }
        if !result.blocked.is_empty() {
            notes.push("Some changes still pending");
        }
        if !reopened {
            notes.push("Open Steam to see your changes");
        }
        let message = match (result.additions + result.removals, result.renames) {
            (_, 0) => outcome_counts(result.additions, result.removals),
            (0, n) => format!("{n} renamed"),
            (_, n) => format!(
                "{} · {n} renamed",
                outcome_counts(result.additions, result.removals)
            ),
        };
        let label = if notes.is_empty() {
            message
        } else {
            format!("{message} · {}", notes.join(" · "))
        };
        self.footer.report(label, !notes.is_empty());
        if self.apply_focus.is_focused(window) || window.focused(cx).is_none() {
            self.search.update(cx, |input, cx| input.focus(window, cx));
        }
    }

    fn open_shortcut_prompt(
        &mut self,
        prompt: ShortcutPrompt,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.shortcut_prompt = Some(prompt);
        let view = cx.entity().downgrade();
        let reduced = cx.reduce_motion();
        window.open_dialog(cx, move |dialog, window, cx| {
            let Some(view) = view.upgrade() else {
                return dialog;
            };
            let (title, content) = view.update(cx, |this, cx| {
                let _design_frame = design::begin_frame(window, this.high_contrast, cx);
                this.shortcut_prompt_content(cx)
            });
            dialog
                .title(title)
                .width((window.viewport_size().width - px(48.)).min(px(468.)))
                .bg(Palette::read(cx).surface)
                .centered()
                .close_button(false)
                .overlay_closable(false)
                .entrance(if reduced {
                    DialogEntrance::None
                } else {
                    DialogEntrance::FadeSlide
                })
                .on_ok(|_, _, cx| {
                    cx.propagate();
                    false
                })
                .on_cancel(move |_, _, cx| {
                    view.update(cx, |this, cx| {
                        this.shortcut_prompt = None;
                        cx.notify();
                    });
                    true
                })
                .child(content)
        });
        cx.notify();
    }

    fn shortcut_prompt_content(&self, cx: &Context<Self>) -> (&'static str, gpui_kit::Div) {
        let reviewed = match &self.shortcut_prompt {
            Some(ShortcutPrompt::Review { plan, .. } | ShortcutPrompt::Restart { plan, .. }) => {
                Some(plan)
            }
            _ => None,
        };
        let (additions, removals) = reviewed.map_or_else(
            || self.library.counts(),
            |plan| {
                (
                    plan.changes
                        .iter()
                        .filter(|change| change.kind == ChangeKind::Add)
                        .count(),
                    plan.changes
                        .iter()
                        .filter(|change| change.kind == ChangeKind::Remove)
                        .count(),
                )
            },
        );
        let renames: Vec<_> = self
            .library
            .selected
            .iter()
            .filter_map(|(id, intent)| {
                if reviewed.is_some_and(|plan| plan.blocked.contains_key(id.as_str())) {
                    return None;
                }
                match intent {
                    ShortcutIntent::Rename { title, desired, .. } => {
                        Some(format!("{title} → {desired}"))
                    }
                    _ => None,
                }
            })
            .collect();
        let body = div()
            .flex()
            .flex_col()
            .gap_3()
            .px_1()
            .pb_1()
            .when(additions != 0 || removals != 0, |body| {
                body.child(format!("{additions} to add · {removals} to remove"))
            })
            .when(!renames.is_empty(), |body| {
                body.child(
                    div()
                        .id("review-title-changes")
                        .max_h(px(180.))
                        .overflow_y_scroll()
                        .children(renames.into_iter().map(|title| div().pb_1().child(title))),
                )
            })
            .when_some(reviewed, |body, plan| {
                let collections = plan.collection_groups.iter().map(|group| {
                    let mut message = format!(
                        "{} · {} memberships to add · {} to remove · {} manual members kept",
                        group.name,
                        group.added.len(),
                        group.removed.len(),
                        group.manual_preserved
                    );
                    if group.unresolved != 0 {
                        message.push_str(&format!(" · {} unresolved", group.unresolved));
                    }
                    div().pb_1().child(message)
                });
                let blocked = plan.blocked.iter().map(|(id, reason)| {
                    let title = self
                        .library
                        .selected
                        .iter()
                        .find_map(|(source, intent)| {
                            if source.as_str() != id {
                                return None;
                            }
                            match intent {
                                ShortcutIntent::Remove { title, .. }
                                | ShortcutIntent::Rename { title, .. } => Some(title.as_str()),
                                ShortcutIntent::Add => {
                                    self.snapshot.as_ref().and_then(|snapshot| {
                                        snapshot
                                            .products
                                            .iter()
                                            .find(|product| product.id == *source)
                                            .map(|product| product.title.as_str())
                                    })
                                }
                            }
                        })
                        .unwrap_or(id);
                    div().pb_1().child(format!("{title} · Pending. {reason}"))
                });
                body.child(
                    div()
                        .id("review-collection-and-pending-changes")
                        .max_h(px(180.))
                        .overflow_y_scroll()
                        .children(collections.chain(blocked))
                        .children(
                            plan.warnings
                                .iter()
                                .map(|message| div().pb_1().child(message.clone())),
                        ),
                )
            })
            .when(reviewed.is_some() || self.profiles.len() > 1, |body| {
                body.child(quiet(self.target_label(), cx))
            });
        let (title, action, body) = match &self.shortcut_prompt {
            Some(ShortcutPrompt::Review { plan, .. }) if !plan.has_writes => {
                ("Review Steam changes", "Done", body)
            }
            Some(ShortcutPrompt::Review {
                session: Some(_), ..
            }) => (
                "Review Steam changes",
                "Restart Steam and apply",
                body.child("Steam will close briefly and reopen when your changes are saved."),
            ),
            Some(ShortcutPrompt::Review { .. }) => ("Review Steam changes", "Apply changes", body),
            Some(ShortcutPrompt::Restart { remember, .. }) => (
                "Restart Steam to apply changes?",
                "Restart Steam and apply",
                body.child("Steam will close briefly and reopen when your changes are saved.")
                    .child(
                        Checkbox::new("skip-restart-confirmation")
                            .label("Don't ask again before restarting Steam")
                            .checked(*remember)
                            .on_change(cx.listener(|this, checked, _, cx| {
                                if let Some(ShortcutPrompt::Restart { remember, .. }) =
                                    this.shortcut_prompt.as_mut()
                                {
                                    *remember = *checked;
                                    cx.notify();
                                }
                            })),
                    ),
            ),
            Some(ShortcutPrompt::Collection { message, .. }) => (
                "A Steam collection needs attention",
                "Apply without this collection",
                body.child(message.clone()),
            ),
            None => return ("Apply", body),
        };
        let buttons = div()
            .flex()
            .flex_wrap()
            .justify_end()
            .gap_2()
            .pt_2()
            .child(
                button("cancel-shortcut-apply", cx)
                    .ghost()
                    .label("Cancel")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.shortcut_prompt = None;
                        window.close_dialog(cx);
                        window.focus(&this.apply_focus, cx);
                        cx.notify();
                    })),
            )
            .child(
                button("confirm-shortcut-apply", cx)
                    .primary()
                    .label(action)
                    .on_click(cx.listener(|this, _, window, cx| {
                        let prompt = this.shortcut_prompt.take();
                        window.close_dialog(cx);
                        window.focus(&this.apply_focus, cx);
                        match prompt {
                            Some(ShortcutPrompt::Review {
                                plan,
                                selection,
                                session,
                            }) => {
                                if plan.has_writes {
                                    this.start_shortcut_write(
                                        *plan, selection, session, false, window, cx,
                                    );
                                }
                            }
                            Some(ShortcutPrompt::Restart {
                                plan,
                                selection,
                                session,
                                remember,
                            }) => {
                                this.start_shortcut_write(
                                    *plan,
                                    selection,
                                    Some(session),
                                    remember,
                                    window,
                                    cx,
                                );
                            }
                            Some(ShortcutPrompt::Collection {
                                skip,
                                selection,
                                restart_noted,
                                ..
                            }) => {
                                if this.library.selected == selection && this.page == Page::Library
                                {
                                    this.prepare_shortcut_apply(skip, restart_noted, window, cx);
                                } else {
                                    this.error = Some(selection_changed());
                                    this.footer.report("Couldn’t apply changes", true);
                                    cx.notify();
                                }
                            }
                            None => {}
                        }
                    })),
            );
        (title, body.child(buttons))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum RestartAction {
    Confirm,
    DisplayNotice,
    Apply,
}

fn restart_action(running: bool, ask: bool, notice_shown: bool) -> RestartAction {
    match (running, ask, notice_shown) {
        (true, true, _) => RestartAction::Confirm,
        (true, false, false) => RestartAction::DisplayNotice,
        _ => RestartAction::Apply,
    }
}

fn apply_failure_label(additions: usize, removals: usize, error: &str) -> String {
    let reason = crate::diagnostics::failure_reason(error);
    if additions + removals > 0 {
        format!("{} · Apply stopped", outcome_counts(additions, removals))
    } else if reason == crate::diagnostics::UNKNOWN {
        "Apply failed".into()
    } else {
        format!("Apply failed · {reason}")
    }
}

fn outcome_counts(additions: usize, removals: usize) -> String {
    match (additions, removals) {
        (0, 0) => "Done".into(),
        (n, 0) => format!("{n} added"),
        (0, n) => format!("{n} removed"),
        (additions, removals) => format!("{additions} added · {removals} removed"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use sync2steam_steam::InstallStatus;

    fn change(source: &StoreProductId, kind: ChangeKind, app_id: u32) -> PlannedChange {
        PlannedChange {
            source_id: source.to_string(),
            title: "Fixture".into(),
            app_id,
            kind,
            artwork_changes: 0,
            dispatcher: PathBuf::from("sync2steam.exe"),
            token: format!("fixture-{app_id}"),
            status: InstallStatus::Unknown,
        }
    }

    #[test]
    fn save_failure_is_never_reported_as_a_restart_failure() {
        assert_eq!(
            apply_failure_label(0, 0, "The selected GOG games changed. Try Apply again."),
            "Apply failed · GOG product changed or missing"
        );
        assert_eq!(apply_failure_label(0, 0, "unknown"), "Apply failed");
        assert_eq!(
            apply_failure_label(0, 2, "unknown"),
            "2 removed · Apply stopped"
        );
    }

    #[test]
    fn restart_authorization_depends_on_fresh_process_state_and_user_preference() {
        assert_eq!(restart_action(false, true, false), RestartAction::Apply);
        assert_eq!(restart_action(false, false, true), RestartAction::Apply);
        assert_eq!(restart_action(true, true, false), RestartAction::Confirm);
        assert_eq!(
            restart_action(true, false, false),
            RestartAction::DisplayNotice
        );
        assert_eq!(restart_action(true, false, true), RestartAction::Apply);
    }

    #[test]
    fn cold_bulk_add_attempts_all_seven_games_after_a_provider_error() {
        let games: Vec<_> = (0..7)
            .map(|number| {
                let title = format!("Game {number}");
                (
                    StoreProductId::new("epic", &format!("game-{number}")).unwrap(),
                    title,
                )
            })
            .collect();
        let mut attempted = Vec::new();
        let mut progress = Vec::new();
        assert_eq!(
            prepare_selected_artwork(
                &games,
                |id, title| {
                    attempted.push(id.clone());
                    if title == "Game 1" {
                        Err("Fixture provider error".into())
                    } else {
                        Ok(())
                    }
                },
                |done, total| progress.push((done, total))
            ),
            1
        );
        assert_eq!(
            attempted,
            games.iter().map(|(id, _)| id.clone()).collect::<Vec<_>>()
        );
        assert_eq!(progress, (0..=7).map(|done| (done, 7)).collect::<Vec<_>>());
    }

    #[test]
    fn mixed_selection_requires_every_frozen_addition_and_removal() {
        let addition = StoreProductId::new("epic", "add").unwrap();
        let removal = StoreProductId::new("epic", "remove").unwrap();
        let other = StoreProductId::new("epic", "other").unwrap();
        let selection = BTreeMap::from([
            (addition.clone(), ShortcutIntent::Add),
            (
                removal.clone(),
                ShortcutIntent::Remove {
                    app_id: 10,
                    token: "fixture-10".into(),
                    title: "Fixture".into(),
                    dispatcher: PathBuf::from("sync2steam.exe"),
                },
            ),
        ]);
        let draft = expected_draft(&selection);
        assert_eq!(draft.additions, BTreeSet::from([addition.to_string()]));
        assert_eq!(draft.removals, BTreeSet::from([removal.to_string()]));
        let add = change(&addition, ChangeKind::Add, 11);
        let remove = change(&removal, ChangeKind::Remove, 10);
        assert!(matches_selection(
            &selection,
            &[add.clone(), remove.clone()]
        ));
        assert!(!matches_selection(
            &selection,
            std::slice::from_ref(&remove)
        ));
        let blocked = BTreeMap::from([(addition.to_string(), "Pending".into())]);
        let mut edited_title = remove.clone();
        edited_title.title = "Edited in Steam".into();
        assert!(matches_review(&selection, &[edited_title], &blocked));
        assert!(!matches_review(
            &selection,
            &[remove.clone(), add.clone()],
            &blocked
        ));
        assert!(!matches_selection(
            &selection,
            &[add.clone(), change(&removal, ChangeKind::Remove, 12)]
        ));
        assert!(!matches_selection(
            &selection,
            &[
                add.clone(),
                remove.clone(),
                change(&other, ChangeKind::Add, 13)
            ]
        ));
        assert!(!matches_selection(&selection, &[add.clone(), remove, add]));
    }
}
