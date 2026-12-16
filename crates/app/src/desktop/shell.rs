#[cfg(windows)]
use std::path::PathBuf;
use std::sync::Arc;

use gpui_kit::assets::IconName;
use gpui_kit::base::input::{InputEvent, InputState};
use gpui_kit::base::{
    ReduceMotionPreference, Scrollbar, ScrollbarMode, StyledExt, set_reduce_motion_preference,
};
use gpui_kit::component::{
    ActiveTheme, Disableable, Sizable, Theme, ThemeMode, WindowExt,
    button::{Button, ButtonVariants},
    select::{SearchableVec, Select, SelectEvent, SelectItem, SelectState},
};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    Animation, AnimationExt, App, AppContext, Context, Div, Entity, FocusHandle,
    InteractiveElement, IntoElement, KeyBinding, ParentElement, Render, Role, ScrollHandle,
    SharedString, Stateful, StatefulInteractiveElement, Styled, UniformListScrollHandle, Window,
    actions, div, point, px,
};
use sync2steam_core::Product;
use sync2steam_steam::ManagedShortcut;

use crate::{
    settings::{Appearance, Settings},
    workspace::Workspace,
};

pub(crate) use crate::desktop::appearance::Palette;
use crate::{
    artwork::ui::Artwork,
    backups::review::Review,
    desktop::{appearance::apply_palette, material},
    library::{
        model::LibraryState,
        session::LibrarySnapshot,
        toolbar::{TOOLBAR_CONTROL_HEIGHT, Toolbar},
    },
    settings::dialog::Category,
};

actions!(sync2steam, [FocusLibrarySearch, CloseGameDetails]);

#[cfg(windows)]
const UI_FONT: &str = "Segoe UI";
#[cfg(target_arch = "wasm32")]
const UI_FONT: &str = "IBM Plex Sans";

pub(crate) const INLINE_DETAILS_MIN_WIDTH: f32 = 930.;
pub(crate) const DETAILS_WIDTH: f32 = 414.;

#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) enum Page {
    Library,
    BackupReview,
    Settings,
}

#[derive(Clone)]
pub(crate) struct ProfileItem {
    pub id: u32,
    pub label: SharedString,
}

impl SelectItem for ProfileItem {
    type Value = u32;

    fn title(&self) -> SharedString {
        self.label.clone()
    }

    fn value(&self) -> &u32 {
        &self.id
    }
}

pub(crate) struct Desktop {
    mica: bool,
    pub(crate) high_contrast: bool,
    pub(crate) badge_settings: crate::library::store_badges::BadgeSettings,
    pub page: Page,
    pub category: Category,
    pub settings_draft: Settings,
    pub grid: bool,
    pub game_focus: std::collections::BTreeMap<
        sync2steam_core::StoreProductId,
        crate::library::view::GameFocus,
    >,
    pub library_results_focus: FocusHandle,
    pub library_tab_game: Option<sync2steam_core::StoreProductId>,
    pub apply_focus: FocusHandle,
    settings_focus: FocusHandle,
    pub pending_game_focus: Option<sync2steam_core::StoreProductId>,
    pub details_focus: FocusHandle,
    pub details_generation: usize,
    pub preferences_slot: sync2steam_steam::ArtworkSlot,
    pub artwork_settings: crate::settings::artwork_panel::ArtworkSettings,
    #[cfg(windows)]
    pub artwork_publication: crate::artwork::publication_ui::ArtworkPublication,
    pub feedback: crate::desktop::notices::LibraryFeedback,
    pub library_notice_height: gpui_kit::Pixels,
    pub footer: crate::desktop::footer_status::LibraryFooter,
    pub artwork_refresh_focus: FocusHandle,
    pub library_refresh_failed: bool,
    pub library_art: crate::artwork::ui::LibraryArtwork,
    pub workspace: Option<Workspace>,
    pub settings: Settings,
    #[cfg(windows)]
    pub dispatcher: Option<PathBuf>,
    pub snapshot: Option<Arc<LibrarySnapshot>>,
    pub profiles: Vec<ProfileItem>,
    pub profiles_error: Option<String>,
    pub profile_picker: Entity<SelectState<SearchableVec<ProfileItem>>>,
    pub managed: Vec<ManagedShortcut>,
    pub target_error: Option<String>,
    pub writes_available: bool,
    pub pending_recovery: bool,
    pub key_present: Result<bool, String>,
    pub library: LibraryState,
    pub copy_editor: crate::library::copies_ui::CopyEditor,
    pub toolbar: Toolbar,
    #[cfg(target_arch = "wasm32")]
    pub fixture_stores: u8,
    pub search: Entity<InputState>,
    pub steam_path: Entity<InputState>,
    pub epic_path: Entity<InputState>,
    pub key_input: Entity<InputState>,
    pub revealing_saved_artwork_key: bool,
    pub library_scroll: UniformListScrollHandle,
    pub grid_scroll: UniformListScrollHandle,
    pub settings_scroll: ScrollHandle,
    pub artwork_scroll: ScrollHandle,
    pub review_scroll: ScrollHandle,
    pub confirmation_scroll: ScrollHandle,
    pub artwork: Artwork,
    pub review: Review,
    pub review_back_focus: FocusHandle,
    pub collections: crate::settings::collections_panel::CollectionSettings,
    pub backups: crate::backups::view::Backups,
    pub background_updates: crate::background_updates::settings_panel::BackgroundUpdates,
    pub steam_running: Option<bool>,
    pub shortcut_apply_active: bool,
    #[cfg(windows)]
    pub shortcut_prompt: Option<crate::steam_sync::apply_ui::ShortcutPrompt>,
    #[cfg(windows)]
    pub shortcut_artwork_progress: Option<crate::steam_sync::apply_ui::ShortcutArtworkProgress>,
    pub busy: Option<&'static str>,
    pub status: Option<String>,
    pub error: Option<String>,
}

