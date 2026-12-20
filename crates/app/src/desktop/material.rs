//! Native window material and the OS preferences that affect it.

use gpui_kit::{Context, Window};

use crate::{
    desktop::{appearance::ContrastColors, shell::Desktop},
    settings::WindowMaterial,
};

#[derive(Default)]
pub(crate) struct SystemColors {
    pub accent: Option<u32>,
    pub contrast: Option<ContrastColors>,
}

#[cfg(not(windows))]
pub(crate) fn system_colors() -> SystemColors {
    SystemColors::default()
}

#[cfg(windows)]
pub(crate) fn system_colors() -> SystemColors {
    use windows::UI::ViewManagement::{UIColorType, UISettings};

    let accent = UISettings::new()
        .and_then(|settings| settings.GetColorValue(UIColorType::Accent))
        .ok()
        .map(|color| u32::from_be_bytes([0, color.R, color.G, color.B]));
    let contrast = (high_contrast() == Some(true)).then(system_contrast_colors);
    SystemColors { accent, contrast }
}

#[cfg(not(windows))]
pub(crate) fn apply_preference(
    _: WindowMaterial,
    _: &mut Window,
    _: &mut Context<Desktop>,
) -> bool {
    false
}

#[cfg(windows)]
pub(crate) fn apply_preference(
    preference: WindowMaterial,
    window: &mut Window,
    cx: &mut Context<Desktop>,
) -> bool {
    use gpui_kit::{WindowBackgroundAppearance, component::ActiveTheme};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows::UI::ViewManagement::UISettings;
    use windows_sys::Win32::Graphics::Dwm::{
        DWMSBT_NONE, DWMSBT_TRANSIENTWINDOW, DWMWA_SYSTEMBACKDROP_TYPE,
        DWMWA_USE_IMMERSIVE_DARK_MODE,
    };

    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        window.set_background_appearance(WindowBackgroundAppearance::Opaque);
        return false;
    };
    let RawWindowHandle::Win32(raw) = handle.as_raw() else {
        window.set_background_appearance(WindowBackgroundAppearance::Opaque);
        return false;
    };
    let hwnd = raw.hwnd.get() as windows_sys::Win32::Foundation::HWND;
    let contrast = high_contrast();
    set_dwm_attribute(
        hwnd,
        DWMWA_USE_IMMERSIVE_DARK_MODE,
        i32::from(cx.theme().mode.is_dark() && contrast == Some(false)),
    );

    let effects_enabled = UISettings::new()
        .and_then(|settings| settings.AdvancedEffectsEnabled())
        .ok();
    if effects_allowed(
        contrast,
        effects_enabled,
        has_composition_surface(hwnd),
        battery_saver_off(),
    ) && system_backdrop(hwnd).is_some()
    {
        let (appearance, backdrop) = backdrop_for(preference);
        window.set_background_appearance(appearance);
        // The pinned GPUI backend selects the DWM backdrop for both Mica modes.
        // For Acrylic, use Mica's alpha clear and replace its DWM backdrop type.
        let applied = backdrop != DWMSBT_TRANSIENTWINDOW
            || set_dwm_attribute(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, backdrop);
        if applied && system_backdrop(hwnd) == Some(backdrop) {
            return true;
        }
    }

    window.set_background_appearance(WindowBackgroundAppearance::Opaque);
    // GPUI's opaque setter disables the accent policy. Clear the DWM backdrop
    // separately, even if DWM readback just failed.
    set_dwm_attribute(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, DWMSBT_NONE);
    false
}

#[cfg(windows)]
fn backdrop_for(preference: WindowMaterial) -> (gpui_kit::WindowBackgroundAppearance, i32) {
    use gpui_kit::WindowBackgroundAppearance::{MicaAltBackdrop, MicaBackdrop};
    use windows_sys::Win32::Graphics::Dwm::{
        DWMSBT_MAINWINDOW, DWMSBT_TABBEDWINDOW, DWMSBT_TRANSIENTWINDOW,
    };

    match preference {
        WindowMaterial::Mica => (MicaBackdrop, DWMSBT_MAINWINDOW),
        WindowMaterial::MicaAlt => (MicaAltBackdrop, DWMSBT_TABBEDWINDOW),
        WindowMaterial::Acrylic => (MicaBackdrop, DWMSBT_TRANSIENTWINDOW),
    }
}

#[cfg(windows)]
fn effects_allowed(
    high_contrast: Option<bool>,
    effects_enabled: Option<bool>,
    composition_surface: bool,
    battery_saver_off: bool,
) -> bool {
    high_contrast == Some(false)
        && effects_enabled == Some(true)
        && composition_surface
        && battery_saver_off
}

