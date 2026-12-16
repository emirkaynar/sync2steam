use std::path::{Path, PathBuf};

use gpui_kit::base::StyledExt;
use gpui_kit::component::{
    ActiveTheme, Disableable, Icon, IconName,
    button::{Button, ButtonVariants},
    checkbox::Checkbox,
    spinner::Spinner,
};
use gpui_kit::{Context, Div, IntoElement, ParentElement, Styled, div};

use super::{Operation, ReviewedWrite};
use crate::backups::presentation::{backup_date, file_groups, update_description};
use crate::desktop::shell::{Desktop, live_status, notice, quiet, section};

impl Desktop {
    fn confirmation_card(&self, cx: &Context<Self>) -> Option<Div> {
        let commitment = self.review.confirmation.as_ref()?;
        let (steam_root, profile) = commitment.write.destination();
        let backup_id = match &commitment.write {
            ReviewedWrite::Restore(plan) => &plan.backup_id,
            ReviewedWrite::Recover(plan) => &plan.backup_id,
        };
        let (title, description) = match &commitment.write {
            ReviewedWrite::Restore(preview) => {
                let plan = preview.rollback()?;
                let time = backup_date(plan.started_at).unwrap_or_else(|| "this update".into());
                let updates = plan.updates;
                let description = if updates == 1 {
                    "This will undo the selected update.".into()
                } else if updates == 2 {
                    "This will undo the selected update and 1 newer update.".into()
                } else {
                    format!("This will undo the selected update and {} newer updates.", updates - 1)
                };
                (format!("Roll back to before {time}?"), description)
            }
            ReviewedWrite::Recover(_) => (
                "Confirm interrupted-write recovery".into(),
                "Restore the interrupted transaction for this profile. Recovery stops if it finds an unfamiliar change.".into(),
            ),
        };
        Some(
            section(title, cx)
                .child(description)
                .child(div().font_semibold().child(self.target_label()))
                .child(quiet(
                    profile_path(steam_root, profile).display().to_string(),
                    cx,
                ))
                .children(match &commitment.write {
                    ReviewedWrite::Restore(preview) => preview.rollback().map(|plan| {
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(quiet(update_description(Some(plan.summary)), cx))
                            .child(review_files(&file_groups(&plan.files), cx))
                    }),
                    ReviewedWrite::Recover(plan) => Some(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(quiet(format!("Backup {backup_id}"), cx))
                            .child(review_files(&plan.files, cx)),
                    ),
                })
                .child(quiet(
                    "Exit Steam from its menu or notification area before applying.",
                    cx,
                ))
                .child(
                    Checkbox::new("steam-closed")
                        .label("Steam is fully closed")
                        .checked(commitment.steam_closed)
                        .on_change(cx.listener(|this, checked, _, cx| {
                            if let Some(confirmation) = &mut this.review.confirmation {
                                confirmation.steam_closed = *checked;
                            }
                            cx.notify();
                        })),
                ),
        )
    }

