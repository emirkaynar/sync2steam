use std::{path::Path, sync::Arc};

#[cfg(windows)]
use crate::workspace::Workspace;
use crate::{
    desktop::shell::{Desktop, Page},
    library::session::TargetState,
};
use gpui_kit::{Context, FocusHandle, Window, px};

use super::restore::{RecoveryPreview, RestorePreview};

mod dialog;

enum Operation {
    Recover,
    Restore,
}

enum ReviewedWrite {
    Recover(Arc<RecoveryPreview>),
    Restore(Arc<RestorePreview>),
}

impl ReviewedWrite {
    fn destination(&self) -> (&Path, u32) {
        match self {
            Self::Recover(plan) => (plan.steam_root(), plan.profile),
            Self::Restore(plan) => (plan.steam_root(), plan.profile),
        }
    }

    #[cfg(windows)]
    fn apply(self, workspace: &Workspace) -> Result<sync2steam_steam::ApplyOutcome, String> {
        match self {
            Self::Recover(plan) => workspace.recover(&plan),
            Self::Restore(plan) => workspace.restore(&plan),
        }
    }
}

pub(crate) struct Confirmation {
    write: ReviewedWrite,
    steam_closed: bool,
    cancel_focus: FocusHandle,
    return_focus: Option<FocusHandle>,
}

#[derive(Default)]
pub(crate) struct Review {
    pub confirmation: Option<Confirmation>,
    pub restore: Option<Arc<RestorePreview>>,
    pub recovery: Option<Arc<RecoveryPreview>>,
    result: Option<String>,
}

impl Review {
    pub(crate) fn result_message(&self) -> Option<&str> {
        self.result.as_deref()
    }
}

impl Desktop {
    pub(crate) fn review_title(&self) -> &'static str {
        "Backup review"
    }

    pub(crate) fn open_backup_operation(
        &mut self,
        id: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_busy() {
            return;
        }
        self.backups
            .remember_opener(self.settings_scroll.offset(), window.focused(cx));
        self.invalidate_preview();
        self.review = Review::default();
        self.switch_page(Page::BackupReview, window, cx);
        if let Some(id) = id {
            self.make_restore_preview(id, window, cx);
        } else {
            self.make_recovery_preview(window, cx);
        }
    }

    fn make_restore_preview(&mut self, id: String, window: &Window, cx: &mut Context<Self>) {
        let (Some(workspace), Some(account)) = (self.workspace(), self.valid_account()) else {
            return;
        };
        self.invalidate_preview();
        self.review.result = None;
        let settings = self.settings.clone();
        self.job(
            "Reviewing Steam rollback…",
            move || workspace.preview_backup_restore(&settings, account, &id),
            |this, result, window, cx| {
                if let Some(restore) = this.accept(result) {
                    this.review.restore = Some(Arc::new(restore));
                    this.begin_confirmation(Operation::Restore, window, cx);
                }
            },
            window,
            cx,
        );
    }

    fn make_recovery_preview(&mut self, window: &Window, cx: &mut Context<Self>) {
        let (Some(workspace), Some(account)) = (self.workspace(), self.valid_account()) else {
            return;
        };
        self.invalidate_preview();
        self.review.result = None;
        let settings = self.settings.clone();
        self.job(
            "Reading interrupted Steam write…",
            move || {
                let recovery = workspace.preview_recovery(&settings, account)?;
                let target = TargetState::load(&workspace, &settings, account);
                Ok((recovery, target))
            },
            |this, result, _, _| {
                if let Some((recovery, target)) = this.accept(result) {
                    this.accept_target(Some(target));
                    this.review.recovery = recovery.map(Arc::new);
                    if this.review.recovery.is_none() {
                        this.status = Some("No interrupted Steam update for this profile.".into());
                    }
                }
            },
            window,
            cx,
        );
    }

    fn begin_confirmation(
        &mut self,
        operation: Operation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let write = match operation {
            Operation::Recover => self.review.recovery.clone().map(ReviewedWrite::Recover),
            Operation::Restore => self.review.restore.clone().map(ReviewedWrite::Restore),
        };
        if let Some(write) = write
            .filter(|write| !self.is_busy() && self.valid_account() == Some(write.destination().1))
        {
            let cancel_focus = cx.focus_handle();
            self.confirmation_scroll
                .set_offset(gpui_kit::point(px(0.), px(0.)));
            self.review.confirmation = Some(Confirmation {
                write,
                steam_closed: false,
                cancel_focus: cancel_focus.clone(),
                return_focus: window.focused(cx),
            });
            window.focus(&cancel_focus, cx);
            cx.notify();
        }
    }

    fn cancel_confirmation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(confirmation) = self.review.confirmation.take() {
            if matches!(confirmation.write, ReviewedWrite::Restore(_)) {
                self.leave_review(window, cx);
                return;
            }
            window.focus(
                confirmation
                    .return_focus
                    .as_ref()
                    .unwrap_or(&self.review_back_focus),
                cx,
            );
            cx.notify();
        }
    }

    pub(crate) fn intercept_review_cancel(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.is_busy() && self.review.confirmation.is_some() {
            self.cancel_confirmation(window, cx);
            return true;
        }
        if !self.is_busy() {
            self.leave_review(window, cx);
            return true;
        }
        false
    }

    fn confirm_write(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_busy()
            || !self.writes_available
            || !self
                .review
                .confirmation
                .as_ref()
                .is_some_and(|confirmation| confirmation.steam_closed)
        {
            return;
        }
        let Some(confirmation) = self.review.confirmation.take() else {
            return;
        };
        self.write_backup(confirmation.write, window, cx);
    }

    #[cfg(target_arch = "wasm32")]
    fn write_backup(&mut self, _: ReviewedWrite, _: &mut Window, _: &mut Context<Self>) {}

    #[cfg(windows)]
    fn write_backup(&mut self, write: ReviewedWrite, window: &Window, cx: &mut Context<Self>) {
        let account = write.destination().1;
        let Some(workspace) = self
            .workspace()
            .filter(|_| self.valid_account() == Some(account))
        else {
            return;
        };
        self.invalidate_preview();
        self.review.result = None;
        let (label, outcome) = match &write {
            ReviewedWrite::Recover(_) => (
                "Recovering interrupted Steam write…",
                "Steam library recovered",
            ),
            ReviewedWrite::Restore(_) => {
                ("Rolling back Steam changes…", "Steam changes rolled back")
            }
        };
        let settings = self.settings.clone();
        self.job(
            label,
            move || {
                let result = write.apply(&workspace);
                let target = TargetState::load(&workspace, &settings, account);
                Ok((result, target))
            },
            move |this, result, window, cx| {
                window.focus(&this.review_back_focus, cx);
                if let Some((result, target)) = this.accept(result) {
                    this.accept_target(Some(target));
                    if let Some(applied) = this.accept(result) {
                        this.update_library_projection(cx);
                        this.review.result = Some(if applied.files_changed == 0 {
                            "Steam library is already up to date".into()
                        } else {
                            outcome.into()
                        });
                    }
                }
            },
            window,
            cx,
        );
    }
}
