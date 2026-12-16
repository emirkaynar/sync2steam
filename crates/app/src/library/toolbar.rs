use std::collections::BTreeSet;

use gpui_kit::assets::IconName;
use gpui_kit::base::{FocusTrapElement, StyledExt};
use gpui_kit::component::{
    ActiveTheme, Disableable, Icon, Selectable, Sizable, Size,
    button::{Button, ButtonGroup, ButtonVariants},
    input::Input,
    menu::{DropdownMenu, PopupMenuItem},
    popover::Popover,
};
use gpui_kit::{
    Anchor, AnyElement, Context, Div, FocusHandle, InteractiveElement, IntoElement, ParentElement,
    ScrollHandle, StatefulInteractiveElement, Styled, Subscription, Window, div, px,
};
use sync2steam_core::Product;

use crate::desktop::shell::{Desktop, quiet};

use super::{
    model::{ActiveFilter, Filter, NameSort, SteamFilter, show_store_filter},
    view::store_name,
};

pub(crate) const TOOLBAR_CONTROL_HEIGHT: f32 = 32.;

pub(crate) struct Toolbar {
    stores: BTreeSet<String>,
    chip_scroll: ScrollHandle,
    chip_focus: Vec<(FocusHandle, Subscription)>,
    filters: FocusHandle,
    filter_scope: FocusHandle,
    first_filter: FocusHandle,
}

impl Toolbar {
    pub fn new(cx: &mut Context<Desktop>) -> Self {
        Self {
            stores: BTreeSet::new(),
            chip_scroll: ScrollHandle::new(),
            chip_focus: Vec::new(),
            filters: cx.focus_handle(),
            filter_scope: cx.focus_handle(),
            first_filter: cx.focus_handle(),
        }
    }

    pub fn update_stores(&mut self, products: &[Product]) {
        self.stores = products
            .iter()
            .map(|product| product.id.store())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .map(str::to_owned)
            .collect();
    }

    fn prepare_chip_focus(&mut self, count: usize, window: &mut Window, cx: &mut Context<Desktop>) {
        self.chip_focus.truncate(count);
        for index in self.chip_focus.len()..count {
            let focus = cx.focus_handle();
            let scroll = self.chip_scroll.clone();
            let subscription = cx.on_focus(&focus, window, move |_, window, _| {
                scroll.scroll_to_item(index);
                // Focus listeners run during drawing, when GPUI suppresses refresh.
                window.on_next_frame(|window, _| window.refresh());
            });
            self.chip_focus.push((focus, subscription));
        }
    }
}

impl ActiveFilter {
    fn label(&self) -> &str {
        match self {
            Self::Store(store) => store_name(store),
            Self::Installation(filter) => filter.name(),
            Self::InSteam(filter) => filter.name(),
        }
    }
}

fn filter_choice(id: impl Into<gpui_kit::ElementId>, label: &str, selected: bool) -> Button {
    let button = Button::new(id)
        .small()
        .label(label.to_owned())
        .toggled(selected);
    if selected {
        button.selected(true)
    } else {
        button.ghost()
    }
}

fn filter_section(title: &'static str) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(div().text_size(px(13.)).font_semibold().child(title))
}

fn choice_row() -> Div {
    div().flex().flex_wrap().gap_1()
}

impl Desktop {
    fn remove_filter_chip(
        &mut self,
        index: usize,
        filter: &ActiveFilter,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.library.remove_filter(filter);
        if self.toolbar.chip_focus[index].0.is_focused(window) {
            let remaining = self.library.active_filters(self.toolbar.stores.len()).len();
            if remaining == 0 {
                self.toolbar.filters.focus(window, cx);
            } else {
                let next = index.min(remaining - 1);
                self.toolbar.chip_focus[next].0.focus(window, cx);
                self.toolbar.chip_scroll.scroll_to_item(next);
            }
        }
        self.update_library_projection(cx);
    }

