use std::time::Duration;

use gpui_kit::assets::IconName;
use gpui_kit::base::StyledExt;
use gpui_kit::component::{ActiveTheme, Disableable, Icon, Sizable, button::ButtonVariants};
use gpui_kit::{
    Animation, AnimationExt, AnyElement, Context, Div, InteractiveElement, IntoElement,
    ParentElement, Role, StatefulInteractiveElement, Styled, Window, div, px,
};

use super::{
    controls::button,
    shell::{Desktop, Page, Palette, quiet},
};

pub(crate) const PREPARE_APPLY_ERROR: &str = "Could not prepare Steam changes: ";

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
    #[cfg(windows)]
    ResolveCached {
        replace: bool,
    },
    #[cfg(windows)]
    ResolveChanged(bool),
    #[cfg(windows)]
    ToggleArtworkIssues,
    #[cfg(windows)]
    DismissArtworkIssues,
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
            #[cfg(windows)]
            NoticeAction::ResolveCached { replace } => {
                self.restore_library_notice_focus(window, cx);
                self.resolve_cached_artwork(replace, window, cx);
            }
            #[cfg(windows)]
            NoticeAction::ResolveChanged(replace) => {
                self.restore_library_notice_focus(window, cx);
                self.resolve_changed_artwork(replace, window, cx);
            }
            #[cfg(windows)]
            NoticeAction::ToggleArtworkIssues => {
                self.artwork_publication.expanded = !self.artwork_publication.expanded;
            }
            #[cfg(windows)]
            NoticeAction::DismissArtworkIssues => {
                self.artwork_publication.dismiss_issues();
                self.restore_library_notice_focus(window, cx);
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
        window.focus(&self.status_focus, cx);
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
            let (title, message) = if can_retry {
                ("Couldn’t refresh the library", error.as_str())
            } else if let Some(message) = error.strip_prefix(PREPARE_APPLY_ERROR) {
                ("Couldn’t prepare Steam changes", message)
            } else if let Some(message) = error.strip_prefix("Could not save Steam changes: ") {
                ("Couldn’t save Steam changes", message)
            } else {
                ("", error.as_str())
            };
            Notice {
                icon: IconName::CircleAlert,
                title,
                message: message.to_owned(),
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
            if let Some(item) = self.artwork_publication.changed_image() {
                let slot = crate::artwork::slot_name(item.slot());
                return Some(Notice {
                    icon: IconName::TriangleAlert,
                    title: "Artwork changed in Steam",
                    message: format!(
                        "{} · Steam already has an image for this {slot}. Back up the current image and replace it with your selection?",
                        item.title()
                    ),
                    actions: &[
                        ("Keep current", NoticeAction::ResolveChanged(false)),
                        ("Replace image", NoticeAction::ResolveChanged(true)),
                    ],
                    error: false,
                });
            }
            if let Some(items) = self.artwork_publication.listed_replacements() {
                let mut message = String::from(
                    "The cached originals differ from the Steam images. Use the cached images to replace the listed slots after backing up their current contents.",
                );
                for item in items {
                    message.push_str(&format!(
                        "\n{} · {}",
                        item.title(),
                        crate::artwork::slot_name(item.slot())
                    ));
                }
                return Some(Notice {
                    icon: IconName::Info,
                    title: "Steam artwork kept",
                    message,
                    actions: &[
                        (
                            "Keep current",
                            NoticeAction::ResolveCached { replace: false },
                        ),
                        (
                            "Use cached images",
                            NoticeAction::ResolveCached { replace: true },
                        ),
                    ],
                    error: false,
                });
            }
            if let Some((issues, retry)) = self.artwork_publication.issues() {
                let multiple = issues.len() > 1;
                let message = if !multiple {
                    issues[0].clone()
                } else if self.artwork_publication.expanded {
                    issues.join("\n\n")
                } else {
                    format!("{}\nAnd {} more.", issues[0], issues.len() - 1)
                };
                let actions: &'static [(&'static str, NoticeAction)] = match (multiple, retry) {
                    (false, false) => &[("Dismiss", NoticeAction::DismissArtworkIssues)],
                    (false, true) => &[
                        ("Dismiss", NoticeAction::DismissArtworkIssues),
                        ("Check again", NoticeAction::ApplyArtworkPreferences),
                    ],
                    (true, false) => &[
                        ("Dismiss", NoticeAction::DismissArtworkIssues),
                        ("Details", NoticeAction::ToggleArtworkIssues),
                    ],
                    (true, true) => &[
                        ("Dismiss", NoticeAction::DismissArtworkIssues),
                        ("Check again", NoticeAction::ApplyArtworkPreferences),
                        ("Details", NoticeAction::ToggleArtworkIssues),
                    ],
                };
                return Some(Notice {
                    icon: IconName::CircleAlert,
                    title: if multiple {
                        "Some artwork needs attention"
                    } else {
                        "Artwork update paused"
                    },
                    message,
                    actions,
                    error: true,
                });
            }
            let retry = self.artwork_publication.offer_retry()?;
            let description = if self.artwork_publication.retrying_cues() {
                "Check visual cues again to review the current Steam images and artwork choices."
            } else if retry {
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
                    "Apply the new look to managed games?"
                },
                message: description.into(),
                actions: if retry {
                    &[
                        ("Later", NoticeAction::Later),
                        ("Check again", NoticeAction::ApplyArtworkPreferences),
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
        if matches!(
            _action,
            NoticeAction::ApplyArtworkPreferences
                | NoticeAction::ResolveCached { replace: true }
                | NoticeAction::ResolveChanged(true)
        ) {
            return !self.can_apply_artwork_preferences();
        }
        false
    }

    fn render_notice(&self, notice: Notice, cx: &Context<Self>) -> Div {
        let colors = Palette::read(cx);
        let epoch = self.feedback.epoch;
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
            .rounded(gpui_kit::px(crate::desktop::design::CONTROL))
            .border_1()
            .border_color(colors.line)
            .bg(colors.surface)
            .shadow_md()
            .child(
                div()
                    .size(px(32.))
                    .flex_shrink_0()
                    .rounded(gpui_kit::px(crate::desktop::design::CONTROL))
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
                    .aria_label(if notice.title.is_empty() {
                        notice.message.clone()
                    } else {
                        format!("{}. {}", notice.title, notice.message)
                    })
                    .flex_1()
                    .min_w(px(180.))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .children(
                        (!notice.title.is_empty())
                            .then(|| div().font_semibold().child(notice.title)),
                    )
                    .child(
                        div()
                            .id(("notice-details", epoch as usize))
                            .max_h(px(148.))
                            .overflow_y_scroll()
                            .child(quiet(notice.message, cx)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .children(notice.actions.iter().enumerate().map(
                        |(index, &(label, action))| {
                            #[cfg(windows)]
                            let label = match action {
                                NoticeAction::ToggleArtworkIssues
                                    if self.artwork_publication.expanded =>
                                {
                                    "Show less"
                                }
                                NoticeAction::ResolveChanged(true) => match self
                                    .artwork_publication
                                    .changed_image()
                                    .map(|item| item.slot())
                                {
                                    Some(sync2steam_steam::ArtworkSlot::Portrait) => {
                                        "Replace portrait"
                                    }
                                    Some(sync2steam_steam::ArtworkSlot::Hero) => "Replace hero",
                                    Some(sync2steam_steam::ArtworkSlot::Landscape) => {
                                        "Replace landscape"
                                    }
                                    Some(sync2steam_steam::ArtworkSlot::Logo) => "Replace logo",
                                    _ => label,
                                },
                                _ => label,
                            };
                            let button = button(("library-notice-action", index), cx)
                                .label(label)
                                .small()
                                .disabled(self.is_busy() || self.notice_action_blocked(action))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    if this.feedback.epoch == epoch {
                                        this.notice_action(action, window, cx)
                                    }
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
