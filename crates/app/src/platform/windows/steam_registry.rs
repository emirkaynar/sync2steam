use std::{ffi::OsString, mem::size_of, os::windows::ffi::OsStringExt, path::PathBuf, ptr};
use windows_sys::{
    Win32::{
        Foundation::ERROR_SUCCESS,
        System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegGetValueW},
    },
    core::w,
};

pub(crate) fn steam_root() -> Option<PathBuf> {
    let mut value = [0u16; 2048];
    let mut bytes = size_of::<[u16; 2048]>() as u32;
    // SAFETY: RegGetValueW reads static NUL-terminated strings and writes at most bytes
    // bytes to the stack buffer. Only the non-secret SteamPath setting is queried.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Valve\\Steam"),
            w!("SteamPath"),
            RRF_RT_REG_SZ,
            ptr::null_mut(),
            value.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }
    let end = value.iter().position(|unit| *unit == 0)?;
    let path = PathBuf::from(OsString::from_wide(&value[..end]));
    crate::state::absolute_local(&path).then_some(path)
}

pub(crate) fn active_steam_user() -> Option<u32> {
    active_steam_value(w!("ActiveUser"))
}

pub(crate) fn active_steam_pid() -> Option<u32> {
    active_steam_value(w!("pid"))
}

fn active_steam_value(name: *const u16) -> Option<u32> {
    let mut value = 0u32;
    let mut bytes = size_of::<u32>() as u32;
    // SAFETY: static wide strings and one writable DWORD for Steam's non-secret profile ID.
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Valve\\Steam\\ActiveProcess"),
            name,
            RRF_RT_REG_DWORD,
            ptr::null_mut(),
            (&mut value as *mut u32).cast(),
            &mut bytes,
        )
    };
    (result == ERROR_SUCCESS && value != 0).then_some(value)
}
