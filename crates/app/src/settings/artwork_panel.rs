use gpui_kit::base::StyledExt;
use gpui_kit::component::{
    Disableable, IconName, Sizable,
    button::{Button, ButtonVariants},
    menu::{DropdownMenu, PopupMenuItem},
};
use gpui_kit::{
    Context, Div, FocusHandle, InteractiveElement, IntoElement, ParentElement, Pixels, Point,
    ScrollAnchor, ScrollHandle, Stateful, StatefulInteractiveElement, Styled, Window, div, point,
    px,
};

use crate::artwork::cache::{ArtworkCachePlan, ArtworkCacheScope};

use crate::{
    desktop::shell::{Desktop, Page, live_status, quiet},
    settings::dialog::{setting_divider, setting_group, setting_row, setting_switch},
};

pub(crate) struct ArtworkSettings {
    advanced: bool,
    clear: CacheClear,
    clear_opener: FocusHandle,
    clear_cancel: FocusHandle,
    clear_anchor: ScrollAnchor,
    clear_return_scroll: Point<Pixels>,
}

impl ArtworkSettings {
    pub(crate) fn new(scroll: ScrollHandle, cx: &mut Context<Desktop>) -> Self {
        Self {
            advanced: false,
            clear: CacheClear::Closed,
            clear_opener: cx.focus_handle(),
            clear_cancel: cx.focus_handle(),
            clear_anchor: ScrollAnchor::for_handle(scroll),
            clear_return_scroll: point(px(0.), px(0.)),
        }
    }

    pub(crate) fn reset(&mut self) {
        self.advanced = false;
        self.clear = CacheClear::Closed;
    }
}

#[derive(Default)]
enum CacheClear {
    #[default]
    Closed,
    Selecting,
    Reviewed(ArtworkCachePlan),
}

#[derive(Clone, Copy)]
enum ArtworkLimit {
    Batch,
    Downloads,
}

impl ArtworkLimit {
    fn label(self) -> &'static str {
        match self {
            Self::Batch => "IDs per SteamGridDB request",
            Self::Downloads => "Simultaneous image downloads",
        }
    }

    fn id(self) -> &'static str {
        match self {
            Self::Batch => "artwork-batch-size",
            Self::Downloads => "artwork-download-concurrency",
        }
    }

    fn maximum(self) -> usize {
        match self {
            Self::Batch => 20,
            Self::Downloads => 8,
        }
    }

    fn saved(self, desktop: &Desktop) -> usize {
        match self {
            Self::Batch => desktop.settings_draft.artwork_batch_size,
            Self::Downloads => desktop.settings_draft.artwork_download_concurrency,
        }
    }

    fn environment(self, desktop: &Desktop) -> Option<usize> {
        match self {
            Self::Batch => desktop.library_art.batch_size_override(),
            Self::Downloads => desktop.library_art.download_concurrency_override(),
        }
    }

    fn save(self, desktop: &mut Desktop, value: usize) {
        match self {
            Self::Batch => desktop.settings_draft.artwork_batch_size = value,
            Self::Downloads => desktop.settings_draft.artwork_download_concurrency = value,
        }
    }
}

