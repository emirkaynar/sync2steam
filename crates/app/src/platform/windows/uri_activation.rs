use super::wide;
use std::{path::Path, ptr};
use sync2steam_stores::epic::Handoff;
use windows_sys::{Win32::UI::Shell::ShellExecuteW, core::w};

pub(crate) fn open_epic(handoff: &Handoff) -> Result<(), String> {
    let uri = handoff.uri();
    if matches!(handoff, Handoff::Launch(_)) {
        return open_uri_direct(&uri);
    }
    open_with_fallback(&uri, super::explorer::open_uri, open_uri_direct)
}

pub(crate) fn open_gog(id: sync2steam_stores::gog::GogId) -> Result<(), String> {
    open_with_fallback(&id.galaxy_page(), super::explorer::open_uri, |uri| {
        open_uri_for(uri, "GOG Galaxy")
    })
}

pub(crate) fn play_with_galaxy(
    client: &Path,
    id: sync2steam_stores::gog::GogId,
    directory: &Path,
) -> Result<(), String> {
    let arguments = galaxy_play_arguments(id, directory)?;
    super::explorer::execute(client.as_os_str(), Some(&arguments)).map_err(|_| {
        "Windows could not hand the game off to GOG Galaxy. Open Galaxy and retry.".into()
    })
}

fn galaxy_play_arguments(
    id: sync2steam_stores::gog::GogId,
    directory: &Path,
) -> Result<String, String> {
    if !crate::state::absolute_local(directory) {
        return Err("Invalid GOG game directory.".into());
    }
    let path = directory.to_str().ok_or("Invalid GOG game directory.")?;
    let path = path.strip_prefix(r"\\?\").unwrap_or(path);
    Ok(format!(
        r#"/launchViaAutostart /gameId={} /command=runGame /path="{path}""#,
        id.numeric_id()
    ))
}

fn open_with_fallback(
    uri: &str,
    via_explorer: impl FnOnce(&str) -> Result<(), String>,
    directly: impl FnOnce(&str) -> Result<(), String>,
) -> Result<(), String> {
    via_explorer(uri).or_else(|explorer_error| {
        directly(uri).map_err(|direct_error| format!("{direct_error} {explorer_error}."))
    })
}

fn open_uri_direct(uri: &str) -> Result<(), String> {
    open_uri_for(uri, "Epic Games Launcher")
}

fn open_uri_for(uri: &str, launcher: &str) -> Result<(), String> {
    let uri = wide(uri);
    // SAFETY: the typed adapter builds the only accepted URI; the buffer remains
    // alive for this synchronous call. No shell command, arguments, or CWD are supplied.
    let result = unsafe {
        ShellExecuteW(
            ptr::null_mut(),
            w!("open"),
            uri.as_ptr(),
            ptr::null(),
            ptr::null(),
            1,
        )
    } as isize;
    if result > 32 {
        Ok(())
    } else if result == 31 || result == 2 || result == 3 {
        Err(format!(
            "{launcher} is unavailable. Install or repair it, then retry the shortcut."
        ))
    } else {
        Err(format!(
            "Windows could not open {launcher} (error {result})."
        ))
    }
}

#[cfg(test)]
#[test]
fn explorer_interface_failure_retries_the_same_uri_directly() {
    let game = sync2steam_stores::epic::EpicId::parse("epic:example:item:Game").unwrap();
    let handoff = Handoff::Installer(game);
    let uri = handoff.uri();
    assert!(
        open_with_fallback(
            &uri,
            |_| Err("No such interface supported (0x80004002)".into()),
            |retry| {
                assert_eq!(retry, uri);
                Ok(())
            },
        )
        .is_ok()
    );
}

#[cfg(test)]
#[test]
fn galaxy_play_uses_a_numeric_product_and_an_absolute_quoted_install_directory() {
    let id = sync2steam_stores::gog::GogId::parse("gog:1207658677").unwrap();
    assert_eq!(
        galaxy_play_arguments(id, Path::new(r"\\?\C:\GOG Games\Życie")).unwrap(),
        r#"/launchViaAutostart /gameId=1207658677 /command=runGame /path="C:\GOG Games\Życie""#,
    );
    assert!(galaxy_play_arguments(id, Path::new(r"relative\game")).is_err());
    assert!(galaxy_play_arguments(id, Path::new(r#"C:\bad" /command=shutdown"#)).is_err());
}
