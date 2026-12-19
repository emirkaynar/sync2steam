use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
};

use serde::{Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};

pub(super) fn hash(value: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut encoded = String::with_capacity(64);
    for byte in Sha256::digest(value) {
        encoded.push(char::from(HEX[usize::from(byte >> 4)]));
        encoded.push(char::from(HEX[usize::from(byte & 0xf)]));
    }
    encoded
}

pub(super) fn absolute_local(path: &Path) -> bool {
    if !path.is_absolute()
        || path
            .components()
            .any(|part| matches!(part, Component::ParentDir))
    {
        return false;
    }
    #[cfg(windows)]
    {
        use std::path::Prefix;
        matches!(path.components().next(), Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
            && path.components().all(|part| match part {
                Component::Normal(part) => ordinary_windows_name(&part.to_string_lossy()),
                _ => true,
            })
    }
    #[cfg(not(windows))]
    true
}

#[cfg(windows)]
fn ordinary_windows_name(name: &str) -> bool {
    if name.ends_with([' ', '.'])
        || name.contains([':', '/', '\\', '<', '>', '"', '|', '?', '*'])
        || name.chars().any(char::is_control)
    {
        return false;
    }
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    !matches!(
        stem.as_str(),
        "AUX" | "CON" | "CONIN$" | "CONOUT$" | "NUL" | "PRN"
    ) && !stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|number| {
            matches!(
                number,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
}

pub(super) fn safe_path(path: &Path) -> io::Result<()> {
    if !absolute_local(path) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "an absolute local path is required",
        ));
    }
    let parents: Vec<_> = path
        .ancestors()
        .filter(|parent| parent.is_absolute())
        .collect();
    for parent in parents.into_iter().rev() {
        match fs::symlink_metadata(parent) {
            Ok(metadata) if reparse(&metadata) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "links and reparse points are unsupported",
                ));
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn reparse(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    metadata.file_type().is_symlink()
}

pub(super) fn read_file(path: &Path, limit: usize) -> io::Result<Vec<u8>> {
    safe_path(path)?;
    let file = File::open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() > limit as u64 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "file is unsupported or exceeds the size limit",
        ));
    }
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "file exceeds the size limit",
        ));
    }
    Ok(bytes)
}

pub(super) fn read_json<T: DeserializeOwned>(path: &Path) -> io::Result<Option<T>> {
    match read_file(path, 128 * 1024) {
        Ok(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(Into::into),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

pub(super) fn write_json<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    write_file(path, &serde_json::to_vec(value)?)
}

pub(super) fn write_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    safe_path(path)?;
    let directory = path.parent().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "state file requires a parent directory",
        )
    })?;
    fs::create_dir_all(directory)?;
    safe_path(path)?;
    let mut pending = tempfile::NamedTempFile::new_in(directory)?;
    pending.write_all(bytes)?;
    pending.as_file().sync_all()?;
    safe_path(path)?;
    pending.persist(path).map_err(|error| error.error)?;
    Ok(())
}

pub(super) fn state_root() -> Result<PathBuf, String> {
    #[cfg(windows)]
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    #[cfg(not(windows))]
    let base = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/state")));
    let root = base
        .ok_or("Local application data directory is unavailable.")?
        .join("Sync2Steam");
    #[cfg(windows)]
    if !sync2steam_stores::epic::is_local_volume(&root) {
        return Err("Application state requires a local volume.".into());
    }
    safe_path(&root).map_err(|error| format!("Application state directory: {error}"))?;
    Ok(root)
}
