use std::time::Duration;

use crate::desktop::shell::{Desktop, INLINE_DETAILS_MIN_WIDTH, Page, Palette, quiet};
use gpui_kit::assets::IconName;
use gpui_kit::base::StyledExt;
use gpui_kit::component::{
    ActiveTheme, Disableable, Icon, Sizable,
    button::{Button, ButtonVariants},
};
use gpui_kit::{
    Animation, AnimationExt, AnyElement, Context, Div, InteractiveElement, IntoElement,
    ParentElement, Role, StatefulInteractiveElement, Styled, Window, div, px,
};
#[derive(Default)]
pub(crate) struct LibraryFeedback {
    pub(crate) epoch: u64,
    dismissed_background: Option<String>,
}

impl LibraryFeedback {
    pub(crate) fn clear_destination(&mut self) {
        self.dismissed_background = None;
    }
}

#[derive(Clone, Copy)]
enum NoticeAction {
    #[cfg(windows)]
    Later,
    #[cfg(windows)]
    ApplyArtworkPreferences,
    DismissError,
    RetryLibrary,
    OpenBackups,
    OpenBackground,
    DismissBackground,
}

struct Notice {
    icon: IconName,
    title: &'static str,
    message: String,
    actions: &'static [(&'static str, NoticeAction)],
    error: bool,
}

impl Desktop {
    fn notice_action(&mut self, action: NoticeAction, window: &mut Window, cx: &mut Context<Self>) {
        match action {
            #[cfg(windows)]
            NoticeAction::Later => {
                self.artwork_publication.dismiss();
                self.restore_library_notice_focus(window, cx);
            }
            #[cfg(windows)]
            NoticeAction::ApplyArtworkPreferences => {
                self.restore_library_notice_focus(window, cx);
                self.apply_artwork_preferences(window, cx);
            }
            NoticeAction::DismissError => {
                self.error = None;
                self.restore_library_notice_focus(window, cx);
            }
            NoticeAction::RetryLibrary => self.refresh(window, cx),
            NoticeAction::OpenBackups => self.open_backups(window, cx),
            NoticeAction::OpenBackground => {
                self.category = crate::settings::dialog::Category::Background;
                self.switch_page(Page::Settings, window, cx);
                self.load_background_status(window, cx);
            }
            NoticeAction::DismissBackground => {
                self.feedback.dismissed_background = self.background_pending();
                self.restore_library_notice_focus(window, cx);
            }
        }
        cx.notify();
    }

