use std::collections::BTreeSet;

use gpui_kit::assets::IconName;
use gpui_kit::component::{FocusableExt, Icon, Sizable, input::Input};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    App, Context, Div, FocusHandle, Focusable, InteractiveElement, IntoElement, ParentElement,
    Role, ScrollHandle, SharedString, Stateful, StatefulInteractiveElement, Styled, Toggled,
    Window, anchored, deferred, div, point, px,
};
use sync2steam_core::Product;

use crate::desktop::{
    Desktop,
    appearance::Palette,
    design::{CONTROL, INSET, PILL, RADIUS, Tokens, hint_for, keyboard, ring, ring_style},
    shell::Page,
};

use super::{
    model::{ActiveFilter, show_store_filter},
    stores::GAME_PASS,
    view::store_name,
};

mod popover;

use popover::{Panel, Popover};

pub(crate) const TOOLBAR_CONTROL_HEIGHT: f32 = 32.;

pub(crate) struct Toolbar {
    stores: BTreeSet<String>,
    last_scan: Option<String>,
    filter_focus: FocusHandle,
    sort_focus: FocusHandle,
    grid_focus: FocusHandle,
    list_focus: FocusHandle,
    refresh_focus: FocusHandle,
    chip_scroll: ScrollHandle,
    chips: Vec<(ActiveFilter, FocusHandle)>,
    focused_chip: Option<usize>,
    popover: Popover,
}

impl Toolbar {
    pub(crate) fn new(cx: &mut Context<Desktop>) -> Self {
        Self {
            stores: BTreeSet::new(),
            last_scan: None,
            filter_focus: cx.focus_handle().tab_stop(true),
            sort_focus: cx.focus_handle().tab_stop(true),
            grid_focus: cx.focus_handle().tab_stop(true),
            list_focus: cx.focus_handle().tab_stop(true),
            refresh_focus: cx.focus_handle().tab_stop(true),
            chip_scroll: ScrollHandle::new(),
            chips: Vec::new(),
            focused_chip: None,
            popover: Popover::new(cx),
        }
    }

    pub(crate) fn update_stores(&mut self, products: &[Product]) {
        self.stores = products
            .iter()
            .map(|product| product.id.store().to_owned())
            .collect();
        #[cfg(windows)]
        let last_scan = format!(
            "Last sync {}",
            chrono::Local::now().format("%-d %b %Y at %H:%M")
        );
        #[cfg(target_arch = "wasm32")]
        let last_scan = "Library scanned in this session".to_owned();
        self.last_scan = Some(last_scan);
    }

    pub(crate) fn is_open(&self) -> bool {
        self.popover.open.is_some()
    }

    fn trigger(&self, panel: Panel) -> &FocusHandle {
        match panel {
            Panel::Filters => &self.filter_focus,
            Panel::Sort => &self.sort_focus,
        }
    }

    fn sync_chips(&mut self, filters: Vec<ActiveFilter>, window: &Window, cx: &App) {
        self.chips = filters
            .into_iter()
            .map(|filter| {
                let focus = self
                    .chips
                    .iter()
                    .find(|(previous, _)| previous == &filter)
                    .map_or_else(
                        || cx.focus_handle().tab_stop(true),
                        |(_, focus)| focus.clone(),
                    );
                (filter, focus)
            })
            .collect();
        let focused = self
            .chips
            .iter()
            .position(|(_, focus)| focus.is_focused(window));
        if focused != self.focused_chip {
            if let Some(index) = focused {
                self.chip_scroll.scroll_to_item(index);
            }
            self.focused_chip = focused;
        }
    }
}

impl Desktop {
    fn store_choice_count(&self) -> usize {
        let connected = self.toolbar.stores.len();
        if self.settings.xbox_enabled {
            connected
                + usize::from(self.settings.include_game_pass())
                + usize::from(!self.toolbar.stores.contains("xbox"))
        } else {
            connected
        }
    }

