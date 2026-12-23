use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
    sync::Arc,
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{conflict, invalid};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(crate) struct Identity {
    device: u64,
    file: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Snapshot {
    pub id: Identity,
    pub bytes: Arc<[u8]>,
}

pub(crate) fn hash(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}

/// Open and hold each ancestor, from the volume root to the requested directory.
/// Windows directory handles disallow delete sharing to pin each path component.
pub(crate) struct Directories {
    _handles: Vec<File>,
    pub identities: Vec<Identity>,
}

pub(crate) fn absolute(path: &Path) -> io::Result<PathBuf> {
    check_components(path)?;
    let path = std::path::absolute(path)?;
    check_components(&path)?;
    Ok(path)
}

fn check_components(path: &Path) -> io::Result<()> {
    for component in path.components() {
        match component {
            Component::Prefix(prefix) if !local_prefix(prefix.kind()) => {
                return Err(invalid("choose a local drive path"));
            }
            Component::ParentDir => return Err(invalid("parent traversal is invalid")),
            Component::Normal(name) => {
                let name = name.as_encoded_bytes();
                if name.iter().any(|byte| matches!(byte, b':' | 0))
                    || matches!(name.last(), Some(b'.' | b' '))
                {
                    return Err(invalid("invalid filesystem path component"));
                }
            }
            _ => {}
        }
    }
    Ok(())
}

#[cfg(windows)]
fn local_prefix(prefix: std::path::Prefix<'_>) -> bool {
    use std::path::Prefix;
    matches!(prefix, Prefix::Disk(_) | Prefix::VerbatimDisk(_))
}

#[cfg(not(windows))]
fn local_prefix(_: std::path::Prefix<'_>) -> bool {
    false
}

pub(crate) fn canonical_dir(path: &Path) -> io::Result<PathBuf> {
    let path = absolute(path)?;
    let guards = directories(&path, false)?;
    let canonical = path.canonicalize()?;
    if directories(&canonical, false)?.identities != guards.identities {
        return Err(conflict("directory changed while resolving its path"));
    }
    Ok(canonical)
}

pub(crate) fn directories(path: &Path, create: bool) -> io::Result<Directories> {
    let path = absolute(path)?;
    let mut handles = Vec::new();
    let mut identities = Vec::new();
    for path in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
        if !path.has_root() {
            continue;
        }
        let file = match platform::open_directory(path) {
            Err(error) if create && error.kind() == io::ErrorKind::NotFound => {
                match fs::create_dir(path) {
                    Ok(()) => {}
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                    Err(error) => return Err(error),
                }
                platform::open_directory(path)?
            }
            opened => opened?,
        };
        if !file.metadata()?.is_dir() {
            return Err(invalid("expected a directory at a selected path"));
        }
        identities.push(platform::identity(&file, false)?);
        handles.push(file);
    }
    Ok(Directories {
        _handles: handles,
        identities,
    })
}

/// The nearest existing ancestor must pass the same validation as a full path.
pub(crate) fn validated_prefix(path: &Path) -> io::Result<PathBuf> {
    match canonical_dir(path) {
        Ok(path) => Ok(path),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let prefix = path.parent().ok_or_else(|| invalid("invalid state path"))?;
            let name = path
                .file_name()
                .ok_or_else(|| invalid("invalid state path"))?;
            Ok(validated_prefix(prefix)?.join(name))
        }
        Err(error) => Err(error),
    }
}

pub(crate) fn existing_identities(path: &Path) -> io::Result<Vec<Identity>> {
    match directories(path, false) {
        Ok(guard) => Ok(guard.identities),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let parent = path
                .parent()
                .ok_or_else(|| invalid("invalid state directory"))?;
            existing_identities(parent)
        }
        Err(error) => Err(error),
    }
}

pub(crate) fn file_identity(path: &Path, single_link: bool) -> io::Result<Option<Identity>> {
    open_read(path)?
        .map(|file| platform::identity(&file, single_link))
        .transpose()
}

