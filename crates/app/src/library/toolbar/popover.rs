use gpui_kit::base::{FocusTrapElement, actions::Cancel};
use gpui_kit::{Anchor, KeyDownEvent, Modifiers};

use super::{
    super::model::{Filter, NameSort, SteamFilter},
    *,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Panel {
    Filters,
    Sort,
}

impl Panel {
    fn name(self) -> &'static str {
        match self {
            Self::Filters => "Filters",
            Self::Sort => "Sort",
        }
    }

    fn role(self) -> Role {
        match self {
            Self::Filters => Role::Dialog,
            Self::Sort => Role::Menu,
        }
    }
}

pub(super) struct Popover {
    pub(super) open: Option<Panel>,
    scope: FocusHandle,
    focus: Vec<FocusHandle>,
}

impl Popover {
    pub(super) fn new(cx: &App) -> Self {
        Self {
            open: None,
            scope: cx.focus_handle(),
            focus: vec![cx.focus_handle().tab_stop(true)],
        }
    }
}

enum Choice {
    Store(String),
    Installation(Filter),
    SteamStatus(SteamFilter),
    Sort(NameSort),
    Clear,
}

impl Choice {
    fn name(&self) -> &str {
        match self {
            Self::Store(store) => store_filter_name(store),
            Self::Installation(value) => value.name(),
            Self::SteamStatus(value) => value.name(),
            Self::Sort(value) => value.name(),
            Self::Clear => "Clear all",
        }
    }

    fn state(&self, desktop: &Desktop) -> Option<(Role, bool)> {
        match self {
            Self::Store(store) => Some((Role::CheckBox, desktop.library.stores.contains(store))),
            Self::Installation(value) => {
                Some((Role::RadioButton, desktop.library.filter == *value))
            }
            Self::SteamStatus(value) => {
                Some((Role::RadioButton, desktop.library.steam_filter == *value))
            }
            Self::Sort(value) => Some((Role::MenuItemRadio, desktop.library.sort == *value)),
            Self::Clear => None,
        }
    }
}

struct ChoiceGroup {
    name: Option<&'static str>,
    choices: Vec<Choice>,
}

impl Desktop {
    pub(super) fn render_toolbar_trigger(
        &mut self,
        panel: Panel,
        tokens: &Tokens,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let focus = self.toolbar.trigger(panel).clone();
        let open = self.toolbar.popover.open == Some(panel);
        let count = self.toolbar.chips.len();
        let label = match panel {
            Panel::Filters => match count {
                1 => "Filters · 1 active filter".to_owned(),
                _ => format!("Filters · {count} active filters"),
            },
            Panel::Sort => format!("Sort · {}", self.library.sort.name()),
        };
        let button = control(panel.name(), &focus, tokens, cx)
            .aria_description(label.clone())
            .aria_expanded(open)
            .when(open, |button| button.bg(tokens.selected))
            .px(px(8.))
            .when(panel == Panel::Filters, |button| {
                button.child(icon(IconName::Settings2, 14.))
            })
            .child(panel.name())
            .when(panel == Panel::Filters && count > 0, |button| {
                button.child(
                    div()
                        .min_w(px(16.))
                        .px(px(4.))
                        .rounded(px(PILL))
                        .bg(tokens.selected)
                        .text_xs()
                        .text_center()
                        .child(count.to_string()),
                )
            })
            .when(panel == Panel::Sort, |button| {
                button.child(icon(IconName::ChevronDown, 12.))
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                if this.toolbar.popover.open == Some(panel) {
                    this.close_toolbar_popover(window, cx);
                } else {
                    this.toolbar.popover.open = Some(panel);
                    window.focus(&this.toolbar.popover.focus[0], cx);
                    cx.notify();
                }
            }));

