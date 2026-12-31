use sync2steam_core::StoreProductId;

pub mod epic;
pub mod gog;
pub mod xbox;

pub struct SteamGridDbLookup {
    pub platform: &'static str,
    pub id: String,
}

pub fn steamgriddb_lookup(product: &StoreProductId) -> Option<SteamGridDbLookup> {
    match product.store() {
        "epic" => epic::steamgriddb_lookup(product),
        _ => None,
    }
}
