#[cfg(windows)]
use std::path::PathBuf;
use std::sync::Arc;

use gpui_kit::base::input::{InputEvent, InputState};
use gpui_kit::base::{
    FocusTrapElement, ReduceMotionPreference, Scrollbar, ScrollbarMode,
    set_reduce_motion_preference,
};
use gpui_kit::component::{
    Theme, ThemeMode,
    select::{SearchableVec, Select, SelectEvent, SelectItem, SelectState},
};
use gpui_kit::{
    App, AppContext, Context, Div, Entity, FocusHandle, Focusable, InteractiveElement, IntoElement,
    KeyDownEvent, ParentElement, Render, Role, ScrollHandle, SharedString, Stateful,
    StatefulInteractiveElement, Styled, UniformListScrollHandle, Window, div, px,
};

use crate::desktop::design::{self, GAP, INSET, RADIUS, Surface, Tokens};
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
    library::{model::LibraryState, session::LibrarySnapshot, toolbar::Toolbar},
    settings::dialog::Category,
};

#[cfg(windows)]
const UI_FONT: &str = "Segoe UI";
#[cfg(target_arch = "wasm32")]
const UI_FONT: &str = "IBM Plex Sans";

#[cfg(any(windows, test))]
pub(crate) const MIN_WINDOW_WIDTH: f32 = 1040.;
pub(crate) const DETAILS_WIDTH: f32 = 364.;

