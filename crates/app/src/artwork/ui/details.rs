use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::{Duration, Instant},
};

use crate::desktop::tooltips::hover_hint;
use gpui_kit::assets::IconName;
use gpui_kit::base::input::{InputAccessibility, InputEvent, InputState, TextareaState};
use gpui_kit::base::{Scrollbar, ScrollbarMode};
use gpui_kit::component::Icon;
use gpui_kit::{
    App, AppContext, Context, Div, ElementId, EntityInputHandler, FocusHandle, Focusable,
    InteractiveElement, IntoElement, ObjectFit, ParentElement, Pixels, Point, RenderImage, Role,
    ScrollHandle, SharedString, Stateful, StatefulInteractiveElement, Styled, StyledImage,
    UniformListScrollHandle, Window, deferred, div, img, point, prelude::FluentBuilder as _, px,
    transparent_black,
};
use sync2steam_core::{Product, StoreProductId};
use sync2steam_steam::ArtworkSlot;

#[cfg(windows)]
use crate::artwork::publication_ui::ArtworkRequest;
use crate::{
    artwork::{ArtworkCandidate, ArtworkMatch, ArtworkPageCursor, ArtworkSelection, SLOTS},
    desktop::{
        Desktop,
        appearance::Palette,
        design::{CONTROL, GAP, INSET, PILL, Tokens, hint_for, ring},
        shell::{Page, notice, quiet},
    },
    library::{
        model::{ShortcutIntent, management_status},
        view::{MANAGED_SHORTCUT_HINT, store_name},
    },
};

use super::{image_preview::image_preview, slot_label};

mod gallery;
mod match_picker;
mod preview;

use match_picker::match_label;
use preview::CandidatePreview;

struct SelectedArtwork {
    selection: ArtworkSelection,
    preview: Option<Arc<RenderImage>>,
}

#[derive(Clone, Copy, Default, Eq, PartialEq)]
enum DetailsTab {
    #[default]
    Artwork,
    Stores,
}

impl DetailsTab {
    fn index(self) -> usize {
        match self {
            Self::Artwork => 0,
            Self::Stores => 1,
        }
    }
}

struct TitleDraft {
    id: StoreProductId,
    profile: Option<u32>,
    original: String,
    error: Option<String>,
}

pub(crate) struct Artwork {
    title_input: gpui_kit::Entity<TextareaState>,
    title_focus: FocusHandle,
    rename_scope: FocusHandle,
    title_draft: Option<TitleDraft>,
    pub product: Option<StoreProductId>,
    details_loading: bool,
    details_error: Option<String>,
    editing: bool,
    slot: ArtworkSlot,
    pencil_focus: BTreeMap<ArtworkSlot, FocusHandle>,
    overview_scroll: Point<Pixels>,
    details_tab: DetailsTab,
    tab_scroll: [Point<Pixels>; 2],
    tab_focus: [FocusHandle; 2],
    settings_focus: FocusHandle,
    entry_focus: FocusHandle,
    publish_focus: FocusHandle,
    unpublished_slot: bool,
    selected: BTreeMap<ArtworkSlot, SelectedArtwork>,
    query: gpui_kit::Entity<InputState>,
    matches: Vec<ArtworkMatch>,
    searched: bool,
    matching: bool,
    match_searching: bool,
    match_search_error: Option<String>,
    match_search_revision: u64,
    game: Option<(u32, String)>,
    changed_match_slots: BTreeSet<ArtworkSlot>,
    candidates: Vec<ArtworkCandidate>,
    gallery_loading: bool,
    gallery_next: Option<ArtworkPageCursor>,
    gallery_error: Option<String>,
    thumbnails: BTreeMap<u32, (Arc<RenderImage>, Instant)>,
    thumbnail_failed: BTreeSet<u32>,
    thumbnail_inflight: BTreeSet<(u64, u32)>,
    gallery_generation: u64,
    gallery_scroll: UniformListScrollHandle,
    picked_candidate: Option<u32>,
    preview: Option<CandidatePreview>,
    preview_revision: u64,
}