impl Desktop {
    pub(super) fn render_artwork_settings(
        &self,
        disabled: bool,
        key_disabled: bool,
        cx: &Context<Self>,
    ) -> Div {
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                setting_group("Visual cues", cx)
                    .child(setting_switch(
                        "grayscale-uninstalled-steam",
                        "Grayscale covers for uninstalled games",
                        self.settings_draft.grayscale_uninstalled_steam,
                        disabled,
                        |view, value| view.settings_draft.grayscale_uninstalled_steam = value,
                        cx,
                    ))
                    .child(quiet(
                        "Applies in the Library and to covers published to Steam.",
                        cx,
                    )),
            )
            .child(self.artwork_preferences(disabled, cx))
            .child(setting_group("API keys", cx).child(self.artwork_key_field(key_disabled, cx)))
    }

    pub(super) fn render_advanced_settings(
        &self,
        disabled: bool,
        storage_disabled: bool,
        cx: &Context<Self>,
    ) -> Div {
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(self.backup_settings(cx))
            .child(
                setting_group("Artwork downloads", cx)
                    .child(setting_switch(
                        "offline-artwork",
                        "Offline artwork mode",
                        self.settings_draft.offline_artwork,
                        disabled,
                        |view, value| view.settings_draft.offline_artwork = value,
                        cx,
                    ))
                    .child(quiet(
                        "Use saved artwork without contacting SteamGridDB.",
                        cx,
                    )),
            )
            .child(self.artwork_cache_settings(storage_disabled, cx))
            .child(self.artwork_advanced_settings(disabled, cx))
    }

    pub(crate) fn reset_artwork_cache_confirmation(&mut self) {
        self.artwork_settings.clear = CacheClear::Closed;
    }

    pub(crate) fn cancel_artwork_cache_confirmation(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.is_busy() || matches!(self.artwork_settings.clear, CacheClear::Closed) {
            return false;
        }
        self.reset_artwork_cache_confirmation();
        self.restore_artwork_cache_focus(window, cx);
        cx.notify();
        true
    }

    fn restore_artwork_cache_focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings_scroll
            .set_offset(self.artwork_settings.clear_return_scroll);
        window.focus(&self.artwork_settings.clear_opener, cx);
    }

    fn focus_artwork_cache_review(&self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = self.artwork_settings.clear_cancel.clone();
        let anchor = self.artwork_settings.clear_anchor.clone();
        window.focus(&focus, cx);
        // The inline panel is mounted on the first draw. Scroll on the following frame.
        window.on_next_frame(move |window, cx| {
            if focus.is_focused(window) {
                anchor.scroll_to(window, cx);
                window.on_next_frame(|window, _| window.refresh());
            }
        });
    }

    pub(crate) fn artwork_cache_settings(&self, disabled: bool, cx: &Context<Self>) -> Div {
        let online = !self.settings.offline_artwork && matches!(self.key_present, Ok(true));
        let unsaved = self.artwork_refresh_has_unsaved_changes(cx);
        let cache_ready = self.artwork_cache_can_clear();
        let refresh_running = self
            .library_art
            .refresh_activity()
            .is_some_and(|activity| activity.running);
        let mut section = setting_group("Artwork cache", cx)
            .child(setting_row(
                "Use current preferences",
                Button::new("refresh-downloaded-artwork")
                    .label("Refresh downloaded artwork…")
                    .disabled(disabled || !online || unsaved || refresh_running)
                    .on_click(cx.listener(|this, _, window, cx| {
                        if !this.is_busy() && !this.artwork_refresh_has_unsaved_changes(cx) {
                            this.switch_page(Page::Library, window, cx);
                            this.start_downloaded_artwork_refresh(window, cx);
                        }
                    })),
            ))
            .children(unsaved.then(|| quiet("Save changes before refreshing artwork.", cx)))
            .children((!online && !unsaved).then(|| {
                quiet(
                    if self.settings.offline_artwork {
                        "Turn off Offline artwork mode to refresh downloads."
                    } else {
                        "Add a SteamGridDB API key in Artwork to refresh downloads."
                    },
                    cx,
                )
            }))
            .child(setting_divider(cx))
            .child(setting_row(
                "Free local storage",
                Button::new("open-artwork-cache-clear")
                    .label("Clear artwork cache…")
                    .track_focus(&self.artwork_settings.clear_opener)
                    .disabled(disabled || !cache_ready)
                    .on_click(cx.listener(|this, _, window, cx| {
                        if matches!(this.artwork_settings.clear, CacheClear::Closed) {
                            this.artwork_settings.clear_return_scroll =
                                this.settings_scroll.offset();
                        }
                        this.error = None;
                        this.status = None;
                        this.artwork_settings.clear = CacheClear::Selecting;
                        this.focus_artwork_cache_review(window, cx);
                        cx.notify();
                    })),
            ))
            .children(
                (!cache_ready && !disabled && !refresh_running)
                    .then(|| quiet("Wait for the current artwork request to finish.", cx)),
            )
            .children((refresh_running && !disabled).then(|| {
                setting_row(
                    "Artwork refresh in progress",
                    Button::new("stop-artwork-refresh-in-settings")
                        .label("Stop refresh")
                        .on_click(cx.listener(|this, _, _, cx| this.stop_cached_art_refresh(cx))),
                )
            }));

        match &self.artwork_settings.clear {
            CacheClear::Closed => {}
            CacheClear::Selecting => {
                section = section.child(
                    self.cache_clear_panel(cx)
                        .child(quiet("Choose which games to clear. Manual artwork and files published to Steam are kept.", cx))
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap_2()
                                .child(self.cache_clear_cancel(disabled, cx))
                                .children([
                                    ArtworkCacheScope::All,
                                    ArtworkCacheScope::NotAddedToSteam,
                                ].map(|scope| {
                                    Button::new(cache_scope_label(scope))
                                        .label(cache_scope_label(scope))
                                        .disabled(disabled || !cache_ready)
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.review_artwork_cache_clear(scope, window, cx);
                                        }))
                                })),
                        ),
                );
            }
            CacheClear::Reviewed(plan) => {
                let has_targets = plan.files > 0;
                section = section.child(
                    self.cache_clear_panel(cx)
                        .child(div().font_semibold().child(cache_scope_label(plan.scope)))
                        .child(live_status(
                            "artwork-cache-review-summary",
                            if has_targets {
                                format!(
                                    "{} {} · About {}",
                                    plan.files,
                                    if plan.files == 1 { "file" } else { "files" },
                                    cache_size(plan.bytes),
                                )
                            } else {
                                "There is no downloaded artwork to clear in this scope.".into()
                            },
                            cx,
                        ))
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap_2()
                                .child(self.cache_clear_cancel(disabled, cx))
                                .child(
                                    Button::new("change-artwork-cache-scope")
                                        .label("Change scope")
                                        .disabled(disabled)
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.artwork_settings.clear = CacheClear::Selecting;
                                            this.focus_artwork_cache_review(window, cx);
                                            cx.notify();
                                        })),
                                )
                                .children(has_targets.then(|| {
                                    Button::new("confirm-artwork-cache-clear")
                                        .label("Clear downloaded artwork")
                                        .danger()
                                        .disabled(disabled || !cache_ready)
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.confirm_artwork_cache_clear(window, cx);
                                        }))
                                })),
                        ),
                );
            }
        }
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                setting_group("Artwork in Steam", cx).child(setting_row(
                    "Use current preferences for games already added to Steam",
                    Button::new("apply-steam-artwork-preferences")
                        .label("Apply preferences")
                        .disabled(
                            disabled
                                || unsaved
                                || refresh_running
                                || !self.can_apply_artwork_preferences(),
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            if !this.is_busy() && !this.artwork_refresh_has_unsaved_changes(cx) {
                                this.switch_page(Page::Library, window, cx);
                                this.apply_artwork_preferences(window, cx);
                            }
                        })),
                )),
            )
            .child(section)
    }

    fn cache_clear_panel(&self, cx: &Context<Self>) -> Stateful<Div> {
        div()
            .id("artwork-cache-review")
            .anchor_scroll(Some(self.artwork_settings.clear_anchor.clone()))
            .flex()
            .flex_col()
            .gap_2()
            .pt_2()
            .border_t_1()
            .border_color(crate::desktop::shell::Palette::read(cx).line)
    }

    fn cache_clear_cancel(&self, disabled: bool, cx: &Context<Self>) -> Button {
        Button::new("cancel-artwork-cache-clear")
            .label("Cancel")
            .accessibility_label("Cancel clearing artwork cache")
            .track_focus(&self.artwork_settings.clear_cancel)
            .ghost()
            .disabled(disabled)
            .on_click(cx.listener(|this, _, window, cx| {
                this.cancel_artwork_cache_confirmation(window, cx);
            }))
    }

    fn review_artwork_cache_clear(
        &mut self,
        scope: ArtworkCacheScope,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(workspace) = self.workspace() else {
            return;
        };
        if !self.artwork_cache_can_clear() {
            return;
        }
        let settings = self.settings.clone();
        self.job(
            "Checking downloaded artwork…",
            move || workspace.plan_artwork_cache_clear(&settings, scope),
            |this, result, window, cx| {
                if let Some(plan) = this.accept(result) {
                    this.artwork_settings.clear = CacheClear::Reviewed(plan);
                }
                this.focus_artwork_cache_review(window, cx);
            },
            window,
            cx,
        );
    }

    fn confirm_artwork_cache_clear(&mut self, window: &Window, cx: &mut Context<Self>) {
        let CacheClear::Reviewed(plan) = &self.artwork_settings.clear else {
            return;
        };
        let Some(workspace) = self.workspace() else {
            return;
        };
        if plan.files == 0 || !self.artwork_cache_can_clear() || self.is_busy() {
            return;
        }
        let plan = plan.clone();
        let settings = self.settings.clone();
        self.reset_artwork_cache_confirmation();
        self.job(
            "Clearing downloaded artwork…",
            move || workspace.clear_artwork_cache(&settings, &plan),
            |this, result, window, cx| {
                this.restore_artwork_cache_focus(window, cx);
                this.reset_library_art();
                this.reload_details_artwork(window, cx);
                if let Some(cleared) = this.accept(result) {
                    let summary = format!(
                        "Freed {} across {} {}.",
                        cache_size(cleared.bytes),
                        cleared.files,
                        if cleared.files == 1 { "file" } else { "files" },
                    );
                    if cleared.failed == 0 {
                        this.status = Some(summary);
                    } else {
                        this.error = Some(format!(
                            "{summary} Couldn’t clear {} files. Review the cache to try again.",
                            cleared.failed,
                        ));
                    }
                }
            },
            window,
            cx,
        );
    }

    fn artwork_cache_can_clear(&self) -> bool {
        self.library_art.can_clear_cache() && !self.details_artwork_busy()
    }

    pub(crate) fn artwork_advanced_settings(&self, disabled: bool, cx: &Context<Self>) -> Div {
        let open = self.artwork_settings.advanced;
        let heading = if open {
            "Hide advanced artwork settings"
        } else {
            "Show advanced artwork settings"
        };
        let mut section = div().flex().flex_col().gap_2().child(
            Button::new("artwork-advanced-settings")
                .label("Download tuning")
                .icon(if open {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                })
                .accessibility_label(heading)
                .ghost()
                .on_click(cx.listener(|this, _, _, cx| {
                    this.artwork_settings.advanced = !this.artwork_settings.advanced;
                    cx.notify();
                })),
        );
        if open {
            section = section.child(
                setting_group("SteamGridDB requests", cx)
                    .child(self.artwork_limit(ArtworkLimit::Batch, disabled, cx))
                    .child(setting_divider(cx))
                    .child(self.artwork_limit(ArtworkLimit::Downloads, disabled, cx))
                    .child(
                        div().flex().justify_end().child(
                            Button::new("restore-artwork-tuning")
                                .label("Restore defaults")
                                .ghost()
                                .disabled(disabled)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    let defaults = crate::settings::Settings::default();
                                    let draft = &mut this.settings_draft;
                                    draft.artwork_batch_size = defaults.artwork_batch_size;
                                    draft.artwork_download_concurrency =
                                        defaults.artwork_download_concurrency;
                                    cx.notify();
                                })),
                        ),
                    ),
            );
        }
        section
    }

    fn artwork_limit(
        &self,
        limit: ArtworkLimit,
        disabled: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let saved = limit.saved(self);
        let label = limit.label();
        let view = cx.entity().downgrade();
        div()
            .flex()
            .flex_col()
            .child(setting_row(
                label,
                Button::new(limit.id())
                    .label(saved.to_string())
                    .accessibility_label(format!("{label}, saved value {saved}"))
                    .small()
                    .w(px(64.))
                    .icon(IconName::ChevronDown)
                    .disabled(disabled)
                    .dropdown_menu(move |menu, _, _| {
                        (1..=limit.maximum()).fold(menu, |menu, value| {
                            let view = view.clone();
                            menu.item(
                                PopupMenuItem::new(value.to_string())
                                    .checked(value == saved)
                                    .on_click(move |_, _, cx| {
                                        let _ = view.update(cx, |this, cx| {
                                            if !this.is_busy() {
                                                limit.save(this, value);
                                                cx.notify();
                                            }
                                        });
                                    }),
                            )
                        })
                    }),
            ))
            .children(
                limit
                    .environment(self)
                    .map(|value| quiet(format!("Using {value} from the environment."), cx)),
            )
    }
}

fn cache_scope_label(scope: ArtworkCacheScope) -> &'static str {
    match scope {
        ArtworkCacheScope::All => "All games",
        ArtworkCacheScope::NotAddedToSteam => "Games not added to Steam",
    }
}

fn cache_size(bytes: u64) -> String {
    const KIB: u64 = 1024;
    const MIB: u64 = KIB * KIB;
    const GIB: u64 = MIB * KIB;
    match bytes {
        0..KIB => format!("{bytes} B"),
        KIB..MIB => format!("{:.1} KiB", bytes as f64 / KIB as f64),
        MIB..GIB => format!("{:.1} MiB", bytes as f64 / MIB as f64),
        _ => format!("{:.1} GiB", bytes as f64 / GIB as f64),
    }
}
