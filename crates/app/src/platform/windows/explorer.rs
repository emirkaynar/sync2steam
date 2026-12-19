use std::{ffi::OsStr, os::windows::ffi::OsStrExt};
use windows::{
    Win32::{
        System::{
            Com::{
                CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
                CoUninitialize, IDispatch, IServiceProvider,
            },
            Variant::VARIANT,
        },
        UI::Shell::{
            IShellBrowser, IShellDispatch2, IShellFolderViewDual, IShellWindows,
            SID_STopLevelBrowser, SVGIO_BACKGROUND, SWC_DESKTOP, SWFO_NEEDDISPATCH, ShellWindows,
        },
    },
    core::{BSTR, Interface},
};

struct Apartment;

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: the guard is scoped to the thread that initialized COM.
        unsafe { CoUninitialize() };
    }
}

pub(super) fn open_uri(uri: &str) -> Result<(), String> {
    execute(OsStr::new(uri), None)
}

pub(super) fn execute(target: &OsStr, arguments: Option<&str>) -> Result<(), String> {
    let target = BSTR::from_wide(&target.encode_wide().collect::<Vec<_>>());
    execute_in_explorer(&target, arguments)
        .map_err(|error| format!("Explorer activation failed ({error})"))
}

fn execute_in_explorer(target: &BSTR, arguments: Option<&str>) -> windows::core::Result<()> {
    // SAFETY: all pointers refer to live local values or API constants. COM
    // interfaces drop before the apartment guard. The desktop view's
    // automation object executes the URI from the user's Explorer process.
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let _apartment = Apartment;
        let windows: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_ALL)?;
        let empty = VARIANT::default();
        let desktop_location = VARIANT::from(0i32); // CSIDL_DESKTOP
        let mut hwnd = 0;
        let desktop = windows.FindWindowSW(
            &desktop_location,
            &empty,
            SWC_DESKTOP,
            &mut hwnd,
            SWFO_NEEDDISPATCH,
        )?;
        let service: IServiceProvider = desktop.cast()?;
        let browser: IShellBrowser = service.QueryService(&SID_STopLevelBrowser)?;
        let view = browser.QueryActiveShellView()?;
        // SVGIO_BACKGROUND supports IDispatch. Query the returned automation
        // object separately for its folder-view interface.
        let background: IDispatch = view.GetItemObject(SVGIO_BACKGROUND)?;
        let folder: IShellFolderViewDual = background.cast()?;
        let shell: IShellDispatch2 = folder.Application()?.cast()?;
        let arguments =
            arguments.map_or_else(VARIANT::default, |value| VARIANT::from(BSTR::from(value)));
        shell.ShellExecute(
            target,
            &arguments,
            &empty,
            &VARIANT::from(BSTR::from("open")),
            &VARIANT::from(1),
        )
    }
}