    fn review_restore(&self, cx: &Context<Self>) -> Option<Div> {
        let backup = self.review.restore.as_ref()?;
        let plan = backup.rollback()?;
        Some(
            section("Review rollback", cx)
                .child(quiet(update_description(Some(plan.summary)), cx))
                .child(review_files(&file_groups(&plan.files), cx))
                .child(
                    div().flex().justify_end().child(
                        Button::new("review-restore")
                            .label("Continue to rollback")
                            .primary()
                            .disabled(
                                self.is_busy() || self.pending_recovery || !self.writes_available,
                            )
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.begin_confirmation(Operation::Restore, window, cx)
                            })),
                    ),
                ),
        )
    }

    fn review_recovery(&self, cx: &Context<Self>) -> Option<Div> {
        let recovery = self.review.recovery.as_ref()?;
        Some(
            section("Interrupted Steam write", cx)
                .child(quiet(
                    profile_path(recovery.steam_root(), recovery.profile)
                        .display()
                        .to_string(),
                    cx,
                ))
                .child(quiet(
                    format!(
                        "Backup {}  ·  {} files",
                        recovery.backup_id,
                        recovery.files.len()
                    ),
                    cx,
                ))
                .child(review_files(&recovery.files, cx))
                .children(self.review.confirmation.is_none().then(|| {
                    div().flex().justify_end().child(
                        Button::new("confirm-recovery")
                            .label("Review and recover…")
                            .primary()
                            .disabled(self.is_busy() || !self.writes_available)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.begin_confirmation(Operation::Recover, window, cx);
                            })),
                    )
                })),
        )
    }

    fn review_notice(&self, cx: &Context<Self>) -> Option<gpui_kit::Stateful<Div>> {
        self.profiles_error
            .as_ref()
            .or(self.target_error.as_ref())
            .map(|error| notice(error.clone(), true, cx))
    }

    fn operation_result(&self, result: &str, cx: &Context<Self>) -> Div {
        let panel = Self::panel("review-result")
            .items_center()
            .justify_center()
            .text_center()
            .gap_2()
            .child(Icon::new(IconName::Check).text_color(cx.theme().primary))
            .child(
                live_status("steam-write-result", result.to_owned(), cx)
                    .text_xl()
                    .font_semibold(),
            )
            .children(
                self.error
                    .as_ref()
                    .map(|error| notice(error.clone(), false, cx)),
            )
            .children(self.review_notice(cx));
        Self::scroll_panel(panel, &self.review_scroll, "Steam update result", false, cx)
    }

    fn review_footer(&self, cx: &Context<Self>) -> Div {
        if let Some(commitment) = &self.review.confirmation {
            let label = match &commitment.write {
                ReviewedWrite::Recover(_) => "Confirm recovery",
                ReviewedWrite::Restore(_) => "Roll back",
            };
            return div()
                .flex()
                .items_center()
                .justify_end()
                .gap_2()
                .pt_3()
                .border_t_1()
                .border_color(cx.theme().border)
                .child(
                    Button::new("cancel-commit")
                        .ghost()
                        .label("Cancel")
                        .track_focus(&commitment.cancel_focus)
                        .on_click(
                            cx.listener(|this, _, window, cx| this.cancel_confirmation(window, cx)),
                        ),
                )
                .child(
                    Button::new("confirm-commit")
                        .primary()
                        .label(label)
                        .disabled(!commitment.steam_closed || self.is_busy())
                        .on_click(
                            cx.listener(|this, _, window, cx| this.confirm_write(window, cx)),
                        ),
                );
        }

        div()
            .flex()
            .justify_end()
            .pt_3()
            .border_t_1()
            .border_color(cx.theme().border)
            .child(
                Button::new("back-to-backups")
                    .label(if self.review.result.is_some() {
                        "Done"
                    } else {
                        "Back"
                    })
                    .track_focus(&self.review_back_focus)
                    .disabled(self.is_busy())
                    .on_click(cx.listener(|this, _, window, cx| this.leave_review(window, cx))),
            )
    }

    pub fn render_review(&self, cx: &Context<Self>) -> impl IntoElement {
        let root = div().flex().flex_col().flex_1().min_h_0().gap_3();
        let mut panel = Self::panel("backup-review")
            .child(div().font_semibold().child(self.target_label()))
            .children(self.review_notice(cx))
            .children(
                self.error
                    .as_ref()
                    .map(|error| notice(error.clone(), true, cx)),
            )
            .children(
                self.status
                    .as_ref()
                    .map(|status| live_status("review-status", status.clone(), cx)),
            );
        if let Some(label) = self.busy {
            panel = panel.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(Spinner::new().color(cx.theme().primary))
                    .child(live_status("review-progress", label, cx)),
            );
        }
        if let Some(result) = &self.review.result {
            return root
                .child(self.operation_result(result, cx))
                .child(self.review_footer(cx));
        }
        if let Some(confirmation) = self.confirmation_card(cx) {
            panel = panel.child(confirmation);
        } else {
            panel = panel
                .children(self.review_restore(cx))
                .children(self.review_recovery(cx));
        }
        root.child(Self::scroll_panel(
            panel,
            &self.review_scroll,
            "Review content",
            false,
            cx,
        ))
        .child(self.review_footer(cx))
    }
}

fn profile_path(root: &Path, profile: u32) -> PathBuf {
    root.join("userdata").join(profile.to_string())
}

fn review_files(files: &[String], cx: &gpui_kit::App) -> Div {
    div()
        .flex()
        .flex_col()
        .children(files.iter().map(|file| quiet(file.clone(), cx)))
}
