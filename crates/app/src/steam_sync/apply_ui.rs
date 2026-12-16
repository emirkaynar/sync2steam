#[cfg(target_arch = "wasm32")]
use gpui_kit::{Context, Window};
#[cfg(windows)]
use sync2steam_steam::Installation;

use crate::desktop::shell::Desktop;

#[cfg(windows)]
pub(crate) use super::shortcut_restart::{ShortcutArtworkProgress, ShortcutPrompt};

pub(crate) fn steam_running() -> Result<bool, String> {
    #[cfg(target_arch = "wasm32")]
    return Ok(false);

    #[cfg(windows)]
    match Installation::require_client_closed() {
        Ok(()) => Ok(false),
        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => Ok(true),
        Err(_) => {
            Err("Steam's running status could not be verified. Exit Steam and try again.".into())
        }
    }
}

impl Desktop {
    pub(crate) fn can_apply_shortcuts(&self) -> bool {
        self.workspace.is_some()
            && self.writes_available
            && !self.is_busy()
            && !self.pending_recovery
            && self.library.managed.is_some()
            && !self.library.selected.is_empty()
    }

    pub(crate) fn restart_note_shown(&self) -> bool {
        self.can_apply_shortcuts()
            && !self.settings.ask_before_steam_restart
            && self.steam_running == Some(true)
    }

    pub(crate) fn shortcut_apply_counts(&self) -> Option<(usize, usize)> {
        #[cfg(windows)]
        return *self.shortcut_artwork_progress.as_ref()?.try_lock().ok()?;

        #[cfg(target_arch = "wasm32")]
        None
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn apply_selected_shortcuts(&mut self, _: &mut Window, _: &mut Context<Self>) {}
}
