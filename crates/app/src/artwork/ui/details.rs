use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::{Duration, Instant},
};

use gpui_kit::assets::IconName;
use gpui_kit::base::StyledExt;
use gpui_kit::base::input::{InputEvent, InputState};
use gpui_kit::component::{
    ActiveTheme, Disableable, Icon, Sizable,
    button::{Button, ButtonVariants},
    skeleton::Skeleton,
};
use gpui_kit::{
    AppContext, Context, Div, FocusHandle, InteractiveElement, IntoElement, KeyDownEvent,
    ObjectFit, ParentElement, Pixels, Point, RenderImage, Role, StatefulInteractiveElement, Styled,
    StyledImage, UniformListScrollHandle, Window, div, img, point, px, rgba,
};
use sync2steam_core::StoreProductId;
use sync2steam_steam::ArtworkSlot;

#[cfg(windows)]
use crate::artwork::publication_ui::ArtworkRequest;
use crate::{
    artwork::{ArtworkCandidate, ArtworkMatch, ArtworkPageCursor, ArtworkSelection, SLOTS},
    desktop::{
        Desktop,
        appearance::Palette,
        shell::{DETAILS_WIDTH, INLINE_DETAILS_MIN_WIDTH, Page, live_status, notice, quiet},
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

pub(crate) struct Artwork {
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
    publish_focus: FocusHandle,
    retry_publish: bool,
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
        Self {
            product: None,
            details_loading: false,
            details_error: None,
            editing: false,
            slot: ArtworkSlot::Portrait,
            pencil_focus: SLOTS.map(|slot| (slot, cx.focus_handle())).into(),
            overview_scroll: point(px(0.), px(0.)),
            details_tab: DetailsTab::Artwork,
            tab_scroll: [point(px(0.), px(0.)); 2],
            tab_focus: std::array::from_fn(|_| cx.focus_handle()),
            settings_focus: cx.focus_handle(),
            publish_focus: cx.focus_handle(),
            retry_publish: false,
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
        if self.is_busy() {
            return;
        }
        if self.artwork.editing {
            self.leave_artwork_editor(window, cx);
            cx.notify();
        } else {
            self.close_game_details(window, cx);
        }
    }

    fn leave_artwork_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.artwork.editing = false;
        self.artwork_scroll.set_offset(self.artwork.overview_scroll);
        window.focus(&self.artwork.pencil_focus[&self.artwork.slot], cx);
        if self.provider_available() && self.artwork.game.is_none() && !self.artwork.searched {
            self.artwork.matching = true;
            self.search_provider(window, cx);
        }
    }

    pub fn close_game_details(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_busy() {
            return;
        }
        self.artwork.editing = false;
        if let Some(id) = self.library.focused.take() {
            self.details_generation = self.details_generation.wrapping_add(1);
            if self.reveal_library_game(&id, window.viewport_size().width) {
                self.pending_game_focus = Some(id);
            } else {
                self.search.update(cx, |input, cx| input.focus(window, cx));
            }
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
            window.focus(&self.details_focus, cx);
            return;
        }
        window.focus(&self.details_focus, cx);
        let width = window.viewport_size().width;
        if self.library.focused.is_none() && self.grid && width >= px(INLINE_DETAILS_MIN_WIDTH) {
            self.reveal_library_game(id, width - px(DETAILS_WIDTH));
        }
        self.details_generation = self.details_generation.wrapping_add(1);
        self.copy_editor.reset_picker();
        self.artwork.details_tab = DetailsTab::Artwork;
        self.artwork.tab_scroll = [point(px(0.), px(0.)); 2];
        self.artwork_scroll.set_offset(point(px(0.), px(0.)));
        self.library.focused = Some(id.clone());
        self.pending_game_focus = None;
        self.artwork.editing = false;
        self.artwork.retry_publish = false;
        self.artwork.details_error = None;
        if self.artwork.product.as_ref() != Some(id)
            && let Some(title) = self.current_product().map(|product| product.title.clone())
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

    fn details_tabs(&self, cx: &Context<Self>) -> impl IntoElement {
        let colors = Palette::read(cx);
        div()
            .flex()
            .items_center()
            .gap_2()
            .px_4()
            .border_b_1()
            .border_color(colors.line)
            .id("details-tabs")
            .role(Role::TabList)
            .aria_label("Game details sections")
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                let tab = match event.keystroke.key.as_str() {
                    "home" => DetailsTab::Artwork,
                    "end" => DetailsTab::Stores,
                    "left" | "right" if this.artwork.details_tab == DetailsTab::Artwork => {
                        DetailsTab::Stores
                    }
                    "left" | "right" => DetailsTab::Artwork,
                    _ => return,
                };
                cx.stop_propagation();
                this.select_details_tab(tab, window, cx);
            }))
            .children(
                [
                    (DetailsTab::Artwork, "Artwork"),
                    (DetailsTab::Stores, "Stores"),
                ]
                .map(|(tab, label)| {
                    let selected = tab == self.artwork.details_tab;
                    div()
                        .border_b_2()
                        .border_color(if selected {
                            colors.accent
                        } else {
                            colors.accent.opacity(0.)
                        })
                        .child(
                            Button::new(label)
                                .label(label)
                                .role(Role::Tab)
                                .ghost()
                                .small()
                                .track_focus(&self.artwork.tab_focus[tab.index()])
                                .tab_stop(selected)
                                .disabled(self.is_busy())
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.select_details_tab(tab, window, cx)
                                })),
                        )
                }),
            )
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
            self.artwork.retry_publish = false;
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
                },
                window,
                cx,
            );
        }
    }

    #[cfg(windows)]
    pub(crate) fn artwork_slot_publication_finished(&mut self, retry: bool) {
        self.artwork.retry_publish = retry;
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
        self.artwork.retry_publish = false;
        window.focus(&self.details_focus, cx);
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

    fn detail_tile(
        &self,
        id: &StoreProductId,
        slot: ArtworkSlot,
        width: f32,
        height: f32,
        window: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let preview = self
            .artwork
            .selected
            .get(&slot)
            .and_then(|asset| asset.preview.clone())
            .or_else(|| self.library_image(id, slot));
        let label = slot_label(slot);
        let group = format!("artwork-tile-{label}");
        let fit = if matches!(slot, ArtworkSlot::Logo | ArtworkSlot::Icon) {
            ObjectFit::Contain
        } else {
            ObjectFit::Cover
        };
        let focused = self.artwork.pencil_focus[&slot].is_focused(window);
        let tile = if preview.is_none() && self.artwork.details_loading {
            Skeleton::new().size_full().rounded_md().into_any_element()
        } else {
            artwork_tile_with_fit(preview, cx, width, height, fit).into_any_element()
        };
        div()
            .relative()
            .w(px(width))
            .h(px(height))
            .group(group.clone())
            .child(
                gpui_kit::base::Button::new(("artwork-slot", slot as usize))
                    .size_full()
                    .rounded_md()
                    .border_1()
                    .border_color(Palette::read(cx).line)
                    .track_focus(&self.artwork.pencil_focus[&slot])
                    .focus_visible(|style| style.border_color(Palette::read(cx).ring))
                    .accessibility_label(format!("Change {label}"))
                    .disabled(self.is_busy())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.start_slot_editor(slot, window, cx)
                    }))
                    .child(
                        div()
                            .size_full()
                            .relative()
                            .overflow_hidden()
                            .rounded_md()
                            .child(tile)
                            .child(
                                div()
                                    .absolute()
                                    .bottom_1()
                                    .left_1()
                                    .px_1()
                                    .rounded_sm()
                                    .bg(rgba(0x10151bd9))
                                    .text_size(px(10.))
                                    .text_color(gpui_kit::white())
                                    .child(label),
                            )
                            .child(
                                div()
                                    .absolute()
                                    .inset_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        div()
                                            .id(("artwork-pencil", slot as usize))
                                            .size(px(36.))
                                            .rounded_md()
                                            .bg(rgba(0x111820dd))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .opacity(if focused { 1. } else { 0. })
                                            .group_hover(group, |style| style.opacity(1.))
                                            .child(
                                                Icon::new(IconName::Pencil)
                                                    .size(px(17.))
                                                    .text_color(gpui_kit::white()),
                                            ),
                                    ),
                            ),
                    ),
            )
    }

    pub fn render_artwork(
        &self,
        width: Pixels,
        full_width: bool,
        window: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let Some(product) = self.current_product() else {
            return div();
        };
        let added = self.added_to_steam(&product.id);
        let steam_status = match added {
            Some(true) => "Added to Steam",
            Some(false) => "Available to add",
            None => "Steam profile unavailable",
        };
        let heading = product.title.clone();
        // Two 16 px content insets, the scroll focus border, and the sheet divider.
        let chrome = if self.artwork.editing { 33. } else { 35. };
        let width = (f32::from(width) - chrome).max(224.);
        let gap = 7.;
        let portrait = (width - gap) * 0.35;
        let wide = width - portrait - gap;
        let icons = 60.;
        let wide_stack = portrait * 1.5 - gap;
        let header = if self.artwork.editing {
            div()
                .flex()
                .items_center()
                .gap_2()
                .px_4()
                .py_3()
                .border_b_1()
                .border_color(cx.theme().border)
                .child(
                    Button::new("back-to-artwork")
                        .icon(IconName::ChevronLeft)
                        .ghost()
                        .tooltip("Back to artwork")
                        .accessibility_label("Back to artwork")
                        .track_focus(&self.details_focus)
                        .disabled(self.is_busy())
                        .on_click(
                            cx.listener(|this, _, window, cx| this.back_from_details(window, cx)),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w_0()
                        .child(div().font_semibold().child(slot_label(self.artwork.slot)))
                        .child(quiet(heading, cx)),
                )
        } else {
            div()
                .flex()
                .flex_col()
                .gap_1()
                .px_4()
                .py_3()
                .border_b_1()
                .border_color(cx.theme().border)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .justify_between()
                        .child(div().min_w_0().text_base().font_semibold().child(heading))
                        .child(
                            Button::new("close-game-details")
                                .icon(IconName::X)
                                .tooltip("Close details")
                                .accessibility_label("Close details")
                                .ghost()
                                .track_focus(&self.details_focus)
                                .disabled(self.is_busy())
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.close_game_details(window, cx)
                                })),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .flex_wrap()
                        .gap_2()
                        .child(self.store_label(product, cx))
                        .child(quiet(steam_status, cx)),
                )
        };
        let show_feedback = full_width && self.page == Page::Library;
        let content = if self.artwork.editing {
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .p_4()
                .gap_3()
                .child(self.picker_current_artwork(cx))
                .child(self.picker_gallery(width, cx))
        } else if self.artwork.details_tab == DetailsTab::Stores {
            let panel = Self::panel("details-stores").p_4().gap_3().child(
                div()
                    .w_full()
                    .max_w(px(480.))
                    .children(self.render_game_copies(product, cx)),
            );
            Self::scroll_panel(panel, &self.artwork_scroll, "Game stores", true, cx)
        } else {
            let tile = |slot, width, height| {
                self.detail_tile(&product.id, slot, width, height, window, cx)
            };
            let panel = Self::panel("details-content")
                .p_4()
                .gap_3()
                .child(
                    div()
                        .flex()
                        .gap(px(gap))
                        .items_start()
                        .child(tile(ArtworkSlot::Portrait, portrait, portrait * 1.5))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(gap))
                                .child(tile(ArtworkSlot::Landscape, wide, wide_stack * 0.59))
                                .child(tile(ArtworkSlot::Hero, wide, wide_stack * 0.41)),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(tile(ArtworkSlot::Logo, width - icons - gap, icons))
                        .child(tile(ArtworkSlot::Icon, icons, icons)),
                )
                .child(self.match_controls(cx))
                .children(
                    self.artwork
                        .details_error
                        .as_ref()
                        .map(|error| notice(error.clone(), true, cx)),
                );
            Self::scroll_panel(panel, &self.artwork_scroll, "Game details", true, cx)
        };
        div()
            .flex()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .flex_col()
            .child(header)
            .children((!self.artwork.editing).then(|| self.details_tabs(cx)))
            .child(content)
            .children(self.artwork.editing.then(|| self.picker_footer(cx)))
            .children(show_feedback.then(|| self.library_notice(cx)).flatten())
            .children(
                show_feedback
                    .then(|| {
                        let progress = self.artwork_publication_progress(cx);
                        div()
                            .flex_shrink_0()
                            .border_t_1()
                            .border_color(cx.theme().border)
                            .px_4()
                            .py_2()
                            .children(
                                self.busy
                                    .filter(|_| progress.is_none())
                                    .map(|busy| live_status("details-progress", busy, cx)),
                            )
                            .children(progress)
                            .children(
                                self.status.as_ref().map(|status| {
                                    live_status("details-result", status.clone(), cx)
                                }),
                            )
                    })
                    .filter(|_| self.busy.is_some() || self.status.is_some()),
            )
    }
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
        .rounded_md()
        .bg(Palette::read(cx).raised)
        .flex()
        .items_center()
        .justify_center()
        .overflow_hidden();
    match image {
        Some(image) => box_style.child(img(image).size_full().rounded_md().object_fit(fit)),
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
