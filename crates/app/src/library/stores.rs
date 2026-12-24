pub(crate) struct StorePresentation {
    pub key: &'static str,
    pub name: &'static str,
    pub collection: &'static str,
    pub badge: u32,
}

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
];
