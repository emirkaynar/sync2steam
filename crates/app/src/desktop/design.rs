use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
};

use gpui_kit::component::ActiveTheme;
use gpui_kit::{
    Anchor, App, AvailableSpace, BoxShadow, Context, DispatchPhase, Div, ElementId, FocusHandle,
    Global, Hsla, InteractiveElement, IntoElement, MouseDownEvent, MouseMoveEvent, ParentElement,
    ScrollEvent, SharedString, Stateful, Styled, WeakFocusHandle, Window, WindowId, anchored,
    canvas, div, point, px, rgb, size,
};

use super::{
    Desktop,
    appearance::Palette,
    tooltips::{HoverTooltips, hover_hint},
};

pub const GAP: f32 = 12.;
pub const INSET: f32 = 12.;
pub const RADIUS: f32 = 14.;
pub const SMALL: f32 = 4.;
pub const ICON_RADIUS: f32 = 8.;
pub const RING_STROKE: f32 = 2.;
pub const RING_EXTENT: f32 = RING_STROKE * 2.;
pub const CONTROL: f32 = 10.;
pub const PILL: f32 = 999.;

/// Only the outer containers sample the OS material. Controls, art overlays
/// and text fields keep opaque backing colors.
#[derive(Clone, Copy)]
pub(crate) enum Surface {
    Panel,
    Pill,
    Dialog,
    Popover,
}

impl Surface {
    pub(crate) fn opacity_percent(self, dark: bool, material_active: bool) -> u32 {
        if !material_active {
            return 100;
        }
        let (dark_alpha, light_alpha) = match self {
            Self::Panel => (80, 85),
            Self::Pill => (88, 92),
            Self::Dialog | Self::Popover => return 100,
        };
        if dark { dark_alpha } else { light_alpha }
    }

    pub(crate) fn fill(self, cx: &App, material_active: bool) -> Hsla {
        let colors = Palette::read(cx);
        let color = match self {
            Self::Pill => colors.raised,
            _ => colors.surface,
        };
        let percent = self.opacity_percent(
            cx.theme().mode.is_dark(),
            material_active && !high_contrast(),
        );
        Hsla {
            a: percent as f32 / 100.,
            ..color
        }
    }
}

pub(crate) struct Tokens {
    pub island: Hsla,
    pub border: Hsla,
    pub hover: Hsla,
    pub selected: Hsla,
    pub primary: Hsla,
    pub pill: Hsla,
    pub scrim: Hsla,
}

impl Tokens {
    pub(crate) fn read(cx: &App) -> Self {
        let palette = Palette::read(cx);
        let contrast = high_contrast();
        Self {
            island: opaque(palette.surface),
            border: opaque(palette.line),
            hover: opaque(cx.theme().list_hover),
            selected: opaque(palette.active),
            primary: opaque(palette.accent),
            pill: opaque(palette.raised),
            scrim: if contrast {
                palette.background.opacity(0.72)
            } else {
                Hsla::from(rgb(0x000000)).opacity(0.45)
            },
        }
    }
}

fn opaque(color: Hsla) -> Hsla {
    Hsla { a: 1., ..color }
}

pub fn island(element: Div, kind: Surface, active: bool, cx: &App) -> Div {
    let tokens = Tokens::read(cx);
    let surface = element
        .rounded(px(RADIUS))
        .bg(kind.fill(cx, active))
        .border_1()
        .border_color(tokens.border);
    if high_contrast() {
        surface
    } else {
        surface.shadow(vec![
            BoxShadow::new(px(0.), px(3.), Hsla::from(rgb(0x000000)).opacity(0.17))
                .blur_radius(px(12.)),
        ])
    }
}

pub fn ring(element: Stateful<Div>, radius: f32, cx: &App) -> Stateful<Div> {
    if keyboard(cx) {
        let shadows = focus_shadows(cx);
        element
            .rounded(px(radius))
            .focus(move |style| style.shadow(shadows))
    } else {
        element
    }
}

/// Paint the same indicator for an explicitly active item. Its caller decides
/// whether the item's owning focus scope should show a keyboard indicator.
pub fn ring_style(element: Div, radius: f32, cx: &App) -> Div {
    element.rounded(px(radius)).shadow(focus_shadows(cx))
}

fn focus_colors(palette: &Palette, contrast: bool) -> (Hsla, Hsla) {
    if contrast {
        return (opaque(palette.text), opaque(palette.background));
    }
    let black = rgb(0x000000).into();
    let white = rgb(0xffffff).into();
    if palette.surface.l >= 0.5 {
        (black, white)
    } else {
        (white, black)
    }
}

