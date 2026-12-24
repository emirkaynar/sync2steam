//! Instrumentation for the ignored, workspace-free Windows test only.
use gpui_kit::{
    App, Context, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput,
    ScrollHandle, Window,
    base::{Placement, TooltipTransition},
    point, px,
};
use std::time::{Duration, Instant};

pub(super) fn prepare(window: &mut Window, cx: &mut Context<super::Desktop>) {
    if std::env::var_os("SYNC2STEAM_FIXTURE_GAME_MENU").is_some() {
        let desktop = cx.entity();
        let list = std::env::var("SYNC2STEAM_FIXTURE_GAME_MENU").as_deref() == Ok("list");
        window.on_next_frame(move |window, cx| {
            desktop.update(cx, |view, cx| view.change_view(!list, window, cx));
            window.focus(&desktop.read(cx).library_results_focus.clone(), cx);
            let count = desktop.read(cx).library.rows.len();
            let tooltips = super::design::hover_tooltips(window, cx).unwrap();
            let observed = tooltips.fixture_transition.clone();
            let alignment = tooltips.fixture_alignment.clone();
            if list {tooltips.fixture_check_flip.set(true); window.refresh();}
            desktop.update(cx, |_, cx| {
                cx.spawn_in(window, async move |desktop, cx| {
                    // Wait for the view switch and GPUI's native focus to settle.
                    cx.background_executor().timer(Duration::from_millis(150)).await;
                    let desktop_entity = desktop.upgrade().expect("fixture desktop");
                    cx.update(|window, cx| {
                        let position = desktop_entity.read(cx).fixture_menu_result(0).1;
                        move_pointer(position, window, cx);
                    }).unwrap();
                    cx.background_executor().timer(Duration::from_millis(350)).await;
                    assert!(observed.get().is_none(), "initial tooltip delay was skipped");
                    cx.background_executor().timer(Duration::from_millis(600)).await;
                    assert!(matches!(observed.get(), Some(TooltipTransition::Enter { .. })));
                    cx.update(|window, cx| {
                        let position = desktop_entity.read(cx).fixture_menu_result(1).1;
                        move_pointer(position, window, cx);
                    }).unwrap();
                    cx.background_executor().timer(Duration::from_millis(150)).await;
                    assert!(matches!(observed.get(), Some(TooltipTransition::Switch { previous, current, .. }) if previous != current),
                        "neighbor's tooltip should switch without another delay");
                    if list {
                        let (row, tooltip) = alignment.get().expect("list tooltip alignment");
                        assert_eq!(tooltip.placement, Some(Placement::Bottom));
                        assert!((tooltip.bounds.right() - row.right()).abs() <= px(1.));
                        assert!((tooltip.bounds.top() - row.bottom() - px(6.)).abs() <= px(1.));
                    } else {
                        assert!(alignment.get().is_none(), "grid should keep centered placement");
                    }
                    eprintln!("Game tooltip: delayed entrance, expected alignment, and immediate handoff");
                    observed.set(None);
                    let (settings, refresh) = cx.update(|window, cx| {
                        let view = desktop_entity.read(cx);
                        let scroll = if view.grid { &view.grid_scroll } else { &view.library_scroll };
                        let bounds = scroll.0.borrow().base_handle.bounds();
                        let settings = point(bounds.right() - px(16.), bounds.top() - px(24.));
                        let refresh = point(settings.x - px(40.), settings.y);
                        move_pointer(settings, window, cx);
                        (settings, refresh)
                    }).unwrap();
                    cx.background_executor().timer(Duration::from_millis(350)).await;
                    assert!(observed.get().is_none(), "game hover must not warm up toolbar hints");
                    cx.background_executor().timer(Duration::from_millis(600)).await;
                    assert!(matches!(observed.get(), Some(TooltipTransition::Enter { .. })));
                    cx.update(|window, cx| move_pointer(refresh, window, cx)).unwrap();
                    cx.background_executor().timer(Duration::from_millis(150)).await;
                    assert!(matches!(observed.get(), Some(TooltipTransition::Switch { previous, current, .. }) if previous.contains(&settings) && current.contains(&refresh)),
                        "toolbar hints should also switch without another delay");
                    eprintln!("Toolbar tooltip: fresh delay from game, then immediate handoff");
                    observed.set(None);
                    cx.update(|window, cx| {
                        let position = desktop_entity.read(cx).fixture_menu_result(0).1;
                        move_pointer(position, window, cx);
                    }).unwrap();
                    cx.background_executor().timer(Duration::from_millis(350)).await;
                    assert!(observed.get().is_none(), "toolbar hover must not warm up game tooltips");
                    cx.background_executor().timer(Duration::from_millis(600)).await;
                    assert!(matches!(observed.get(), Some(TooltipTransition::Enter { .. })));
                    cx.update(|window, _| {
                        exercise_menu_pointer(desktop_entity, 0, count, window);
                    }).unwrap();
                }).detach();
            });
        });
    }
    let probe = std::env::var_os("SYNC2STEAM_FIXTURE_SCROLL").is_some();
    let dpi = match std::env::var("SYNC2STEAM_FIXTURE_DPI").as_deref() {
        Ok("96") => Some(96),
        Ok("120") => Some(120),
        Ok("192") => Some(192),
        _ => None,
    };
    cx.on_next_frame(window, move |view, window, _| {
        if let Some(dpi) = dpi {
            simulate_dpi(window, dpi);
        }
        if probe {
            let scroll = view.grid_scroll.0.borrow().base_handle.clone();
            sample_frame(scroll, window, Vec::with_capacity(181), Instant::now());
        }
    });
}

