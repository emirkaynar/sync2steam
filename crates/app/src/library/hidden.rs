use std::{collections::BTreeSet, io::ErrorKind};

use crate::{settings::Settings, state, workspace::Workspace};

const LIMIT: usize = 16 * 1024 * 1024;
const READ_ERROR: &str = "Couldn’t read hidden games for the selected Steam profile.";

impl Workspace {
    pub(super) fn hidden_games(
        &self,
        settings: &Settings,
        profile: u32,
    ) -> Result<BTreeSet<String>, String> {
        let path = self.profile_state_file(settings, profile, "hidden-games.json")?;
        let bytes = match state::read_file(&path, LIMIT) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(BTreeSet::new()),
            Err(_) => return Err(READ_ERROR.into()),
        };
        let ids: BTreeSet<String> = serde_json::from_slice(&bytes).map_err(|_| READ_ERROR)?;
        if ids.iter().any(|id| {
            id.split_once(':').is_none_or(|(store, product)| {
                sync2steam_core::StoreProductId::new(store, product).is_none()
            })
        }) {
            return Err(READ_ERROR.into());
        }
        Ok(ids)
    }

    pub(super) fn replace_hidden_games(
        &self,
        settings: &Settings,
        profile: u32,
        expected: &BTreeSet<String>,
        next: &BTreeSet<String>,
    ) -> Result<(), String> {
        let path = self.profile_state_file(settings, profile, "hidden-games.json")?;
        let lock = path.with_extension("lock");
        let error = "Couldn’t save hidden games.";
        state::safe_path(&lock).map_err(|_| error)?;
        std::fs::create_dir_all(path.parent().ok_or(error)?).map_err(|_| error)?;
        state::safe_path(&lock).map_err(|_| error)?;
        let guard = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(lock)
            .map_err(|_| error)?;
        guard
            .try_lock()
            .map_err(|_| "Hidden games are being edited. Try again.")?;
        if self.hidden_games(settings, profile)? != *expected {
            return Err("Hidden games changed. Refresh and try again.".into());
        }
        let bytes = serde_json::to_vec(next).map_err(|_| error)?;
        if bytes.len() > LIMIT {
            return Err("Hidden games exceed the profile size limit.".into());
        }
        state::write_file(&path, &bytes).map_err(|_| error.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn hidden_games_are_scoped_and_reject_stale_edits() {
        let roots =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/fixture-tmp");
        fs::create_dir_all(&roots).unwrap();
        let dir = tempfile::tempdir_in(roots.canonicalize().unwrap()).unwrap();
        let [first, second] = ["Steam", "Steam2"].map(|name| {
            let steam_root = dir.path().join(name);
            for profile in [42, 43] {
                fs::create_dir_all(steam_root.join(format!("userdata/{profile}/config"))).unwrap();
            }
            fs::write(steam_root.join("steam.exe"), []).unwrap();
            Settings {
                steam_root,
                ..Default::default()
            }
        });
        let workspace = Workspace {
            root: dir.path().join("State"),
        };
        let empty = BTreeSet::new();
        let hidden = BTreeSet::from(["epic:store:item:release".into()]);
        workspace
            .replace_hidden_games(&first, 42, &empty, &hidden)
            .unwrap();
        assert_eq!(workspace.hidden_games(&first, 42).unwrap(), hidden);
        assert_eq!(workspace.hidden_games(&first, 43).unwrap(), empty);
        assert_eq!(workspace.hidden_games(&second, 42).unwrap(), empty);
        assert!(
            workspace
                .replace_hidden_games(&first, 42, &empty, &empty)
                .is_err()
        );
        workspace
            .replace_hidden_games(&first, 42, &hidden, &empty)
            .unwrap();
        assert_eq!(workspace.hidden_games(&first, 42).unwrap(), empty);

        let path = workspace
            .profile_state_file(&first, 42, "hidden-games.json")
            .unwrap();
        fs::write(&path, br#"["invalid"]"#).unwrap();
        assert!(workspace.hidden_games(&first, 42).is_err());
        assert!(
            workspace
                .replace_hidden_games(&first, 42, &empty, &hidden)
                .is_err()
        );
        assert_eq!(fs::read(path).unwrap(), br#"["invalid"]"#);
    }
}
