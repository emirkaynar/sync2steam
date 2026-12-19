use std::{fs, os::windows::io::AsRawHandle, path::Path};

use windows::{
    Win32::System::{
        Com::{
            CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
            CoUninitialize,
        },
        TaskScheduler::{
            IExecAction, IRegisteredTask, ITaskService, TASK_CREATE, TASK_LOGON_INTERACTIVE_TOKEN,
            TASK_LOGON_TYPE, TASK_RUNLEVEL_LUA, TASK_RUNLEVEL_TYPE, TASK_UPDATE, TaskScheduler,
        },
        Variant::VARIANT,
    },
    core::{BSTR, HRESULT, Interface, PWSTR},
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, LocalFree},
    Security::{
        Authorization::ConvertSidToStringSidW, GetTokenInformation, TOKEN_QUERY, TOKEN_USER,
        TokenUser,
    },
    System::Threading::{GetCurrentProcess, OpenProcessToken},
};

use super::{BackgroundSchedule, Task, TaskRegistration, TaskSchedulerBackend};
use crate::state;

pub(super) struct WindowsScheduler;

pub(super) fn on_ac_power() -> bool {
    use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};

    let mut status = SYSTEM_POWER_STATUS::default();
    // SAFETY: the output structure is valid for the duration of the call.
    (unsafe { GetSystemPowerStatus(&mut status) } != 0) && status.ACLineStatus == 1
}

pub(super) fn session_unlocked() -> bool {
    use windows_sys::Win32::System::RemoteDesktop::{
        WTS_CURRENT_SESSION, WTS_SESSIONSTATE_UNLOCK, WTSFreeMemory, WTSINFOEXW,
        WTSQuerySessionInformationW, WTSSessionInfoEx,
    };

    let mut buffer = std::ptr::null_mut();
    let mut bytes = 0;
    // SAFETY: the output pointers are valid. Windows owns the returned buffer
    // until WTSFreeMemory is called.
    unsafe {
        if WTSQuerySessionInformationW(
            std::ptr::null_mut(),
            WTS_CURRENT_SESSION,
            WTSSessionInfoEx,
            &mut buffer,
            &mut bytes,
        ) == 0
            || buffer.is_null()
        {
            return false;
        }
        let unlocked = if (bytes as usize) >= std::mem::size_of::<WTSINFOEXW>() {
            let info = buffer.cast::<WTSINFOEXW>().read_unaligned();
            info.Level == 1
                && info.Data.WTSInfoExLevel1.SessionFlags as u32 == WTS_SESSIONSTATE_UNLOCK
        } else {
            false
        };
        WTSFreeMemory(buffer.cast());
        unlocked
    }
}

struct Apartment;

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: matched to a successful CoInitializeEx on this thread.
        unsafe { CoUninitialize() }
    }
}

struct Token(windows_sys::Win32::Foundation::HANDLE);

impl Drop for Token {
    fn drop(&mut self) {
        // SAFETY: the handle belongs to this guard.
        unsafe { CloseHandle(self.0) };
    }
}

pub(super) fn user_sid() -> Result<String, String> {
    // SAFETY: Windows fills the owned token handle and the aligned token data
    // buffer. The SID is used only while the token data is live.
    unsafe {
        let mut handle = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut handle) == 0 {
            return Err("Windows could not identify the current Task Scheduler user.".into());
        }
        let token = Token(handle);
        let mut information = [0usize; 32];
        let mut size = 0;
        if GetTokenInformation(
            token.0,
            TokenUser,
            information.as_mut_ptr().cast(),
            std::mem::size_of_val(&information) as u32,
            &mut size,
        ) == 0
        {
            return Err("Windows could not read the current user token.".into());
        }
        let user = &*information.as_ptr().cast::<TOKEN_USER>();
        let mut sid = std::ptr::null_mut();
        if ConvertSidToStringSidW(user.User.Sid, &mut sid) == 0 {
            return Err("Windows could not format the current user identity.".into());
        }
        let string = PWSTR(sid).to_string();
        LocalFree(sid.cast());
        string.map_err(|_| "Windows returned an invalid user identity.".into())
    }
}

fn scheduler<T>(
    operation: impl FnOnce(&ITaskService) -> windows::core::Result<T>,
) -> Result<T, String> {
    // SAFETY: COM pointers remain in this call on the initializing thread.
    unsafe {
        let initialized = CoInitializeEx(None, COINIT_MULTITHREADED);
        let _apartment = if initialized == HRESULT(0x80010106u32 as i32) {
            // The host thread already chose another apartment model.
            None
        } else {
            initialized.ok().map_err(task_error)?;
            Some(Apartment)
        };
        let service: ITaskService =
            CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER).map_err(task_error)?;
        let empty = VARIANT::default();
        service
            .Connect(&empty, &empty, &empty, &empty)
            .map_err(task_error)?;
        operation(&service).map_err(task_error)
    }
}

