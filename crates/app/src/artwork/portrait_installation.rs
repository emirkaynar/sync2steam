//! Installation evidence for owned Steam portraits, shared by publication and scheduled checks.

use std::{
    collections::{BTreeMap, BTreeSet},
    time::{Duration, Instant},
};

use sync2steam_core::InstallationState::{self, Installed, Installing, NotInstalled, Unknown};

#[cfg(windows)]
use crate::gog_source;
use crate::{
    epic_source::EpicSource,
    library::copies::{Candidate, CopyPreferences},
    settings::Settings,
    workspace::Workspace,
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Sources {
    pub xbox_enabled: bool,
    pub epic: EpicSource,
    #[cfg(windows)]
    pub gog: Option<gog_source::PortraitSource>,
}

impl Sources {
    pub(crate) fn for_settings(settings: &Settings) -> Self {
        Self {
            xbox_enabled: settings.xbox_enabled,
            epic: EpicSource::for_settings(settings),
            #[cfg(windows)]
            gog: Some(gog_source::PortraitSource::discover()),
        }
    }

    pub(crate) fn observe(
        &self,
        sources: &BTreeSet<String>,
        managed: &BTreeSet<&str>,
        copies: &CopyPreferences,
        deadline: Instant,
    ) -> Evidence {
        let ids = sources
            .iter()
            .map(String::as_str)
            .chain(sources.iter().flat_map(|source| {
                copies
                    .links
                    .get(source)
                    .filter(|link| !link.alternates().any(|id| managed.contains(id)))
                    .into_iter()
                    .flat_map(|link| link.alternates())
            }));
        let (xbox, ids): (BTreeSet<_>, BTreeSet<_>) = ids.partition(|id| id.starts_with("xbox:"));
        let (epic, gog) = ids
            .into_iter()
            .filter(|id| id.starts_with("epic:") || id.starts_with("gog:"))
            .map(str::to_owned)
            .partition::<BTreeSet<_>, _>(|id| id.starts_with("epic:"));
        let observed = if epic.is_empty() {
            BTreeMap::new()
        } else {
            self.epic.observe_portraits(&epic, deadline)
        };
        #[cfg(windows)]
        let observed = {
            let mut observed = observed;
            if let Some(source) = &self.gog {
                observed.extend(source.observe(&gog, deadline));
            }
            observed
        };
        #[cfg(not(windows))]
        let _ = gog;
        let mut observed = observed;
        let mut game_pass = BTreeSet::new();
        // Include missing entries in the review so a failed rescan invalidates prior evidence.
        for id in &xbox {
            observed.insert((*id).to_owned(), Unknown);
        }
        if self.xbox_enabled && !xbox.is_empty() && Instant::now() < deadline {
            let snapshot = crate::xbox::scan();
            if Instant::now() < deadline {
                for product in snapshot.products {
                    if xbox.contains(product.id.as_str()) {
                        if product.evidence == sync2steam_core::ProductEvidence::GamePassCatalog {
                            game_pass.insert(product.id.to_string());
                        }
                        observed.insert(product.id.to_string(), product.installation);
                    }
                }
            }
        }
        let state = |id: &str| observed.get(id).copied().unwrap_or(Unknown);
        let mut links = BTreeMap::new();
        let modes = sources
            .iter()
            .map(|source| {
                let status = if let Some(link) = copies
                    .links
                    .get(source)
                    .filter(|link| !link.alternates().any(|id| managed.contains(id)))
                {
                    let members = link
                        .members(source)
                        .map(|id| (id, state(id)))
                        .collect::<Vec<_>>();
                    let launch = selected_launch(copies, &members, link.pin.as_deref());
                    links.insert(
                        source.clone(),
                        (
                            link.alternates().map(str::to_owned).collect(),
                            launch.map(str::to_owned),
                        ),
                    );
                    selected_mode(copies, &members, link.pin.as_deref())
                } else {
                    grayscale(state(source))
                };
                (source.clone(), status)
            })
            .collect();
        Evidence {
            game_pass,
            sources: self.clone(),
            observed,
            modes,
            links,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ReviewedPortraits {
    pub copies: CopyPreferences,
    pub evidence: Evidence,
}

impl Workspace {
    pub(crate) fn review_portrait_installation(
        &self,
        settings: &Settings,
        profile: u32,
        ids: &BTreeSet<String>,
    ) -> Result<ReviewedPortraits, String> {
        let copies = self.copy_preferences(settings, profile)?;
        let entries = self.managed(settings, profile)?;
        let managed = entries
            .iter()
            .map(|entry| entry.source_id.as_str())
            .collect();
        let evidence = Sources::for_settings(settings).observe(
            ids,
            &managed,
            &copies,
            Instant::now() + Duration::from_secs(25),
        );
        Ok(ReviewedPortraits { copies, evidence })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Evidence {
    sources: Sources,
    pub game_pass: BTreeSet<String>,
    observed: BTreeMap<String, InstallationState>,
    pub modes: BTreeMap<String, Option<bool>>,
    pub links: BTreeMap<String, (BTreeSet<String>, Option<String>)>,
}

impl Evidence {
    pub(crate) fn grayscale(&self, id: &str) -> Option<bool> {
        self.modes.get(id).copied().flatten()
    }

    /// A recheck may cover just the batch about to be written.
    #[cfg(windows)]
    pub(crate) fn confirms(&self, fresh: &Self) -> bool {
        self.sources == fresh.sources
            && fresh
                .modes
                .keys()
                .all(|id| self.links.get(id) == fresh.links.get(id))
            && fresh.observed.iter().all(|(id, state)| {
                self.observed.get(id) == Some(state)
                    && self.game_pass.contains(id) == fresh.game_pass.contains(id)
            })
            && fresh
                .modes
                .iter()
                .all(|(id, mode)| self.modes.get(id) == Some(mode))
    }
}

fn grayscale(status: InstallationState) -> Option<bool> {
    match status {
        Installed => Some(false),
        NotInstalled => Some(true),
        Installing | Unknown => None,
    }
}

fn selected_launch<'a>(
    preferences: &CopyPreferences,
    copies: &[(&'a str, InstallationState)],
    pin: Option<&str>,
) -> Option<&'a str> {
    if let Some(pin) = pin {
        return copies.iter().find(|(id, _)| *id == pin).map(|(id, _)| *id);
    }
    // Resolve all combinations because a stable installation state can still
    // leave the dispatch store ambiguous.
    let choose = |mask: u8| {
        let mut index = 0;
        preferences
            .preferred(copies.iter().copied().map(|(id, state)| {
                let installed = grayscale(state).map_or(mask & (1 << index) != 0, |gray| !gray);
                index += 1;
                Candidate {
                    id,
                    installed,
                    action: Some(()),
                }
            }))
            .map(|candidate| candidate.id)
    };
    let first = choose(0)?;
    (1..(1 << copies.len()))
        .all(|mask| choose(mask) == Some(first))
        .then_some(first)
}

fn selected_mode(
    preferences: &CopyPreferences,
    copies: &[(&str, InstallationState)],
    pin: Option<&str>,
) -> Option<bool> {
    if let Some(pin) = pin {
        return copies
            .iter()
            .copied()
            .find(|(id, _)| *id == pin)
            .and_then(|(_, status)| grayscale(status));
    }
    // Use the same store and installed-first order as dispatch. An uncertain
    // copy may be installed or absent, so require the color to agree in both cases.
    let choose = |assume: bool| {
        preferences
            .preferred(copies.iter().copied().map(|(id, state)| {
                let installed = grayscale(state).map_or(assume, |gray| !gray);
                Candidate {
                    id,
                    installed,
                    action: Some(!installed),
                }
            }))
            .and_then(|copy| copy.action)
    };
    let absent = choose(false);
    (absent == choose(true)).then_some(absent).flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linked_portraits_follow_policy_and_preserve_uncertainty() {
        const EPIC: &str = "epic:fixture:product:game";
        const GOG: &str = "gog:42";
        let mut preferences = CopyPreferences::default();
        assert_eq!(
            selected_launch(&preferences, &[(EPIC, Installed), (GOG, Unknown)], None),
            None
        );
        assert_eq!(
            selected_launch(
                &preferences,
                &[(EPIC, Installed), (GOG, NotInstalled)],
                None
            ),
            Some(EPIC)
        );
        assert_eq!(
            selected_launch(
                &preferences,
                &[(EPIC, Installed), (GOG, NotInstalled)],
                Some(GOG)
            ),
            Some(GOG)
        );
        assert_eq!(
            selected_launch(&preferences, &[(EPIC, Installed), (GOG, Installed)], None),
            Some(GOG)
        );
        let mode = |preferences: &CopyPreferences, epic, gog, pin| {
            selected_mode(preferences, &[(EPIC, epic), (GOG, gog)], pin)
        };
        assert_eq!(
            mode(&preferences, Installed, NotInstalled, None),
            Some(false)
        );
        assert_eq!(
            mode(&preferences, Installed, NotInstalled, Some(GOG)),
            Some(true)
        );
        assert_eq!(
            mode(&preferences, NotInstalled, Installed, None),
            Some(false)
        );
        assert_eq!(mode(&preferences, NotInstalled, Unknown, None), None);
        assert_eq!(mode(&preferences, Installed, Installing, None), Some(false));
        assert_eq!(
            mode(&preferences, NotInstalled, NotInstalled, None),
            Some(true)
        );
        assert_eq!(mode(&preferences, Installed, Installing, Some(GOG)), None);
        preferences.prefer_installed = false;
        assert_eq!(
            mode(&preferences, Installed, NotInstalled, None),
            Some(true)
        );
        assert_eq!(mode(&preferences, Unknown, NotInstalled, None), Some(true));
    }
}
