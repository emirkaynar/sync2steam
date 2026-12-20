//! Instrumentation for the ignored, workspace-free Windows test only.
use gpui_kit::{App, Context, ScrollHandle, Window, point, px};
use std::time::Instant;

pub(super) fn prepare(window: &mut Window, cx: &mut Context<super::Desktop>) {
    if std::env::var_os("SYNC2STEAM_FIXTURE_GAME_MENU").is_some() {
        let desktop = cx.entity();
        let list = std::env::var("SYNC2STEAM_FIXTURE_GAME_MENU").as_deref() == Ok("list");
        window.on_next_frame(move |window, cx| {
            desktop.update(cx, |view, cx| view.change_view(!list, window, cx));
            window.focus(&desktop.read(cx).library_results_focus.clone(), cx);
            let count = desktop.read(cx).library.rows.len();
            exercise_menu(desktop, 0, count, window);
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
