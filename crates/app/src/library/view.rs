use gpui_kit::assets::IconName;
use gpui_kit::base::{
    Button as BareButton, Checkbox as SelectionCheckbox, CheckboxIndicator, CheckboxState,
    Scrollbar, ScrollbarMode,
};
use gpui_kit::component::{
    Disableable, Icon, Sizable,
    button::{Button, ButtonVariants},
    tooltip::Tooltip,
};
use gpui_kit::{
    AnyElement, ClickEvent, Context, Div, FocusHandle, InteractiveElement, IntoElement,
    KeyDownEvent, KeyboardButton, ParentElement, Pixels, Role, ScrollStrategy,
    StatefulInteractiveElement, Styled, UniformListScrollHandle, Window, black, div, point, px,
    uniform_list, white,
};
use sync2steam_core::{Product, StoreProductId};
use sync2steam_steam::ArtworkSlot;

use crate::desktop::shell::{DETAILS_WIDTH, Desktop, INLINE_DETAILS_MIN_WIDTH, Palette, quiet};

use super::{
    grid::{CARD_GAP, GridLayout, grid_metrics},
    list::LIST_ROW_HEIGHT,
    model::{Filter, ShortcutIntent, SteamFilter},
};

const LIBRARY_PADDING: f32 = 16.;
const SCROLL_GUTTER: f32 = 16.;

fn library_content_width(width: Pixels) -> Pixels {
    (width - px(2. * LIBRARY_PADDING)).max(px(0.))
}

pub(crate) struct GameFocus {
    pub(super) details: FocusHandle,
    checkbox: FocusHandle,
}

impl GameFocus {
    fn is_focused(&self, window: &Window) -> bool {
        self.details.is_focused(window) || self.checkbox.is_focused(window)
    }
}

fn adjacent_game(index: usize, total: usize, columns: usize, key: &str) -> Option<usize> {
    let last = total.checked_sub(1)?;
    match key {
        "up" => index.checked_sub(columns),
        "down" if index / columns < last / columns => Some((index + columns).min(last)),
        "left" if columns > 1 && !index.is_multiple_of(columns) => Some(index - 1),
        "right" if columns > 1 && !(index + 1).is_multiple_of(columns) && index < last => {
            Some(index + 1)
        }
        "home" => Some(0),
        "end" => Some(last),
        _ => None,
    }
}

fn notice_scroll_rows(notice_height: Pixels, row_height: Pixels) -> usize {
    (notice_height / row_height).ceil() as usize
}

fn scroll_to_result(
    scroll: &UniformListScrollHandle,
    row: usize,
    row_height: Pixels,
    notice_height: Pixels,
) {
    let state = scroll.0.borrow();
    let viewport = state.last_item_size.map(|size| size.item.height);
    let offset = state.base_handle.offset();
    drop(state);
    let usable_height = viewport.map(|height| height - notice_height);
    let top = row_height * row;
    let bottom = top + row_height;
    if usable_height.is_some_and(|height| row_height > height) {
        // An oversized card cannot fit. Keep its top edge and checkbox in view.
        scroll.scroll_to_item_strict(row, ScrollStrategy::Top);
    } else if let Some(height) = usable_height
        .filter(|&height| notice_height > px(0.) && top >= -offset.y && bottom > height - offset.y)
    {
        let mut state = scroll.0.borrow_mut();
        state.deferred_scroll_to_item = None;
        state
            .base_handle
            .set_offset(point(offset.x, height - bottom));
    } else {
        scroll.scroll_to_item(row, ScrollStrategy::Nearest);
    }
}

impl Desktop {
    pub(crate) fn refresh_library_managed_status(&mut self, verified: bool) {
        let destination = self
            .valid_account()
            .map(|account| (self.settings.steam_root.clone(), account));
        let managed = verified.then(|| {
            self.managed
                .iter()
                .map(|entry| (entry.source_id.clone(), ShortcutIntent::from(entry)))
                .collect()
        });
        if self.library.destination != destination {
            self.footer.clear_outcome();
        }
        if self.library.update_destination(destination, managed) && !self.shortcut_apply_active {
            self.error = Some(
                "Your Steam shortcut or profile changed. Select the affected games again.".into(),
            );
            self.footer.clear_outcome();
        }
        if let Some(snapshot) = &self.snapshot {
            self.library.project(&snapshot.products);
        }
    }

