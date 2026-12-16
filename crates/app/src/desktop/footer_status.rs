use std::time::Duration;

use gpui_kit::component::{
    ActiveTheme, Sizable,
    button::{Button, ButtonVariants},
    menu::{DropdownMenu, PopupMenuItem},
};
use gpui_kit::{
    Animation, AnimationExt, AnyElement, Context, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, Window, div, px,
};

use crate::{
    artwork::ui::RefreshPhase,
    desktop::shell::{Desktop, Page, live_status},
};

const FEEDBACK_DURATION: Duration = Duration::from_secs(5);
const TRANSITION_DURATION: Duration = Duration::from_millis(160);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum FooterPhase {
    Total,
    Selection { adds: bool, removes: bool },
    Progress(&'static str),
    Outcome(usize),
    Refresh(u64, RefreshPhase),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FooterAction {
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
    transition: usize,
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

    pub(crate) fn render_footer_status(
        &mut self,
        hidden_selection: usize,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let total = self
            .snapshot
            .as_ref()
            .map_or(0, |snapshot| self.library.game_count(&snapshot.products));
        let refresh = self
            .library_art
            .refresh_activity()
            .map(|activity| FooterLine {
                phase: FooterPhase::Refresh(activity.id, activity.phase),
                label: activity.summary,
                action: if activity.running || activity.failed {
                    FooterAction::Refresh
                } else {
                    FooterAction::None
                },
                transient: !activity.running && !activity.failed,
            });
        let present = self.page == Page::Library;
        let line = if present {
            self.footer.resolve(
                self.footer_progress(),
                refresh,
                total,
                self.library.counts(),
            )
        } else {
            self.footer.hide();
            FooterLine::counts(total, self.library.counts())
        };
        if present && self.footer.shown != Some(line.phase) {
            self.footer.shown = Some(line.phase);
            self.footer.transition = self.footer.transition.wrapping_add(1);
            self.footer.expiration = line.transient.then(|| {
                let transition = self.footer.transition;
                let phase = line.phase;
                cx.spawn_in(window, async move |view, cx| {
                    cx.background_executor().timer(FEEDBACK_DURATION).await;
                    let _ = view.update_in(cx, |this, _, cx| {
                        if this.footer.shown != Some(phase) || this.footer.transition != transition
                        {
                            return;
                        }
                        match phase {
                            FooterPhase::Outcome(_) => {
                                if this
                                    .footer
                                    .outcome
                                    .as_ref()
                                    .is_some_and(|line| line.phase == phase)
                                {
                                    this.footer.clear_outcome();
                                }
                            }
                            FooterPhase::Refresh(id, _) => {
                                if this.library_art.refresh_activity().is_some_and(|activity| {
                                    activity.id == id && !activity.running && !activity.failed
                                }) {
                                    this.dismiss_refresh_activity(cx);
                                }
                            }
                            _ => return,
                        }
                        cx.notify();
                    });
                })
            });
        }

        let action = line.action;
        let content = if action == FooterAction::None {
            if present && self.artwork_refresh_focus.is_focused(window) {
                let footer_focus = self.artwork_refresh_focus.clone();
                let search = self.search.clone();
                window.on_next_frame(move |window, cx| {
                    if footer_focus.is_focused(window) || window.focused(cx).is_none() {
                        search.update(cx, |input, cx| input.focus(window, cx));
                    }
                });
            }
            let accessible_label = match line.phase {
                FooterPhase::Selection { .. } if hidden_selection > 0 => format!(
                    "{}. {hidden_selection} pending outside the results",
                    line.label
                ),
                _ => line.label.clone(),
            };
            live_status("library-footer-status", line.label, cx)
                .aria_label(accessible_label)
                .min_w_0()
                .truncate()
                .into_any_element()
        } else {
            self.footer_status_menu(line.label, action, cx)
        };
        let status = div()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .justify_start()
            .child(content);
        if !present || cx.reduce_motion() {
            status.into_any_element()
        } else {
            status
                .with_animation(
                    ("library-footer-transition", self.footer.transition),
                    Animation::new(TRANSITION_DURATION),
                    |status, progress| {
                        let progress = 1. - (1. - progress).powi(3);
                        status.opacity(0.78 + 0.22 * progress)
                    },
                )
                .into_any_element()
        }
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

    fn footer_status_menu(
        &self,
        label: String,
        action: FooterAction,
        cx: &Context<Self>,
    ) -> AnyElement {
        let view = cx.entity().downgrade();
        let description = if action == FooterAction::Refresh {
            "Artwork refresh actions"
        } else {
            "Dismiss feedback"
        };
        Button::new("library-footer-actions")
            .ghost()
            .small()
            .px_0()
            .min_w_0()
            .max_w_full()
            .text_size(px(13.))
            .text_color(cx.theme().muted_foreground)
            .track_focus(&self.artwork_refresh_focus)
            .accessibility_label(format!("{label}. {description}"))
            .child(div().min_w_0().truncate().child(label))
            .dropdown_menu(move |menu, _, cx| {
                let Some(view) = view.upgrade() else {
                    return menu;
                };
                view.update(cx, |this, cx| {
                    let activity = this.library_art.refresh_activity();
                    if action == FooterAction::Refresh
                        && activity.as_ref().is_some_and(|activity| activity.running)
                    {
                        return menu.item(PopupMenuItem::new("Stop refresh").on_click(
                            cx.listener(|this, _, _, cx| this.stop_cached_art_refresh(cx)),
                        ));
                    }
                    let menu = if action == FooterAction::Refresh
                        && activity.is_some_and(|activity| activity.failed)
                    {
                        menu.item(PopupMenuItem::new("Retry failed").on_click(cx.listener(
                            |this, _, window, cx| this.retry_cached_art_refresh(window, cx),
                        )))
                    } else {
                        menu
                    };
                    menu.item(PopupMenuItem::new("Dismiss").on_click(cx.listener(
                        move |this, _, window, cx| {
                            match action {
                                FooterAction::Refresh => this.dismiss_refresh_activity(cx),
                                FooterAction::Dismiss => this.footer.clear_outcome(),
                                FooterAction::None => return,
                            }
                            this.search.update(cx, |input, cx| input.focus(window, cx));
                            cx.notify();
                        },
                    )))
                })
            })
            .into_any_element()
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