impl Artwork {
    pub fn new(window: &mut Window, cx: &mut Context<Desktop>) -> Self {
        let query =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search SteamGridDB by title"));
        cx.subscribe_in(&query, window, |this, _, event, window, cx| {
            if this.artwork.matching {
                match event {
                    InputEvent::PressEnter { .. } => this.search_provider(window, cx),
                    InputEvent::Change => {
                        this.search_matches(Duration::from_millis(300), window, cx)
                    }
                    _ => {}
                }
            }
        })
        .detach();
        let title_input = cx.new(|cx| {
            let mut input = TextareaState::new(window, cx).submit_on_enter(true);
            // GPUI treats zero alpha as an unset theme color. Stay below one display alpha step.
            input.set_editor_style(gpui_kit::base::input::InputEditorStyle {
                background: gpui_kit::Hsla {
                    a: f32::EPSILON,
                    ..transparent_black()
                },
                ..Default::default()
            });
            input.set_accessibility(title_accessibility(None));
            input
        });
        cx.subscribe_in(
            &title_input,
            window,
            |this, _, event, window, cx| match event {
                InputEvent::PressEnter {
                    secondary: false,
                    shift: false,
                } => {
                    this.commit_title_input(window, cx);
                }
                InputEvent::Change => {
                    if let Some(draft) = &mut this.artwork.title_draft
                        && draft.error.take().is_some()
                    {
                        this.artwork.title_input.update(cx, |input, _| {
                            input.set_accessibility(title_accessibility(None));
                        });
                        cx.notify();
                    }
                }
                _ => {}
            },
        )
        .detach();
        let rename_scope = cx.focus_handle();
        cx.on_focus_out(&rename_scope, window, |this, _, _, cx| {
            if this.artwork.title_draft.take().is_some() {
                cx.notify();
            }
        })
        .detach();
        Self {
            title_input,
            title_focus: cx.focus_handle().tab_stop(true),
            rename_scope,
            title_draft: None,
            product: None,
            details_loading: false,
            details_error: None,
            editing: false,
            slot: ArtworkSlot::Portrait,
            pencil_focus: SLOTS
                .map(|slot| (slot, cx.focus_handle().tab_stop(true)))
                .into(),
            overview_scroll: point(px(0.), px(0.)),
            details_tab: DetailsTab::Artwork,
            tab_scroll: [point(px(0.), px(0.)); 2],
            tab_focus: std::array::from_fn(|_| cx.focus_handle().tab_stop(true)),
            settings_focus: cx.focus_handle().tab_stop(true),
            entry_focus: cx.focus_handle().tab_stop(true),
            publish_focus: cx.focus_handle().tab_stop(true),
            unpublished_slot: false,
            selected: BTreeMap::new(),
            query,
            matches: Vec::new(),
            searched: false,
            matching: false,
            match_searching: false,
            match_search_error: None,
            match_search_revision: 0,
            game: None,
            changed_match_slots: BTreeSet::new(),
            candidates: Vec::new(),
            gallery_loading: false,
            gallery_next: None,
            gallery_error: None,
            thumbnails: BTreeMap::new(),
            thumbnail_failed: BTreeSet::new(),
            thumbnail_inflight: BTreeSet::new(),
            gallery_generation: 0,
            gallery_scroll: UniformListScrollHandle::new(),
            picked_candidate: None,
            preview: None,
            preview_revision: 0,
        }
    }

    pub fn reset_provider(&mut self) {
        self.matches.clear();
        self.searched = false;
        self.matching = false;
        self.match_searching = false;
        self.match_search_error = None;
        self.match_search_revision = self.match_search_revision.wrapping_add(1);
        self.game = None;
        self.changed_match_slots.clear();
        self.reset_gallery();
    }

    fn reset_gallery(&mut self) {
        self.candidates.clear();
        self.gallery_loading = false;
        self.gallery_next = None;
        self.gallery_error = None;
        self.thumbnails.clear();
        self.thumbnail_failed.clear();
        self.gallery_generation = self.gallery_generation.wrapping_add(1);
        self.gallery_scroll = UniformListScrollHandle::new();
        self.picked_candidate = None;
        self.preview = None;
    }
}

impl Desktop {
    pub fn back_from_details(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_busy() || self.library.focused.take().is_none() {
            return;
        }
        #[cfg(windows)]
        self.artwork_publication.cancel_changed_image();
        self.artwork.title_draft = None;
        self.details_generation = self.details_generation.wrapping_add(1);
        self.artwork.product = None;
        self.artwork.editing = false;
        self.artwork.selected.clear();
        self.artwork.reset_provider();
        self.copy_editor.reset_picker();
        self.artwork_scroll.set_offset(point(px(0.), px(0.)));
        window.focus(&self.library_results_focus, cx);
        cx.notify();
    }

