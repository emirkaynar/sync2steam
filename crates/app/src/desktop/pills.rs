use gpui_kit::component::ActiveTheme;
use gpui_kit::{
    Anchor, Context, Div, FocusHandle, InteractiveElement, IntoElement, MouseButton, ParentElement,
    Role, StatefulInteractiveElement, Styled, Window, accesskit::Action, base, div, px,
};

use crate::desktop::{
    appearance::Palette,
    design::{CONTROL, GAP, INSET, PILL, RADIUS, Tokens, hint_for, ring},
    footer_status::FooterAction,
    shell::Desktop,
};

#[derive(Clone, Copy)]
enum PillAction {
    AddResults,
    Clear,
    Apply,
}

impl PillAction {
    fn id(self) -> &'static str {
        match self {
            Self::AddResults => "library-pill-add-results",
            Self::Clear => "library-pill-clear",
            Self::Apply => "library-pill-apply",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::AddResults => "Add results",
            Self::Clear => "Clear",
            Self::Apply => "Apply",
        }
    }

    fn description(self) -> &'static str {
        match self {
            Self::AddResults => "Stage additions for games in the current results",
            Self::Clear => "Clear pending additions and removals",
            Self::Apply => "Apply pending additions and removals to Steam",
        }
    }

    fn focus(self, desktop: &Desktop) -> &FocusHandle {
        match self {
            Self::AddResults => &desktop.add_results_focus,
            Self::Clear => &desktop.clear_focus,
            Self::Apply => &desktop.apply_focus,
        }
    }

    fn enabled(self, desktop: &Desktop) -> bool {
        match self {
            Self::AddResults => !desktop.is_busy() && desktop.addable_results().next().is_some(),
            Self::Clear => !desktop.is_busy() && !desktop.library.selected.is_empty(),
            Self::Apply => desktop.can_apply_shortcuts(),
        }
    }
}

#[derive(Clone, Copy)]
enum StatusAction {
    StopRefresh,
    RetryRefresh,
    DismissRefresh,
    DismissOutcome,
}

impl StatusAction {
    fn label(self) -> &'static str {
        match self {
            Self::StopRefresh => "Stop refresh",
            Self::RetryRefresh => "Retry failed",
            Self::DismissRefresh | Self::DismissOutcome => "Dismiss",
        }
    }

    fn run(self, desktop: &mut Desktop, window: &mut Window, cx: &mut Context<Desktop>) {
        match self {
            Self::StopRefresh => desktop.stop_cached_art_refresh(cx),
            Self::RetryRefresh => desktop.retry_cached_art_refresh(window, cx),
            Self::DismissRefresh => desktop.dismiss_refresh_activity(cx),
            Self::DismissOutcome => desktop.footer.clear_outcome(),
        }
        desktop.status_focus.focus(window, cx);
        cx.notify();
    }
}