fn task_error(error: windows::core::Error) -> String {
    format!(
        "Windows Task Scheduler operation failed ({:#010x}).",
        error.code().0 as u32
    )
}

fn snapshot(registered: &IRegisteredTask) -> windows::core::Result<Task> {
    let mut source = BSTR::new();
    // SAFETY: COM writes to an initialized BSTR and manages the result.
    unsafe {
        registered
            .Definition()?
            .RegistrationInfo()?
            .Source(&mut source)?;
        Ok(Task {
            owner: source.to_string(),
            digest: state::hash(registered.Xml()?.to_string().as_bytes()),
            enabled: registered.Enabled()?.as_bool(),
        })
    }
}

fn check_action(
    registered: &IRegisteredTask,
    expected: &TaskRegistration<'_>,
) -> windows::core::Result<()> {
    // SAFETY: all output storage lives through these COM calls.
    unsafe {
        let definition = registered.Definition()?;
        let principal = definition.Principal()?;
        let mut logon = TASK_LOGON_TYPE::default();
        let mut run_level = TASK_RUNLEVEL_TYPE::default();
        principal.LogonType(&mut logon)?;
        principal.RunLevel(&mut run_level)?;
        let actions = definition.Actions()?;
        let mut count = 0;
        actions.Count(&mut count)?;
        if count != 1 || logon != TASK_LOGON_INTERACTIVE_TOKEN || run_level != TASK_RUNLEVEL_LUA {
            return Err(HRESULT(0x8007000du32 as i32).into());
        }
        let executable: IExecAction = actions.get_Item(1)?.cast()?;
        let mut path = BSTR::new();
        let mut args = BSTR::new();
        executable.Path(&mut path)?;
        executable.Arguments(&mut args)?;
        if path != expected.exe || args != "--background-check" {
            return Err(HRESULT(0x8007000du32 as i32).into());
        }
        Ok(())
    }
}

impl TaskSchedulerBackend for WindowsScheduler {
    fn read(&self, name: &str) -> Result<Option<Task>, String> {
        // SAFETY: this connection targets the local service; COM owns returned values.
        scheduler(|service| unsafe {
            let folder = service.GetFolder(&BSTR::from("\\"))?;
            let registered = match folder.GetTask(&BSTR::from(name)) {
                Ok(task) => task,
                Err(error) if error.code() == HRESULT(0x80070002u32 as i32) => return Ok(None),
                Err(error) => return Err(error),
            };
            snapshot(&registered).map(Some)
        })
    }

    fn register(&self, registration: &TaskRegistration<'_>, replace: bool) -> Result<Task, String> {
        let xml = task_xml(registration);
        // SAFETY: the service and all its definitions remain on the current COM thread.
        scheduler(|service| unsafe {
            let folder = service.GetFolder(&BSTR::from("\\"))?;
            let name = BSTR::from(registration.name);
            if replace && snapshot(&folder.GetTask(&name)?)?.owner != registration.owner {
                return Err(HRESULT(0x800700b7u32 as i32).into());
            }
            let definition = service.NewTask(0)?;
            definition.SetXmlText(&BSTR::from(xml))?;
            let empty = VARIANT::default();
            let user = VARIANT::from(BSTR::from(registration.sid));
            let registered = folder.RegisterTaskDefinition(
                &name,
                &definition,
                if replace {
                    TASK_UPDATE.0
                } else {
                    TASK_CREATE.0
                },
                &user,
                &empty,
                TASK_LOGON_INTERACTIVE_TOKEN,
                &empty,
            )?;
            check_action(&registered, registration)?;
            snapshot(&registered)
        })
    }

    fn delete(&self, name: &str, owner: &str) -> Result<(), String> {
        // SAFETY: the path is the app's fixed task name, read and checked by the policy.
        scheduler(|service| unsafe {
            let folder = service.GetFolder(&BSTR::from("\\"))?;
            let name = BSTR::from(name);
            match folder.GetTask(&name) {
                Ok(task) if snapshot(&task)?.owner == owner => folder.DeleteTask(&name, 0),
                Ok(_) => Ok(()),
                Err(error) if error.code() == HRESULT(0x80070002u32 as i32) => Ok(()),
                Err(error) => Err(error),
            }
        })
    }
}

