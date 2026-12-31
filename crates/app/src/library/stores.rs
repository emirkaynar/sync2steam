pub(crate) struct StorePresentation {
    pub key: &'static str,
    pub name: &'static str,
    pub collection: &'static str,
    pub badge: u32,
}

const XBOX_GREEN: u32 = 0x107c10;

pub(crate) const STORES: &[StorePresentation] = &[
    StorePresentation {
        key: "epic",
        name: "Epic",
        collection: "Epic ·",
        badge: 0x24262b,
    },
    StorePresentation {
        key: "gog",
        name: "GOG",
        collection: "GOG ·",
        badge: 0x5100dc,
    },
    StorePresentation {
        key: "xbox",
        name: "Xbox",
        collection: "Xbox ·",
        badge: XBOX_GREEN,
    },
];

pub(crate) const GAME_PASS: StorePresentation = StorePresentation {
    key: "xbox-game-pass",
    name: "Game Pass",
    collection: "",
    badge: XBOX_GREEN,
};

pub(crate) fn badge_stores() -> impl Iterator<Item = &'static StorePresentation> {
    STORES.iter().chain(std::iter::once(&GAME_PASS))
}

#[cfg(all(feature = "desktop", any(windows, target_arch = "wasm32")))]
pub(crate) fn badge_key(product: &sync2steam_core::Product) -> &str {
    if product.evidence == sync2steam_core::ProductEvidence::GamePassCatalog {
        GAME_PASS.key
    } else {
        product.id.store()
    }
}
