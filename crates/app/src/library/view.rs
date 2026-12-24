use std::ops::Range;

use gpui_kit::assets::IconName;
use gpui_kit::base::{Scrollbar, ScrollbarMode, StyledExt};
use gpui_kit::component::Icon;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, Context, Div, InteractiveElement, IntoElement, KeyDownEvent, ParentElement, Pixels,
    Role, ScrollStrategy, Stateful, StatefulInteractiveElement, Styled, Toggled,
    UniformListScrollHandle, Window, div, point, px, uniform_list,
};
use sync2steam_core::{Product, StoreProductId};
use sync2steam_steam::ArtworkSlot;

use crate::desktop::{
    design::{CONTROL, GAP, INSET, Tokens, begin_frame, keyboard, ring},
    shell::{Desktop, Palette},
};

use super::{
    grid::GridLayout,
    list::ROW_HEIGHT,
    model::{Filter, ShortcutIntent, management_status},
};

const SCROLL_GUTTER: f32 = 12.;
const NOTICE_WIDTH: f32 = 472.;
pub(crate) const MANAGED_SHORTCUT_HINT: &str = "This Steam shortcut is managed by Sync2Steam.";

#[derive(Default)]
pub(crate) struct Roving {
    id: Option<StoreProductId>,
    index: usize,
    layout: Option<ResultsLayout>,
    reflow_anchor: Option<(ScrollAnchor, Pixels)>,
    hidden_focus: Option<gpui_kit::FocusHandle>,
}

impl Roving {
    fn reconcile(&mut self, rows: usize, id_at: impl Fn(usize) -> Option<StoreProductId>) -> bool {
        let Some(last) = rows.checked_sub(1) else {
            return false;
        };
        let previous = (self.index, self.id.clone());
        let index = if self.id.is_some() && id_at(self.index) != self.id {
            (0..rows)
                .find(|&index| id_at(index) == self.id)
                .unwrap_or(self.index.min(last))
        } else {
            self.index.min(last)
        };
        self.index = index;
        self.id = id_at(index);
        previous != (self.index, self.id.clone())
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct ResultsLayout {
    grid: Option<GridLayout>,
    row_height: Pixels,
}

impl ResultsLayout {
    fn new(grid: Option<GridLayout>, snap: impl Fn(Pixels) -> Pixels) -> Self {
        Self {
            grid,
            // UniformList measures the row's device-pixel-snapped outer bounds.
            row_height: snap(grid.map_or(px(ROW_HEIGHT), |grid| grid.row_height)),
        }
    }

    fn columns(self) -> usize {
        self.grid.map_or(1, |grid| grid.columns)
    }

    fn row_height(self) -> Pixels {
        self.row_height
    }

    fn slot(self) -> ArtworkSlot {
        if self.grid.is_some() {
            ArtworkSlot::Portrait
        } else {
            ArtworkSlot::Icon
        }
    }
}

#[derive(Clone, Copy)]
struct ScrollAnchor {
    index: usize,
    row_fraction: f32,
}

impl ScrollAnchor {
    fn capture(top: Pixels, layout: ResultsLayout, count: usize) -> Option<Self> {
        let last_row = count.checked_sub(1)? / layout.columns();
        let position = top.max(px(0.)) / layout.row_height();
        let row = (position as usize).min(last_row);
        let row_fraction = position - row as f32;
        Some(Self {
            index: row * layout.columns(),
            row_fraction: if row_fraction < 1. { row_fraction } else { 0. },
        })
    }

    #[cfg(test)]
    fn top(self, layout: ResultsLayout) -> Pixels {
        layout.row_height() * (self.index / layout.columns())
            + layout.row_height() * self.row_fraction
    }
}

pub(super) struct ResultItem<'a> {
    pub product: &'a Product,
    pub index: usize,
}

fn move_index(
    index: usize,
    count: usize,
    columns: usize,
    page_rows: usize,
    key: &str,
) -> Option<usize> {
    let last = count.checked_sub(1)?;
    let row = index / columns;
    let column = index % columns;
    let index = match key {
        "left" if column > 0 => index - 1,
        "right" if column + 1 < columns && index < last => index + 1,
        "left" | "right" => index,
        "up" if row > 0 => index - columns,
        "down" if row < last / columns => ((row + 1) * columns + column).min(last),
        "up" | "down" => index,
        "home" => 0,
        "end" => last,
        "pageup" => index.saturating_sub(page_rows.saturating_mul(columns)),
        "pagedown" => index.saturating_add(page_rows.saturating_mul(columns)),
        _ => return None,
    };
    Some(index.min(last))
}

fn reveal_offset(top: Pixels, height: Pixels, row: usize, row_height: Pixels) -> Pixels {
    let start = row_height * row;
    let end = start + row_height;
    if start < top || row_height > height {
        start
    } else {
        top.max(end - height)
    }
}

fn rows_for_notice(height: Pixels, row_height: Pixels) -> usize {
    (height.to_f64() / row_height.to_f64()).ceil() as usize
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
        self.restore_display_titles();
    }