    pub(crate) fn render_library_controls(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = Tokens::read(cx);
        let palette = Palette::read(cx);
        let active_filters = self.library.active_filters(self.store_choice_count());
        self.toolbar.sync_chips(active_filters, window, cx);

        let search_focused = self.search.read(cx).focus_handle(cx).is_focused(window);
        let search_keyboard_focused = search_focused && keyboard(cx);
        let search = div()
            .relative()
            .w(px(148.))
            .h(px(TOOLBAR_CONTROL_HEIGHT))
            .flex_shrink_0()
            .when(search_keyboard_focused, |search| {
                ring_style(search, CONTROL, cx)
            })
            .id("library-search")
            .child(
                Input::new(&self.search)
                    .aria_label("Search games")
                    .role(Role::SearchInput)
                    .h(px(TOOLBAR_CONTROL_HEIGHT))
                    .rounded(px(CONTROL))
                    .border_color(if search_focused {
                        tokens.primary
                    } else {
                        tokens.border
                    })
                    .focus_ring(false)
                    .prefix(icon(IconName::Search, 14.).text_color(palette.muted))
                    .suffix(
                        div()
                            .rounded(px(crate::desktop::design::SMALL))
                            .bg(tokens.pill)
                            .px(px(4.))
                            .text_xs()
                            .text_color(palette.muted)
                            .child("Ctrl+F"),
                    ),
            )
            .when(!search_keyboard_focused, |search| {
                crate::desktop::tooltips::hover_hint(search, "Search games (Ctrl+F)")
            })
            .when(
                search_keyboard_focused && window.is_window_active(),
                |search| {
                    search.child(
                        div().absolute().top_full().left_0().child(
                            deferred(
                                anchored()
                                    .offset(point(px(0.), px(6.)))
                                    .snap_to_window()
                                    .child(
                                        div()
                                            .id("library-search-keyboard-hint")
                                            .role(Role::Tooltip)
                                            .rounded(px(CONTROL))
                                            .border_1()
                                            .border_color(tokens.border)
                                            .bg(tokens.island)
                                            .px(px(8.))
                                            .py(px(4.))
                                            .text_sm()
                                            .child("Search games (Ctrl+F)"),
                                    ),
                            )
                            .with_priority(3),
                        ),
                    )
                },
            );
        let last_scan = self
            .toolbar
            .last_scan
            .as_deref()
            .unwrap_or("Library has yet to sync");
        let busy = self.is_busy();
        let refresh_label = if busy {
            format!("Refresh library is unavailable while work is in progress · {last_scan}")
        } else {
            format!("Refresh library · {last_scan}")
        };
        let refresh = control("Refresh library", &self.toolbar.refresh_focus, &tokens, cx)
            .size(px(TOOLBAR_CONTROL_HEIGHT))
            .when(busy, |element| element.opacity(0.55).cursor_default())
            .child(icon(IconName::RefreshCw, 16.))
            .on_click(cx.listener(|this, _, window, cx| {
                if !this.is_busy() {
                    this.refresh(window, cx);
                }
            }));
        let settings = control("Settings", &self.settings_focus, &tokens, cx)
            .size(px(TOOLBAR_CONTROL_HEIGHT))
            .when(busy, |element| element.opacity(0.55).cursor_default())
            .child(icon(IconName::Settings, 16.))
            .on_click(cx.listener(|this, _, window, cx| {
                if !this.is_busy() {
                    this.switch_page(Page::Settings, window, cx);
                }
            }));

        div()
            .id("library-toolbar")
            .role(Role::Toolbar)
            .aria_label("Library toolbar")
            .tab_group()
            .flex()
            .items_center()
            .w_full()
            .min_w_0()
            .px(px(INSET))
            .py(px(8.))
            .gap(px(8.))
            .child(search)
            .child(self.render_filter_chips(&tokens, cx))
            .child(self.render_toolbar_trigger(Panel::Filters, &tokens, window, cx))
            .child(self.render_toolbar_trigger(Panel::Sort, &tokens, window, cx))
            .child(
                div()
                    .id("library-view-controls")
                    .role(Role::Group)
                    .aria_label("Library view")
                    .flex()
                    .flex_shrink_0()
                    .rounded(px(CONTROL))
                    .bg(tokens.pill)
                    .gap(px(4.))
                    .child(self.render_view_control(true, &tokens, cx))
                    .child(self.render_view_control(false, &tokens, cx)),
            )
            .child(div().w(px(1.)).h(px(20.)).flex_shrink_0().bg(tokens.border))
            .child(hint_for(
                refresh,
                &self.toolbar.refresh_focus,
                refresh_label,
                cx,
            ))
            .child(hint_for(settings, &self.settings_focus, "Settings", cx))
    }

