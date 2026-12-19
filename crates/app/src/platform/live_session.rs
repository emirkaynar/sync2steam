use std::{io, path::Path};

use sync2steam_steam::{Installation, LiveClientSession};

pub(crate) struct LiveSteamSession {
    client: LiveClientSession,
    installation: Installation,
    profile: u32,
}

impl LiveSteamSession {
    pub(crate) fn open(root: &Path, profile: u32) -> io::Result<Option<Self>> {
        match Installation::require_client_closed() {
            Ok(()) => return Ok(None),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
            Err(error) => return Err(error),
        }
        let pid = super::active_steam_pid().ok_or_else(other_profile)?;
        let installation = Installation::open(root)?;
        let session = Self {
            client: installation.live_client(pid)?,
            installation,
            profile,
        };
        session.verify()?;
        Ok(Some(session))
    }

    pub(crate) fn verify(&self) -> io::Result<()> {
        self.client.verify()?;
        if super::active_steam_pid() != Some(self.client.pid())
            || super::active_steam_user() != Some(self.profile)
            || !super::steam_root()
                .and_then(|root| Installation::open(&root).ok())
                .is_some_and(|active| active.root() == self.installation.root())
        {
            return Err(other_profile());
        }
        Ok(())
    }
}

fn other_profile() -> io::Error {
    io::Error::other("Open the selected Steam profile, then try again.")
}
