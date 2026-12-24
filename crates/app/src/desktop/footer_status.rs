use crate::{
    artwork::ui::RefreshPhase,
    desktop::shell::{Desktop, Page},
};
use gpui_kit::{Context, Window};
use std::time::Duration;
const FEEDBACK_DURATION: Duration = Duration::from_secs(5);
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum FooterPhase {
    Total,
    Selection { adds: bool, removes: bool },
    RenameSelection,
    Progress(&'static str),
    Outcome(usize),
    Refresh(u64, RefreshPhase),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum FooterAction {
    None,
    Dismiss,
    Refresh,
}

#[derive(Clone)]
struct FooterLine {
    phase: FooterPhase,
    label: String,
    action: FooterAction,
    transient: bool,
}

impl FooterLine {
    fn text(phase: FooterPhase, label: impl Into<String>) -> Self {
        Self {
            phase,
            label: label.into(),
            action: FooterAction::None,
            transient: false,
        }
    }

    fn progress(label: &'static str, counts: Option<(usize, usize)>) -> Self {
        let text = counts.map_or_else(
            || label.to_owned(),
            |(done, total)| format!("{label} · {done} of {total}"),
        );
        Self::text(FooterPhase::Progress(label), text)
    }

    fn counts(total: usize, (adds, removes): (usize, usize)) -> Self {
        let (phase, label) = match (adds, removes) {
            (0, 0) => (
                FooterPhase::Total,
                if total == 1 {
                    "1 game".into()
                } else {
                    format!("{total} games")
                },
            ),
            (adds, 0) => (
                FooterPhase::Selection {
                    adds: true,
                    removes: false,
                },
                format!("{adds} to add"),
            ),
            (0, removes) => (
                FooterPhase::Selection {
                    adds: false,
                    removes: true,
                },
                format!("{removes} to remove"),
            ),
            (adds, removes) => (
                FooterPhase::Selection {
                    adds: true,
                    removes: true,
                },
                format!("{adds} to add · {removes} to remove"),
            ),
        };
        Self::text(phase, label)
    }
}

#[derive(Default)]
pub(crate) struct LibraryFooter {
    work: Option<&'static str>,
    outcome: Option<FooterLine>,
    next_result: usize,
    shown: Option<FooterPhase>,

    expiration: Option<gpui_kit::Task<()>>,
}

impl LibraryFooter {
    fn start(&mut self, label: &'static str) {
        self.work = Some(label);
        self.clear_outcome();
    }

    pub(crate) fn clear_outcome(&mut self) {
        self.outcome = None;
    }

    pub(crate) fn clear_success(&mut self) {
        if self.outcome.as_ref().is_some_and(|line| line.transient) {
            self.clear_outcome();
        }
    }

    pub(crate) fn report(&mut self, label: impl Into<String>, persistent: bool) {
        self.next_result = self.next_result.wrapping_add(1);
        let mut line = FooterLine::text(FooterPhase::Outcome(self.next_result), label);
        line.transient = !persistent;
        if persistent {
            line.action = FooterAction::Dismiss;
        }
        self.outcome = Some(line);
    }

    pub(crate) fn hide(&mut self) {
        self.shown = None;
        self.expiration = None;
    }

    fn resolve(
        &self,
        progress: Option<FooterLine>,
        refresh: Option<FooterLine>,
        total: usize,
        pending: (usize, usize),
    ) -> FooterLine {
        progress
            .or_else(|| self.outcome.clone())
            .or(refresh)
            .unwrap_or_else(|| FooterLine::counts(total, pending))
    }
}

impl Desktop {
    pub(crate) fn library_job<T: Send + 'static>(
        &mut self,
        label: &'static str,
        failure: &'static str,
        work: impl FnOnce() -> Result<T, String> + Send + 'static,
        done: impl FnOnce(&mut Self, Result<T, String>, &mut Window, &mut Context<Self>) + 'static,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_busy() {
            return;
        }
        self.footer.start(label);
        self.job(
            label,
            work,
            move |this, result, window, cx| {
                this.footer.work = None;
                done(this, result, window, cx);
                if this.footer.work.is_none()
                    && this.footer.outcome.is_none()
                    && this.error.is_some()
                {
                    this.footer.report(failure, true);
                }
            },
            window,
            cx,
        );
    }

    fn footer_progress(&self) -> Option<FooterLine> {
        let label = self.footer.work?;
        if let Some((done, total)) = self.shortcut_apply_counts() {
            return Some(FooterLine::progress(
                "Preparing artwork",
                Some((done, total)),
            ));
        }
        #[cfg(windows)]
        if let Some((phase, done, total)) = self.artwork_publication_state() {
            let counts = (total > 0).then_some((done, total));
            let mut line = FooterLine::progress(phase, counts);
            if counts.is_none() {
                line.label.push('…');
            }
            return Some(line);
        }
        Some(FooterLine::progress(label, None))
    }

    fn footer_line(&self) -> FooterLine {
        let refresh = self
            .library_art
            .refresh_activity()
            .map(|activity| FooterLine {
                phase: FooterPhase::Refresh(activity.id, activity.phase),
                label: activity.summary,
                action: FooterAction::Refresh,
                transient: !activity.running && !activity.failed,
            });
        let total = self
            .snapshot
            .as_ref()
            .map_or(0, |scan| self.library.game_count(&scan.products));
        let counts = self.library.counts();
        let line = self
            .footer
            .resolve(self.footer_progress(), refresh, total, counts);
        let renames = self.library.rename_count();
        if renames == 0
            || !matches!(
                line.phase,
                FooterPhase::Total | FooterPhase::Selection { .. }
            )
        {
            return line;
        }
        let label = if counts == (0, 0) {
            format!("{renames} to rename")
        } else {
            format!("{} · {renames} to rename", line.label)
        };
        FooterLine::text(FooterPhase::RenameSelection, label)
    }

    pub(crate) fn library_footer_status(&self) -> (String, FooterAction) {
        let line = self.footer_line();
        (line.label, line.action)
    }

    pub(crate) fn update_footer_status(&mut self, cx: &mut Context<Self>) {
        if self.page != Page::Library {
            self.footer.hide();
            return;
        }
        let line = self.footer_line();
        if self.footer.shown == Some(line.phase) {
            return;
        }
        self.footer.shown = Some(line.phase);
        self.footer.expiration = line.transient.then(|| {
            let timer = cx.background_executor().timer(FEEDBACK_DURATION);
            cx.spawn(async move |view, cx| {
                timer.await;
                let _ = view.update(cx, |this, cx| {
                    if this.footer.shown == Some(line.phase) {
                        this.clear_footer_success(cx);
                        cx.notify();
                    }
                });
            })
        });
    }
    pub(crate) fn clear_footer_success(&mut self, cx: &mut Context<Self>) {
        self.footer.clear_success();
        if self
            .library_art
            .refresh_activity()
            .is_some_and(|activity| !activity.running && !activity.failed)
        {
            self.dismiss_refresh_activity(cx);
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_counts_replace_total_and_omit_zero_sides() {
        for (counts, label) in [
            ((0, 0), "247 games"),
            ((3, 0), "3 to add"),
            ((0, 2), "2 to remove"),
            ((3, 2), "3 to add · 2 to remove"),
        ] {
            assert_eq!(FooterLine::counts(247, counts).label, label);
        }
        assert_eq!(FooterLine::counts(1, (0, 0)).label, "1 game");
        assert_eq!(FooterLine::counts(0, (0, 0)).label, "0 games");
    }

    #[test]
    fn foreground_feedback_hides_refresh_then_reveals_its_latest_state() {
        let mut footer = LibraryFooter::default();
        let progress = FooterLine::progress("Applying changes…", None);
        let refresh = |done| FooterLine {
            phase: FooterPhase::Refresh(1, RefreshPhase::Running),
            label: format!("Refreshing artwork · {done} of 6"),
            action: FooterAction::Refresh,
            transient: false,
        };
        footer.report("3 added · Some artwork skipped", true);
        assert_eq!(
            footer
                .resolve(Some(progress), Some(refresh(3)), 247, (2, 0))
                .label,
            "Applying changes…"
        );
        let result = footer.resolve(None, Some(refresh(4)), 247, (2, 0));
        assert_eq!(result.label, "3 added · Some artwork skipped");
        assert!(!result.transient);
        footer.outcome = None;
        assert_eq!(
            footer.resolve(None, Some(refresh(5)), 247, (2, 0)).label,
            "Refreshing artwork · 5 of 6"
        );
        assert_eq!(footer.resolve(None, None, 247, (2, 0)).label, "2 to add");
    }

    #[test]
    fn progress_updates_share_a_transition_and_selection_only_clears_success() {
        assert_eq!(
            FooterLine::progress("Preparing artwork", Some((4, 7))).phase,
            FooterLine::progress("Preparing artwork", Some((5, 7))).phase,
        );
        let mut footer = LibraryFooter::default();
        footer.report("3 added", false);
        assert!(footer.resolve(None, None, 247, (0, 0)).transient);
        footer.clear_success();
        assert_eq!(footer.resolve(None, None, 247, (0, 1)).label, "1 to remove");
        footer.report("Couldn’t apply changes", true);
        footer.clear_success();
        assert_eq!(
            footer.resolve(None, None, 247, (0, 1)).label,
            "Couldn’t apply changes"
        );
    }
}
