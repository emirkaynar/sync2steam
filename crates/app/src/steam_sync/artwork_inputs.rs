use std::{collections::BTreeMap, path::PathBuf};

use sync2steam_steam::{Artwork, ArtworkSlot};

use crate::{
    artwork::{self, ArtworkSelection, portrait_installation::Evidence},
    settings::Settings,
    workspace::Workspace,
};

use super::parse_source_id;

#[derive(Clone, Eq, PartialEq)]
pub(super) struct SelectionStamp {
    path: PathBuf,
    digest: String,
    readable: bool,
}

impl SelectionStamp {
    pub(super) fn new(choice: &ArtworkSelection, readable: bool) -> Self {
        Self {
            path: choice.path.clone(),
            digest: choice.digest.clone(),
            readable,
        }
    }
}

pub(super) struct ArtworkContext<'a> {
    pub evidence: Option<&'a Evidence>,
    pub allow_fallback: bool,
    pub synthetic_portrait_mode: Option<bool>,
}

pub(super) type Choices = BTreeMap<(String, ArtworkSlot), Option<SelectionStamp>>;

pub(super) fn needs_artwork_evidence(settings: &Settings) -> bool {
    settings.grayscale_uninstalled_steam || settings.visual_cues.enabled()
}

impl Workspace {
    pub(super) fn review_assets(
        &self,
        settings: &Settings,
        source: &str,
        context: ArtworkContext<'_>,
        choices: &mut Choices,
        bytes: &mut usize,
        warnings: &mut Vec<String>,
    ) -> Result<Vec<Artwork>, String> {
        let product = parse_source_id(source)?;
        let mut assets = Vec::new();
        for slot in artwork::SLOTS {
            let choice = self.artwork_choice_for_preferences(settings, &product, slot)?;
            let selected = if let Some(choice) = choice {
                let asset = if slot == ArtworkSlot::Portrait
                    && let Some(mode) = context.synthetic_portrait_mode
                {
                    choice
                        .load()
                        .map(|asset| asset.with_portrait_grayscale(Some(mode)))
                } else {
                    self.cue_asset(settings, source, &choice, context.evidence)
                };
                let readable = asset.is_ok() || choice.bytes().is_ok();
                choices.insert(
                    (source.to_owned(), slot),
                    Some(SelectionStamp::new(&choice, readable)),
                );
                Some(asset)
            } else {
                choices.insert((source.to_owned(), slot), None);
                (slot == ArtworkSlot::Portrait && context.allow_fallback)
                    .then(|| self.cue_fallback(settings, source, context.evidence))
            };
            match selected {
                Some(Ok(asset)) => {
                    *bytes += asset.size();
                    if *bytes > 128 * 1024 * 1024 {
                        return Err("The selected images are too large for one Apply. Select fewer games and try again.".into());
                    }
                    assets.push(asset);
                }
                Some(Err(error)) => warnings.push(format!("Skipped {source} {slot:?}: {error}")),
                None => {}
            }
        }
        Ok(assets)
    }

    pub(super) fn validate_artwork_choices(
        &self,
        settings: &Settings,
        choices: &Choices,
    ) -> Result<(), String> {
        for ((source, slot), expected) in choices {
            let current = self
                .artwork_choice_for_preferences(settings, &parse_source_id(source)?, *slot)?
                .map(|choice| SelectionStamp::new(&choice, choice.bytes().is_ok()));
            if &current != expected {
                return Err("An artwork choice changed. Review the updated library.".into());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_portrait_allows_fallback_but_corrupt_selection_expires_review() {
        let directory = tempfile::tempdir().unwrap();
        let workspace = Workspace {
            root: directory.path().join("State"),
        };
        let settings = Settings::default();
        let source = "epic:fixture:item:release";
        let product = parse_source_id(source).unwrap();

        let review = |choices: &mut Choices, warnings: &mut Vec<String>| {
            workspace
                .review_assets(
                    &settings,
                    source,
                    ArtworkContext {
                        evidence: None,
                        allow_fallback: true,
                        synthetic_portrait_mode: None,
                    },
                    choices,
                    &mut 0,
                    warnings,
                )
                .unwrap()
        };

        let mut choices = Choices::new();
        let mut warnings = Vec::new();
        let fallback = review(&mut choices, &mut warnings);
        assert_eq!(fallback.len(), 1);
        assert_eq!(fallback[0].size(), 0);
        assert!(warnings.is_empty());

        let path = directory.path().join("portrait.png");
        image::RgbaImage::from_pixel(2, 3, image::Rgba([10, 20, 30, 255]))
            .save(&path)
            .unwrap();
        workspace
            .import_artwork(&product, ArtworkSlot::Portrait, &path)
            .unwrap();
        let selected = review(&mut choices, &mut warnings);
        assert_eq!(selected.len(), 1);
        assert!(selected[0].size() > 0);
        workspace
            .validate_artwork_choices(&settings, &choices)
            .unwrap();

        let cached = workspace
            .artwork_choice_for_preferences(&settings, &product, ArtworkSlot::Portrait)
            .unwrap()
            .unwrap();
        std::fs::write(cached.path, b"corrupt fixture").unwrap();
        assert!(
            workspace
                .validate_artwork_choices(&settings, &choices)
                .is_err()
        );
        assert!(review(&mut choices, &mut warnings).is_empty());
        assert_eq!(warnings.len(), 1);
    }
}