    fn leave_artwork_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        #[cfg(windows)]
        self.artwork_publication.cancel_changed_image();
        self.artwork.editing = false;
        self.artwork_scroll.set_offset(self.artwork.overview_scroll);
        window.focus(&self.artwork.pencil_focus[&self.artwork.slot], cx);
        if self.provider_available() && self.artwork.game.is_none() && !self.artwork.searched {
            self.artwork.matching = true;
            self.search_provider(window, cx);
        }
        cx.notify();
    }

    pub fn open_game_details(
        &mut self,
        id: &StoreProductId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_busy() {
            return;
        }
        if self.library.focused.as_ref() == Some(id) {
            return;
        }
        #[cfg(windows)]
        self.artwork_publication.cancel_changed_image();
        self.artwork.title_draft = None;
        self.details_generation = self.details_generation.wrapping_add(1);
        self.copy_editor.reset_picker();
        self.artwork.details_tab = DetailsTab::Artwork;
        self.artwork.tab_scroll = [point(px(0.), px(0.)); 2];
        self.artwork_scroll.set_offset(point(px(0.), px(0.)));
        self.library.focused = Some(id.clone());
        self.artwork.editing = false;
        self.artwork.details_error = None;
        if self.artwork.product.as_ref() != Some(id)
            && let Some(title) = self
                .current_product()
                .map(|product| crate::title::presentation(&product.id, &product.title))
        {
            self.artwork.reset_provider();
            self.artwork.selected.clear();
            self.artwork.slot = ArtworkSlot::Portrait;
            self.artwork
                .query
                .update(cx, |input, cx| input.set_value(title, window, cx));
        }
        self.artwork.product = Some(id.clone());
        self.load_details_artwork(window, cx);
        cx.notify();
    }

    pub(crate) fn focus_details_stores(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.select_details_tab(DetailsTab::Stores, window, cx);
    }

    fn select_details_tab(&mut self, tab: DetailsTab, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_busy() {
            return;
        }
        if self.artwork.details_tab != tab {
            self.artwork.tab_scroll[self.artwork.details_tab.index()] =
                self.artwork_scroll.offset();
            self.artwork.details_tab = tab;
            self.artwork_scroll
                .set_offset(self.artwork.tab_scroll[tab.index()]);
        }
        window.focus(&self.artwork.tab_focus[tab.index()], cx);
        cx.notify();
    }

    pub(crate) fn details_artwork_busy(&self) -> bool {
        self.artwork.details_loading
    }

    pub(crate) fn reload_details_artwork(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.current_product().is_some() {
            self.details_generation = self.details_generation.wrapping_add(1);
            self.artwork.selected.clear();
            self.artwork.details_error = None;
            self.load_details_artwork(window, cx);
        }
    }

    fn load_details_artwork(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.artwork.details_loading {
            return;
        }
        let (Some(workspace), Some(product)) = (self.workspace(), self.current_product()) else {
            return;
        };
        let id = product.id.clone();
        let title = product.title.clone();
        let generation = self.details_generation;
        let settings = self.settings.clone();
        let online = self.page == Page::Library && self.provider_available();
        self.artwork.details_loading = true;
        cx.spawn_in(window, async move |view, cx| {
            let local = cx
                .background_spawn({
                    let workspace = workspace.clone();
                    let id = id.clone();
                    let settings = settings.clone();
                    async move { read_selected(workspace.display_artwork_status(&settings, &id)?) }
                })
                .await;
            let active = view
                .update_in(cx, |this, _, cx| {
                    if generation != this.details_generation {
                        return false;
                    }
                    match local {
                        Ok(selected) => this.artwork.selected = selected,
                        Err(error) => this.artwork.details_error = Some(error),
                    }
                    cx.notify();
                    this.artwork.details_error.is_none()
                })
                .unwrap_or(false);
            let matched = if active {
                cx.background_spawn({
                    let workspace = workspace.clone();
                    let id = id.clone();
                    let settings = settings.clone();
                    let title = title.clone();
                    async move {
                        if online {
                            workspace.resolved_artwork_match(&settings, &id, &title)
                        } else {
                            workspace.explicit_artwork_match(&id)
                        }
                    }
                })
                .await
            } else {
                Ok(None)
            };
            let prepare = view
                .update_in(cx, |this, window, cx| {
                    if generation != this.details_generation || !active {
                        return false;
                    }
                    let selected_match = match matched {
                        Ok(Some(game)) => {
                            let first_match = this.artwork.game.is_none();
                            this.artwork.game = Some((game.id, match_label(&game)));
                            if first_match && this.artwork.editing {
                                this.load_candidates(window, cx);
                            }
                            true
                        }
                        Ok(None) => {
                            if online
                                && !this.artwork.searched
                                && !this.artwork.editing
                                && !this.is_busy()
                            {
                                this.artwork.matching = true;
                                this.search_provider(window, cx);
                            }
                            false
                        }
                        Err(error) => {
                            this.artwork.details_error = Some(error);
                            false
                        }
                    };
                    cx.notify();
                    selected_match && online && settings.automatic_artwork
                })
                .unwrap_or(false);
            let selected = if prepare {
                cx.background_spawn(async move {
                    let _ = workspace.prepare_artwork(&settings, &id, &title, &SLOTS);
                    read_selected(workspace.display_artwork_status(&settings, &id)?)
                })
                .await
                .ok()
            } else {
                None
            };
            let _ = view.update_in(cx, |this, window, cx| {
                this.artwork.details_loading = false;
                if generation != this.details_generation {
                    // Keep at most one request in flight and load the current game next.
                    this.load_details_artwork(window, cx);
                } else if let Some(selected) = selected {
                    this.artwork.selected = selected;
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn image_file(&mut self, window: &Window, cx: &mut Context<Self>) {
        let (Some(workspace), Some(product)) = (self.workspace(), self.artwork.product.clone())
        else {
            return;
        };
        let slot = self.artwork.slot;
        let settings = self.settings.clone();
        self.pick_path(
            true,
            "Choose an artwork image to save",
            move |this, path, window, cx| {
                this.library_job(
                    "Validating and importing image…",
                    "Couldn’t save artwork",
                    move || {
                        workspace.import_artwork(&product, slot, &path)?;
                        read_selected(workspace.display_artwork_status(&settings, &product)?)
                    },
                    |this, result, window, cx| this.update_artwork(result, window, cx),
                    window,
                    cx,
                );
            },
            window,
            cx,
        );
    }

    fn clear_slot(&mut self, window: &Window, cx: &mut Context<Self>) {
        let (Some(workspace), Some(product)) = (self.workspace(), self.artwork.product.clone())
        else {
            return;
        };
        let slot = self.artwork.slot;
        let Some(title) = self.current_product().map(|game| game.title.clone()) else {
            return;
        };
        let settings = self.settings.clone();
        self.library_job(
            "Choosing automatic artwork…",
            "Couldn’t save artwork",
            move || {
                workspace.select_automatic_artwork(&settings, &product, &title, &[slot], true)?;
                read_selected(workspace.display_artwork_status(&settings, &product)?)
            },
            |this, result, window, cx| this.update_artwork(result, window, cx),
            window,
            cx,
        );
    }

    fn update_artwork(
        &mut self,
        result: Result<BTreeMap<ArtworkSlot, SelectedArtwork>, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.invalidate_preview();
        if let Some(selected) = self.accept(result) {
            self.artwork.selected = selected;
            #[cfg(windows)]
            self.artwork_publication.cancel_changed_image();
            self.artwork.unpublished_slot = true;
            self.reset_library_art();
            self.footer.report("Artwork saved", false);
            if self.artwork_product_managed() {
                self.artwork_scroll.set_offset(point(px(0.), px(0.)));
                window.focus(&self.artwork.publish_focus, cx);
            } else {
                self.leave_artwork_editor(window, cx);
                self.status = Some("Artwork saved.".into());
            }
        }
    }

    fn artwork_product_managed(&self) -> bool {
        self.artwork
            .product
            .as_ref()
            .is_some_and(|id| self.added_to_steam(id) == Some(true))
    }

    #[cfg(windows)]
    fn publish_selected_artwork(&mut self, window: &Window, cx: &mut Context<Self>) {
        let slot = self.artwork.slot;
        let (Some(id), Some(art)) = (
            self.artwork.product.clone(),
            self.artwork.selected.get(&slot),
        ) else {
            return;
        };
        if self.artwork_product_managed() {
            self.publish_artwork(
                ArtworkRequest::Slot {
                    id,
                    slot,
                    choice: art.selection.path.clone(),
                    approval: None,
                },
                window,
                cx,
            );
        }
    }

    #[cfg(windows)]
    pub(crate) fn artwork_slot_publication_finished(&mut self, retry: bool) {
        self.artwork.unpublished_slot = retry;
    }

    #[cfg(windows)]
    pub(crate) fn artwork_match_publication_finished(&mut self) {
        self.artwork.changed_match_slots.clear();
    }

    fn start_slot_editor(
        &mut self,
        slot: ArtworkSlot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_busy() {
            return;
        }
        self.artwork.overview_scroll = self.artwork_scroll.offset();
        self.artwork_scroll.set_offset(point(px(0.), px(0.)));
        let reuse = self.artwork.slot == slot
            && (self.artwork.gallery_loading || !self.artwork.candidates.is_empty());
        self.artwork.slot = slot;
        self.artwork.unpublished_slot = false;
        self.artwork.editing = true;
        window.focus(&self.artwork.entry_focus, cx);
        self.artwork.picked_candidate = None;
        if !reuse {
            self.artwork.reset_gallery();
            self.load_candidates(window, cx);
        }
        cx.notify();
    }

    fn provider_available(&self) -> bool {
        !self.settings.offline_artwork && matches!(self.key_present, Ok(true))
    }

    pub(crate) fn scroll_details(
        &mut self,
        event: &gpui_kit::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.artwork.editing || event.keystroke.modifiers != Default::default() {
            return;
        }
        let scroll = &self.artwork_scroll;
        let offset = scroll.offset();
        let page = scroll.bounds().size.height;
        let y = match event.keystroke.key.as_str() {
            "pageup" => offset.y + page,
            "pagedown" => offset.y - page,
            _ => return,
        }
        .clamp(-scroll.max_offset().y, px(0.));
        if y != offset.y {
            scroll.set_offset(point(offset.x, y));
            cx.stop_propagation();
            window.refresh();
        }
    }

    pub(crate) fn details_entry_focus(&self) -> FocusHandle {
        if !self.is_busy()
            && (self.current_product().is_some() || !self.library.selected.is_empty())
        {
            self.artwork.entry_focus.clone()
        } else {
            self.details_focus.clone()
        }
    }

    pub fn render_artwork(&self, width: Pixels, cx: &Context<Self>) -> impl IntoElement {
        let Some(product) = self.current_product() else {
            return self.render_library_summary(cx);
        };
        let width = (f32::from(width) - 2. * INSET - 2.).max(1.);
        let editing = self.artwork.editing;
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .child(self.details_header(product, cx))
            .children((!editing).then(|| self.details_tabs(cx)))
            .child(if editing {
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .p(px(INSET))
                    .gap(px(GAP))
                    .child(self.picker_current_artwork(cx))
                    .child(self.picker_gallery(width, cx))
            } else {
                details_scroll(
                    div()
                        .id("details-current-tab")
                        .role(Role::TabPanel)
                        .aria_label(match self.artwork.details_tab {
                            DetailsTab::Artwork => "Artwork",
                            DetailsTab::Stores => "Stores",
                        })
                        .p(px(INSET))
                        .child(match self.artwork.details_tab {
                            DetailsTab::Artwork => self.artwork_overview(product, width, cx),
                            DetailsTab::Stores => {
                                div().children(self.render_game_copies(product, cx))
                            }
                        }),
                    "details-tab-content",
                    &self.artwork_scroll,
                )
            })
            .children(editing.then(|| self.picker_footer(cx)))
    }

    fn details_header(&self, product: &Product, cx: &Context<Self>) -> Div {
        let editing = self.artwork.editing;
        let status = self.result_steam_status(&product.id);
        let label = if editing {
            "Back to artwork"
        } else {
            "Close details"
        };
        let close = detail_control("details-back", label, self.is_busy(), cx)
            .child(
                Icon::new(if editing {
                    IconName::ChevronLeft
                } else {
                    IconName::X
                })
                .size(px(16.)),
            )
            .when(!self.is_busy(), |control| {
                control.on_click(cx.listener(move |this, _, window, cx| {
                    if editing {
                        this.leave_artwork_editor(window, cx);
                    } else {
                        this.back_from_details(window, cx);
                    }
                }))
            });
        div()
            .flex()
            .items_start()
            .justify_between()
            .flex_shrink_0()
            .gap_2()
            .p(px(INSET))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .flex_1()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(self.store_label(product, cx))
                            .child(
                                quiet(status, cx)
                                    .id("details-management-status")
                                    .when(status == management_status(Some(true)), |label| {
                                        hover_hint(label, MANAGED_SHORTCUT_HINT)
                                    }),
                            ),
                    )
                    .child(self.details_title(product, cx))
                    .children(editing.then(|| quiet(slot_label(self.artwork.slot), cx))),
            )
            .child(hint_for(close, &self.artwork.entry_focus, label, cx))
    }

    pub(crate) fn begin_rename(
        &mut self,
        id: &StoreProductId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.rename_disabled() {
            return;
        }
        if !self
            .snapshot
            .as_ref()
            .is_some_and(|snapshot| snapshot.products.iter().any(|product| product.id == *id))
        {
            return;
        }
        self.open_game_details(id, window, cx);
        if self.active_title_draft(id).is_some() {
            return;
        }
        let Some(title) = self
            .current_product()
            .map(|p| self.library.display_title(p).to_owned())
        else {
            return;
        };
        self.artwork.title_input.update(cx, |input, cx| {
            input.set_value(title.clone(), window, cx);
            input.set_accessibility(title_accessibility(None));
        });
        self.artwork.title_draft = Some(TitleDraft {
            id: id.clone(),
            profile: self.settings.steam_profile,
            original: title,
            error: None,
        });
        let id = id.clone();
        cx.on_next_frame(window, move |this, window, cx| {
            if this.active_title_draft(&id).is_some() {
                this.artwork.title_input.update(cx, |input, cx| {
                    window.focus(&Focusable::focus_handle(input, cx), cx);
                    input.select_all(window, cx);
                });
            }
        });
        cx.notify();
    }

    fn active_title_draft(&self, id: &StoreProductId) -> Option<&TitleDraft> {
        self.artwork
            .title_draft
            .as_ref()
            .filter(|draft| &draft.id == id && draft.profile == self.settings.steam_profile)
    }

    pub(crate) fn rename_disabled(&self) -> bool {
        self.is_busy()
            || self.valid_account().is_none()
            || (self.workspace.is_none()
                && !crate::desktop::fixture_enabled()
                && !cfg!(target_arch = "wasm32"))
    }

    pub(crate) fn cancel_title_rename(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let active = self
            .library
            .focused
            .as_ref()
            .is_some_and(|id| self.active_title_draft(id).is_some());
        self.artwork.title_draft = None;
        if !active {
            return false;
        }
        window.focus(&self.artwork.title_focus, cx);
        cx.notify();
        true
    }

    fn commit_title_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let value = self.artwork.title_input.update(cx, |input, cx| {
            input
                .marked_text_range(window, cx)
                .is_none()
                .then(|| input.value().to_string())
        });
        if let Some(value) = value {
            self.finish_rename(Some(value), window, cx);
        }
    }

    fn finish_rename(
        &mut self,
        value: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = self.library.focused.clone() else {
            return;
        };
        if self.is_busy() || self.active_title_draft(&id).is_none() {
            return;
        }
        match self.save_display_title(&id, value, cx) {
            Ok(()) => {
                self.cancel_title_rename(window, cx);
                self.reveal_renamed_game(&id);
            }
            Err(error) => {
                self.artwork.title_input.update(cx, |input, cx| {
                    input.set_accessibility(title_accessibility(Some(&error)));
                    cx.notify();
                });
                if let Some(draft) = &mut self.artwork.title_draft {
                    draft.error = Some(error);
                }
                let focus = self.artwork.title_input.read(cx).focus_handle(cx);
                window.focus(&focus, cx);
                cx.notify();
            }
        }
    }

    fn details_title(&self, product: &Product, cx: &Context<Self>) -> impl IntoElement {
        const ACTION_WIDTH: f32 = 36.;
        let draft = self.active_title_draft(&product.id);
        let title = draft.map_or_else(
            || self.library.display_title(product),
            |draft| draft.original.as_str(),
        );
        let disabled = self.rename_disabled();
        let title_id = product.id.clone();
        let menu_id = product.id.clone();
        let menu_disabled = self.is_busy();
        div()
            .relative()
            .flex()
            .w_full()
            .items_center()
            .min_w_0()
            .max_w_full()
            .text_size(px(18.))
            .line_height(px(24.))
            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
            .child(
                div()
                    .id("details-game-title")
                    .flex_1()
                    .min_w_0()
                    .when(draft.is_some(), |title| title.invisible())
                    .child(title.to_owned())
                    .when(!disabled && draft.is_none(), |title| {
                        title.on_click(cx.listener(
                            move |this, event: &gpui_kit::ClickEvent, window, cx| {
                                if event.click_count() == 2 {
                                    this.begin_rename(&title_id, window, cx);
                                }
                            },
                        ))
                    }),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .ml_2()
                    .w(px(ACTION_WIDTH))
                    .min_h(px(28.))
                    .when(draft.is_none(), |slot| {
                        slot.child(
                            detail_control("game-actions", "Game actions", menu_disabled, cx)
                                .w(px(ACTION_WIDTH))
                                .child(Icon::new(IconName::Ellipsis).size(px(18.)))
                                .when(!menu_disabled, |control| {
                                    control.track_focus(&self.artwork.title_focus).on_click(
                                        cx.listener(
                                            move |this,
                                                  event: &gpui_kit::ClickEvent,
                                                  window,
                                                  cx| {
                                                window.focus(&this.artwork.title_focus, cx);
                                                this.open_game_menu(
                                                    &menu_id,
                                                    event.position(),
                                                    window,
                                                    cx,
                                                );
                                            },
                                        ),
                                    )
                                }),
                        )
                    }),
            )
            .children(draft.map(|draft| {
                div()
                    .id("rename-title-editor")
                    .track_focus(&self.artwork.rename_scope)
                    .capture_action(cx.listener(
                        |this, _: &gpui_kit::base::input::Escape, window, cx| {
                            if this.artwork.title_input.update(cx, |input, cx| {
                                input.marked_text_range(window, cx).is_none()
                            }) {
                                this.cancel_title_rename(window, cx);
                                cx.stop_propagation();
                            }
                        },
                    ))
                    .absolute()
                    .inset_0()
                    .flex()
                    .gap_2()
                    .items_start()
                    .child(
                        div()
                            .flex_1()
                            .h_full()
                            .min_w_0()
                            .rounded(px(CONTROL))
                            .shadow(crate::desktop::design::focus_shadows(cx))
                            .child(self.artwork.title_input.clone()),
                    )
                    .child(
                        detail_control("save-title", "Save game title", disabled, cx)
                            .w(px(44.))
                            .px_0()
                            .text_sm()
                            .child("Save")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.commit_title_input(window, cx);
                            })),
                    )
                    .when(
                        self.library.display_titles.contains_key(&product.id),
                        |row| {
                            row.child(
                                detail_control("reset-title", "Reset to store title", disabled, cx)
                                    .text_sm()
                                    .px_1()
                                    .child("Reset")
                                    .map(|reset| hover_hint(reset, "Reset to store title"))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.finish_rename(None, window, cx);
                                    })),
                            )
                        },
                    )
                    .children(draft.error.as_ref().map(|error| {
                        deferred(
                            div()
                                .absolute()
                                .top_full()
                                .mt_1()
                                .left_0()
                                .w_full()
                                .rounded(px(CONTROL))
                                .bg(Palette::read(cx).background)
                                .text_size(px(12.))
                                .line_height(px(15.))
                                .font_weight(gpui_kit::FontWeight::NORMAL)
                                .px_2()
                                .child(error.clone()),
                        )
                        .with_priority(1)
                    }))
            }))
    }

    fn details_tabs(&self, cx: &Context<Self>) -> impl IntoElement {
        let tokens = Tokens::read(cx);
        div()
            .id("details-tabs")
            .role(Role::TabList)
            .aria_label("Game details")
            .flex()
            .flex_shrink_0()
            .gap_1()
            .px(px(INSET))
            .on_key_down(
                cx.listener(|this, event: &gpui_kit::KeyDownEvent, window, cx| {
                    let tab = match event.keystroke.key.as_str() {
                        "home" => DetailsTab::Artwork,
                        "end" => DetailsTab::Stores,
                        "left" | "right" if this.artwork.details_tab == DetailsTab::Artwork => {
                            DetailsTab::Stores
                        }
                        "left" | "right" => DetailsTab::Artwork,
                        _ => return,
                    };
                    this.select_details_tab(tab, window, cx);
                    cx.stop_propagation();
                }),
            )
            .children(
                [
                    (DetailsTab::Artwork, "Artwork"),
                    (DetailsTab::Stores, "Stores"),
                ]
                .into_iter()
                .map(|(tab, label)| {
                    let selected = self.artwork.details_tab == tab;
                    detail_control(("details-tab", tab.index()), label, self.is_busy(), cx)
                        .role(Role::Tab)
                        .aria_selected(selected)
                        .track_focus(
                            &self.artwork.tab_focus[tab.index()]
                                .clone()
                                .tab_stop(selected),
                        )
                        .tab_stop(selected)
                        .relative()
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .child(label)
                        .children(selected.then(|| {
                            div()
                                .absolute()
                                .left_2()
                                .right_2()
                                .bottom_0()
                                .h(px(2.))
                                .rounded(px(PILL))
                                .bg(tokens.primary)
                        }))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.select_details_tab(tab, window, cx);
                        }))
                }),
            )
    }

    fn artwork_overview(&self, product: &Product, width: f32, cx: &Context<Self>) -> Div {
        let gap = GAP;
        let wide = (width - gap).max(1.);
        let portrait = (wide * 0.36).min(176.);
        let horizontal = wide - portrait;
        let tile = |slot, width, height| self.detail_tile(&product.id, slot, width, height, cx);
        let small = 72_f32.min(wide * 0.35);
        let tall = (portrait * 1.5).max(108.);
        div()
            .flex()
            .flex_col()
            .gap(px(gap))
            .child(
                div()
                    .flex()
                    .gap(px(gap))
                    .child(tile(ArtworkSlot::Portrait, portrait, tall))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(gap))
                            .child(tile(
                                ArtworkSlot::Landscape,
                                horizontal,
                                (tall - gap) * 0.55,
                            ))
                            .child(tile(ArtworkSlot::Hero, horizontal, (tall - gap) * 0.45)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .gap(px(gap))
                    .child(tile(ArtworkSlot::Logo, wide - small, small))
                    .child(tile(ArtworkSlot::Icon, small, small)),
            )
            .children(
                self.artwork
                    .details_error
                    .as_ref()
                    .map(|error| notice(error.clone(), true, cx)),
            )
            .child(self.match_controls(cx))
            .children(self.badge_actions(&product.id, cx))
    }

    fn badge_actions(&self, id: &StoreProductId, cx: &Context<Self>) -> Option<impl IntoElement> {
        use gpui_kit::component::{
            Disableable,
            menu::{DropdownMenu, PopupMenuItem},
        };

        let hidden = self.game_badges_hidden(id);
        let id = id.clone();
        let view = cx.entity().downgrade();
        (self.valid_account().is_some() && (self.added_to_steam(&id) == Some(true) || hidden)).then(
            || {
                crate::desktop::controls::button("artwork-actions", cx)
                    .label("Artwork actions")
                    .accessibility_label("Artwork actions for this game")
                    .disabled(self.is_busy())
                    .icon(IconName::ChevronDown)
                    .dropdown_menu(move |menu, _, _| {
                        let view = view.clone();
                        let id = id.clone();
                        menu.item(
                            PopupMenuItem::new("Updates managed artwork in Steam").disabled(true),
                        )
                        .item(
                            PopupMenuItem::new("Hide badges for this game")
                                .checked(hidden)
                                .on_click(move |_, window, cx| {
                                    let _ = view.update(cx, |this, cx| {
                                        if !this.is_busy() {
                                            this.toggle_game_badges(id.clone(), window, cx);
                                        }
                                    });
                                }),
                        )
                    })
            },
        )
    }

    fn detail_tile(
        &self,
        id: &StoreProductId,
        slot: ArtworkSlot,
        width: f32,
        height: f32,
        cx: &Context<Self>,
    ) -> Div {
        let preview = self
            .artwork
            .selected
            .get(&slot)
            .and_then(|asset| asset.preview.clone())
            .or_else(|| self.library_image(id, slot));
        let label = slot_label(slot);
        let action = format!("Edit {label} artwork");
        let loading = preview.is_none() && self.artwork.details_loading;
        let fit = if matches!(slot, ArtworkSlot::Logo | ArtworkSlot::Icon) {
            ObjectFit::Contain
        } else {
            ObjectFit::Cover
        };
        let pencil =
            detail_control(
                ("edit-slot", slot as usize),
                action.clone(),
                self.is_busy(),
                cx,
            )
            .w(px(28.))
            .px_0()
            .bg(Tokens::read(cx).pill)
            .child(Icon::new(IconName::Pencil).size(px(14.)))
            .when(!self.is_busy(), |control| {
                control
                    .track_focus(&self.artwork.pencil_focus[&slot])
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.start_slot_editor(slot, window, cx)
                    }))
            });
        div()
            .relative()
            .w(px(width))
            .h(px(height))
            .flex_shrink_0()
            .child(if loading {
                div()
                    .size_full()
                    .rounded(px(CONTROL))
                    .bg(Tokens::read(cx).pill)
            } else {
                artwork_tile_with_fit(preview, cx, width, height, fit)
            })
            .child(
                div()
                    .absolute()
                    .left_1()
                    .bottom_1()
                    .px_1()
                    .rounded(px(CONTROL))
                    .bg(Tokens::read(cx).pill)
                    .text_size(px(11.))
                    .child(label),
            )
            .child(div().absolute().top_1().right_1().child(hint_for(
                pencil,
                &self.artwork.pencil_focus[&slot],
                action,
                cx,
            )))
    }

    fn render_library_summary(&self, cx: &Context<Self>) -> Div {
        let (add, remove) = self.library.counts();
        let rename = self.library.rename_count();
        let mut stores = BTreeMap::new();
        let mut titles = BTreeMap::new();
        let mut managed = 0;
        let mut unmanaged = 0;
        if let Some(snapshot) = &self.snapshot {
            let hidden: BTreeSet<_> = self
                .library
                .copies
                .links
                .iter()
                .filter(|(anchor, _)| {
                    crate::steam_sync::parse_source_id(anchor)
                        .is_ok_and(|id| self.library.has_displayed_link(&id))
                })
                .flat_map(|(_, link)| link.alternates())
                .collect();
            for product in &snapshot.products {
                if self.library.selected.contains_key(&product.id) {
                    titles.insert(&product.id, self.library.display_title(product));
                }
                if !self.library.catalog_in_scope(product) {
                    continue;
                }
                *stores
                    .entry(crate::library::stores::badge_key(product))
                    .or_insert(0) += 1;
                if !hidden.contains(product.id.as_str()) {
                    match self.added_to_steam(&product.id) {
                        Some(true) => managed += 1,
                        Some(false) => unmanaged += 1,
                        None => {}
                    }
                }
            }
        }
        let disabled = self.is_busy();
        let panel = div()
            .flex()
            .flex_col()
            .gap(px(GAP))
            .p(px(INSET))
            .child(
                div()
                    .text_size(px(18.))
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .child("Library summary"),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .rounded(px(CONTROL))
                    .bg(Tokens::read(cx).pill)
                    .p(px(INSET))
                    .children(stores.is_empty().then(|| quiet("No store games found", cx)))
                    .children(stores.into_iter().map(|(store, count)| {
                        summary_row(store_name(store).to_owned(), count, cx)
                    })),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .pt(px(GAP))
                    .children(
                        (self.library.managed.is_none())
                            .then(|| quiet("Steam profile unavailable", cx)),
                    )
                    .children((self.library.managed.is_some()).then(|| {
                        div()
                            .child(summary_row(management_status(Some(true)), managed, cx))
                            .child(summary_row(management_status(Some(false)), unmanaged, cx))
                    })),
            )
            .children((add + remove + rename > 0).then(|| {
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .pt(px(GAP))
                    .child(
                        div()
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .child("Pending changes"),
                    )
                    .child(quiet(
                        [(add, "add"), (remove, "remove"), (rename, "rename")]
                            .into_iter()
                            .filter(|(count, _)| *count > 0)
                            .map(|(count, action)| format!("{count} to {action}"))
                            .collect::<Vec<_>>()
                            .join(" · "),
                        cx,
                    ))
                    .children(self.library.selected.iter().enumerate().map(
                        |(index, (id, intent))| {
                            let product_id = id.clone();
                            let (title, action, undo) = match intent {
                                ShortcutIntent::Add => (
                                    titles.get(id).copied().unwrap_or(id.as_str()),
                                    "Add",
                                    "Undo addition",
                                ),
                                ShortcutIntent::Remove { title, .. } => (
                                    titles.get(id).copied().unwrap_or(title),
                                    "Remove",
                                    "Undo removal",
                                ),
                                ShortcutIntent::Rename { title, desired, .. } => {
                                    (desired.as_str(), title.as_str(), "Undo rename")
                                }
                            };
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(div().min_w_0().child(title.to_owned()).child(quiet(
                                    if matches!(intent, ShortcutIntent::Rename { .. }) {
                                        format!("Rename from {action}")
                                    } else {
                                        action.to_owned()
                                    },
                                    cx,
                                )))
                                .child(
                                    detail_control(
                                        format!("undo-{}", id.as_str()),
                                        format!("{undo} for {title}"),
                                        disabled,
                                        cx,
                                    )
                                    .child("Undo")
                                    .when(index == 0 && !disabled, |control| {
                                        control.track_focus(&self.artwork.entry_focus)
                                    })
                                    .when(
                                        !disabled,
                                        |control| {
                                            control.on_click(cx.listener(
                                                move |this, _, window, cx| {
                                                    this.undo_staged_change(
                                                        &product_id,
                                                        window,
                                                        cx,
                                                    );
                                                },
                                            ))
                                        },
                                    ),
                                )
                        },
                    ))
            }));
        details_scroll(panel, "library-summary", &self.artwork_scroll)
    }

    fn undo_staged_change(
        &mut self,
        id: &StoreProductId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_busy() || !self.library.selected.contains_key(id) {
            return;
        }
        if let Err(error) = self.undo_display_titles(std::iter::once(id), cx) {
            self.error = Some(error);
            cx.notify();
            return;
        }
        self.library.selected.remove(id);
        self.invalidate_preview();
        self.clear_footer_success(cx);
        if self.library.selected_only
            && let Some(snapshot) = &self.snapshot
        {
            self.library.project(&snapshot.products);
        }
        window.focus(&self.details_focus, cx);
        cx.notify();
    }
}

