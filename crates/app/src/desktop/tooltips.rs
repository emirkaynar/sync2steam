use std::{
    cell::RefCell,
    rc::{Rc, Weak},
    time::Duration,
};

use gpui_kit::{
    AnyElement, AnyView, App, AppContext, Bounds, Context, Div, ElementId, Entity, IntoElement,
    ParentElement, Pixels, Render, SharedString, Stateful, StatefulInteractiveElement, Styled,
    Window,
    base::{
        Align, ElementExt, Placement, Positioner, TooltipDefaults, TooltipOverlay, TooltipRequest,
        TooltipTransition, animation::EffectTransition,
    },
    div, px,
};

use super::design;

const TOOLTIP_GAP: Pixels = px(6.);

#[cfg(all(windows, test, debug_assertions))]
type ObservedPlacement = (Bounds<Pixels>, gpui_kit::base::ResolvedPosition);

#[derive(Clone)]
pub(super) struct HoverTooltips {
    overlay: Entity<TooltipOverlay>,
    interaction: Rc<RefCell<Interaction>>,
    #[cfg(all(windows, test, debug_assertions))]
    pub(super) fixture_transition: Rc<std::cell::Cell<Option<TooltipTransition>>>,
    #[cfg(all(windows, test, debug_assertions))]
    pub(super) fixture_alignment: Rc<std::cell::Cell<Option<ObservedPlacement>>>,
    #[cfg(all(windows, test, debug_assertions))]
    pub(super) fixture_check_flip: Rc<std::cell::Cell<bool>>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum TooltipGroup {
    #[default]
    Controls,
    Games,
}

#[derive(Clone, Default)]
struct Trigger {
    lifetime: Weak<()>,
    bounds: Bounds<Pixels>,
    align: Align,
    group: TooltipGroup,
}

#[derive(Default)]
struct Interaction {
    hovered: Option<Trigger>,
    group: Option<TooltipGroup>,
    pressed_bounds: Option<Bounds<Pixels>>,
}

pub(crate) fn install(cx: &mut App) {
    TooltipDefaults::new()
        .with_show_delay(Duration::from_millis(750))
        .install(cx);
}

impl HoverTooltips {
    pub(super) fn new<T: 'static>(cx: &mut Context<T>) -> Self {
        #[cfg(all(windows, test, debug_assertions))]
        let fixture_transition = Rc::new(std::cell::Cell::new(None));
        #[cfg(all(windows, test, debug_assertions))]
        let fixture_alignment = Rc::new(std::cell::Cell::new(None));
        Self {
            overlay: cx.new(|_| {
                #[cfg(all(windows, test, debug_assertions))]
                let observed = fixture_transition.clone();
                #[cfg(all(windows, test, debug_assertions))]
                let alignment = fixture_alignment.clone();
                TooltipOverlay::new().render_with(move |content, transition, _, cx| {
                    #[cfg(all(windows, test, debug_assertions))]
                    observed.set(Some(transition));
                    let anchor = content
                        .clone()
                        .downcast::<AlignedTooltip>()
                        .ok()
                        .map(|view| {
                            let tooltip = view.read(cx);
                            (tooltip.bounds, tooltip.align)
                        });
                    let content = animate_tooltip(content, transition);
                    if let Some((bounds, align)) = anchor {
                        // TooltipRequest in GPUI Base 0.10 centers content. An absolute
                        // Positioner inside that overlay applies the requested alignment while
                        // sharing its delay, handoff, and dismissal.
                        let positioner = aligned_positioner(bounds, align);
                        #[cfg(all(windows, test, debug_assertions))]
                        let positioner = {
                            let alignment = alignment.clone();
                            positioner.on_position(move |position| {
                                alignment.set(Some((bounds, position)))
                            })
                        };
                        positioner.child(content).into_any_element()
                    } else {
                        content
                    }
                })
            }),
            interaction: Rc::default(),
            #[cfg(all(windows, test, debug_assertions))]
            fixture_transition,
            #[cfg(all(windows, test, debug_assertions))]
            fixture_alignment,
            #[cfg(all(windows, test, debug_assertions))]
            fixture_check_flip: Rc::default(),
        }
    }

    pub(super) fn layer(&self) -> Div {
        let tooltips = self.clone();
        div()
            .absolute()
            .size_0()
            .child(self.overlay.clone())
            .on_prepaint(move |_, window, cx| {
                #[cfg(all(windows, test, debug_assertions))]
                if tooltips.fixture_check_flip.replace(false) {
                    super::fixture::check_tooltip_flip(window, cx);
                }
                window.defer(cx, move |_, cx| {
                    let removed = tooltips
                        .interaction
                        .borrow()
                        .hovered
                        .as_ref()
                        .is_some_and(|trigger| trigger.lifetime.upgrade().is_none());
                    if removed {
                        tooltips.dismiss(cx);
                    }
                });
            })
    }

    pub(super) fn pointer_moved(&self, position: gpui_kit::Point<Pixels>) {
        let mut interaction = self.interaction.borrow_mut();
        if interaction
            .pressed_bounds
            .is_some_and(|bounds| !bounds.contains(&position))
        {
            interaction.pressed_bounds = None;
        }
    }