    pub(crate) fn added_to_steam(&self, id: &StoreProductId) -> Option<bool> {
        self.library.added_to_steam(id)
    }

    pub fn update_library_projection(&mut self, cx: &mut Context<Self>) {
        if let Some(snapshot) = &self.snapshot {
            self.library.project(&snapshot.products);
        }
        cx.notify();
    }

    pub(crate) fn game_is_hidden(&self, id: &StoreProductId) -> bool {
        self.library.hidden_ids.contains(self.hidden_key(id))
    }

    fn hidden_key<'a>(&'a self, id: &'a StoreProductId) -> &'a str {
        let Some((anchor, link)) = self.library.copies.link_for(id.as_str()) else {
            return id.as_str();
        };
        if self
            .library
            .managed
            .as_ref()
            .is_some_and(|managed| managed.contains_key(&link.other))
            || !self.snapshot.as_ref().is_some_and(|snapshot| {
                snapshot
                    .products
                    .iter()
                    .any(|product| product.id.as_str() == anchor)
            })
        {
            return id.as_str();
        }
        anchor
    }

    pub(crate) fn game_toggle_hidden(
        &mut self,
        id: &StoreProductId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_busy()
            || !self
                .snapshot
                .as_ref()
                .is_some_and(|snapshot| snapshot.products.iter().any(|product| &product.id == id))
        {
            return;
        }
        if let Err(error) = self.save_hidden_toggle(id) {
            self.error = Some(error);
            cx.notify();
            return;
        }
        if let Some(index) = self.library_index(id) {
            self.roving.index = index;
            self.roving.id = Some(id.clone());
        }
        self.update_library_projection(cx);
        self.reconcile_roving();
        self.roving.reflow_anchor = None;
        if self.library.rows.is_empty() && self.library.hidden_total > 0 {
            self.focus_hidden_disclosure(window, cx);
        } else {
            window.focus(&self.library_results_focus, cx);
            if let Some(layout) = self.roving.layout.filter(|_| !self.library.rows.is_empty()) {
                self.reveal_result(self.roving.index, layout);
            }
        }
    }

    fn save_hidden_toggle(&mut self, id: &StoreProductId) -> Result<(), String> {
        let profile = self
            .valid_account()
            .ok_or("Choose a Steam profile first.")?;
        if self.library.destination.as_ref() != Some(&(self.settings.steam_root.clone(), profile)) {
            return Err("Refresh the selected profile before changing hidden games.".into());
        }
        if let Some(error) = &self.library.hidden_error {
            return Err(error.clone());
        }
        let key = self.hidden_key(id);
        let mut next = self.library.hidden_ids.clone();
        if !next.remove(key) {
            next.insert(key.to_owned());
        }
        if let Some(workspace) = self.workspace() {
            workspace.replace_hidden_games(
                &self.settings,
                profile,
                &self.library.hidden_ids,
                &next,
            )?;
        } else if !crate::desktop::fixture_enabled() && !cfg!(target_arch = "wasm32") {
            return Err("Library storage is unavailable.".into());
        }
        self.library.hidden_ids = next;
        Ok(())
    }

    fn hidden_header_row(&self, layout: ResultsLayout) -> Option<usize> {
        (self.library.hidden_total > 0)
            .then(|| self.library.visible_count.div_ceil(layout.columns()))
    }

    fn result_row(&self, index: usize, layout: ResultsLayout) -> usize {
        let columns = layout.columns();
        if let Some(header) = self.hidden_header_row(layout)
            && index >= self.library.visible_count
        {
            return header + 1 + (index - self.library.visible_count) / columns;
        }
        index / columns
    }

    fn result_row_count(&self, layout: ResultsLayout) -> usize {
        self.hidden_header_row(layout).map_or_else(
            || self.library.rows.len().div_ceil(layout.columns()),
            |header| {
                header
                    + 1
                    + (self.library.rows.len() - self.library.visible_count)
                        .div_ceil(layout.columns())
            },
        )
    }

    fn focus_hidden_disclosure(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(layout) = self.roving.layout else {
            return;
        };
        let Some(row) = self.hidden_header_row(layout) else {
            return;
        };
        self.results_scroll(layout)
            .scroll_to_item(row, ScrollStrategy::Nearest);
        let focus = self
            .roving
            .hidden_focus
            .get_or_insert_with(|| cx.focus_handle());
        window.focus(focus, cx);
        cx.notify();
    }

    fn reconcile_roving(&mut self) -> bool {
        let rows = &self.library.rows;
        let snapshot = self.snapshot.as_ref();
        self.roving.reconcile(rows.len(), |index| {
            let row = *rows.get(index)?;
            snapshot?.products.get(row).map(|game| game.id.clone())
        })
    }