    fn filter_chips(&self, active: Vec<ActiveFilter>, cx: &Context<Self>) -> impl IntoElement {
        div()
            .id("active-library-filters")
            .track_scroll(&self.toolbar.chip_scroll)
            .overflow_x_scroll()
            .min_w_0()
            .flex_1()
            .flex()
            .items_center()
            .ml_1()
            .py_1()
            .children(active.into_iter().enumerate().map(|(index, filter)| {
                let accessible = format!("Remove {} filter", filter.label());
                let label = filter.label().to_owned();
                let clicked = filter.clone();
                div()
                    .id(("active-filter", index))
                    .flex_shrink_0()
                    .px_1()
                    .on_key_down(cx.listener(
                        move |this, event: &gpui_kit::KeyDownEvent, window, cx| {
                            if matches!(event.keystroke.key.as_str(), "backspace" | "delete") {
                                cx.stop_propagation();
                                window.prevent_default();
                                this.remove_filter_chip(index, &filter, window, cx);
                            }
                        },
                    ))
                    .child(
                        Button::new("remove")
                            .small()
                            .label(label)
                            .child(Icon::new(IconName::X).size(px(12.)))
                            .tooltip(accessible.clone())
                            .accessibility_label(accessible)
                            .track_focus(&self.toolbar.chip_focus[index].0)
                            .disabled(self.is_busy())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.remove_filter_chip(index, &clicked, window, cx);
                            })),
                    )
            }))
    }

    fn filter_control(&self, count: usize, cx: &Context<Self>) -> AnyElement {
        let label = if count == 0 {
            "Filters".to_owned()
        } else {
            format!("Filters · {count}")
        };
        let trigger = Button::new("library-filters")
            .small()
            .h(px(TOOLBAR_CONTROL_HEIGHT))
            .w(px(104.))
            .label(label)
            .child(Icon::new(IconName::ChevronDown).size(px(12.)))
            .track_focus(&self.toolbar.filters)
            .disabled(self.is_busy());
        if self.is_busy() {
            return trigger.into_any_element();
        }

        let has_stores = show_store_filter(self.toolbar.stores.len());
        let stores = has_stores.then(|| {
            filter_section("Store").child(
                choice_row()
                    .child(
                        filter_choice("all-stores", "All stores", self.library.stores.is_empty())
                            .track_focus(&self.toolbar.first_filter)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.library.stores.clear();
                                this.library.selected_only = false;
                                this.update_library_projection(cx);
                            })),
                    )
                    .children(
                        self.toolbar
                            .stores
                            .iter()
                            .enumerate()
                            .map(|(index, store)| {
                                let selected = self.library.stores.contains(store);
                                let button =
                                    filter_choice(("store", index), store_name(store), selected);
                                let store = store.clone();
                                button.on_click(cx.listener(move |this, _, _, cx| {
                                    if !this.library.stores.remove(&store) {
                                        this.library.stores.insert(store.clone());
                                    }
                                    this.library.selected_only = false;
                                    this.update_library_projection(cx);
                                }))
                            }),
                    ),
            )
        });
        let install = filter_section("Installation").child(
            choice_row().children(Filter::OPTIONS.into_iter().enumerate().map(
                |(index, filter)| {
                    let label = if filter == Filter::All {
                        "Any"
                    } else {
                        filter.name()
                    };
                    let button =
                        filter_choice(("install", index), label, self.library.filter == filter);
                    let button = if !has_stores && filter == Filter::All {
                        button.track_focus(&self.toolbar.first_filter)
                    } else {
                        button
                    };
                    button.on_click(cx.listener(move |this, _, _, cx| {
                        this.library.filter = filter;
                        this.library.selected_only = false;
                        this.update_library_projection(cx);
                    }))
                },
            )),
        );
        let steam = filter_section("In Steam")
            .children(
                self.library
                    .managed
                    .is_none()
                    .then(|| quiet("Choose a Steam profile to filter", cx)),
            )
            .child(
                choice_row().children(SteamFilter::OPTIONS.into_iter().enumerate().map(
                    |(index, filter)| {
                        let label = if filter == SteamFilter::All {
                            "Any"
                        } else {
                            filter.name()
                        };
                        filter_choice(
                            ("in-steam", index),
                            label,
                            self.library.steam_filter == filter,
                        )
                        .disabled(filter != SteamFilter::All && self.library.managed.is_none())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.library.steam_filter = filter;
                            this.library.selected_only = false;
                            this.update_library_projection(cx);
                        }))
                    },
                )),
            );
        let return_focus = self.toolbar.filters.clone();
        Popover::new("library-filter-popover")
            .anchor(Anchor::TopRight)
            .offset(px(12.))
            .arrow(false)
            .track_focus(&self.toolbar.first_filter)
            .trigger(trigger)
            .on_open_change(move |open, window, cx| {
                if !open {
                    return_focus.focus(window, cx);
                }
            })
            .child(
                div()
                    .id("filter-options")
                    .w(px(304.))
                    .flex()
                    .flex_col()
                    .gap_3()
                    .children(stores)
                    .child(install)
                    .child(steam)
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .pt_1()
                            .border_t_1()
                            .border_color(cx.theme().border)
                            .child(
                                Button::new("clear-all-filters")
                                    .small()
                                    .ghost()
                                    .label("Clear all")
                                    .disabled(count == 0)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.library.clear_filters();
                                        this.toolbar.first_filter.focus(window, cx);
                                        this.update_library_projection(cx);
                                    })),
                            ),
                    )
                    .focus_trap("library-filter-focus", &self.toolbar.filter_scope),
            )
            .into_any_element()
    }

    fn sort_control(&self, cx: &Context<Self>) -> impl IntoElement {
        let sort = self.library.sort;
        let label = format!("Sort games. {} selected", sort.name());
        Button::new("library-sort")
            .small()
            .h(px(TOOLBAR_CONTROL_HEIGHT))
            .tooltip(label.clone())
            .accessibility_label(label)
            .disabled(self.is_busy())
            .label("Sort")
            .child(Icon::new(IconName::ChevronDown).size(px(12.)))
            .dropdown_menu({
                let view = cx.entity().downgrade();
                move |menu, _, cx| {
                    let Some(view) = view.upgrade() else {
                        return menu;
                    };
                    view.update(cx, |this, cx| {
                        NameSort::OPTIONS.into_iter().fold(menu, |menu, sort| {
                            menu.item(
                                PopupMenuItem::new(sort.name())
                                    .checked(this.library.sort == sort)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if this.library.sort != sort {
                                            this.library.sort = sort;
                                            this.update_library_projection(cx);
                                        }
                                    })),
                            )
                        })
                    })
                }
            })
    }

    pub(crate) fn render_library_controls(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let active = self.library.active_filters(self.toolbar.stores.len());
        let count = active.len();
        self.toolbar.prepare_chip_focus(count, window, cx);
        let search_width = (window.viewport_size().width - px(500.)).clamp(px(220.), px(364.));
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .child(
                        Input::new(&self.search)
                            .with_size(Size::Medium)
                            .w(search_width)
                            .h(px(TOOLBAR_CONTROL_HEIGHT))
                            .flex_shrink_0()
                            .prefix(Icon::new(IconName::Search).size(px(14.)))
                            .suffix(
                                quiet("Ctrl+F", cx)
                                    .text_size(px(11.))
                                    .whitespace_nowrap()
                                    .px_1()
                                    .rounded_sm()
                                    .border_1()
                                    .border_color(cx.theme().border),
                            )
                            .aria_label("Search games"),
                    )
                    .children((count > 0).then(|| self.filter_chips(active, cx))),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(self.filter_control(count, cx))
                    .child(self.sort_control(cx))
                    .child(
                        ButtonGroup::new("library-view").small().compact().children(
                            [
                                (true, "grid", "Grid view", IconName::LayoutGrid),
                                (false, "list", "List view", IconName::List),
                            ]
                            .into_iter()
                            .map(|(grid, id, label, icon)| {
                                Button::new(id)
                                    .size(px(TOOLBAR_CONTROL_HEIGHT))
                                    .icon(icon)
                                    .tooltip(label)
                                    .accessibility_label(label)
                                    .selected(self.grid == grid)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.grid = grid;
                                        cx.notify();
                                    }))
                            }),
                        ),
                    ),
            )
    }
}
