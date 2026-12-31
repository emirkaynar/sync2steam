use std::sync::Arc;

use gpui_kit::RenderImage;
use image::{Frame, Rgba, RgbaImage};
use sync2steam_core::{
    AccessEvidence, InstallationEvidence, InstallationState, Product, ProductEvidence,
    StoreProductId,
};
use sync2steam_steam::{ArtworkSlot, InstallStatus, ManagedShortcut};

use super::{LibrarySnapshot, Profile, Scan, TargetState};

pub(crate) const PROFILE: u32 = 42;

#[cfg(target_arch = "wasm32")]
pub(crate) fn scan(profile: u32, store_count: u8) -> Scan {
    scan_fixture(profile, store_count, None)
}

#[cfg(all(windows, test, debug_assertions))]
impl crate::desktop::Desktop {
    pub(crate) fn seed_fixture(
        &mut self,
        window: &mut gpui_kit::Window,
        cx: &mut gpui_kit::Context<Self>,
    ) {
        assert!(crate::desktop::fixture_enabled() && self.workspace.is_none());
        let title_count = std::env::var("SYNC2STEAM_FIXTURE_COUNT")
            .is_ok_and(|value| value == "2000")
            .then_some(2_000);
        let scan = scan_fixture(PROFILE, 2, title_count);
        self.settings.steam_profile = Some(PROFILE);
        self.settings.offline_artwork = true;
        self.settings.appearance = match std::env::var("SYNC2STEAM_FIXTURE_THEME").as_deref() {
            Ok("light") => crate::settings::Appearance::Light,
            Ok("dark") => crate::settings::Appearance::Dark,
            _ => crate::settings::Appearance::System,
        };
        use crate::settings::{CoverSize, WindowMaterial};
        self.settings.window_material =
            match std::env::var("SYNC2STEAM_FIXTURE_MATERIAL").as_deref() {
                Ok("alt") => WindowMaterial::MicaAlt,
                Ok("acrylic") => WindowMaterial::Acrylic,
                _ => WindowMaterial::Mica,
            };
        self.settings.cover_size = match std::env::var("SYNC2STEAM_FIXTURE_SIZE").as_deref() {
            Ok("compact") => CoverSize::Compact,
            Ok("small") => CoverSize::Small,
            Ok("large") => CoverSize::Large,
            Ok("xl") => CoverSize::ExtraLarge,
            _ => CoverSize::Default,
        };
        self.apply_appearance(window, cx);
        self.accept_scan(scan, window, cx);
        if let Some(snapshot) = &self.snapshot {
            self.library_art
                .seed_fixture_images(images(&snapshot.products));
        }
    }
}

fn scan_fixture(profile: u32, store_count: u8, title_count: Option<usize>) -> Scan {
    let stores = [
        "epic", "gog", "bramble", "cinder", "delta", "ember", "frontier", "grove", "harbor",
        "island", "juniper", "kestrel",
    ];
    let stores = &stores[..usize::from(store_count.clamp(1, stores.len() as u8))];
    let titles = [
        "Aster Survey",
        "Beacon of Nacre",
        "Cloud Atlas Station and the Cartographers of the Uncharted Meridian",
        "Drift Meridian",
        "Ember Relay",
        "Field Notes from Europa",
        "Glass Harbors",
        "Hollow Circuit",
        "Inland Observatory",
        "Juniper Run",
        "Kite District",
        "Lunar Archive",
        "Moss & Meteor",
        "Northern Passage",
        "Orchid Current",
        "Pale Horizon",
        "Quartz Signal",
        "Rainfall Terminal",
        "Saltwater Engine",
        "Tandem Pilot",
        "Umbra Foundry",
        "Vale Expedition",
        "Wildlight Valley",
        "Zenith Crossing",
    ];
    let mut managed = Vec::new();
    let mut products: Vec<_> = (0..title_count.unwrap_or(titles.len()))
        .map(|index| {
            let title = titles[index % titles.len()];
            let title = if index < titles.len() {
                title.to_owned()
            } else {
                format!("{title} {}", 1 + index / titles.len())
            };
            let store = stores[index % stores.len()];
            let product = match store {
                "epic" => format!("fixture:catalog:game-{index}"),
                "gog" => (1_200_001_000 + index).to_string(),
                _ => format!("fixture-{index}"),
            };
            let id = StoreProductId::new(store, &product).expect("Valid fixture identifier");
            let (installation, installation_evidence, evidence) = match index % 4 {
                0 | 1 => (
                    InstallationState::Installed,
                    InstallationEvidence::VerifiedManifest,
                    ProductEvidence::LocalManifest,
                ),
                2 => (
                    InstallationState::NotInstalled,
                    InstallationEvidence::NoMatchingManifest,
                    ProductEvidence::LauncherCache,
                ),
                _ => (
                    InstallationState::Installing,
                    InstallationEvidence::IncompleteManifest,
                    ProductEvidence::LocalManifest,
                ),
            };
            if index % 4 == usize::from(profile != PROFILE) {
                managed.push(ManagedShortcut {
                    artwork: Default::default(),
                    clean_artwork_digests: Default::default(),
                    source_id: id.to_string(),
                    title_matches_ledger: true,
                    title: title.clone(),
                    app_id: 100 + index as u32,
                    status: InstallStatus::Installed,
                    token: String::new(),
                    dispatcher: Default::default(),
                    grayscale_portrait: false,
                    has_owned_portrait: false,
                });
            }
            Product {
                id,
                title,
                installation,
                installation_evidence,
                evidence,
                access: AccessEvidence::Unknown,
            }
        })
        .collect();
    let mut copies = super::super::copies::CopyPreferences::default();
    if stores.contains(&"gog") {
        let other = Product {
            id: StoreProductId::new("gog", "1200000001").expect("Valid fixture identifier"),
            title: "Aster Survey™".into(),
            installation: InstallationState::NotInstalled,
            installation_evidence: InstallationEvidence::NoMatchingInstallRecord,
            evidence: ProductEvidence::LauncherCache,
            access: AccessEvidence::CachedOwnership,
        };
        copies
            .link(&products[0].id, &other.id)
            .expect("Valid fixture link");
        products.push(other);
    }
    Scan {
        snapshot: LibrarySnapshot::new(products),
        profiles: Ok(vec![
            Profile {
                id: PROFILE,
                persona: Some("Fixture profile".into()),
            },
            #[cfg(target_arch = "wasm32")]
            Profile {
                id: PROFILE + 1,
                persona: Some("Second fixture profile".into()),
            },
        ]),
        target: Some(TargetState {
            hidden: Ok(Default::default()),
            hidden_badges: Default::default(),
            titles: Default::default(),
            managed,
            steam_running: Some(false),
            collections: Ok(Default::default()),
            copies: Ok(copies),
            pending_recovery: false,
            writes_available: false,
            error: None,
        }),
        key_present: Ok(false),
    }
}

