//! Local Xbox discovery and validated Windows handoffs.
use crate::settings::Settings;
use sync2steam_core::StoreProductId;
use sync2steam_stores::xbox::{self, XboxAction, XboxSnapshot};

#[cfg(all(test, windows, feature = "desktop"))]
thread_local! {
    pub(crate) static FIXTURE: std::cell::RefCell<Option<Vec<sync2steam_core::Product>>> = const { std::cell::RefCell::new(None) };
}

pub(crate) fn scan() -> XboxSnapshot {
    #[cfg(all(test, windows, feature = "desktop"))]
    if let Some(products) = FIXTURE.with_borrow(Clone::clone) {
        return XboxSnapshot {
            products,
            ..Default::default()
        };
    }
    xbox::scan()
}

// Limit discovery and new shortcut selections. Existing shortcuts still need
// full installation evidence for launch and artwork refresh.
pub(crate) fn library(settings: &Settings) -> XboxSnapshot {
    if !settings.xbox_enabled {
        return XboxSnapshot::default();
    }
    let mut snapshot = scan();
    if !settings.include_game_pass() {
        snapshot.products.retain(|product| {
            product.evidence != sync2steam_core::ProductEvidence::GamePassCatalog
        });
        snapshot.game_pass.clear();
    }
    snapshot
}

pub(crate) fn action(settings: &Settings, id: &StoreProductId) -> Result<XboxAction, String> {
    if !settings.xbox_enabled {
        return Err("Enable Xbox in Settings → Stores first.".into());
    }
    xbox::resolve(id)
}

pub(crate) fn target(action: &XboxAction) -> Result<String, String> {
    match action {
        XboxAction::Activate(id)
            if id.len() <= 130
                && id.split_once('!').is_some_and(|(package, app)| {
                    !app.is_empty()
                        && package.contains('_')
                        && package
                            .bytes()
                            .chain(app.bytes())
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
                }) =>
        {
            Ok(format!(r"shell:AppsFolder\{id}"))
        }
        XboxAction::Store(id) if xbox::valid_product_id(id) => {
            Ok(format!("ms-windows-store://pdp/?ProductId={id}"))
        }
        _ => Err("Invalid Xbox launch target.".into()),
    }
}

pub(crate) fn dispatch(action: XboxAction, status: impl Fn(&'static str)) -> Result<(), String> {
    let target = target(&action)?;
    status(match action {
        XboxAction::Activate(_) => "xbox-game-launch-requested",
        XboxAction::Store(_) => "xbox-store-page-requested",
    });
    #[cfg(windows)]
    {
        crate::platform::open_xbox(&target).inspect_err(|_| status("xbox-handoff-failed"))
    }
    #[cfg(not(windows))]
    {
        let _ = target;
        Err("Xbox launch requires Windows.".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_validated_windows_targets_are_dispatched() {
        assert_eq!(
            target(&XboxAction::Activate(
                "Studio.Game_abcdefgh12345!Game".into()
            ))
            .unwrap(),
            r"shell:AppsFolder\Studio.Game_abcdefgh12345!Game"
        );
        assert_eq!(
            target(&XboxAction::Store("ABCD12345678".into())).unwrap(),
            "ms-windows-store://pdp/?ProductId=ABCD12345678"
        );
        for invalid in [
            "",
            "A_B!App /other",
            "A_B!App!Other",
            "A_B!Game\0",
            "file:///a!b",
        ] {
            assert!(target(&XboxAction::Activate(invalid.into())).is_err());
            assert!(target(&XboxAction::Store(invalid.into())).is_err());
        }
        assert!(
            action(
                &Settings::default(),
                &StoreProductId::new("xbox", "ABCD12345678").unwrap()
            )
            .is_err()
        );
    }
}