pub(crate) fn focus_shadows(cx: &App) -> Vec<BoxShadow> {
    let (outer, inner) = focus_colors(&Palette::read(cx), high_contrast());
    // The outer stroke starts 2 px beyond the edge. The solid inner stroke
    // keeps it distinct from the control even over variable artwork.
    vec![
        BoxShadow::new(px(0.), px(0.), outer).spread_radius(px(RING_EXTENT)),
        BoxShadow::new(px(0.), px(0.), inner).spread_radius(px(RING_STROKE)),
    ]
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Modality {
    #[default]
    Pointer,
    Keyboard,
}

impl Modality {
    fn press(&mut self, next: Self) -> bool {
        let changed = *self != next;
        *self = next;
        changed
    }
}

#[derive(Default)]
struct WindowDesign {
    modality: Cell<Modality>,
    hint_handles: RefCell<HashMap<ElementId, WeakFocusHandle>>,
    tooltips: Option<HoverTooltips>,
}

#[derive(Default)]
struct DesignWindows(HashMap<WindowId, WindowDesign>);

impl Global for DesignWindows {}

#[derive(Clone, Copy)]
struct Frame {
    window: WindowId,
    high_contrast: bool,
}

// App-only styling helpers resolve the window explicitly scoped by render.
// The persistent input state is separately keyed by GPUI's window identity.
thread_local! {
    static FRAME: Cell<Option<Frame>> = const { Cell::new(None) };
}

pub(crate) struct FrameGuard(Option<Frame>);

impl Drop for FrameGuard {
    fn drop(&mut self) {
        FRAME.set(self.0);
    }
}

/// Keep the guard for the duration of Desktop::render. Lazy render callbacks
/// using App-only styling helpers can enter the same scope with their Window.
pub(crate) fn begin_frame(window: &Window, high_contrast: bool, cx: &App) -> FrameGuard {
    let window = window.window_handle().window_id();
    if let Some(state) = window_design(window, cx) {
        state
            .hint_handles
            .borrow_mut()
            .retain(|_, handle| handle.upgrade().is_some());
    }
    FrameGuard(FRAME.replace(Some(Frame {
        window,
        high_contrast,
    })))
}

fn high_contrast() -> bool {
    FRAME.get().is_some_and(|frame| frame.high_contrast)
}

fn window_design(window: WindowId, cx: &App) -> Option<&WindowDesign> {
    cx.try_global::<DesignWindows>()?.0.get(&window)
}

pub(super) fn hover_tooltips(window: &Window, cx: &App) -> Option<HoverTooltips> {
    window_design(window.window_handle().window_id(), cx)?
        .tooltips
        .clone()
}

pub fn keyboard(cx: &App) -> bool {
    FRAME
        .get()
        .and_then(|frame| window_design(frame.window, cx))
        .is_some_and(|state| state.modality.get() == Modality::Keyboard)
}

fn press(modality: Modality, window: &mut Window, cx: &mut App) {
    let id = window.window_handle().window_id();
    if let Some(state) = window_design(id, cx) {
        let mut current = state.modality.get();
        if current.press(modality) {
            state.modality.set(current);
            window.refresh();
        }
    }
}

pub fn init(window: &mut Window, cx: &mut Context<Desktop>) {
    let id = window.window_handle().window_id();
    let tooltips = HoverTooltips::new(cx);
    cx.default_global::<DesignWindows>()
        .0
        .entry(id)
        .or_default()
        .tooltips = Some(tooltips);
    let interceptor = cx.intercept_keystrokes(move |_, window, cx| {
        if window.window_handle().window_id() == id {
            press(Modality::Keyboard, window, cx);
            if let Some(tooltips) = hover_tooltips(window, cx) {
                tooltips.dismiss(cx);
            }
        }
    });
    cx.on_release(move |_, cx| {
        drop(interceptor);
        cx.default_global::<DesignWindows>().0.remove(&id);
    })
    .detach();
}

pub fn capture(root: Stateful<Div>, cx: &mut Context<Desktop>) -> Stateful<Div> {
    // The window dispatches this listener irrespective of hitboxes, so modal
    // overlays and obscured areas participate. An absolute canvas adds no
    // layout space and does not insert a hitbox.
    let tooltips = FRAME
        .get()
        .and_then(|frame| window_design(frame.window, cx))
        .and_then(|state| state.tooltips.clone());
    root.children(tooltips.map(|tooltips| tooltips.layer()))
        .child(
            canvas(
                |_, _, _| (),
                |_, (), window, _| {
                    window.on_mouse_event(|_: &MouseDownEvent, phase, window, cx| {
                        if phase == DispatchPhase::Capture {
                            press(Modality::Pointer, window, cx);
                            if let Some(tooltips) = hover_tooltips(window, cx) {
                                tooltips.pointer_pressed(cx);
                            }
                        }
                    });
                    window.on_mouse_event(|event: &MouseMoveEvent, phase, window, cx| {
                        if phase == DispatchPhase::Capture
                            && let Some(tooltips) = hover_tooltips(window, cx)
                        {
                            tooltips.pointer_moved(event.position);
                        }
                    });
                    window.on_mouse_event(|_: &ScrollEvent, phase, window, cx| {
                        if phase == DispatchPhase::Capture
                            && let Some(tooltips) = hover_tooltips(window, cx)
                        {
                            tooltips.dismiss(cx);
                        }
                    });
                },
            )
            .absolute()
            .size_0(),
        )
}

/// Applies a hint and tracks focus for a control with a unique ID within the
/// window. Use `hint_for` when the control already owns its focus handle.
pub fn hint(mut element: Stateful<Div>, text: impl Into<SharedString>, cx: &App) -> Stateful<Div> {
    let id = element.interactivity().element_id.clone();
    let state = FRAME
        .get()
        .and_then(|frame| window_design(frame.window, cx));
    if let (Some(id), Some(state)) = (id, state) {
        let mut handles = state.hint_handles.borrow_mut();
        let handle = handles
            .get(&id)
            .and_then(WeakFocusHandle::upgrade)
            .unwrap_or_else(|| {
                let handle = cx.focus_handle().tab_stop(true);
                handles.insert(id, handle.downgrade());
                handle
            });
        hint_for(element, &handle, text, cx)
    } else {
        attach_hint(element, None, text.into())
    }
}

pub fn hint_for(
    element: Stateful<Div>,
    focus: &FocusHandle,
    text: impl Into<SharedString>,
    _: &App,
) -> Stateful<Div> {
    attach_hint(element.track_focus(focus), Some(focus.clone()), text.into())
}

fn keyboard_focus(focus: &FocusHandle, window: &Window, cx: &App) -> bool {
    window.is_window_active()
        && focus.is_focused(window)
        && window_design(window.window_handle().window_id(), cx)
            .is_some_and(|state| state.modality.get() == Modality::Keyboard)
}

fn attach_hint(
    element: Stateful<Div>,
    focus: Option<FocusHandle>,
    text: SharedString,
) -> Stateful<Div> {
    let element = hover_hint(element, text.clone());

    let Some(focus) = focus else {
        return element;
    };
    element.child(
        canvas(
            move |bounds, window, cx| {
                if !keyboard_focus(&focus, window, cx) {
                    return;
                }
                let mut tooltip = anchored()
                    .attach(bounds, Anchor::BottomLeft)
                    .offset(point(px(0.), px(6.)))
                    .child(hint_surface(text, cx))
                    .into_any_element();
                tooltip.layout_as_root(
                    size(AvailableSpace::MaxContent, AvailableSpace::MaxContent),
                    window,
                    cx,
                );
                window.defer_draw(tooltip, point(px(0.), px(0.)), usize::MAX, None);
            },
            |_, (), _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full(),
    )
}

fn hint_surface(text: SharedString, cx: &App) -> Div {
    let palette = Palette::read(cx);
    div()
        .max_w(px(280.))
        .rounded(px(CONTROL))
        .bg(opaque(palette.surface))
        .border_1()
        .border_color(palette.line)
        .px(px(8.))
        .py(px(4.))
        .text_sm()
        .text_color(palette.text)
        .child(text)
}

#[cfg(test)]
mod tests {
    use gpui_kit::{Hsla, Rgba};

    use super::{Modality, Palette, focus_colors, rgb};

    #[test]
    fn presses_switch_only_the_receiving_window() {
        let mut first = Modality::default();
        let mut second = Modality::default();

        assert!(first.press(Modality::Keyboard));
        assert!(!first.press(Modality::Keyboard));
        assert!(!second.press(Modality::Pointer));
        assert!(second.press(Modality::Keyboard));
        assert!(first.press(Modality::Pointer));
        assert!(!second.press(Modality::Keyboard));
        assert!(!first.press(Modality::Pointer));
    }

    fn luminance(color: Hsla) -> f32 {
        let Rgba { r, g, b, .. } = color.into();
        let linear = |channel: f32| {
            if channel <= 0.04045 {
                channel / 12.92
            } else {
                ((channel + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
    }

    fn contrast(first: Hsla, second: Hsla) -> f32 {
        let first = luminance(first);
        let second = luminance(second);
        (first.max(second) + 0.05) / (first.min(second) + 0.05)
    }

    fn palette(background: u32, surface: u32, text: u32) -> Palette {
        let background = rgb(background).into();
        let surface = rgb(surface).into();
        let text = rgb(text).into();
        Palette {
            background,
            surface,
            line: text,
            text,
            accent: text,
            accent_text: background,

            muted: text,
            raised: surface,
            active: surface,
        }
    }

    #[test]
    fn focus_strokes_contrast_with_each_other_and_both_theme_surfaces() {
        for palette in [
            palette(0x202020, 0x2b2b2b, 0xf5f5f5),
            palette(0xf3f3f3, 0xffffff, 0x1c1c1c),
        ] {
            let (outer, inner) = focus_colors(&palette, false);
            assert!(contrast(outer, inner) >= 3.);
            for surface in [palette.background, palette.surface] {
                assert!(contrast(outer, surface) >= 3.);
            }

            // A ring can touch cover art at any luminance.
            for level in 0..=255 {
                let backdrop = rgb(level * 0x010101).into();
                assert!(contrast(outer, backdrop).max(contrast(inner, backdrop)) >= 3.);
            }
        }
    }

    #[test]
    fn contrast_theme_uses_system_foreground_and_background() {
        for palette in [
            palette(0x000000, 0x000000, 0xffff00),
            palette(0xffffff, 0xffffff, 0x121212),
        ] {
            let (outer, inner) = focus_colors(&palette, true);
            assert_eq!(outer, palette.text);
            assert_eq!(inner, palette.background);
            assert!(contrast(outer, inner) >= 3.);
        }
    }
}
