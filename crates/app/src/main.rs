#![cfg_attr(all(windows, feature = "desktop"), windows_subsystem = "windows")]

use std::{ffi::OsString, process::ExitCode};

mod artwork;
#[cfg(windows)]
mod background_updates;
mod backups;
mod cli;
#[cfg(all(windows, feature = "desktop"))]
mod desktop;
mod diagnostics;
mod epic_source;
mod gog_source;
mod launch;
mod library;
mod platform;
mod settings;
mod state;
mod steam_sync;
#[cfg(any(test, all(windows, feature = "desktop")))]
mod title;
mod workspace;

fn main() -> ExitCode {
    let arguments: Vec<OsString> = std::env::args_os().skip(1).collect();
    match arguments.as_slice() {
        [] => open_desktop(),
        [command, token] if command == "--launch" => {
            match token
                .to_str()
                .ok_or_else(|| "Invalid Sync2Steam launch token.".to_owned())
                .and_then(|token| workspace::Workspace::open()?.dispatch(token))
            {
                Ok(()) => ExitCode::SUCCESS,
                Err(message) => {
                    report_launch_error(&message);
                    ExitCode::FAILURE
                }
            }
        }
        _ => {
            #[cfg(all(windows, feature = "desktop"))]
            attach_cli_console();
            cli::run(&arguments)
        }
    }
}

fn report_launch_error(message: &str) {
    #[cfg(all(windows, feature = "desktop"))]
    {
        use windows_sys::{
            Win32::{
                Foundation::INVALID_HANDLE_VALUE,
                System::Console::{GetStdHandle, STD_ERROR_HANDLE},
                UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW},
            },
            core::w,
        };
        // SAFETY: the message and caption are NUL-terminated for the duration of the call.
        unsafe {
            let stderr = GetStdHandle(STD_ERROR_HANDLE);
            if stderr.is_null() || stderr == INVALID_HANDLE_VALUE {
                let message: Vec<_> = message.encode_utf16().chain(std::iter::once(0)).collect();
                MessageBoxW(
                    std::ptr::null_mut(),
                    message.as_ptr(),
                    w!("Sync2Steam launch"),
                    MB_OK | MB_ICONERROR,
                );
                return;
            }
        }
    }
    eprintln!("{message}");
}

#[cfg(all(windows, feature = "desktop"))]
fn attach_cli_console() {
    use windows_sys::Win32::{
        Foundation::INVALID_HANDLE_VALUE,
        System::Console::{
            ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE,
            STD_OUTPUT_HANDLE, SetStdHandle,
        },
    };
    // SAFETY: console APIs affect only this process. Preserve any explicitly
    // inherited pipe/file handles and never detach or close a borrowed handle.
    unsafe {
        let handles = [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE]
            .map(|kind| (kind, GetStdHandle(kind)));
        let valid = |handle: windows_sys::Win32::Foundation::HANDLE| {
            !handle.is_null() && handle != INVALID_HANDLE_VALUE
        };
        if handles.iter().any(|(_, handle)| !valid(*handle))
            && AttachConsole(ATTACH_PARENT_PROCESS) != 0
        {
            for (kind, handle) in handles.into_iter().filter(|(_, handle)| valid(*handle)) {
                SetStdHandle(kind, handle);
            }
        }
    }
}

#[cfg(all(windows, feature = "desktop"))]
fn open_desktop() -> ExitCode {
    use diagnostics::Event;

    let workspace = workspace::Workspace::open().ok();
    if let Some(workspace) = &workspace {
        workspace.log(Event::AppOpened);
    }
    let opened = desktop::run();
    if let Some(workspace) = &workspace {
        workspace.log(Event::AppClosed { opened });
    }
    if opened {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

#[cfg(not(all(windows, feature = "desktop")))]
fn open_desktop() -> ExitCode {
    cli::run(&[OsString::from("help")])
}