impl Desktop {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Theme::sync_system_appearance(Some(window), cx);
        let material = material::refresh(window, cx.theme().mode.is_dark(), false);
        apply_palette(cx, UI_FONT, material.accent, material.contrast);
        cx.observe_window_appearance(window, |this, window, cx| {
            this.apply_appearance(window, cx);
            cx.notify();
        })
        .detach();
        #[cfg(windows)]
        cx.observe_window_activation(window, |this, window, cx| {
            this.refresh_material(window, cx);
            if window.is_window_active()
                && !this.settings.ask_before_steam_restart
                && !this.is_busy()
                && this.shortcut_prompt.is_none()
            {
                let probe = cx
                    .background_spawn(async { crate::steam_sync::apply_ui::steam_running().ok() });
                cx.spawn_in(window, async move |view, cx| {
                    let running = probe.await;
                    let _ = view.update_in(cx, |this, _, cx| {
                        if !this.is_busy() && this.shortcut_prompt.is_none() {
                            this.steam_running = running;
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
            cx.notify();
        })
        .detach();
        let library_search = Some("Library && !Input && !PopoverContent && !PopupMenu");
        cx.bind_keys([
            KeyBinding::new("ctrl-f", FocusLibrarySearch, library_search),
            KeyBinding::new("ctrl-k", FocusLibrarySearch, library_search),
            KeyBinding::new("/", FocusLibrarySearch, library_search),
            KeyBinding::new("escape", CloseGameDetails, Some("Library")),
        ]);
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search games…"));
        cx.subscribe_in(&search, window, |this, search, event, _, cx| {
            if matches!(event, InputEvent::Change) {
                this.library.query = search.read(cx).value().to_string();
                this.library.selected_only = false;
                this.update_library_projection(cx);
            }
        })
        .detach();
        let profile_picker =
            cx.new(|cx| SelectState::new(SearchableVec::new(Vec::new()), None, window, cx));
        cx.subscribe_in(&profile_picker, window, |this, _, event, window, cx| {
            if let SelectEvent::Confirm(Some(id)) = event {
                this.select_profile(*id, window, cx);
            }
        })
        .detach();
        let settings_scroll = ScrollHandle::new();
        let view = Self {
            mica: material.mica,
            high_contrast: material.contrast.is_some(),
            badge_settings: crate::library::store_badges::BadgeSettings::new(window, cx),
            page: Page::Library,
            category: Category::Appearance,
            settings_draft: Settings::default(),
            grid: true,
            game_focus: Default::default(),
            library_results_focus: cx.focus_handle(),
            library_tab_game: None,
            apply_focus: cx.focus_handle(),
            settings_focus: cx.focus_handle(),
            pending_game_focus: None,
            details_focus: cx.focus_handle(),
            details_generation: 0,
            preferences_slot: sync2steam_steam::ArtworkSlot::Portrait,
            artwork_settings: crate::settings::artwork_panel::ArtworkSettings::new(
                settings_scroll.clone(),
                cx,
            ),
            #[cfg(windows)]
            artwork_publication: Default::default(),
            feedback: Default::default(),
            library_notice_height: px(0.),
            footer: Default::default(),
            artwork_refresh_focus: cx.focus_handle(),
            library_refresh_failed: false,
            library_art: crate::artwork::ui::LibraryArtwork::default(),
            workspace: None,
            settings: Settings::default(),
            #[cfg(windows)]
            dispatcher: None,
            snapshot: None,
            profiles: Vec::new(),
            profiles_error: None,
            profile_picker,
            managed: Vec::new(),
            copy_editor: crate::library::copies_ui::CopyEditor::new(window, cx),
            target_error: None,
            writes_available: false,
            pending_recovery: false,
            key_present: Ok(false),
            library: LibraryState::default(),
            toolbar: Toolbar::new(cx),
            #[cfg(target_arch = "wasm32")]
            fixture_stores: 1,
            search,
            steam_path: cx
                .new(|cx| InputState::new(window, cx).placeholder("Steam installation folder")),
            epic_path: cx
                .new(|cx| InputState::new(window, cx).placeholder("Epic manifests folder")),
            key_input: cx.new(|cx| {
                InputState::new(window, cx)
                    .masked(true)
                    .placeholder("Paste a new API key")
            }),
            revealing_saved_artwork_key: false,
            library_scroll: UniformListScrollHandle::new(),
            grid_scroll: UniformListScrollHandle::new(),
            settings_scroll,
            artwork_scroll: ScrollHandle::new(),
            review_scroll: ScrollHandle::new(),
            confirmation_scroll: ScrollHandle::new(),
            artwork: Artwork::new(window, cx),
            review: Review::default(),
            review_back_focus: cx.focus_handle(),
            collections: crate::settings::collections_panel::CollectionSettings::new(window, cx),
            backups: crate::backups::view::Backups::default(),
            background_updates:
                crate::background_updates::settings_panel::BackgroundUpdates::default(),
            steam_running: None,
            shortcut_apply_active: false,
            #[cfg(windows)]
            shortcut_prompt: None,
            #[cfg(windows)]
            shortcut_artwork_progress: None,
            busy: None,
            status: None,
            error: None,
        };
        cx.on_focus_in(
            &view.library_results_focus,
            window,
            Desktop::reveal_focused_result,
        )
        .detach();
        #[cfg(windows)]
        let view = {
            let mut view = view;
            view.initialize(window, cx);
            view
        };
        view
    }

    pub fn current_product(&self) -> Option<&Product> {
        let id = self.library.focused.as_ref()?;
        self.snapshot
            .as_ref()?
            .products
            .iter()
            .find(|product| product.id == *id)
    }

    pub fn workspace(&self) -> Option<Workspace> {
        self.workspace.clone()
    }

    pub fn target_label(&self) -> String {
        let Some(id) = self.settings.steam_profile else {
            return "Choose a Steam profile".into();
        };
        self.profiles
            .iter()
            .find(|profile| profile.id == id)
            .map_or_else(
                || format!("Steam account {id} unavailable"),
                |profile| profile.label.to_string(),
            )
    }

    pub fn valid_account(&self) -> Option<u32> {
        self.settings
            .steam_profile
            .filter(|id| self.profiles.iter().any(|profile| profile.id == *id))
    }

    pub fn invalidate_preview(&mut self) {
        self.review.confirmation = None;
        self.review.restore = None;
        self.review.recovery = None;
    }

    pub fn is_busy(&self) -> bool {
        self.busy.is_some()
    }

    pub fn accept<T>(&mut self, result: Result<T, String>) -> Option<T> {
        match result {
            Ok(value) => Some(value),
            Err(error) => {
                self.error = Some(error);
                None
            }
        }
    }

    pub fn job<T: Send + 'static>(
        &mut self,
        label: &'static str,
        work: impl FnOnce() -> Result<T, String> + Send + 'static,
        done: impl FnOnce(&mut Self, Result<T, String>, &mut Window, &mut Context<Self>) + 'static,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_busy() {
            return;
        }
        self.busy = Some(label);
        self.error = None;
        self.status = None;
        let task = cx.background_spawn(async move { work() });
        cx.spawn_in(window, async move |view, cx| {
            let result = task.await;
            let _ = view.update_in(cx, |view, window, cx| {
                view.busy = None;
                done(view, result, window, cx);
                view.pump_library_art(window, cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub fn apply_appearance(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        set_reduce_motion_preference(
            if self.settings.reduce_motion {
                ReduceMotionPreference::Reduce
            } else {
                ReduceMotionPreference::System
            },
            cx,
        );
        match self.settings.appearance {
            Appearance::System => Theme::sync_system_appearance(Some(window), cx),
            Appearance::Light => Theme::change(ThemeMode::Light, Some(window), cx),
            Appearance::Dark => Theme::change(ThemeMode::Dark, Some(window), cx),
        }
        self.refresh_material(window, cx);
    }

    fn refresh_material(&mut self, window: &Window, cx: &mut Context<Self>) {
        let material = material::refresh(window, cx.theme().mode.is_dark(), self.mica);
        self.mica = material.mica;
        self.high_contrast = material.contrast.is_some();
        apply_palette(cx, UI_FONT, material.accent, material.contrast);
    }

    pub(crate) fn chrome_fill(&self, colors: &Palette) -> gpui_kit::Hsla {
        if self.mica {
            colors
                .surface
                .opacity(crate::desktop::appearance::CHROME_OPACITY)
        } else {
            colors.surface
        }
    }

    pub(crate) fn chrome_button(&self, button: Button) -> Button {
        if self.mica { button } else { button.ghost() }
    }

    pub fn switch_page(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_busy() || self.page == page {
            return;
        }
        if self.page != Page::Library {
            window.close_dialog(cx);
        }
        self.page = page;
        self.review.confirmation = None;
        self.error = None;
        self.status = None;
        self.reset_artwork_key_input(window, cx);
        if page == Page::Settings {
            self.artwork_settings.reset();
            self.copy_editor.settings_draft = self.library.copies.clone();
            self.settings_scroll.set_offset(point(px(0.), px(0.)));
            self.settings_draft = self.settings.clone();
            self.reset_settings_inputs(window, cx);
        } else if page == Page::BackupReview {
            self.review_scroll.set_offset(point(px(0.), px(0.)));
        }
        if page != Page::Library {
            let view = cx.entity();
            let reduced = cx.reduce_motion();
            window.open_dialog(cx, move |dialog, window, cx| {
                use gpui_kit::component::dialog::DialogEntrance;
                let height = (window.viewport_size().height - px(112.))
                    .min(px(520.))
                    .max(px(265.));
                let (title, content) =
                    view.update(cx, |this, cx| {
                        let title = if page == Page::Settings {
                            "Settings"
                        } else {
                            this.review_title()
                        };
                        let content = if page == Page::Settings {
                            this.render_settings(cx).into_any_element()
                        } else {
                            this.render_review(cx).into_any_element()
                        };
                        let settings_notice = page == Page::Settings;
                        let content =
                            div()
                                .h(height)
                                .flex()
                                .flex_col()
                                .gap_3()
                                .px_1()
                                .pb_1()
                                .children(
                                    this.error
                                        .as_ref()
                                        .filter(|_| settings_notice)
                                        .map(|error| notice(error.clone(), true, cx)),
                                )
                                .children(this.status.as_ref().filter(|_| settings_notice).map(
                                    |status| live_status("settings-result", status.clone(), cx),
                                ))
                                .child(content);
                        (title, content)
                    });
                let cancel = view.downgrade();
                let close = cancel.clone();
                dialog
                    .title(title)
                    .width((window.viewport_size().width - px(48.)).min(px(760.)))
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
                        // This dialog has explicit action buttons. Let Enter reach
                        // the focused control instead of confirming the whole dialog.
                        cx.propagate();
                        false
                    })
                    .on_cancel(move |_, window, cx| {
                        cancel.upgrade().is_none_or(|view| {
                            view.update(cx, |this, cx| {
                                let intercepted = match page {
                                    Page::BackupReview => this.intercept_review_cancel(window, cx),
                                    Page::Settings => {
                                        this.cancel_artwork_cache_confirmation(window, cx)
                                    }
                                    Page::Library => false,
                                };
                                !intercepted && !this.is_busy()
                            })
                        })
                    })
                    .on_close(move |_, window, cx| {
                        let _ = close.update(cx, |this, cx| {
                            this.page = Page::Library;
                            this.reset_artwork_key_input(window, cx);
                            cx.notify();
                        });
                    })
                    .child(content)
            });
        }
        cx.notify();
    }

    pub fn profile_select(&self) -> impl IntoElement {
        Select::new(&self.profile_picker)
            .placeholder("Choose a Steam profile")
            .accessibility_label("Steam profile")
            .disabled(self.is_busy() || self.profiles.is_empty())
            .w(px(248.))
    }

    pub fn panel(id: &'static str) -> Stateful<Div> {
        div()
            .id(id)
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_4()
            .p_1()
    }

    pub fn scroll_panel(
        panel: Stateful<Div>,
        scroll: &ScrollHandle,
        label: &'static str,
        overlay_scrollbar: bool,
        cx: &App,
    ) -> Div {
        let keyboard_scroll = scroll.clone();
        let ring = cx.theme().ring;
        div()
            .relative()
            .flex()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .child(
                div().flex().flex_col().flex_1().min_w_0().child(
                    panel
                        .role(Role::Group)
                        .aria_label(label)
                        .focusable()
                        .tab_stop(true)
                        .border_1()
                        .border_color(gpui_kit::transparent_black())
                        .focus_visible(move |style| style.border_color(ring))
                        .on_key_down(move |event, window, cx| {
                            let position = keyboard_scroll.offset();
                            let height = keyboard_scroll.bounds().size.height;
                            let end = -keyboard_scroll.max_offset().y;
                            let offset = match event.keystroke.key.as_str() {
                                "pageup" => position.y + height,
                                "pagedown" => position.y - height,
                                _ => return,
                            };
                            let offset = offset.clamp(end, px(0.));
                            if offset != position.y {
                                keyboard_scroll.set_offset(point(position.x, offset));
                                cx.stop_propagation();
                                window.refresh();
                            }
                        })
                        .track_scroll(scroll),
                ),
            )
            .child(
                div()
                    .relative()
                    .w(px(12.))
                    .flex_shrink_0()
                    .when(overlay_scrollbar, |rail| {
                        rail.absolute().top_0().bottom_0().right_0()
                    })
                    .child(
                        Scrollbar::vertical(scroll)
                            .viewport_from_layout()
                            .mode(ScrollbarMode::Always),
                    ),
            )
    }
}

impl Render for Desktop {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Palette::read(cx);
        let narrow = window.viewport_size().width < px(INLINE_DETAILS_MIN_WIDTH);
        let showing_details = self.current_product().is_some();
        if showing_details && narrow {
            self.footer.hide();
        }
        let width = if showing_details && !narrow {
            px(DETAILS_WIDTH)
        } else {
            px(0.)
        };
        let library_width = window.viewport_size().width - width;
        let body = div()
            .relative()
            .flex_1()
            .min_h_0()
            .flex()
            .children(
                (!showing_details || !narrow)
                    .then(|| self.render_library(library_width, window, cx)),
            )
            .children(showing_details.then(|| {
                let content = self.render_artwork(
                    if narrow { library_width } else { width },
                    narrow,
                    window,
                    cx,
                );
                let content = if cx.reduce_motion() {
                    content.into_any_element()
                } else {
                    content
                        .with_animation(
                            ("game-details", self.details_generation),
                            Animation::new(std::time::Duration::from_millis(150)),
                            |content, progress| content.opacity(0.75 + 0.25 * progress),
                        )
                        .into_any_element()
                };
                let sheet = div()
                    .flex()
                    .flex_col()
                    .h_full()
                    .min_h_0()
                    .flex_shrink_0()
                    .bg(colors.surface)
                    .border_l_1()
                    .border_color(colors.line)
                    .child(content);
                if narrow {
                    sheet.flex_1()
                } else {
                    sheet.w(px(DETAILS_WIDTH))
                }
            }));
        div()
            .id("library-shell")
            .key_context("Library")
            .size_full()
            .flex()
            .flex_col()
            .text_color(colors.text)
            .text_size(px(14.))
            .font_family(UI_FONT)
            .on_action(cx.listener(|this, _: &FocusLibrarySearch, window, cx| {
                if this.page == Page::Library {
                    if window.viewport_size().width < px(INLINE_DETAILS_MIN_WIDTH)
                        && this.current_product().is_some()
                    {
                        if this.is_busy() {
                            return;
                        }
                        this.close_game_details(window, cx);
                        this.pending_game_focus = None;
                    }
                    this.search.update(cx, |input, cx| input.focus(window, cx));
                }
            }))
            .on_action(cx.listener(|this, _: &CloseGameDetails, window, cx| {
                if this.page == Page::Library && this.current_product().is_some() {
                    this.back_from_details(window, cx);
                }
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_4()
                    .h(px(56.))
                    .flex_shrink_0()
                    .border_b_1()
                    .border_color(colors.line)
                    .bg(self.chrome_fill(&colors))
                    .children(
                        (!showing_details || !narrow)
                            .then(|| self.render_library_controls(window, cx)),
                    )
                    .children((showing_details && narrow).then(|| {
                        let label = div().font_semibold().text_size(px(15.)).child("Sync2Steam");
                        let label = if self.mica {
                            label.bg(colors.raised).rounded_md().px_2().py_1()
                        } else {
                            label
                        };
                        div().flex_1().child(div().flex().child(label))
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_shrink_0()
                            .items_center()
                            .gap_1()
                            .border_l_1()
                            .border_color(colors.line)
                            .pl_2()
                            .child(
                                self.chrome_button(Button::new("refresh-library"))
                                    .small()
                                    .size(px(TOOLBAR_CONTROL_HEIGHT))
                                    .icon(IconName::RefreshCw)
                                    .tooltip("Refresh")
                                    .accessibility_label("Refresh")
                                    .disabled(self.is_busy())
                                    .on_click(
                                        cx.listener(|this, _, window, cx| this.refresh(window, cx)),
                                    ),
                            )
                            .child(
                                self.chrome_button(Button::new("settings"))
                                    .small()
                                    .size(px(TOOLBAR_CONTROL_HEIGHT))
                                    .icon(IconName::Settings)
                                    .tooltip("Settings")
                                    .accessibility_label("Settings")
                                    .track_focus(&self.settings_focus)
                                    .disabled(self.is_busy())
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        window.focus(&this.settings_focus, cx);
                                        this.switch_page(Page::Settings, window, cx);
                                        this.load_active_settings_category(window, cx);
                                    })),
                            ),
                    ),
            )
            .child(body)
    }
}

pub(crate) fn section(title: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_3()
        .rounded_md()
        .border_1()
        .border_color(cx.theme().border)
        .p_3()
        .child(div().text_base().font_semibold().child(title.into()))
}

pub(crate) fn quiet(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .text_size(px(13.))
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
}

pub(crate) fn live_status(
    id: &'static str,
    text: impl Into<SharedString>,
    cx: &App,
) -> Stateful<Div> {
    let text = text.into();
    quiet(text.clone(), cx)
        .id(id)
        .role(Role::Status)
        .aria_label(text)
}

pub(crate) fn notice(text: impl Into<SharedString>, error: bool, cx: &App) -> Stateful<Div> {
    let text: SharedString = text.into();
    let theme = cx.theme();
    div()
        .id(text.clone())
        .role(if error { Role::Alert } else { Role::Status })
        .aria_label(text.clone())
        .rounded_md()
        .border_1()
        .bg(theme.muted)
        .border_color(if error { theme.danger } else { theme.border })
        .px_3()
        .py_2()
        .child(text)
}