fn title_accessibility(error: Option<&str>) -> InputAccessibility {
    InputAccessibility::new(Some(Role::TextInput))
        .with_label(Some(error.map_or_else(
            || "Game title".into(),
            |error| format!("Game title. {error}").into(),
        )))
        .with_value_exposed(true)
}

fn details_scroll(panel: impl IntoElement, id: &'static str, scroll: &ScrollHandle) -> Div {
    let viewport = div()
        .id(id)
        .size_full()
        .overflow_y_scroll()
        .track_scroll(scroll)
        .child(panel);
    div()
        .relative()
        .flex_1()
        .min_h_0()
        .min_w_0()
        .child(viewport)
        .child(Scrollbar::vertical(scroll).mode(ScrollbarMode::Scrolling))
}

fn detail_control(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    disabled: bool,
    cx: &App,
) -> Stateful<Div> {
    let tokens = Tokens::read(cx);
    let control = div()
        .id(id)
        .role(Role::Button)
        .aria_label(label)
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .min_w(px(28.))
        .min_h(px(28.))
        .px_2()
        .rounded(px(CONTROL))
        .border_1()
        .border_color(transparent_black());
    if disabled {
        control.text_color(Palette::read(cx).muted)
    } else {
        ring(
            control
                .focusable()
                .tab_stop(true)
                .cursor_pointer()
                .hover(move |style| style.bg(tokens.hover)),
            CONTROL,
            cx,
        )
    }
}

