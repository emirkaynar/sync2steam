use std::{ffi::OsString, os::windows::ffi::OsStringExt, path::PathBuf, ptr, time::Instant};

use windows_sys::{
    Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS},
        System::Registry::{
            HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_32KEY,
            KEY_WOW64_64KEY, RRF_RT_REG_SZ, RRF_SUBKEY_WOW6432KEY, RRF_SUBKEY_WOW6464KEY,
            RegCloseKey, RegEnumKeyExW, RegGetValueW, RegOpenKeyExW,
        },
    },
    core::w,
};

use super::{GogId, Installs, MAX_ENTRIES};

struct Key(HKEY);
impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: Key owns one opened handle.
        unsafe { RegCloseKey(self.0) };
    }
}

fn string_value(key: &Key, subkey: &[u16], name: *const u16) -> Option<OsString> {
    read_string(key.0, subkey.as_ptr(), name, RRF_RT_REG_SZ)
}

fn read_string(key: HKEY, subkey: *const u16, name: *const u16, flags: u32) -> Option<OsString> {
    let mut data = [0u16; 16_384];
    let mut bytes = std::mem::size_of_val(&data) as u32;
    // SAFETY: names are terminated and data and size are writable for the call.
    let status = unsafe {
        RegGetValueW(
            key,
            subkey,
            name,
            flags,
            ptr::null_mut(),
            data.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }
    let words = data.get(..bytes as usize / 2)?;
    let words = words.strip_suffix(&[0])?;
    (!words.is_empty() && !words.contains(&0)).then(|| OsString::from_wide(words))
}

pub(super) fn galaxy_client() -> Option<PathBuf> {
    let mut candidates = std::collections::BTreeSet::new();
    for view in [RRF_SUBKEY_WOW6432KEY, RRF_SUBKEY_WOW6464KEY] {
        if let Some(folder) = read_string(
            HKEY_LOCAL_MACHINE,
            w!(r"SOFTWARE\GOG.com\GalaxyClient\paths"),
            w!("client"),
            RRF_RT_REG_SZ | view,
        ) {
            let path = PathBuf::from(folder).join("GalaxyClient.exe");
            if super::safe_path(&path) && path.is_file() {
                candidates.insert(path.canonicalize().ok()?);
            }
        }
    }
    if candidates.len() == 1 {
        candidates.pop_first()
    } else {
        None
    }
}

pub(super) fn installed(
    installs: &mut Installs,
    target: Option<GogId>,
    deadline: Option<Instant>,
) -> bool {
    let mut complete = true;
    for (root, uninstall, parent) in [
        (HKEY_LOCAL_MACHINE, false, w!(r"SOFTWARE\GOG.com\Games")),
        (
            HKEY_LOCAL_MACHINE,
            true,
            w!(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall"),
        ),
        (
            HKEY_CURRENT_USER,
            true,
            w!(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall"),
        ),
    ] {
        for view in [KEY_WOW64_32KEY, KEY_WOW64_64KEY] {
            if deadline.is_some_and(|stop| Instant::now() >= stop) {
                return false;
            }
            let mut handle = ptr::null_mut();
            // SAFETY: the parent is a static registry path and output is writable.
            let status = unsafe { RegOpenKeyExW(root, parent, 0, KEY_READ | view, &mut handle) };
            match status {
                ERROR_FILE_NOT_FOUND => continue,
                ERROR_SUCCESS => {
                    let key = Key(handle);
                    complete &= match target {
                        Some(id) => find(&key, uninstall, id, installs),
                        None => scan(&key, uninstall, installs, deadline),
                    };
                }
                _ => complete = false,
            }
        }
    }
    complete
}

fn find(parent: &Key, uninstall: bool, id: GogId, installs: &mut Installs) -> bool {
    let suffix = if uninstall { "_is1" } else { "" };
    let key: Vec<u16> = format!("{}{suffix}", id.numeric_id())
        .encode_utf16()
        .chain([0])
        .collect();
    let mut handle = ptr::null_mut();
    // SAFETY: the parent supplies the registry view, the key is terminated,
    // and the output is writable. Key owns the handle on success.
    match unsafe { RegOpenKeyExW(parent.0, key.as_ptr(), 0, KEY_READ, &mut handle) } {
        ERROR_FILE_NOT_FOUND => true,
        ERROR_SUCCESS => {
            let key = Key(handle);
            if uninstall {
                match string_value(&key, &[0], w!("Publisher")) {
                    Some(publisher) if publisher.eq_ignore_ascii_case("GOG.com") => {}
                    Some(_) => return true,
                    None => return false,
                }
            }
            let field = if uninstall {
                w!("InstallLocation")
            } else {
                w!("path")
            };
            let Some(path) = string_value(&key, &[0], field) else {
                return false;
            };
            installs.insert((id, PathBuf::from(path)));
            true
        }
        _ => false,
    }
}

fn scan(key: &Key, uninstall: bool, installs: &mut Installs, deadline: Option<Instant>) -> bool {
    for index in 0..MAX_ENTRIES as u32 {
        if deadline.is_some_and(|stop| Instant::now() >= stop) {
            return false;
        }
        let mut name = [0u16; 256];
        let mut count = name.len() as u32;
        // SAFETY: key is open, name and count are writable, and unused outputs are null.
        let status = unsafe {
            RegEnumKeyExW(
                key.0,
                index,
                name.as_mut_ptr(),
                &mut count,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
            )
        };
        match status {
            ERROR_NO_MORE_ITEMS => return true,
            ERROR_SUCCESS => {}
            _ => return false,
        }
        let Ok(text) = String::from_utf16(&name[..count as usize]) else {
            continue;
        };
        let Some(id) = (if uninstall {
            text.strip_suffix("_is1")
        } else {
            Some(text.as_str())
        })
        .and_then(GogId::numeric) else {
            continue;
        };
        if uninstall
            && !string_value(key, &name, w!("Publisher"))
                .is_some_and(|publisher| publisher.eq_ignore_ascii_case("GOG.com"))
        {
            continue;
        }
        let field = if uninstall {
            w!("InstallLocation")
        } else {
            w!("path")
        };
        if let Some(path) = string_value(key, &name, field) {
            installs.insert((id, PathBuf::from(path)));
        }
    }
    false
}