    fn result_product(&self, index: usize) -> Option<&Product> {
        let row = *self.library.rows.get(index)?;
        self.snapshot.as_ref()?.products.get(row)
    }

    fn library_index(&self, id: &StoreProductId) -> Option<usize> {
        if self
            .result_product(self.roving.index)
            .is_some_and(|game| &game.id == id)
        {
            return Some(self.roving.index);
        }
        let snapshot = self.snapshot.as_ref()?;
        self.library
            .rows
            .iter()
            .position(|&row| &snapshot.products[row].id == id)
    }

    pub(super) fn is_active_result(&self, id: &StoreProductId) -> bool {
        self.roving.id.as_ref() == Some(id)
    }

    fn results_scroll(&self, layout: ResultsLayout) -> &UniformListScrollHandle {
        if layout.grid.is_some() {
            &self.grid_scroll
        } else {
            &self.library_scroll
        }
    }

    fn reveal_result(&self, index: usize, layout: ResultsLayout) {
        let handle = self.results_scroll(layout);
        let row = self.result_row(index, layout);
        let base = handle.0.borrow().base_handle.clone();
        let height = base.bounds().size.height;
        if height <= px(0.) {
            handle.scroll_to_item(row, ScrollStrategy::Nearest);
            return;
        }
        let available = (height - self.library_notice_height).max(px(1.));
        let offset = reveal_offset(-base.offset().y, available, row, layout.row_height());
        let total_rows = self.result_row_count(layout)
            + rows_for_notice(self.library_notice_height, layout.row_height());
        let max_offset = (layout.row_height() * total_rows - height).max(px(0.));
        base.set_offset(point(px(0.), -offset.min(max_offset)));
    }

    pub(crate) fn reveal_renamed_game(&mut self, id: &StoreProductId) {
        if let Some(index) = self.library_index(id) {
            self.roving.index = index;
            self.roving.id = Some(id.clone());
            if let Some(layout) = self.roving.layout {
                self.reveal_result(index, layout);
            }
        }
    }

    pub(crate) fn reveal_focused_result(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reconcile_roving();
        let _design_frame = begin_frame(window, self.high_contrast, cx);
        if keyboard(cx)
            && let Some(layout) = self.roving.layout.filter(|_| !self.library.rows.is_empty())
        {
            self.reveal_result(self.roving.index, layout);
            window.refresh();
            cx.notify();
        }
    }

    pub(crate) fn change_view(&mut self, grid: bool, _window: &mut Window, cx: &mut Context<Self>) {
        if self.grid == grid {
            return;
        }
        self.grid = grid;
        cx.notify();
    }

    fn reflow_results(&mut self, previous: ResultsLayout, layout: ResultsLayout) {
        if previous == layout {
            return;
        }
        let count = self.library.rows.len();
        let base = self.results_scroll(previous).0.borrow().base_handle.clone();
        let top = -base.offset().y;
        let capture = || {
            let columns = previous.columns();
            let mut anchor =
                ScrollAnchor::capture(top, previous, self.result_row_count(previous) * columns)?;
            if let Some(header) = self.hidden_header_row(previous) {
                let row = anchor.index / columns;
                if row >= header {
                    let visible = self.library.visible_count;
                    anchor.index = if row == header {
                        visible.min(count.checked_sub(1)?)
                    } else {
                        visible + (row - header - 1) * columns
                    };
                }
            }
            (anchor.index < count).then_some(anchor)
        };
        if previous.grid.is_some() != layout.grid.is_some() {
            let anchor = capture();
            self.roving.reflow_anchor = None;
            if let Some(anchor) = anchor {
                self.results_scroll(layout).scroll_to_item_strict(
                    self.result_row(anchor.index, layout),
                    ScrollStrategy::Top,
                );
            }
        } else if previous.columns() != layout.columns()
            || previous.row_height() != layout.row_height()
        {
            // Reuse the same product through successive resize frames, even if a
            // previous reflow moved it away from the first column. User scrolling
            // establishes a new anchor. GPUI clamps the offset to the new extent.
            let anchor = self
                .roving
                .reflow_anchor
                .filter(|(anchor, requested)| {
                    anchor.index < count
                        && (top - (*requested).min(base.max_offset().y)).abs() < px(0.01)
                })
                .map(|(anchor, _)| anchor)
                .or_else(capture);
            self.roving.reflow_anchor = anchor.map(|anchor| {
                let top = layout.row_height() * self.result_row(anchor.index, layout)
                    + layout.row_height() * anchor.row_fraction;
                base.set_offset(point(px(0.), -top));
                (anchor, top)
            });
        }
    }

