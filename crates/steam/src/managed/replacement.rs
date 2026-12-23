use crate::{
    ArtworkMetadata, ArtworkSlot, ArtworkSource,
    artwork::{Artwork, CueArtwork},
    conflict,
    files::{self, Identity, Snapshot},
    transaction::{self, Target},
};

use super::{ChangeRequest, Location, ManagedProfile, Plan, ownership::Binding};
use std::io;

/// A verified external edit offered for replacement by one selected image.
/// The approval covers the same file identity and contents seen during review.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ChangedArtwork {
    location: Location,
    state: std::path::PathBuf,
    launcher: Identity,
    grid: Option<Vec<Identity>>,
    source_id: String,
    binding: Binding,
    slot: ArtworkSlot,
    current_identity: Identity,
    current_digest: String,
    selected_digest: String,
    selected_metadata: Option<ArtworkMetadata>,
    portrait_grayscale: Option<bool>,
}

impl ChangedArtwork {
    pub fn source_id(&self) -> &str {
        &self.source_id
    }

    pub fn title(&self) -> &str {
        &self.binding.title
    }

    pub fn slot(&self) -> ArtworkSlot {
        self.slot
    }
}

impl ManagedProfile {
    pub(super) fn verify_selected_artwork(
        &self,
        plan: &mut Plan,
        binding: &Binding,
        art: &Artwork,
        before: Option<&Snapshot>,
    ) -> io::Result<()> {
        let owned = binding.art.get(&art.slot);
        let verified = super::artwork_update::verify_art(before, owned);
        if verified.is_ok() {
            return if art.changed_approval.is_some() {
                Err(conflict(
                    "The Steam image or selection changed after review. Select the image again to compare the latest version.",
                ))
            } else {
                Ok(())
            };
        }

        let replacement = match (plan.requested.as_slice(), before, owned, &art.cues) {
            (
                [ChangeRequest::RefreshArtwork { source_id, artwork }],
                Some(current),
                Some(_),
                cues,
            ) if artwork.len() == 1
                && art.slot != ArtworkSlot::Icon
                && art.expected.is_none()
                && art.expected_clean.is_none()
                && art.replacement.is_none()
                && (cues.is_none()
                    || matches!(
                        cues,
                        Some(CueArtwork::Prepared(ArtworkMetadata {
                            source: ArtworkSource::Cached { .. },
                            ..
                        }))
                    )) =>
            {
                if current.bytes == art.bytes {
                    return Err(conflict(
                        "The selected image already matches Steam. Choose another image to replace it",
                    ));
                }
                if art.slot == ArtworkSlot::Portrait {
                    let original = Target::OriginalPortrait {
                        app_id: binding.app_id,
                    };
                    let original = transaction::read(self, &original)?;
                    super::artwork_update::verify_original(original.as_ref(), binding)?;
                }
                ChangedArtwork {
                    location: self.location.clone(),
                    state: self.state.clone(),
                    launcher: self.launcher,
                    grid: plan.grid.clone(),
                    source_id: source_id.clone(),
                    binding: binding.clone(),
                    slot: art.slot,
                    current_identity: current.id,
                    current_digest: files::hash(&current.bytes),
                    selected_digest: files::hash(&art.bytes),
                    selected_metadata: match cues {
                        Some(CueArtwork::Prepared(metadata)) => Some(metadata.clone()),
                        _ => None,
                    },
                    portrait_grayscale: (art.slot == ArtworkSlot::Portrait && cues.is_none()).then(
                        || {
                            art.portrait_grayscale
                                .unwrap_or(binding.color_original.is_some())
                        },
                    ),
                }
            }
            _ if art.changed_approval.is_some() => {
                return Err(conflict(
                    "The Steam image or selection changed after review. Select the image again to compare the latest version.",
                ));
            }
            _ => return verified,
        };

        match art.changed_approval.as_deref() {
            Some(approval) if approval == &replacement => Ok(()),
            Some(_) => Err(conflict(
                "The Steam image or selection changed after review. Select the image again to compare the latest version.",
            )),
            None => {
                plan.changed_artwork.push(replacement);
                verified
            }
        }
    }
}