        let button = if open {
            button
        } else {
            hint_for(button, &focus, label, cx)
        };
        let popover = open.then(|| self.render_toolbar_popover(panel, tokens, window, cx));
        div()
            .relative()
            .flex_shrink_0()
            .child(button)
            .children(popover.map(|popover| {
                div()
                    .absolute()
                    .top(px(TOOLBAR_CONTROL_HEIGHT))
                    .right_0()
                    .size(px(0.))
                    .child(
                        deferred(
                            anchored()
                                .anchor(Anchor::TopRight)
                                .offset(point(px(0.), px(6.)))
                                .snap_to_window()
                                .child(popover),
                        )
                        .with_priority(2),
                    )
            }))
    }

    fn close_toolbar_popover(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(panel) = self.toolbar.popover.open.take() {
            window.focus(self.toolbar.trigger(panel), cx);
            cx.notify();
        }
    }

    fn toolbar_choices(&self, panel: Panel) -> Vec<ChoiceGroup> {
        if panel == Panel::Sort {
            return vec![ChoiceGroup {
                name: None,
                choices: NameSort::OPTIONS.into_iter().map(Choice::Sort).collect(),
            }];
        }
        let mut groups = Vec::new();
        if show_store_filter(self.store_choice_count()) {
            let mut stores = self.toolbar.stores.clone();
            if self.settings.xbox_enabled {
                stores.insert("xbox".into());
            }
            if self.settings.include_game_pass() {
                stores.insert(GAME_PASS.key.into());
            }
            groups.push(ChoiceGroup {
                name: Some("Store"),
                choices: stores.into_iter().map(Choice::Store).collect(),
            });
        }
        groups.extend([
            ChoiceGroup {
                name: Some("Installation"),
                choices: Filter::OPTIONS
                    .into_iter()
                    .map(Choice::Installation)
                    .collect(),
            },
            ChoiceGroup {
                name: Some("Management status"),
                choices: SteamFilter::OPTIONS
                    .into_iter()
                    .map(Choice::SteamStatus)
                    .collect(),
            },
            ChoiceGroup {
                name: None,
                choices: vec![Choice::Clear],
            },
        ]);
        groups
    }

    fn render_toolbar_popover(
        &mut self,
        panel: Panel,
        tokens: &Tokens,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let groups = self.toolbar_choices(panel);
        let count = groups.iter().map(|group| group.choices.len()).sum();
        let focus = &mut self.toolbar.popover.focus;
        let focused_row = focus.iter().position(|row| row.is_focused(window));
        focus.resize_with(count, || cx.focus_handle().tab_stop(true));
        if focused_row.is_some_and(|index| index >= count) {
            window.focus(&focus[count - 1], cx);
        }
        let focus = focus.clone();
        let palette = Palette::read(cx);
        let mut rows = focus.iter();

        let content = groups
            .into_iter()
            .enumerate()
            .map(|(index, group)| {
                div()
                    .id(("library-toolbar-options", index))
                    .role(Role::Group)
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .when(index > 0, |group| group.pt(px(8.)))
                    .when_some(group.name, |group, name| {
                        group.aria_label(name).child(
                            div()
                                .px(px(8.))
                                .py(px(4.))
                                .text_xs()
                                .text_color(palette.muted)
                                .child(name),
                        )
                    })
                    .children(group.choices.into_iter().zip(rows.by_ref()).map(
                        |(choice, focus)| self.render_toolbar_choice(choice, focus, tokens, cx),
                    ))
            })
            .collect::<Vec<_>>();

        div()
            .id("library-toolbar-popover")
            .key_context("PopoverContent")
            .role(panel.role())
            .aria_label(panel.name())
            .tab_group()
            .tab_stop(false)
            .occlude()
            .w(px(228.))
            .flex()
            .flex_col()
            .gap(px(4.))
            .p(px(8.))
            .bg(crate::desktop::design::Surface::Popover.fill(cx, self.material_active))
            .border_1()
            .border_color(tokens.border)
            .rounded(px(RADIUS))
            .shadow_lg()
            .on_mouse_down_out(cx.listener(|this, _, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
                this.close_toolbar_popover(window, cx);
            }))
            .on_action(cx.listener(|this, _: &Cancel, window, cx| {
                this.close_toolbar_popover(window, cx);
            }))
            .capture_key_down(cx.listener(move |_, event: &KeyDownEvent, window, cx| {
                if panel != Panel::Sort || event.keystroke.modifiers != Modifiers::default() {
                    return;
                }
                let step = match event.keystroke.key.as_str() {
                    "up" => focus.len() - 1,
                    "down" => 1,
                    _ => return,
                };
                let current = focus
                    .iter()
                    .position(|row| row.is_focused(window))
                    .unwrap_or(0);
                window.prevent_default();
                cx.stop_propagation();
                window.focus(&focus[(current + step) % focus.len()], cx);
            }))
            .children(content)
            .focus_trap("library-toolbar-focus-trap", &self.toolbar.popover.scope)
    }

    fn render_toolbar_choice(
        &self,
        choice: Choice,
        focus: &FocusHandle,
        tokens: &Tokens,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let label = SharedString::from(choice.name().to_owned());
        let button = control(label.clone(), focus, tokens, cx)
            .w_full()
            .px(px(8.))
            .justify_start()
            .gap(px(8.))
            .when_some(choice.state(self), |button, (role, checked)| {
                button
                    .role(role)
                    .aria_toggled(toggled(checked))
                    .when(checked, |button| button.bg(tokens.selected))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(16.))
                            .when(role != Role::MenuItemRadio, |indicator| {
                                indicator.border_1().border_color(if checked {
                                    tokens.primary
                                } else {
                                    tokens.border
                                })
                            })
                            .rounded(px(if role == Role::RadioButton {
                                PILL
                            } else {
                                crate::desktop::design::SMALL
                            }))
                            .when(checked, |indicator| {
                                indicator
                                    .child(icon(IconName::Check, 12.).text_color(tokens.primary))
                            }),
                    )
            })
            .child(label.clone())
            .on_click(cx.listener(move |this, _, window, cx| {
                match &choice {
                    Choice::Store(store) => {
                        if !this.library.stores.remove(store) {
                            this.library.stores.insert(store.clone());
                        }
                    }
                    Choice::Installation(value) => this.library.filter = *value,
                    Choice::SteamStatus(value) => this.library.steam_filter = *value,
                    Choice::Sort(value) => {
                        this.library.sort = *value;
                        this.close_toolbar_popover(window, cx);
                    }
                    Choice::Clear => this.library.clear_filters(),
                }
                this.update_library_projection(cx);
            }));
        hint_for(button, focus, label, cx)
    }
}
