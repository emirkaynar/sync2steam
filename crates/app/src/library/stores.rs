pub(crate) struct StorePresentation {
    pub key: &'static str,
    pub name: &'static str,
    #[cfg(feature = "desktop")]
    pub collection: &'static str,
    pub badge: u32,
}

pub(crate) const STORES: &[StorePresentation] = &[
    StorePresentation {
        key: "epic",
        name: "Epic",
        #[cfg(feature = "desktop")]
        collection: "Epic ·",
        badge: 0x24262b,
    },
    StorePresentation {
        key: "gog",
        name: "GOG",
        #[cfg(feature = "desktop")]
        collection: "GOG ·",
        badge: 0x5100dc,
    },
];
