//! Shared Epic source selection for scans, shortcut dispatch and status checks.

use std::{
    collections::{BTreeMap, BTreeSet},
    time::Instant,
};

use sync2steam_core::InstallationState;
use sync2steam_stores::epic::{self, EpicId, EpicSnapshot, Handoff, InstalledLaunch};

use crate::{platform, settings::Settings};

pub(crate) use platform::EpicSource;

impl EpicSource {
    pub(crate) fn label(&self) -> &'static str {
        match self {
            Self::Legacy(_) => "Epic Legacy",
            Self::Preview(_) => "Epic Preview",
            Self::Unavailable => "Epic launcher unavailable",
        }
    }

    pub(crate) fn for_settings(settings: &Settings) -> Self {
        let default = Settings::default_epic_manifests();
        let configured = &settings.epic_manifests;
        let automatic = configured.as_os_str().is_empty()
            || configured
                .components()
                .zip(default.components())
                .all(|(a, b)| a.as_os_str().eq_ignore_ascii_case(b.as_os_str()))
                && configured.components().count() == default.components().count();
        let legacy = if automatic { &default } else { configured };
        platform::epic_source(legacy, automatic)
    }

    pub(crate) fn scan(&self) -> EpicSnapshot {
        match self {
            Self::Legacy(root) => epic::discover(root),
            Self::Preview(root) => epic::preview::discover(root),
            Self::Unavailable => EpicSnapshot {
                warnings: vec!["Couldn’t confirm which Epic Games Launcher is active. Open Epic and refresh the library.".into()],
                ..EpicSnapshot::default()
            },
        }
    }

    pub(crate) fn launch(&self, id: &EpicId) -> (Handoff, Option<InstalledLaunch>) {
        match self {
            Self::Legacy(root) => epic::resolve_installed(root, id),
            Self::Preview(root) => epic::preview::resolve_installed(root, id),
            Self::Unavailable => (Handoff::Library, None),
        }
    }

    pub(crate) fn observe(
        &self,
        ids: &BTreeSet<String>,
        deadline: Instant,
    ) -> BTreeMap<String, InstallationState> {
        match self {
            Self::Legacy(root) => epic::managed_installation(root, ids, deadline),
            Self::Preview(root) => epic::preview::managed_installation(root, ids, deadline),
            Self::Unavailable => ids
                .iter()
                .map(|id| (id.clone(), InstallationState::Unknown))
                .collect(),
        }
    }

    pub(crate) fn observe_portraits(
        &self,
        ids: &BTreeSet<String>,
        deadline: Instant,
    ) -> BTreeMap<String, InstallationState> {
        match self {
            Self::Preview(root) => epic::preview::portrait_installation(root, ids, deadline),
            _ => self.observe(ids, deadline),
        }
    }

    #[cfg(windows)]
    pub(crate) fn directory(&self) -> Option<&std::path::Path> {
        match self {
            Self::Legacy(root) | Self::Preview(root) => Some(root),
            Self::Unavailable => None,
        }
    }
}