pub(crate) fn images(
    products: &[Product],
) -> impl Iterator<Item = (StoreProductId, ArtworkSlot, Arc<RenderImage>)> + '_ {
    use ArtworkSlot::{Hero, Icon, Landscape, Logo, Portrait};
    const PALETTES: [([u8; 3], [u8; 3]); 4] = [
        ([12, 47, 70], [110, 218, 204]),
        ([60, 23, 38], [242, 169, 116]),
        ([31, 35, 70], [177, 166, 248]),
        ([44, 62, 29], [197, 213, 127]),
    ];
    // Reuse pixels across titles so the larger fixture does not allocate its
    // own copy of every portrait, banner and icon.
    let palettes = PALETTES.map(|(base, accent)| {
        [
            (Portrait, 96, 144),
            (Landscape, 144, 68),
            (Hero, 192, 62),
            (Logo, 96, 32),
            (Icon, 32, 32),
        ]
        .map(|(slot, width, height)| {
            let pixels = RgbaImage::from_fn(width, height, |x, y| {
                let x = x as f32 / width as f32;
                let y = y as f32 / height as f32;
                let emblem = (x - 0.5).abs() + (y - 0.45).abs();
                let edge = (emblem - 0.23).abs() < 0.02;
                let horizon = y > 0.63 + (x - 0.5).abs() * 0.3;
                let color = if edge {
                    accent
                } else if horizon {
                    base.map(|channel| channel / 2)
                } else {
                    base
                };
                let alpha = if slot == Logo && !edge { 0 } else { 255 };
                Rgba([color[2], color[1], color[0], alpha])
            });
            let image = Arc::new(RenderImage::new([Frame::new(pixels)]));
            (slot, image)
        })
    });
    products
        .iter()
        .enumerate()
        .filter(|(index, _)| index % 4 != 3)
        .flat_map(move |(index, product)| {
            palettes[(index / 2 + index) % palettes.len()]
                .clone()
                .into_iter()
                .map(move |(slot, image)| (product.id.clone(), slot, image))
        })
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn backup_entries(profile: u32) -> Vec<sync2steam_steam::BackupEntry> {
    use sync2steam_steam::{BackupEntry, BackupRestoreStatus};

    let entry = |sequence, restore, files: &[&str]| BackupEntry {
        started_at: Some(1_796_647_138 - (3 - sequence) * 4_500),
        bytes: 3_200_000,
        summary: Some(sync2steam_steam::BackupSummary {
            games_added: if sequence == 2 { 8 } else { 1 },
            artwork_replaced: if sequence == 2 { 40 } else { 3 },
            ..Default::default()
        }),
        rolled_back: None,
        id: format!("fixture-{profile}-{sequence}"),
        sequence,
        files: files.iter().map(|file| (*file).into()).collect(),
        restore,
    };
    if profile == PROFILE {
        vec![
            entry(
                2,
                BackupRestoreStatus::Eligible,
                &["config/shortcuts.vdf", "managed.json"],
            ),
            entry(
                1,
                BackupRestoreStatus::Older,
                &[
                    "config/shortcuts.vdf",
                    "config/grid/100p.png",
                    "managed.json",
                ],
            ),
        ]
    } else {
        vec![entry(
            1,
            BackupRestoreStatus::LiveConflict,
            &["config/shortcuts.vdf"],
        )]
    }
}
