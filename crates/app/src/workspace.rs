//! Location of the application-owned state used by feature operations.
#[cfg(not(target_arch = "wasm32"))]
use crate::state;
use std::path::PathBuf;

#[derive(Clone)]
pub struct Workspace {
    pub(crate) root: PathBuf,
}

impl Workspace {
    #[cfg(not(target_arch = "wasm32"))]
    pub fn open() -> Result<Self, String> {
        Ok(Self {
            root: state::state_root()?,
        })
    }
}