fn open_read(path: &Path) -> io::Result<Option<File>> {
    let parent = path
        .parent()
        .ok_or_else(|| invalid("missing file parent"))?;
    let _directories = match directories(parent, false) {
        Ok(guard) => guard,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut options = OpenOptions::new();
    options.read(true);
    platform::secure_read(&mut options);
    open_ordinary_file(path, &options)
}

fn open_ordinary_file(path: &Path, options: &OpenOptions) -> io::Result<Option<File>> {
    let file = match options.open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if !file.metadata()?.is_file() {
        return Err(invalid("expected an ordinary file"));
    }
    Ok(Some(file))
}

pub(crate) fn ordinary_file_size(path: &Path) -> io::Result<Option<u64>> {
    open_read(path)?
        .map(|file| {
            platform::identity(&file, true)?;
            file.metadata().map(|info| info.len())
        })
        .transpose()
}

pub(crate) fn read(path: &Path, max: usize) -> io::Result<Option<Snapshot>> {
    let Some(file) = open_read(path)? else {
        return Ok(None);
    };
    Ok(Some(read_open(&file, max)?))
}

fn read_open(file: &File, max: usize) -> io::Result<Snapshot> {
    let id = platform::identity(file, true)?;
    let mut bytes = Vec::new();
    file.take(max as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > max {
        return Err(invalid("file is larger than the adapter limit"));
    }
    Ok(Snapshot {
        id,
        bytes: bytes.into(),
    })
}

pub(crate) fn lock(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    platform::secure_write(&mut options);
    let lock = options.open(path)?;
    platform::identity(&lock, true)?;
    lock.try_lock().map_err(io::Error::from)?;
    Ok(lock)
}

pub(crate) fn create(path: &Path, bytes: &[u8]) -> io::Result<Snapshot> {
    let mut options = OpenOptions::new();
    options.create_new(true).write(true);
    platform::secure_write(&mut options);
    let mut file = options.open(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    read(path, bytes.len())?
        .filter(|data| data.bytes.as_ref() == bytes)
        .ok_or_else(|| conflict("a newly staged file failed verification"))
}

/// Apply an exact before/after image and preserve anything displaced unexpectedly.
/// All name operations happen within the same pinned directory and volume.
pub(crate) fn publish(
    path: &Path,
    before: Option<&Snapshot>,
    after: Option<&[u8]>,
    limit: usize,
    staging_name: &str,
    fence: &dyn Fn() -> io::Result<()>,
) -> io::Result<()> {
    publish_staged(path, before, after, limit, staging_name, false, fence)
}

pub(crate) fn publish_sibling(
    path: &Path,
    before: Option<&Snapshot>,
    after: &[u8],
    limit: usize,
    staging_name: &str,
    fence: &dyn Fn() -> io::Result<()>,
) -> io::Result<()> {
    publish_staged(path, before, Some(after), limit, staging_name, true, fence)
}

pub(crate) fn stage_replacement(stage: &Path, sibling: bool) -> PathBuf {
    if sibling {
        let mut name = stage.as_os_str().to_os_string();
        name.push(".image.tmp");
        name.into()
    } else {
        stage.join("replacement")
    }
}

fn publish_staged(
    path: &Path,
    before: Option<&Snapshot>,
    after: Option<&[u8]>,
    limit: usize,
    staging_name: &str,
    sibling: bool,
    fence: &dyn Fn() -> io::Result<()>,
) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| invalid("missing transaction target parent"))?;
    let _guard = directories(parent, false)?;
    let stage = parent.join(staging_name);
    match fs::create_dir(&stage) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    let guard = directories(&stage, false)?;
    // The live Steam artwork watcher can observe the rename inside grid.
    let replacement = stage_replacement(&stage, sibling);
    let displaced = stage.join("prior");
    clear_stage_file(&replacement, limit, after)?;
    clear_stage_file(
        &displaced,
        limit,
        before.map(|snapshot| snapshot.bytes.as_ref()),
    )?;
    let staged = after.map(|bytes| create(&replacement, bytes)).transpose()?;
    fence()?;
    if read(&replacement, limit)? != staged {
        return Err(conflict("staged replacement changed before publication"));
    }
    if read(path, limit)?.as_ref() != before {
        return Err(conflict(
            "transaction target changed just before replacement",
        ));
    }
    match (before, after) {
        (None, Some(_)) => platform::move_new(&replacement, path)?,
        (Some(_), None) => platform::move_new(path, &displaced)?,
        (Some(_), Some(_)) => platform::replace(&replacement, path, &displaced)?,
        (None, None) => {}
    }
    if before.is_some() {
        let prior = read(&displaced, limit);
        if !matches!(&prior, Ok(data) if data.as_ref() == before) {
            return Err(conflict(
                "a concurrent edit was displaced and preserved in the staging folder",
            ));
        }
    }
    if read(path, limit)? != staged {
        return Err(conflict(
            "changed file failed verification; staging folder preserved",
        ));
    }
    clear_stage_file(
        &displaced,
        limit,
        before.map(|snapshot| snapshot.bytes.as_ref()),
    )?;
    drop(guard);
    remove_empty_dir(&stage)
}

pub(crate) fn remove_empty_dir(path: &Path) -> io::Result<()> {
    // Windows can keep a deleted child pending briefly after our handle closes.
    // Retry only the empty-directory operation. Never remove unexpected children.
    #[cfg(windows)]
    for delay in [5, 15, 40, 100] {
        match fs::remove_dir(path) {
            Err(e) if e.kind() == io::ErrorKind::DirectoryNotEmpty => {
                std::thread::sleep(std::time::Duration::from_millis(delay));
            }
            result => return result,
        }
    }
    fs::remove_dir(path)
}

fn clear_stage_file(path: &Path, limit: usize, expected: Option<&[u8]>) -> io::Result<()> {
    if remove_matching(path, limit, |data| Some(data) == expected)? {
        Ok(())
    } else {
        Err(conflict("unexpected transaction staging file was retained"))
    }
}

pub(crate) fn reinstall(
    source: &Path,
    target: &Path,
    expected: &Snapshot,
    limit: usize,
    fence: &dyn Fn() -> io::Result<()>,
) -> io::Result<()> {
    let _guard = directories(
        source
            .parent()
            .ok_or_else(|| invalid("missing staging directory"))?,
        false,
    )?;
    fence()?;
    if read(source, limit)?.as_ref() != Some(expected) {
        return Err(conflict("staged backup changed before recovery"));
    }
    platform::move_new(source, target)?;
    if read(target, limit)?.as_ref() != Some(expected) {
        return Err(conflict("reinstalled file failed verification"));
    }
    Ok(())
}

/// The caller holds the staging directory open. Delete only the file whose bytes we read.
pub(crate) fn remove_matching(
    path: &Path,
    limit: usize,
    matches: impl FnOnce(&[u8]) -> bool,
) -> io::Result<bool> {
    let mut options = OpenOptions::new();
    options.read(true);
    platform::secure_delete(&mut options);
    let Some(file) = open_ordinary_file(path, &options)? else {
        return Ok(true);
    };
    let data = read_open(&file, limit)?;
    if !matches(&data.bytes) {
        return Ok(false);
    }
    platform::delete_open(&file, path)?;
    Ok(true)
}

#[cfg(windows)]
pub(crate) use platform::steam_process_ids;
pub(crate) use platform::{fixed_volume, move_new, steam_closed};

#[cfg(windows)]
mod platform {
    use super::{Identity, invalid};
    use std::{
        ffi::OsStr,
        fs::{File, OpenOptions},
        io,
        mem::size_of,
        os::windows::{
            ffi::OsStrExt,
            fs::OpenOptionsExt,
            io::{AsRawHandle, FromRawHandle, OwnedHandle},
        },
        path::{Component, Path, Prefix},
        ptr,
    };
    use windows_sys::Win32::{
        Foundation::{ERROR_NO_MORE_FILES, GENERIC_READ, INVALID_HANDLE_VALUE},
        Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, DELETE, FILE_ATTRIBUTE_REPARSE_POINT,
            FILE_DISPOSITION_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
            FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, FileDispositionInfo,
            GetDriveTypeW, GetFileInformationByHandle, GetVolumeInformationW,
            MOVEFILE_WRITE_THROUGH, MoveFileExW, ReplaceFileW, SetFileInformationByHandle,
        },
        System::Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
            TH32CS_SNAPPROCESS,
        },
    };

    fn wide(value: &OsStr) -> Vec<u16> {
        value.encode_wide().chain([0]).collect()
    }

    pub(super) fn open_directory(path: &Path) -> io::Result<File> {
        OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
    }

    pub(super) fn secure_read(options: &mut OpenOptions) {
        options
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }

    pub(super) fn secure_write(options: &mut OpenOptions) {
        options
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }

    pub(super) fn secure_delete(options: &mut OpenOptions) {
        secure_read(options);
        options.access_mode(GENERIC_READ | DELETE);
    }

    pub(super) fn delete_open(file: &File, _: &Path) -> io::Result<()> {
        let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
        // The file handle and disposition buffer are valid for this synchronous call.
        if unsafe {
            SetFileInformationByHandle(
                file.as_raw_handle(),
                FileDispositionInfo,
                (&raw const disposition).cast(),
                size_of::<FILE_DISPOSITION_INFO>() as u32,
            )
        } == 0
        {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    pub(super) fn identity(file: &File, single_link: bool) -> io::Result<Identity> {
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // The File keeps its Win32 handle valid for the duration of this call.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
            return Err(io::Error::last_os_error());
        }
        if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(invalid("reparse points are unsupported in managed paths"));
        }
        if single_link && info.nNumberOfLinks != 1 {
            return Err(invalid(
                "hard-linked files are unsupported in managed paths",
            ));
        }
        let index = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
        if index == 0 {
            return Err(invalid("filesystem could not identify a managed path"));
        }
        Ok(Identity {
            device: info.dwVolumeSerialNumber.into(),
            file: index,
        })
    }

    pub(crate) fn fixed_volume(path: &Path) -> io::Result<()> {
        let Some(Component::Prefix(prefix)) = path.components().next() else {
            return Err(invalid("expected a local fixed drive"));
        };
        let (Prefix::Disk(drive) | Prefix::VerbatimDisk(drive)) = prefix.kind() else {
            return Err(invalid("expected a local fixed drive"));
        };
        let root = [u16::from(drive), u16::from(b':'), u16::from(b'\\'), 0];
        const DRIVE_FIXED: u32 = 3;
        // The stack buffers are valid for this synchronous Win32 call.
        if unsafe { GetDriveTypeW(root.as_ptr()) } != DRIVE_FIXED {
            return Err(invalid(
                "Steam and application state must use local fixed drives",
            ));
        }
        let mut name = [0u16; 32];
        if unsafe {
            GetVolumeInformationW(
                root.as_ptr(),
                ptr::null_mut(),
                0,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                name.as_mut_ptr(),
                name.len() as u32,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        if !name.starts_with(&[78, 84, 70, 83, 0]) {
            return Err(invalid("managed writes require an NTFS volume"));
        }
        Ok(())
    }

    pub(crate) fn move_new(from: &Path, to: &Path) -> io::Result<()> {
        let from = wide(from.as_os_str());
        let to = wide(to.as_os_str());
        // Both buffers are NUL-terminated and remain live during the call.
        if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), MOVEFILE_WRITE_THROUGH) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub(super) fn replace(from: &Path, to: &Path, backup: &Path) -> io::Result<()> {
        let from = wide(from.as_os_str());
        let to = wide(to.as_os_str());
        let backup = wide(backup.as_os_str());
        // ReplaceFile preserves supported attributes and ACLs and retains the displaced file.
        if unsafe {
            ReplaceFileW(
                to.as_ptr(),
                from.as_ptr(),
                backup.as_ptr(),
                0,
                ptr::null_mut(),
                ptr::null_mut(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub(crate) fn steam_closed() -> io::Result<()> {
        if steam_process_ids()?.is_empty() {
            return Ok(());
        }
        Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "Exit Steam normally and close its client processes before applying changes",
        ))
    }

    pub(crate) fn steam_process_ids() -> io::Result<Vec<u32>> {
        // The snapshot handle is owned by this call until it is transferred to OwnedHandle.
        let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if snapshot == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        // The handle is valid and newly owned after checking INVALID_HANDLE_VALUE.
        let snapshot = unsafe { OwnedHandle::from_raw_handle(snapshot) };
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        // entry is a writable PROCESSENTRY32W for the duration of both enumeration calls.
        if unsafe { Process32FirstW(snapshot.as_raw_handle(), &mut entry) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut pids = Vec::new();
        loop {
            let name = String::from_utf16_lossy(
                entry
                    .szExeFile
                    .split(|unit| *unit == 0)
                    .next()
                    .unwrap_or_default(),
            );
            if [
                "steam.exe",
                "steamwebhelper.exe",
                "steamerrorreporter.exe",
                "steamerrorreporter64.exe",
            ]
            .iter()
            .any(|process| name.eq_ignore_ascii_case(process))
            {
                pids.push(entry.th32ProcessID);
            }
            if unsafe { Process32NextW(snapshot.as_raw_handle(), &mut entry) } == 0 {
                let error = io::Error::last_os_error();
                return if error.raw_os_error() == Some(ERROR_NO_MORE_FILES as i32) {
                    Ok(pids)
                } else {
                    Err(error)
                };
            }
        }
    }
}

#[cfg(unix)]
mod platform {
    use super::{Identity, invalid};
    use std::{
        fs::{self, File, OpenOptions},
        io,
        os::unix::fs::MetadataExt,
        path::Path,
    };

    pub(super) fn open_directory(path: &Path) -> io::Result<File> {
        if fs::symlink_metadata(path)?.file_type().is_symlink() {
            return Err(invalid("symbolic links are unsupported in managed paths"));
        }
        File::open(path)
    }
    pub(super) fn secure_read(_: &mut OpenOptions) {}
    pub(super) fn secure_write(_: &mut OpenOptions) {}
    pub(super) fn secure_delete(_: &mut OpenOptions) {}
    pub(super) fn delete_open(_: &File, path: &Path) -> io::Result<()> {
        fs::remove_file(path)
    }
    pub(super) fn identity(file: &File, single_link: bool) -> io::Result<Identity> {
        let metadata = file.metadata()?;
        if single_link && metadata.nlink() != 1 {
            return Err(invalid(
                "hard-linked files are unsupported in managed paths",
            ));
        }
        Ok(Identity {
            device: metadata.dev(),
            file: metadata.ino(),
        })
    }
    pub(crate) fn fixed_volume(_: &Path) -> io::Result<()> {
        #[cfg(test)]
        return Ok(());
        #[cfg(not(test))]
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "managed Steam writes require Windows",
        ))
    }
    pub(crate) fn steam_closed() -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Steam process verification requires Windows",
        ))
    }
    pub(crate) fn move_new(from: &Path, to: &Path) -> io::Result<()> {
        if fs::symlink_metadata(to).is_ok() {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        fs::rename(from, to)
    }
    pub(super) fn replace(from: &Path, to: &Path, backup: &Path) -> io::Result<()> {
        fs::rename(to, backup)?;
        fs::rename(from, to)
    }
}

#[cfg(target_arch = "wasm32")]
mod platform {
    use super::{File, Identity, OpenOptions, Path, io};

    // The browser can render shared data types but has no Steam filesystem adapter.
    fn unsupported<T>() -> io::Result<T> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub(super) fn open_directory(_: &Path) -> io::Result<File> {
        unsupported()
    }
    pub(super) fn secure_read(options: &mut OpenOptions) {
        *options = OpenOptions::new();
    }
    pub(super) use secure_read as secure_delete;
    pub(super) use secure_read as secure_write;

    pub(super) fn delete_open(_: &File, _: &Path) -> io::Result<()> {
        unsupported()
    }
    pub(super) fn identity(_: &File, _: bool) -> io::Result<Identity> {
        unsupported()
    }
    pub(crate) fn fixed_volume(_: &Path) -> io::Result<()> {
        unsupported()
    }
    pub(crate) fn steam_closed() -> io::Result<()> {
        unsupported()
    }
    pub(crate) fn move_new(_: &Path, _: &Path) -> io::Result<()> {
        unsupported()
    }
    pub(super) fn replace(_: &Path, _: &Path, _: &Path) -> io::Result<()> {
        unsupported()
    }
}
