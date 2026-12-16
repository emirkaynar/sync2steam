use super::super::EpicSource;
use crate::state;
use std::{
    ffi::OsString,
    fs,
    io::ErrorKind,
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
    ptr,
};
use sync2steam_stores::epic::is_local_volume;
use windows_sys::{
    Win32::{
        Foundation::{
            ERROR_FILE_NOT_FOUND, ERROR_NO_ASSOCIATION, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS,
        },
        System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ, RegGetValueW},
        UI::Shell::{
            ASSOCF_IS_PROTOCOL, ASSOCF_NOFIXUPS, ASSOCF_NOTRUNCATE, ASSOCSTR_EXECUTABLE,
            AssocQueryStringW,
        },
    },
    core::w,
};

const PREVIEW_LAUNCHER: &str = "Epic Games/Launcher/EpicGamesLauncher.exe";
const PREVIEW_DATA: &str = "com.epicgames.eglv2";
const LAUNCHER_EXE: &str = "EpicGamesLauncher.exe";
const NO_ASSOCIATION: i32 = (0x8007_0000 | ERROR_NO_ASSOCIATION) as i32;

pub(crate) fn epic_source(legacy_manifests: &Path, discover_live: bool) -> EpicSource {
    let local = discover_live
        .then(|| std::env::var_os("LOCALAPPDATA").map(PathBuf::from))
        .flatten();
    select_source(
        legacy_manifests,
        discover_live,
        protocol_launcher,
        local.as_deref(),
        registered_preview_data,
    )
}

fn select_source(
    legacy_manifests: &Path,
    discover_live: bool,
    association: impl FnOnce() -> Result<Option<PathBuf>, ()>,
    local: Option<&Path>,
    registered_data: impl FnOnce() -> Result<Option<PathBuf>, ()>,
) -> EpicSource {
    let legacy = || EpicSource::Legacy(legacy_manifests.to_path_buf());
    if !discover_live {
        return legacy();
    }
    let Ok(associated) = association() else {
        return EpicSource::Unavailable;
    };
    if associated.as_deref().is_some_and(is_legacy_launcher) {
        return legacy();
    }
    let Some(local) = local.filter(|path| safe_local(path)) else {
        return EpicSource::Unavailable;
    };
    let Ok(preview) = local_launcher(&local.join(PREVIEW_LAUNCHER)) else {
        return EpicSource::Unavailable;
    };
    if let Some(associated) = associated
        && !preview
            .as_ref()
            .is_some_and(|preview| preview.as_os_str().eq_ignore_ascii_case(&associated))
    {
        return EpicSource::Unavailable;
    }
    let Ok(registered_data) = registered_data() else {
        return EpicSource::Unavailable;
    };
    let conventional_data = local.join(PREVIEW_DATA);
    if preview.is_some() {
        let root = registered_data.unwrap_or(conventional_data);
        return if safe_local(&root) {
            EpicSource::Preview(root)
        } else {
            EpicSource::Unavailable
        };
    }
    if registered_data.is_none()
        && matches!(fs::symlink_metadata(conventional_data), Err(error) if error.kind() == ErrorKind::NotFound)
    {
        return legacy();
    }
    EpicSource::Unavailable
}

fn is_legacy_launcher(image: &Path) -> bool {
    let mut components = image.components().rev().map(|part| part.as_os_str());
    let [Some(exe), Some(architecture), Some(binaries), Some(portal)] =
        std::array::from_fn(|_| components.next())
    else {
        return false;
    };
    exe.eq_ignore_ascii_case(LAUNCHER_EXE)
        && (architecture.eq_ignore_ascii_case("Win32")
            || architecture.eq_ignore_ascii_case("Win64"))
        && binaries.eq_ignore_ascii_case("Binaries")
        && portal.eq_ignore_ascii_case("Portal")
}

fn safe_local(path: &Path) -> bool {
    is_local_volume(path) && state::safe_path(path).is_ok()
}

