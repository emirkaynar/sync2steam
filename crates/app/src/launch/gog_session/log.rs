use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Seek, SeekFrom},
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    path::{Path, PathBuf},
};

use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT,
    GetFileInformationByHandle,
};

use super::{cloud, windows_process::ticks};

const MAX_NEW_BYTES: u64 = 4 * 1024 * 1024;
const CHECKPOINT_BYTES: u64 = 64;

#[derive(Clone, Copy, Eq, PartialEq)]
struct FileId {
    volume: u32,
    index: u64,
    created: u64,
}

struct Checkpoint {
    file: FileId,
    end: u64,
    last_bytes: Vec<u8>,
}

pub(super) struct Log {
    path: PathBuf,
    before: Option<Checkpoint>,
    session: Option<Checkpoint>,
    bytes: Vec<u8>,
    evidence: cloud::Evidence,
}

impl Log {
    pub(super) fn capture(root: &Path) -> io::Result<Self> {
        let path = root.join("logs").join("GalaxyClient.log");
        let before = match open(&path) {
            Ok((mut file, id)) => {
                let end = file.metadata()?.len();
                let mut last_bytes = vec![0; end.min(CHECKPOINT_BYTES) as usize];
                file.seek(SeekFrom::Start(end - last_bytes.len() as u64))?;
                file.read_exact(&mut last_bytes)?;
                if !last_bytes.is_empty() && last_bytes.last() != Some(&b'\n') {
                    return Err(io::Error::other("Galaxy log is incomplete"));
                }
                Some(Checkpoint {
                    file: id,
                    end,
                    last_bytes,
                })
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        Ok(Self {
            path,
            before,
            session: None,
            bytes: Vec::new(),
            evidence: cloud::Evidence::Waiting,
        })
    }

    pub(super) fn read(
        &mut self,
        launched_at: u64,
        product: u64,
        game: u32,
    ) -> io::Result<cloud::Evidence> {
        let (mut file, id) = open(&self.path)?;
        if self.session.is_none() {
            let start = match self.before.take() {
                Some(before) if id == before.file => before,
                _ if id.created >= launched_at => Checkpoint {
                    file: id,
                    end: 0,
                    last_bytes: Vec::new(),
                },
                _ => return Err(io::Error::other("Galaxy log session is unknown")),
            };
            self.session = Some(start);
        }
        let base = self.session.as_ref().expect("log session was established");
        let end = file.metadata()?.len();
        let bytes_read = self.bytes.len() as u64;
        let length = end
            .checked_sub(base.end)
            .filter(|&size| size <= MAX_NEW_BYTES && size >= bytes_read)
            .ok_or_else(|| io::Error::other("Galaxy log changed or exceeds its limit"))?;
        if id != base.file || !tail_matches(&mut file, base.end, &base.last_bytes)? {
            return Err(io::Error::other("Galaxy log changed"));
        }
        // Recheck the appended bytes immediately preceding the read as well.
        // It catches in-place truncation and rewriting between observations.
        let last_at = self.bytes.len().saturating_sub(CHECKPOINT_BYTES as usize);
        if !tail_matches(&mut file, base.end + bytes_read, &self.bytes[last_at..])? {
            return Err(io::Error::other("Galaxy log changed"));
        }
        if length == bytes_read {
            return Ok(self.evidence);
        }
        file.seek(SeekFrom::Start(base.end + bytes_read))?;
        if file
            .take(length - bytes_read)
            .read_to_end(&mut self.bytes)? as u64
            != length - bytes_read
        {
            return Err(io::Error::other("Galaxy log changed while reading"));
        }
        let complete = self.bytes.last() == Some(&b'\n');
        let end = self
            .bytes
            .iter()
            .rposition(|byte| *byte == b'\n')
            .map_or(0, |index| index + 1);
        let text = std::str::from_utf8(&self.bytes[..end])
            .map_err(|_| io::Error::other("Galaxy log encoding is unknown"))?;
        self.evidence = match cloud::inspect(text, product, game) {
            cloud::Evidence::Complete if !complete => cloud::Evidence::Waiting,
            evidence => evidence,
        };
        Ok(self.evidence)
    }
}

fn tail_matches(file: &mut File, end: u64, expected: &[u8]) -> io::Result<bool> {
    if expected.is_empty() {
        return Ok(true);
    }
    let mut bytes = [0_u8; CHECKPOINT_BYTES as usize];
    file.seek(SeekFrom::Start(end - expected.len() as u64))?;
    file.read_exact(&mut bytes[..expected.len()])?;
    Ok(&bytes[..expected.len()] == expected)
}

fn open(path: &Path) -> io::Result<(File, FileId)> {
    crate::state::safe_path(path)?;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: a retained file handle and a writable output structure are live.
    let result = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) };
    if result == 0
        || !file.metadata()?.is_file()
        || info.nNumberOfLinks != 1
        || info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
    {
        return Err(io::Error::other("Galaxy log is not a regular local file"));
    }
    Ok((
        file,
        FileId {
            volume: info.dwVolumeSerialNumber,
            index: (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
            created: ticks(info.ftCreationTime),
        },
    ))
}

#[cfg(test)]
#[test]
fn a_rewritten_checkpoint_cannot_be_used_for_completion_evidence() {
    use std::io::Write as _;

    let target = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
        .join("target");
    std::fs::create_dir_all(&target).unwrap();
    let root = tempfile::tempdir_in(target).unwrap();
    let path = root.path().join("logs");
    std::fs::create_dir(&path).unwrap();
    let path = path.join("GalaxyClient.log");
    std::fs::write(&path, b"baseline\n").unwrap();
    let mut log = Log::capture(root.path()).unwrap();
    OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(b"appended\n")
        .unwrap();
    assert_eq!(log.read(0, 11, 42).unwrap(), cloud::Evidence::Waiting);
    std::fs::write(&path, b"modified\nappended\nmore data\n").unwrap();
    assert!(log.read(0, 11, 42).is_err());
}