// Test the same positioner used by list rows against a trigger at the viewport edge.
pub(super) fn check_tooltip_flip(window: &mut Window, cx: &mut App) {
    use gpui_kit::{
        AvailableSpace, Bounds, IntoElement, ParentElement, Styled, base::Align, div, size,
    };

    let row = Bounds::new(
        point(px(40.), window.viewport_size().height - px(48.)),
        size(px(400.), px(44.)),
    );
    let mut probe = super::tooltips::aligned_positioner(row, Align::End)
        .on_position(move |position| {
            assert_eq!(position.placement, Some(Placement::Top));
            assert_eq!(position.bounds.right(), row.right());
            assert_eq!(position.bounds.bottom(), row.top() - px(6.));
            eprintln!("List tooltip: top-right fallback within the viewport");
        })
        .child(div().w(px(160.)).h(px(50.)))
        .into_any_element();
    probe.prepaint_as_root(
        point(px(0.), px(0.)),
        size(AvailableSpace::MaxContent, AvailableSpace::MaxContent),
        window,
        cx,
    );
}

// Exercise GPUI's WM_DPICHANGED handler in this process. Windows continues
// to draw the native frame and report monitor DPI at the physical scale.
fn simulate_dpi(window: &Window, dpi: usize) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::{
        Foundation::{HWND, RECT},
        UI::WindowsAndMessaging::{
            GetWindowRect, GetWindowThreadProcessId, SendMessageW, WM_DPICHANGED,
        },
    };
    let RawWindowHandle::Win32(raw) = HasWindowHandle::window_handle(window)
        .expect("native fixture window")
        .as_raw()
    else {
        return;
    };
    let handle = raw.hwnd.get();
    // The UI thread must be free to process the synchronous resize.
    std::thread::spawn(move || {
        let hwnd = handle as HWND;
        let mut owner = 0;
        let mut rect = RECT::default();
        // SAFETY: Only the test window in this process receives the message.
        // The initialized suggested rectangle lives through synchronous dispatch.
        unsafe {
            GetWindowThreadProcessId(hwnd, &mut owner);
            if owner != std::process::id() || GetWindowRect(hwnd, &mut rect) == 0 {
                return;
            }
            rect.right += 1;
            SendMessageW(
                hwnd,
                WM_DPICHANGED,
                dpi | (dpi << 16),
                std::ptr::from_ref(&rect) as isize,
            );
        }
    });
}

