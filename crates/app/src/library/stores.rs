pub(crate) struct StorePresentation {
    pub key: &'static str,
    #[cfg(any(windows, target_arch = "wasm32"))]
    pub name: &'static str,
    pub collection: &'static str,
    #[cfg(any(windows, target_arch = "wasm32"))]
    pub badge: u32,
}

pub(crate) const STORES: &[StorePresentation] = &[
    StorePresentation {
        key: "epic",
        #[cfg(any(windows, target_arch = "wasm32"))]
        name: "Epic",
        collection: "Epic ·",
        #[cfg(any(windows, target_arch = "wasm32"))]
        badge: 0x24262b,
    },
    StorePresentation {
        key: "gog",
        #[cfg(any(windows, target_arch = "wasm32"))]
        name: "GOG",
        collection: "GOG ·",
        #[cfg(any(windows, target_arch = "wasm32"))]
        badge: 0x5100dc,
    },
];
