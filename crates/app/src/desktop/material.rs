//! Native window material and the OS preferences that affect it.

use gpui_kit::Window;

use crate::desktop::appearance::ContrastColors;

#[derive(Default)]
pub(crate) struct Material {
    pub mica: bool,
    pub accent: Option<u32>,
    pub contrast: Option<ContrastColors>,
}

#[cfg(not(windows))]
pub(crate) fn refresh(_: &Window, _: bool, _: bool) -> Material {
    Material::default()
}

#[cfg(windows)]
pub(crate) fn refresh(window: &Window, dark: bool, had_mica: bool) -> Material {
    use gpui_kit::WindowBackgroundAppearance;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows::UI::ViewManagement::{AccessibilitySettings, UIColorType, UISettings};
    use windows_sys::Win32::Graphics::Dwm::{
        DWMSBT_MAINWINDOW, DWMSBT_NONE, DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_IMMERSIVE_DARK_MODE,
    };

    let settings = UISettings::new().ok();
    let accent = settings
        .as_ref()
        .and_then(|settings| settings.GetColorValue(UIColorType::Accent).ok())
        .map(|color| u32::from_be_bytes([0, color.R, color.G, color.B]));
    let high_contrast = AccessibilitySettings::new()
        .and_then(|settings| settings.HighContrast())
        .ok();
    let contrast = (high_contrast == Some(true)).then(system_contrast_colors);
    let hwnd = HasWindowHandle::window_handle(window)
        .ok()
        .and_then(|handle| {
            if let RawWindowHandle::Win32(handle) = handle.as_raw() {
                Some(handle.hwnd.get() as windows_sys::Win32::Foundation::HWND)
            } else {
                None
            }
        });

    let mica = hwnd.is_some_and(|hwnd| {
        set_dwm_attribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            i32::from(dark && contrast.is_none()),
        );

        // The GPUI HWND swap chain ignores alpha without DirectComposition.
        let direct_composition = !std::env::var("GPUI_DISABLE_DIRECT_COMPOSITION")
            .is_ok_and(|value| value == "1" || value == "true");
        // DWM provides the opaque inactive Mica color. Removing the backdrop
        // during activation changes can expose the previous transparent frame.
        let use_mica = high_contrast == Some(false)
            && direct_composition
            && settings
                .as_ref()
                .and_then(|settings| settings.AdvancedEffectsEnabled().ok())
                == Some(true)
            && battery_saver_off();

        // Check the DWM result before allowing the UI to expose transparent pixels.
        // Builds earlier than Windows 11 22621 reject this attribute.
        use_mica
            && (had_mica || set_dwm_attribute(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, DWMSBT_MAINWINDOW))
    });

    if mica != had_mica {
        window.set_background_appearance(if mica {
            WindowBackgroundAppearance::MicaBackdrop
        } else {
            WindowBackgroundAppearance::Opaque
        });
        if !mica && let Some(hwnd) = hwnd {
            // GPUI restores its opaque clear color without clearing this attribute.
            set_dwm_attribute(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, DWMSBT_NONE);
        }
    }
    Material {
        mica,
        accent,
        contrast,
    }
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
    unsafe {
        DwmSetWindowAttribute(
            hwnd,
            attribute as u32,
            std::ptr::from_ref(&value).cast(),
            size_of::<i32>() as u32,
        ) >= 0
    }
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
