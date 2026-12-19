//! Windows process observations shared by launcher sessions.
use std::{
    ffi::OsString,
    mem::size_of,
    os::windows::{
        ffi::OsStringExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::PathBuf,
};
use windows_sys::Win32::{
    Foundation::{
        ERROR_INSUFFICIENT_BUFFER, ERROR_NO_MORE_FILES, FILETIME, GetLastError, HANDLE,
        INVALID_HANDLE_VALUE, WAIT_TIMEOUT,
    },
    System::{
        Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
            TH32CS_SNAPPROCESS,
        },
        SystemInformation::GetSystemTimeAsFileTime,
        Threading::{
            GetProcessId, GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
            PROCESS_SYNCHRONIZE, QueryFullProcessImageNameW, WaitForSingleObject,
        },
    },
};

pub(super) fn ticks(time: FILETIME) -> u64 {
    (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime)
}

pub(super) struct Entry {
    pub id: u32,
    pub(super) parent: u32,
    pub name: OsString,
}

pub(super) fn snapshot() -> Option<Vec<Entry>> {
    // SAFETY: this snapshot requires no input handles. Its owned handle is closed on return.
    let raw = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if raw == INVALID_HANDLE_VALUE || raw.is_null() {
        return None;
    }
    let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    if unsafe { Process32FirstW(handle.as_raw_handle(), &mut entry) } == 0 {
        return None;
    }
    let mut entries = Vec::new();
    loop {
        let end = entry.szExeFile.iter().position(|&unit| unit == 0)?;
        entries.push(Entry {
            id: entry.th32ProcessID,
            parent: entry.th32ParentProcessID,
            name: OsString::from_wide(&entry.szExeFile[..end]),
        });
        if unsafe { Process32NextW(handle.as_raw_handle(), &mut entry) } == 0 {
            return (unsafe { GetLastError() } == ERROR_NO_MORE_FILES).then_some(entries);
        }
    }
}

pub(super) fn now() -> u64 {
    let mut time = FILETIME::default();
    // SAFETY: writes to a valid stack value.
    unsafe { GetSystemTimeAsFileTime(&mut time) };
    ticks(time)
}

pub(super) struct Process {
    handle: OwnedHandle,
    id: u32,
}

impl Process {
    fn from_raw(raw: HANDLE) -> Option<Self> {
        if raw.is_null() || raw == INVALID_HANDLE_VALUE {
            return None;
        }
        // SAFETY: OpenProcess transfers the non-null handle.
        let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
        let id = unsafe { GetProcessId(handle.as_raw_handle()) };
        (id != 0).then_some(Self { handle, id })
    }

    pub(super) fn open(pid: u32) -> Option<Self> {
        // SAFETY: queries and waits only, with no process mutation rights.
        Self::from_raw(unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                0,
                pid,
            )
        })
    }

    pub(super) fn id(&self) -> u32 {
        self.id
    }

    pub(super) fn raw(&self) -> HANDLE {
        self.handle.as_raw_handle()
    }

    pub(super) fn running(&self) -> bool {
        // SAFETY: the handle stays live for the nonblocking check.
        unsafe { WaitForSingleObject(self.raw(), 0) == WAIT_TIMEOUT }
    }

    pub(super) fn started_after(&self, before: u64) -> bool {
        self.creation_time()
            .is_some_and(|created| created >= before)
    }

    pub(super) fn creation_time(&self) -> Option<u64> {
        self.times().map(|(created, _)| created)
    }

    pub(super) fn exit_time(&self) -> Option<u64> {
        self.times()
            .and_then(|(_, exited)| (exited != 0).then_some(exited))
    }

    fn times(&self) -> Option<(u64, u64)> {
        let (mut creation, mut exit, mut kernel, mut user) = Default::default();
        // SAFETY: queries four writable times for the retained process handle.
        (unsafe { GetProcessTimes(self.raw(), &mut creation, &mut exit, &mut kernel, &mut user) }
            != 0)
            .then(|| (ticks(creation), ticks(exit)))
    }

    pub(super) fn image_path(&self) -> Option<PathBuf> {
        fn query(process: &Process, raw: &mut [u16]) -> Result<PathBuf, u32> {
            let mut len = raw.len() as u32;
            // SAFETY: buffer length and handle remain valid during the query.
            if unsafe { QueryFullProcessImageNameW(process.raw(), 0, raw.as_mut_ptr(), &mut len) }
                == 0
            {
                return Err(unsafe { GetLastError() });
            }
            Ok(OsString::from_wide(&raw[..len as usize]).into())
        }
        match query(self, &mut [0; 512]) {
            Ok(path) => Some(path),
            Err(ERROR_INSUFFICIENT_BUFFER) => query(self, &mut vec![0; 32_768]).ok(),
            Err(_) => None,
        }
    }
}