    fn render_filter_chips(&self, tokens: &Tokens, cx: &Context<Self>) -> Stateful<Div> {
        div()
            .id("library-filter-chips")
            .role(Role::Group)
            .aria_label("Active filters")
            .flex()
            .flex_1()
            .min_w_0()
            .h(px(TOOLBAR_CONTROL_HEIGHT + 8.))
            .items_center()
            .overflow_x_scroll()
            .track_scroll(&self.toolbar.chip_scroll)
            .children(
                self.toolbar
                    .chips
                    .iter()
                    .enumerate()
                    .map(|(index, (filter, focus))| {
                        let title = match filter {
                            ActiveFilter::Store(store) => store_filter_name(store),
                            ActiveFilter::Installation(value) => value.name(),
                            ActiveFilter::InSteam(value) => value.name(),
                        };
                        let label = SharedString::from(format!("Remove {title} filter"));
                        let chip = control(label.clone(), focus, tokens, cx)
                            .rounded(px(PILL))
                            .bg(tokens.pill)
                            .px(px(8.))
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .whitespace_nowrap()
                                    .child(title.to_owned()),
                            )
                            .child(div().flex_shrink_0().child(icon(IconName::X, 12.)))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.remove_toolbar_chip(index, window, cx);
                            }))
                            .on_key_down(cx.listener(
                                move |this, event: &gpui_kit::KeyDownEvent, window, cx| {
                                    if matches!(
                                        event.keystroke.key.as_str(),
                                        "delete" | "backspace"
                                    ) && event.keystroke.modifiers == Default::default()
                                    {
                                        cx.stop_propagation();
                                        window.prevent_default();
                                        if !event.is_held {
                                            this.remove_toolbar_chip(index, window, cx);
                                        }
                                    }
                                },
                            ));
                        div()
                            .flex_shrink_0()
                            .p(px(4.))
                            .child(hint_for(chip, focus, label, cx))
                    }),
            )
    }

    fn remove_toolbar_chip(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some((filter, _)) = self.toolbar.chips.get(index) else {
            return;
        };
        let neighbor = self
            .toolbar
            .chips
            .get(index + 1)
            .or_else(|| {
                index
                    .checked_sub(1)
                    .and_then(|previous| self.toolbar.chips.get(previous))
            })
            .map_or(&self.toolbar.filter_focus, |(_, focus)| focus);
        window.focus(neighbor, cx);
        self.toolbar.focused_chip = None;
        self.library.remove_filter(filter);
        self.update_library_projection(cx);
    }

    fn render_view_control(
        &self,
        grid: bool,
        tokens: &Tokens,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let (label, glyph, focus) = if grid {
            ("Grid view", IconName::LayoutGrid, &self.toolbar.grid_focus)
        } else {
            ("List view", IconName::List, &self.toolbar.list_focus)
        };
        let selected = self.grid == grid;
        let button = control(label, focus, tokens, cx)
            .size(px(TOOLBAR_CONTROL_HEIGHT))
            .aria_toggled(toggled(selected))
            .when(selected, |element| {
                element
                    .bg(tokens.selected)
                    .border_1()
                    .border_color(tokens.primary)
            })
            .child(icon(glyph, 16.))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.change_view(grid, window, cx);
            }));
        hint_for(button, focus, label, cx)
    }
}

fn store_filter_name(store: &str) -> &str {
    if store == GAME_PASS.key {
        "Xbox Game Pass"
    } else {
        store_name(store)
    }
}

fn control(
    label: impl Into<SharedString>,
    focus: &FocusHandle,
    tokens: &Tokens,
    cx: &App,
) -> Stateful<Div> {
    let label = label.into();
    ring(
        div()
            .id(label.clone())
            .role(Role::Button)
            .aria_label(label)
            .track_focus(focus)
            .tab_index(0)
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .gap(px(4.))
            .min_w(px(24.))
            .h(px(TOOLBAR_CONTROL_HEIGHT))
            .rounded(px(CONTROL))
            .text_sm()
            .cursor_pointer()
            .hover(|style| style.bg(tokens.hover)),
        CONTROL,
        cx,
    )
}

fn icon(name: IconName, size: f32) -> Icon {
    Icon::new(name).with_size(px(size))
}

fn toggled(checked: bool) -> Toggled {
    if checked {
        Toggled::True
    } else {
        Toggled::False
    }
}