fn task_xml(registration: &TaskRegistration<'_>) -> String {
    let BackgroundSchedule {
        cadence,
        on_battery,
        ..
    } = registration.schedule;
    let interval = cadence.interval();
    let ac_only = !on_battery;
    let path = registration
        .exe
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    let sid = registration.sid;
    let source = registration.owner;
    format!(
        r#"<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo><Description>Refreshes Sync2Steam covers for managed Epic shortcuts when installation status changes.</Description><Source>{source}</Source></RegistrationInfo>
  <Triggers>
    <LogonTrigger><UserId>{sid}</UserId><Delay>PT1M</Delay></LogonTrigger>
    <TimeTrigger><Repetition><Interval>{interval}</Interval><StopAtDurationEnd>false</StopAtDurationEnd></Repetition><StartBoundary>2020-01-01T00:00:00Z</StartBoundary></TimeTrigger>
  </Triggers>
  <Principals><Principal id="LocalUser"><UserId>{sid}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>LeastPrivilege</RunLevel></Principal></Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>{ac_only}</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <StartWhenAvailable>true</StartWhenAvailable>
    <Enabled>true</Enabled><Hidden>false</Hidden><WakeToRun>false</WakeToRun>
    <ExecutionTimeLimit>PT5M</ExecutionTimeLimit>
  </Settings>
  <Actions Context="LocalUser"><Exec><Command>{path}</Command><Arguments>--background-check</Arguments></Exec></Actions>
</Task>"#
    )
}

pub(super) fn directory_identity(path: &Path) -> Result<(u32, u64), String> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, GetFileInformationByHandle,
    };

    if !sync2steam_stores::epic::is_local_volume(path) {
        return Err("Background updates require a local volume.".into());
    }
    state::safe_path(path).map_err(|_| "Background directory is unavailable.")?;
    let directory = fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .map_err(|_| "Background directory is unavailable.")?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the directory guard owns the handle for the duration of the read.
    if unsafe { GetFileInformationByHandle(directory.as_raw_handle(), &mut info) } == 0
        || info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY == 0
        || info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
    {
        return Err("Background directory is unavailable.".into());
    }
    let id = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
    if id == 0 {
        return Err("Background directory does not expose a stable local identity.".into());
    }
    Ok((info.dwVolumeSerialNumber, id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::background_updates::BackgroundCadence;

    #[test]
    fn task_definition_is_visible_user_scoped_and_bounded() {
        let task = TaskRegistration {
            name: "Example",
            owner: "Sync2Steam-Test",
            exe: r"C:\Fish & Chips\sync2steam.exe",
            sid: "S-1-5-21-1",
            schedule: BackgroundSchedule {
                cadence: BackgroundCadence::FourHours,
                on_battery: false,
                while_locked: false,
            },
        };
        let xml = task_xml(&task);
        for field in [
            "<LogonType>InteractiveToken</LogonType>",
            "<RunLevel>LeastPrivilege</RunLevel>",
            "<Delay>PT1M</Delay>",
            "<Interval>PT4H</Interval>",
            "<Hidden>false</Hidden>",
            "<WakeToRun>false</WakeToRun>",
            "<ExecutionTimeLimit>PT5M</ExecutionTimeLimit>",
            "<MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>",
            "<StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>",
            "<DisallowStartIfOnBatteries>true</DisallowStartIfOnBatteries>",
            "<StartWhenAvailable>true</StartWhenAvailable>",
            "<Arguments>--background-check</Arguments>",
            "Fish &amp; Chips",
        ] {
            assert!(xml.contains(field), "{field}");
        }
        assert!(!xml.contains("<Duration>"));
        let on_battery = task_xml(&TaskRegistration {
            schedule: BackgroundSchedule {
                cadence: BackgroundCadence::ThirtyMinutes,
                on_battery: true,
                while_locked: false,
            },
            ..task
        });
        assert!(
            on_battery.contains("<DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>")
        );
        assert!(on_battery.contains("<Interval>PT30M</Interval>"));
        for (cadence, interval) in [
            (BackgroundCadence::FiveMinutes, "PT5M"),
            (BackgroundCadence::FifteenMinutes, "PT15M"),
        ] {
            let xml = task_xml(&TaskRegistration {
                schedule: BackgroundSchedule {
                    cadence,
                    on_battery: false,
                    while_locked: false,
                },
                ..task
            });
            assert!(xml.contains(&format!("<Interval>{interval}</Interval>")));
        }
    }
}