    pub(crate) fn added_to_steam(&self, id: &StoreProductId) -> Option<bool> {
        self.library.added_to_steam(id)
    }

    pub fn update_library_projection(&mut self, cx: &mut Context<Self>) {
        if let Some(snapshot) = &self.snapshot {
            self.library.project(&snapshot.products);
        }
        self.library_scroll
            .scroll_to_item_strict(0, ScrollStrategy::Top);
        self.grid_scroll
            .scroll_to_item_strict(0, ScrollStrategy::Top);
        self.pending_game_focus = None;
        cx.notify();
    }

    fn library_index(&self, id: &StoreProductId) -> Option<usize> {
        let snapshot = self.snapshot.as_ref()?;
        self.library
            .rows
            .iter()
            .position(|&row| snapshot.products[row].id == *id)
    }

    pub(super) fn move_game_focus(
        &mut self,
        from: &StoreProductId,
        columns: usize,
        event: &KeyDownEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let key = event.keystroke.key.as_str();
        if self.is_busy()
            || event.keystroke.modifiers != Default::default()
            || !matches!(key, "up" | "down" | "home" | "end" | "left" | "right")
            || (!self.grid && matches!(key, "left" | "right"))
        {
            return;
        }
        cx.stop_propagation();
        let Some(snapshot) = &self.snapshot else {
            return;
        };
        let Some(current) = self.library_index(from) else {
            return;
        };
        let Some(next) = adjacent_game(current, self.library.rows.len(), columns, key) else {
            return;
        };
        let id = snapshot.products[self.library.rows[next]].id.clone();
        self.focus_library_game(id, window, cx);
    }

    fn select_game(
        &mut self,
        id: &StoreProductId,
        checked: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let removed_focus = (self.library.added_to_steam(id) == Some(checked)
            && self.library.selected_only
            && self
                .game_focus
                .get(id)
                .is_some_and(|focus| focus.is_focused(window)))
        .then(|| self.library_index(id))
        .flatten();
        if self.is_busy() {
            return;
        }
        self.clear_footer_success(cx);
        self.library.set_checked(id, checked);
        if self.library.selected_only {
            self.update_library_projection(cx);
        }
        if let Some(index) = removed_focus {
            if let Some(id) = self.snapshot.as_ref().and_then(|snapshot| {
                let index = index.min(self.library.rows.len().saturating_sub(1));
                self.library
                    .rows
                    .get(index)
                    .map(|&row| snapshot.products[row].id.clone())
            }) {
                self.focus_library_game(id, window, cx);
            } else {
                self.search.update(cx, |input, cx| input.focus(window, cx));
            }
        }
        cx.notify();
    }

    fn current_library_width(&self, window: &Window) -> Pixels {
        let width = window.viewport_size().width;
        if width >= px(INLINE_DETAILS_MIN_WIDTH) && self.current_product().is_some() {
            width - px(DETAILS_WIDTH)
        } else {
            width
        }
    }

    fn focus_library_game(&mut self, id: StoreProductId, window: &Window, cx: &mut Context<Self>) {
        if self.reveal_library_game(&id, self.current_library_width(window)) {
            self.pending_game_focus = Some(id);
            cx.notify();
        }
    }

    pub(crate) fn reveal_focused_result(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if window.last_input_was_keyboard()
            && let Some((id, _)) = self
                .game_focus
                .iter()
                .find(|(_, focus)| focus.is_focused(window))
            && self.reveal_library_game(id, self.current_library_width(window))
        {
            cx.notify();
        }
    }

    pub(crate) fn reveal_library_game(&self, id: &StoreProductId, width: Pixels) -> bool {
        let Some(index) = self.library_index(id) else {
            return false;
        };
        if self.grid {
            let (columns, card_width) = grid_metrics(f32::from(library_content_width(width)));
            scroll_to_result(
                &self.grid_scroll,
                index / columns,
                self.grid_row_height(card_width),
                self.library_notice_height,
            );
        } else {
            scroll_to_result(
                &self.library_scroll,
                index,
                px(LIST_ROW_HEIGHT),
                self.library_notice_height,
            );
        }
        true
    }