#[cfg(windows)]
fn has_composition_surface(hwnd: windows_sys::Win32::Foundation::HWND) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GWL_EXSTYLE, GetWindowLongPtrW, WS_EX_NOREDIRECTIONBITMAP,
    };

    // The pinned GPUI backend sets this style only for its DirectComposition
    // swap chain. The HWND swap chain ignores alpha.
    // SAFETY: The HWND belongs to a borrowed GPUI window. The call copies its
    // extended style, and a zero return also fails the style check.
    let style = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) };
    style as u32 & WS_EX_NOREDIRECTIONBITMAP != 0
}

#[cfg(windows)]
fn high_contrast() -> Option<bool> {
    use windows::UI::ViewManagement::AccessibilitySettings;

    AccessibilitySettings::new()
        .and_then(|settings| settings.HighContrast())
        .ok()
}

#[cfg(windows)]
fn system_backdrop(hwnd: windows_sys::Win32::Foundation::HWND) -> Option<i32> {
    use windows_sys::Win32::Graphics::Dwm::{DWMWA_SYSTEMBACKDROP_TYPE, DwmGetWindowAttribute};

    let mut backdrop = 0i32;
    // SAFETY: The HWND belongs to a borrowed GPUI window. DWM writes a single
    // four-byte enum to initialized stack storage within this synchronous call.
    let result = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE as u32,
            std::ptr::from_mut(&mut backdrop).cast(),
            size_of::<i32>() as u32,
        )
    };
    (result >= 0).then_some(backdrop)
}

#[cfg(windows)]
fn set_dwm_attribute(
    hwnd: windows_sys::Win32::Foundation::HWND,
    attribute: i32,
    value: i32,
) -> bool {
    use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;

    // SAFETY: The window owns this HWND. These DWM attributes take a four-byte
    // integer or BOOL, and the stack value remains live for the synchronous call.
    let result = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            attribute as u32,
            std::ptr::from_ref(&value).cast(),
            size_of::<i32>() as u32,
        )
    };
    result >= 0
}

#[cfg(windows)]
fn battery_saver_off() -> bool {
    use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};

    let mut status = SYSTEM_POWER_STATUS::default();
    // SAFETY: status is writable storage for the returned structure.
    unsafe { GetSystemPowerStatus(&mut status) != 0 && status.SystemStatusFlag == 0 }
}

#[cfg(windows)]
fn system_contrast_colors() -> ContrastColors {
    use windows_sys::Win32::Graphics::Gdi::{
        COLOR_GRAYTEXT, COLOR_HIGHLIGHT, COLOR_HIGHLIGHTTEXT, COLOR_WINDOW, COLOR_WINDOWTEXT,
        GetSysColor, SYS_COLOR_INDEX,
    };

    fn rgb(index: SYS_COLOR_INDEX) -> u32 {
        // SAFETY: The caller supplies a valid system color constant.
        let [r, g, b, _] = unsafe { GetSysColor(index) }.to_le_bytes();
        u32::from_be_bytes([0, r, g, b])
    }

    ContrastColors {
        background: rgb(COLOR_WINDOW),
        foreground: rgb(COLOR_WINDOWTEXT),
        disabled: rgb(COLOR_GRAYTEXT),
        highlight: rgb(COLOR_HIGHLIGHT),
        highlight_text: rgb(COLOR_HIGHLIGHTTEXT),
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn effects_require_known_and_permissive_system_policy() {
        assert!(effects_allowed(Some(false), Some(true), true, true));
        for (contrast, effects, composition, battery) in [
            (Some(true), Some(true), true, true),
            (None, Some(true), true, true),
            (Some(false), Some(false), true, true),
            (Some(false), None, true, true),
            (Some(false), Some(true), false, true),
            (Some(false), Some(true), true, false),
        ] {
            assert!(!effects_allowed(contrast, effects, composition, battery));
        }
    }

    #[test]
    fn each_preference_selects_its_system_backdrop() {
        use gpui_kit::WindowBackgroundAppearance::{MicaAltBackdrop, MicaBackdrop};
        use windows_sys::Win32::Graphics::Dwm::{
            DWMSBT_MAINWINDOW, DWMSBT_TABBEDWINDOW, DWMSBT_TRANSIENTWINDOW,
        };

        for (preference, expected_appearance, expected_backdrop) in [
            (WindowMaterial::Mica, MicaBackdrop, DWMSBT_MAINWINDOW),
            (
                WindowMaterial::MicaAlt,
                MicaAltBackdrop,
                DWMSBT_TABBEDWINDOW,
            ),
            (
                WindowMaterial::Acrylic,
                MicaBackdrop,
                DWMSBT_TRANSIENTWINDOW,
            ),
        ] {
            let (appearance, backdrop) = backdrop_for(preference);
            assert!(appearance == expected_appearance);
            assert_eq!(backdrop, expected_backdrop);
        }
    }
}