    fn reveal_after_layout(&self, window: &Window, cx: &Context<Self>) {
        let view = cx.entity().downgrade();
        window.on_next_frame(move |window, cx| {
            let _ = view.update(cx, |this, cx| {
                if !this.library_results_focus.is_focused(window) {
                    return;
                }
                this.reveal_focused_result(window, cx);
            });
        });
    }

    fn activate_result(
        &mut self,
        id: &StoreProductId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_busy() {
            return;
        }
        if let Some(index) = self.library_index(id) {
            self.roving.index = index;
            self.roving.id = Some(id.clone());
            self.open_game_details(id, window, cx);
            window.focus(&self.library_results_focus, cx);
            cx.notify();
        }
    }

    pub(super) fn toggle_result(
        &mut self,
        id: &StoreProductId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_busy() || self.library.added_to_steam(id).is_none() {
            return;
        }
        if let Some(index) = self.library_index(id) {
            self.roving.index = index;
            self.roving.id = Some(id.clone());
        }
        window.focus(&self.library_results_focus, cx);
        self.clear_footer_success(cx);
        let checked = !self.library.checked(id);
        self.library.set_checked(id, checked);
        if checked && self.library.added_to_steam(id) == Some(true) {
            self.restore_display_titles();
        }
        self.invalidate_preview();
        if self.library.selected_only {
            self.update_library_projection(cx);
        }
        cx.notify();
    }

    fn result_menu_position(&self, index: usize, layout: ResultsLayout) -> gpui_kit::Point<Pixels> {
        let handle = self.results_scroll(layout).0.borrow();
        let base = &handle.base_handle;
        let bounds = base.bounds();
        let group_index = if index >= self.library.visible_count {
            index - self.library.visible_count
        } else {
            index
        };
        let column = group_index % layout.columns();
        let row = self.result_row(index, layout);
        point(
            bounds.origin.x + bounds.size.width / layout.columns() as f32 * (column as f32 + 0.5),
            bounds.origin.y + base.offset().y + layout.row_height() * (row as f32 + 0.5),
        )
    }

    #[cfg(all(windows, test, debug_assertions))]
    pub(crate) fn fixture_menu_result(
        &self,
        index: usize,
    ) -> (StoreProductId, gpui_kit::Point<Pixels>) {
        let result = self.result_product(index).expect("fixture result");
        let layout = self.roving.layout.expect("rendered library layout");
        (result.id.clone(), self.result_menu_position(index, layout))
    }

    fn results_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_busy() {
            return;
        }
        let Some(layout) = self.roving.layout else {
            return;
        };
        let key = event.keystroke.key.as_str();
        self.reconcile_roving();
        if self
            .roving
            .hidden_focus
            .as_ref()
            .is_some_and(|focus| focus.is_focused(window))
        {
            return;
        }
        let m = event.keystroke.modifiers;
        if let Some(id) = self
            .result_product(self.roving.index)
            .map(|game| game.id.clone())
            && !m.alt
            && !m.platform
            && matches!(
                (key, m.control, m.shift),
                ("h", true, false)
                    | ("f2" | "menu" | "contextmenu", false, false)
                    | ("f10", false, true)
            )
        {
            if !event.is_held {
                self.reveal_result(self.roving.index, layout);
                match key {
                    "h" => self.game_toggle_hidden(&id, window, cx),
                    "f2" => self.begin_rename(&id, window, cx),
                    _ => {
                        let position = self.result_menu_position(self.roving.index, layout);
                        self.open_game_menu(&id, position, window, cx);
                    }
                }
            }
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        if m.modified() {
            return;
        }
        let visible = self.library.visible_count;
        let index = self.roving.index;
        let columns = layout.columns();
        if self.library.hidden_total > 0
            && match key {
                "down" => {
                    self.library.rows.is_empty()
                        || (index < visible
                            && visible - index <= columns
                            && self.result_row(index, layout) + 1 == visible.div_ceil(columns))
                }
                "up" => index >= visible && index - visible < columns,
                _ => false,
            }
        {
            self.focus_hidden_disclosure(window, cx);
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        let Some(id) = self
            .result_product(self.roving.index)
            .map(|game| game.id.clone())
        else {
            return;
        };
        if layout.grid.is_none() && matches!(key, "left" | "right") {
            return;
        }
        match key {
            "space" if !event.is_held => {
                self.reveal_result(self.roving.index, layout);
                self.toggle_result(&id, window, cx);
            }
            "enter" if !event.is_held => self.activate_result(&id, window, cx),
            "space" | "enter" => {}
            _ => {
                let height = self
                    .results_scroll(layout)
                    .0
                    .borrow()
                    .base_handle
                    .bounds()
                    .size
                    .height
                    - self.library_notice_height;
                let page_rows = (height.to_f64() / layout.row_height().to_f64()).floor() as usize;
                let (start, end) = match key {
                    "left" | "right" | "up" | "down" if index < visible => (0, visible),
                    "left" | "right" | "up" | "down" => (visible, self.library.rows.len()),
                    _ => (0, self.library.rows.len()),
                };
                let Some(index) =
                    move_index(index - start, end - start, columns, page_rows.max(1), key)
                        .map(|index| start + index)
                else {
                    return;
                };
                if let Some(id) = self.result_product(index).map(|game| game.id.clone()) {
                    self.roving.index = index;
                    self.roving.id = Some(id);
                    self.reveal_result(index, layout);
                    cx.notify();
                }
            }
        }
        window.prevent_default();
        cx.stop_propagation();
    }

    pub(crate) fn result_steam_status(&self, id: &StoreProductId) -> &'static str {
        match self.library.selected.get(id) {
            Some(ShortcutIntent::Add) => "Pending addition",
            Some(ShortcutIntent::Remove { .. }) => "Pending removal",
            Some(ShortcutIntent::Rename { .. }) => "Pending rename",
            None => management_status(self.added_to_steam(id)),
        }
    }