    pub(super) fn inspect_button(
        &self,
        product: &Product,
        tab_stop: bool,
        cx: &Context<Self>,
    ) -> BareButton {
        let id = product.id.clone();
        BareButton::new("game-details")
            .track_focus(&self.game_focus[&id].details)
            .tab_stop(tab_stop)
            .accessibility_label(format!(
                "Details for {}, {}, {}, {}",
                product.title,
                self.displayed_stores(product).into_iter().flatten().map(store_name).collect::<Vec<_>>().join(" and "),
                self.library.installation(product),
                added_label(self.added_to_steam(&id)),
            ))
            .disabled(self.is_busy())
            .on_click(cx.listener(move |this, event, window, cx| {
                if matches!(event, ClickEvent::Keyboard(click) if click.button == KeyboardButton::Space) {
                    let selected = !this.library.checked(&id);
                    this.select_game(&id, selected, window, cx);
                } else {
                    this.open_game_details(&id, window, cx);
                }
            }))
    }

    pub(super) fn game_checkbox(
        &self,
        product: &Product,
        on_cover: bool,
        tab_stop: bool,
        cx: &Context<Self>,
    ) -> SelectionCheckbox {
        let colors = Palette::read(cx);
        let id = product.id.clone();
        let selected = self.library.checked(&id);
        let intent = self.library.intent(&id);
        let disabled = self.is_busy() || intent.is_none();
        let action = match intent {
            Some(_) => "Include in Steam",
            None => "Select",
        };
        let view = cx.entity().downgrade();
        let (size, radius, edge, fill, focus) = if on_cover {
            (
                22.,
                6.,
                white().opacity(0.76),
                black().opacity(0.76),
                white(),
            )
        } else {
            (
                16.,
                4.,
                colors.text.opacity(0.55),
                colors.surface,
                colors.ring,
            )
        };
        let hover = if on_cover {
            white().opacity(0.18)
        } else {
            colors.accent.opacity(0.10)
        };
        let indicator = CheckboxIndicator::new()
            .size(px(size))
            .rounded(px(radius))
            .border_1()
            .border_color(edge)
            .bg(fill)
            .flex()
            .items_center()
            .justify_center()
            .checked(selected)
            .disabled(disabled)
            .styles(|style| {
                style
                    .checked(|style| style.bg(colors.accent).border_color(colors.accent))
                    .disabled(|style| style.opacity(0.55))
            })
            .children(selected.then(|| {
                Icon::new(IconName::Check)
                    .size(px(if on_cover { 16. } else { 12. }))
                    .text_color(colors.accent_text)
            }));
        let checkbox = SelectionCheckbox::new("game-selection")
            .track_focus(&self.game_focus[&id].checkbox)
            .tab_stop(tab_stop)
            .size(px(32.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(8.))
            .focus_visible(|style| {
                style
                    .bg(if on_cover {
                        black().opacity(0.72)
                    } else {
                        hover
                    })
                    .border_1()
                    .border_color(focus)
            })
            .checked(selected)
            .disabled(disabled)
            .accessibility_label(format!("{action}: {}", product.title))
            .on_change(move |state, _, window, cx| {
                let _ = view.update(cx, |this, cx| {
                    this.select_game(&id, state == CheckboxState::Checked, window, cx);
                });
            })
            .child(if on_cover {
                indicator.shadow_sm()
            } else {
                indicator
            });
        if disabled {
            checkbox
        } else {
            checkbox.hover(|style| style.bg(hover))
        }
    }

    fn games_view(&self, width: Pixels, cx: &Context<Self>) -> AnyElement {
        if self.library.rows.is_empty() {
            let has_library = self
                .snapshot
                .as_ref()
                .is_some_and(|snapshot| !snapshot.products.is_empty());
            let text = if self.is_busy() && self.snapshot.is_none() {
                "Reading your library…"
            } else if has_library {
                "No games match your search and filters."
            } else {
                "No games found. Check Settings → Stores."
            };
            return div()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_2()
                .child(quiet(text, cx))
                .children((has_library && !self.is_busy()).then(|| {
                    Button::new("clear-library-filters")
                        .small()
                        .ghost()
                        .label("Reset search and filters")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.library.stores.clear();
                            this.library.filter = Filter::All;
                            this.library.steam_filter = SteamFilter::All;
                            this.library.query.clear();
                            this.library.selected_only = false;
                            this.search.update(cx, |input, cx| {
                                input.set_value("", window, cx);
                                input.focus(window, cx);
                            });
                            this.update_library_projection(cx);
                        }))
                }))
                .into_any_element();
        }
        let entity = cx.entity();
        let grid = self.grid;
        let (columns, card_width) = if grid {
            grid_metrics(f32::from(width))
        } else {
            (1, 0.)
        };
        let game_rows = self.library.rows.len().div_ceil(columns);
        let row_height = if grid {
            self.grid_row_height(card_width)
        } else {
            px(LIST_ROW_HEIGHT)
        };
        // The notice overlays live rows. Add enough scroll space to bring the last row above it.
        let trailing_rows = notice_scroll_rows(self.library_notice_height, row_height);
        let scroll = if grid {
            &self.grid_scroll
        } else {
            &self.library_scroll
        };
        let list = uniform_list(
            if grid { "library-grid" } else { "library-list" },
            game_rows + trailing_rows,
            move |range, window, cx| {
                if range.is_empty() {
                    return Vec::new();
                }
                entity.update(cx, |this, cx| {
                    let Some(snapshot) = &this.snapshot else {
                        return Vec::new();
                    };
                    let products = &snapshot.products;
                    let visible = (range.start * columns).min(this.library.rows.len())
                        ..(range.end * columns).min(this.library.rows.len());
                    let needed = this.library.rows[visible.clone()]
                        .iter()
                        .map(|&index| products[index].id.clone())
                        .collect::<Vec<_>>();
                    for id in &needed {
                        this.game_focus
                            .entry(id.clone())
                            .or_insert_with(|| GameFocus {
                                details: cx.focus_handle(),
                                checkbox: cx.focus_handle(),
                            });
                    }
                    let pending = this
                        .pending_game_focus
                        .as_ref()
                        .filter(|id| needed.contains(id));
                    let focused = needed
                        .iter()
                        .find(|id| this.game_focus[*id].is_focused(window));
                    if let Some(game) = pending.or(focused) {
                        this.library_tab_game = Some(game.clone());
                    }
                    // Only one game's controls are in the Tab sequence. Arrow keys move
                    // that pair across the virtualized collection, including offscreen games.
                    let tab_game = this
                        .library_tab_game
                        .as_ref()
                        .filter(|id| needed.contains(id))
                        .or_else(|| needed.first())
                        .cloned();
                    if let Some(pending) = pending {
                        let focus = this.game_focus[pending].details.clone();
                        this.pending_game_focus = None;
                        window.defer(cx, move |window, cx| window.focus(&focus, cx));
                    }
                    let artwork = this.library.rows[visible]
                        .iter()
                        .map(|&index| {
                            let product = &products[index];
                            (product.id.clone(), product.title.clone())
                        })
                        .collect();
                    let slot = if grid {
                        ArtworkSlot::Portrait
                    } else {
                        ArtworkSlot::Icon
                    };
                    this.defer_library_art(slot, artwork, window, cx);
                    let snapshot = this
                        .snapshot
                        .clone()
                        .expect("visible products require snapshot");
                    range
                        .map(|row| {
                            if row >= game_rows {
                                return div().h(row_height).into_any_element();
                            }
                            let indices = &this.library.rows
                                [row * columns..((row + 1) * columns).min(this.library.rows.len())];
                            let products = &snapshot.products;
                            if grid {
                                div()
                                    .flex()
                                    .gap(px(CARD_GAP))
                                    .pb(px(CARD_GAP))
                                    .children(indices.iter().map(|&index| {
                                        let product = &products[index];
                                        this.game_card(
                                            product,
                                            GridLayout {
                                                columns,
                                                width: card_width,
                                            },
                                            tab_game.as_ref() == Some(&product.id),
                                            window,
                                            cx,
                                        )
                                    }))
                                    .into_any_element()
                            } else {
                                let product = &products[indices[0]];
                                this.library_row(
                                    product,
                                    width,
                                    tab_game.as_ref() == Some(&product.id),
                                    cx,
                                )
                            }
                        })
                        .collect::<Vec<_>>()
                })
            },
        )
        .track_scroll(scroll)
        // The inset scrolls with the rows. The list still clips at the toolbar edge.
        .pt_3()
        .size_full();
        div()
            .flex()
            .size_full()
            .track_focus(&self.library_results_focus)
            .child(div().flex_1().min_w_0().h_full().child(list))
            .child(
                div()
                    .relative()
                    .w(px(SCROLL_GUTTER))
                    .h_full()
                    .flex_shrink_0()
                    .child(
                        Scrollbar::vertical(scroll)
                            .viewport_from_layout()
                            .mode(ScrollbarMode::Always),
                    ),
            )
            .into_any_element()
    }

    pub fn render_library(
        &mut self,
        width: Pixels,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let colors = Palette::read(cx);
        let viewport_width = library_content_width(width);
        let notice = self.library_notice(cx);
        if notice.is_none() {
            self.library_notice_height = px(0.);
        }
        let view = cx.entity().downgrade();
        div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .bg(colors.background)
                    .pl(px(LIBRARY_PADDING))
                    .pr(px(LIBRARY_PADDING - SCROLL_GUTTER))
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_h_0()
                            .child(self.games_view(viewport_width, cx))
                            .children(notice.map(|notice| {
                                div()
                                    .absolute()
                                    .left(px(-LIBRARY_PADDING))
                                    .right(px(SCROLL_GUTTER))
                                    .bottom_0()
                                    .child(notice)
                                    .on_children_prepainted(move |bounds, _, cx| {
                                        if let Some(bounds) = bounds.first() {
                                            let _ = view.update(cx, |this, cx| {
                                                if this.library_notice_height != bounds.size.height
                                                {
                                                    this.library_notice_height = bounds.size.height;
                                                    cx.notify();
                                                }
                                            });
                                        }
                                    })
                            })),
                    ),
            )
            .child(self.library_footer(window, cx))
    }

    fn library_footer(&mut self, window: &Window, cx: &mut Context<Self>) -> Div {
        let colors = Palette::read(cx);
        let visible_selected = self.snapshot.as_ref().map_or(0, |snapshot| {
            self.library
                .rows
                .iter()
                .filter(|&&index| {
                    self.library
                        .selected
                        .contains_key(&snapshot.products[index].id)
                })
                .count()
        });
        let selected = self.library.selected.len();
        let hidden = selected.saturating_sub(visible_selected);
        let busy = self.is_busy();
        let status = self.render_footer_status(hidden, window, cx);
        div()
            .flex()
            .flex_wrap()
            .flex_shrink_0()
            .items_center()
            .gap_2()
            .px(px(LIBRARY_PADDING))
            .py_2()
            .min_h(px(48.))
            .bg(self.chrome_fill(&colors))
            .border_t_1()
            .border_color(colors.line)
            .child(status)
            .children((hidden > 0 || self.library.selected_only).then(|| {
                self.chrome_button(Button::new("show-selected"))
                    .small()
                    .label(if self.library.selected_only {
                        "Show results"
                    } else {
                        "Show selected"
                    })
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.library.selected_only = !this.library.selected_only;
                        this.update_library_projection(cx);
                    }))
            }))
            .child(
                self.chrome_button(Button::new("select-all"))
                    .small()
                    .label("Add results")
                    .disabled(
                        busy || self.library.managed.is_none()
                            || self.snapshot.as_ref().is_none_or(|snapshot| {
                                self.library.rows.iter().all(|&index| {
                                    self.library.checked(&snapshot.products[index].id)
                                        || self.library.added_to_steam(&snapshot.products[index].id)
                                            != Some(false)
                                })
                            }),
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.clear_footer_success(cx);
                        if let Some(snapshot) = &this.snapshot {
                            let ids: Vec<_> = this
                                .library
                                .rows
                                .iter()
                                .map(|&index| snapshot.products[index].id.clone())
                                .collect();
                            for id in ids {
                                if this.library.added_to_steam(&id) == Some(false) {
                                    this.library.set_checked(&id, true);
                                }
                            }
                        }
                        cx.notify();
                    })),
            )
            .child(
                self.chrome_button(Button::new("select-none"))
                    .small()
                    .label("Clear")
                    .accessibility_label("Clear selection")
                    .disabled(busy || selected == 0)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.library.selected.clear();
                        this.clear_footer_success(cx);
                        if this.library.selected_only {
                            this.library.selected_only = false;
                            this.update_library_projection(cx);
                        }
                        cx.notify();
                    })),
            )
            .children(
                (selected > 0 && self.restart_note_shown())
                    .then(|| quiet("Steam will restart", cx)),
            )
            .child(
                Button::new("apply-shortcuts")
                    .small()
                    .primary()
                    .label("Apply")
                    .track_focus(&self.apply_focus)
                    .disabled(!self.can_apply_shortcuts())
                    .on_click(
                        cx.listener(|this, _, window, cx| {
                            this.apply_selected_shortcuts(window, cx)
                        }),
                    ),
            )
    }
}