// Details, focus and selection never participate in grid measurement.
fn library_width(viewport: f32) -> f32 {
    (viewport - INSET * 2. - GAP - DETAILS_WIDTH).max(0.)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Region {
    Toolbar,
    Library,
    Details,
    Actions,
}

impl Region {
    fn advance(self, backwards: bool) -> Self {
        use Region::*;
        match (self, backwards) {
            (Toolbar, false) | (Details, true) => Library,
            (Library, false) | (Actions, true) => Details,
            (Toolbar, true) | (Details, false) => Actions,
            (Actions, false) | (Library, true) => Toolbar,
        }
    }
}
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
    pub(crate) game_menu: Option<crate::library::menu::GameMenu>,
    pub(crate) material_active: bool,
    pub(crate) high_contrast: bool,
    pub(crate) badge_settings: crate::library::store_badges::BadgeSettings,
    pub page: Page,
    pub category: Category,
    pub settings_draft: Settings,
    pub grid: bool,
    pub roving: crate::library::view::Roving,
    pub library_results_focus: FocusHandle,
    pub status_focus: FocusHandle,
    pub add_results_focus: FocusHandle,
    pub clear_focus: FocusHandle,
    pub apply_focus: FocusHandle,
    pub settings_focus: FocusHandle,
    pub settings_entry: FocusHandle,
    modal_focus: FocusHandle,
    return_focus: Option<FocusHandle>,
    pub details_focus: FocusHandle,
    pub details_generation: usize,
    pub preferences_slot: sync2steam_steam::ArtworkSlot,
    pub(crate) hidden_badges: std::collections::BTreeSet<String>,
    pub artwork_settings: crate::settings::artwork_panel::ArtworkSettings,
    #[cfg(windows)]
    pub artwork_publication: crate::artwork::publication_ui::ArtworkPublication,
    pub feedback: crate::desktop::notices::LibraryFeedback,
    pub library_notice_height: gpui_kit::Pixels,
    pub footer: crate::desktop::footer_status::LibraryFooter,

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
        design::init(window, cx);
        let material = material::system_colors();
        apply_palette(cx, UI_FONT, material.accent, material.contrast);
        let material_active =
            material::apply_preference(crate::settings::WindowMaterial::default(), window, cx);
        cx.observe_window_appearance(window, |this, window, cx| {
            this.apply_appearance(window, cx);
            cx.notify();
        })
        .detach();
        #[cfg(windows)]
        cx.observe_window_activation(window, |this, window, cx| {
            this.refresh_material(window, cx);
            if !crate::desktop::fixture_enabled()
                && window.is_window_active()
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
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search"));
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
            game_menu: None,
            material_active,
            high_contrast: material.contrast.is_some(),
            badge_settings: crate::library::store_badges::BadgeSettings::new(window, cx),
            page: Page::Library,
            category: Category::Appearance,
            settings_draft: Settings::default(),
            grid: true,
            roving: Default::default(),
            library_results_focus: cx.focus_handle().tab_stop(true),
            status_focus: cx.focus_handle().tab_stop(true),
            add_results_focus: cx.focus_handle().tab_stop(true),
            clear_focus: cx.focus_handle().tab_stop(true),
            apply_focus: cx.focus_handle().tab_stop(true),
            settings_focus: cx.focus_handle().tab_stop(true),
            settings_entry: cx.focus_handle().tab_stop(true),
            modal_focus: cx.focus_handle(),
            return_focus: None,
            details_focus: cx.focus_handle(),
            details_generation: 0,
            preferences_slot: sync2steam_steam::ArtworkSlot::Portrait,
            hidden_badges: Default::default(),
            artwork_settings: crate::settings::artwork_panel::ArtworkSettings::new(
                settings_scroll.clone(),
                cx,
            ),
            #[cfg(windows)]
            artwork_publication: Default::default(),
            feedback: Default::default(),
            library_notice_height: px(0.),
            footer: Default::default(),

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
            review_back_focus: cx.focus_handle().tab_stop(true),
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
        window.focus(&view.search.read(cx).focus_handle(cx), cx);
        #[cfg(windows)]
        let view = {
            let mut view = view;
            #[cfg(all(test, debug_assertions))]
            if crate::desktop::fixture_enabled() {
                view.seed_fixture(window, cx);
                super::fixture::prepare(window, cx);
                return view;
            }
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

    fn refresh_material(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let colors = material::system_colors();
        self.high_contrast = colors.contrast.is_some();
        apply_palette(cx, UI_FONT, colors.accent, colors.contrast);
        self.material_active =
            material::apply_preference(self.settings.window_material, window, cx);
    }

    pub fn switch_page(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        if self.page == Page::Library && page != Page::Library {
            self.return_focus = window.focused(cx);
        }
        if self.page == Page::Settings && page != Page::Settings {
            self.artwork_settings.reset_preview();
            self.reset_artwork_key_input(window, cx);
        }
        self.page = page;
        self.status = None;
        self.error = None;
        match page {
            Page::Settings => {
                self.settings_draft = self.settings.clone();
                self.artwork_settings.reset();
                self.reset_settings_inputs(window, cx);
                self.reset_artwork_key_input(window, cx);
                self.load_active_settings_category(window, cx);
                window.focus(&self.settings_entry, cx);
            }
            Page::BackupReview => window.focus(&self.review_back_focus, cx),
            Page::Library => {
                let handle = self
                    .return_focus
                    .take()
                    .unwrap_or_else(|| self.settings_focus.clone());
                window.focus(&handle, cx);
                self.pump_library_art(window, cx);
            }
        }
        cx.notify();
    }

    pub fn profile_select(&self) -> impl IntoElement {
        Select::new(&self.profile_picker)
            .placeholder("Choose a Steam profile")
            .accessibility_label("Steam profile")
            .disabled(self.is_busy() || self.profiles.is_empty())
    }

    pub fn panel(id: &'static str) -> Stateful<Div> {
        div()
            .id(id)
            .flex()
            .flex_col()
            .min_h_0()
            .w_full()
            .gap(px(GAP))
            .p(px(INSET))
    }

    pub fn scroll_panel(
        panel: Stateful<Div>,
        scroll: &ScrollHandle,
        label: &'static str,
        overlay_scrollbar: bool,
        _cx: &App,
    ) -> Div {
        let gutter = if overlay_scrollbar { GAP } else { INSET + 4. };
        div()
            .relative()
            .flex()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .w_full()
            .child(
                panel
                    .role(Role::Group)
                    .aria_label(label)
                    .h_full()
                    .pr(px(gutter))
                    .overflow_y_scroll()
                    .track_scroll(scroll),
            )
            .child(Scrollbar::vertical(scroll).mode(ScrollbarMode::Scrolling))
    }

    fn escape(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.cancel_title_rename(window, cx) {
            return true;
        }
        match self.page {
            Page::Settings if !self.is_busy() => {
                if !self.cancel_artwork_cache_confirmation(window, cx) {
                    self.leave_settings(window, cx);
                }
            }
            Page::BackupReview => return self.intercept_review_cancel(window, cx),
            Page::Library if self.current_product().is_some() => self.back_from_details(window, cx),
            _ => return false,
        }
        true
    }

    fn key_pressed(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.toolbar.is_open() {
            return;
        }
        let key = event.keystroke.key.as_str();
        let m = event.keystroke.modifiers;
        if m.alt || m.platform {
            return;
        }
        let stack = window.context_stack();
        if stack
            .iter()
            .any(|context| context.contains("PopoverContent") || context.contains("PopupMenu"))
        {
            return;
        }
        let typing = stack.iter().any(|context| context.contains("Input"));
        let handled = if key == "escape" && !m.control && !m.shift {
            self.escape(window, cx)
        } else if self.page != Page::Library {
            false
        } else if key == "f6" && !m.control {
            let region = if self.library_results_focus.contains_focused(window, cx) {
                Region::Library
            } else if self.details_focus.contains_focused(window, cx) {
                Region::Details
            } else if [
                &self.apply_focus,
                &self.status_focus,
                &self.add_results_focus,
                &self.clear_focus,
            ]
            .iter()
            .any(|h| h.contains_focused(window, cx))
            {
                Region::Actions
            } else {
                Region::Toolbar
            };
            let target = match region.advance(m.shift) {
                Region::Toolbar => self.search.read(cx).focus_handle(cx),
                Region::Library => self.library_results_focus.clone(),
                Region::Details => self.details_entry_focus(),
                Region::Actions => self.status_focus.clone(),
            };
            window.focus(&target, cx);
            true
        } else if !typing
            && !m.shift
            && ((m.control && matches!(key, "f" | "k")) || (!m.control && key == "/"))
        {
            let focus = self.search.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
            true
        } else {
            false
        };
        if handled {
            cx.stop_propagation();
            cx.notify();
        }
    }

    fn modal(&self, window: &Window, cx: &Context<Self>) -> impl IntoElement {
        let settings = self.page == Page::Settings;
        let size = window.viewport_size();
        let label = if settings {
            "Settings"
        } else {
            self.review_title()
        };
        let contents = if settings {
            self.render_settings(cx).into_any_element()
        } else {
            self.render_review(cx).into_any_element()
        };
        let mut card = design::island(
            div().flex().flex_col().gap(px(GAP)).p(px(20.)),
            Surface::Dialog,
            self.material_active,
            cx,
        )
        .w((size.width - px(48.)).min(px(880.)))
        .h((size.height - px(48.)).min(px(704.)))
        .child(div().text_size(px(21.)).child(label));
        if settings && let Some(message) = self.error.as_ref().or(self.status.as_ref()) {
            card = card.child(notice(message.clone(), self.error.is_some(), cx));
        }
        div()
            .absolute()
            .inset_0()
            .flex()
            .justify_center()
            .items_center()
            .bg(Tokens::read(cx).scrim)
            .occlude()
            .child(
                card.child(contents)
                    .id("modal-card")
                    .role(Role::Dialog)
                    .aria_label(label)
                    .focus_trap("settings-or-review", &self.modal_focus),
            )
    }
}

impl Render for Desktop {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _design_frame = design::begin_frame(window, self.high_contrast, cx);
        #[cfg(all(windows, test, debug_assertions))]
        if crate::desktop::fixture_enabled() && std::env::var_os("SYNC2STEAM_FIXTURE_DPI").is_some()
        {
            eprintln!(
                "fixture layout scale={} viewport={:?}",
                window.scale_factor(),
                window.viewport_size()
            );
        }
        let available = library_width(window.viewport_size().width.into());
        self.update_footer_status(cx);

        let colors = Palette::read(cx);
        let background = if self.material_active {
            colors
                .background
                .opacity(crate::desktop::appearance::CHROME_OPACITY)
        } else {
            colors.background
        };
        let mut root = div()
            .id("desktop")
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .min_h_0()
            .gap(px(GAP))
            .p(px(INSET))
            .bg(background)
            .text_color(colors.text)
            .text_size(px(14.))
            .key_context("Library")
            .on_key_down(cx.listener(Self::key_pressed));
        let controls = self.render_library_controls(window, cx).into_any_element();
        let results = self
            .render_library(px(available), window, cx)
            .into_any_element();
        let library = design::island(
            div()
                .relative()
                .flex()
                .flex_col()
                .min_h_0()
                .min_w_0()
                .h_full()
                .w(px(available))
                .flex_none()
                .overflow_hidden(),
            Surface::Panel,
            self.material_active,
            cx,
        )
        .child(controls)
        .child(results);
        let content = div()
            .flex()
            .flex_row()
            .flex_1()
            .min_h_0()
            .gap(px(GAP))
            .child(library);

        let details = design::island(
            div()
                .flex()
                .flex_col()
                .w(px(DETAILS_WIDTH))
                .flex_none()
                .h_full()
                .min_h_0()
                .overflow_hidden(),
            Surface::Panel,
            self.material_active,
            cx,
        )
        .id("details-region")
        .role(Role::Group)
        .aria_label("Game details and pending changes")
        .track_focus(&self.details_focus)
        .tab_stop(false)
        .on_key_down(cx.listener(Self::scroll_details))
        .child(
            self.render_artwork(px(DETAILS_WIDTH), cx)
                .into_any_element(),
        );
        let content = content.child(design::ring(details, RADIUS, cx));
        root = root.child(content).child(self.render_pills(window, cx));
        if let Some(menu) = self.render_game_menu(window, cx) {
            root = root.child(menu);
        }
        if self.page != Page::Library {
            root = root.child(self.modal(window, cx).into_any_element());
        }
        design::capture(root, cx)
    }
}

pub(crate) fn section(title: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(GAP))
        .rounded(px(design::CONTROL))
        .bg(Tokens::read(cx).pill)
        .p(px(INSET))
        .child(title.into())
}

pub(crate) fn quiet(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .text_size(px(13.))
        .text_color(Palette::read(cx).muted)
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
    let text = text.into();
    div()
        .id(text.clone())
        .role(if error { Role::Alert } else { Role::Status })
        .aria_label(text.clone())
        .rounded(px(design::CONTROL))
        .p(px(INSET))
        .bg(Tokens::read(cx).pill)
        .text_color(Palette::read(cx).text)
        .child(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn details_reserves_the_same_width_at_every_window_size() {
        assert_eq!(library_width(MIN_WINDOW_WIDTH), 640.);
        for width in [MIN_WINDOW_WIDTH, 1080., 1280., 1920., 2560., 3840.] {
            assert_eq!(
                library_width(width) + DETAILS_WIDTH + GAP + 2. * INSET,
                width
            );
            assert_eq!(library_width(width + 1.), library_width(width) + 1.);
        }
    }

    #[test]
    fn four_region_cycle_is_reversible() {
        use Region::*;
        for pair in [Toolbar, Library, Details, Actions, Toolbar].windows(2) {
            assert_eq!(pair[0].advance(false), pair[1]);
            assert_eq!(pair[1].advance(true), pair[0]);
        }
    }
}