fn local_launcher(path: &Path) -> Result<Option<PathBuf>, ()> {
    if !safe_local(path)
        || !path
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case(LAUNCHER_EXE))
    {
        return Err(());
    }
    match fs::metadata(path) {
        Ok(metadata) if metadata.is_file() => path
            .canonicalize()
            .ok()
            .filter(|path| safe_local(path))
            .map(Some)
            .ok_or(()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        _ => Err(()),
    }
}

pub(crate) fn registered_legacy_epic_launcher() -> Option<PathBuf> {
    protocol_launcher()
        .ok()
        .flatten()
        .filter(|image| is_legacy_launcher(image))
}

pub(crate) fn preview_epic_launcher() -> Option<PathBuf> {
    let local = PathBuf::from(std::env::var_os("LOCALAPPDATA")?);
    let expected = local_launcher(&local.join(PREVIEW_LAUNCHER)).ok()??;
    match protocol_launcher().ok()? {
        Some(associated) if !associated.as_os_str().eq_ignore_ascii_case(&expected) => None,
        _ => Some(expected),
    }
}

fn protocol_launcher() -> Result<Option<PathBuf>, ()> {
    let mut path = [0u16; 2048];
    let mut size = path.len() as u32;
    // SAFETY: both input strings are static and the output buffer has the
    // indicated size. Read the executable association without registry fixups.
    let result = unsafe {
        AssocQueryStringW(
            ASSOCF_IS_PROTOCOL | ASSOCF_NOFIXUPS | ASSOCF_NOTRUNCATE,
            ASSOCSTR_EXECUTABLE,
            w!("com.epicgames.launcher"),
            w!("open"),
            path.as_mut_ptr(),
            &mut size,
        )
    };
    match result {
        0 => {
            let end = path.iter().position(|&unit| unit == 0).ok_or(())?;
            let path = PathBuf::from(OsString::from_wide(&path[..end]));
            // A broken association is distinct from the absence of an association.
            local_launcher(&path)?.map(Some).ok_or(())
        }
        NO_ASSOCIATION => Ok(None),
        _ => Err(()),
    }
}