    pub(super) fn pointer_pressed(&self, cx: &mut App) {
        {
            let mut interaction = self.interaction.borrow_mut();
            interaction.pressed_bounds = interaction.hovered.as_ref().map(|trigger| trigger.bounds);
        }
        self.dismiss(cx);
    }

    pub(super) fn dismiss(&self, cx: &mut App) {
        {
            let mut interaction = self.interaction.borrow_mut();
            interaction.hovered = None;
            interaction.group = None;
        }
        self.overlay.update(cx, |overlay, cx| overlay.hide(cx));
    }

    fn hover(
        &self,
        trigger: &Trigger,
        hovered: bool,
        build: &Rc<impl Fn(&mut Window, &mut App) -> AnyView + 'static>,
        window: &mut Window,
        cx: &mut App,
    ) {
        if hovered {
            if window.last_input_was_keyboard() || !window.is_window_active() {
                return;
            }
            let mut interaction = self.interaction.borrow_mut();
            if interaction.pressed_bounds == Some(trigger.bounds) {
                return;
            }
            interaction.hovered = Some(trigger.clone());
            let changed_group = interaction
                .group
                .replace(trigger.group)
                .is_some_and(|previous| previous != trigger.group);
            drop(interaction);
            let build = build.clone();
            let bounds = trigger.bounds;
            let align = trigger.align;
            let request = TooltipRequest::new(bounds, move |window, cx| {
                let content = build(window, cx);
                if align == Align::Center {
                    content
                } else {
                    cx.new(|_| AlignedTooltip {
                        bounds,
                        align,
                        content,
                    })
                    .into()
                }
            })
            .with_placement(Placement::Bottom)
            .with_offset(TOOLTIP_GAP);
            self.overlay.update(cx, |overlay, cx| {
                if changed_group {
                    overlay.hide(cx);
                }
                overlay.request_show(request, window, cx);
            });
        } else {
            let mut interaction = self.interaction.borrow_mut();
            if !interaction
                .hovered
                .as_ref()
                .is_some_and(|active| active.lifetime.ptr_eq(&trigger.lifetime))
            {
                return;
            }
            interaction.hovered = None;
            drop(interaction);
            self.overlay
                .update(cx, |overlay, cx| overlay.request_hide(window, cx));
        }
    }
}

fn animate_tooltip(content: AnyView, transition: TooltipTransition) -> AnyElement {
    let (motion, epoch) = match transition {
        TooltipTransition::Enter { epoch } => (
            EffectTransition::new(Duration::from_millis(150))
                .slide_y(px(4.), px(0.))
                .fade(0., 1.),
            epoch,
        ),
        TooltipTransition::Switch {
            epoch,
            previous,
            current,
        } => {
            // Avoid sweeping across the window between unrelated controls.
            let delta = previous.center() - current.center();
            if delta.x.abs() > px(400.) || delta.y.abs() > px(400.) {
                return div().child(content).into_any_element();
            }
            (
                EffectTransition::new(Duration::from_millis(200))
                    .slide_x(delta.x, px(0.))
                    .slide_y(delta.y, px(0.)),
                epoch,
            )
        }
    };
    motion
        .apply(
            div().child(content),
            ElementId::NamedInteger("hover-tooltip".into(), epoch as u64),
        )
        .into_any_element()
}

struct AlignedTooltip {
    bounds: Bounds<Pixels>,
    align: Align,
    content: AnyView,
}

impl Render for AlignedTooltip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.content.clone()
    }
}

pub(super) fn aligned_positioner(mut bounds: Bounds<Pixels>, align: Align) -> Positioner {
    // Include the gap in the fit check on both sides as well as in placement.
    bounds.origin.y -= TOOLTIP_GAP;
    bounds.size.height += TOOLTIP_GAP * 2.;
    Positioner::side(bounds)
        .placement(Placement::Bottom)
        .align(align)
}

pub(crate) fn hover_tooltip(
    element: Stateful<Div>,
    align: Align,
    group: TooltipGroup,
    build: impl Fn(&mut Window, &mut App) -> AnyView + 'static,
) -> Stateful<Div> {
    let build = Rc::new(build);
    let trigger = Rc::new(RefCell::new(Trigger::default()));
    let layout_trigger = trigger.clone();
    element
        .on_prepaint(move |bounds, window, _| {
            let lifetime = window.with_global_id("hover-tooltip-trigger".into(), |id, window| {
                window.with_element_state(id, |state: Option<Rc<()>>, _| {
                    let state = state.unwrap_or_default();
                    (Rc::downgrade(&state), state)
                })
            });
            *layout_trigger.borrow_mut() = Trigger {
                lifetime,
                bounds,
                align,
                group,
            };
        })
        .on_hover(move |hovered, window, cx| {
            if let Some(tooltips) = design::hover_tooltips(window, cx) {
                tooltips.hover(&trigger.borrow(), *hovered, &build, window, cx);
            }
        })
}

pub(crate) fn hover_hint(element: Stateful<Div>, text: impl Into<SharedString>) -> Stateful<Div> {
    let text = text.into();
    hover_tooltip(
        element,
        Align::Center,
        TooltipGroup::Controls,
        move |window, cx| {
            gpui_kit::component::tooltip::Tooltip::new(text.clone()).build(window, cx)
        },
    )
}