pub(crate) fn store_name(store: &str) -> &str {
    super::stores::STORES
        .iter()
        .find(|entry| entry.key == store)
        .map_or(store, |entry| entry.name)
}

pub(super) fn installed_check() -> impl IntoElement {
    const LABEL: &str = "Downloaded";
    div()
        .id("installation-check")
        .flex()
        .role(Role::Image)
        .aria_label(LABEL)
        .tooltip(|window, cx| Tooltip::new(LABEL).build(window, cx))
        .child(Icon::new(IconName::Download).size(px(14.)))
}

fn added_label(added: Option<bool>) -> &'static str {
    match added {
        Some(true) => "Added to Steam",
        Some(false) => "Not added to Steam",
        None => "Steam status unavailable",
    }
}

#[cfg(test)]
mod tests {
    use super::super::grid::MIN_CARD_WIDTH;
    use super::{
        CARD_GAP, UniformListScrollHandle, adjacent_game, grid_metrics, notice_scroll_rows, px,
        scroll_to_result,
    };

    #[test]
    fn floating_notice_adds_enough_scroll_space_for_the_last_game() {
        assert_eq!(notice_scroll_rows(px(0.), px(44.)), 0);
        assert_eq!(notice_scroll_rows(px(88.), px(44.)), 2);
        assert_eq!(notice_scroll_rows(px(89.), px(44.)), 3);
        assert_eq!(notice_scroll_rows(px(89.), px(252.)), 1);
    }