fn summary_row(label: impl Into<SharedString>, value: usize, cx: &Context<Desktop>) -> Div {
    let label: SharedString = label.into();
    div()
        .flex()
        .justify_between()
        .items_center()
        .gap_2()
        .child(div().min_w_0().child(label))
        .child(
            div()
                .flex_shrink_0()
                .rounded(px(PILL))
                .px_2()
                .bg(Tokens::read(cx).pill)
                .child(value.to_string()),
        )
}

fn artwork_tile(
    image: Option<Arc<RenderImage>>,
    cx: &gpui_kit::App,
    width: f32,
    height: f32,
) -> Div {
    artwork_tile_with_fit(image, cx, width, height, ObjectFit::Contain)
}

fn artwork_tile_with_fit(
    image: Option<Arc<RenderImage>>,
    cx: &gpui_kit::App,
    width: f32,
    height: f32,
    fit: ObjectFit,
) -> Div {
    let box_style = div()
        .w(px(width))
        .h(px(height))
        .flex_shrink_0()
        .rounded(px(CONTROL))
        .bg(Palette::read(cx).raised)
        .flex()
        .items_center()
        .justify_center()
        .overflow_hidden();
    match image {
        Some(image) => box_style.child(img(image).size_full().rounded(px(CONTROL)).object_fit(fit)),
        None if width >= 96. => box_style.child(quiet("No preview", cx)),
        None => box_style,
    }
}

fn read_selected(
    selections: Vec<ArtworkSelection>,
) -> Result<BTreeMap<ArtworkSlot, SelectedArtwork>, String> {
    Ok(selections
        .into_iter()
        .map(|selection| {
            let preview = image_preview(&selection.path).ok();
            (selection.slot, SelectedArtwork { selection, preview })
        })
        .collect())
}