// Callback cadence includes the scheduler and CPU work. It is not a GPU
// presentation trace. A short library bounces at its boundaries.
fn sample_frame(scroll: ScrollHandle, window: &Window, mut times: Vec<u128>, last: Instant) {
    window.on_next_frame(move |window, _: &mut App| {
        let now = Instant::now();
        times.push(now.duration_since(last).as_micros());
        let max = scroll.max_offset().y.to_f64();
        if times.len() == 181 {
            let samples = &mut times[1..];
            samples.sort_unstable();
            eprintln!(
                "fixture scroll: {} intervals, p50={}us p95={}us max={}us extent={max:.0}px",
                samples.len(),
                samples[89],
                samples[170],
                samples[179]
            );
            return;
        }
        if max > 0. {
            let distance = times.len() as f64 * 48. % (max * 2.);
            scroll.set_offset(point(px(0.), -px(distance.min(max * 2. - distance) as f32)));
        }
        window.refresh();
        sample_frame(scroll, window, times, now);
    });
}

fn move_pointer(position: gpui_kit::Point<gpui_kit::Pixels>, window: &mut Window, cx: &mut App) {
    window.dispatch_event(
        PlatformInput::MouseMove(MouseMoveEvent {
            position,
            ..Default::default()
        }),
        cx,
    );
}

// Exercise outside-click capture and the new target's bubble listener in the same dispatch.
fn exercise_menu_pointer(
    desktop: gpui_kit::Entity<super::Desktop>,
    step: usize,
    count: usize,
    window: &mut Window,
) {
    window.on_next_frame(move |window, cx| {
        let view = desktop.read(cx);
        if step == 3 {
            assert!(view.game_menu.is_none());
            exercise_menu(desktop, 0, count, window);
            return;
        }
        if step > 0 {
            let (expected, _) = view.fixture_menu_result(2 - step);
            let target = view
                .game_menu
                .as_ref()
                .expect("right click should open a game menu");
            assert_eq!(target.fixture_target(), &expected);
            assert!(view.library.selected.is_empty());
        }
        if step == 2 {
            window.dispatch_keystroke(gpui_kit::Keystroke::parse("escape").unwrap(), cx);
        } else {
            let (_, position) = view.fixture_menu_result(1 - step);
            window.dispatch_event(
                PlatformInput::MouseDown(MouseDownEvent {
                    button: MouseButton::Right,
                    position,
                    click_count: 1,
                    ..Default::default()
                }),
                cx,
            );
            window.dispatch_event(
                PlatformInput::MouseUp(MouseUpEvent {
                    button: MouseButton::Right,
                    position,
                    click_count: 1,
                    ..Default::default()
                }),
                cx,
            );
        }
        exercise_menu_pointer(desktop, step + 1, count, window);
    });
}

// Dispatch through GPUI so the native fixture exercises focus and key routing.
fn exercise_menu(
    desktop: gpui_kit::Entity<super::Desktop>,
    step: usize,
    count: usize,
    window: &mut Window,
) {
    window.on_next_frame(move |window, cx| {
        let view = desktop.read(cx);
        assert!(view.workspace.is_none());
        let menu = view.game_menu.is_some();
        let rows = view.library.rows.len();
        eprintln!("Game menu step {step}: menu={menu} rows={rows}");
        match step {
            1..=5 => assert!(menu),
            6..=9 => assert!(!menu),
            _ => {}
        }
        assert_eq!(rows, count - usize::from(step >= 7));
        if step == 8 {
            assert!(view.current_product().is_some());
        }
        let keys = [
            "shift-f10",
            "a",
            "left",
            "s",
            "escape",
            "escape",
            "ctrl-h",
            "f2",
            "escape",
        ];
        if let Some(key) = keys.get(step) {
            window.dispatch_keystroke(gpui_kit::Keystroke::parse(key).unwrap(), cx);
            exercise_menu(desktop, step + 1, count, window);
        } else {
            window.remove_window();
        }
    });
}
