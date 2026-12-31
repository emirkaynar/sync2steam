//! Store-neutral library identity and evidence. Account access is independent of
//! installation and is never inferred from a title or a cached catalog row.

use std::fmt;

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct StoreProductId(String);

impl StoreProductId {
    /// The driver validates its opaque identifier before constructing an ID.
    pub fn new(store: &str, product: &str) -> Option<Self> {
        if store.is_empty()
            || store.len() > 64
            || !store
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte == b'-')
            || product.is_empty()
            || product.len() > 1024 - store.len() - 1
            || product.chars().any(char::is_control)
        {
            return None;
        }
        Some(Self(format!("{store}:{product}")))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn store(&self) -> &str {
        self.0.split_once(':').map_or("", |(store, _)| store)
    }
}

impl fmt::Display for StoreProductId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InstallationState {
    Installed,
    NotInstalled,
    Installing,
    Unknown,
}

impl fmt::Display for InstallationState {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Installed => "Installed",
            Self::NotInstalled => "Not installed",
            Self::Installing => "Installing",
            Self::Unknown => "Installation unknown",
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProductEvidence {
    LocalManifest,
    LauncherCache,
    /// PC catalog availability alone does not imply a subscription.
    GamePassCatalog,
    /// Last-known Xbox library entry with no current proof of access.
    XboxHistory,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AccessEvidence {
    Unknown,
    /// A launcher cache records library ownership in one account's snapshot.
    CachedOwnership,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InstallationEvidence {
    VerifiedManifest,
    MissingLocation,
    IncompleteManifest,
    NoMatchingManifest,
    /// A complete launcher scan found no install record. This alone is insufficient for Steam writes.
    NoMatchingInstallRecord,
    Unknown,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Product {
    pub id: StoreProductId,
    pub title: String,
    pub installation: InstallationState,
    pub installation_evidence: InstallationEvidence,
    pub evidence: ProductEvidence,
    pub access: AccessEvidence,
}