    fn restore_library_notice_focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        if window.last_input_was_keyboard() {
            if self.current_product().is_some()
                && window.viewport_size().width < px(INLINE_DETAILS_MIN_WIDTH)
            {
                window.focus(&self.details_focus, cx);
            } else {
                self.search.update(cx, |input, cx| input.focus(window, cx));
            }
        }
    }

    pub(crate) fn library_notice(&self, cx: &Context<Self>) -> Option<AnyElement> {
        if self.page != Page::Library {
            return None;
        }
        let notice = if self.pending_recovery {
            Notice {
                icon: IconName::TriangleAlert,
                title: "Interrupted Steam update",
                message: "Review recovery before applying further changes to this profile.".into(),
                actions: &[("Review recovery", NoticeAction::OpenBackups)],
                error: true,
            }
        } else if let Some(error) = &self.error {
            let can_retry = self.library_refresh_failed || self.workspace.is_none();
            Notice {
                icon: IconName::CircleAlert,
                title: if can_retry {
                    "Couldn’t refresh the library"
                } else {
                    "Something went wrong"
                },
                message: error.clone(),
                actions: if can_retry {
                    &[
                        ("Dismiss", NoticeAction::DismissError),
                        ("Retry", NoticeAction::RetryLibrary),
                    ]
                } else {
                    &[("Dismiss", NoticeAction::DismissError)]
                },
                error: true,
            }
        } else if let Some(offer) = self.artwork_preferences_notice() {
            offer
        } else if let Some(message) = self.background_pending()
            && self.feedback.dismissed_background.as_ref() != Some(&message)
        {
            Notice {
                icon: IconName::Info,
                title: "Background updates",
                message,
                actions: &[
                    ("Dismiss", NoticeAction::DismissBackground),
                    ("Settings", NoticeAction::OpenBackground),
                ],
                error: false,
            }
        } else {
            return None;
        };
        let error = notice.error;
        let card = div()
            .flex_shrink_0()
            .px_4()
            .pb_3()
            .child(self.render_notice(notice, cx));
        Some(if cx.reduce_motion() {
            card.into_any_element()
        } else {
            card.with_animation(
                (
                    if error {
                        "library-error-notice"
                    } else {
                        "library-artwork-notice"
                    },
                    self.feedback.epoch as usize,
                ),
                Animation::new(Duration::from_millis(150)),
                |card, progress| card.opacity(0.7 + 0.3 * progress),
            )
            .into_any_element()
        })
    }

    fn artwork_preferences_notice(&self) -> Option<Notice> {
        #[cfg(windows)]
        {
            let retry = self.artwork_publication.offer_retry()?;
            let description = if retry {
                "Check the selected Steam profile and online artwork settings, then retry."
            } else {
                "Applies to automatic artwork and portrait appearance for the selected profile."
            };
            Some(Notice {
                icon: if retry {
                    IconName::CircleAlert
                } else {
                    IconName::RefreshCw
                },
                title: if retry {
                    "Some artwork could not be updated"
                } else {
                    "Apply the new look to games already added to Steam?"
                },
                message: description.into(),
                actions: if retry {
                    &[
                        ("Later", NoticeAction::Later),
                        ("Retry", NoticeAction::ApplyArtworkPreferences),
                    ]
                } else {
                    &[
                        ("Later", NoticeAction::Later),
                        ("Apply", NoticeAction::ApplyArtworkPreferences),
                    ]
                },
                error: retry,
            })
        }
        #[cfg(not(windows))]
        None
    }

    fn notice_action_blocked(&self, _action: NoticeAction) -> bool {
        #[cfg(windows)]
        if matches!(_action, NoticeAction::ApplyArtworkPreferences) {
            return !self.can_apply_artwork_preferences();
        }
        false
    }

    fn render_notice(&self, notice: Notice, cx: &Context<Self>) -> Div {
        let colors = Palette::read(cx);
        let icon_color = if notice.error {
            cx.theme().danger
        } else {
            colors.accent
        };
        div()
            .block_mouse_except_scroll()
            .max_w(px(620.))
            .flex()
            .flex_wrap()
            .items_center()
            .gap_3()
            .p_3()
            .rounded_md()
            .border_1()
            .border_color(colors.line)
            .bg(colors.surface)
            .shadow_md()
            .child(
                div()
                    .size(px(32.))
                    .flex_shrink_0()
                    .rounded_md()
                    .bg(colors.raised)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(Icon::new(notice.icon).size(px(16.)).text_color(icon_color)),
            )
            .child(
                div()
                    .id("library-notice-message")
                    .role(if notice.error {
                        Role::Alert
                    } else {
                        Role::Status
                    })
                    .aria_label(format!("{}. {}", notice.title, notice.message))
                    .flex_1()
                    .min_w(px(180.))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().font_semibold().child(notice.title))
                    .child(quiet(notice.message, cx)),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .children(notice.actions.iter().enumerate().map(
                        |(index, &(label, action))| {
                            let button = Button::new(("library-notice-action", index))
                                .label(label)
                                .small()
                                .disabled(self.is_busy() || self.notice_action_blocked(action))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.notice_action(action, window, cx)
                                }));
                            if index == 1 {
                                button.primary()
                            } else {
                                button.ghost()
                            }
                        },
                    )),
            )
    }
}