fn registered_preview_data() -> Result<Option<PathBuf>, ()> {
    let mut path = [0u16; 2048];
    let mut bytes = size_of_val(&path) as u32;
    // SAFETY: the inputs are static UTF-16 strings. RegGetValueW receives the
    // capacity of the writable path buffer in bytes and expands REG_EXPAND_SZ.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Epic Games\\EpicGamesLauncher"),
            w!("AppDataPath"),
            RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ,
            ptr::null_mut(),
            path.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    match status {
        ERROR_SUCCESS => {
            let end = path.iter().position(|&unit| unit == 0).ok_or(())?;
            Ok(Some(OsString::from_wide(&path[..end]).into()))
        }
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => Ok(None),
        _ => Err(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn explicit_manifest_override_never_probes_the_live_launcher() {
        let legacy = Path::new(r"C:\fixture\Manifests");
        assert_eq!(
            select_source(
                legacy,
                false,
                || panic!("association lookup"),
                None,
                || { panic!("registry lookup") }
            ),
            EpicSource::Legacy(legacy.to_path_buf())
        );
    }

    #[test]
    fn registered_preview_uses_per_user_data_even_when_legacy_files_exist() {
        let fixture = tempfile::tempdir().unwrap();
        let local = fixture.path();
        let legacy = local.join("Manifests");
        fs::create_dir(&legacy).unwrap();
        fs::write(legacy.join("stale.item"), "{}").unwrap();
        let launcher = fixture_launcher(local, "Epic Games/Launcher/EpicGamesLauncher.exe");
        let data = local.join("PreviewData");
        fs::create_dir(&data).unwrap();
        assert_eq!(
            select_source(
                &legacy,
                true,
                || Ok(Some(launcher.clone())),
                Some(local),
                || Ok(Some(data.clone()))
            ),
            EpicSource::Preview(data)
        );
        fs::create_dir(local.join(PREVIEW_DATA)).unwrap();
        let unavailable_data = local.join("UnavailableRegisteredData");
        assert_eq!(
            select_source(
                &legacy,
                true,
                || Ok(Some(launcher)),
                Some(local),
                || Ok(Some(unavailable_data.clone()))
            ),
            EpicSource::Preview(unavailable_data)
        );
    }

    #[test]
    fn unregistered_preview_uses_the_conventional_data_path() {
        let fixture = tempfile::tempdir().unwrap();
        let local = fixture.path();
        fixture_launcher(local, "Epic Games/Launcher/EpicGamesLauncher.exe");
        let data = local.join("com.epicgames.eglv2");
        fs::create_dir(&data).unwrap();
        fs::write(data.join("installations.jsonl"), "{}").unwrap();
        assert_eq!(
            select_source(
                &local.join("Manifests"),
                true,
                || Ok(None),
                Some(local),
                || Ok(None)
            ),
            EpicSource::Preview(data)
        );
    }

    #[test]
    fn registered_legacy_wins_over_inactive_preview_files() {
        let fixture = tempfile::tempdir().unwrap();
        let local = fixture.path();
        fixture_launcher(local, "Epic Games/Launcher/EpicGamesLauncher.exe");
        let legacy = local.join("Manifests");
        let launcher =
            fixture_launcher(local, "Legacy/Portal/Binaries/Win64/EpicGamesLauncher.exe");
        assert_eq!(
            select_source(
                &legacy,
                true,
                || Ok(Some(launcher)),
                Some(local),
                || panic!("Preview registry lookup")
            ),
            EpicSource::Legacy(legacy)
        );
    }

    #[test]
    fn legacy_launcher_classification_requires_the_legacy_executable_layout() {
        assert!(is_legacy_launcher(Path::new(
            r"D:\Launcher\Portal\Binaries\Win32\epicgameslauncher.exe"
        )));
        assert!(is_legacy_launcher(Path::new(
            r"C:\Legacy\Portal\Binaries\Win64\EpicGamesLauncher.exe"
        )));
        assert!(!is_legacy_launcher(Path::new(
            r"C:\User\AppData\Local\Epic Games\Launcher\EpicGamesLauncher.exe"
        )));
        assert!(!is_legacy_launcher(Path::new(
            r"C:\Legacy\Portal\Binaries\Win64\Unknown.exe"
        )));
    }

    #[test]
    fn ambiguous_or_broken_preview_evidence_does_not_use_legacy() {
        let fixture = tempfile::tempdir().unwrap();
        let local = fixture.path();
        let legacy = local.join("Manifests");
        let launcher = fixture_launcher(local, "Epic Games/Launcher/EpicGamesLauncher.exe");
        assert_eq!(
            select_source(
                &legacy,
                true,
                || Ok(Some(launcher)),
                Some(local),
                || Ok(Some("relative".into()))
            ),
            EpicSource::Unavailable
        );
        let other = fixture_launcher(local, "Other/EpicGamesLauncher.exe");
        assert_eq!(
            select_source(&legacy, true, || Ok(Some(other)), Some(local), || Ok(None)),
            EpicSource::Unavailable
        );
        assert_eq!(
            select_source(&legacy, true, || Err(()), Some(local), || Ok(None)),
            EpicSource::Unavailable
        );
    }

    #[test]
    fn legacy_without_association_is_available_when_no_preview_signals_exist() {
        let fixture = tempfile::tempdir().unwrap();
        let local = fixture.path();
        let legacy = local.join("Manifests");
        assert_eq!(
            select_source(&legacy, true, || Ok(None), Some(local), || Ok(None)),
            EpicSource::Legacy(legacy.clone())
        );
        fs::create_dir(local.join("com.epicgames.eglv2")).unwrap();
        assert_eq!(
            select_source(&legacy, true, || Ok(None), Some(local), || Ok(None)),
            EpicSource::Unavailable
        );
    }

    fn fixture_launcher(local: &Path, relative: &str) -> PathBuf {
        let launcher = local.join(relative);
        fs::create_dir_all(launcher.parent().unwrap()).unwrap();
        fs::write(&launcher, []).unwrap();
        launcher.canonicalize().unwrap()
    }
}
