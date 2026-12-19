use crate::artwork::valid_key;
use std::{
    io,
    ptr::{self, NonNull},
};
use windows_sys::{
    Win32::{Foundation::ERROR_NOT_FOUND, Security::Credentials::*},
    core::w,
};
const CREDENTIAL_NAME: *const u16 = w!("Sync2Steam/SteamGridDB/API");

struct Credential(NonNull<CREDENTIALW>);

impl Drop for Credential {
    fn drop(&mut self) {
        // SAFETY: CredReadW owns the only allocation and requires CredFree on this pointer.
        unsafe { CredFree(self.0.as_ptr().cast()) };
    }
}

pub(in crate::platform) fn key() -> Result<Option<String>, String> {
    let mut record = ptr::null_mut();
    // SAFETY: target is static and record is a valid out-pointer for the API's allocation.
    if unsafe { CredReadW(CREDENTIAL_NAME, CRED_TYPE_GENERIC, 0, &mut record) } == 0 {
        let error = io::Error::last_os_error();
        return if error.raw_os_error() == Some(ERROR_NOT_FOUND as i32) {
            Ok(None)
        } else {
            Err(format!("Read Windows Credential Manager: {error}"))
        };
    }
    let record =
        Credential(NonNull::new(record).ok_or("Credential Manager returned an empty record.")?);
    // SAFETY: successful CredReadW returns a live CREDENTIALW allocated by the system.
    let value = unsafe { record.0.as_ref() };
    if value.CredentialBlob.is_null() || !(1..=256).contains(&value.CredentialBlobSize) {
        return Err("Stored SteamGridDB API key is invalid. Replace it in Settings.".into());
    }
    // SAFETY: this buffer and its length were returned in the live credential record.
    let bytes = unsafe {
        std::slice::from_raw_parts(value.CredentialBlob, value.CredentialBlobSize as usize)
    };
    let key = std::str::from_utf8(bytes)
        .ok()
        .filter(|key| valid_key(key))
        .ok_or("Stored SteamGridDB API key is invalid. Replace it in Settings.")?;
    Ok(Some(key.into()))
}

pub(in crate::platform) fn set_key(key: Option<&str>) -> Result<(), String> {
    if let Some(key) = key {
        let record = CREDENTIALW {
            Type: CRED_TYPE_GENERIC,
            TargetName: CREDENTIAL_NAME.cast_mut(),
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            CredentialBlobSize: key.len() as u32,
            CredentialBlob: key.as_ptr().cast_mut(),
            ..Default::default()
        };
        // SAFETY: credential fields and buffers remain valid until this read-only call returns.
        if unsafe { CredWriteW(&record, 0) } == 0 {
            return Err(format!(
                "Save Windows Credential Manager entry: {}",
                io::Error::last_os_error()
            ));
        }
    } else {
        // SAFETY: the target is a static NUL-terminated name scoped to the current user.
        if unsafe { CredDeleteW(CREDENTIAL_NAME, CRED_TYPE_GENERIC, 0) } == 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(ERROR_NOT_FOUND as i32) {
                return Err(format!("Remove Windows Credential Manager entry: {error}"));
            }
        }
    }
    Ok(())
}
