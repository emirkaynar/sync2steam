use std::{collections::BTreeMap, path::PathBuf};

use sync2steam_steam::{Artwork, ArtworkSlot};

use crate::{artwork, settings::Settings, workspace::Workspace};

use super::parse_source_id;

pub(super) type Choices = BTreeMap<(String, ArtworkSlot), Option<PathBuf>>;

impl Workspace {
    pub(super) fn review_assets(
        &self,
        settings: &Settings,
        source: &str,
        choices: &mut Choices,
        bytes: &mut usize,
        warnings: &mut Vec<String>,
    ) -> Result<Vec<Artwork>, String> {
        let product = parse_source_id(source)?;
        let mut assets = Vec::new();
        for slot in artwork::SLOTS {
            let choice = self.artwork_choice_for_preferences(settings, &product, slot)?;
            choices.insert(
                (source.to_owned(), slot),
                choice.as_ref().map(|c| c.path.clone()),
            );
            if let Some(choice) = choice {
                match choice.load() {
                    Ok(asset) => {
                        *bytes += asset.size();
                        if *bytes > 128 * 1024 * 1024 {
                            return Err("The selected images are too large for one Apply. Select fewer games and try again.".into());
                        }
                        assets.push(asset);
                    }
                    Err(error) => warnings.push(format!("Skipped {source} {slot:?}: {error}")),
                }
            }
        }
        Ok(assets)
    }
}
