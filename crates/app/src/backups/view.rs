use gpui_kit::base::StyledExt;
use gpui_kit::component::{Disableable, Sizable, button::ButtonVariants};
use gpui_kit::{Context, Div, FocusHandle, ParentElement, Pixels, Point, Styled, Window, div};
use sync2steam_steam::BackupEntry;

use super::presentation::{backup_date, file_groups, update_description};

use crate::desktop::controls::{button, section_start};
use crate::{
    desktop::shell::{Desktop, Page, Palette, notice, quiet},
    settings::dialog::{Category, setting_group},
};

#[derive(Default)]
pub(crate) struct Backups {
    entries: Option<Vec<BackupEntry>>,
    bytes: u64,
    expanded: Option<String>,
    active: Option<String>,
    error: Option<String>,
    opener: Option<(Point<Pixels>, Option<FocusHandle>)>,
}

impl Backups {
    pub(crate) fn remember_opener(&mut self, offset: Point<Pixels>, focus: Option<FocusHandle>) {
        self.opener = Some((offset, focus));
    }

    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }
}

impl Desktop {
    pub(crate) fn load_backups(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(profile) = self.valid_account() else {
            self.backups.entries = None;
            return;
        };
        #[cfg(target_arch = "wasm32")]
        if self.workspace.is_none() {
            let entries = crate::library::session::fixture::backup_entries(profile);
            self.backups.bytes = entries.iter().map(|entry| entry.bytes).sum();
            self.backups.entries = Some(entries);
            cx.notify();
            return;
        }
        let Some(workspace) = self.workspace() else {
            return;
        };
        let settings = self.settings.clone();
        self.job(
            "Reading Steam backups…",
            move || workspace.backup_history(&settings, profile),
            |this, result, _, _| match result {
                Ok(history) => {
                    this.pending_recovery = history.active.is_some();
                    this.backups.active =
                        history.active.map(|pending| pending.backup_id().to_owned());
                    this.backups.bytes = history.bytes;
                    this.backups.entries = Some(history.committed);
                    this.backups.error = None;
                }
                Err(error) => {
                    this.backups.entries = None;
                    this.backups.error = Some(error);
                }
            },
            window,
            cx,
        );
    }

    pub(crate) fn open_backups(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_busy() {
            return;
        }
        self.category = Category::Advanced;
        self.switch_page(Page::Settings, window, cx);
        self.load_backups(window, cx);
    }

    pub(crate) fn leave_review(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let result = self.review.result_message().map(str::to_owned);
        self.open_backups(window, cx);
        if let Some((offset, focus)) = self.backups.opener.take() {
            self.settings_scroll.set_offset(offset);
            if let Some(focus) = focus {
                window.focus(&focus, cx);
            }
        }
        self.status = result;
    }

    pub(crate) fn backup_settings(&self, cx: &Context<Self>) -> Div {
        let mut group = setting_group("Steam backups", cx)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .flex_wrap()
                    .pb_1()
                    .child(
                        div()
                            .text_sm()
                            .text_color(Palette::read(cx).muted)
                            .child("Profile"),
                    )
                    .child(self.profile_select()),
            )
            .children(
                self.backups
                    .error
                    .as_ref()
                    .map(|error| notice(error.clone(), true, cx)),
            );
        if self.pending_recovery || self.backups.active.is_some() {
            group = group.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .mt_2()
                    .child(notice(
                        "An interrupted Steam update needs recovery.",
                        true,
                        cx,
                    ))
                    .child(
                        div().child(
                            button("backup-review-recovery", cx)
                                .primary()
                                .label("Review recovery")
                                .disabled(self.is_busy() || !self.writes_available)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_backup_operation(None, window, cx)
                                })),
                        ),
                    ),
            );
        }
        if let Some(entries) = &self.backups.entries {
            if entries.is_empty() {
                group = group.child(quiet("No backups for this profile yet.", cx));
            } else {
                let count = entries.len();
                let megabytes = self.backups.bytes as f64 / 1_000_000.;
                let size = if megabytes < 1. {
                    "<1 MB".into()
                } else {
                    format!("{megabytes:.0} MB")
                };
                group = group
                    .child(quiet(
                        format!(
                            "{count} {} · {size}",
                            if count == 1 { "backup" } else { "backups" }
                        ),
                        cx,
                    ))
                    .children(entries.iter().map(|entry| self.backup_entry(entry, cx)));
            }
        } else if self.valid_account().is_none() && self.backups.error.is_none() {
            group = group.child(quiet("Choose a Steam profile to see its backups.", cx));
        }
        group
    }

    fn backup_entry(&self, entry: &BackupEntry, cx: &Context<Self>) -> Div {
        let id = entry.id.clone();
        let restore_id = id.clone();
        let expanded = self.backups.expanded.as_ref() == Some(&id);
        let date =
            backup_date(entry.started_at).unwrap_or_else(|| format!("Backup {}", entry.sequence));
        let summary = update_description(entry.summary);
        let title = entry.rolled_back.map_or_else(
            || summary.clone(),
            |count| {
                format!(
                    "Rolled back {count} {}",
                    if count == 1 { "update" } else { "updates" }
                )
            },
        );
        let colors = Palette::read(cx);
        section_start(div())
            .flex()
            .flex_col()
            .gap_2()
            .pb_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(div().text_sm().font_medium().child(title))
                            .child(quiet(date.clone(), cx)),
                    )
                    .child(
                        button(format!("backup-entry-{id}"), cx)
                            .small()
                            .ghost()
                            .label(if expanded { "Hide details" } else { "Details" })
                            .accessibility_label(format!(
                                "{} for backup {}",
                                if expanded {
                                    "Hide details"
                                } else {
                                    "Show details"
                                },
                                entry.sequence
                            ))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.backups.expanded = (this.backups.expanded.as_ref()
                                    != Some(&id))
                                .then(|| id.clone());
                                cx.notify();
                            })),
                    )
                    .child(
                        button(format!("backup-restore-{restore_id}"), cx)
                            .small()
                            .label("Review rollback…")
                            .disabled(
                                self.is_busy() || !self.writes_available || self.pending_recovery,
                            )
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_backup_operation(Some(restore_id.clone()), window, cx);
                            })),
                    ),
            )
            .children(expanded.then(|| {
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_2()
                    .rounded(gpui_kit::px(crate::desktop::design::CONTROL))
                    .bg(colors.surface)
                    .children(entry.rolled_back.is_some().then(|| quiet(summary, cx)))
                    .child(div().text_sm().font_medium().child("Changed file paths"))
                    .children(
                        file_groups(&entry.files)
                            .into_iter()
                            .map(|file| quiet(file, cx)),
                    )
            }))
    }
}
