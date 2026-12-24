//! Metadata first. Only changed, verified slots need their source bytes.
use super::*;
use crate::{
    artwork::{provider::MAX_IMAGE, storage::valid_digest},
    steam_sync::parse_source_id,
};
use sync2steam_steam::{
    ArtworkFormat, ArtworkMetadata, ArtworkSource, ManagedShortcut, cues::renderer_version,
};

pub(in crate::artwork) enum CuePreparation {
    Ready(Box<Artwork>),
    Current,
    NotSupplied,
    Deferred,
    Unavailable,
}

fn needs_render(
    slot: ArtworkSlot,
    prior: &ArtworkMetadata,
    next: &RenderSpec,
    title: &str,
) -> bool {
    prior.spec != *next
        || (prior.renderer_version < renderer_version(slot)
            && (prior.spec.status.is_some() || !prior.spec.stores.is_empty()))
        || matches!(&prior.source, ArtworkSource::Fallback { title: previous } if previous != title)
}

/// Select changes before the worker's batch cap. A single installation near
/// the end of a large library must be visible to the very next check.
pub(crate) fn pending_slots(
    settings: &Settings,
    game: &ManagedShortcut,
    evidence: &Evidence,
    hidden: &BTreeSet<String>,
) -> BTreeSet<ArtworkSlot> {
    let mut result = BTreeSet::new();
    let id = &game.source_id;
    if evidence.grayscale(id).is_none() {
        return result;
    }
    let hide = hidden.contains(id);
    for slot in [ArtworkSlot::Portrait, ArtworkSlot::Hero] {
        let options = if slot == ArtworkSlot::Portrait {
            settings.visual_cues.portrait
        } else {
            settings.visual_cues.hero
        };
        if !hide
            && options.stores
            && !settings.visual_cues.all_linked_stores
            && evidence
                .links
                .get(id)
                .is_some_and(|(_, store)| store.is_none())
        {
            continue;
        }
        let mut next = spec_for(settings, slot, id, Some(evidence), hide);
        if let Some(prior) = game.artwork.get(&slot) {
            if matches!(prior.source, ArtworkSource::Fallback { .. }) {
                next.grayscale = false;
            }
            if needs_render(slot, prior, &next, &game.title) {
                result.insert(slot);
            }
        } else if game.clean_artwork_digests.contains_key(&slot) {
            let prev = RenderSpec {
                grayscale: slot == ArtworkSlot::Portrait && game.grayscale_portrait,
                ..Default::default()
            };
            if next != prev {
                result.insert(slot);
            }
        }
    }
    result
}

pub(crate) struct CueInputs<'a> {
    pub(crate) planner: &'a sync2steam_steam::ManagedProfile,
    pub(crate) settings: &'a Settings,
    pub(crate) evidence: &'a Evidence,
    pub(crate) hidden: &'a BTreeSet<String>,
    pub(crate) scheduled: bool,
}

impl CueInputs<'_> {
    pub(crate) fn prepare(
        &self,
        workspace: &Workspace,
        game: &ManagedShortcut,
        slot: ArtworkSlot,
    ) -> Result<Option<Artwork>, String> {
        match self.prepare_slot(workspace, game, slot)? {
            CuePreparation::Ready(asset) => Ok(Some(*asset)),
            _ => Ok(None),
        }
    }

    pub(in crate::artwork) fn prepare_slot(
        &self,
        workspace: &Workspace,
        game: &ManagedShortcut,
        slot: ArtworkSlot,
    ) -> Result<CuePreparation, String> {
        let Self {
            planner,
            settings,
            evidence,
            scheduled,
            ..
        } = *self;
        let source = &game.source_id;
        let prior = game.artwork.get(&slot);
        let clean = game.clean_artwork_digests.get(&slot);
        let generated = prior.is_some_and(|p| matches!(p.source, ArtworkSource::Fallback { .. }));
        if clean.is_none() && prior.is_none() {
            // Shortcut publication can supply a title fallback. A cue refresh
            // only revisits artwork that was previously supplied.
            return Ok(CuePreparation::NotSupplied);
        }
        let hide = self.hidden.contains(source);
        let mut spec = spec_for(settings, slot, source, Some(evidence), hide);
        let options = if slot == ArtworkSlot::Portrait {
            settings.visual_cues.portrait
        } else {
            settings.visual_cues.hero
        };
        if generated {
            spec.grayscale = false
        }
        let uncertain_status = evidence.grayscale(source).is_none()
            && ((!hide && options.status)
                || (slot == ArtworkSlot::Portrait
                    && settings.grayscale_uninstalled_steam
                    && !generated));
        let uncertain_store = !hide
            && options.stores
            && !settings.visual_cues.all_linked_stores
            && evidence
                .links
                .get(source)
                .is_some_and(|(_, launch)| launch.is_none());
        if uncertain_store || uncertain_status {
            // Preserve any unresolved part while allowing explicit removals.
            if scheduled {
                return Ok(CuePreparation::Deferred);
            }
            if uncertain_status {
                if options.status && !hide {
                    spec.status = prior
                        .and_then(|p| p.spec.status)
                        .map(|_| options.status_corner);
                }
                if slot == ArtworkSlot::Portrait
                    && settings.grayscale_uninstalled_steam
                    && !generated
                {
                    spec.grayscale = game.grayscale_portrait;
                }
            }
            if uncertain_store && let Some(p) = prior {
                spec.stores = p.spec.stores.clone();
                spec.store_corner = p.spec.store_corner;
            }
        }

        let unchanged = || {
            if uncertain_store || uncertain_status {
                CuePreparation::Deferred
            } else {
                CuePreparation::Current
            }
        };
        if let Some(previous) = prior {
            if !needs_render(slot, previous, &spec, &game.title) {
                return Ok(unchanged());
            }
            return workspace
                .rerender_owned(planner, game.app_id, slot, previous, spec)
                .map(|asset| {
                    asset
                        .map(Box::new)
                        .map_or(CuePreparation::Unavailable, CuePreparation::Ready)
                });
        }
        if let Some(clean) = clean {
            let old = RenderSpec {
                grayscale: slot == ArtworkSlot::Portrait && game.grayscale_portrait,
                ..Default::default()
            };
            if old == spec {
                return Ok(unchanged());
            }
            if old.grayscale {
                return planner
                    .retained_portrait(game.app_id, clean, spec)
                    .map(|asset| CuePreparation::Ready(Box::new(asset)))
                    .map_err(|e| e.to_string());
            }
            let Some(choice) = workspace.artwork_choice(&parse_source_id(source)?, slot)? else {
                return Ok(CuePreparation::Unavailable);
            };
            let Ok(bytes) = choice.bytes() else {
                return Ok(CuePreparation::Unavailable);
            };
            let asset = Artwork::from_cached_bytes(slot, bytes, spec).map_err(|e| e.to_string())?;
            return Ok(CuePreparation::Ready(Box::new(
                asset.for_owned_clean_digest(clean.clone()),
            )));
        }
        Ok(CuePreparation::NotSupplied)
    }
}

