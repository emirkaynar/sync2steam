use std::{
    ffi::OsString,
    io,
    os::windows::{
        ffi::OsStringExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
    process::Command,
    ptr::null,
    thread,
    time::{Duration, Instant},
};

use windows_sys::Win32::{
    Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::Threading::{
        CreateEventW, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
        QueryFullProcessImageNameW, SetEvent, WaitForMultipleObjects, WaitForSingleObject,
    },
};

use crate::{Installation, files, invalid};

/// An event that wakes a deferred update's process wait without polling.
pub struct ClientExitCancellation(OwnedHandle);

/// The exact client process observed during a reviewed live artwork update.
pub struct LiveClientSession {
    pid: u32,
    process: OwnedHandle,
}

impl LiveClientSession {
    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn verify(&self) -> io::Result<()> {
        // SAFETY: The owned process handle remains live across this zero-time wait.
        match unsafe { WaitForSingleObject(self.process.as_raw_handle(), 0) } {
            WAIT_TIMEOUT => Ok(()),
            WAIT_OBJECT_0 => Err(invalid("Steam exited or restarted after artwork review")),
            _ => Err(io::Error::last_os_error()),
        }
    }
}

impl ClientExitCancellation {
    pub fn new() -> io::Result<Self> {
        // SAFETY: Null pointers request an unnamed, non-inheritable event.
        let handle = unsafe { CreateEventW(null(), 1, 0, null()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: CreateEventW returned a new handle for the caller.
        Ok(Self(unsafe { OwnedHandle::from_raw_handle(handle) }))
    }

    pub fn cancel(&self) -> io::Result<()> {
        // SAFETY: `self` keeps the event handle live through the call.
        if unsafe { SetEvent(self.0.as_raw_handle()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

impl Installation {
    pub fn live_client(&self, pid: u32) -> io::Result<LiveClientSession> {
        if pid == 0 {
            return Err(invalid("Steam has no active process"));
        }
        let (process, image) = open_process_image(pid)?;
        if image != self.launcher()?.canonicalize()? {
            return Err(invalid(
                "the running Steam process has a different executable",
            ));
        }
        let session = LiveClientSession { pid, process };
        session.verify()?;
        Ok(session)
    }

    /// Wait for the currently running client processes to exit naturally.
    /// Returns `false` if the caller cancelled the wait.
    /// Callers must still pass the global closed-client fence before writing.
    pub fn wait_for_client_exit(
        &self,
        timeout: Duration,
        cancellation: &ClientExitCancellation,
    ) -> io::Result<bool> {
        let pids = files::steam_process_ids()?;
        // The cancellation event also occupies one of the 64 wait slots.
        if pids.len() >= 64 {
            return Err(invalid("too many Steam processes to wait for safely"));
        }
        let processes: Vec<_> = pids
            .into_iter()
            .map(|pid| steam_process(pid, &self.root))
            .collect::<io::Result<_>>()?;
        if !wait_for_processes(&processes, timeout, cancellation)? {
            return Ok(false);
        }
        files::steam_closed()?;
        Ok(true)
    }

    /// Request a normal Steam shutdown. The transaction still checks process
    /// state independently immediately before it can write.
    pub fn request_shutdown(&self, verify: impl FnOnce() -> io::Result<()>) -> io::Result<bool> {
        match files::steam_closed() {
            Ok(()) => return Ok(false),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
            Err(error) => return Err(error),
        }
        let exe = self.launcher()?;
        verify()?;
        Command::new(exe)
            .current_dir(&self.root)
            .arg("-shutdown")
            .spawn()?;
        let start = Instant::now();
        loop {
            match files::steam_closed() {
                Ok(()) => return Ok(true),
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    if start.elapsed() >= Duration::from_secs(15) {
                        return Err(io::Error::new(
                            io::ErrorKind::TimedOut,
                            "Steam did not exit. Close any running game, exit Steam, and retry",
                        ));
                    }
                    thread::sleep(Duration::from_millis(200));
                }
                Err(error) => return Err(error),
            }
        }
    }

    pub fn reopen_client(&self) -> io::Result<()> {
        Command::new(self.launcher()?)
            .current_dir(&self.root)
            .spawn()?;
        Ok(())
    }

    fn launcher(&self) -> io::Result<std::path::PathBuf> {
        files::fixed_volume(&self.root)?;
        let exe = self.root.join("steam.exe");
        if files::file_identity(&exe, true)?.is_none() {
            return Err(invalid("Steam executable is unavailable"));
        }
        Ok(exe)
    }
}

fn wait_for_processes(
    processes: &[OwnedHandle],
    timeout: Duration,
    cancellation: &ClientExitCancellation,
) -> io::Result<bool> {
    let event = cancellation.0.as_raw_handle();
    let mut handles = vec![event];
    handles.extend(processes.iter().map(OwnedHandle::as_raw_handle));
    let start = Instant::now();
    while handles.len() > 1 {
        let millis = timeout
            .saturating_sub(start.elapsed())
            .as_nanos()
            .div_ceil(1_000_000)
            .min(u128::from(u32::MAX - 1)) as u32;
        // SAFETY: The array has at most 64 live handles borrowed from the
        // owners. The event is first, so simultaneous signals favor cancellation.
        match unsafe { WaitForMultipleObjects(handles.len() as u32, handles.as_ptr(), 0, millis) } {
            WAIT_OBJECT_0 => return Ok(false),
            WAIT_TIMEOUT => {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "Steam stayed open. The installation status update can be reviewed again.",
                ));
            }
            result
                if (WAIT_OBJECT_0 + 1..WAIT_OBJECT_0 + handles.len() as u32).contains(&result) =>
            {
                // An exited process remains signaled. Retire it before the next wait.
                handles.swap_remove((result - WAIT_OBJECT_0) as usize);
            }
            _ => return Err(io::Error::last_os_error()),
        }
    }
    // SAFETY: `cancellation` still owns the live event.
    match unsafe { WaitForSingleObject(event, 0) } {
        WAIT_OBJECT_0 => Ok(false),
        WAIT_TIMEOUT => Ok(true),
        _ => Err(io::Error::last_os_error()),
    }
}

fn steam_process(pid: u32, steam_root: &Path) -> io::Result<OwnedHandle> {
    let (handle, image) = open_process_image(pid)?;
    if !image.starts_with(steam_root) {
        return Err(invalid("a Steam process belongs to another installation"));
    }
    Ok(handle)
}

fn open_process_image(pid: u32) -> io::Result<(OwnedHandle, PathBuf)> {
    // SAFETY: Only query and wait access is requested. The returned handle is
    // checked before transferring ownership.
    let handle = unsafe {
        OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
            0,
            pid,
        )
    };
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: OpenProcess returned a new handle for the caller.
    let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
    let mut image = [0u16; 2048];
    let mut len = image.len() as u32;
    // SAFETY: The process handle and writable UTF-16 buffer are valid.
    if unsafe {
        QueryFullProcessImageNameW(handle.as_raw_handle(), 0, image.as_mut_ptr(), &mut len)
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let image = PathBuf::from(OsString::from_wide(&image[..len as usize]));
    Ok((handle, image.canonicalize()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancelled_wait_stops_even_when_the_process_exited() -> io::Result<()> {
        let cancellation = ClientExitCancellation::new()?;
        let process = ClientExitCancellation::new()?;
        process.cancel()?;
        cancellation.cancel()?;

        assert!(!wait_for_processes(
            &[process.0],
            Duration::ZERO,
            &cancellation
        )?);
        assert!(!wait_for_processes(&[], Duration::ZERO, &cancellation)?);
        Ok(())
    }

    #[test]
    fn wait_requires_every_process_to_exit() -> io::Result<()> {
        let cancellation = ClientExitCancellation::new()?;
        let exited = ClientExitCancellation::new()?;
        let running = ClientExitCancellation::new()?;
        exited.cancel()?;

        assert!(wait_for_processes(&[], Duration::ZERO, &cancellation)?);
        assert_eq!(
            wait_for_processes(&[exited.0, running.0], Duration::ZERO, &cancellation)
                .unwrap_err()
                .kind(),
            io::ErrorKind::TimedOut
        );
        Ok(())
    }

    #[test]
    fn cancellation_releases_the_wait_while_the_process_remains_live() -> io::Result<()> {
        let cancellation = ClientExitCancellation::new()?;
        let running = ClientExitCancellation::new()?;
        thread::scope(|scope| {
            let wait = scope
                .spawn(|| wait_for_processes(&[running.0], Duration::from_secs(5), &cancellation));
            cancellation.cancel()?;
            assert!(!wait.join().unwrap()?);
            Ok(())
        })
    }
}
