use sync2steam_core::{InstallationState, Product, StoreProductId};
use sync2steam_stores::epic::EpicSnapshot;
#[cfg(all(feature = "desktop", any(windows, target_arch = "wasm32")))]
use sync2steam_stores::gog;

use crate::{
    diagnostics::Event, epic_source::EpicSource, settings::Settings, workspace::Workspace,
};

impl Workspace {
    pub(crate) fn cli_product(
        &self,
        settings: &Settings,
        id: &StoreProductId,
    ) -> Result<Product, String> {
        let products = match id.store() {
            "epic" => self.scan(settings).products,
            "xbox" if settings.xbox_enabled => self.scan_xbox(settings).products,
            "gog" => crate::gog_source::scan().products,
            _ => return Err("Unsupported store product.".into()),
        };
        products
            .into_iter()
            .find(|product| &product.id == id)
            .ok_or_else(|| "Choose a product ID from the current library.".into())
    }

    pub(crate) fn scan_xbox(&self, settings: &Settings) -> sync2steam_stores::xbox::XboxSnapshot {
        let snapshot = crate::xbox::library(settings);
        self.log_library_scan(
            "Xbox",
            &snapshot.products,
            snapshot.warnings.len(),
            snapshot.warnings.clone(),
        );
        snapshot
    }

    pub fn scan(&self, settings: &Settings) -> EpicSnapshot {
        self.scan_epic(&EpicSource::for_settings(settings))
    }

    pub(crate) fn scan_epic(&self, source: &EpicSource) -> EpicSnapshot {
        let snapshot = source.scan();
        let mut issues = Vec::new();
        for warning in &snapshot.warnings {
            let issue = match warning.as_str() {
                "Skipped duplicate Epic manifest identity." => "duplicate manifest",
                "Skipped an unreadable or unsupported Epic manifest." => "unreadable manifest",
                "Epic legacy install scan is unavailable. Set the Epic manifest directory in Settings." => {
                    "Legacy scan unavailable"
                }
                "Epic catalog cache is unreadable or uses an unsupported format."
                | "Epic Preview catalog cache is unreadable or uses an unsupported format." => {
                    "catalog unreadable"
                }
                "Epic Preview installation scan was incomplete." => {
                    "Preview installation scan incomplete"
                }
                "Epic Preview installation journal is unavailable or uses an unsupported format." => {
                    "Preview installation journal unavailable"
                }
                _ if matches!(source, EpicSource::Unavailable) => {
                    "could not confirm the active launcher"
                }
                _ => "other scan issue",
            };
            if !issues.contains(&issue) {
                issues.push(issue);
            }
        }
        self.log_library_scan(
            source.label(),
            &snapshot.products,
            snapshot.warnings.len(),
            issues,
        );
        snapshot
    }

    #[cfg(all(feature = "desktop", any(windows, target_arch = "wasm32")))]
    pub(crate) fn scan_gog(&self) -> gog::Snapshot {
        let snapshot = crate::gog_source::scan();
        if !snapshot.products.is_empty() || !snapshot.warnings.is_empty() {
            let mut issues = Vec::new();
            for warning in &snapshot.warnings {
                let issue = match warning.as_str() {
                    "Some GOG registry locations could not be read." => "registry scan incomplete",
                    "A GOG install folder could not be scanned."
                    | "GOG Galaxy install folders could not be read." => {
                        "install folder unavailable"
                    }
                    "Some cached GOG library entries could not be attributed or read." => {
                        "cache entries incomplete"
                    }
                    "GOG Galaxy’s cached library is unavailable or unsupported." => {
                        "cached library unavailable"
                    }
                    "Some GOG installation records could not be verified." => {
                        "unverified installation records"
                    }
                    _ => "other scan issue",
                };
                if !issues.contains(&issue) {
                    issues.push(issue);
                }
            }
            self.log_library_scan(
                "GOG Galaxy",
                &snapshot.products,
                snapshot.warnings.len(),
                issues,
            );
        }
        snapshot
    }

    fn log_library_scan(
        &self,
        source: &'static str,
        products: &[Product],
        warnings: usize,
        issues: Vec<&'static str>,
    ) {
        let (mut installed, mut not_installed, mut installing, mut unknown) = (0, 0, 0, 0);
        for game in products {
            match game.installation {
                InstallationState::Installed => installed += 1,
                InstallationState::Installing => installing += 1,
                InstallationState::Unknown => unknown += 1,
                InstallationState::NotInstalled => not_installed += 1,
            }
        }
        self.log(Event::LibraryScan {
            source,
            games: products.len(),
            installed,
            not_installed,
            installing,
            unknown,
            warnings,
            issues,
        });
    }

    pub(crate) fn selected_product<'a>(
        snapshot: &'a EpicSnapshot,
        id: &StoreProductId,
    ) -> Result<&'a Product, String> {
        snapshot
            .products
            .iter()
            .find(|item| &item.id == id)
            .ok_or_else(|| "Selected Epic product is unavailable. Refresh the library.".into())
    }
}
