use gpui_kit::{
    App, AppContext, Context, Entity, FocusHandle, InteractiveElement, IntoElement, MouseButton,
    ParentElement, RenderOnce, Styled, Subscription, ViewElement, WeakEntity, Window,
    base::{LogicalStyledExt, Slider, SliderIndicator, SliderThumb, SliderTrack},
    component::slider::{SliderEvent, SliderState},
    div, px, relative,
};

use super::CoverSize;
use crate::desktop::{
    Desktop,
    appearance::Palette,
    design::{PILL, Tokens, begin_frame, keyboard, ring_style},
};

const SIZES: [CoverSize; 5] = [
    CoverSize::Compact,
    CoverSize::Small,
    CoverSize::Default,
    CoverSize::Large,
    CoverSize::ExtraLarge,
];

impl CoverSize {
    fn slider_value(self) -> f32 {
        SIZES.iter().position(|&size| size == self).unwrap_or(2) as f32 + 1.
    }

    fn label(self) -> &'static str {
        match self {
            Self::Compact => "Compact",
            Self::Small => "Small",
            Self::Default => "Default",
            Self::Large => "Large",
            Self::ExtraLarge => "Extra large",
        }
    }
}

pub(super) struct CoverSizeSlider {
    size: CoverSize,
    disabled: bool,
    desktop: WeakEntity<Desktop>,
}

impl CoverSizeSlider {
    pub(super) fn new(size: CoverSize, disabled: bool, cx: &Context<Desktop>) -> Self {
        Self {
            size,
            disabled,
            desktop: cx.weak_entity(),
        }
    }
}

impl IntoElement for CoverSizeSlider {
    type Element = ViewElement<Self>;

    fn into_element(self) -> Self::Element {
        ViewElement::new(self)
    }
}

struct SliderBinding {
    state: Entity<SliderState>,
    focus: FocusHandle,
    _change: Subscription,
}

impl RenderOnce for CoverSizeSlider {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            size,
            disabled,
            desktop,
        } = self;
        let contrast = desktop
            .upgrade()
            .is_some_and(|view| view.read(cx).high_contrast);
        let _frame = begin_frame(window, contrast, cx);
        let value = size.slider_value();
        let max = SIZES.len() as f32;
        let binding = window.use_keyed_state("cover-size-slider", cx, |_, cx| {
            let state = cx.new(|_| {
                SliderState::new()
                    .min(1.)
                    .max(max)
                    .step(1.)
                    .default_value(value)
            });
            let change = cx.subscribe(&state, move |_, _, event: &SliderEvent, cx| {
                if let SliderEvent::Change(value) = event
                    && let Some(&size) = SIZES.get((value.end() as usize).saturating_sub(1))
                {
                    let _ = desktop.update(cx, |desktop, cx| {
                        if !desktop.is_busy() && desktop.settings_draft.cover_size != size {
                            desktop.settings_draft.cover_size = size;
                            cx.notify();
                        }
                    });
                }
            });
            SliderBinding {
                state,
                focus: cx.focus_handle(),
                _change: change,
            }
        });
        let binding = binding.read(cx);
        let state = binding.state.clone();
        let focus = binding.focus.clone().tab_stop(!disabled);
        if state.read(cx).value().end() != value {
            state.update(cx, |state, cx| state.set_value(value, window, cx));
        }

        let colors = Palette::read(cx);
        let tokens = Tokens::read(cx);
        let position = (value - 1.) / (max - 1.);
        let thumb = div()
            .size(px(16.))
            .rounded(px(PILL))
            .border_1()
            .border_color(colors.surface)
            .bg(if disabled {
                colors.muted
            } else {
                tokens.primary
            });
        let thumb = if keyboard(cx) && focus.is_focused(window) {
            ring_style(thumb, PILL, cx)
        } else {
            thumb
        };
        let pointer_focus = focus.clone();

        div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                Slider::new(&state)
                    .disabled(disabled)
                    .track_focus(&focus)
                    .accessibility_label("Cover size")
                    .w(px(144.))
                    .child(
                        SliderTrack::new(&state)
                            .disabled(disabled)
                            .flex()
                            .items_center()
                            .w_full()
                            .h(px(32.))
                            .px(px(8.))
                            .capture_any_mouse_down(move |event, window, cx| {
                                // The thumb consumes the bubble phase to start its drag.
                                if !disabled && event.button == MouseButton::Left {
                                    pointer_focus.focus(window, cx);
                                }
                            })
                            .child(
                                SliderIndicator::new(&state)
                                    .relative()
                                    .w_full()
                                    .h(px(4.))
                                    .rounded(px(PILL))
                                    .bg(colors.muted)
                                    .children((0..SIZES.len()).map(|index| {
                                        div()
                                            .absolute()
                                            .inset_s(relative(index as f32 / (max - 1.)), cx)
                                            .ms(-px(2.), cx)
                                            .size(px(4.))
                                            .rounded(px(PILL))
                                            .bg(colors.text)
                                    }))
                                    .child(
                                        SliderThumb::new(&state)
                                            .disabled(disabled)
                                            .absolute()
                                            .top(-px(6.))
                                            .inset_s(relative(position), cx)
                                            .ms(-px(8.), cx)
                                            .child(thumb),
                                    ),
                            ),
                    ),
            )
            .child(div().w(px(76.)).text_sm().child(size.label()))
    }
}
