use gpui_kit::{
    App, ElementId, InteractiveElement, ParentElement, SharedString, Styled, Window,
    base::Switch,
    component::{FocusableExt, button::Button},
    div, px,
};

use super::{
    appearance::Palette,
    design::{CONTROL, GAP, PILL, Tokens, focus_shadows, keyboard},
};

pub(crate) fn button(id: impl Into<ElementId>, cx: &App) -> Button {
    let button = Button::new(id).rounded(px(CONTROL)).focus_ring(false);
    if keyboard(cx) {
        let shadows = focus_shadows(cx);
        button.focus(move |style| style.shadow(shadows))
    } else {
        button
    }
}

pub(crate) fn switch_control(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    checked: bool,
    disabled: bool,
    on_change: impl Fn(&bool, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Switch {
    let colors = Palette::read(cx);
    let tokens = Tokens::read(cx);
    let (track, thumb) = if disabled {
        (tokens.island, colors.muted)
    } else if checked {
        (tokens.primary, colors.accent_text)
    } else {
        (tokens.island, colors.text)
    };

    let switch = Switch::new(id)
        .accessibility_label(label)
        .checked(checked)
        .disabled(disabled)
        .on_change(move |value, _, window, cx| on_change(&value, window, cx))
        .flex()
        .items_center()
        .w(px(36.))
        .h(px(24.))
        .px(px(3.))
        .rounded(px(PILL))
        .border_1()
        .border_color(if checked && !disabled {
            tokens.primary
        } else {
            tokens.border
        })
        .bg(track)
        .child(
            div()
                .ml(px(if checked { 16. } else { 0. }))
                .size(px(12.))
                .rounded(px(PILL))
                .bg(thumb),
        );

    if keyboard(cx) {
        let shadows = focus_shadows(cx);
        switch.focus(move |style| style.shadow(shadows))
    } else {
        switch
    }
}

pub(crate) fn section_start<E: Styled>(element: E) -> E {
    element.pt(px(GAP))
}