    #[test]
    fn keyboard_scroll_places_the_entire_card_just_above_the_notice() {
        let scroll = UniformListScrollHandle::new();
        scroll
            .0
            .borrow_mut()
            .last_item_size
            .get_or_insert_default()
            .item
            .height = px(400.);
        scroll_to_result(&scroll, 1, px(300.), px(90.));
        assert_eq!(scroll.0.borrow().base_handle.offset().y, px(-290.));
    }

    #[test]
    fn grid_arrows_respect_row_edges_and_reach_a_short_final_row() {
        assert_eq!(adjacent_game(4, 12, 5, "right"), None);
        assert_eq!(adjacent_game(5, 12, 5, "left"), None);
        assert_eq!(adjacent_game(9, 12, 5, "down"), Some(11));
        assert_eq!(adjacent_game(11, 12, 5, "down"), None);
        assert_eq!(adjacent_game(11, 12, 5, "up"), Some(6));
        assert_eq!(adjacent_game(6, 12, 5, "home"), Some(0));
        assert_eq!(adjacent_game(6, 12, 5, "end"), Some(11));
    }

    #[test]
    fn grid_columns_fit_the_width_left_after_padding_and_scrollbar() {
        for width in [318., 467.5, 468., 654., 668.5, 1068.] {
            let (columns, card_width) = grid_metrics(width);
            let filled = columns as f32 * card_width + (columns - 1) as f32 * CARD_GAP;
            assert!((filled - width).abs() < 0.01);
            assert!(card_width >= MIN_CARD_WIDTH);
        }
        assert_eq!(grid_metrics(467.5).0, 2);
        assert_eq!(grid_metrics(468.).0, 3);
    }
}