impl Workspace {
    pub(crate) fn verify_cue_sources(
        &self,
        requests: &[sync2steam_steam::ChangeRequest],
    ) -> Result<(), String> {
        for request in requests {
            if let sync2steam_steam::ChangeRequest::RefreshArtwork { artwork, .. } = request {
                for (digest, format) in artwork.iter().filter_map(Artwork::cached_source) {
                    self.cue_source_bytes(digest, format)?;
                }
            }
        }
        Ok(())
    }

    fn cue_source_bytes(&self, digest: &str, format: ArtworkFormat) -> Result<Vec<u8>, String> {
        if !valid_digest(digest) {
            return Err("Invalid original artwork reference.".into());
        }
        let ext = match format {
            ArtworkFormat::Png => "png",
            ArtworkFormat::Jpeg => "jpg",
        };
        let path = self
            .root
            .join("artwork/cache")
            .join(format!("{digest}.{ext}"));
        let bytes = state::read_file(&path, MAX_IMAGE)
            .map_err(|_| "The original artwork is unavailable.")?;
        if state::hash(&bytes) != digest {
            return Err("The original artwork changed.".into());
        }
        Ok(bytes)
    }

    fn rerender_owned(
        &self,
        planner: &sync2steam_steam::ManagedProfile,
        app_id: u32,
        slot: ArtworkSlot,
        prior: &ArtworkMetadata,
        spec: RenderSpec,
    ) -> Result<Option<Artwork>, String> {
        let asset = match &prior.source {
            ArtworkSource::RetainedPortrait { clean_digest } => planner
                .retained_portrait(app_id, clean_digest, spec)
                .map_err(|e| e.to_string())?,
            ArtworkSource::Fallback { .. } => Artwork::fallback_portrait(spec),
            ArtworkSource::Cached { digest, format, .. } => {
                let Ok(bytes) = self.cue_source_bytes(digest, *format) else {
                    return Ok(None);
                };
                Artwork::from_cached_bytes(slot, bytes, spec).map_err(|e| e.to_string())?
            }
        };
        Ok(Some(asset.for_owned_source(prior.clone())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renderer_upgrade_only_refreshes_existing_badges() {
        let plain = RenderSpec::default();
        let grayscale = RenderSpec {
            grayscale: true,
            ..RenderSpec::default()
        };
        let status_badge = RenderSpec {
            status: Some(Corner::BottomRight),
            ..RenderSpec::default()
        };
        let store_badge = RenderSpec {
            stores: vec![("Epic".into(), 0xabcdef)],
            ..RenderSpec::default()
        };
        for (spec, refresh) in [
            (plain, false),
            (grayscale, false),
            (status_badge, true),
            (store_badge, true),
        ] {
            let mut prior = ArtworkMetadata {
                source: ArtworkSource::Cached {
                    digest: "original".into(),
                    clean_digest: "clean".into(),
                    format: ArtworkFormat::Png,
                },
                spec: spec.clone(),
                renderer_version: 1,
            };
            for slot in [ArtworkSlot::Portrait, ArtworkSlot::Hero] {
                prior.renderer_version = 1;
                assert_eq!(needs_render(slot, &prior, &spec, "Title"), refresh);
                prior.renderer_version = 2;
                assert_eq!(
                    needs_render(slot, &prior, &spec, "Title"),
                    refresh && slot == ArtworkSlot::Portrait
                );
                prior.renderer_version = renderer_version(slot);
                assert!(!needs_render(slot, &prior, &spec, "Title"));
            }
        }
    }
}