    pub(super) fn pending_result_icon(&self, id: &StoreProductId) -> Option<Icon> {
        let icon = match self.library.selected.get(id)? {
            ShortcutIntent::Add => IconName::CirclePlus,
            ShortcutIntent::Remove { .. } => IconName::CircleMinus,
            ShortcutIntent::Rename { .. } => IconName::Pencil,
        };
        Some(Icon::new(icon).size(px(16.)))
    }

    pub(super) fn result_target(
        &self,
        item: &ResultItem<'_>,
        window: &Window,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let game = item.product;
        let id = game.id.clone();
        let stores = self
            .library
            .displayed_stores(&id)
            .into_iter()
            .flatten()
            .map(store_name)
            .collect::<Vec<_>>()
            .join(" and ");
        let installation = Filter::from_installation(self.library.installation(game)).name();
        let steam = self.result_steam_status(&id);
        let title = self.library.display_title(game);
        let inspected = if self.library.focused.as_ref() == Some(&id) {
            " Details open."
        } else {
            ""
        };
        let description = format!("{stores}. {installation}. {steam}.{inspected}");
        let active = self.library_results_focus.is_focused(window) && self.is_active_result(&id);
        div()
            .id(format!("details:{}", id.as_str()))
            .role(Role::Button)
            .aria_label(title.to_owned())
            .aria_description(description)
            .aria_keyshortcuts("Enter Shift+F10 F2 Control+H")
            .when(active, |target| target.aria_active_descendant())
            .when(!self.is_busy(), |target| {
                target
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.activate_result(&id, window, cx);
                    }))
            })
    }

    pub(super) fn result_checkbox(
        &self,
        item: &ResultItem<'_>,
        over_cover: bool,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let game = item.product;
        let id = game.id.clone();
        let enabled = !self.is_busy() && self.added_to_steam(&id).is_some();
        let checked = self.library.checked(&id);
        let marked = self.library.selected.contains_key(&id);
        let tokens = Tokens::read(cx);
        let colors = Palette::read(cx);
        div()
            .id(format!("steam-selection:{}", id.as_str()))
            .role(Role::CheckBox)
            .aria_label(format!(
                "Include {} in Steam",
                self.library.display_title(game)
            ))
            .aria_description(if enabled {
                self.result_steam_status(&id)
            } else {
                "Locked — Steam selection unavailable"
            })
            .aria_keyshortcuts("Space")
            .aria_toggled(if checked {
                Toggled::True
            } else {
                Toggled::False
            })
            .size(px(28.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(CONTROL))
            .when(over_cover, |target| {
                target.bg(tokens.island).block_mouse_except_scroll()
            })
            .when(enabled, |target| {
                target
                    .cursor_pointer()
                    .hover(move |style| style.bg(tokens.hover))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.toggle_result(&id, window, cx);
                    }))
            })
            .child(
                div()
                    .size(px(18.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(crate::desktop::design::SMALL))
                    .border_1()
                    .border_color(if marked || checked {
                        tokens.primary
                    } else {
                        colors.muted
                    })
                    .bg(if checked {
                        tokens.primary
                    } else {
                        tokens.island
                    })
                    .opacity(if enabled { 1. } else { 0.55 })
                    .when(checked, |box_| {
                        box_.child(
                            Icon::new(IconName::Check)
                                .size(px(13.))
                                .text_color(colors.accent_text),
                        )
                    }),
            )
    }

    fn toggle_hidden_disclosure(&mut self, cx: &mut Context<Self>) {
        self.library.hidden_expanded = !self.library.hidden_expanded;
        self.update_library_projection(cx);
        self.reconcile_roving();
    }

    fn hidden_disclosure(
        &mut self,
        height: Pixels,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let focus = self
            .roving
            .hidden_focus
            .get_or_insert_with(|| cx.focus_handle())
            .clone();
        let total = self.library.hidden_total;
        let matches = self.library.hidden_matches;
        let filtered = self.library.selected_only
            || !self.library.query.trim().is_empty()
            || !self.library.stores.is_empty()
            || self.library.filter != Filter::All
            || self.library.steam_filter != super::model::SteamFilter::All;
        let title = if filtered {
            format!("Hidden games ({matches} of {total})")
        } else {
            format!("Hidden games ({total})")
        };
        let expanded = self.library.hidden_expanded;
        let palette = Palette::read(cx);
        let tokens = Tokens::read(cx);
        let mut button = div()
            .id("hidden-games")
            .role(Role::Button)
            .aria_label(title.clone())
            .aria_expanded(expanded)
            .track_focus(&focus)
            .tab_stop(true)
            .flex()
            .items_center()
            .gap(px(GAP))
            .min_h(px(32.))
            .px(px(CONTROL))
            .rounded(px(CONTROL))
            .cursor_pointer()
            .hover(move |style| style.bg(tokens.hover))
            .child(
                Icon::new(if expanded {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                })
                .size(px(16.)),
            )
            .child(title)
            .on_click(cx.listener(|this, _, window, cx| {
                if let Some(focus) = &this.roving.hidden_focus {
                    window.focus(focus, cx);
                }
                this.toggle_hidden_disclosure(cx);
                cx.stop_propagation();
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.modifiers.modified() {
                    return;
                }
                match event.keystroke.key.as_str() {
                    "space" | "enter" => {
                        if !event.is_held {
                            this.toggle_hidden_disclosure(cx);
                        }
                    }
                    "up" | "down" => {
                        let visible = this.library.visible_count;
                        let index = if event.keystroke.key == "up" {
                            visible.checked_sub(1)
                        } else {
                            (visible < this.library.rows.len()).then_some(visible)
                        };
                        if let Some(index) = index
                            && let Some(id) = this.result_product(index).map(|game| game.id.clone())
                        {
                            this.roving.index = index;
                            this.roving.id = Some(id);
                            window.focus(&this.library_results_focus, cx);
                            if let Some(layout) = this.roving.layout {
                                this.reveal_result(index, layout);
                            }
                            cx.notify();
                        }
                    }
                    _ => return,
                }
                window.prevent_default();
                cx.stop_propagation();
            }));
        if filtered && matches == 0 {
            button = button.aria_description("No hidden games match the current filters.");
        }
        if focus.is_focused(window) && keyboard(cx) {
            button = ring(button, CONTROL, cx);
        }
        div()
            .w_full()
            .h(height)
            .px(px(INSET))
            .flex()
            .items_center()
            .gap(px(GAP))
            .child(button)
            .when(filtered && matches == 0, |row| {
                row.child(
                    div()
                        .text_color(palette.muted)
                        .child("No hidden games match."),
                )
            })
            .into_any_element()
    }

    fn virtual_rows(
        &mut self,
        range: Range<usize>,
        layout: ResultsLayout,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let _design_frame = begin_frame(window, self.high_contrast, cx);
        let columns = layout.columns();
        let total = self.library.rows.len();
        let row_height = layout.row_height();
        let mut artwork = Vec::new();
        let elements = range
            .map(|row| {
                let mut end = total;
                let first = match self.hidden_header_row(layout) {
                    Some(header) if row == header => {
                        return self.hidden_disclosure(row_height, window, cx);
                    }
                    Some(header) if row > header => {
                        self.library.visible_count + (row - header - 1) * columns
                    }
                    Some(_) => {
                        end = self.library.visible_count;
                        row * columns
                    }
                    None => row * columns,
                }
                .min(end);
                if first == end {
                    return div().h(row_height).into_any_element();
                }
                let last = (first + columns).min(end);
                let items = (first..last).filter_map(|index| {
                    let product = self.result_product(index)?;
                    artwork.push((product.id.clone(), product.title.clone()));
                    Some(ResultItem { product, index })
                });
                let band = div().w_full().h(row_height).px(px(INSET));
                if let Some(grid) = layout.grid {
                    // Fractional tracks distribute device-pixel rounding across
                    // the row and keep the unused tracks on the right.
                    band.grid()
                        .grid_cols(grid.columns as u16)
                        .gap(px(GAP))
                        .py(px(GAP / 2.))
                        .id(("cover-row", row))
                        .role(Role::Row)
                        .aria_row_index(row)
                        .children(items.map(|item| self.game_card(&item, grid, window, cx)))
                        .into_any_element()
                } else {
                    band.flex()
                        .pt(px(4.))
                        .children(items.map(|item| self.library_row(&item, window, cx)))
                        .into_any_element()
                }
            })
            .collect();
        self.defer_library_art(layout.slot(), artwork, window, cx);
        elements
    }

    pub(crate) fn render_library(
        &mut self,
        width: Pixels,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let grid = self.grid.then(|| {
            // The island border rounds to at least one physical pixel.
            let border = window
                .pixel_snap(px(1.))
                .max(px(1. / window.scale_factor()));
            let inset = window.pixel_snap(px(INSET));
            let gutter = window.pixel_snap(px(SCROLL_GUTTER));
            let usable = (window.pixel_snap(width) - (border + inset) * 2. - gutter).max(px(1.));
            GridLayout::new(
                usable,
                self.settings.cover_size.preferred_width(),
                self.settings.show_grid_titles,
                window.pixel_snap(px(GAP)),
            )
        });
        let layout = ResultsLayout::new(grid, |height| window.pixel_snap(height));
        if let Some(previous) = self.roving.layout.replace(layout) {
            self.reflow_results(previous, layout);
        }
        if self.reconcile_roving() {
            self.roving.reflow_anchor = None;
            if self.library_results_focus.is_focused(window) {
                self.reveal_after_layout(window, cx);
            }
        }
        if self.library.rows.is_empty() {
            self.roving.reflow_anchor = None;
        }

        let palette = Palette::read(cx);
        let notice = self.library_notice(cx);
        let notice_height = if notice.is_some() {
            self.library_notice_height
        } else {
            px(0.)
        };
        self.library_notice_height = notice_height;
        let count = self.library.rows.len();
        let mut results = div()
            .id("library-results")
            .role(if self.grid { Role::Grid } else { Role::List })
            .aria_label(if self.grid {
                "Library grid"
            } else {
                "Library list"
            })
            .aria_description(
                "Use arrows to browse, Space to change Steam selection, Enter for details and Shift+F10 for game actions.",
            )
            .track_focus(&self.library_results_focus)
            .tab_stop(true)
            .on_key_down(cx.listener(Self::results_key))
            .flex()
            .flex_1()
            .min_h_0()
            .min_w_0();

        if count == 0 && self.library.hidden_total == 0 {
            let (icon, title, hint) = if self.snapshot.is_none() && self.is_busy() {
                (IconName::LibraryBig, "Loading your library…", "")
            } else if self
                .snapshot
                .as_ref()
                .is_some_and(|snapshot| !snapshot.products.is_empty())
            {
                (
                    IconName::Search,
                    "No matching games",
                    "Try another search or adjust your filters.",
                )
            } else {
                (
                    IconName::LibraryBig,
                    "No games found",
                    "Check your stores in Settings, then refresh.",
                )
            };
            results = ring(results, CONTROL, cx)
                .m(px(crate::desktop::design::RING_EXTENT))
                .bg(Tokens::read(cx).island)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .justify_center()
                        .items_center()
                        .gap(px(8.))
                        .px(px(INSET))
                        .text_center()
                        .child(Icon::new(icon).size(px(28.)).text_color(palette.muted))
                        .child(div().font_semibold().child(title))
                        .when(!hint.is_empty(), |empty| {
                            empty.child(
                                div()
                                    .text_size(px(13.))
                                    .text_color(palette.muted)
                                    .child(hint),
                            )
                        }),
                );
        } else {
            if self.grid {
                results = results
                    .aria_row_count(self.result_row_count(layout))
                    .aria_column_count(layout.columns());
            }
            let scroll = self.results_scroll(layout).clone();
            let rows =
                self.result_row_count(layout) + rows_for_notice(notice_height, layout.row_height());
            let rows_view = cx.processor(move |this, range, window, cx| {
                this.virtual_rows(range, layout, window, cx)
            });
            results = results
                .child(
                    uniform_list(
                        if self.grid { "cover-rows" } else { "list-rows" },
                        rows,
                        rows_view,
                    )
                    .track_scroll(&scroll)
                    .flex_1()
                    .h_full()
                    .min_w_0(),
                )
                .child(
                    div()
                        .relative()
                        .w(px(SCROLL_GUTTER))
                        .h_full()
                        .flex_shrink_0()
                        .child(
                            Scrollbar::vertical(&scroll)
                                .viewport_from_layout()
                                .mode(ScrollbarMode::Always),
                        ),
                );
        }

        let entity = cx.entity().downgrade();
        div()
            .relative()
            .flex()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .child(results)
            .children(notice.map(|notice| {
                div()
                    .absolute()
                    .left_0()
                    .right(px(SCROLL_GUTTER))
                    .bottom_0()
                    .max_w(px(NOTICE_WIDTH))
                    .on_children_prepainted(move |children, window, cx| {
                        let height = children.first().map_or(px(0.), |bounds| bounds.size.height);
                        let entity = entity.clone();
                        window.defer(cx, move |window, cx| {
                            let _ = entity.update(cx, |this, cx| {
                                if this.library_notice_height != height {
                                    this.library_notice_height = height;
                                    if this.library_results_focus.is_focused(window) {
                                        this.reveal_after_layout(window, cx);
                                    }
                                    cx.notify();
                                }
                            });
                        });
                    })
                    .child(notice)
            }))
    }
}

