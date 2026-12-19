use super::wide;
use crate::artwork::{RESPONSE_TOO_LARGE, Request, Response};
use std::{
    ffi::c_void,
    io,
    mem::size_of,
    ptr::{self, NonNull},
    time::{Duration, Instant},
};
use windows_sys::{Win32::Networking::WinHttp::*, core::w};

struct Internet(NonNull<c_void>);

impl Internet {
    fn new(handle: *mut c_void) -> Result<Self, String> {
        NonNull::new(handle).map(Self).ok_or_else(network_error)
    }

    fn raw(&self) -> *mut c_void {
        self.0.as_ptr()
    }
}

impl Drop for Internet {
    fn drop(&mut self) {
        // SAFETY: this live WinHTTP handle belongs exclusively to this wrapper.
        unsafe { WinHttpCloseHandle(self.raw()) };
    }
}

pub(in crate::platform) fn get(request: Request<'_>) -> Result<Response, String> {
    let host = wide(request.host);
    let path = wide(&request.path);
    let start = Instant::now();
    // SAFETY: handles are owned locally and go out of scope in request, connection,
    // session order. All buffers passed here remain alive until each synchronous call ends.
    unsafe {
        let session = Internet::new(WinHttpOpen(
            w!("Sync2Steam"),
            WINHTTP_ACCESS_TYPE_NO_PROXY,
            ptr::null(),
            ptr::null(),
            0,
        ))?;
        check(WinHttpSetTimeouts(session.raw(), 3000, 3000, 3000, 4000))?;
        let connection = Internet::new(WinHttpConnect(session.raw(), host.as_ptr(), 443, 0))?;
        let handle = Internet::new(WinHttpOpenRequest(
            connection.raw(),
            w!("GET"),
            path.as_ptr(),
            ptr::null(),
            ptr::null(),
            ptr::null(),
            WINHTTP_FLAG_SECURE,
        ))?;
        let disabled =
            WINHTTP_DISABLE_REDIRECTS | WINHTTP_DISABLE_COOKIES | WINHTTP_DISABLE_AUTHENTICATION;
        check(WinHttpSetOption(
            handle.raw(),
            WINHTTP_OPTION_DISABLE_FEATURE,
            (&raw const disabled).cast(),
            size_of::<u32>() as u32,
        ))?;
        let headers = request
            .key
            .map(|key| wide(&format!("Authorization: Bearer {key}\r\n")));
        check(WinHttpSendRequest(
            handle.raw(),
            headers
                .as_ref()
                .map_or(ptr::null(), |header| header.as_ptr()),
            if headers.is_some() { u32::MAX } else { 0 },
            ptr::null(),
            0,
            0,
            0,
        ))?;
        drop(headers);
        check(WinHttpReceiveResponse(handle.raw(), ptr::null_mut()))?;

        let status = header(&handle, WINHTTP_QUERY_STATUS_CODE)
            .and_then(|value| value.parse().ok())
            .ok_or("SteamGridDB response has no HTTP status.")?;
        let content_type = header(&handle, WINHTTP_QUERY_CONTENT_TYPE);
        let retry_after =
            header(&handle, WINHTTP_QUERY_RETRY_AFTER).and_then(|value| value.parse().ok());
        let content_length = header(&handle, WINHTTP_QUERY_CONTENT_LENGTH)
            .and_then(|value| value.parse::<usize>().ok());
        let mut body = Vec::new();
        if status == 200 {
            if content_length.is_some_and(|length| length > request.limit) {
                return Err(RESPONSE_TOO_LARGE.into());
            }
            let mut chunk = [0u8; 8192];
            loop {
                if start.elapsed() > Duration::from_secs(15) {
                    return Err("SteamGridDB request timed out.".into());
                }
                let mut read = 0;
                check(WinHttpReadData(
                    handle.raw(),
                    chunk.as_mut_ptr().cast(),
                    chunk.len() as u32,
                    &mut read,
                ))?;
                if read == 0 {
                    break;
                }
                if body.len() + read as usize > request.limit {
                    return Err(RESPONSE_TOO_LARGE.into());
                }
                body.extend_from_slice(&chunk[..read as usize]);
            }
            if content_length.is_some_and(|length| length != body.len()) {
                return Err("SteamGridDB response was cut short.".into());
            }
        }
        Ok(Response {
            status,
            content_type,
            retry_after,
            body,
        })
    }
}

fn header(handle: &Internet, name: u32) -> Option<String> {
    let mut value = [0u16; 512];
    let mut bytes = size_of::<[u16; 512]>() as u32;
    // SAFETY: the handle is live and the buffer can hold the specified maximum byte count.
    let ok = unsafe {
        WinHttpQueryHeaders(
            handle.raw(),
            name,
            ptr::null(),
            value.as_mut_ptr().cast(),
            &mut bytes,
            ptr::null_mut(),
        )
    };
    (ok != 0).then(|| String::from_utf16_lossy(&value[..(bytes as usize / 2).min(value.len())]))
}

fn check(ok: i32) -> Result<(), String> {
    if ok == 0 {
        Err(network_error())
    } else {
        Ok(())
    }
}

fn network_error() -> String {
    // OS code only, without URL, query, headers, or response body.
    format!(
        "SteamGridDB network request failed (Windows error {}).",
        io::Error::last_os_error()
            .raw_os_error()
            .unwrap_or_default()
    )
}