impl Desktop {
    pub(crate) fn render_pills(&self, window: &Window, cx: &Context<Self>) -> Div {
        let tokens = Tokens::read(cx);
        let palette = Palette::read(cx);
        let actions = [PillAction::AddResults, PillAction::Clear, PillAction::Apply]
            .map(|action| (action, action.enabled(self)));
        if let Some((action, _)) = actions
            .iter()
            .find(|(action, enabled)| !enabled && action.focus(self).is_focused(window))
        {
            let previous = action.focus(self).clone();
            let status = self.status_focus.clone();
            window.on_next_frame(move |window, cx| {
                if previous.is_focused(window) {
                    status.focus(window, cx);
                }
            });
        }

        div()
            .w_full()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(GAP))
            .child(self.render_status_pill(&tokens, &palette, cx))
            .child(div().flex_1())
            .child(
                div()
                    .block_mouse_except_scroll()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(8.))
                    .p(px(4.))
                    .rounded(px(PILL))
                    .border_1()
                    .border_color(tokens.border)
                    .bg(super::design::Surface::Pill.fill(cx, self.material_active))
                    .children(actions.map(|(action, enabled)| {
                        self.render_pill_action(action, enabled, &tokens, &palette, cx)
                    })),
            )
    }

    fn addable_results(&self) -> impl Iterator<Item = &sync2steam_core::StoreProductId> {
        self.snapshot.iter().flat_map(move |snapshot| {
            self.library.rows.iter().filter_map(move |&index| {
                let id = &snapshot.products.get(index)?.id;
                (self.library.added_to_steam(id) == Some(false)
                    && !self.library.selected.contains_key(id))
                .then_some(id)
            })
        })
    }

    fn activate_pill(&mut self, action: PillAction, window: &mut Window, cx: &mut Context<Self>) {
        if !action.enabled(self) {
            return;
        }
        match action {
            PillAction::AddResults => {
                let ids = self.addable_results().cloned().collect::<Vec<_>>();
                for id in ids {
                    self.library.set_checked(&id, true);
                }
            }
            PillAction::Clear => {
                let ids = self.library.selected.keys().cloned().collect::<Vec<_>>();
                if let Err(error) = self.undo_display_titles(ids.iter(), cx) {
                    self.error = Some(error);
                    cx.notify();
                    return;
                }
                self.library.selected.clear();
                self.library.selected_only = false;
                self.status_focus.focus(window, cx);
            }
            PillAction::Apply => {
                self.status_focus.focus(window, cx);
                self.apply_selected_shortcuts(window, cx);
                return;
            }
        }
        self.invalidate_preview();
        self.clear_footer_success(cx);
        self.update_library_projection(cx);
        cx.notify();
    }

    fn render_pill_action(
        &self,
        action: PillAction,
        enabled: bool,
        tokens: &Tokens,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> gpui_kit::AnyElement {
        let focus = &action.focus(self).clone().tab_stop(enabled);
        if !enabled {
            return base::Button::new(action.id())
                .disabled(true)
                .rounded(px(PILL))
                .bg(if matches!(action, PillAction::Apply) {
                    tokens.selected
                } else {
                    tokens.island
                })
                .tab_stop(false)
                .focusable(false)
                .accessibility_label(action.label())
                .text_color(palette.muted)
                .text_size(px(13.))
                .min_w(px(24.))
                .min_h(px(32.))
                .px(px(CONTROL))
                .child(action.label())
                .into_any_element();
        }
        let (fill, foreground, hover) = match action {
            PillAction::Apply => (
                tokens.primary,
                palette.accent_text,
                cx.theme().primary_hover,
            ),
            PillAction::AddResults | PillAction::Clear => {
                (tokens.island, palette.text, tokens.hover)
            }
        };
        let control = div()
            .id(action.id())
            .role(Role::Button)
            .aria_label(action.label())
            .aria_description(action.description())
            .track_focus(focus)
            .tab_stop(true)
            .flex()
            .items_center()
            .justify_center()
            .min_w(px(24.))
            .min_h(px(32.))
            .px(px(CONTROL))
            .rounded(px(PILL))
            .bg(fill)
            .text_color(foreground)
            .text_size(px(13.))
            .cursor_pointer()
            .hover(move |style| style.bg(hover))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.activate_pill(action, window, cx);
                cx.stop_propagation();
            }))
            .child(action.label());
        hint_for(ring(control, PILL, cx), focus, action.description(), cx).into_any_element()
    }

    fn render_status_pill(&self, tokens: &Tokens, palette: &Palette, cx: &Context<Self>) -> Div {
        let (label, action) = self.library_footer_status();
        let focus = self.status_focus.clone();
        let status = div()
            .id("library-pill-status")
            .track_focus(&focus)
            .tab_stop(true)
            .flex()
            .items_center()
            .min_w_0()
            .min_h(px(40.))
            .px(px(INSET))
            .rounded(px(PILL))
            .border_1()
            .border_color(tokens.border)
            .bg(super::design::Surface::Pill.fill(cx, self.material_active))
            .text_color(palette.text)
            .text_size(px(13.))
            .gap(px(4.))
            .child(div().min_w_0().truncate().child(label.clone()));
        let status = ring(status, PILL, cx);
        let container = div().min_w_0().block_mouse_except_scroll();
        if action == FooterAction::None {
            return container.child(hint_for(
                status.role(Role::Status).aria_label(label.clone()),
                &focus,
                label,
                cx,
            ));
        }

        let (description, actions): (&str, &[StatusAction]) = match action {
            FooterAction::Refresh => {
                let running = self
                    .library_art
                    .refresh_activity()
                    .is_some_and(|activity| activity.running);
                if running {
                    ("Artwork refresh actions", &[StatusAction::StopRefresh])
                } else {
                    (
                        "Artwork refresh actions",
                        &[StatusAction::RetryRefresh, StatusAction::DismissRefresh],
                    )
                }
            }
            FooterAction::Dismiss => ("Dismiss feedback", &[StatusAction::DismissOutcome]),
            FooterAction::None => return container,
        };
        let accessible_label = format!("{label}. {description}");
        let accessibility_focus = focus.clone();
        let hover = tokens.hover;
        let trigger = status
            .role(Role::Button)
            .aria_label(accessible_label.clone())
            .cursor_pointer()
            .child(div().flex_shrink_0().child("▴"))
            .hover(move |style| style.bg(hover))
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                focus.focus(window, cx)
            })
            .on_a11y_action(Action::Click, move |_, window, cx| {
                accessibility_focus.focus(window, cx);
                window.dispatch_action(Box::new(base::actions::Confirm { secondary: false }), cx);
            });
        let trigger = hint_for(trigger, &self.status_focus, accessible_label, cx);
        let desktop = cx.entity().downgrade();
        let high_contrast = self.high_contrast;
        let (surface, border, text) = (
            super::design::Surface::Popover.fill(cx, self.material_active),
            tokens.border,
            palette.text,
        );
        container.child(
            base::Popover::new("library-pill-status-actions")
                .min_w_0()
                .anchor(Anchor::BottomLeft)
                .offset(px(4.))
                .trigger_with(move |open, _, _| trigger.aria_expanded(open).into_any_element())
                .content(move |_, window, cx| {
                    let _frame = crate::desktop::design::begin_frame(window, high_contrast, cx);
                    let popover = cx.entity().downgrade();
                    div()
                        .flex()
                        .flex_col()
                        .p(px(4.))
                        .rounded(px(RADIUS))
                        .border_1()
                        .border_color(border)
                        .bg(surface)
                        .text_color(text)
                        .children(actions.iter().copied().map(|action| {
                            let desktop = desktop.clone();
                            let popover = popover.clone();
                            let control = div()
                                .id(action.label())
                                .role(Role::Button)
                                .aria_label(action.label())
                                .focusable()
                                .tab_stop(true)
                                .flex()
                                .items_center()
                                .min_h(px(28.))
                                .min_w(px(24.))
                                .px(px(CONTROL))
                                .rounded(px(CONTROL))
                                .cursor_pointer()
                                .hover(move |style| style.bg(hover))
                                .on_click(move |_, window, cx| {
                                    let _ =
                                        popover.update(cx, |state, cx| state.dismiss(window, cx));
                                    let _ = desktop
                                        .update(cx, |desktop, cx| action.run(desktop, window, cx));
                                })
                                .child(action.label());
                            ring(control, CONTROL, cx)
                        }))
                }),
        )
    }
}