pub(crate) fn store_name(store: &str) -> &str {
    super::stores::STORES
        .iter()
        .find(|entry| entry.key == store)
        .map_or(store, |entry| entry.name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roving_keeps_identity_after_sort_and_uses_the_nearest_surviving_index() {
        let [a, b, c] = ["a", "b", "c"].map(|name| StoreProductId::new("epic", name).unwrap());
        let mut cursor = Roving {
            id: Some(b.clone()),
            index: 1,
            ..Roving::default()
        };
        let reordered = [c.clone(), a.clone(), b.clone()];
        assert!(cursor.reconcile(reordered.len(), |index| reordered.get(index).cloned()));
        assert_eq!((cursor.index, cursor.id.clone()), (2, Some(b.clone())));
        assert!(!cursor.reconcile(0, |_| None));
        assert_eq!(cursor.id, Some(b));
        let filtered = [c.clone(), a.clone()];
        assert!(cursor.reconcile(filtered.len(), |index| filtered.get(index).cloned()));
        assert_eq!((cursor.index, cursor.id), (1, Some(a)));
    }

    #[test]
    fn navigation_stays_within_horizontal_edges_and_clamps_to_a_short_last_row() {
        assert_eq!(move_index(1, 8, 3, 2, "right"), Some(2));
        assert_eq!(move_index(2, 8, 3, 2, "right"), Some(2));
        assert_eq!(move_index(3, 8, 3, 2, "left"), Some(3));
        assert_eq!(move_index(4, 8, 3, 2, "left"), Some(3));
        assert_eq!(move_index(7, 8, 3, 2, "right"), Some(7));
        assert_eq!(move_index(5, 8, 3, 2, "down"), Some(7));
        assert_eq!(move_index(7, 8, 3, 2, "up"), Some(4));
        assert_eq!(move_index(1, 8, 3, 2, "pagedown"), Some(7));
        assert_eq!(move_index(7, 8, 3, 2, "pageup"), Some(1));
        assert_eq!(move_index(3, 8, 3, 2, "home"), Some(0));
        assert_eq!(move_index(3, 8, 3, 2, "end"), Some(7));
        assert_eq!(move_index(0, 0, 1, 2, "end"), None);
    }

    fn grid_layout(width: f32, preferred: f32, captions: bool) -> ResultsLayout {
        ResultsLayout::new(
            Some(GridLayout::new(px(width), preferred, captions, px(GAP))),
            |height| height.round(),
        )
    }

    #[test]
    fn reflow_keeps_the_top_product_and_fraction_through_successive_column_changes() {
        let initial = grid_layout(602., 152., true);
        let resized = grid_layout(742., 152., true);
        let larger_covers = grid_layout(742., 216., true);
        assert_eq!(
            (
                initial.columns(),
                resized.columns(),
                larger_covers.columns()
            ),
            (4, 5, 3)
        );

        let top = initial.row_height() * 7.25;
        let anchor = ScrollAnchor::capture(top, initial, 200).unwrap();
        assert_eq!(anchor.index, 28);
        assert!((anchor.top(resized) - resized.row_height() * 5.25).abs() < px(0.001));
        assert!((anchor.top(larger_covers) - larger_covers.row_height() * 9.25).abs() < px(0.001));
        assert!((anchor.top(initial) - top).abs() < px(0.001));
        assert_eq!(
            move_index(anchor.index, 200, resized.columns(), 2, "down"),
            Some(33)
        );
        assert_eq!(
            move_index(anchor.index, 200, larger_covers.columns(), 2, "up"),
            Some(25)
        );
    }

    #[test]
    fn an_anchor_in_notice_space_clamps_to_the_last_real_row() {
        let layout = grid_layout(602., 152., false);
        let anchor = ScrollAnchor::capture(layout.row_height() * 4, layout, 9).unwrap();
        assert_eq!(anchor.index, 8);
        assert_eq!(anchor.top(layout), layout.row_height() * 2);
        assert!(ScrollAnchor::capture(px(0.), layout, 0).is_none());
    }

    #[test]
    fn reveal_moves_only_until_the_row_fits_and_reserves_notice_space() {
        assert_eq!(reveal_offset(px(32.), px(100.), 1, px(52.)), px(32.));
        assert_eq!(reveal_offset(px(32.), px(100.), 0, px(52.)), px(0.));
        assert_eq!(reveal_offset(px(32.), px(100.), 2, px(52.)), px(56.));
        assert_eq!(reveal_offset(px(32.), px(30.), 2, px(52.)), px(104.));
        assert_eq!(rows_for_notice(px(120.), px(52.)), 3);
        assert_eq!(rows_for_notice(px(0.), px(52.)), 0);
    }
}
